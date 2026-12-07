//! Turning recognised text into actions.
//!
//! Recognition is plain keyword/pattern matching: [`parse`] maps a sentence
//! to an [`Intent`], and [`execute`] carries it out. To add a command, add a
//! variant to `Intent`, a pattern in `parse`, and a branch in `execute`.

use std::path::PathBuf;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{Datelike, Local};

use crate::speech::Speaker;
use crate::util::{in_path, parse_number, run_quiet, spawn_detached, speak_number};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Volume {
    Up,
    Down,
    Set(u32),
    Mute,
    Unmute,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Intent {
    Quit,
    Help,
    Greeting,
    HowAreYou,
    Name,
    Thanks,
    Time,
    Date,
    Timer { seconds: u64, spoken: String },
    Math { a: f64, op: Op, b: f64 },
    Open(String),
    Search(String),
    Volume(Volume),
    Battery,
    Lock,
    Screenshot,
    Joke,
    Unknown(String),
}

/// What the main loop should do after a command.
pub enum Outcome {
    Continue,
    Quit,
}

/// Lowercases, drops punctuation and filler words like "please".
fn normalise(text: &str) -> String {
    let cleaned: String = text
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '\'' || c == '.' {
                c
            } else {
                ' '
            }
        })
        .collect();
    let mut s = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    s = s.replace("what's", "what is").replace("who's", "who is");
    for prefix in [
        "please ",
        "can you ",
        "could you ",
        "would you ",
        "will you ",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.to_string();
        }
    }
    if let Some(rest) = s.strip_suffix(" please") {
        s = rest.to_string();
    }
    s
}

/// Returns the rest of `s` after the first matching prefix.
fn after<'a>(s: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    prefixes
        .iter()
        .find_map(|p| s.strip_prefix(p))
        .map(str::trim)
}

pub fn parse(text: &str) -> Intent {
    let s = normalise(text);
    let words: Vec<&str> = s.split_whitespace().collect();
    let has = |w: &str| words.contains(&w);
    let has_any = |ws: &[&str]| ws.iter().any(|w| words.contains(w));

    match s.as_str() {
        "stop" | "exit" | "quit" | "goodbye" | "good bye" | "bye" | "stop listening"
        | "go to sleep" => return Intent::Quit,
        "hello" | "hi" | "hey" | "hey there" | "hello there" | "good morning"
        | "good afternoon" | "good evening" => return Intent::Greeting,
        "thanks" | "thank you" | "thank you very much" | "cheers" => return Intent::Thanks,
        _ => {}
    }

    if s.contains("what can you do") || has("help") {
        return Intent::Help;
    }
    if s.contains("how are you") {
        return Intent::HowAreYou;
    }
    if s.contains("your name") || s.contains("who are you") {
        return Intent::Name;
    }
    if has("joke") || s.contains("make me laugh") {
        return Intent::Joke;
    }
    if has("battery") {
        return Intent::Battery;
    }
    if has("lock") && has_any(&["screen", "computer", "session"]) {
        return Intent::Lock;
    }
    if has("screenshot") || s.contains("screen shot") {
        return Intent::Screenshot;
    }
    if let Some(v) = parse_volume(&s, &words) {
        return Intent::Volume(v);
    }
    if has("timer") || s.starts_with("remind me in") || s.starts_with("wake me in") {
        if let Some((seconds, spoken)) = parse_duration(&words) {
            return Intent::Timer { seconds, spoken };
        }
    }
    if let Some(rest) = after(&s, &["open ", "launch ", "start ", "run "]) {
        let app = rest
            .trim_start_matches("the ")
            .trim_start_matches("my ")
            .trim();
        if !app.is_empty() {
            return Intent::Open(app.to_string());
        }
    }
    if let Some(q) = after(
        &s,
        &[
            "search for ",
            "search the web for ",
            "search ",
            "google ",
            "look up ",
        ],
    ) {
        if !q.is_empty() {
            return Intent::Search(q.to_string());
        }
    }
    if has("time") && !has_any(&["timer", "times"]) {
        return Intent::Time;
    }
    if has("date") || s.contains("what day") || s.contains("which day") {
        return Intent::Date;
    }
    if let Some(rest) = after(&s, &["what is ", "calculate ", "how much is "]) {
        if let Some(m) = parse_math(rest) {
            return m;
        }
    }
    // A question we can't answer ourselves: hand it to a web search.
    if let Some(q) = after(
        &s,
        &["what is ", "who is ", "what are ", "who are ", "where is "],
    ) {
        if !q.is_empty() {
            return Intent::Search(s.clone());
        }
    }
    Intent::Unknown(s)
}

