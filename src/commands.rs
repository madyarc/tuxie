//! Understanding what was said.
//!
//! Recognition is plain keyword/pattern matching: [`parse`] maps a sentence
//! to an [`Intent`]; `actions.rs` carries it out. To add a command, add a
//! variant to `Intent`, a pattern in `parse`, and a branch in
//! `Assistant::execute`.

use crate::desktop::{MediaCommand, PowerAction};
use crate::util::{parse_number, speak_number};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Level {
    Up,
    Down,
    Set(u32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Volume {
    Change(Level),
    Mute,
    Unmute,
}

/// Which window a command is about.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// "this window", "it", or nothing at all.
    Current,
    App(String),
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
    Joke,
    /// A countdown. With `reminder`, says what to do when it ends.
    Timer {
        seconds: u64,
        spoken: String,
        reminder: Option<String>,
    },
    Math {
        a: f64,
        op: Op,
        b: f64,
    },

    // Apps and windows
    /// Open an app, website or folder. Focuses it if already open, unless `new_window`.
    Open {
        target: String,
        new_window: bool,
    },
    SwitchTo(String),
    NewTab,
    Close(Target),
    Minimize(Target),
    Maximize(Target),
    ShowDesktop,
    ListWindows,

    /// Weather forecast for `place` (or the last place asked about).
    Weather {
        place: Option<String>,
        tomorrow: bool,
    },

    // Web
    Search(String),
    YouTube(String),

    // System
    Volume(Volume),
    Brightness(Level),
    Media(MediaCommand),
    NowPlaying,
    Wifi(bool),
    WifiStatus,
    Bluetooth(bool),
    Battery,
    /// Show (None) or change the power profile.
    PowerProfile(Option<Profile>),
    Lock,
    Screenshot,
    Suspend,
    /// Shut down, restart or log out. Asks first unless `confirmed`.
    Power {
        action: PowerAction,
        confirmed: bool,
    },

    Unknown(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Profile {
    PowerSaver,
    Balanced,
    Performance,
}

impl Profile {
    /// The name power-profiles-daemon uses.
    pub fn id(self) -> &'static str {
        match self {
            Profile::PowerSaver => "power-saver",
            Profile::Balanced => "balanced",
            Profile::Performance => "performance",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        [Profile::PowerSaver, Profile::Balanced, Profile::Performance]
            .into_iter()
            .find(|p| p.id() == id)
    }

    pub fn spoken(self) -> &'static str {
        match self {
            Profile::PowerSaver => "power saver",
            Profile::Balanced => "balanced",
            Profile::Performance => "performance",
        }
    }
}

/// "switch to power saver mode" -> Some(Some(PowerSaver)); "what's the power
/// profile" -> Some(None).
fn parse_profile(s: &str, words: &[&str]) -> Option<Option<Profile>> {
    let has = |w: &str| words.contains(&w);
    let named = if s.contains("power saver")
        || s.contains("power saving")
        || s.contains("battery saver")
        || s.contains("battery saving")
        || s.contains("low power")
        || s.contains("save power")
        || s.contains("save battery")
        || s.contains("eco mode")
    {
        Some(Profile::PowerSaver)
    } else if has("performance") || s.contains("high power") || s.contains("max power") {
        Some(Profile::Performance)
    } else if has("balanced") || has("balance") {
        Some(Profile::Balanced)
    } else {
        None
    };
    let about = has("profile")
        || s.contains("power mode")
        || s.contains("energy mode")
        || named.is_some()
            && (has("mode")
                || has("switch")
                || has("set")
                || has("turn")
                || has("enable")
                || has("use")
                || has("change")
                || has("go")
                || words.len() <= 2);
    if !about {
        return None;
    }
    // "what's the power profile", "which power mode am i in" -> just report.
    let asking = matches!(
        words.first(),
        Some(&("what" | "which" | "is" | "are" | "am" | "tell" | "show" | "check"))
    );
    Some(
        if asking && !(has("switch") || has("set") || has("change")) {
            None
        } else {
            named
        },
    )
}

/// Lowercases and removes punctuation, keeping apostrophes and dots inside
/// words ("what's", "github.com"): "Computer, set a timer for 10 minutes."
/// becomes "computer set a timer for 10 minutes".
pub fn clean(text: &str) -> String {
    let mapped: String = text
        .to_lowercase()
        .chars()
        .map(|c| match c {
            '\u{2019}' => '\'',
            c if c.is_alphanumeric() || c == '\'' || c == '.' => c,
            _ => ' ',
        })
        .collect();
    mapped
        .split_whitespace()
        .map(|w| w.trim_matches(|c| c == '.' || c == '\''))
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Lowercases, drops punctuation and filler words like "please".
fn normalise(text: &str) -> String {
    let mut s = format!(" {} ", clean(text));
    for (from, to) in [
        (" what's ", " what is "),
        (" who's ", " who is "),
        (" wi fi ", " wifi "),
        (" minimise ", " minimize "),
        (" maximise ", " maximize "),
        (" you tube ", " youtube "),
        (" fire fox ", " firefox "),
        (" turned ", " turn "),
        (" spotty ", " spotify "),
        (" spot if i ", " spotify "),
    ] {
        s = s.replace(from, to);
    }
    let mut s = s.trim().to_string();
    for prefix in [
        "please ",
        "can you ",
        "could you ",
        "would you ",
        "will you ",
        "now ",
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

/// True if `s` is one of `verbs`, optionally followed by one of `objects`
/// ("shut down", "shut down the computer").
fn verb_object(s: &str, verbs: &[&str], objects: &[&str]) -> bool {
    verbs.iter().any(|v| {
        s == *v
            || s.strip_prefix(v)
                .and_then(|r| r.strip_prefix(' '))
                .is_some_and(|r| objects.contains(&r))
    })
}

const COMPUTER: &[&str] = &[
    "the computer",
    "my computer",
    "computer",
    "the laptop",
    "my laptop",
    "laptop",
    "the pc",
    "my pc",
    "the system",
    "the machine",
];

/// Removes filler around an app name: "a new firefox window" -> "firefox".
fn app_name(rest: &str) -> String {
    const FILLER: &[&str] = &[
        "a",
        "an",
        "the",
        "my",
        "new",
        "up",
        "app",
        "application",
        "program",
        "window",
        "windows",
    ];
    let words: Vec<&str> = rest.split_whitespace().collect();
    let start = words
        .iter()
        .position(|w| !FILLER.contains(w))
        .unwrap_or(words.len());
    let end = words
        .iter()
        .rposition(|w| !FILLER.contains(w))
        .map_or(start, |i| i + 1);
    words[start..end.max(start)].join(" ")
}

fn target(rest: &str) -> Target {
    let name = app_name(rest);
    match name.as_str() {
        "" | "this" | "it" | "that" | "current" | "this one" | "current one" => Target::Current,
        _ => Target::App(name),
    }
}

pub fn parse(text: &str) -> Intent {
    let s = normalise(text);
    let words: Vec<&str> = s.split_whitespace().collect();
    let has = |w: &str| words.contains(&w);
    let has_any = |ws: &[&str]| ws.iter().any(|w| words.contains(w));

    match s.as_str() {
        // "by" / "good by": how speech recognition often writes "bye".
        "exit" | "quit" | "goodbye" | "good bye" | "bye" | "bye bye" | "by" | "good by"
        | "stop listening" | "go to sleep" => return Intent::Quit,
        "hello" | "hi" | "hey" | "hey there" | "hello there" | "good morning"
        | "good afternoon" | "good evening" => return Intent::Greeting,
        "thanks" | "thank you" | "thank you very much" | "cheers" => return Intent::Thanks,
        "stop" | "pause" | "hold on" => return Intent::Media(MediaCommand::Pause),
        "play" | "resume" | "continue" | "unpause" => return Intent::Media(MediaCommand::Play),
        "next" | "skip" | "skip it" | "skip this" => return Intent::Media(MediaCommand::Next),
        "previous" | "go back" => return Intent::Media(MediaCommand::Previous),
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
    if let Some(p) = parse_profile(&s, &words) {
        return Intent::PowerProfile(p);
    }
    if has_any(&[
        "battery",
        "charging",
        "charger",
        "charge",
        "charged",
        "plugged",
        "unplugged",
    ]) || s.contains("power status")
        || s.contains("power state")
        || s.contains("plugged in")
    {
        return Intent::Battery;
    }

    // Power. These check the whole sentence so "restart firefox" isn't a reboot.
    if verb_object(
        &s,
        &[
            "shut down",
            "shutdown",
            "power off",
            "turn off",
            "switch off",
        ],
        COMPUTER,
    ) && !matches!(s.as_str(), "turn off" | "switch off")
    {
        return Intent::Power {
            action: PowerAction::Shutdown,
            confirmed: false,
        };
    }
    if verb_object(&s, &["restart", "reboot"], COMPUTER) {
        return Intent::Power {
            action: PowerAction::Restart,
            confirmed: false,
        };
    }
    if verb_object(
        &s,
        &["log out", "logout", "log off", "sign out"],
        &["of the computer", "of my account"],
    ) {
        return Intent::Power {
            action: PowerAction::Logout,
            confirmed: false,
        };
    }
    if verb_object(&s, &["suspend", "sleep", "hibernate"], COMPUTER)
        || (s.starts_with("put ") && s.ends_with(" to sleep"))
    {
        return Intent::Suspend;
    }
    if has("lock") && has_any(&["screen", "computer", "session", "laptop"]) {
        return Intent::Lock;
    }
    if has("screenshot") || s.contains("screen shot") {
        return Intent::Screenshot;
    }

    // Media. Questions about the song come first, before generic "what is ...".
    if s.contains("is playing")
        || s.contains("this song")
        || s.contains("song is this")
        || s.contains("listening to")
    {
        return Intent::NowPlaying;
    }
    if let Some(q) = after(&s, &["play "]).and_then(|r| r.strip_suffix(" on youtube")) {
        return Intent::YouTube(q.to_string());
    }
    if let Some(q) = after(
        &s,
        &[
            "search youtube for ",
            "search on youtube for ",
            "youtube search ",
        ],
    ) {
        return Intent::YouTube(q.to_string());
    }
    if let Some(m) = parse_media(&s, &words) {
        return Intent::Media(m);
    }

    if let Some(v) = parse_volume(&s, &words) {
        return Intent::Volume(v);
    }
    if let Some(b) = parse_brightness(&words) {
        return Intent::Brightness(b);
    }
    if has_any(&["wifi", "wireless"]) {
        if s.starts_with("is ") || s.starts_with("am i ") || has_any(&["status", "connected"]) {
            return Intent::WifiStatus;
        }
        if let Some(on) = on_off(&words) {
            return Intent::Wifi(on);
        }
        return Intent::WifiStatus;
    }
    if s.starts_with("am i connected") || s.starts_with("am i online") || s.contains("what network")
    {
        return Intent::WifiStatus;
    }
    if has("bluetooth") {
        if let Some(on) = on_off(&words) {
            return Intent::Bluetooth(on);
        }
    }
    // "remainder" is how the speech model often hears "reminder".
    if has_any(&[
        "timer",
        "reminder",
        "remainder",
        "remind",
        "alarm",
        "wake",
        "countdown",
    ]) {
        if let Some((seconds, spoken)) = parse_duration(&words) {
            return Intent::Timer {
                seconds,
                spoken,
                reminder: reminder_text(&s),
            };
        }
    }

    // Windows.
    if matches!(
        s.as_str(),
        "show desktop"
            | "show the desktop"
            | "show my desktop"
            | "minimize everything"
            | "minimize all"
            | "minimize all windows"
            | "hide everything"
            | "hide all windows"
    ) {
        return Intent::ShowDesktop;
    }
    if (s.starts_with("what") || s.starts_with("which") || s.starts_with("list"))
        && (s.ends_with(" open")
            || s.ends_with(" running")
            || s == "list windows"
            || s == "list apps")
    {
        return Intent::ListWindows;
    }
    if s.contains("new tab") {
        return Intent::NewTab;
    }
    if s == "close" {
        return Intent::Close(Target::Current);
    }
    if let Some(rest) = after(&s, &["close ", "quit ", "exit ", "kill "]) {
        return Intent::Close(target(rest));
    }
    if s == "minimize" || s == "hide" {
        return Intent::Minimize(Target::Current);
    }
    if let Some(rest) = after(&s, &["minimize ", "hide "]) {
        return Intent::Minimize(target(rest));
    }
    if s == "maximize" || s.contains("full screen") || s.contains("fullscreen") {
        return Intent::Maximize(Target::Current);
    }
    if let Some(rest) = after(&s, &["maximize "]) {
        return Intent::Maximize(target(rest));
    }
    if let Some(rest) = after(&s, &["open ", "launch ", "start ", "run "]) {
        let new_window = rest.split_whitespace().any(|w| w == "new");
        let target = app_name(rest);
        if !target.is_empty() {
            return Intent::Open { target, new_window };
        }
    }

    if let Some(w) = parse_weather(&words) {
        return w;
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
        let q = search_query(q);
        if !q.is_empty() {
            return Intent::Search(q);
        }
    }
    if has("time") && !has_any(&["timer", "times"]) {
        return Intent::Time;
    }
    if has("date") || s.contains("what day") || s.contains("which day") {
        return Intent::Date;
    }
    if let Some(rest) = after(
        &s,
        &[
            "switch to ",
            "go to ",
            "show me ",
            "bring up ",
            "focus on ",
            "focus ",
        ],
    ) {
        let name = app_name(rest);
        if !name.is_empty() {
            return Intent::SwitchTo(name);
        }
    }
    if let Some(rest) = after(&s, &["what is ", "calculate ", "how much is "]) {
        if let Some(m) = parse_math(rest) {
            return m;
        }
    }
    // A question we can't answer ourselves: hand it to a web search.
    const QUESTION_WORDS: &[&str] = &[
        "what", "who", "where", "when", "why", "how", "which", "whose", "is", "are", "was", "were",
        "does", "do", "did", "can", "could", "will", "would", "should",
    ];
    if words.len() >= 3 && QUESTION_WORDS.contains(&words[0]) {
        return Intent::Search(s.clone());
    }
    Intent::Unknown(s)
}

/// Splits "open spotify and play a song" into separate commands. Only splits
/// when every part is a command on its own and they're different kinds, so
/// "search for rock and roll" or "what's the weather and is it raining" stay whole.
pub fn parse_all(text: &str) -> Vec<Intent> {
    let s = normalise(text);
    for sep in [" and then ", " then ", " and also ", " and "] {
        let parts: Vec<&str> = s
            .split(sep)
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() < 2 {
            continue;
        }
        let intents: Vec<Intent> = parts.iter().map(|p| parse(p)).collect();
        let standalone = |i: &Intent| !matches!(i, Intent::Unknown(_) | Intent::Search(_));
        let kinds: Vec<_> = intents.iter().map(std::mem::discriminant).collect();
        let distinct = kinds
            .iter()
            .enumerate()
            .all(|(i, k)| !kinds[..i].contains(k));
        if intents.iter().all(standalone) && distinct {
            return intents;
        }
    }
    vec![parse(&s)]
}

/// Removes filler around a search: "google to know the weather" -> "the weather".
fn search_query(q: &str) -> String {
    let mut q = q.trim();
    for _ in 0..3 {
        for filler in [
            "on google ",
            "google ",
            "on the web ",
            "the web ",
            "the internet ",
            "online ",
            "for ",
            "to know ",
            "to find out ",
            "to find ",
            "to see ",
            "about ",
        ] {
            q = q.strip_prefix(filler).unwrap_or(q);
        }
    }
    for tail in [
        " and tell me",
        " and report back",
        " for me",
        " on google",
        " online",
    ] {
        if let Some(i) = q.find(tail) {
            q = &q[..i];
        }
    }
    q.trim().to_string()
}

const WEATHER_WORDS: &[&str] = &[
    "weather",
    "forecast",
    "temperature",
    "rain",
    "raining",
    "rainy",
    "snow",
    "snowing",
    "umbrella",
    "sunny",
    "humid",
    "humidity",
];

fn parse_weather(words: &[&str]) -> Option<Intent> {
    if !words.iter().any(|w| WEATHER_WORDS.contains(w)) {
        return None;
    }
    // "temperature" of the CPU etc. isn't weather.
    if words
        .iter()
        .any(|w| ["cpu", "processor", "gpu", "laptop", "computer"].contains(w))
    {
        return None;
    }
    let tomorrow = words.contains(&"tomorrow");
    // The place follows the last "in", "for" or "at": "weather update for philly".
    let mut place = None;
    for (i, w) in words.iter().enumerate() {
        if matches!(*w, "in" | "for" | "at") {
            let rest: Vec<&str> = words[i + 1..]
                .iter()
                .copied()
                .take_while(|w| {
                    !matches!(
                        *w,
                        "and"
                            | "today"
                            | "tomorrow"
                            | "now"
                            | "right"
                            | "please"
                            | "this"
                            | "tonight"
                    )
                })
                .collect();
            let candidate = rest.join(" ");
            let is_place = !candidate.is_empty()
                && !rest.iter().any(|w| {
                    WEATHER_WORDS.contains(w) || ["the", "me", "us", "a", "my"].contains(w)
                });
            if is_place {
                place = Some(candidate);
            }
        }
    }
    Some(Intent::Weather { place, tomorrow })
}

fn on_off(words: &[&str]) -> Option<bool> {
    let has_any = |ws: &[&str]| ws.iter().any(|w| words.contains(w));
    if has_any(&["off", "disable", "disconnect", "stop"]) {
        Some(false)
    } else if has_any(&["on", "enable", "connect", "start"]) {
        Some(true)
    } else {
        None
    }
}

fn parse_media(s: &str, words: &[&str]) -> Option<MediaCommand> {
    let has_any = |ws: &[&str]| ws.iter().any(|w| words.contains(w));
    let about_media = has_any(&[
        "song", "songs", "track", "music", "video", "playback", "media", "audio", "podcast",
    ]);
    if !about_media {
        return None;
    }
    if has_any(&["next", "skip"]) {
        Some(MediaCommand::Next)
    } else if has_any(&["previous", "last", "back"]) {
        Some(MediaCommand::Previous)
    } else if has_any(&["pause", "stop"]) {
        Some(MediaCommand::Pause)
    } else if has_any(&["play", "resume", "continue", "unpause", "start"]) {
        // "play music" with nothing paused just starts the last player.
        Some(if s.starts_with("toggle") {
            MediaCommand::Toggle
        } else {
            MediaCommand::Play
        })
    } else {
        None
    }
}

/// "up/down" words shared by volume and brightness, plus "to <number>".
fn parse_level(words: &[&str], up: &[&str], down: &[&str]) -> Option<Level> {
    let has_any = |ws: &[&str]| ws.iter().any(|w| words.contains(w));
    if let Some(pos) = words.iter().position(|w| *w == "to") {
        if let Some((n, _)) = parse_number(&words[pos + 1..]) {
            return Some(Level::Set(n.clamp(0.0, 150.0) as u32));
        }
    }
    if has_any(&["max", "maximum", "full"]) {
        Some(Level::Set(100))
    } else if has_any(up) {
        Some(Level::Up)
    } else if has_any(down) {
        Some(Level::Down)
    } else {
        None
    }
}

fn parse_volume(s: &str, words: &[&str]) -> Option<Volume> {
    let has_any = |ws: &[&str]| ws.iter().any(|w| words.contains(w));
    if has_any(&["unmute"]) {
        return Some(Volume::Unmute);
    }
    if has_any(&["mute", "silence"]) {
        return Some(Volume::Mute);
    }
    if let Some(i) = words.iter().position(|w| *w == "too") {
        match words.get(i + 1) {
            Some(&"loud") => return Some(Volume::Change(Level::Down)),
            Some(&"quiet" | &"soft") => return Some(Volume::Change(Level::Up)),
            _ => {}
        }
    }
    if !has_any(&["volume", "louder", "quieter", "sound"]) {
        return None;
    }
    if let Some(level) = parse_level(
        words,
        &["up", "increase", "raise", "louder", "higher"],
        &["down", "decrease", "lower", "quieter", "reduce"],
    ) {
        Some(Volume::Change(level))
    } else if s.contains("turn off") {
        Some(Volume::Mute)
    } else {
        None
    }
}

fn parse_brightness(words: &[&str]) -> Option<Level> {
    let has_any = |ws: &[&str]| ws.iter().any(|w| words.contains(w));
    let about = has_any(&["brightness", "brighter", "dimmer", "darker"])
        || (has_any(&["screen", "display"]) && has_any(&["dim", "bright", "dark"]));
    if !about {
        return None;
    }
    // A complaint asks for the opposite: "the screen is too bright" -> dimmer.
    if let Some(i) = words.iter().position(|w| *w == "too") {
        match words.get(i + 1) {
            Some(&"bright") => return Some(Level::Down),
            Some(&"dark" | &"dim") => return Some(Level::Up),
            _ => {}
        }
    }
    let level = parse_level(
        words,
        &[
            "up", "increase", "raise", "brighter", "higher", "more", "bright",
        ],
        &[
            "down", "decrease", "lower", "dim", "dimmer", "darker", "reduce", "less",
        ],
    )?;
    Some(match level {
        Level::Set(n) => Level::Set(n.clamp(1, 100)),
        other => other,
    })
}

/// The task in "remind me to call mom in ten minutes" -> "call mom".
fn reminder_text(s: &str) -> Option<String> {
    let (_, rest) = s.split_once(" to ")?;
    let words: Vec<&str> = rest.split_whitespace().collect();
    // "set a timer to five minutes" has no task.
    if parse_number(&words).is_some() {
        return None;
    }
    // Cut off a trailing duration: "... in ten minutes", "... after an hour".
    let end = (0..words.len())
        .find(|&i| {
            matches!(words[i], "in" | "after" | "for") && parse_number(&words[i + 1..]).is_some()
        })
        .unwrap_or(words.len());
    let task = words[..end].join(" ");
    (!task.is_empty()).then_some(task)
}

/// Finds "<number> <unit>" pairs, e.g. "one minute and thirty seconds".
fn parse_duration(words: &[&str]) -> Option<(u64, String)> {
    let mut total = 0u64;
    let mut parts = Vec::new();
    let mut i = 0;
    while i < words.len() {
        // "a timer" isn't "one timer": "a" only counts as a number right before a unit.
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
    // Sound-alikes that speech recognition writes for numbers ("12 times for").
    // Only safe here: elsewhere "for" and "to" are real words.
    let words: Vec<&str> = expr
        .split_whitespace()
        .map(|w| match w {
            "for" => "four",
            "to" | "too" => "two",
            "won" => "one",
            "ate" => "eight",
            w => w,
        })
        .collect();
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

/// "yes", "yeah, do it", "sure" ...
pub fn is_yes(text: &str) -> bool {
    let s = normalise(text);
    let first = s.split_whitespace().next().unwrap_or("");
    matches!(
        first,
        "yes" | "yeah" | "yep" | "sure" | "ok" | "okay" | "confirm" | "affirmative" | "absolutely"
    ) || s == "do it"
        || s == "go ahead"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(t: &str, new_window: bool) -> Intent {
        Intent::Open {
            target: t.into(),
            new_window,
        }
    }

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
    fn apps_and_windows() {
        assert_eq!(parse("open the terminal"), open("terminal", false));
        assert_eq!(parse("please launch firefox"), open("firefox", false));
        assert_eq!(parse("open a new firefox window"), open("firefox", true));
        assert_eq!(parse("open the file manager"), open("file manager", false));
        assert_eq!(parse("open youtube"), open("youtube", false));
        assert_eq!(parse("open a new tab"), Intent::NewTab);
        assert_eq!(parse("new tab"), Intent::NewTab);
        assert_eq!(
            parse("switch to spotify"),
            Intent::SwitchTo("spotify".into())
        );
        assert_eq!(parse("go to firefox"), Intent::SwitchTo("firefox".into()));
        assert_eq!(
            parse("close firefox"),
            Intent::Close(Target::App("firefox".into()))
        );
        assert_eq!(parse("close this window"), Intent::Close(Target::Current));
        assert_eq!(parse("close"), Intent::Close(Target::Current));
        assert_eq!(parse("minimize this"), Intent::Minimize(Target::Current));
        assert_eq!(
            parse("minimise the terminal"),
            Intent::Minimize(Target::App("terminal".into()))
        );
        assert_eq!(
            parse("maximize the window"),
            Intent::Maximize(Target::Current)
        );
        assert_eq!(
            parse("make it full screen"),
            Intent::Maximize(Target::Current)
        );
        assert_eq!(parse("show the desktop"), Intent::ShowDesktop);
        assert_eq!(parse("what apps are open"), Intent::ListWindows);
        assert_eq!(parse("what's running"), Intent::ListWindows);
    }

    #[test]
    fn web() {
        assert_eq!(
            parse("search for rust tutorials"),
            Intent::Search("rust tutorials".into())
        );
        assert_eq!(
            parse("who is ada lovelace"),
            Intent::Search("who is ada lovelace".into())
        );
        assert_eq!(
            parse("play lofi beats on youtube"),
            Intent::YouTube("lofi beats".into())
        );
        assert_eq!(
            parse("search youtube for cat videos"),
            Intent::YouTube("cat videos".into())
        );
    }

    #[test]
    fn media() {
        assert_eq!(parse("pause"), Intent::Media(MediaCommand::Pause));
        assert_eq!(parse("stop"), Intent::Media(MediaCommand::Pause));
        assert_eq!(parse("pause the music"), Intent::Media(MediaCommand::Pause));
        assert_eq!(parse("play music"), Intent::Media(MediaCommand::Play));
        assert_eq!(parse("next song"), Intent::Media(MediaCommand::Next));
        assert_eq!(parse("skip this track"), Intent::Media(MediaCommand::Next));
        assert_eq!(
            parse("previous song"),
            Intent::Media(MediaCommand::Previous)
        );
        assert_eq!(parse("what song is this"), Intent::NowPlaying);
        assert_eq!(parse("what's playing"), Intent::NowPlaying);
    }

    #[test]
    fn system() {
        assert_eq!(parse("brightness up"), Intent::Brightness(Level::Up));
        assert_eq!(
            parse("make the screen dimmer"),
            Intent::Brightness(Level::Down)
        );
        assert_eq!(
            parse("set brightness to thirty"),
            Intent::Brightness(Level::Set(30))
        );
        assert_eq!(parse("turn off wi-fi"), Intent::Wifi(false));
        assert_eq!(parse("turn on the wifi"), Intent::Wifi(true));
        assert_eq!(parse("is wifi connected"), Intent::WifiStatus);
        assert_eq!(parse("am i connected to the internet"), Intent::WifiStatus);
        assert_eq!(parse("turn bluetooth off"), Intent::Bluetooth(false));
        assert_eq!(
            parse("shut down the computer"),
            Intent::Power {
                action: PowerAction::Shutdown,
                confirmed: false
            }
        );
        assert_eq!(
            parse("restart"),
            Intent::Power {
                action: PowerAction::Restart,
                confirmed: false
            }
        );
        assert_eq!(
            parse("log out"),
            Intent::Power {
                action: PowerAction::Logout,
                confirmed: false
            }
        );
        assert_eq!(parse("put the computer to sleep"), Intent::Suspend);
        assert_eq!(parse("suspend"), Intent::Suspend);
        // Not power commands:
        assert_eq!(
            parse("restart firefox"),
            Intent::Unknown("restart firefox".into())
        );
        assert_eq!(parse("go to sleep"), Intent::Quit);
    }

    #[test]
    fn timers() {
        let timer = |seconds, spoken: &str, reminder: Option<&str>| Intent::Timer {
            seconds,
            spoken: spoken.into(),
            reminder: reminder.map(Into::into),
        };
        assert_eq!(
            parse("set a timer for five minutes"),
            timer(300, "5 minutes", None)
        );
        assert_eq!(
            parse("set a timer for one minute and thirty seconds"),
            timer(90, "1 minute and 30 seconds", None)
        );
        assert_eq!(parse("remind me in an hour"), timer(3600, "1 hour", None));
        assert_eq!(
            parse("set a reminder for 10 mins"),
            timer(600, "10 mins", None)
        );
        // Real transcripts from the speech model:
        assert_eq!(
            parse("said the remainder for ten minutes"),
            timer(600, "10 minutes", None)
        );
        assert_eq!(
            parse("set an alarm for five minutes"),
            timer(300, "5 minutes", None)
        );
        assert_eq!(
            parse("wake me up after five minutes"),
            timer(300, "5 minutes", None)
        );
        // Reminders with a task:
        assert_eq!(
            parse("remind me to call mom in ten minutes"),
            timer(600, "10 minutes", Some("call mom"))
        );
        assert_eq!(
            parse("set a reminder for twenty minutes to check the oven"),
            timer(1200, "20 minutes", Some("check the oven"))
        );
        assert_eq!(
            parse("set a timer to five minutes"),
            timer(300, "5 minutes", None)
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
        assert_eq!(
            parse("turn the volume up"),
            Intent::Volume(Volume::Change(Level::Up))
        );
        assert_eq!(
            parse("volume down"),
            Intent::Volume(Volume::Change(Level::Down))
        );
        assert_eq!(
            parse("set the volume to fifty"),
            Intent::Volume(Volume::Change(Level::Set(50)))
        );
        assert_eq!(parse("mute"), Intent::Volume(Volume::Mute));
        assert_eq!(parse("unmute"), Intent::Volume(Volume::Unmute));
    }

    #[test]
    fn confirmation() {
        assert!(is_yes("yes"));
        assert!(is_yes("yeah do it"));
        assert!(!is_yes("no"));
        assert!(!is_yes("not now"));
    }

    #[test]
    fn whisper_style_text() {
        assert_eq!(
            clean("Computer, set a reminder for 10 minutes."),
            "computer set a reminder for 10 minutes"
        );
        assert_eq!(clean("What\u{2019}s the time?"), "what's the time");
        assert_eq!(clean("Open GitHub.com, please!"), "open github.com please");
        assert_eq!(
            parse("Set a reminder for 10 minutes."),
            Intent::Timer {
                seconds: 600,
                spoken: "10 minutes".into(),
                reminder: None
            }
        );
        assert_eq!(parse("Turn off Wi-Fi."), Intent::Wifi(false));
        assert_eq!(
            parse("What is 12 times for?"),
            Intent::Math {
                a: 12.0,
                op: Op::Mul,
                b: 4.0
            }
        );
        assert_eq!(parse("By."), Intent::Quit);
        // Power and charging, phrased as in real use:
        for q in [
            "is the device plugged in",
            "is the system in charging",
            "what is the charging status",
            "what is the power status",
        ] {
            assert_eq!(parse(q), Intent::Battery, "{q}");
        }
        assert_eq!(
            parse("what is the power profile"),
            Intent::PowerProfile(None)
        );
        assert_eq!(
            parse("which power mode am i in"),
            Intent::PowerProfile(None)
        );
        assert_eq!(
            parse("switch to power saver mode"),
            Intent::PowerProfile(Some(Profile::PowerSaver))
        );
        assert_eq!(
            parse("set the power profile to performance"),
            Intent::PowerProfile(Some(Profile::Performance))
        );
        assert_eq!(
            parse("turn on battery saver"),
            Intent::PowerProfile(Some(Profile::PowerSaver))
        );
        assert_eq!(
            parse("use balanced mode"),
            Intent::PowerProfile(Some(Profile::Balanced))
        );
        assert_eq!(
            parse("performance mode"),
            Intent::PowerProfile(Some(Profile::Performance))
        );
        assert_eq!(
            parse("change the power profile to balanced"),
            Intent::PowerProfile(Some(Profile::Balanced))
        );
        assert_eq!(
            parse("the screen is too bright"),
            Intent::Brightness(Level::Down)
        );
        assert_eq!(
            parse("the screen is too dark"),
            Intent::Brightness(Level::Up)
        );
        assert_eq!(
            parse("the music is too loud"),
            Intent::Volume(Volume::Change(Level::Down))
        );
        // Phrasings from real use:
        let philly = Intent::Weather {
            place: Some("philly".into()),
            tomorrow: false,
        };
        assert_eq!(parse("check the rain condition for philly"), philly);
        assert_eq!(parse("give me the weather update for philly"), philly);
        assert_eq!(parse("check the rain weather for philly"), philly);
        assert_eq!(
            parse_all(
                "search google to know the weather update for philly and report me the weather"
            ),
            vec![philly.clone()]
        );
        assert_eq!(
            parse("will it rain tomorrow in new york"),
            Intent::Weather {
                place: Some("new york".into()),
                tomorrow: true
            }
        );
        assert_eq!(
            parse("what's the weather"),
            Intent::Weather {
                place: None,
                tomorrow: false
            }
        );
        assert_eq!(
            parse("when is the next train in philly"),
            Intent::Search("when is the next train in philly".into())
        );
        assert_eq!(
            parse_all("open spotify and play a song"),
            vec![
                Intent::Open {
                    target: "spotify".into(),
                    new_window: false
                },
                Intent::Media(MediaCommand::Play)
            ]
        );
        assert_eq!(
            parse_all("search for rock and roll"),
            vec![Intent::Search("rock and roll".into())]
        );
        assert_eq!(
            parse("search google for rust tutorials"),
            Intent::Search("rust tutorials".into())
        );
        assert_eq!(
            parse("Turned the volume down."),
            Intent::Volume(Volume::Change(Level::Down))
        );
        // "for" stays a word outside maths:
        assert_eq!(
            parse("Set a timer for 5 minutes."),
            Intent::Timer {
                seconds: 300,
                spoken: "5 minutes".into(),
                reminder: None
            }
        );
        assert_eq!(
            parse("What's 12 times 4?"),
            Intent::Math {
                a: 12.0,
                op: Op::Mul,
                b: 4.0
            }
        );
    }

    #[test]
    fn unknown() {
        assert!(matches!(parse("blah blah"), Intent::Unknown(_)));
    }
}
