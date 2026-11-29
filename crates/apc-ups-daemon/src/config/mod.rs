//! `config.toml`: recording and daemon settings, with live get/set by dotted key.

mod daemon_cfg;
mod keys;
mod persist;
mod record_cfg;

pub use daemon_cfg::{DaemonConfig, LogLevel};
pub use keys::{restart_keys, Change, KeySpec, KEYS};
pub use persist::{default_config_path, expand_tilde};
pub use record_cfg::{Mode, RecordConfig};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Whole file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Recording settings.
    pub record: RecordConfig,
    /// Daemon settings.
    pub daemon: DaemonConfig,
}

impl Config {
    /// Parse TOML text; missing keys get defaults.
    pub fn parse(text: &str) -> Result<Self, String> {
        let c: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        c.validate()?;
        Ok(c)
    }

    /// Validate every section.
    pub fn validate(&self) -> Result<(), String> {
        self.record.validate()?;
        self.daemon.validate()
    }

    fn json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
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
    fn daemon_defaults_and_partial() {
        let c = Config::parse("[daemon]\nfsync = false\nlog_level = \"debug\"\n").unwrap();
        assert!(!c.daemon.fsync);
        assert_eq!(c.daemon.log_level, LogLevel::Debug);
        assert_eq!(c.daemon.reconnect_s, 2.0);
        assert_eq!(c.daemon.rotate_max_bytes(), 50 * 1024 * 1024);
        assert!(Config::parse("[daemon]\nreconnect_s = 0.0").is_err());
        assert!(Config::parse("[daemon]\nlog_level = \"loud\"").is_err());
    }
}
