//! `apc-ups-monitor daemon run`: owns the UPS HID device on one thread, serves a local socket (a named pipe
//! on Windows), and records the state. It is this program's resident mode, not a separate binary.
#![deny(unsafe_code)]

pub mod cli;
pub mod config;
pub mod device;
pub mod events;
pub mod ipc;
pub mod protocol;
pub mod record;
pub mod server;
pub mod witness;

use config::LogLevel;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

static LEVEL: AtomicU8 = AtomicU8::new(LogLevel::Info as u8);

/// Set the log verbosity (takes effect immediately, process wide).
pub fn set_log_level(l: LogLevel) {
    LEVEL.store(l as u8, Ordering::Relaxed);
}

/// Current log verbosity.
pub fn log_level() -> LogLevel {
    match LEVEL.load(Ordering::Relaxed) {
        0 => LogLevel::Warn,
        1 => LogLevel::Info,
        _ => LogLevel::Debug,
    }
}

fn emit(level: LogLevel, tag: &str, msg: &str) {
    if level <= log_level() {
        // The message can contain text from the UPS (string descriptors) or a config value: a control
        // character could otherwise inject a line into the log or an ANSI/OSC sequence into a terminal
        // that runs `daemon logs`.
        let msg = one_line(msg);
        let line = format!("{} {tag}{msg}", chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f%:z"));
        eprintln!("{line}");
        if let Some(file) = log_file() {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
                let _ = writeln!(f, "{line}");
            }
        }
    }
}

/// Escape control characters so one log call stays one line and cannot carry terminal escapes.
fn one_line(s: &str) -> String {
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

/// Where the log is kept when the daemon has no console to write to: `$APC_UPS_LOG`, else on Windows
/// `<LOCALAPPDATA>\apc-ups\logs\apc-ups-monitor-daemon.log`. `None` on macOS and Linux, where the service
/// manager redirects stderr (launchd `StandardErrorPath`, systemd's journal).
fn log_file() -> Option<&'static PathBuf> {
    static FILE: OnceLock<Option<PathBuf>> = OnceLock::new();
    FILE.get_or_init(|| {
        if let Some(p) = std::env::var_os("APC_UPS_LOG").filter(|p| !p.is_empty()) {
            let p = PathBuf::from(p);
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            return Some(p);
        }
        #[cfg(windows)]
        {
            let dir = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?.join("apc-ups").join("logs");
            std::fs::create_dir_all(&dir).ok()?;
            Some(dir.join("apc-ups-monitor-daemon.log"))
        }
        #[cfg(not(windows))]
        None
    })
    .as_ref()
}

/// Info line with timestamp.
pub fn log(msg: &str) {
    emit(LogLevel::Info, "", msg);
}

/// Problem line (shown at every level).
pub fn log_warn(msg: &str) {
    emit(LogLevel::Warn, "WARN ", msg);
}

/// Detail line (only at `debug`).
pub fn log_debug(msg: &str) {
    emit(LogLevel::Debug, "DEBUG ", msg);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_level_roundtrip() {
        for l in [LogLevel::Warn, LogLevel::Debug, LogLevel::Info] {
            set_log_level(l);
            assert_eq!(log_level(), l);
        }
    }

    #[test]
    fn log_text_cannot_inject_control_characters() {
        assert_eq!(one_line("UPS connected (APC RS 1200S)"), "UPS connected (APC RS 1200S)");
        let escaped = one_line("a\nb\u{1b}[2Jc\rd");
        assert!(!escaped.chars().any(char::is_control), "{escaped}");
        assert!(escaped.contains("\\u{a}") && escaped.contains("\\u{1b}") && escaped.contains("\\u{d}"), "{escaped}");
    }
}
