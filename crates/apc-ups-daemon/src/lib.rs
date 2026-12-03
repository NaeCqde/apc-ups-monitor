//! `apc-ups-monitor-daemon`: owns the UPS HID device on one thread, serves a Unix socket, records state.
#![deny(unsafe_code)]

pub mod config;
pub mod device;
pub mod events;
pub mod protocol;
pub mod record;
pub mod server;

use config::LogLevel;
use std::sync::atomic::{AtomicU8, Ordering};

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
        eprintln!("{} {tag}{msg}", chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f%:z"));
    }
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
}
