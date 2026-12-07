//! Carrying out commands.

use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{Datelike, Local};

use crate::apps::{App, AppIndex};
use crate::commands::{Intent, Level, Op, Target, Volume};
use crate::desktop::{Desktop, MediaCommand, PowerAction, Window, WindowAction};
use crate::power;
use crate::speech::Speaker;
use crate::sysinfo;
use crate::util::{in_path, run_quiet, spawn_detached, speak_number};
use crate::weather;

/// What the main loop should do after a command.
pub enum Outcome {
    Continue,
    Quit,
    /// Ask a yes/no question; run the intent if the answer is yes.
    Confirm(Intent),
}

pub struct Assistant {
    pub speaker: Speaker,
    desktop: Desktop,
    apps: AppIndex,
    /// The app opened most recently and when, so "open spotify and play"
    /// sends play to Spotify rather than whatever else has a player.
    last_opened: Option<(String, Instant)>,
}

const HELP: &str = "I can open, switch between and close apps, open websites in new tabs, \
search the web or YouTube, tell the weather, control music, change the volume or brightness, \
turn Wi-Fi and Bluetooth on or off, switch power profiles, report temperatures, memory and disk space, set timers, do simple maths, tell the time, \
lock, suspend or shut down the computer, and tell jokes. Say goodbye to stop me.";

const JOKES: &[&str] = &[
    "Why do programmers prefer dark mode? Because light attracts bugs.",
    "There are ten kinds of people in the world. Those who understand binary, and those who don't.",
    "I would tell you a UDP joke, but you might not get it.",
    "Why did the Linux user break up with their partner? There was no commitment, only pull requests.",
    "How many programmers does it take to change a light bulb? None. That's a hardware problem.",
    "A SQL query walks into a bar, goes up to two tables and asks: can I join you?",
    "Why was the computer cold? It left its Windows open.",
];

impl Assistant {
    pub fn new(speaker: Speaker) -> Self {
        Self {
            speaker,
            desktop: Desktop::connect(),
            apps: AppIndex::load(),
            last_opened: None,
        }
    }

    fn say(&self, text: &str) {
        self.speaker.say(text);
    }

