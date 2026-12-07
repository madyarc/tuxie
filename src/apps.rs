//! Installed applications, read from `.desktop` files.
//!
//! This is the same list your app menu shows, including Flatpaks, so "open
//! spotify" works for anything installed without a hard-coded table.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::util::spawn_detached;

#[derive(Debug, Clone)]
pub struct App {
    /// Desktop file id without the `.desktop` suffix, e.g. `org.mozilla.firefox`.
    pub id: String,
    pub name: String,
    pub generic_name: Option<String>,
    pub keywords: Vec<String>,
    pub categories: Vec<String>,
    pub exec: String,
    pub wm_class: Option<String>,
    pub path: PathBuf,
}

impl App {
    /// The program name from `Exec=`, e.g. `firefox` for `/usr/bin/firefox %u`.
    pub fn binary(&self) -> &str {
        let first = self.exec.split_whitespace().next().unwrap_or("");
        first.rsplit('/').next().unwrap_or(first)
    }

    pub fn is_browser(&self) -> bool {
        self.categories.iter().any(|c| c == "WebBrowser")
    }

    /// Starts the app, optionally opening a URL or file in it.
    pub fn launch(&self, arg: Option<&str>) -> bool {
        let path = self.path.to_string_lossy();
        let mut args = vec!["launch", path.as_ref()];
        args.extend(arg);
        spawn_detached("gio", &args) || spawn_detached("gtk-launch", &[&self.id])
    }
}

/// Lowercases and keeps only letters and digits, so "Libre Office" == "LibreOffice".
fn compact(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub struct AppIndex {
    apps: Vec<App>,
}

impl AppIndex {
    pub fn load() -> Self {
        let desktop = env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .to_lowercase();
        let desktops: Vec<&str> = desktop.split(':').collect();
        let mut seen = HashSet::new();
        let mut apps = Vec::new();
        for dir in application_dirs() {
            collect(&dir, &dir, &desktops, &mut seen, &mut apps);
        }
        Self { apps }
    }

    pub fn all(&self) -> &[App] {
        &self.apps
    }

    pub fn by_id(&self, id: &str) -> Option<&App> {
        let id = id.strip_suffix(".desktop").unwrap_or(id);
        self.apps.iter().find(|a| a.id == id)
    }

    /// The app registered as the default handler for a MIME type.
    pub fn default_for(&self, mime: &str) -> Option<&App> {
        let out = Command::new("xdg-mime")
            .args(["query", "default", mime])
            .output()
            .ok()?;
        self.by_id(String::from_utf8_lossy(&out.stdout).trim())
    }

    pub fn browser(&self) -> Option<&App> {
        self.default_for("x-scheme-handler/https")
            .or_else(|| self.apps.iter().find(|a| a.is_browser()))
    }

    /// Finds the app best matching a spoken name like "firefox", "terminal" or "text editor".
    pub fn find(&self, spoken: &str) -> Option<&App> {
        let want = compact(spoken);
        if want.is_empty() {
            return None;
        }

        // Generic names: use the system default app where one exists.
        let by_role = match want.as_str() {
            "browser" | "webbrowser" | "internet" | "theinternet" | "web" => self.browser(),
            "files" | "filemanager" | "myfiles" | "fileexplorer" => {
                self.default_for("inode/directory")
            }
            "editor" | "texteditor" | "notepad" => self.default_for("text/plain"),
            "musicplayer" => self.default_for("audio/mpeg"),
            "videoplayer" => self.default_for("video/mp4"),
            "imageviewer" | "photoviewer" => self.default_for("image/png"),
            "pdfreader" | "pdfviewer" | "documentviewer" => self.default_for("application/pdf"),
            "email" | "mail" | "emailclient" => self.default_for("x-scheme-handler/mailto"),
            _ => None,
        };
        if by_role.is_some() {
            return by_role;
        }
        let category = match want.as_str() {
            "terminal" | "console" | "commandline" | "terminalemulator" => Some("TerminalEmulator"),
            "calculator" => Some("Calculator"),
            "settings" | "systemsettings" | "controlcenter" => Some("Settings"),
            _ => None,
        };
        if let Some(cat) = category {
            // Prefer the desktop's own app (Konsole on KDE, GNOME Terminal on GNOME).
            let in_cat: Vec<&App> = self
                .apps
                .iter()
                .filter(|a| a.categories.iter().any(|c| c == cat))
                .collect();
            let named = in_cat.iter().find(|a| compact(&a.name).contains(&want));
            let native = in_cat
                .iter()
                .find(|a| a.id.starts_with("org.kde.") || a.id.starts_with("org.gnome."));
            if let Some(a) = named.or(native).or(in_cat.first()) {
                return Some(a);
            }
        }

        let score = |a: &App| -> u32 {
            let name = compact(&a.name);
            let short_id = compact(a.id.rsplit('.').next().unwrap_or(&a.id));
            if name == want {
                100
            } else if short_id == want || compact(a.binary()) == want {
                90
            } else if a.generic_name.as_deref().map(compact).as_deref() == Some(&want) {
                80
            } else if want.len() >= 3 && name.starts_with(&want) {
                70
            } else if a.keywords.iter().any(|k| compact(k) == want) {
                60
            } else if want.len() >= 4 && name.contains(&want) {
                50
            } else {
                0
            }
        };
        self.apps
            .iter()
            .map(|a| (score(a), a))
            .filter(|(s, _)| *s > 0)
            .max_by_key(|(s, a)| (*s, std::cmp::Reverse(a.name.len())))
            .map(|(_, a)| a)
    }

    /// How confident a match for `spoken` is, used to choose between an app and a website.
    pub fn is_exact(&self, spoken: &str, app: &App) -> bool {
        let want = compact(spoken);
        compact(&app.name) == want
            || compact(app.id.rsplit('.').next().unwrap_or(&app.id)) == want
            || compact(app.binary()) == want
    }
}

fn application_dirs() -> Vec<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let data_home = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"));
    let data_dirs =
        env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());

    let mut dirs = vec![data_home.join("applications")];
    dirs.extend(
        data_dirs
            .split(':')
            .filter(|d| !d.is_empty())
            .map(|d| Path::new(d).join("applications")),
    );
    dirs.push(home.join(".local/share/flatpak/exports/share/applications"));
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    dirs.push(PathBuf::from("/var/lib/snapd/desktop/applications"));
    let mut seen = HashSet::new();
    dirs.retain(|d| seen.insert(d.clone()));
    dirs
}

