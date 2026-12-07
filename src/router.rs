//! Understanding commands the keyword rules don't recognise, with a small
//! local language model (Qwen 3, GGUF) run by llama.cpp, which is compiled
//! from source by the `llama-cpp-2` crate.
//!
//! The model is shown Tuxie's commands in a compact form plus worked
//! examples, and answers with lines such as `weather(Philadelphia, today)`
//! or `info(cpu_temperature)`. Those lines are checked and turned into
//! [`Intent`]s; anything else is ignored, so the model can never do more
//! than the listed commands. Commands that end the session (shut down,
//! restart, sleep, log out, lock) also need a matching word in what the
//! user actually said.
//!
//! The instructions and examples are processed once at startup. Each
//! request is appended after them and removed again afterwards, so it only
//! costs its own words.
//!
//! The model folder holds `model.gguf`. llama.cpp maps the file into memory
//! rather than copying it, so the model costs about its file size.

use std::num::NonZeroU32;
use std::path::Path;

use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::token::LlamaToken;

use crate::commands::{self, Intent, Level, Profile, Target, Volume};
use crate::desktop::{MediaCommand, PowerAction};
use crate::sysinfo::Topic;

const INSTRUCTIONS: &str = "\
You turn requests to a Linux voice assistant into commands. \
Reply with one command per line and nothing else.

Commands:
open(app)  open or switch to an app, website or folder
close(app)  close an app
play()  pause()  next()  previous()  control music and videos
now_playing()  say which song is playing
volume(up|down|mute|unmute|0-100)
brightness(up|down|0-100)
weather(city, today|tomorrow)  city may be empty
timer(duration, reminder)  reminder may be empty
info(topic)  topic is one of: cpu_temperature, cpu_usage, memory, disk, uptime, fan, battery, power_profile
power_profile(power-saver|balanced|performance)
wifi(on|off|status)
bluetooth(on|off)
time()  date()  joke()  lock()  screenshot()
shutdown()  restart()  suspend()  logout()
youtube(query)  search YouTube
search(query)  search the web; use for any other question
none()  not a request for the assistant";

/// Worked examples, shown to the model as earlier turns of the conversation.
const EXAMPLES: &[(&str, &str)] = &[
    ("how hot is my processor", "info(cpu_temperature)"),
    ("is my ram almost full", "info(memory)"),
    ("crank up the music a little", "volume(up)"),
    ("i can barely see the screen", "brightness(up)"),
    (
        "do i need an umbrella in seattle tomorrow",
        "weather(Seattle, tomorrow)",
    ),
    (
        "fire up spotify and put some music on",
        "open(spotify)\nplay()",
    ),
    ("wake me in half an hour", "timer(30 minutes, )"),
    ("i want to save battery", "power_profile(power-saver)"),
    (
        "who won the world cup in 2018",
        "search(who won the world cup in 2018)",
    ),
    ("get rid of the terminal", "close(terminal)"),
    ("restart firefox", "close(firefox)\nopen(firefox)"),
    ("how long has this machine been running", "info(uptime)"),
    ("am i online", "wifi(status)"),
    ("what's playing right now", "now_playing()"),
    ("i'm going to bed, turn the computer off", "shutdown()"),
    ("the cat walked across the keyboard", "none()"),
];

/// Room for the instructions, examples and one request.
const CONTEXT_TOKENS: u32 = 2048;
const BATCH_TOKENS: usize = 512;
const MAX_REPLY_TOKENS: usize = 48;

pub struct Router {
    model: &'static LlamaModel,
    ctx: LlamaContext<'static>,
    /// How many tokens of instructions and examples are in the cache.
    primed_len: i32,
}

fn turn(role: &str, text: &str) -> String {
    format!("<|im_start|>{role}\n{text}<|im_end|>\n")
}

/// Qwen 3 "thinks" aloud first unless handed an empty thought.
const REPLY_START: &str = "<|im_start|>assistant\n<think>\n\n</think>\n\n";

