//! Talking to the desktop over D-Bus: windows (via KWin scripts), media
//! players (MPRIS), screen brightness and logout/shutdown.
//!
//! Window control is KDE Plasma specific: on Wayland, apps can't move each
//! other's windows, but KWin runs small JavaScript snippets for us. A script
//! reports back by calling our `Report` method over D-Bus. On other desktops
//! these features quietly report that they're unavailable.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Mutex;
use std::time::Duration;

use serde::Deserialize;
use zbus::blocking::{connection, Connection, Proxy};
use zbus::zvariant::OwnedValue;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub id: String,
    pub class: String,
    pub desktop_file: String,
    pub caption: String,
    pub active: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum WindowAction {
    Activate,
    Close,
    Minimize,
    Maximize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MediaCommand {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PowerAction {
    Shutdown,
    Restart,
    Logout,
}

/// Receives the data KWin scripts send back.
struct Reporter {
    tx: Mutex<Sender<String>>,
}

#[zbus::interface(name = "org.tuxie.Assistant")]
impl Reporter {
    fn report(&self, data: String) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(data);
        }
    }
}

pub struct Desktop {
    conn: Option<Connection>,
    reports: Mutex<Receiver<String>>,
    has_kwin: bool,
    script_counter: AtomicU32,
}

impl Desktop {
    /// Connects to the session bus. Never fails: without D-Bus, desktop features are just unavailable.
    pub fn connect() -> Self {
        let (tx, rx) = mpsc::channel();
        let conn = connection::Builder::session()
            .and_then(|b| b.serve_at("/", Reporter { tx: Mutex::new(tx) }))
            .and_then(|b| b.build());
        let conn = match conn {
            Ok(c) => Some(c),
            Err(e) => {
                eprintln!("warning: no D-Bus session ({e}); window, media and brightness control are disabled");
                None
            }
        };
        let has_kwin = conn
            .as_ref()
            .is_some_and(|c| name_has_owner(c, "org.kde.KWin"));
        Self {
            conn,
            reports: Mutex::new(rx),
            has_kwin,
            script_counter: AtomicU32::new(0),
        }
    }

    pub fn has_window_control(&self) -> bool {
        self.has_kwin
    }

    fn proxy<'a>(&'a self, dest: &'a str, path: &'a str, iface: &'a str) -> Option<Proxy<'a>> {
        Proxy::new(self.conn.as_ref()?, dest, path, iface).ok()
    }

    // ---- Windows (KWin) -------------------------------------------------

    /// Loads and runs a one-off KWin script.
    fn run_kwin_script(&self, js: &str) -> bool {
        if !self.has_kwin {
            return false;
        }
        let n = self.script_counter.fetch_add(1, Ordering::Relaxed);
        let plugin = format!("tuxie_{}_{}", std::process::id(), n);
        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let file = dir.join(format!("{plugin}.js"));
        if fs::write(&file, js).is_err() {
            return false;
        }
        let ok = (|| {
            let scripting = self.proxy("org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting")?;
            let id: i32 = scripting
                .call(
                    "loadScript",
                    &(file.to_string_lossy().as_ref(), plugin.as_str()),
                )
                .ok()?;
            let path = format!("/Scripting/Script{id}");
            let script = self.proxy("org.kde.KWin", &path, "org.kde.kwin.Script")?;
            let ran = script.call_method("run", &()).is_ok();
            let _: Result<bool, _> = scripting.call("unloadScript", &(plugin.as_str(),));
            ran.then_some(())
        })()
        .is_some();
        let _ = fs::remove_file(&file);
        ok
    }