fn parse_volume(s: &str, words: &[&str]) -> Option<Volume> {
    let has_any = |ws: &[&str]| ws.iter().any(|w| words.contains(w));
    if has_any(&["unmute"]) {
        return Some(Volume::Unmute);
    }
    if has_any(&["mute", "silence"]) {
        return Some(Volume::Mute);
    }
    if !has_any(&["volume", "louder", "quieter", "sound"]) {
        return None;
    }
    if let Some(pos) = words.iter().position(|w| *w == "to") {
        if let Some((n, _)) = parse_number(&words[pos + 1..]) {
            return Some(Volume::Set(n.clamp(0.0, 150.0) as u32));
        }
    }
    if has_any(&["up", "increase", "raise", "louder", "higher"]) {
        Some(Volume::Up)
    } else if has_any(&["down", "decrease", "lower", "quieter", "reduce"]) {
        Some(Volume::Down)
    } else if s.contains("turn off") {
        Some(Volume::Mute)
    } else {
        None
    }
}

/// Finds "<number> <unit>" pairs, e.g. "one minute and thirty seconds".
fn parse_duration(words: &[&str]) -> Option<(u64, String)> {
    let mut total = 0u64;
    let mut parts = Vec::new();
    let mut i = 0;
    while i < words.len() {
        // "a timer" isn't "one timer": only treat "a"/"an" as a number before a unit.
        if let Some((n, used)) = parse_number(&words[i..]) {
            if let Some(unit) = words.get(i + used) {
                let mult = match unit.trim_end_matches('s') {
                    "second" | "sec" => Some(1),
                    "minute" | "min" => Some(60),
                    "hour" => Some(3600),
                    _ => None,
                };
                if let Some(mult) = mult {
                    total += (n * mult as f64) as u64;
                    parts.push(format!("{} {}", speak_number(n), unit));
                    i += used + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    (total > 0).then(|| (total, parts.join(" and ")))
}

fn parse_math(expr: &str) -> Option<Intent> {
    let words: Vec<&str> = expr.split_whitespace().collect();
    let (a, used_a) = parse_number(&words)?;
    let rest = &words[used_a..];
    let (op, op_len) = match rest {
        ["plus", ..] | ["add", ..] => (Op::Add, 1),
        ["minus", ..] => (Op::Sub, 1),
        ["times", ..] | ["x", ..] => (Op::Mul, 1),
        ["multiplied", "by", ..] => (Op::Mul, 2),
        ["divided", "by", ..] => (Op::Div, 2),
        ["over", ..] => (Op::Div, 1),
        _ => return None,
    };
    let (b, used_b) = parse_number(&rest[op_len..])?;
    (used_a + op_len + used_b == words.len()).then_some(Intent::Math { a, op, b })
}

const JOKES: &[&str] = &[
    "Why do programmers prefer dark mode? Because light attracts bugs.",
    "There are ten kinds of people in the world. Those who understand binary, and those who don't.",
    "I would tell you a UDP joke, but you might not get it.",
    "Why did the Linux user break up with their partner? There was no commitment, only pull requests.",
    "How many programmers does it take to change a light bulb? None. That's a hardware problem.",
    "A SQL query walks into a bar, goes up to two tables and asks: can I join you?",
    "Why was the computer cold? It left its Windows open.",
];

const HELP: &str = "I can tell you the time or date, set timers, do simple maths, \
open apps and folders, search the web, change the volume, check the battery, \
lock the screen, take a screenshot, or tell a joke. Say goodbye to stop me.";

pub fn execute(intent: Intent, speaker: &Speaker) -> Outcome {
    let say = |t: &str| speaker.say(t);
    match intent {
        Intent::Quit => {
            say("Goodbye!");
            return Outcome::Quit;
        }
        Intent::Help => say(HELP),
        Intent::Greeting => say("Hello! What can I do for you?"),
        Intent::HowAreYou => say("I'm running smoothly, thanks for asking."),
        Intent::Name => {
            say("I'm Tuxie, a small voice assistant running entirely on your computer.")
        }
        Intent::Thanks => say("You're welcome."),
        Intent::Time => say(&format!("It's {}.", Local::now().format("%-I:%M %p"))),
        Intent::Date => {
            let now = Local::now();
            say(&format!(
                "Today is {}, {} {}{}.",
                now.format("%A"),
                now.format("%B"),
                now.day(),
                ordinal(now.day())
            ))
        }
        Intent::Timer { seconds, spoken } => {
            say(&format!("Timer set for {spoken}."));
            let speaker = speaker.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_secs(seconds));
                spawn_detached(
                    "notify-send",
                    &[
                        "-a",
                        "Tuxie",
                        "Timer finished",
                        &format!("Your {spoken} timer is done."),
                    ],
                );
                speaker.say(&format!("Your {spoken} timer is done."));
            });
        }
        Intent::Math { a, op, b } => {
            let r = match op {
                Op::Add => a + b,
                Op::Sub => a - b,
                Op::Mul => a * b,
                Op::Div if b == 0.0 => {
                    say("I can't divide by zero.");
                    return Outcome::Continue;
                }
                Op::Div => a / b,
            };
            say(&format!("That's {}.", speak_number(r)));
        }
        Intent::Open(app) => match open_app(&app) {
            true => say(&format!("Opening {app}.")),
            false => say(&format!("Sorry, I couldn't find an app called {app}.")),
        },
        Intent::Search(q) => {
            let url = format!("https://duckduckgo.com/?q={}", url_encode(&q));
            match spawn_detached("xdg-open", &[&url]) {
                true => say(&format!("Searching the web for {q}.")),
                false => say("Sorry, I couldn't open a web browser."),
            }
        }
        Intent::Volume(v) => match set_volume(v) {
            true => say(match v {
                Volume::Up => "Volume up.",
                Volume::Down => "Volume down.",
                Volume::Set(_) => "Volume set.",
                Volume::Mute => "Muted.",
                Volume::Unmute => "Unmuted.",
            }),
            false => say("Sorry, I couldn't change the volume."),
        },
        Intent::Battery => say(&battery_status()),
        Intent::Lock => {
            if !run_quiet("loginctl", &["lock-session"]) {
                say("Sorry, I couldn't lock the screen.");
            }
        }
        Intent::Screenshot => {
            let ok = (in_path("spectacle") && spawn_detached("spectacle", &["-b", "-f", "-n"]))
                || (in_path("gnome-screenshot") && spawn_detached("gnome-screenshot", &[]))
                || (in_path("grim") && spawn_detached("grim", &[]));
            say(if ok {
                "Screenshot taken."
            } else {
                "Sorry, I don't know how to take a screenshot here."
            });
        }
        Intent::Joke => {
            let n = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0);
            say(JOKES[n as usize % JOKES.len()]);
        }
        Intent::Unknown(_) => {
            say("Sorry, I didn't understand that. Say help to hear what I can do.")
        }
    }
    Outcome::Continue
}

