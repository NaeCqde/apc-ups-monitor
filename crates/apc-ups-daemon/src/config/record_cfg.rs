//! `[record]` table and the recording mode.

use super::{expand_tilde, MAX_MS, MAX_SECONDS};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Recording mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Snapshot every `interval_s`.
    Interval,
    /// Only on changes.
    Event,
    /// Interval rows plus event rows.
    Both,
    /// Nothing is written.
    Off,
}

impl Mode {
    /// Rows for events are written.
    pub fn records_events(self) -> bool {
        matches!(self, Mode::Event | Mode::Both)
    }
    /// Rows on a timer are written.
    pub fn records_interval(self) -> bool {
        matches!(self, Mode::Interval | Mode::Both)
    }
}

/// `[record]` table.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordConfig {
    /// Recording mode.
    pub mode: Mode,
    /// Interval for interval rows (seconds).
    pub interval_s: f64,
    /// Period of the cheap status poll used for event detection (ms).
    pub event_poll_ms: u64,
    /// Folder for `records/` and `events/` (`~` is expanded).
    pub dir: String,
    /// `input.voltage` change that counts as an event (volts).
    pub voltage_delta_v: f64,
}

impl Default for RecordConfig {
    fn default() -> Self {
        Self {
            mode: Mode::Both,
            interval_s: 1.0,
            event_poll_ms: 100,
            dir: default_dir(),
            voltage_delta_v: 2.0,
        }
    }
}

/// The folder for `records/` and `events/`: `~/Library/Logs/apc-ups` where `HOME` exists (macOS, Linux),
/// `%LOCALAPPDATA%\apc-ups` on Windows. `~` is not expanded there, so a Windows default must be absolute.
fn default_dir() -> String {
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return std::path::PathBuf::from(local).join("apc-ups").display().to_string();
    }
    "~/Library/Logs/apc-ups".into()
}

impl RecordConfig {
    /// Reject values the daemon cannot honour.
    pub fn validate(&self) -> Result<(), String> {
        if !self.interval_s.is_finite() || self.interval_s < 0.1 || self.interval_s > MAX_SECONDS {
            return Err("interval_s must be >= 0.1 and <= 86400".into());
        }
        if self.event_poll_ms < 10 || self.event_poll_ms > MAX_MS {
            return Err("event_poll_ms must be >= 10 and <= 86400000".into());
        }
        if !self.voltage_delta_v.is_finite() || self.voltage_delta_v <= 0.0 {
            return Err("voltage_delta_v must be > 0".into());
        }
        if self.dir.trim().is_empty() {
            return Err("dir must not be empty".into());
        }
        Ok(())
    }

    /// `dir` with `~` expanded.
    pub fn log_dir(&self) -> PathBuf {
        expand_tilde(&self.dir)
    }

    /// Folder of the dated record files.
    pub fn records_dir(&self) -> PathBuf {
        self.log_dir().join("records")
    }

    /// Folder of the dated event files.
    pub fn events_dir(&self) -> PathBuf {
        self.log_dir().join("events")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_under_dir() {
        let r = RecordConfig { dir: "/tmp/x".into(), ..RecordConfig::default() };
        assert_eq!(r.records_dir(), PathBuf::from("/tmp/x/records"));
        assert_eq!(r.events_dir(), PathBuf::from("/tmp/x/events"));
        assert!(RecordConfig { dir: " ".into(), ..RecordConfig::default() }.validate().is_err());
    }
}