    /// Lists normal application windows. Empty if window control isn't available.
    pub fn windows(&self) -> Vec<Window> {
        let Some(conn) = &self.conn else {
            return Vec::new();
        };
        let Some(me) = conn.unique_name() else {
            return Vec::new();
        };
        let Ok(rx) = self.reports.lock() else {
            return Vec::new();
        };
        while rx.try_recv().is_ok() {} // drop stale reports

        let js = format!(
            r#"const out = [];
for (const w of workspace.windowList()) {{
  if (!w.normalWindow || w.skipTaskbar) continue;
  out.push({{ id: w.internalId.toString(), class: String(w.resourceClass),
    desktopFile: String(w.desktopFileName), caption: String(w.caption), active: workspace.activeWindow === w }});
}}
callDBus({me}, "/", "org.tuxie.Assistant", "Report", JSON.stringify(out));"#,
            me = js_string(me.as_str()),
        );
        if !self.run_kwin_script(&js) {
            return Vec::new();
        }
        rx.recv_timeout(Duration::from_secs(2))
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    }

    pub fn window_action(&self, ids: &[&str], action: WindowAction) -> bool {
        let body = match action {
            WindowAction::Activate => "w.minimized = false; workspace.activeWindow = w;",
            WindowAction::Close => "w.closeWindow();",
            WindowAction::Minimize => "w.minimized = true;",
            WindowAction::Maximize => {
                "w.minimized = false; w.setMaximize(true, true); workspace.activeWindow = w;"
            }
        };
        let ids = serde_json::to_string(ids).unwrap_or_else(|_| "[]".into());
        let js = format!(
            "const ids = {ids};\nfor (const w of workspace.windowList()) {{ if (ids.includes(w.internalId.toString())) {{ {body} }} }}"
        );
        self.run_kwin_script(&js)
    }

    pub fn show_desktop(&self) -> bool {
        let Some(kwin) = self.proxy("org.kde.KWin", "/KWin", "org.kde.KWin") else {
            return false;
        };
        let showing: bool = kwin.get_property("showingDesktop").unwrap_or(false);
        kwin.call_method("showDesktop", &(!showing,)).is_ok()
    }

    // ---- Media (MPRIS) --------------------------------------------------

