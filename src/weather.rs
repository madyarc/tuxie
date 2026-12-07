//! Weather from Open-Meteo (https://open-meteo.com): free, no account or key.
//! This is the one feature that uses the internet: the place name and its
//! coordinates are sent to Open-Meteo.

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

pub struct Place {
    pub name: String,
    latitude: f64,
    longitude: f64,
    fahrenheit: bool,
}

/// Nicknames the geocoder doesn't know.
fn expand(place: &str) -> &str {
    match place {
        "philly" => "philadelphia",
        "nyc" | "new york city" => "new york",
        "la" | "l.a." => "los angeles",
        "sf" | "san fran" => "san francisco",
        "dc" | "d.c." => "washington",
        "vegas" => "las vegas",
        "nola" => "new orleans",
        p => p,
    }
}

fn get_json(url: &str) -> Result<Value, String> {
    let out = Command::new("curl")
        .args(["-fsS", "--max-time", "8", url])
        .output()
        .map_err(|e| format!("couldn't run curl: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn find_place(name: &str) -> Result<Option<Place>, String> {
    let url = format!(
        "https://geocoding-api.open-meteo.com/v1/search?count=1&language=en&format=json&name={}",
        encode(expand(name.trim()))
    );
    let json = get_json(&url)?;
    let Some(r) = json["results"].get(0) else {
        return Ok(None);
    };
    let (Some(latitude), Some(longitude)) = (r["latitude"].as_f64(), r["longitude"].as_f64())
    else {
        return Ok(None);
    };
    Ok(Some(Place {
        name: r["name"].as_str().unwrap_or(name).to_string(),
        latitude,
        longitude,
        // Fahrenheit in the few countries that use it.
        fahrenheit: matches!(
            r["country_code"].as_str(),
            Some("US" | "LR" | "BS" | "KY" | "PW")
        ),
    }))
}

/// File remembering the last place asked about, used when none is named.
fn saved_path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/tuxie/weather-place"))
}

pub fn saved_place() -> Option<String> {
    std::env::var("TUXIE_WEATHER_PLACE")
        .ok()
        .or_else(|| std::fs::read_to_string(saved_path()?).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn save_place(name: &str) {
    if let Some(p) = saved_path() {
        let _ = std::fs::write(p, name);
    }
}

/// WMO weather code, as words.
fn describe(code: i64) -> &'static str {
    match code {
        0 => "clear skies",
        1 => "mostly clear skies",
        2 => "partly cloudy skies",
        3 => "overcast skies",
        45 | 48 => "fog",
        51..=57 => "drizzle",
        61 | 80 => "light rain",
        63 | 81 => "rain",
        65 | 82 => "heavy rain",
        66 | 67 => "freezing rain",
        71 | 85 => "light snow",
        73 => "snow",
        75 | 86 => "heavy snow",
        77 => "snow grains",
        95 => "thunderstorms",
        96 | 99 => "thunderstorms with hail",
        _ => "mixed weather",
    }
}

/// A spoken forecast, e.g. "In Philadelphia it's 41 degrees with light rain.
/// Today: a high of 45 and a low of 36, with an 80 percent chance of rain."
pub fn forecast(place: &Place, tomorrow: bool) -> Result<String, String> {
    let unit = if place.fahrenheit {
        "&temperature_unit=fahrenheit"
    } else {
        ""
    };
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}\
         &current=temperature_2m,weather_code\
         &daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max\
         &timezone=auto&forecast_days=2{unit}",
        place.latitude, place.longitude
    );
    let json = get_json(&url)?;
    let day = tomorrow as usize;
    let daily = &json["daily"];
    let num = |v: &Value| v.as_f64().map(|x| x.round() as i64);
    let high = num(&daily["temperature_2m_max"][day]).ok_or("no forecast")?;
    let low = num(&daily["temperature_2m_min"][day]).ok_or("no forecast")?;
    let rain = num(&daily["precipitation_probability_max"][day]);
    let code = daily["weather_code"][day].as_i64().unwrap_or(-1);
    let rain = match rain {
        Some(r) if r >= 10 => format!(
            ", with {} {r} percent chance of rain",
            if matches!(r, 11 | 18 | 80..=89) {
                "an"
            } else {
                "a"
            }
        ),
        _ => ", and no rain expected".into(),
    };
    Ok(if tomorrow {
        format!(
            "Tomorrow in {}: {}, a high of {high} and a low of {low}{rain}.",
            place.name,
            describe(code)
        )
    } else {
        let now = num(&json["current"]["temperature_2m"]).ok_or("no current weather")?;
        let now_code = json["current"]["weather_code"].as_i64().unwrap_or(code);
        format!(
            "In {} it's {now} degrees with {}. Today: a high of {high} and a low of {low}{rain}.",
            place.name,
            describe(now_code)
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_nicknames_and_encodes() {
        assert_eq!(expand("philly"), "philadelphia");
        assert_eq!(encode("são paulo"), "s%C3%A3o+paulo");
        assert_eq!(describe(61), "light rain");
    }
}
