//! Text-to-speech via whatever speech synthesizer is installed.

use std::process::{Command, Stdio};

use crate::util::in_path;

#[derive(Debug, Clone, Copy)]
enum Backend {
    EspeakNg,
    Espeak,
    SpdSay,
}

#[derive(Debug, Clone)]
pub struct Speaker {
    backend: Option<Backend>,
    voice: Option<String>,
}

impl Speaker {
    /// Picks the first available synthesizer. With `muted`, replies are only printed.
    pub fn new(muted: bool, voice: Option<String>) -> Self {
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
        match (backend, &self.voice) {
            (Backend::EspeakNg | Backend::Espeak, Some(v)) => {
                cmd.args(["-v", v]);
            }
            (Backend::SpdSay, Some(v)) => {
                cmd.args(["-l", v]);
            }
            _ => {}
        }
        if matches!(backend, Backend::EspeakNg | Backend::Espeak) {
            cmd.args(["-s", "165"]);
        }
        // `--` stops text that starts with '-' from being read as an option.
        cmd.arg("--").arg(text);

        if let Err(e) = cmd.stdout(Stdio::null()).stderr(Stdio::null()).status() {
            eprintln!("warning: text-to-speech failed: {e}");
        }
    }
}