fn collect(
    root: &Path,
    dir: &Path,
    desktops: &[&str],
    seen: &mut HashSet<String>,
    out: &mut Vec<App>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, desktops, seen, out);
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        // Desktop file ids use '-' for subdirectories: kde4/foo.desktop -> kde4-foo.
        let rel = path.strip_prefix(root).unwrap_or(&path).with_extension("");
        let id = rel.to_string_lossy().replace('/', "-");
        // Earlier directories override later ones, even if the earlier entry is hidden.
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(app) = parse_desktop_file(&path, id, desktops) {
            out.push(app);
        }
    }
}

fn parse_desktop_file(path: &Path, id: String, desktops: &[&str]) -> Option<App> {
    let text = fs::read_to_string(path).ok()?;
    let mut in_entry = false;
    let (mut name, mut generic, mut exec, mut wm_class, mut kind) = (None, None, None, None, None);
    let (mut keywords, mut categories) = (Vec::new(), Vec::new());
    let (mut hidden, mut only_show_in, mut not_show_in) = (false, None, None);

    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !in_entry {
            continue;
        }
        let list = |v: &str| {
            v.split(';')
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        match key.trim() {
            "Type" => kind = Some(value.trim().to_string()),
            "Name" => name = Some(value.trim().to_string()),
            "GenericName" => generic = Some(value.trim().to_string()),
            "Exec" => exec = Some(value.trim().to_string()),
            "StartupWMClass" => wm_class = Some(value.trim().to_string()),
            "Keywords" => keywords = list(value),
            "Categories" => categories = list(value),
            "NoDisplay" | "Hidden" if value.trim() == "true" => hidden = true,
            "OnlyShowIn" => only_show_in = Some(list(&value.to_lowercase())),
            "NotShowIn" => not_show_in = Some(list(&value.to_lowercase())),
            _ => {}
        }
    }

    let shown_here = |list: &Option<Vec<String>>| {
        list.as_ref()
            .map(|l| l.iter().any(|d| desktops.contains(&d.as_str())))
    };
    if hidden
        || kind.as_deref() != Some("Application")
        || shown_here(&only_show_in) == Some(false)
        || shown_here(&not_show_in) == Some(true)
    {
        return None;
    }
    Some(App {
        id,
        name: name?,
        generic_name: generic,
        keywords,
        categories,
        exec: exec?,
        wm_class,
        path: path.to_path_buf(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, name: &str, cats: &[&str]) -> App {
        App {
            id: id.into(),
            name: name.into(),
            generic_name: None,
            keywords: vec![],
            categories: cats.iter().map(|c| c.to_string()).collect(),
            exec: format!("/usr/bin/{} %u", id.rsplit('.').next().unwrap()),
            wm_class: None,
            path: PathBuf::new(),
        }
    }

    #[test]
    fn finds_apps_by_spoken_name() {
        let index = AppIndex {
            apps: vec![
                app("org.mozilla.firefox", "Firefox", &["WebBrowser"]),
                app(
                    "org.kde.konsole",
                    "Konsole",
                    &["System", "TerminalEmulator"],
                ),
                app("org.kde.kcalc", "KCalc", &["Utility", "Calculator"]),
                app("libreoffice-writer", "LibreOffice Writer", &["Office"]),
                app("com.spotify.Client", "Spotify", &["Audio"]),
            ],
        };
        let found = |s: &str| index.find(s).map(|a| a.id.as_str());
        assert_eq!(found("firefox"), Some("org.mozilla.firefox"));
        assert_eq!(found("fire fox"), Some("org.mozilla.firefox"));
        assert_eq!(found("terminal"), Some("org.kde.konsole"));
        assert_eq!(found("calculator"), Some("org.kde.kcalc"));
        assert_eq!(found("libre office writer"), Some("libreoffice-writer"));
        assert_eq!(found("spotify"), Some("com.spotify.Client"));
        assert_eq!(found("photoshop"), None);
    }

    #[test]
    fn parses_desktop_files() {
        let dir = std::env::temp_dir().join(format!("tuxie-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("x.desktop");
        fs::write(
            &file,
            "[Desktop Entry]\nType=Application\nName=Foo\nName[ta]=ஃபூ\nExec=foo %U\nCategories=Utility;\n\
             [Desktop Action new]\nName=New Window\nExec=foo --new\n",
        )
        .unwrap();
        let a = parse_desktop_file(&file, "x".into(), &["kde"]).unwrap();
        assert_eq!(
            (a.name.as_str(), a.exec.as_str(), a.binary()),
            ("Foo", "foo %U", "foo")
        );

        fs::write(
            &file,
            "[Desktop Entry]\nType=Application\nName=Foo\nExec=foo\nOnlyShowIn=GNOME;\n",
        )
        .unwrap();
        assert!(parse_desktop_file(&file, "x".into(), &["kde"]).is_none());
        fs::remove_dir_all(dir).ok();
    }
}