    pub fn execute(&mut self, intent: Intent) -> Outcome {
        match intent {
            Intent::Quit => {
                self.say("Goodbye!");
                return Outcome::Quit;
            }
            Intent::Help => self.say(HELP),
            Intent::Greeting => self.say("Hello! What can I do for you?"),
            Intent::HowAreYou => self.say("I'm running smoothly, thanks for asking."),
            Intent::Name => {
                self.say("I'm Tuxie, a small voice assistant running entirely on your computer.")
            }
            Intent::Thanks => self.say("You're welcome."),
            Intent::Time => self.say(&format!("It's {}.", Local::now().format("%-I:%M %p"))),
            Intent::Date => {
                let now = Local::now();
                self.say(&format!(
                    "Today is {}, {} {}{}.",
                    now.format("%A"),
                    now.format("%B"),
                    now.day(),
                    ordinal(now.day())
                ))
            }
            Intent::Joke => {
                let n = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.subsec_nanos())
                    .unwrap_or(0);
                self.say(JOKES[n as usize % JOKES.len()]);
            }
            Intent::Timer {
                seconds,
                spoken,
                reminder,
            } => {
                let (title, msg) = match &reminder {
                    Some(task) => {
                        self.say(&format!("Okay, I'll remind you to {task} in {spoken}."));
                        ("Reminder", format!("Reminder: {task}."))
                    }
                    None => {
                        self.say(&format!("Timer set for {spoken}."));
                        ("Timer finished", format!("Your {spoken} timer is done."))
                    }
                };
                let speaker = self.speaker.clone();
                thread::spawn(move || {
                    thread::sleep(Duration::from_secs(seconds));
                    spawn_detached(
                        "notify-send",
                        &["-a", "Tuxie", "-u", "critical", title, &msg],
                    );
                    speaker.say(&msg);
                });
            }
            Intent::Math { a, op, b } => {
                let r = match op {
                    Op::Add => a + b,
                    Op::Sub => a - b,
                    Op::Mul => a * b,
                    Op::Div if b == 0.0 => {
                        self.say("I can't divide by zero.");
                        return Outcome::Continue;
                    }
                    Op::Div => a / b,
                };
                self.say(&format!("That's {}.", speak_number(r)));
            }

            Intent::Open { target, new_window } => self.open(&target, new_window),
            Intent::SwitchTo(name) => self.switch_to(&name),
            Intent::NewTab => self.new_tab(),
            Intent::Close(t) => self.window_command(t, WindowAction::Close, "Closing"),
            Intent::Minimize(t) => self.window_command(t, WindowAction::Minimize, "Minimizing"),
            Intent::Maximize(t) => self.window_command(t, WindowAction::Maximize, "Maximizing"),
            Intent::ShowDesktop => {
                if !self.desktop.show_desktop() {
                    self.say("Sorry, I can't do that on this desktop.");
                }
            }
            Intent::ListWindows => self.list_windows(),

            Intent::Weather { place, tomorrow } => self.weather(place, tomorrow),
            Intent::Search(q) => {
                if self.open_url(&format!("https://duckduckgo.com/?q={}", url_encode(&q))) {
                    self.say(&format!("Searching the web for {q}."));
                }
            }
            Intent::YouTube(q) => {
                let url = format!(
                    "https://www.youtube.com/results?search_query={}",
                    url_encode(&q)
                );
                if self.open_url(&url) {
                    self.say(&format!("Searching YouTube for {q}."));
                }
            }

            Intent::Volume(v) => match set_volume(v) {
                true => self.say(match v {
                    Volume::Change(Level::Up) => "Volume up.",
                    Volume::Change(Level::Down) => "Volume down.",
                    Volume::Change(Level::Set(_)) => "Volume set.",
                    Volume::Mute => "Muted.",
                    Volume::Unmute => "Unmuted.",
                }),
                false => self.say("Sorry, I couldn't change the volume."),
            },
            Intent::Brightness(level) => {
                let ok = match level {
                    Level::Up => {
                        self.desktop.adjust_brightness(0.1)
                            || run_quiet("brightnessctl", &["set", "+10%"])
                    }
                    Level::Down => {
                        self.desktop.adjust_brightness(-0.1)
                            || run_quiet("brightnessctl", &["set", "10%-"])
                    }
                    Level::Set(p) => {
                        self.desktop.set_brightness(p)
                            || run_quiet("brightnessctl", &["set", &format!("{p}%")])
                    }
                };
                if !ok {
                    self.say("Sorry, I couldn't change the brightness.");
                }
            }
            Intent::Media(cmd) => self.media(cmd),
            Intent::NowPlaying => match self.desktop.now_playing() {
                Some((title, Some(artist))) => self.say(&format!("This is {title} by {artist}.")),
                Some((title, None)) => self.say(&format!("This is {title}.")),
                None => self.say("Nothing seems to be playing."),
            },
            Intent::Wifi(on) => {
                match run_quiet("nmcli", &["radio", "wifi", if on { "on" } else { "off" }]) {
                    true => self.say(if on { "Wi-Fi is on." } else { "Wi-Fi is off." }),
                    false => self.say("Sorry, I couldn't change the Wi-Fi."),
                }
            }
            Intent::WifiStatus => self.say(&network_status()),
            Intent::Bluetooth(on) => {
                match run_quiet("bluetoothctl", &["power", if on { "on" } else { "off" }]) {
                    true => self.say(if on {
                        "Bluetooth is on."
                    } else {
                        "Bluetooth is off."
                    }),
                    false => self.say("Sorry, I couldn't change Bluetooth."),
                }
            }
            Intent::Battery => self.say(&battery_status()),
            Intent::SystemInfo(topic) => self.say(&sysinfo::report(topic)),
            Intent::PowerProfile(None) => match power::active_profile() {
                Ok(p) => self.say(&format!("You're in {} mode.", p.spoken())),
                Err(e) => {
                    eprintln!("warning: power profile: {e}");
                    self.say("Sorry, I can't read the power profile on this system.");
                }
            },
            Intent::PowerProfile(Some(p)) => match power::set_profile(p) {
                Ok(()) => self.say(&format!("Switched to {} mode.", p.spoken())),
                Err(e) => {
                    eprintln!("warning: power profile: {e}");
                    self.say("Sorry, I couldn't change the power profile.");
                }
            },
            Intent::Lock => {
                if !run_quiet("loginctl", &["lock-session"]) {
                    self.say("Sorry, I couldn't lock the screen.");
                }
            }
            Intent::Screenshot => {
                let ok = (in_path("spectacle") && spawn_detached("spectacle", &["-b", "-f", "-n"]))
                    || (in_path("gnome-screenshot") && spawn_detached("gnome-screenshot", &[]))
                    || (in_path("grim") && spawn_detached("grim", &[]));
                self.say(if ok {
                    "Screenshot taken."
                } else {
                    "Sorry, I don't know how to take a screenshot here."
                });
            }
            Intent::Suspend => {
                self.say("Going to sleep.");
                if !run_quiet("systemctl", &["suspend"]) {
                    self.say("Sorry, I couldn't suspend the computer.");
                }
            }
            Intent::Power {
                action,
                confirmed: false,
            } => {
                self.say(match action {
                    PowerAction::Shutdown => "Do you want me to shut down the computer?",
                    PowerAction::Restart => "Do you want me to restart the computer?",
                    PowerAction::Logout => "Do you want me to log you out?",
                });
                return Outcome::Confirm(Intent::Power {
                    action,
                    confirmed: true,
                });
            }
            Intent::Power {
                action,
                confirmed: true,
            } => self.power(action),

            Intent::Unknown(_) => {
                self.say("Sorry, I didn't understand that. Say help to hear what I can do.")
            }
        }
        Outcome::Continue
    }

    // ---- Apps and windows ------------------------------------------------

    fn find_app(&mut self, name: &str) -> Option<App> {
        if let Some(app) = self.apps.find(name) {
            return Some(app.clone());
        }
        // Maybe it was installed after Tuxie started.
        self.apps = AppIndex::load();
        self.apps.find(name).cloned()
    }

    fn windows_of(&self, app: &App) -> Vec<Window> {
        self.desktop
            .windows()
            .into_iter()
            .filter(|w| window_belongs_to(w, app))
            .collect()
    }

    fn activate(&self, windows: &[Window]) -> bool {
        // windowList() is in stacking order, so the last one is the most recently used.
        windows
            .last()
            .is_some_and(|w| self.desktop.window_action(&[&w.id], WindowAction::Activate))
    }

    fn open(&mut self, target: &str, new_window: bool) {
        self.last_opened = Some((target.to_string(), Instant::now()));
        if let Some(dir) = folder(target) {
            match spawn_detached("xdg-open", &[&dir.to_string_lossy()]) {
                true => self.say(&format!("Opening {target}.")),
                false => self.say(&format!("Sorry, I couldn't open {target}.")),
            }
            return;
        }
        if let Some(url) = spoken_url(target) {
            if self.open_url(&url) {
                self.say(&format!("Opening {target}."));
            }
            return;
        }
        let app = self.find_app(target);
        let exact = app.as_ref().is_some_and(|a| self.apps.is_exact(target, a));
        // An installed app with this exact name wins over a website ("spotify").
        if !exact {
            if let Some(url) = website(target) {
                if self.open_url(url) {
                    self.say(&format!("Opening {target}."));
                }
                return;
            }
        }
        let Some(app) = app else {
            self.say(&format!("Sorry, I couldn't find an app called {target}."));
            return;
        };

        let open = self.windows_of(&app);
        if open.is_empty() || new_window {
            match app.launch(None) {
                true => self.say(&format!("Opening {}.", app.name)),
                false => self.say(&format!("Sorry, I couldn't start {}.", app.name)),
            }
        } else if app.is_browser() {
            // Browsers are usually open already; a new tab is what you want.
            self.activate(&open);
            match new_tab_url(&app).map(|u| app.launch(Some(u))) {
                Some(true) => self.say(&format!("New tab in {}.", app.name)),
                _ => self.say(&format!("Switching to {}.", app.name)),
            }
        } else {
            self.activate(&open);
            self.say(&format!("Switching to {}.", app.name));
        }
    }

    fn switch_to(&mut self, name: &str) {
        if let Some(app) = self.find_app(name) {
            let open = self.windows_of(&app);
            if !open.is_empty() {
                self.activate(&open);
                self.say(&format!("Switching to {}.", app.name));
                return;
            }
        }
        // A window whose title mentions it, e.g. "switch to youtube" finds the YouTube tab's window.
        let needle = name.to_lowercase();
        let by_title: Vec<Window> = self
            .desktop
            .windows()
            .into_iter()
            .filter(|w| w.caption.to_lowercase().contains(&needle))
            .collect();
        if self.activate(&by_title) {
            self.say(&format!("Switching to {name}."));
            return;
        }
        self.open(name, false);
    }

    fn new_tab(&mut self) {
        let Some(browser) = self.apps.browser().cloned() else {
            self.say("Sorry, I couldn't find a web browser.");
            return;
        };
        let open = self.windows_of(&browser);
        self.activate(&open);
        let url = new_tab_url(&browser).unwrap_or("https://duckduckgo.com");
        match browser.launch(Some(url)) {
            true => self.say(&format!("New tab in {}.", browser.name)),
            false => self.say(&format!("Sorry, I couldn't open {}.", browser.name)),
        }
    }

    /// Opens a URL in the default browser, as a new tab if it's already running.
    fn open_url(&mut self, url: &str) -> bool {
        let Some(browser) = self.apps.browser().cloned() else {
            let ok = spawn_detached("xdg-open", &[url]);
            if !ok {
                self.say("Sorry, I couldn't open a web browser.");
            }
            return ok;
        };
        // Bring the browser forward first, so the tab opens in the window you were last using.
        let open = self.windows_of(&browser);
        self.activate(&open);
        let ok = browser.launch(Some(url));
        if !ok {
            self.say(&format!("Sorry, I couldn't open {}.", browser.name));
        }
        ok
    }

    fn window_command(&mut self, target: Target, action: WindowAction, verb: &str) {
        if !self.desktop.has_window_control() {
            self.say("Sorry, I can only manage windows on KDE Plasma.");
            return;
        }
        let (windows, label) = match target {
            Target::Current => {
                let active: Vec<Window> = self
                    .desktop
                    .windows()
                    .into_iter()
                    .filter(|w| w.active)
                    .collect();
                (active, "the window".to_string())
            }
            Target::App(name) => match self.find_app(&name) {
                Some(app) => (self.windows_of(&app), app.name.clone()),
                None => {
                    self.say(&format!("Sorry, I couldn't find an app called {name}."));
                    return;
                }
            },
        };
        if windows.is_empty() {
            self.say(&format!("{} isn't open.", capitalise(&label)));
            return;
        }
        let ids: Vec<&str> = windows.iter().map(|w| w.id.as_str()).collect();
        match self.desktop.window_action(&ids, action) {
            true => self.say(&format!("{verb} {label}.")),
            false => self.say("Sorry, that didn't work."),
        }
    }

    fn list_windows(&self) {
        if !self.desktop.has_window_control() {
            self.say("Sorry, I can only see open windows on KDE Plasma.");
            return;
        }
        let mut names: Vec<String> = Vec::new();
        for w in self.desktop.windows() {
            let name = self
                .apps
                .by_id(&w.desktop_file)
                .map(|a| a.name.clone())
                .unwrap_or(w.class.clone());
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
        match names.len() {
            0 => self.say("Nothing is open."),
            1 => self.say(&format!("Only {} is open.", names[0])),
            _ => {
                let last = names.pop().unwrap_or_default();
                self.say(&format!("You have {} and {} open.", names.join(", "), last))
            }
        }
    }

    // ---- System ------------------------------------------------------------

    fn media(&self, cmd: MediaCommand) {
        // Just opened an app? Wait for its player to appear and use that one.
        let recent = self
            .last_opened
            .as_ref()
            .filter(|(_, at)| at.elapsed() < Duration::from_secs(30))
            .and_then(|(name, _)| name.split_whitespace().next().map(str::to_string));
        if let Some(name) = &recent {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !self.desktop.has_player_named(name) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(300));
            }
        }
        if !self.desktop.has_media_player() {
            self.say("I don't see any music or video player.");
            return;
        }
        if !self.desktop.media_on(recent.as_deref(), cmd) {
            self.say("Sorry, the player didn't respond.");
            return;
        }
        // Confirm out loud, so nothing happens silently. (Not for pause:
        // the silence says it.)
        match cmd {
            MediaCommand::Play => self.say("Playing."),
            MediaCommand::Next => self.say("Next track."),
            MediaCommand::Previous => self.say("Previous track."),
            MediaCommand::Pause | MediaCommand::Toggle => {}
        }
    }

    fn weather(&self, place: Option<String>, tomorrow: bool) {
        let Some(name) = place.or_else(weather::saved_place) else {
            self.say("Which city? For example, say: weather in Philadelphia.");
            return;
        };
        let result = weather::find_place(&name).and_then(|p| match p {
            None => Ok(None),
            Some(p) => weather::forecast(&p, tomorrow).map(|f| Some((p, f))),
        });
        match result {
            Ok(Some((p, report))) => {
                weather::save_place(&p.name);
                self.say(&report);
            }
            Ok(None) => self.say(&format!("Sorry, I couldn't find a place called {name}.")),
            Err(e) => {
                eprintln!("warning: weather lookup failed: {e}");
                self.say("Sorry, I couldn't get the weather. Are you online?");
            }
        }
    }

    fn power(&self, action: PowerAction) {
        self.say(match action {
            PowerAction::Shutdown => "Shutting down.",
            PowerAction::Restart => "Restarting.",
            PowerAction::Logout => "Logging out.",
        });
        let ok = self.desktop.plasma_power(action)
            || match action {
                PowerAction::Shutdown => run_quiet("systemctl", &["poweroff"]),
                PowerAction::Restart => run_quiet("systemctl", &["reboot"]),
                PowerAction::Logout => std::env::var("XDG_SESSION_ID")
                    .is_ok_and(|id| run_quiet("loginctl", &["terminate-session", &id])),
            };
        if !ok {
            self.say("Sorry, that didn't work.");
        }
    }
}