fn ordinal(n: u32) -> &'static str {
    match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    }
}

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => "+".to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Launches an app by friendly name, or opens a well-known folder.
fn open_app(name: &str) -> bool {
    let folder = match name {
        "files" | "file manager" | "home" | "home folder" | "my files" => Some(home()),
        "downloads" | "downloads folder" => Some(home().join("Downloads")),
        "documents" | "documents folder" => Some(home().join("Documents")),
        "pictures" | "pictures folder" | "photos" => Some(home().join("Pictures")),
        "music" | "music folder" => Some(home().join("Music")),
        "videos" | "videos folder" => Some(home().join("Videos")),
        "desktop" | "desktop folder" => Some(home().join("Desktop")),
        _ => None,
    };
    if let Some(dir) = folder {
        return spawn_detached("xdg-open", &[&dir.to_string_lossy()]);
    }
    if matches!(
        name,
        "browser" | "web browser" | "the internet" | "internet"
    ) {
        return spawn_detached("xdg-open", &["https://duckduckgo.com"]);
    }

    let candidates: &[&str] = match name {
        "terminal" | "console" | "command line" => &[
            "ptyxis",
            "konsole",
            "gnome-terminal",
            "kgx",
            "alacritty",
            "kitty",
            "foot",
            "xfce4-terminal",
            "xterm",
        ],
        "editor" | "text editor" | "notepad" => &[
            "kate",
            "gnome-text-editor",
            "gedit",
            "kwrite",
            "mousepad",
            "xed",
        ],
        "calculator" => &["kcalc", "gnome-calculator", "qalculate-gtk", "galculator"],
        "settings" | "system settings" => &[
            "systemsettings",
            "gnome-control-center",
            "xfce4-settings-manager",
        ],
        "software" | "app store" | "software center" => &["plasma-discover", "gnome-software"],
        "music player" => &["elisa", "rhythmbox", "lollypop"],
        "code" | "vs code" | "visual studio code" => &["code", "codium"],
        "chrome" | "google chrome" => &[
            "google-chrome",
            "google-chrome-stable",
            "chromium-browser",
            "chromium",
        ],
        _ => &[],
    };
    if let Some(bin) = candidates.iter().find(|b| in_path(b)) {
        return spawn_detached(bin, &[]);
    }
    // Fall back to treating the spoken name as a program name: "firefox", "gimp", "libre office".
    for bin in [name.replace(' ', ""), name.replace(' ', "-")] {
        if in_path(&bin) {
            return spawn_detached(&bin, &[]);
        }
    }
    false
}

