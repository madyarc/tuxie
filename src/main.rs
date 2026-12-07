//! Tuxie: a small offline voice assistant for Linux.
//!
//! Pipeline: microphone -> Vosk speech-to-text -> wake word check ->
//! keyword-based command matching -> action + spoken reply.

mod actions;
mod apps;
mod audio;
mod commands;
mod desktop;
mod speech;
mod util;

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use clap::Parser;
use vosk::{DecodingState, Model, Recognizer};

use actions::{Assistant, Outcome};
use audio::{Microphone, SAMPLE_RATE};
use commands::Intent;
use speech::Speaker;

#[derive(Parser, Debug)]
#[command(
    version,
    about = "A small offline Siri-style voice assistant for Linux"
)]
struct Args {
    /// Path to an unpacked Vosk model directory.
    /// Defaults to $TUXIE_MODEL, then ./model, then ~/.local/share/tuxie/model.
    #[arg(short, long)]
    model: Option<PathBuf>,

    /// Word or phrase that gets Tuxie's attention.
    #[arg(short, long, default_value = "computer")]
    wake_word: String,

    /// Treat everything heard as a command, with no wake word needed.
    #[arg(long)]
    no_wake_word: bool,

    /// Recording device, passed to arecord -D (or pw-record --target).
    #[arg(short, long)]
    device: Option<String>,

    /// Print replies instead of speaking them.
    #[arg(long)]
    mute: bool,

    /// Voice for espeak-ng / espeak (e.g. "en-us", "en-gb+f3").
    #[arg(long)]
    voice: Option<String>,

    /// Type commands instead of speaking them (no microphone or model needed).
    #[arg(short, long)]
    text: bool,

    /// Show everything that is heard, not just commands.
    #[arg(short, long)]
    verbose: bool,

    /// List the installed apps Tuxie can open, then exit.
    #[arg(long)]
    list_apps: bool,

    /// List the open windows Tuxie can see, then exit.
    #[arg(long)]
    list_windows: bool,
}

/// After saying only the wake word, how long to wait for the command.
const FOLLOW_UP_WINDOW: Duration = Duration::from_secs(8);
/// 100 ms of audio per chunk.
const CHUNK_SAMPLES: usize = SAMPLE_RATE as usize / 10;

fn main() -> ExitCode {
    let args = Args::parse();
    if args.list_apps {
        let apps = apps::AppIndex::load();
        let mut list: Vec<_> = apps.all().iter().collect();
        list.sort_by_key(|a| a.name.to_lowercase());
        let mut out = io::stdout().lock();
        for a in list {
            // Stop quietly if the reader goes away (e.g. `tuxie --list-apps | head`).
            if writeln!(out, "{:<40} {}", a.name, a.id).is_err() {
                break;
            }
        }
        return ExitCode::SUCCESS;
    }
    if args.list_windows {
        let desktop = desktop::Desktop::connect();
        if !desktop.has_window_control() {
            eprintln!("Window control needs KDE Plasma (KWin).");
            return ExitCode::FAILURE;
        }
        let mut out = io::stdout().lock();
        for w in desktop.windows() {
            let mark = if w.active { "*" } else { " " };
            if writeln!(out, "{mark} {:<28} {}", w.desktop_file, w.caption).is_err() {
                break;
            }
        }
        return ExitCode::SUCCESS;
    }

    let mut assistant = Assistant::new(Speaker::new(args.mute, args.voice.clone()));
    let result = if args.text {
        run_text(&mut assistant)
    } else {
        run_voice(&args, &mut assistant)
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Tracks a yes/no question between one utterance and the next.
#[derive(Default)]
struct Conversation {
    pending: Option<Intent>,
}

enum Next {
    Done,
    /// Tuxie asked something; the reply doesn't need the wake word.
    ExpectReply,
    Quit,
}

impl Conversation {
    fn handle(&mut self, assistant: &mut Assistant, text: &str) -> Next {
        if let Some(intent) = self.pending.take() {
            if commands::is_yes(text) {
                return self.run(assistant, intent);
            }
            assistant.speaker.say("Okay, never mind.");
            return Next::Done;
        }
        self.run(assistant, commands::parse(text))
    }

    fn run(&mut self, assistant: &mut Assistant, intent: Intent) -> Next {
        match assistant.execute(intent) {
            Outcome::Continue => Next::Done,
            Outcome::Quit => Next::Quit,
            Outcome::Confirm(intent) => {
                self.pending = Some(intent);
                Next::ExpectReply
            }
        }
    }
}

/// Keyboard mode: handy for trying out commands without a microphone.
fn run_text(assistant: &mut Assistant) -> Result<(), String> {
    println!("Text mode. Type a command (e.g. \"what time is it\"), or \"goodbye\" to quit.");
    let stdin = io::stdin();
    let mut convo = Conversation::default();
    loop {
        print!("> ");
        io::stdout().flush().ok();
        let mut line = String::new();
        if stdin
            .lock()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?
            == 0
        {
            return Ok(());
        }
        if line.trim().is_empty() {
            continue;
        }
        if let Next::Quit = convo.handle(assistant, &line) {
            return Ok(());
        }
    }
}

fn find_model(explicit: Option<&PathBuf>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        return Ok(p.clone());
    }
    let mut candidates = Vec::new();
    if let Some(p) = std::env::var_os("TUXIE_MODEL") {
        candidates.push(PathBuf::from(p));
    }
    candidates.push(PathBuf::from("model"));
    if let Some(home) = std::env::var_os("HOME") {
        candidates.push(PathBuf::from(home).join(".local/share/tuxie/model"));
    }
    candidates.into_iter().find(|p| p.is_dir()).ok_or_else(|| {
        "no speech model found. Download one (e.g. vosk-model-small-en-us-0.15) from \
         https://alphacephei.com/vosk/models, unzip it, and pass its folder with --model, \
         or place it at ~/.local/share/tuxie/model"
            .to_string()
    })
}

/// Finds the wake word in `text` and returns what was said after it.
fn strip_wake_word<'a>(text: &'a str, wake: &str) -> Option<&'a str> {
    // Match whole words only, so "computers" or "recomputer" don't count.
    let padded = format!(" {text} ");
    let idx = padded.find(&format!(" {wake} "))?;
    let end = idx + wake.len() + 1; // index in `padded` just past the wake word
    Some(text.get(end.min(text.len())..).unwrap_or("").trim())
}