    /// Picks the media player to control: one that's playing, else paused, else any.
    fn media_player(&self) -> Option<Proxy<'_>> {
        self.media_player_preferring(None)
    }

    /// Like `media_player`, but a player whose name contains `prefer`
    /// (e.g. "spotify") wins over all others.
    fn media_player_preferring(&self, prefer: Option<&str>) -> Option<Proxy<'_>> {
        let conn = self.conn.as_ref()?;
        let dbus = Proxy::new(
            conn,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )
        .ok()?;
        let names: Vec<String> = dbus.call("ListNames", &()).ok()?;
        let mut players: Vec<(u8, String)> = names
            .into_iter()
            .filter(|n| n.starts_with("org.mpris.MediaPlayer2."))
            .filter_map(|n| {
                let p = Proxy::new(
                    conn,
                    n.clone(),
                    "/org/mpris/MediaPlayer2",
                    "org.mpris.MediaPlayer2.Player",
                )
                .ok()?;
                let status: String = p.get_property("PlaybackStatus").unwrap_or_default();
                // Prefer this computer's players over phones connected through KDE Connect.
                let remote = n.contains("kdeconnect") as u8;
                let preferred = prefer.is_some_and(|p| n.to_lowercase().contains(p));
                let base: u8 = match status.as_str() {
                    "Playing" => 1,
                    "Paused" => 3,
                    _ => 5,
                };
                let rank = if preferred { 0 } else { base + remote };
                Some((rank, n))
            })
            .collect();
        players.sort();
        let (_, name) = players.into_iter().next()?;
        Proxy::new(
            conn,
            name,
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        )
        .ok()
    }

    pub fn has_media_player(&self) -> bool {
        self.media_player().is_some()
    }

    /// Whether an MPRIS player whose bus name contains `name` is running.
    pub fn has_player_named(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.conn.as_ref().is_some_and(|conn| {
            Proxy::new(
                conn,
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
            )
            .ok()
            .and_then(|d| d.call::<_, _, Vec<String>>("ListNames", &()).ok())
            .is_some_and(|names| {
                names.iter().any(|n| {
                    n.starts_with("org.mpris.MediaPlayer2.") && n.to_lowercase().contains(&name)
                })
            })
        })
    }

    /// Sends `cmd` to a player, preferring one whose name contains `prefer`.
    pub fn media_on(&self, prefer: Option<&str>, cmd: MediaCommand) -> bool {
        let Some(player) = self.media_player_preferring(prefer) else {
            return false;
        };
        let method = match cmd {
            MediaCommand::Play => "Play",
            MediaCommand::Pause => "Pause",
            MediaCommand::Toggle => "PlayPause",
            MediaCommand::Next => "Next",
            MediaCommand::Previous => "Previous",
        };
        player.call_method(method, &()).is_ok()
    }

    /// Title and artist of the current track.
    pub fn now_playing(&self) -> Option<(String, Option<String>)> {
        let player = self.media_player()?;
        let meta: HashMap<String, OwnedValue> = player.get_property("Metadata").ok()?;
        let title = meta
            .get("xesam:title")
            .and_then(|v| String::try_from(v.try_clone().ok()?).ok())?;
        let artist = meta
            .get("xesam:artist")
            .and_then(|v| Vec::<String>::try_from(v.try_clone().ok()?).ok())
            .and_then(|a| a.into_iter().next())
            .filter(|a| !a.is_empty());
        Some((title, artist))
    }

    // ---- Brightness (KDE PowerDevil) --------------------------------------

    /// Changes brightness by `delta` (-1.0 to 1.0) of the full range.
    pub fn adjust_brightness(&self, delta: f64) -> bool {
        self.proxy(
            "org.kde.ScreenBrightness",
            "/org/kde/ScreenBrightness",
            "org.kde.ScreenBrightness",
        )
        .is_some_and(|p| {
            p.call_method("AdjustBrightnessRatio", &(delta, 0u32))
                .is_ok()
        })
    }

    /// Sets the built-in screen's brightness to a percentage.
    pub fn set_brightness(&self, percent: u32) -> bool {
        let Some(root) = self.proxy(
            "org.kde.ScreenBrightness",
            "/org/kde/ScreenBrightness",
            "org.kde.ScreenBrightness",
        ) else {
            return false;
        };
        let displays: Vec<String> = root.get_property("DisplaysDBusNames").unwrap_or_default();
        let mut ok = false;
        for d in displays {
            let path = format!("/org/kde/ScreenBrightness/{d}");
            let Some(p) = self.proxy(
                "org.kde.ScreenBrightness",
                &path,
                "org.kde.ScreenBrightness.Display",
            ) else {
                continue;
            };
            let max: i32 = p.get_property("MaxBrightness").unwrap_or(0);
            if max > 0 {
                let value = (max as f64 * percent.min(100) as f64 / 100.0).round() as i32;
                ok |= p
                    .call_method("SetBrightness", &(value.max(1), 0u32))
                    .is_ok();
            }
        }
        ok
    }

    // ---- Session ----------------------------------------------------------

    /// Asks Plasma to log out / shut down / restart, which lets apps save their work first.
    pub fn plasma_power(&self, action: PowerAction) -> bool {
        let Some(p) = self.proxy("org.kde.Shutdown", "/Shutdown", "org.kde.Shutdown") else {
            return false;
        };
        let method = match action {
            PowerAction::Shutdown => "logoutAndShutdown",
            PowerAction::Restart => "logoutAndReboot",
            PowerAction::Logout => "logout",
        };
        p.call_method(method, &()).is_ok()
    }
}

fn name_has_owner(conn: &Connection, name: &str) -> bool {
    Proxy::new(
        conn,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    )
    .and_then(|p| p.call("NameHasOwner", &(name,)))
    .unwrap_or(false)
}

/// Quotes a string as a JavaScript literal.
fn js_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}
