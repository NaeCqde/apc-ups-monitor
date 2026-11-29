//! `config.toml`: recording and daemon settings, with live get/set by dotted key.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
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

/// Log verbosity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    /// Only problems.
    Warn,
    /// Normal operation.
    Info,
    /// Everything, including requests.
    Debug,
}

/// `[daemon]` table.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DaemonConfig {
    /// Seconds between attempts to open the UPS while it is missing.
    pub reconnect_s: f64,
    /// Rotate the records file at this size (megabytes, fractions allowed).
    pub rotate_max_mb: f64,
    /// Also rotate when the local date changes.
    pub rotate_daily: bool,
    /// `fsync` after every CSV row.
    pub fsync: bool,
    /// Log verbosity.
    pub log_level: LogLevel,
    /// Socket path (empty = default). Read at startup only.
    pub socket: String,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self { reconnect_s: 2.0, rotate_max_mb: 50.0, rotate_daily: true, fsync: true, log_level: LogLevel::Info, socket: String::new() }
    }
}

impl DaemonConfig {
    /// Reject values the daemon cannot honour.
    pub fn validate(&self) -> Result<(), String> {
        if !self.reconnect_s.is_finite() || !(0.1..=3600.0).contains(&self.reconnect_s) {
            return Err("reconnect_s must be between 0.1 and 3600".into());
        }
        if !self.rotate_max_mb.is_finite() || !(0.01..=100_000.0).contains(&self.rotate_max_mb) {
            return Err("rotate_max_mb must be between 0.01 and 100000".into());
        }
        Ok(())
    }

    /// Rotation size in bytes.
    pub fn rotate_max_bytes(&self) -> u64 {
        (self.rotate_max_mb * 1024.0 * 1024.0) as u64
    }

    /// Retry period as a duration.
    pub fn reconnect(&self) -> std::time::Duration {
        std::time::Duration::from_secs_f64(self.reconnect_s)
    }
}

/// Description of one config key (for `config list` and validation).
pub struct KeySpec {
    /// Dotted key.
    pub key: &'static str,
    /// JSON type name.
    pub ty: &'static str,
    /// Allowed values.
    pub range: &'static str,
    /// Applied immediately (false = needs a restart).
    pub live: bool,
    /// One line.
    pub about: &'static str,
}

/// Every key, in file order.
pub const KEYS: &[KeySpec] = &[
    KeySpec { key: "record.mode", ty: "string", range: "interval|event|both|off", live: true, about: "what is recorded" },
    KeySpec { key: "record.interval_s", ty: "number", range: ">= 0.1", live: true, about: "seconds between interval rows" },
    KeySpec { key: "record.event_poll_ms", ty: "integer", range: ">= 10", live: true, about: "status poll period for event detection" },
    KeySpec { key: "record.path", ty: "string", range: "non-empty path, ~ expanded", live: true, about: "records.csv path (events.csv next to it)" },
    KeySpec { key: "record.voltage_delta_v", ty: "number", range: "> 0", live: true, about: "input.voltage change that is an event" },
    KeySpec { key: "daemon.reconnect_s", ty: "number", range: "0.1..3600", live: true, about: "seconds between reconnect attempts" },
    KeySpec { key: "daemon.rotate_max_mb", ty: "number", range: "0.01..100000", live: true, about: "rotate records.csv at this size (MB)" },
    KeySpec { key: "daemon.rotate_daily", ty: "boolean", range: "true|false", live: true, about: "rotate records.csv at local midnight" },
    KeySpec { key: "daemon.fsync", ty: "boolean", range: "true|false", live: true, about: "fsync after every CSV row" },
    KeySpec { key: "daemon.log_level", ty: "string", range: "warn|info|debug", live: true, about: "log verbosity" },
    KeySpec { key: "daemon.socket", ty: "string", range: "path, empty = default", live: false, about: "socket path (--socket and $APC_UPS_SOCKET win)" },
];