fn window_belongs_to(w: &Window, app: &App) -> bool {
    let class = w.class.to_lowercase();
    w.desktop_file == app.id
        || class == app.id.to_lowercase()
        || app
            .wm_class
            .as_ref()
            .is_some_and(|c| c.to_lowercase() == class)
        || class == app.binary().to_lowercase()
}

/// A page that opens as a blank new tab in the given browser.
fn new_tab_url(browser: &App) -> Option<&'static str> {
    let id = format!("{} {}", browser.id, browser.binary()).to_lowercase();
    if ["firefox", "librewolf", "floorp", "waterfox", "zen"]
        .iter()
        .any(|b| id.contains(b))
    {
        Some("about:newtab")
    } else if ["chrom", "brave", "vivaldi", "edge", "opera"]
        .iter()
        .any(|b| id.contains(b))
    {
        Some("chrome://newtab")
    } else {
        None
    }
}

fn website(name: &str) -> Option<&'static str> {
    let compact: String = name.chars().filter(|c| c.is_alphanumeric()).collect();
    Some(match compact.as_str() {
        "youtube" => "https://www.youtube.com",
        "gmail" | "googlemail" => "https://mail.google.com",
        "google" => "https://www.google.com",
        "maps" | "googlemaps" => "https://maps.google.com",
        "googledrive" | "drive" => "https://drive.google.com",
        "github" => "https://github.com",
        "wikipedia" => "https://en.wikipedia.org",
        "reddit" => "https://www.reddit.com",
        "netflix" => "https://www.netflix.com",
        "amazon" => "https://www.amazon.com",
        "whatsapp" | "whatsappweb" => "https://web.whatsapp.com",
        "facebook" => "https://www.facebook.com",
        "instagram" => "https://www.instagram.com",
        "linkedin" => "https://www.linkedin.com",
        "twitter" => "https://x.com",
        "stackoverflow" => "https://stackoverflow.com",
        "chatgpt" => "https://chatgpt.com",
        _ => return None,
    })
}

