//! `config.toml`: recording and daemon settings, with live get/set by dotted key.

mod daemon_cfg;
mod keys;
mod persist;
mod record_cfg;
mod witness_cfg;

pub use daemon_cfg::{DaemonConfig, LogLevel};
pub use keys::{removed_key_message, restart_keys, Change, KeySpec, KEYS};
pub use persist::{default_config_path, expand_tilde};
pub use record_cfg::{Mode, RecordConfig};
pub use witness_cfg::{HostSpec, WitnessConfig};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Longest interval (and timeout) a config value may ask for: a day, far above any real use and
/// low enough that `Instant::now() + duration` cannot overflow on any platform.
pub(crate) const MAX_SECONDS: f64 = 86_400.0;
/// Same limit for the millisecond keys.
pub(crate) const MAX_MS: u64 = 86_400_000;

/// Whole file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Recording settings.
    pub record: RecordConfig,
    /// Daemon settings.
    pub daemon: DaemonConfig,
    /// Host probing (opt-in, off by default).
    pub witness: WitnessConfig,
}

impl Config {
    /// Parse TOML text; missing keys get defaults.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut v: toml::Value = toml::from_str(text).map_err(|e| e.to_string())?;
        migrate_legacy_keys(&mut v);
        let c: Config = v.try_into().map_err(|e: toml::de::Error| e.to_string())?;
        c.validate()?;
        Ok(c)
    }

    /// Validate every section.
    pub fn validate(&self) -> Result<(), String> {
        self.record.validate()?;
        self.daemon.validate()?;
        self.witness.validate()
    }

    fn json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// Drop removed keys (`record.path`, `daemon.rotate_max_mb`, `daemon.rotate_daily`) with one warning;
/// an old `record.path` gives `record.dir` its parent folder when `record.dir` is absent.
fn migrate_legacy_keys(v: &mut toml::Value) {
    let mut found = Vec::new();
    for (section, key) in [("record", "path"), ("daemon", "rotate_max_mb"), ("daemon", "rotate_daily")] {
        let Some(t) = v.get_mut(section).and_then(|s| s.as_table_mut()) else { continue };
        let Some(old) = t.remove(key) else { continue };
        found.push(format!("{section}.{key}"));
        let parent = old.as_str().and_then(|p| std::path::Path::new(p).parent()).map(|p| p.to_string_lossy().into_owned());
        if let (("record", "path"), Some(parent), false) = ((section, key), parent, t.contains_key("dir")) {
            if !parent.is_empty() {
                t.insert("dir".into(), toml::Value::String(parent));
            }
        }
    }
    if !found.is_empty() {
        crate::log_warn(&format!("config: ignoring removed key(s) {} (files now rotate daily in record.dir; see README)", found.join(", ")));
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
    fn rejects_intervals_that_could_not_become_a_safe_duration() {
        // A huge value used to pass validation and then panic in `Duration::from_secs_f64` (or in
        // `Instant + Duration`) inside the daemon: one `config set` could take the daemon down.
        for text in [
            "[record]\ninterval_s = 1e300\n",
            "[record]\nevent_poll_ms = 9223372036854775807\n",
            "[daemon]\nfsync_interval_s = 1e300\n",
            "[witness]\ninterval_s = 1e300\n",
            "[witness]\ntimeout_ms = 9223372036854775807\n",
        ] {
            let e = Config::parse(text).unwrap_err();
            assert!(e.contains("<= "), "{text}: {e}");
        }
        // The same values through the live-set path (`config_set`).
        assert!(Config::default().set("record.event_poll_ms", serde_json::json!(u64::MAX)).is_err());
        assert!(Config::default().set("witness.timeout_ms", serde_json::json!(u64::MAX)).is_err());
        // The documented limits themselves are valid.
        assert!(Config::parse(
            "[record]\ninterval_s = 86400\nevent_poll_ms = 86400000\n[daemon]\nfsync_interval_s = 86400\n[witness]\ninterval_s = 86400\ntimeout_ms = 86400000\n"
        )
        .is_ok());
    }

    #[test]
    fn daemon_defaults_and_partial() {
        let c = Config::parse("[daemon]\nfsync = false\nlog_level = \"debug\"\n").unwrap();
        assert!(!c.daemon.fsync);
        assert_eq!(c.daemon.log_level, LogLevel::Debug);
        assert_eq!(c.daemon.reconnect_s, 2.0);
        assert!(Config::parse("[daemon]\nreconnect_s = 0.0").is_err());
        assert!(Config::parse("[witness]\nenabled = true\ntimeout_ms = 1").is_err());
        assert!(Config::parse("[daemon]\nlog_level = \"loud\"").is_err());
    }

    #[test]
    fn removed_keys_load_and_path_maps_to_dir() {
        let c = Config::parse("[record]\npath = \"/tmp/old/records.csv\"\n[daemon]\nrotate_max_mb = 5\nrotate_daily = false\n").unwrap();
        assert_eq!(c.record.dir, "/tmp/old");
        assert_eq!(c.daemon, DaemonConfig::default());
        let c = Config::parse("[record]\npath = \"/tmp/old/records.csv\"\ndir = \"/new\"\n").unwrap();
        assert_eq!(c.record.dir, "/new");
        assert_eq!(Config::parse("[record]\npath = 5\n").unwrap().record.dir, RecordConfig::default().dir);
    }
}
