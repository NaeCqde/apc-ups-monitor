//! `config.toml`: recording settings.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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

/// Whole file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Recording settings.
    pub record: RecordConfig,
}

/// Expand a leading `~/` with `$HOME`.
pub fn expand_tilde(p: &str) -> PathBuf {
    match (p.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(p),
    }
}

/// `$APC_UPS_CONFIG` or `~/Library/Application Support/apc-ups/config.toml`.
pub fn default_config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("APC_UPS_CONFIG").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    expand_tilde("~/Library/Application Support/apc-ups/config.toml")
}

impl Config {
    /// Parse TOML text; missing keys get defaults.
    pub fn parse(text: &str) -> Result<Self, String> {
        let c: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        c.record.validate()?;
        Ok(c)
    }

    /// Serialize to TOML.
    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }

    /// Load the file, creating it with defaults when missing.
    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(t) => Self::parse(&t).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let c = Config::default();
                c.save(path)?;
                Ok(c)
            }
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Write the file (creates the directory).
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, self.to_toml()).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_roundtrip() {
        let c = Config::default();
        assert_eq!(Config::parse(&c.to_toml()).unwrap(), c);
        assert_eq!(Config::parse("").unwrap(), c);
    }

    #[test]
    fn parse_partial() {
        let c = Config::parse("[record]\nmode = \"event\"\nevent_poll_ms = 250\n").unwrap();
        assert_eq!(c.record.mode, Mode::Event);
        assert_eq!(c.record.event_poll_ms, 250);
        assert_eq!(c.record.interval_s, 1.0);
    }

    #[test]
    fn rejects_bad_values() {
        assert!(Config::parse("[record]\nmode = \"sometimes\"").is_err());
        assert!(Config::parse("[record]\ninterval_s = 0.0").is_err());
        assert!(Config::parse("[record]\nevent_poll_ms = 1").is_err());
    }

    #[test]
    fn load_creates_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub/config.toml");
        let c = Config::load_or_create(&p).unwrap();
        assert!(p.exists());
        assert_eq!(Config::load_or_create(&p).unwrap(), c);
    }

    #[test]
    fn events_path_next_to_records() {
        let r = RecordConfig { path: "/tmp/x/records.csv".into(), ..RecordConfig::default() };
        assert_eq!(r.events_path(), PathBuf::from("/tmp/x/events.csv"));
    }
}
