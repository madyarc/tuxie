//! Speech-to-text for commands.
//!
//! Tuxie listens in two stages:
//! 1. The small Vosk model runs all the time, listening for the wake word
//!    ([`find_wake`] locates it in the recognized words).
//! 2. The audio from the wake word on is handed to a [`Transcriber`], which
//!    can be a heavier, more accurate model, since it only runs for a moment.

use vosk::{Model, Recognizer};

use crate::audio::SAMPLE_RATE;

/// Turns a finished recording of one command into text.
pub trait Transcriber {
    fn transcribe(&mut self, samples: &[i16]) -> String;
}

/// The full Vosk model, used when no more accurate model is installed.
pub struct VoskTranscriber {
    recognizer: Recognizer,
}

impl VoskTranscriber {
    pub fn new(model: &Model) -> Option<Self> {
        Some(Self {
            recognizer: Recognizer::new(model, SAMPLE_RATE as f32)?,
        })
    }
}

impl Transcriber for VoskTranscriber {
    fn transcribe(&mut self, samples: &[i16]) -> String {
        self.recognizer.reset();
        for chunk in samples.chunks(SAMPLE_RATE as usize / 10) {
            let _ = self.recognizer.accept_waveform(chunk);
        }
        self.recognizer
            .final_result()
            .single()
            .map(|r| r.text.to_string())
            .unwrap_or_default()
    }
}

/// A recognized word and when it started, in seconds from the start of the utterance.
pub struct TimedWord {
    pub word: String,
    pub start: f32,
}

/// Where the wake phrase was found.
#[derive(Debug, PartialEq)]
pub struct Wake {
    pub start: f32,
    /// Whether anything was said after the wake phrase.
    pub followed: bool,
}

/// Finds the wake phrase in the recognized words.
pub fn find_wake(words: &[TimedWord], wake: &str) -> Option<Wake> {
    let wake: Vec<&str> = wake.split_whitespace().collect();
    if wake.is_empty() || words.len() < wake.len() {
        return None;
    }
    (0..=words.len() - wake.len())
        .find(|&i| {
            wake.iter()
                .enumerate()
                .all(|(j, w)| words[i + j].word == *w)
        })
        .map(|i| Wake {
            start: words[i].start,
            followed: i + wake.len() < words.len(),
        })
}

/// The sample index for a time in seconds, clamped to the buffer.
pub fn sample_at(seconds: f32, len: usize) -> usize {
    ((seconds.max(0.0) * SAMPLE_RATE as f32) as usize).min(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(spec: &[(&str, f32)]) -> Vec<TimedWord> {
        spec.iter()
            .map(|(w, start)| TimedWord {
                word: w.to_string(),
                start: *start,
            })
            .collect()
    }

    #[test]
    fn finds_the_wake_word() {
        let wake = |start, followed| Some(Wake { start, followed });
        let ws = words(&[("computer", 0.5), ("what", 1.2), ("time", 1.6)]);
        assert_eq!(find_wake(&ws, "computer"), wake(0.5, true));
        let ws = words(&[("um", 0.4), ("computer", 1.1)]);
        assert_eq!(find_wake(&ws, "computer"), wake(1.1, false));
        let ws = words(&[("hey", 0.3), ("linux", 0.7), ("open", 1.5)]);
        assert_eq!(find_wake(&ws, "hey linux"), wake(0.3, true));
        let ws = words(&[("what", 0.3), ("time", 0.7)]);
        assert_eq!(find_wake(&ws, "computer"), None);
    }

    #[test]
    fn converts_times_to_samples() {
        assert_eq!(sample_at(0.5, 100_000), 8000);
        assert_eq!(sample_at(10.0, 100), 100);
        assert_eq!(sample_at(-1.0, 100), 0);
    }
}
