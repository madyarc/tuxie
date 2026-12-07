//! Tuxie: a small offline voice assistant for Linux.
//!
//! Pipeline: microphone -> Vosk speech-to-text -> wake word check ->
//! keyword-based command matching -> action + spoken reply.

mod actions;
mod apps;
mod audio;
mod commands;
mod desktop;
mod piper;
mod power;
mod router;
mod speech;
mod stt;
mod sysinfo;
mod util;
mod weather;
mod whisper;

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
use stt::{TimedWord, Transcriber, VoskTranscriber};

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

    /// Piper voice folder (voice.onnx, voice.onnx.json) for natural speech.
    /// Defaults to $TUXIE_VOICE, then ~/.local/share/tuxie/voice.
    #[arg(long)]
    piper_voice: Option<PathBuf>,

    /// Speak with espeak even if a Piper voice is installed.
    #[arg(long)]
    espeak: bool,

    /// Voice for espeak-ng / espeak (e.g. "en-us", "en-gb", "en-us+f3").
    #[arg(long, default_value = "en-us")]
    voice: String,

    /// Speaking rate in words per minute (espeak-ng). Lower is clearer.
    #[arg(long, default_value_t = 150)]
    rate: u32,

    /// Extra pause between words, in units of 10 ms (espeak-ng), so words
    /// don't run together.
    #[arg(long, default_value_t = 3)]
    word_gap: u32,

    /// Type commands instead of speaking them (no microphone or model needed).
    #[arg(short, long)]
    text: bool,

    /// Show everything that is heard, not just commands.
    #[arg(short, long)]
    verbose: bool,

    /// Whisper model folder for transcribing commands (config.json,
    /// tokenizer.json, model.safetensors). Defaults to $TUXIE_WHISPER, then
    /// ~/.local/share/tuxie/whisper. Without one, Vosk transcribes commands.
    #[arg(long)]
    whisper: Option<PathBuf>,

    /// Language model folder (model.gguf, a Qwen 3 model), used to understand
    /// commands the built-in rules don't. Defaults to $TUXIE_ROUTER, then
    /// ~/.local/share/tuxie/brain. Without one, unknown questions go to a web search.
    #[arg(long)]
    router: Option<PathBuf>,

    /// Show what the rules and the language model make of TEXT, then exit.
    #[arg(long, value_name = "TEXT")]
    route: Option<String>,

    /// List the installed apps Tuxie can open, then exit.
    #[arg(long)]
    list_apps: bool,

    /// List the open windows Tuxie can see, then exit.
    #[arg(long)]
    list_windows: bool,
}

/// After saying only the wake word, how long to wait for the command.
const FOLLOW_UP_WINDOW: Duration = Duration::from_secs(8);
/// Longest stretch of speech kept while waiting for a pause (30 s).
const MAX_UTTERANCE_SAMPLES: usize = SAMPLE_RATE as usize * 30;
/// 100 ms of audio per chunk.
const CHUNK_SAMPLES: usize = SAMPLE_RATE as usize / 10;