fn set_volume(v: Volume) -> bool {
    if in_path("wpctl") {
        let sink = "@DEFAULT_AUDIO_SINK@";
        match v {
            Volume::Up => run_quiet("wpctl", &["set-volume", "-l", "1.5", sink, "10%+"]),
            Volume::Down => run_quiet("wpctl", &["set-volume", sink, "10%-"]),
            Volume::Set(p) => run_quiet(
                "wpctl",
                &["set-volume", "-l", "1.5", sink, &format!("{p}%")],
            ),
            Volume::Mute => run_quiet("wpctl", &["set-mute", sink, "1"]),
            Volume::Unmute => run_quiet("wpctl", &["set-mute", sink, "0"]),
        }
    } else if in_path("pactl") {
        let sink = "@DEFAULT_SINK@";
        match v {
            Volume::Up => run_quiet("pactl", &["set-sink-volume", sink, "+10%"]),
            Volume::Down => run_quiet("pactl", &["set-sink-volume", sink, "-10%"]),
            Volume::Set(p) => run_quiet("pactl", &["set-sink-volume", sink, &format!("{p}%")]),
            Volume::Mute => run_quiet("pactl", &["set-sink-mute", sink, "1"]),
            Volume::Unmute => run_quiet("pactl", &["set-sink-mute", sink, "0"]),
        }
    } else {
        false
    }
}

fn battery_status() -> String {
    let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") else {
        return "I couldn't read the battery status.".into();
    };
    for e in entries.flatten() {
        let p = e.path();
        let read = |f: &str| {
            std::fs::read_to_string(p.join(f))
                .ok()
                .map(|s| s.trim().to_string())
        };
        if read("type").as_deref() != Some("Battery") {
            continue;
        }
        if let Some(cap) = read("capacity") {
            let status = match read("status").as_deref() {
                Some("Charging") => " and charging",
                Some("Full") => " and full",
                Some("Discharging") => " and discharging",
                _ => "",
            };
            return format!("The battery is at {cap} percent{status}.");
        }
    }
    "This computer doesn't seem to have a battery.".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_intents() {
        assert_eq!(parse("What time is it?"), Intent::Time);
        assert_eq!(parse("what's the date today"), Intent::Date);
        assert_eq!(parse("what day is it"), Intent::Date);
        assert_eq!(parse("tell me a joke"), Intent::Joke);
        assert_eq!(parse("goodbye"), Intent::Quit);
        assert_eq!(parse("hello"), Intent::Greeting);
        assert_eq!(parse("what can you do"), Intent::Help);
        assert_eq!(parse("how much battery do I have"), Intent::Battery);
        assert_eq!(parse("lock the screen"), Intent::Lock);
        assert_eq!(parse("take a screenshot"), Intent::Screenshot);
    }

    #[test]
    fn open_and_search() {
        assert_eq!(parse("open the terminal"), Intent::Open("terminal".into()));
        assert_eq!(
            parse("please launch firefox"),
            Intent::Open("firefox".into())
        );
        assert_eq!(
            parse("search for rust tutorials"),
            Intent::Search("rust tutorials".into())
        );
        assert_eq!(
            parse("who is ada lovelace"),
            Intent::Search("who is ada lovelace".into())
        );
    }

    #[test]
    fn timers() {
        assert_eq!(
            parse("set a timer for five minutes"),
            Intent::Timer {
                seconds: 300,
                spoken: "5 minutes".into()
            }
        );
        assert_eq!(
            parse("set a timer for one minute and thirty seconds"),
            Intent::Timer {
                seconds: 90,
                spoken: "1 minute and 30 seconds".into()
            }
        );
        assert_eq!(
            parse("remind me in an hour"),
            Intent::Timer {
                seconds: 3600,
                spoken: "1 hour".into()
            }
        );
    }

    #[test]
    fn maths() {
        assert_eq!(
            parse("what is five plus three"),
            Intent::Math {
                a: 5.0,
                op: Op::Add,
                b: 3.0
            }
        );
        assert_eq!(
            parse("what's twenty divided by four"),
            Intent::Math {
                a: 20.0,
                op: Op::Div,
                b: 4.0
            }
        );
        assert_eq!(
            parse("what is a black hole"),
            Intent::Search("what is a black hole".into())
        );
    }

    #[test]
    fn volume() {
        assert_eq!(parse("turn the volume up"), Intent::Volume(Volume::Up));
        assert_eq!(parse("volume down"), Intent::Volume(Volume::Down));
        assert_eq!(
            parse("set the volume to fifty"),
            Intent::Volume(Volume::Set(50))
        );
        assert_eq!(parse("mute"), Intent::Volume(Volume::Mute));
        assert_eq!(parse("unmute"), Intent::Volume(Volume::Unmute));
    }

    #[test]
    fn unknown() {
        assert!(matches!(parse("blah blah"), Intent::Unknown(_)));
    }
}
