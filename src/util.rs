//! Small helpers shared across modules.

use std::env;
use std::path::Path;
use std::process::{Command, Stdio};

/// Returns true if an executable called `name` is on `$PATH`.
pub fn in_path(name: &str) -> bool {
    env::var_os("PATH")
        .map(|paths| env::split_paths(&paths).any(|dir| is_executable(&dir.join(name))))
        .unwrap_or(false)
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata()
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Starts a program in the background, detached from our stdio.
pub fn spawn_detached(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

/// Runs a program to completion and reports whether it succeeded.
pub fn run_quiet(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Converts spoken number words into a value, e.g. "twenty five" -> 25.
///
/// Speech recognisers emit numbers as words, so commands like "set a timer
/// for ten minutes" need this. Digits ("10") are accepted too. Returns the
/// value and how many words were consumed, or `None` if `words` doesn't start
/// with a number.
pub fn parse_number(words: &[&str]) -> Option<(f64, usize)> {
    if let Some(first) = words.first() {
        if let Ok(n) = first.parse::<f64>() {
            return Some((n, 1));
        }
    }

    let mut total: u64 = 0;
    let mut current: u64 = 0;
    let mut used = 0;
    for (i, w) in words.iter().enumerate() {
        let small = match *w {
            "zero" => Some(0),
            "a" | "an" if i == 0 => Some(1), // "a minute", "a hundred"
            "one" => Some(1),
            "two" => Some(2),
            "three" => Some(3),
            "four" => Some(4),
            "five" => Some(5),
            "six" => Some(6),
            "seven" => Some(7),
            "eight" => Some(8),
            "nine" => Some(9),
            "ten" => Some(10),
            "eleven" => Some(11),
            "twelve" => Some(12),
            "thirteen" => Some(13),
            "fourteen" => Some(14),
            "fifteen" => Some(15),
            "sixteen" => Some(16),
            "seventeen" => Some(17),
            "eighteen" => Some(18),
            "nineteen" => Some(19),
            "twenty" => Some(20),
            "thirty" => Some(30),
            "forty" => Some(40),
            "fifty" => Some(50),
            "sixty" => Some(60),
            "seventy" => Some(70),
            "eighty" => Some(80),
            "ninety" => Some(90),
            _ => None,
        };
        match (small, *w) {
            (Some(n), _) => current += n,
            (None, "hundred") if used > 0 => current *= 100,
            (None, "thousand") if used > 0 => {
                total += current * 1000;
                current = 0;
            }
            (None, "and") if used > 0 => {}
            _ => break,
        }
        used = i + 1;
    }
    // Don't swallow a trailing "and" ("five and" -> just "five").
    while used > 0 && words[used - 1] == "and" {
        used -= 1;
    }
    (used > 0).then(|| ((total + current) as f64, used))
}

/// Formats a number for speech: whole numbers without a decimal point.
pub fn speak_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        let s = format!("{n:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn num(s: &str) -> Option<(f64, usize)> {
        parse_number(&s.split_whitespace().collect::<Vec<_>>())
    }

    #[test]
    fn parses_number_words() {
        assert_eq!(num("five minutes"), Some((5.0, 1)));
        assert_eq!(num("twenty five seconds"), Some((25.0, 2)));
        assert_eq!(num("one hundred and two"), Some((102.0, 4)));
        assert_eq!(num("two thousand three hundred"), Some((2300.0, 4)));
        assert_eq!(num("a minute"), Some((1.0, 1)));
        assert_eq!(num("42"), Some((42.0, 1)));
        assert_eq!(num("minutes"), None);
        assert_eq!(num("five and"), Some((5.0, 1)));
    }

    #[test]
    fn formats_numbers() {
        assert_eq!(speak_number(4.0), "4");
        assert_eq!(speak_number(2.5), "2.5");
        assert_eq!(speak_number(1.0 / 3.0), "0.333");
    }
}