fn main() -> ExitCode {
    let args = Args::parse();
    if let Some(text) = &args.route {
        let Some(dir) = find_router(args.router.as_ref()) else {
            eprintln!("No language model found (run ./setup.sh).");
            return ExitCode::FAILURE;
        };
        let mut router = match router::Router::load(&dir) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
        };
        // "-" reads one sentence per line from stdin (the model loads once).
        let lines: Vec<String> = if text == "-" {
            io::stdin().lines().map_while(Result::ok).collect()
        } else {
            vec![text.clone()]
        };
        for text in lines.iter().filter(|l| !l.trim().is_empty()) {
            println!("{text}");
            println!("  rules: {:?}", commands::parse_all(text));
            let started = std::time::Instant::now();
            match router.generate(text) {
                Ok(out) => {
                    println!(
                        "  model ({} ms): {}",
                        started.elapsed().as_millis(),
                        out.replace('\n', " | ")
                    );
                    for call in router::parse_calls(&out) {
                        println!("    {} -> {:?}", call.name, router::to_intent(&call, text));
                    }
                }
                Err(e) => eprintln!("error: {e}"),
            }
        }
        return ExitCode::SUCCESS;
    }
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

    let piper_dir = if args.espeak {
        None
    } else {
        find_piper_voice(args.piper_voice.as_ref())
    };
    let mut assistant = Assistant::new(Speaker::new(
        args.mute,
        speech::Voice {
            name: args.voice.clone(),
            rate: args.rate,
            word_gap: args.word_gap,
        },
        piper_dir.as_deref(),
    ));
    let router = match find_router(args.router.as_ref()) {
        Some(dir) => {
            println!("Loading language model from {} ...", dir.display());
            match router::Router::load(&dir) {
                Ok(r) => Some(r),
                Err(e) => {
                    eprintln!("warning: {e}; continuing with the built-in rules only");
                    None
                }
            }
        }
        None => None,
    };
    let convo = Conversation {
        pending: None,
        router,
        verbose: args.verbose,
    };
    let result = if args.text {
        run_text(&mut assistant, convo)
    } else {
        run_voice(&args, &mut assistant, convo)
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Tracks a yes/no question between one utterance and the next, and
/// decides what each sentence means.
struct Conversation {
    pending: Option<Intent>,
    /// Understands what the rules don't. Optional: Tuxie works without it.
    router: Option<router::Router>,
    verbose: bool,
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
        for intent in self.understand(text) {
            match self.run(assistant, intent) {
                Next::Done => {}
                // Stop at a question or quit; drop the rest.
                other => return other,
            }
        }
        Next::Done
    }

    /// Rules first (fast, predictable); the language model only when they fail.
    fn understand(&mut self, text: &str) -> Vec<Intent> {
        let intents = commands::parse_all(text);
        if !matches!(intents.as_slice(), [Intent::Unknown(_)]) {
            return intents;
        }
        let Some(router) = self.router.as_mut() else {
            return intents;
        };
        let started = std::time::Instant::now();
        let routed = router.route(text);
        if self.verbose {
            println!(
                "  (language model: {routed:?} in {} ms)",
                started.elapsed().as_millis()
            );
        }
        if !routed.is_empty() {
            return routed;
        }
        // Nothing fits: a longer sentence is probably a question for the web.
        let cleaned = commands::clean(text);
        if cleaned.split_whitespace().count() >= 3 {
            vec![Intent::Search(cleaned)]
        } else {
            intents
        }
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
fn run_text(assistant: &mut Assistant, mut convo: Conversation) -> Result<(), String> {
    println!("Text mode. Type a command (e.g. \"what time is it\"), or \"goodbye\" to quit.");
    let stdin = io::stdin();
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

fn find_router(explicit: Option<&PathBuf>) -> Option<PathBuf> {
    find_model_dir(explicit, "TUXIE_ROUTER", "brain", "model.gguf")
}

fn find_piper_voice(explicit: Option<&PathBuf>) -> Option<PathBuf> {
    find_model_dir(explicit, "TUXIE_VOICE", "voice", "voice.onnx")
}

fn find_whisper(explicit: Option<&PathBuf>) -> Option<PathBuf> {
    find_model_dir(explicit, "TUXIE_WHISPER", "whisper", "model.safetensors")
}

/// `explicit`, else $`env`, else ~/.local/share/tuxie/`name`: the first containing `file`.
fn find_model_dir(
    explicit: Option<&PathBuf>,
    env: &str,
    name: &str,
    file: &str,
) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(p.clone());
    }
    let env = std::env::var_os(env).map(PathBuf::from);
    let home =
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/tuxie").join(name));
    [env, home]
        .into_iter()
        .flatten()
        .find(|p| p.join(file).is_file())
}

/// Finds the wake word in `text` and returns what was said after it.
fn strip_wake_word<'a>(text: &'a str, wake: &str) -> Option<&'a str> {
    // Match whole words only, so "computers" or "recomputer" don't count.
    let padded = format!(" {text} ");
    let idx = padded.find(&format!(" {wake} "))?;
    let end = idx + wake.len() + 1; // index in `padded` just past the wake word
    Some(text.get(end.min(text.len())..).unwrap_or("").trim())
}

