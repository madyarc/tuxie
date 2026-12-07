//! Text-to-speech via whatever speech synthesizer is installed.

use std::process::{Command, Stdio};

use crate::util::in_path;

#[derive(Debug, Clone, Copy)]
enum Backend {
    EspeakNg,
    Espeak,
    SpdSay,
}

/// How espeak speaks.
#[derive(Debug, Clone)]
pub struct Voice {
    pub name: String,
    /// Words per minute.
    pub rate: u32,
    /// Pause between words, in 10 ms units.
    pub word_gap: u32,
}

#[derive(Debug, Clone)]
pub struct Speaker {
    backend: Option<Backend>,
    voice: Voice,
}

impl Speaker {
    /// Picks the first available synthesizer. With `muted`, replies are only printed.
    pub fn new(muted: bool, voice: Voice) -> Self {
        let backend = if muted {
            None
        } else if in_path("espeak-ng") {
            Some(Backend::EspeakNg)
        } else if in_path("espeak") {
            Some(Backend::Espeak)
        } else if in_path("spd-say") {
            Some(Backend::SpdSay)
        } else {
            eprintln!(
                "warning: no espeak-ng, espeak or spd-say found; replies will only be printed"
            );
            None
        };
        Self { backend, voice }
    }

    /// Prints and speaks `text`, blocking until speech has finished.
    pub fn say(&self, text: &str) {
        println!("tuxie: {text}");
        let Some(backend) = self.backend else { return };

        let mut cmd = match backend {
            Backend::EspeakNg => Command::new("espeak-ng"),
            Backend::Espeak => Command::new("espeak"),
            Backend::SpdSay => {
                let mut c = Command::new("spd-say");
                c.arg("--wait");
                c
            }
        };
        let v = &self.voice;
        match backend {
            Backend::EspeakNg | Backend::Espeak => {
                cmd.args(["-v", &v.name])
                    .args(["-s", &v.rate.to_string()])
                    .args(["-g", &v.word_gap.to_string()]);
            }
            Backend::SpdSay => {
                // spd-say's rate is -100..100, with 0 its default (~175 wpm).
                let rate = ((v.rate as i32 - 175) * 100 / 175).clamp(-100, 100);
                cmd.args(["-r", &rate.to_string()]);
            }
        }
        // `--` stops text that starts with '-' from being read as an option.
        cmd.arg("--").arg(text);

        if let Err(e) = cmd.stdout(Stdio::null()).stderr(Stdio::null()).status() {
            eprintln!("warning: text-to-speech failed: {e}");
        }
    }
}
