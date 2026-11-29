//! CSV helpers: timestamps, escaping, parsing, header, tail.

use apc_ups::Snapshot;
use chrono::{DateTime, Local};
use std::io;
use std::path::Path;

/// ISO8601 with milliseconds and numeric offset.
pub fn iso(now: DateTime<Local>) -> String {
    now.format("%Y-%m-%dT%H:%M:%S%.3f%:z").to_string()
}

/// Quote a CSV cell when needed.
pub fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Split one CSV line (supports quotes).
pub fn parse_csv_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            ('"', _) => quoted = !quoted,
            (',', false) => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

pub(super) fn header_for(snap: &Snapshot) -> Vec<String> {
    ["timestamp", "trigger"].into_iter().map(String::from).chain(snap.fields.iter().map(|f| f.name.clone())).collect()
}

/// Header and the last `n` rows of a CSV file.
pub fn tail(path: &Path, n: usize) -> io::Result<(Vec<String>, Vec<Vec<String>>)> {
    let text = std::fs::read_to_string(path)?;
    let mut lines = text.lines();
    let header = lines.next().map(parse_csv_line).unwrap_or_default();
    let rows: Vec<Vec<String>> = lines.map(parse_csv_line).collect();
    let skip = rows.len().saturating_sub(n);
    Ok((header, rows.into_iter().skip(skip).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(d: u32, h: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 11, d, h, 0, 0).unwrap()
    }

    #[test]
    fn iso_has_millis_and_offset() {
        let s = iso(at(30, 4));
        assert!(s.starts_with("2026-11-30T04:00:00.000"));
        assert!(s.len() == 29 && (s.as_bytes()[23] == b'+' || s.as_bytes()[23] == b'-'), "{s}");
    }

    #[test]
    fn csv_roundtrip() {
        let l = format!("{},{}", csv_escape("a,b"), csv_escape("q\"x"));
        assert_eq!(parse_csv_line(&l), vec!["a,b", "q\"x"]);
    }
}
