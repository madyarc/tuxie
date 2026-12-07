//! Command transcription with OpenAI's Whisper (or Distil-Whisper), run in
//! pure Rust by Hugging Face's `candle`.
//!
//! A model folder holds three files from a Hugging Face Whisper repo:
//! `config.json`, `tokenizer.json` and `model.safetensors`.

use std::path::Path;

use candle_core::{DType, Device, IndexOp, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::whisper::{self as m, audio, model::Whisper, Config};
use tokenizers::Tokenizer;

use crate::stt::Transcriber;

/// Silence encoded after the speech: 400 frames = 4 s.
const PADDING_FRAMES: usize = 400;

pub struct WhisperTranscriber {
    model: Whisper,
    tokenizer: Tokenizer,
    config: Config,
    mel_filters: Vec<f32>,
    /// Added to the logits to stop the model emitting unwanted tokens.
    suppress: Tensor,
    sot: u32,
    eot: u32,
    no_timestamps: u32,
}

impl WhisperTranscriber {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let err =
            |what: &str, e: &dyn std::fmt::Display| format!("{what} ({}): {e}", dir.display());
        let device = Device::Cpu;
        let config: Config = std::fs::read_to_string(dir.join("config.json"))
            .map_err(|e| err("can't read config.json", &e))
            .and_then(|s| serde_json::from_str(&s).map_err(|e| err("bad config.json", &e)))?;
        let tokenizer = Tokenizer::from_file(dir.join("tokenizer.json"))
            .map_err(|e| err("can't load tokenizer.json", &e))?;
        // Safety: the file is memory-mapped; it must not be modified while Tuxie runs.
        let vb = unsafe {
            VarBuilder::from_mmaped_safetensors(
                &[dir.join("model.safetensors")],
                DType::F32,
                &device,
            )
        }
        .map_err(|e| err("can't load model.safetensors", &e))?;
        let model =
            Whisper::load(&vb, config.clone()).map_err(|e| err("not a Whisper model", &e))?;

        let token = |t: &str| {
            tokenizer
                .token_to_id(t)
                .ok_or_else(|| format!("tokenizer has no {t} token"))
        };
        let (sot, eot, no_timestamps) = (
            token(m::SOT_TOKEN)?,
            token(m::EOT_TOKEN)?,
            token(m::NO_TIMESTAMPS_TOKEN)?,
        );
        let suppress: Vec<f32> = (0..config.vocab_size as u32)
            .map(|i| {
                if config.suppress_tokens.contains(&i) || i == no_timestamps {
                    f32::NEG_INFINITY
                } else {
                    0.0
                }
            })
            .collect();
        let suppress = Tensor::new(suppress.as_slice(), &device).map_err(|e| e.to_string())?;
        let mel_filters = mel_filters(config.num_mel_bins);
        Ok(Self {
            model,
            tokenizer,
            config,
            mel_filters,
            suppress,
            sot,
            eot,
            no_timestamps,
        })
    }

    fn run(&mut self, samples: &[i16]) -> candle_core::Result<String> {
        let device = Device::Cpu;
        let pcm: Vec<f32> = samples.iter().map(|&s| s as f32 / 32768.0).collect();
        let mel = audio::pcm_to_mel(&self.config, &pcm, &self.mel_filters);
        let frames = mel.len() / self.config.num_mel_bins;
        let mel = Tensor::from_vec(mel, (1, self.config.num_mel_bins, frames), &device)?;
        // Whisper normally encodes a fixed 30 s window, which costs as much for a
        // 2 s command as for 30 s of speech. Encoding just the audio plus 4 s
        // of silence was ~4x faster in testing and no less accurate. (With
        // much less padding the model starts repeating itself.)
        let speech_frames = samples.len() / m::HOP_LENGTH;
        let keep = ((speech_frames + PADDING_FRAMES).div_ceil(2) * 2).min(m::N_FRAMES);
        let mel = mel.narrow(2, 0, frames.min(keep))?;
        let features = self.model.encoder.forward(&mel, true)?;

        // English-only models: <|startoftranscript|><|notimestamps|>, then greedy decoding.
        let mut tokens = vec![self.sot, self.no_timestamps];
        // Speech is at most a few tokens per second; anything longer is the
        // model looping, so stop it.
        let max_tokens =
            (samples.len() / m::SAMPLE_RATE * 8 + 16).min(self.config.max_target_positions / 2);
        for i in 0..max_tokens {
            let input = Tensor::new(tokens.as_slice(), &device)?.unsqueeze(0)?;
            let ys = self.model.decoder.forward(&input, &features, i == 0)?;
            let (_, len, _) = ys.dims3()?;
            let logits = self
                .model
                .decoder
                .final_linear(&ys.i((..1, len - 1..))?)?
                .i(0)?
                .i(0)?;
            let next = logits
                .broadcast_add(&self.suppress)?
                .argmax(0)?
                .to_scalar::<u32>()?;
            if next == self.eot {
                break;
            }
            tokens.push(next);
        }
        let text = self
            .tokenizer
            .decode(&tokens[2..], true)
            .map_err(candle_core::Error::msg)?;
        Ok(text.trim().to_string())
    }
}

