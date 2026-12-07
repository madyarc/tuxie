//! Natural-sounding speech with a Piper voice (https://github.com/rhasspy/piper):
//! a small neural text-to-speech model in ONNX format, run in pure Rust by
//! `tract`. espeak-ng turns text into phonemes, the model turns phonemes
//! into audio.
//!
//! A voice folder holds `voice.onnx` and `voice.onnx.json` from
//! https://huggingface.co/rhasspy/piper-voices.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use tract_onnx::prelude::*;

pub struct PiperVoice {
    /// Parsed once; a copy is specialised to each sentence's length, because
    /// tract can't run this model with an open-ended input length.
    model: InferenceModel,
    ids: HashMap<char, i64>,
    espeak_voice: String,
    pub sample_rate: u32,
    scales: [f32; 3],
}

impl PiperVoice {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let err =
            |what: &str, e: &dyn std::fmt::Display| format!("{what} ({}): {e}", dir.display());
        let config: serde_json::Value = std::fs::read_to_string(dir.join("voice.onnx.json"))
            .map_err(|e| err("can't read voice.onnx.json", &e))
            .and_then(|s| serde_json::from_str(&s).map_err(|e| err("bad voice.onnx.json", &e)))?;
        let ids: HashMap<char, i64> = config["phoneme_id_map"]
            .as_object()
            .ok_or_else(|| err("bad voice.onnx.json", &"no phoneme_id_map"))?
            .iter()
            .filter_map(|(k, v)| {
                let mut chars = k.chars();
                let c = chars.next()?;
                chars.next().is_none().then_some((c, v[0].as_i64()?))
            })
            .collect();
        for c in ['^', '_', '$'] {
            if !ids.contains_key(&c) {
                return Err(err("unsupported voice", &format!("no '{c}' phoneme")));
            }
        }
        let inference = &config["inference"];
        let scale = |k: &str, d: f64| inference[k].as_f64().unwrap_or(d) as f32;
        // Shape annotations in the file use a symbolic length that tract
        // can't reason about here; ignore them and infer from real inputs.
        let model = tract_onnx::onnx()
            .with_ignore_value_info(true)
            .with_ignore_output_shapes(true)
            .model_for_path(dir.join("voice.onnx"))
            .map_err(|e| err("can't load voice.onnx", &e))?;
        Ok(Self {
            model,
            ids,
            espeak_voice: config["espeak"]["voice"]
                .as_str()
                .unwrap_or("en-us")
                .to_string(),
            sample_rate: config["audio"]["sample_rate"].as_u64().unwrap_or(22050) as u32,
            scales: [
                scale("noise_scale", 0.667),
                scale("length_scale", 1.0),
                scale("noise_w", 0.8),
            ],
        })
    }

    /// IPA phonemes for one sentence, keeping its punctuation (the model
    /// uses it for pauses and intonation).
    fn phonemes(&self, sentence: &str) -> String {
        let mut out = String::new();
        // espeak-ng drops punctuation, so phonemize clause by clause and put
        // each clause's punctuation back.
        let mut rest = sentence.trim();
        while !rest.is_empty() {
            let end = rest
                .find([',', ';', ':', '.', '!', '?'])
                .map_or(rest.len(), |i| i + 1);
            let (clause, tail) = rest.split_at(end);
            let punct = clause.chars().last().filter(|c| ",;:.!?".contains(*c));
            let words = clause
                .trim_end_matches([',', ';', ':', '.', '!', '?'])
                .trim();
            if !words.is_empty() {
                let ipa = Command::new("espeak-ng")
                    .args(["-v", &self.espeak_voice, "-q", "--ipa", "--", words])
                    .output()
                    .map(|o| {
                        String::from_utf8_lossy(&o.stdout)
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(&ipa);
            }
            if let Some(p) = punct {
                out.push(p);
            }
            rest = tail.trim_start();
        }
        out
    }

    /// Audio for one sentence, as 16-bit samples.
    pub fn synthesize(&self, sentence: &str) -> Result<Vec<i16>, String> {
        let phonemes = self.phonemes(sentence);
        // ^ start, then every phoneme followed by the _ pad, then $ end.
        let pad = self.ids[&'_'];
        let mut ids = vec![self.ids[&'^'], pad];
        for c in phonemes.chars() {
            if let Some(&id) = self.ids.get(&c) {
                ids.push(id);
                ids.push(pad);
            }
        }
        ids.push(self.ids[&'$']);
        let n = ids.len();
        let model = self
            .model
            .clone()
            .with_input_fact(0, i64::fact([1, n]).into())
            .and_then(|m| m.with_input_fact(1, i64::fact([1]).into()))
            .and_then(|m| m.with_input_fact(2, f32::fact([3]).into()))
            .and_then(|m| m.into_runnable())
            .map_err(|e| e.to_string())?;
        let input =
            tract_ndarray::Array2::from_shape_vec((1, n), ids).map_err(|e| e.to_string())?;
        let out = model
            .run(tvec!(
                input.into_tensor().into(),
                tract_ndarray::arr1(&[n as i64]).into_tensor().into(),
                tract_ndarray::arr1(&self.scales).into_tensor().into(),
            ))
            .map_err(|e| e.to_string())?;
        let audio = out[0]
            .to_plain_array_view::<f32>()
            .map_err(|e| e.to_string())?;
        // Normalise loudness so every sentence plays at the same volume.
        let peak = audio.iter().fold(0.01f32, |m, s| m.max(s.abs()));
        let gain = 0.9 * 32767.0 / peak;
        Ok(audio.iter().map(|s| (s * gain) as i16).collect())
    }
}

/// Splits a reply into sentences, so the first can play while the next is
/// being generated. Keeps "57.5" and "p.m." together.
pub fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        current.push(c);
        let ends =
            matches!(c, '.' | '!' | '?') && chars.get(i + 1).is_none_or(|n| n.is_whitespace());
        if ends {
            out.push(current.trim().to_string());
            current.clear();
        }
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::sentences;

    #[test]
    fn splits_sentences() {
        assert_eq!(
            sentences("It's 57.5 degrees. That's normal! Okay"),
            vec!["It's 57.5 degrees.", "That's normal!", "Okay"]
        );
        assert_eq!(sentences("Yes?"), vec!["Yes?"]);
    }
}