fn run_voice(
    args: &Args,
    assistant: &mut Assistant,
    mut convo: Conversation,
) -> Result<(), String> {
    let model_path = find_model(args.model.as_ref())?;
    vosk::set_log_level(vosk::LogLevel::Error);
    println!("Loading speech model from {} ...", model_path.display());
    let model = Model::new(model_path.to_string_lossy())
        .ok_or_else(|| format!("failed to load the Vosk model at {}", model_path.display()))?;
    let wake = args.wake_word.to_lowercase();

    // Stage 1 runs all the time and only has to spot the wake word.
    // (A wake-word-only grammar would be cheaper, but it mistakes other
    // speech for the wake word far too often.)
    let mut spotter = Recognizer::new(&model, SAMPLE_RATE as f32)
        .ok_or("failed to create the speech recognizer")?;
    spotter.set_words(true);
    // Stage 2 transcribes just the command.
    let mut transcriber: Box<dyn Transcriber> = match find_whisper(args.whisper.as_ref()) {
        Some(dir) => {
            println!("Loading Whisper model from {} ...", dir.display());
            Box::new(whisper::WhisperTranscriber::load(&dir)?)
        }
        None => {
            println!("No Whisper model found; using Vosk for commands too (run ./setup.sh for better accuracy).");
            Box::new(VoskTranscriber::new(&model).ok_or("failed to create the speech recognizer")?)
        }
    };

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

    if args.no_wake_word {
        println!("Listening. Just say a command, e.g. \"what time is it\". Press Ctrl+C to quit.");
    } else {
        println!(
            "Listening. Say \"{wake}\" followed by a command, e.g. \"{wake}, what time is it\"."
        );
    }
    assistant.speaker.say("Tuxie is ready.");

    // Audio recorded while Tuxie itself was talking, which must not be
    // mistaken for the user. (Audio recorded while it was only thinking is kept.)
    let mut speaking = (Instant::now(), Instant::now());
    let mut awaiting_command_until: Option<Instant> = None;
    // Everything heard since the last pause, so the command can be cut out of it.
    let mut utterance: Vec<i16> = Vec::new();
    // Vosk's word times count from when it started, even across resets, so
    // track where the current utterance begins on that clock.
    let mut fed_samples = 0usize;
    let mut utterance_offset = 0.0f32;

    for (at, chunk) in rx {
        if at >= speaking.0 && at < speaking.1 {
            continue;
        }
        if utterance.is_empty() {
            utterance_offset = fed_samples as f32 / SAMPLE_RATE as f32;
        }
        utterance.extend_from_slice(&chunk);
        fed_samples += chunk.len();
        let state = spotter
            .accept_waveform(&chunk)
            .map_err(|e| format!("recognition failed: {e:?}"))?;
        if state != DecodingState::Finalized {
            if utterance.len() > MAX_UTTERANCE_SAMPLES {
                // Endless noise without a pause: start over rather than grow forever.
                spotter.reset();
                utterance.clear();
            }
            continue;
        }

        let words: Vec<TimedWord> = spotter
            .result()
            .single()
            .map(|r| {
                r.result
                    .iter()
                    .map(|w| TimedWord {
                        word: w.word.to_string(),
                        start: w.start - utterance_offset,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let audio = std::mem::take(&mut utterance);
        if words.is_empty() {
            continue; // silence or noise
        }

        let in_follow_up = awaiting_command_until.is_some_and(|t| Instant::now() < t);
        if !in_follow_up {
            // An unanswered question ("shut down?") expires with the follow-up window.
            convo.pending = None;
        }
        let wake_required = !(in_follow_up || args.no_wake_word);
        let start = match (stt::find_wake(&words, &wake), wake_required) {
            (
                Some(stt::Wake {
                    followed: false, ..
                }),
                _,
            ) => {
                // Just the wake word: ask for the command.
                if args.verbose {
                    println!("you:  {wake}");
                }
                let from = Instant::now();
                assistant.speaker.say("Yes?");
                speaking = (from, Instant::now());
                awaiting_command_until = Some(Instant::now() + FOLLOW_UP_WINDOW);
                spotter.reset();
                continue;
            }
            // Start a little before the wake word, so an imprecise timestamp
            // can't clip the command; the wake word is removed from the text.
            (Some(w), _) => stt::sample_at(w.start - 0.2, audio.len()),
            (None, false) => 0,
            (None, true) => {
                if args.verbose {
                    let heard: Vec<&str> = words.iter().map(|w| w.word.as_str()).collect();
                    println!("  (heard without the wake word: {})", heard.join(" "));
                }
                continue;
            }
        };
        awaiting_command_until = None;

        let started = Instant::now();
        let text = transcriber.transcribe(&audio[start..]);
        // "Computer.Bye" -> "computer bye": a dot right after the wake word is a separator.
        let text = commands::clean(&text).replacen(&format!("{wake}."), &format!("{wake} "), 1);
        let command = strip_wake_word(&text, &wake)
            .unwrap_or(&text)
            .trim()
            .to_string();
        if args.verbose {
            println!("  (transcribed in {} ms)", started.elapsed().as_millis());
        }
        let from = Instant::now();
        if command.is_empty() {
            assistant.speaker.say("Sorry, I didn't catch that.");
        } else {
            println!("you:  {command}");
            match convo.handle(assistant, &command) {
                Next::Done => {}
                Next::ExpectReply => {
                    awaiting_command_until = Some(Instant::now() + FOLLOW_UP_WINDOW)
                }
                Next::Quit => return Ok(()),
            }
        }

        speaking = (from, Instant::now());
        spotter.reset();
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