impl Transcriber for WhisperTranscriber {
    fn transcribe(&mut self, samples: &[i16]) -> String {
        self.run(samples).unwrap_or_else(|e| {
            eprintln!("warning: transcription failed: {e}");
            String::new()
        })
    }
}

/// Mel filterbank matching `librosa.filters.mel(sr=16000, n_fft=400, n_mels, norm="slaney")`,
/// which Whisper was trained with. Row-major `[n_mels][201]`.
fn mel_filters(n_mels: usize) -> Vec<f32> {
    let sr = 16000.0f64;
    let n_fft = 400usize;
    let bins = n_fft / 2 + 1;
    // Slaney mel scale: linear below 1 kHz, logarithmic above.
    let f_sp = 200.0 / 3.0;
    let min_log_hz = 1000.0;
    let min_log_mel = min_log_hz / f_sp;
    let logstep = 6.4f64.ln() / 27.0;
    let hz_to_mel = |f: f64| {
        if f >= min_log_hz {
            min_log_mel + (f / min_log_hz).ln() / logstep
        } else {
            f / f_sp
        }
    };
    let mel_to_hz = |m: f64| {
        if m >= min_log_mel {
            min_log_hz * ((m - min_log_mel) * logstep).exp()
        } else {
            m * f_sp
        }
    };

    let (lo, hi) = (hz_to_mel(0.0), hz_to_mel(sr / 2.0));
    let edges: Vec<f64> = (0..n_mels + 2)
        .map(|i| mel_to_hz(lo + (hi - lo) * i as f64 / (n_mels + 1) as f64))
        .collect();
    let mut weights = vec![0f32; n_mels * bins];
    for i in 0..n_mels {
        let norm = 2.0 / (edges[i + 2] - edges[i]);
        for k in 0..bins {
            let f = k as f64 * sr / n_fft as f64;
            let rising = (f - edges[i]) / (edges[i + 1] - edges[i]);
            let falling = (edges[i + 2] - f) / (edges[i + 2] - edges[i + 1]);
            weights[i * bins + k] = (rising.min(falling).max(0.0) * norm) as f32;
        }
    }
    weights
}

#[cfg(test)]
mod tests {
    use super::mel_filters;

    #[test]
    fn mel_filters_match_whisper_reference() {
        // The full table was checked against candle's melfilters.bytes (from
        // Whisper's mel_filters.npz): max difference over 16080 values was 2e-9.
        let w = mel_filters(80);
        assert_eq!(w.len(), 80 * 201);
        // Each filter is a triangle: non-negative, and non-zero somewhere.
        for row in w.chunks(201) {
            assert!(row.iter().all(|&v| v >= 0.0));
            assert!(row.iter().any(|&v| v > 0.0));
        }
        let max = w.iter().cloned().fold(0f32, f32::max);
        assert!((max - 0.025880683).abs() < 1e-6, "max {max}");
    }
}