/// "example dot com" -> https://example.com
fn spoken_url(name: &str) -> Option<String> {
    let s = name.replace(" dot ", ".");
    let host: String = s.split_whitespace().collect();
    let tld = host.rsplit_once('.')?.1;
    matches!(
        tld,
        "com" | "org" | "net" | "io" | "dev" | "in" | "co" | "edu" | "gov" | "app" | "me"
    )
    .then(|| format!("https://{host}"))
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn folder(name: &str) -> Option<PathBuf> {
    let name = name.strip_suffix(" folder").unwrap_or(name);
    let sub = match name {
        "home" => "",
        "downloads" => "Downloads",
        "documents" => "Documents",
        "pictures" | "photos" => "Pictures",
        "music" => "Music",
        "videos" => "Videos",
        "desktop" => "Desktop",
        _ => return None,
    };
    Some(home().join(sub))
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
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

fn set_volume(v: Volume) -> bool {
    if in_path("wpctl") {
        let sink = "@DEFAULT_AUDIO_SINK@";
        match v {
            Volume::Change(Level::Up) => {
                run_quiet("wpctl", &["set-volume", "-l", "1.5", sink, "10%+"])
            }
            Volume::Change(Level::Down) => run_quiet("wpctl", &["set-volume", sink, "10%-"]),
            Volume::Change(Level::Set(p)) => run_quiet(
                "wpctl",
                &["set-volume", "-l", "1.5", sink, &format!("{p}%")],
            ),
            Volume::Mute => run_quiet("wpctl", &["set-mute", sink, "1"]),
            Volume::Unmute => run_quiet("wpctl", &["set-mute", sink, "0"]),
        }
    } else if in_path("pactl") {
        let sink = "@DEFAULT_SINK@";
        match v {
            Volume::Change(Level::Up) => run_quiet("pactl", &["set-sink-volume", sink, "+10%"]),
            Volume::Change(Level::Down) => run_quiet("pactl", &["set-sink-volume", sink, "-10%"]),
            Volume::Change(Level::Set(p)) => {
                run_quiet("pactl", &["set-sink-volume", sink, &format!("{p}%")])
            }
            Volume::Mute => run_quiet("pactl", &["set-sink-mute", sink, "1"]),
            Volume::Unmute => run_quiet("pactl", &["set-sink-mute", sink, "0"]),
        }
    } else {
        false
    }
}

fn network_status() -> String {
    let run = |args: &[&str]| {
        Command::new("nmcli")
            .args(args)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let Some(state) = run(&["-t", "-f", "STATE", "general"]) else {
        return "I couldn't check the network.".into();
    };
    if !state.trim().starts_with("connected") {
        return "You're not connected to the internet.".into();
    }
    let ssid = run(&["-t", "-f", "ACTIVE,SSID", "device", "wifi"])
        .and_then(|out| {
            out.lines()
                .find_map(|l| l.strip_prefix("yes:").map(str::to_string))
        })
        .filter(|s| !s.is_empty());
    match ssid {
        Some(ssid) => format!("You're connected to {ssid}."),
        None => "You're connected to the internet.".into(),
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
            let plug = match power::plugged_in() {
                Some(true) => " The charger is plugged in.",
                Some(false) => " Running on battery.",
                None => "",
            };
            let profile = power::active_profile()
                .map(|p| format!(" Power profile: {}.", p.spoken()))
                .unwrap_or_default();
            return format!("The battery is at {cap} percent{status}.{plug}{profile}");
        }
    }
    "This computer doesn't seem to have a battery.".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_and_sites() {
        assert_eq!(
            spoken_url("github dot com"),
            Some("https://github.com".into())
        );
        assert_eq!(
            spoken_url("news dot ycombinator dot com"),
            Some("https://news.ycombinator.com".into())
        );
        assert_eq!(spoken_url("firefox"), None);
        assert_eq!(website("you tube"), Some("https://www.youtube.com"));
        assert_eq!(website("firefox"), None);
        assert_eq!(folder("downloads folder"), Some(home().join("Downloads")));
    }
}
