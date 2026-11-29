//! `[record]` table and the recording mode.

use super::expand_tilde;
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
    /// CSV path (`~` is expanded).
    pub path: String,
    /// `input.voltage` change that counts as an event (volts).
    pub voltage_delta_v: f64,
}

impl Default for RecordConfig {
    fn default() -> Self {
        Self {
            mode: Mode::Both,
            interval_s: 1.0,
            event_poll_ms: 100,
            path: "~/Library/Logs/apc-ups/records.csv".into(),
            voltage_delta_v: 2.0,
        }
    }
}

impl RecordConfig {
    /// Reject values the daemon cannot honour.
    pub fn validate(&self) -> Result<(), String> {
        if !self.interval_s.is_finite() || self.interval_s < 0.1 {
            return Err("interval_s must be >= 0.1".into());
        }
        if self.event_poll_ms < 10 {
            return Err("event_poll_ms must be >= 10".into());
        }
        if !self.voltage_delta_v.is_finite() || self.voltage_delta_v <= 0.0 {
            return Err("voltage_delta_v must be > 0".into());
        }
        if self.path.trim().is_empty() {
            return Err("path must not be empty".into());
        }
        Ok(())
    }

    /// `path` with `~` expanded.
    pub fn records_path(&self) -> PathBuf {
        expand_tilde(&self.path)
    }

    /// `events.csv` next to the records file.
    pub fn events_path(&self) -> PathBuf {
        self.records_path().with_file_name("events.csv")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_path_next_to_records() {
        let r = RecordConfig {
            path: "/tmp/x/records.csv".into(),
            ..RecordConfig::default()
        };
        assert_eq!(r.events_path(), PathBuf::from("/tmp/x/events.csv"));
    }
}