impl Router {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let err =
            |what: &str, e: &dyn std::fmt::Display| format!("{what} ({}): {e}", dir.display());
        // llama.cpp's backend and model live for the rest of the program
        // (the context borrows the model), so they are leaked on purpose.
        let mut backend = LlamaBackend::init().map_err(|e| err("can't start llama.cpp", &e))?;
        backend.void_logs();
        let backend: &'static LlamaBackend = Box::leak(Box::new(backend));
        let model = LlamaModel::load_from_file(
            backend,
            dir.join("model.gguf"),
            &LlamaModelParams::default(),
        )
        .map_err(|e| err("can't load model.gguf", &e))?;
        let model: &'static LlamaModel = Box::leak(Box::new(model));
        // All hardware threads: measured fastest (0.6 s vs 1.0 s with one per core).
        let threads = std::env::var("TUXIE_THREADS")
            .ok()
            .and_then(|t| t.parse().ok())
            .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()) as i32);
        let params = LlamaContextParams::default()
            .with_n_ctx(NonZeroU32::new(CONTEXT_TOKENS))
            .with_n_batch(BATCH_TOKENS as u32)
            .with_n_threads(threads)
            .with_n_threads_batch(threads);
        let ctx = model
            .new_context(backend, params)
            .map_err(|e| err("can't create a llama.cpp context", &e))?;
        let mut router = Router {
            model,
            ctx,
            primed_len: 0,
        };
        router.prime().map_err(|e| err("model failed", &e))?;
        Ok(router)
    }

    fn tokenize(&self, text: &str) -> Vec<LlamaToken> {
        self.model.vocab().tokenize(text.as_bytes(), false, true)
    }

    /// Feeds `tokens` starting at position `start`. Returns whether the
    /// last token's prediction is ready.
    fn feed(&mut self, tokens: &[LlamaToken], start: i32, want_last: bool) -> Result<(), String> {
        for (c, chunk) in tokens.chunks(BATCH_TOKENS).enumerate() {
            let mut batch = LlamaBatch::new(chunk.len(), 1);
            let last_chunk = (c + 1) * BATCH_TOKENS >= tokens.len();
            for (i, &t) in chunk.iter().enumerate() {
                let pos = start + (c * BATCH_TOKENS + i) as i32;
                let logits = want_last && last_chunk && i == chunk.len() - 1;
                batch.add(t, pos, &[0], logits).map_err(|e| e.to_string())?;
            }
            self.ctx.decode(&mut batch).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Processes the instructions and examples once.
    fn prime(&mut self) -> Result<(), String> {
        let mut prompt = turn("system", INSTRUCTIONS);
        for (said, reply) in EXAMPLES {
            prompt.push_str(&turn("user", said));
            prompt.push_str(REPLY_START);
            prompt.push_str(reply);
            prompt.push_str("<|im_end|>\n");
        }
        let tokens = self.tokenize(&prompt);
        self.feed(&tokens, 0, false)?;
        self.primed_len = tokens.len() as i32;
        Ok(())
    }

    /// The model's raw answer for `text` (shown by `--route`).
    pub fn generate(&mut self, text: &str) -> Result<String, String> {
        // Forget the previous request, keeping the instructions.
        self.ctx
            .clear_kv_cache_seq(Some(0), Some(self.primed_len as u32), None)
            .map_err(|e| e.to_string())?;
        let prompt = format!("{}{REPLY_START}", turn("user", text.trim()));
        let tokens = self.tokenize(&prompt);
        self.feed(&tokens, self.primed_len, true)?;
        let vocab = self.model.vocab();
        let mut reply = Vec::new();
        let start = self.primed_len + tokens.len() as i32;
        for pos in (start..).take(MAX_REPLY_TOKENS) {
            // Greedy: the most likely next token. The last batch had its
            // prediction at its final position.
            let logits = self.ctx.get_logits_ith(-1);
            let next = logits
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .map(|(i, _)| LlamaToken(i as i32))
                .ok_or("no prediction")?;
            if vocab.is_eog(next) {
                break;
            }
            reply.push(next);
            self.feed(&[next], pos, true)?;
        }
        Ok(
            String::from_utf8_lossy(&vocab.detokenize(&reply, true, false))
                .trim()
                .to_string(),
        )
    }

    /// What to do for `text`. Empty if the model found nothing to do.
    pub fn route(&mut self, text: &str) -> Vec<Intent> {
        match self.generate(text) {
            Ok(out) => to_intents(&out, text),
            Err(e) => {
                eprintln!("warning: command model failed: {e}");
                Vec::new()
            }
        }
    }
}

/// One `name(arg, arg)` line from the model.
#[derive(Debug, PartialEq)]
pub struct Call {
    pub name: String,
    pub args: Vec<String>,
}

pub fn parse_calls(output: &str) -> Vec<Call> {
    output
        .lines()
        .filter_map(|line| {
            let line = line.trim().trim_end_matches(';');
            let (name, rest) = line.split_once('(')?;
            let inner = rest.strip_suffix(')')?;
            let args = if inner.trim().is_empty() {
                Vec::new()
            } else {
                inner
                    .split(',')
                    .map(|a| a.trim().trim_matches(['"', '\'']).to_string())
                    .collect()
            };
            Some(Call {
                name: name.trim().to_lowercase(),
                args,
            })
        })
        .collect()
}

/// Turns the model's answer into intents, dropping anything invalid or unsafe.
pub fn to_intents(output: &str, said: &str) -> Vec<Intent> {
    let mut intents: Vec<Intent> = Vec::new();
    for call in parse_calls(output) {
        if let Some(i) = to_intent(&call, said) {
            if !intents.contains(&i) {
                intents.push(i);
            }
        }
    }
    intents
}

/// Whether `said` contains any of `words` (at a word start).
fn said_any(said: &str, words: &[&str]) -> bool {
    let s = format!(" {} ", commands::clean(said));
    words.iter().any(|w| s.contains(&format!(" {w}")))
}

pub fn to_intent(call: &Call, said: &str) -> Option<Intent> {
    let arg = |i: usize| call.args.get(i).map(|a| a.trim()).filter(|a| !a.is_empty());
    let level = |a: &str| match a {
        "up" => Some(Level::Up),
        "down" => Some(Level::Down),
        n => n
            .trim_end_matches('%')
            .parse::<u32>()
            .ok()
            .map(|n| Level::Set(n.min(100))),
    };
    // Ending the session needs the user to have said so, not just the model.
    let power = |action, words: &[&str]| {
        said_any(said, words).then_some(Intent::Power {
            action,
            confirmed: false,
        })
    };
    Some(match call.name.as_str() {
        "open" => Intent::Open {
            target: commands::clean(arg(0)?),
            new_window: false,
        },
        "close" => Intent::Close(Target::App(commands::clean(arg(0)?))),
        "play" => Intent::Media(MediaCommand::Play),
        "pause" => Intent::Media(MediaCommand::Pause),
        "next" => Intent::Media(MediaCommand::Next),
        "previous" => Intent::Media(MediaCommand::Previous),
        "now_playing" => Intent::NowPlaying,
        "volume" => Intent::Volume(match arg(0)? {
            "mute" => Volume::Mute,
            "unmute" => Volume::Unmute,
            a => Volume::Change(level(a)?),
        }),
        "brightness" => Intent::Brightness(level(arg(0)?)?),
        "weather" => Intent::Weather {
            place: arg(0).map(str::to_string),
            tomorrow: arg(1) == Some("tomorrow"),
        },
        "timer" => match commands::parse(&format!("set a timer for {}", arg(0)?)) {
            Intent::Timer {
                seconds, spoken, ..
            } => Intent::Timer {
                seconds,
                spoken,
                reminder: arg(1).map(str::to_string),
            },
            _ => return None,
        },
        "info" => match arg(0)? {
            "battery" | "charging" => Intent::Battery,
            "internet" | "network" | "wifi" => Intent::WifiStatus,
            "power_profile" => Intent::PowerProfile(None),
            t => Intent::SystemInfo(Topic::from_id(t)?),
        },
        "power_profile" => Intent::PowerProfile(Some(Profile::from_id(arg(0)?)?)),
        "internet" | "network" | "connection" => Intent::WifiStatus,
        "wifi" => match arg(0)? {
            "on" => Intent::Wifi(true),
            "off" => Intent::Wifi(false),
            "status" => Intent::WifiStatus,
            _ => return None,
        },
        "bluetooth" => match arg(0)? {
            "on" => Intent::Bluetooth(true),
            "off" => Intent::Bluetooth(false),
            _ => return None,
        },
        "time" => Intent::Time,
        "date" => Intent::Date,
        "joke" => Intent::Joke,
        "screenshot" => Intent::Screenshot,
        "lock" => said_any(said, &["lock"]).then_some(Intent::Lock)?,
        "suspend" => {
            said_any(said, &["sleep", "suspend", "hibernate"]).then_some(Intent::Suspend)?
        }
        "shutdown" => power(
            PowerAction::Shutdown,
            &["shut", "power off", "turn off", "switch off"],
        )?,
        "restart" => power(PowerAction::Restart, &["restart", "reboot"])?,
        "logout" => power(
            PowerAction::Logout,
            &["log out", "logout", "sign out", "log off"],
        )?,
        "youtube" => Intent::YouTube(arg(0)?.to_string()),
        "search" => {
            let q = call.args.join(", ");
            if q.trim().is_empty() {
                return None;
            }
            Intent::Search(q.trim().to_string())
        }
        // The model sometimes calls an info topic directly: uptime().
        other => Intent::SystemInfo(Topic::from_id(other)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_maps_calls() {
        let out = "open(Spotify)\nplay()\nweather(Philadelphia, tomorrow)\ninfo(cpu_temperature)\nvolume(40)";
        assert_eq!(
            to_intents(out, "whatever"),
            vec![
                Intent::Open {
                    target: "spotify".into(),
                    new_window: false
                },
                Intent::Media(MediaCommand::Play),
                Intent::Weather {
                    place: Some("Philadelphia".into()),
                    tomorrow: true
                },
                Intent::SystemInfo(Topic::CpuTemperature),
                Intent::Volume(Volume::Change(Level::Set(40))),
            ]
        );
        assert_eq!(
            to_intents("timer(10 minutes, take the pizza out)", ""),
            vec![Intent::Timer {
                seconds: 600,
                spoken: "10 minutes".into(),
                reminder: Some("take the pizza out".into())
            }]
        );
    }

    #[test]
    fn drops_unknown_and_unbacked_power_commands() {
        assert!(to_intents("delete_everything()\nnone()\nsearch()", "x").is_empty());
        assert_eq!(
            to_intents("uptime()", "x"),
            vec![Intent::SystemInfo(Topic::Uptime)]
        );
        // The model alone can't turn the computer off...
        assert!(to_intents("shutdown()\nsuspend()\nlock()", "kill firefox").is_empty());
        // ...but it can when the user said so (and shutting down still asks first).
        assert_eq!(
            to_intents("shutdown()", "please switch off the laptop"),
            vec![Intent::Power {
                action: PowerAction::Shutdown,
                confirmed: false
            }]
        );
    }
}