fn run_voice(args: &Args, assistant: &mut Assistant) -> Result<(), String> {
    let model_path = find_model(args.model.as_ref())?;
    vosk::set_log_level(vosk::LogLevel::Error);
    println!("Loading speech model from {} ...", model_path.display());
    let model = Model::new(model_path.to_string_lossy())
        .ok_or_else(|| format!("failed to load the Vosk model at {}", model_path.display()))?;
    let mut recognizer = Recognizer::new(&model, SAMPLE_RATE as f32)
        .ok_or("failed to create the speech recognizer")?;

    // Read the microphone on its own thread so audio keeps flowing while we
    // speak. Each chunk is timestamped, which lets us drop whatever the mic
    // picked up while Tuxie itself was talking.
    let mut mic = Microphone::open(args.device.as_deref()).map_err(|e| e.to_string())?;
    let (tx, rx) = mpsc::sync_channel::<(Instant, Vec<i16>)>(100);
    thread::spawn(move || loop {
        let mut chunk = vec![0i16; CHUNK_SAMPLES];
        if let Err(e) = mic.read(&mut chunk) {
            eprintln!("error: {e}");
            return; // dropping `tx` ends the main loop
        }
        if tx.send((Instant::now(), chunk)).is_err() {
            return;
        }
    });

    let wake = args.wake_word.to_lowercase();
    if args.no_wake_word {
        println!("Listening. Just say a command, e.g. \"what time is it\". Press Ctrl+C to quit.");
    } else {
        println!(
            "Listening. Say \"{wake}\" followed by a command, e.g. \"{wake}, what time is it\"."
        );
    }
    assistant.speaker.say("Tuxie is ready.");
    let mut convo = Conversation::default();

    let mut ignore_until = Instant::now();
    let mut awaiting_command_until: Option<Instant> = None;
    let mut last_partial = String::new();

    for (at, chunk) in rx {
        if at < ignore_until {
            continue;
        }
        let state = recognizer
            .accept_waveform(&chunk)
            .map_err(|e| format!("recognition failed: {e:?}"))?;

        if state != DecodingState::Finalized {
            if args.verbose {
                let partial = recognizer.partial_result().partial.to_string();
                if !partial.is_empty() && partial != last_partial {
                    print!("\r\x1b[2K  … {partial}");
                    io::stdout().flush().ok();
                    last_partial = partial;
                }
            }
            continue;
        }

        let heard = recognizer
            .result()
            .single()
            .map(|r| r.text.to_string())
            .unwrap_or_default();
        if args.verbose && !last_partial.is_empty() {
            print!("\r\x1b[2K");
        }
        last_partial.clear();
        if heard.is_empty() {
            continue;
        }

        let in_follow_up = awaiting_command_until.is_some_and(|t| Instant::now() < t);
        if !in_follow_up {
            // An unanswered question ("shut down?") expires with the follow-up window.
            convo.pending = None;
        }
        let command = if in_follow_up {
            // The wake word is optional here: "yes" and "computer, yes" both work.
            Some(strip_wake_word(&heard, &wake).unwrap_or(&heard))
        } else if args.no_wake_word {
            Some(heard.as_str())
        } else {
            strip_wake_word(&heard, &wake)
        };
        let Some(command) = command else {
            if args.verbose {
                println!("  (heard: {heard})");
            }
            continue;
        };
        awaiting_command_until = None;
        println!("you:  {heard}");

        if command.is_empty() {
            assistant.speaker.say("Yes?");
            awaiting_command_until = Some(Instant::now() + FOLLOW_UP_WINDOW);
        } else {
            match convo.handle(assistant, command) {
                Next::Done => {}
                Next::ExpectReply => {
                    awaiting_command_until = Some(Instant::now() + FOLLOW_UP_WINDOW)
                }
                Next::Quit => return Ok(()),
            }
        }

        // Forget anything recorded while we were talking.
        ignore_until = Instant::now();
        recognizer.reset();
    }
    Err("microphone stream ended".into())
}

#[cfg(test)]
mod tests {
    use super::strip_wake_word;

    #[test]
    fn wake_word_detection() {
        assert_eq!(
            strip_wake_word("computer what time is it", "computer"),
            Some("what time is it")
        );
        assert_eq!(
            strip_wake_word("hey computer open files", "computer"),
            Some("open files")
        );
        assert_eq!(strip_wake_word("computer", "computer"), Some(""));
        assert_eq!(
            strip_wake_word("okay jarvis lock the screen", "okay jarvis"),
            Some("lock the screen")
        );
        assert_eq!(
            strip_wake_word("i bought a new computers", "computer"),
            None
        );
        assert_eq!(strip_wake_word("what time is it", "computer"), None);
    }
}
