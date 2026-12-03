//! Helpers shared by the commands: device/daemon access and small formatters.

use apc_ups::client::{default_socket_path, Client};
use apc_ups::{Error, FieldValue, Snapshot, Ups};
use serde_json::Value;
use std::time::Duration;

pub fn fmt_value(f: &FieldValue) -> String {
    let mut s = if f.unit.is_empty() { format!("{}", f.value) } else { format!("{} {}", f.value, f.unit) };
    if let Some(t) = &f.text {
        // `text` can come from a string descriptor of the device.
        s = format!("{} ({s})", clean(t));
    }
    s
}

/// Escape control characters in device-supplied text. A crafted HID descriptor/report could otherwise
/// put ANSI/OSC escape sequences into the terminal (clear the screen, change the title, copy via OSC 52).
pub fn clean(s: &str) -> String {
    if !s.chars().any(char::is_control) {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        if c.is_control() {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

pub fn open(write: bool) -> Result<Ups, Error> {
    // The device is opened exclusively (macOS); another process (e.g. `watch`) may hold it for a moment.
    let mut tries = 0;
    let mut ups = loop {
        match Ups::open() {
            Ok(u) => break u,
            Err(e) if tries < 40 && e.to_string().contains("exclusive access") => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(e),
        }
    };
    ups.set_allow_write(write);
    Ok(ups)
}

pub fn connect() -> Result<Client, Error> {
    Client::connect_default().map_err(|e| {
        Error::Io(format!(
            "cannot reach apc-ups-monitor-daemon at {} ({e}). Start it with `apc-ups-monitor daemon install` (or `apc-ups-monitor daemon start`), or use --direct",
            default_socket_path().display()
        ))
    })
}

/// Snapshot from the daemon or, with `direct`, from the device.
pub fn get_snapshot(direct: bool) -> Result<Snapshot, Error> {
    if direct {
        return open(false)?.snapshot();
    }
    let v = connect()?.call("snapshot", Value::Null)?;
    serde_json::from_value(v).map_err(|e| Error::Io(format!("bad snapshot from daemon: {e}")))
}

pub fn require_yes(yes: bool, what: &str) -> Result<(), Error> {
    if yes {
        Ok(())
    } else {
        Err(Error::InvalidArgument(format!("{what} writes to the UPS; add --yes to confirm")))
    }
}

pub fn show(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_escapes_only_control_characters() {
        assert_eq!(clean("APC RS 1200S"), "APC RS 1200S");
        assert_eq!(clean("Ünïcode \"quoted\" \\ ok"), "Ünïcode \"quoted\" \\ ok");
        assert_eq!(clean("x\u{1b}[31mred"), "x\\u{1b}[31mred");
        assert_eq!(clean("a\nb\tc"), "a\\u{a}b\\u{9}c");
    }
}
