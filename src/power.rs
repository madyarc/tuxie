//! Power profiles (power saver / balanced / performance) and charger state.
//!
//! Profiles go through the system D-Bus service that both
//! power-profiles-daemon and Fedora's tuned-ppd provide, so no command-line
//! tool (`powerprofilesctl`) is needed.

use zbus::blocking::{Connection, Proxy};

use crate::commands::Profile;

/// (bus name, object path, interface): the current name first, then the old one.
const SERVICES: &[(&str, &str, &str)] = &[
    (
        "org.freedesktop.UPower.PowerProfiles",
        "/org/freedesktop/UPower/PowerProfiles",
        "org.freedesktop.UPower.PowerProfiles",
    ),
    (
        "net.hadess.PowerProfiles",
        "/net/hadess/PowerProfiles",
        "net.hadess.PowerProfiles",
    ),
];

fn with_service<T>(f: impl Fn(&Proxy) -> zbus::Result<T>) -> Result<T, String> {
    let conn = Connection::system().map_err(|e| e.to_string())?;
    let mut last =
        "no power profile service (power-profiles-daemon or tuned-ppd) is running".to_string();
    for (name, path, iface) in SERVICES {
        match Proxy::new(&conn, *name, *path, *iface).and_then(|p| f(&p)) {
            Ok(v) => return Ok(v),
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

pub fn active_profile() -> Result<Profile, String> {
    let id: String = with_service(|p| p.get_property("ActiveProfile"))?;
    Profile::from_id(&id).ok_or_else(|| format!("unknown power profile {id}"))
}

pub fn set_profile(profile: Profile) -> Result<(), String> {
    with_service(|p| {
        p.set_property("ActiveProfile", profile.id())
            .map_err(zbus::Error::from)
    })
}

/// Whether a charger is connected, from /sys/class/power_supply.
pub fn plugged_in() -> Option<bool> {
    let entries = std::fs::read_dir("/sys/class/power_supply").ok()?;
    let mut found = None;
    for e in entries.flatten() {
        let read = |f: &str| {
            std::fs::read_to_string(e.path().join(f))
                .ok()
                .map(|s| s.trim().to_string())
        };
        if read("type").as_deref() == Some("Mains") {
            let online = read("online").as_deref() == Some("1");
            found = Some(found.unwrap_or(false) || online);
        }
    }
    found
}
