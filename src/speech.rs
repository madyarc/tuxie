//! Text-to-speech: a Piper neural voice when one is installed, otherwise
//! whatever speech synthesizer is available (espeak-ng, espeak, spd-say).

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc};
use std::thread;

use crate::piper::{self, PiperVoice};
use crate::util::in_path;

#[derive(Clone)]
enum Backend {
    /// The voice, and the program that plays raw audio.
    Piper(Arc<PiperVoice>, Player),
    EspeakNg,
    Espeak,
    SpdSay,
}

#[derive(Debug, Clone, Copy)]
enum Player {
    Aplay,
    PwPlay,
}

impl Player {
    fn find() -> Option<Self> {
        if in_path("aplay") {
            Some(Player::Aplay)
        } else if in_path("pw-play") {
            Some(Player::PwPlay)
        } else {
            None
        }
    }

    /// A process that plays 16-bit mono samples from its stdin.
    fn command(self, rate: u32) -> Command {
        let rate = rate.to_string();
        match self {
            Player::Aplay => {
                let mut c = Command::new("aplay");
                c.args(["-q", "-t", "raw", "-f", "S16_LE", "-c", "1", "-r", &rate]);
                c
            }
            Player::PwPlay => {
                let mut c = Command::new("pw-play");
                c.args(["--format", "s16", "--channels", "1", "--rate", &rate, "-"]);
                c
            }
        }
    }
}

/// How espeak speaks (not used by Piper voices).
#[derive(Debug, Clone)]
pub struct Voice {
    pub name: String,
    /// Words per minute.
    pub rate: u32,
    /// Pause between words, in 10 ms units.
    pub word_gap: u32,
}

#[derive(Clone)]
pub struct Speaker {
    backend: Option<Backend>,
    voice: Voice,
}

impl Speaker {
    /// Uses the Piper voice in `piper_dir` if given and loadable, else the
    /// first available synthesizer. With `muted`, replies are only printed.
    pub fn new(muted: bool, voice: Voice, piper_dir: Option<&Path>) -> Self {
        if muted {
            return Self {
                backend: None,
                voice,
            };
        }
        let piper = piper_dir.and_then(|dir| {
            let Some(player) = Player::find() else {
                eprintln!(
                    "warning: Piper voice needs aplay or pw-play to play audio; using espeak"
                );
                return None;
            };
            println!("Loading voice from {} ...", dir.display());
            match PiperVoice::load(dir) {
                Ok(v) => Some(Backend::Piper(Arc::new(v), player)),
                Err(e) => {
                    eprintln!("warning: {e}; using espeak");
                    None
                }
            }
        });
        let backend = piper.or_else(|| {
            if in_path("espeak-ng") {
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
            }
        });
        Self { backend, voice }
    }

    /// Prints and speaks `text`, blocking until speech has finished.
    pub fn say(&self, text: &str) {
        println!("tuxie: {text}");
        match &self.backend {
            None => {}
            Some(Backend::Piper(voice, player)) => {
                if let Err(e) = say_piper(voice, *player, text) {
                    eprintln!("warning: speech failed ({e}); using espeak");
                    self.say_espeak(&Backend::EspeakNg, text);
                }
            }
            Some(b) => self.say_espeak(b, text),
        }
    }

    fn say_espeak(&self, backend: &Backend, text: &str) {
        let mut cmd = match backend {
            Backend::Espeak => Command::new("espeak"),
            Backend::SpdSay => {
                let mut c = Command::new("spd-say");
                c.arg("--wait");
                c
            }
            _ => Command::new("espeak-ng"),
        };
        let v = &self.voice;
        if let Backend::SpdSay = backend {
            // spd-say's rate is -100..100, with 0 its default (~175 wpm).
            let rate = ((v.rate as i32 - 175) * 100 / 175).clamp(-100, 100);
            cmd.args(["-r", &rate.to_string()]);
        } else {
            cmd.args(["-v", &v.name])
                .args(["-s", &v.rate.to_string()])
                .args(["-g", &v.word_gap.to_string()]);
        }
        // `--` stops text that starts with '-' from being read as an option.
        cmd.arg("--").arg(text);
        if let Err(e) = cmd.stdout(Stdio::null()).stderr(Stdio::null()).status() {
            eprintln!("warning: text-to-speech failed: {e}");
        }
    }
}

/// Generates sentence by sentence on another thread while earlier
/// sentences play, so only the first sentence is waited for.
fn say_piper(voice: &Arc<PiperVoice>, player: Player, text: &str) -> Result<(), String> {
    let (tx, rx) = mpsc::sync_channel::<Result<Vec<i16>, String>>(2);
    let sentences = piper::sentences(text);
    let v = Arc::clone(voice);
    let worker = thread::spawn(move || {
        for s in sentences {
            if tx.send(v.synthesize(&s)).is_err() {
                return;
            }
        }
    });
    let mut child = player
        .command(voice.sample_rate)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("can't start the audio player: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("no audio player input")?;
    // A short pause between sentences.
    let gap = vec![0u8; voice.sample_rate as usize / 8 * 2];
    let mut result = Ok(());
    for (i, audio) in rx.iter().enumerate() {
        let audio = match audio {
            Ok(a) => a,
            Err(e) => {
                result = Err(e);
                break;
            }
        };
        let bytes: Vec<u8> = audio.iter().flat_map(|s| s.to_le_bytes()).collect();
        let write = if i > 0 { stdin.write_all(&gap) } else { Ok(()) }
            .and_then(|_| stdin.write_all(&bytes));
        if let Err(e) = write {
            result = Err(e.to_string());
            break;
        }
    }
    drop(rx);
    drop(stdin); // end of audio: the player finishes and exits
    let _ = child.wait();
    let _ = worker.join();
    result
}
