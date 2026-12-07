//! Spoken reports about the computer itself: temperatures, load, memory,
//! disk, uptime and fans, read from /sys, /proc and `df`.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Topic {
    CpuTemperature,
    CpuUsage,
    Memory,
    Disk,
    Uptime,
    Fan,
}

impl Topic {
    pub fn from_id(id: &str) -> Option<Self> {
        Some(match id {
            "cpu_temperature" | "temperature" => Topic::CpuTemperature,
            "cpu_usage" | "cpu" | "cpu_load" => Topic::CpuUsage,
            "memory" | "ram" => Topic::Memory,
            "disk" | "storage" => Topic::Disk,
            "uptime" => Topic::Uptime,
            "fan" | "fans" => Topic::Fan,
            _ => return None,
        })
    }
}

pub fn report(topic: Topic) -> String {
    let answer = match topic {
        Topic::CpuTemperature => temperatures(),
        Topic::CpuUsage => cpu_usage(),
        Topic::Memory => memory(),
        Topic::Disk => disk(),
        Topic::Uptime => uptime(),
        Topic::Fan => fans(),
    };
    answer.unwrap_or_else(|| "Sorry, I can't read that on this computer.".into())
}

fn read(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

/// (chip name, label, value) for every `<kind>N_input` hwmon sensor.
fn sensors(kind: &str) -> Vec<(String, String, f64)> {
    let mut out = Vec::new();
    let Ok(chips) = fs::read_dir("/sys/class/hwmon") else {
        return out;
    };
    for chip in chips.flatten() {
        let dir = chip.path();
        let name = read(dir.join("name")).unwrap_or_default();
        let Ok(files) = fs::read_dir(&dir) else {
            continue;
        };
        let mut found: Vec<_> = files
            .flatten()
            .filter_map(|f| {
                let file = f.file_name().to_string_lossy().to_string();
                let stem = file.strip_prefix(kind)?.strip_suffix("_input")?.to_string();
                let value: f64 = read(f.path())?.parse().ok()?;
                let label = read(dir.join(format!("{kind}{stem}_label"))).unwrap_or_default();
                Some((stem.parse::<u32>().unwrap_or(0), label, value))
            })
            .collect();
        found.sort_by_key(|(n, _, _)| *n);
        out.extend(found.into_iter().map(|(_, l, v)| (name.clone(), l, v)));
    }
    out
}

fn temperatures() -> Option<String> {
    let temps = sensors("temp");
    let celsius = |chip: &str, label: Option<&str>| {
        temps
            .iter()
            .find(|(c, l, _)| c == chip && label.is_none_or(|want| l.starts_with(want)))
            .map(|(_, _, v)| (v / 1000.0).round() as i64)
    };
    // Intel: coretemp's "Package id 0"; AMD: k10temp's Tctl; else ACPI.
    let cpu = celsius("coretemp", Some("Package"))
        .or_else(|| celsius("k10temp", Some("Tctl")))
        .or_else(|| celsius("k10temp", None))
        .or_else(|| celsius("zenpower", None))
        .or_else(|| celsius("cpu_thermal", None))
        .or_else(|| celsius("acpitz", None))?;
    let mut s = format!("The CPU is at {cpu} degrees Celsius");
    if let Some(gpu) = celsius("amdgpu", None).or_else(|| celsius("nouveau", None)) {
        s.push_str(&format!(", the graphics card at {gpu}"));
    }
    if let Some(ssd) = celsius("nvme", Some("Composite")).or_else(|| celsius("nvme", None)) {
        s.push_str(&format!(", and the SSD at {ssd}"));
    }
    s.push_str(match cpu {
        ..=70 => ". That's normal.",
        71..=85 => ". That's warm but fine.",
        _ => ". That's hot.",
    });
    Some(s)
}

/// (busy, total) jiffies from the first line of /proc/stat.
fn cpu_times() -> Option<(u64, u64)> {
    let stat = read("/proc/stat")?;
    let nums: Vec<u64> = stat
        .lines()
        .next()?
        .split_whitespace()
        .skip(1)
        .filter_map(|n| n.parse().ok())
        .collect();
    let idle = nums.get(3)? + nums.get(4).unwrap_or(&0);
    let total: u64 = nums.iter().take(8).sum();
    Some((total - idle, total))
}

fn cpu_usage() -> Option<String> {
    let (b1, t1) = cpu_times()?;
    thread::sleep(Duration::from_millis(500));
    let (b2, t2) = cpu_times()?;
    let pct = (b2 - b1) as f64 * 100.0 / (t2 - t1).max(1) as f64;
    let cores = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    Some(format!(
        "The processor is {:.0} percent busy, across {cores} threads.",
        pct
    ))
}

fn gigabytes(bytes: f64) -> String {
    let gb = bytes / 1e9;
    if gb >= 10.0 {
        format!("{gb:.0} gigabytes")
    } else {
        format!("{gb:.1} gigabytes")
    }
}

fn memory() -> Option<String> {
    let info = read("/proc/meminfo")?;
    let field = |name: &str| {
        info.lines()
            .find(|l| l.starts_with(name))
            .and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok())
            .map(|kb| kb * 1024.0)
    };
    let total = field("MemTotal:")?;
    let available = field("MemAvailable:")?;
    let used = total - available;
    Some(format!(
        "{} of {} of memory is in use, {:.0} percent. {} is free.",
        gigabytes(used),
        gigabytes(total),
        used * 100.0 / total,
        gigabytes(available)
    ))
}

fn disk() -> Option<String> {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    let out = Command::new("df")
        .args(["-B1", "--output=size,avail", &home])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut nums = text
        .lines()
        .nth(1)?
        .split_whitespace()
        .filter_map(|n| n.parse::<f64>().ok());
    let (size, avail) = (nums.next()?, nums.next()?);
    Some(format!(
        "{} free of {}; the disk is {:.0} percent full.",
        gigabytes(avail),
        gigabytes(size),
        (size - avail) * 100.0 / size
    ))
}

fn uptime() -> Option<String> {
    let secs: f64 = read("/proc/uptime")?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let secs = secs as u64;
    let (days, hours, minutes) = (secs / 86400, secs % 86400 / 3600, secs % 3600 / 60);
    let part = |n: u64, unit: &str| match n {
        0 => None,
        1 => Some(format!("1 {unit}")),
        n => Some(format!("{n} {unit}s")),
    };
    let parts: Vec<String> = [
        part(days, "day"),
        part(hours, "hour"),
        part(minutes, "minute"),
    ]
    .into_iter()
    .flatten()
    .collect();
    Some(if parts.is_empty() {
        "The computer just started.".into()
    } else {
        format!("The computer has been on for {}.", parts.join(" and "))
    })
}

fn fans() -> Option<String> {
    let fans = sensors("fan");
    if fans.is_empty() {
        return None;
    }
    let speeds: Vec<String> = fans.iter().map(|(_, _, rpm)| format!("{rpm:.0}")).collect();
    Some(match speeds.len() {
        1 => format!("The fan is spinning at {} RPM.", speeds[0]),
        _ => format!("The fans are spinning at {} RPM.", speeds.join(" and ")),
    })
}