/// Keys that need a restart.
pub fn restart_keys() -> Vec<&'static str> {
    KEYS.iter().filter(|k| !k.live).map(|k| k.key).collect()
}

/// One changed key between two configs.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// Dotted key.
    pub key: &'static str,
    /// Old value.
    pub old: Value,
    /// New value.
    pub new: Value,
    /// Applied without restart.
    pub live: bool,
}

impl Change {
    /// JSON form used in replies.
    pub fn to_json(&self) -> Value {
        json!({"key": self.key, "old": self.old, "new": self.new, "applied": self.live, "restart_required": !self.live})
    }
}

/// Whole file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Recording settings.
    pub record: RecordConfig,
    /// Daemon settings.
    pub daemon: DaemonConfig,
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

    /// Value of a dotted key (or of a whole section such as `record`).
    pub fn get(&self, key: &str) -> Result<Value, String> {
        let mut v = self.json();
        for part in key.split('.') {
            v = v.get(part).cloned().ok_or_else(|| format!("unknown config key `{key}` (see `config list`)"))?;
        }
        Ok(v)
    }

    /// A copy with `key` set to `value` (JSON scalar), type- and range-checked.
    pub fn set(&self, key: &str, value: Value) -> Result<Config, String> {
        let spec = KEYS.iter().find(|k| k.key == key).ok_or_else(|| format!("unknown config key `{key}` (see `config list`)"))?;
        if value.is_array() || value.is_object() {
            return Err(format!("value for {key} must be a JSON scalar"));
        }
        let (section, name) = key.split_once('.').ok_or_else(|| "bad key".to_string())?;
        let mut v = self.json();
        v[section][name] = value;
        let c: Config = serde_json::from_value(v).map_err(|e| format!("invalid value for {key} ({}: {}): {e}", spec.ty, spec.range))?;
        c.validate().map_err(|e| format!("invalid value for {key}: {e}"))?;
        Ok(c)
    }

    /// A copy with one key (or everything) back at its default.
    pub fn reset(&self, key: Option<&str>) -> Result<Config, String> {
        let d = Config::default();
        match key {
            None => Ok(d),
            Some(k) => self.set(k, d.get(k)?),
        }
    }

    /// Keys whose value differs.
    pub fn changes(&self, new: &Config) -> Vec<Change> {
        KEYS.iter()
            .filter_map(|k| {
                let (old, nv) = (self.get(k.key).ok()?, new.get(k.key).ok()?);
                (old != nv).then_some(Change { key: k.key, old, new: nv, live: k.live })
            })
            .collect()
    }

    /// `config_get` without a key: whole config, file path, restart-only keys, key table.
    pub fn describe(&self, path: Option<&Path>) -> Value {
        let d = Config::default();
        let keys: Vec<Value> = KEYS
            .iter()
            .map(|k| json!({"key": k.key, "type": k.ty, "range": k.range, "default": d.get(k.key).unwrap_or(Value::Null), "live": k.live, "about": k.about}))
            .collect();
        json!({
            "record": self.json()["record"],
            "daemon": self.json()["daemon"],
            "config_path": path.map(|p| p.display().to_string()),
            "restart_required_keys": restart_keys(),
            "keys": keys,
        })
    }

    /// Read and parse an existing file (no creation).
    pub fn load(path: &Path) -> Result<Self, String> {
        let t = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::parse(&t).map_err(|e| format!("{}: {e}", path.display()))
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
        let write = |tmp: &Path| -> std::io::Result<()> {
            use std::io::Write;
            let mut f = std::fs::File::create(tmp)?;
            f.write_all(self.to_toml().as_bytes())?;
            f.sync_all()
        };
        write(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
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
    fn daemon_defaults_and_partial() {
        let c = Config::parse("[daemon]\nfsync = false\nlog_level = \"debug\"\n").unwrap();
        assert!(!c.daemon.fsync);
        assert_eq!(c.daemon.log_level, LogLevel::Debug);
        assert_eq!(c.daemon.reconnect_s, 2.0);
        assert_eq!(c.daemon.rotate_max_bytes(), 50 * 1024 * 1024);
        assert!(Config::parse("[daemon]\nreconnect_s = 0.0").is_err());
        assert!(Config::parse("[daemon]\nlog_level = \"loud\"").is_err());
    }

    #[test]
    fn every_key_has_a_value_and_set_roundtrips() {
        let c = Config::default();
        for k in KEYS {
            let v = c.get(k.key).unwrap();
            assert_eq!(c.set(k.key, v.clone()).unwrap(), c, "{}", k.key);
        }
        assert_eq!(c.get("record").unwrap()["mode"], json!("both"));
    }

    #[test]
    fn set_validates_type_and_range() {
        let c = Config::default();
        assert_eq!(c.set("record.mode", json!("off")).unwrap().record.mode, Mode::Off);
        assert_eq!(c.set("daemon.rotate_max_mb", json!(1)).unwrap().daemon.rotate_max_mb, 1.0);
        assert!(c.set("record.mode", json!("nope")).unwrap_err().contains("record.mode"));
        assert!(c.set("record.mode", json!(3)).is_err());
        assert!(c.set("record.interval_s", json!("fast")).is_err());
        assert!(c.set("record.interval_s", json!(0.01)).unwrap_err().contains(">= 0.1"));
        assert!(c.set("record.event_poll_ms", json!(1.5)).is_err());
        assert!(c.set("daemon.fsync", json!("yes")).is_err());
        assert!(c.set("daemon.reconnect_s", json!(99999)).is_err());
        assert!(c.set("daemon.log_level", json!("trace")).is_err());
        assert!(c.set("daemon.nope", json!(1)).unwrap_err().contains("unknown config key"));
        assert!(c.set("record", json!(1)).is_err());
        assert!(c.set("record.mode", json!(["a"])).unwrap_err().contains("scalar"));
        assert!(c.set("record.mode", Value::Null).is_err());
    }

    #[test]
    fn reset_and_changes() {
        let c = Config::default().set("daemon.fsync", json!(false)).unwrap().set("daemon.socket", json!("/tmp/s")).unwrap();
        let ch = Config::default().changes(&c);
        assert_eq!(ch.len(), 2);
        assert!(ch.iter().any(|x| x.key == "daemon.socket" && !x.live && x.new == json!("/tmp/s")));
        assert!(c.reset(Some("daemon.fsync")).unwrap().daemon.fsync);
        assert_eq!(c.reset(None).unwrap(), Config::default());
        assert!(c.reset(Some("x.y")).is_err());
        assert_eq!(restart_keys(), vec!["daemon.socket"]);
    }

    #[test]
    fn persist_is_atomic_and_load_reads_it() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        let c = Config::default().set("record.mode", json!("off")).unwrap();
        c.save(&p).unwrap();
        assert_eq!(Config::load(&p).unwrap(), c);
        assert!(!d.path().join("config.toml.tmp").exists());
        std::fs::write(&p, "[record]\nmode = \"zzz\"").unwrap();
        assert!(Config::load(&p).is_err());
        assert!(Config::load(&d.path().join("missing.toml")).is_err());
    }

    #[test]
    fn describe_lists_keys() {
        let v = Config::default().describe(Some(Path::new("/x/config.toml")));
        assert_eq!(v["config_path"], json!("/x/config.toml"));
        assert_eq!(v["keys"].as_array().unwrap().len(), KEYS.len());
        assert_eq!(v["restart_required_keys"], json!(["daemon.socket"]));
        assert_eq!(v["daemon"]["reconnect_s"], json!(2.0));
    }

    #[test]
    fn events_path_next_to_records() {
        let r = RecordConfig { path: "/tmp/x/records.csv".into(), ..RecordConfig::default() };
        assert_eq!(r.events_path(), PathBuf::from("/tmp/x/events.csv"));
    }
}
