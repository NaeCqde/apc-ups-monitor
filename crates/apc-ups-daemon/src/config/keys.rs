//! Dotted-key table and live get/set/reset/diff over [`Config`].

use super::Config;
use serde_json::{json, Value};
use std::path::Path;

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
    KeySpec {
        key: "record.mode",
        ty: "string",
        range: "interval|event|both|off",
        live: true,
        about: "what is recorded",
    },
    KeySpec {
        key: "record.interval_s",
        ty: "number",
        range: ">= 0.1, <= 86400",
        live: true,
        about: "seconds between interval rows",
    },
    KeySpec {
        key: "record.event_poll_ms",
        ty: "integer",
        range: ">= 10, <= 86400000",
        live: true,
        about: "status poll period for event detection",
    },
    KeySpec {
        key: "record.dir",
        ty: "string",
        range: "non-empty path, ~ expanded",
        live: true,
        about: "folder with records/ and events/ (one CSV per local date)",
    },
    KeySpec {
        key: "record.voltage_delta_v",
        ty: "number",
        range: "> 0",
        live: true,
        about: "input.voltage change that is an event",
    },
    KeySpec {
        key: "daemon.reconnect_s",
        ty: "number",
        range: "0.1..3600",
        live: true,
        about: "seconds between reconnect attempts",
    },
    KeySpec {
        key: "daemon.fsync",
        ty: "boolean",
        range: "true|false",
        live: true,
        about: "fsync at all (false = never sync)",
    },
    KeySpec {
        key: "daemon.fsync_interval_s",
        ty: "number",
        range: ">= 0.1, <= 86400",
        live: true,
        about: "interval rows are synced at most this often (event rows always)",
    },
    KeySpec {
        key: "daemon.log_level",
        ty: "string",
        range: "warn|info|debug",
        live: true,
        about: "log verbosity",
    },
    KeySpec {
        key: "daemon.socket",
        ty: "string",
        range: "path, empty = default",
        live: false,
        about: "socket path (--socket and $APC_UPS_SOCKET win)",
    },
    KeySpec {
        key: "witness.enabled",
        ty: "boolean",
        range: "true|false",
        live: true,
        about: "probe witness.hosts every interval_s (opt-in)",
    },
    KeySpec {
        key: "witness.interval_s",
        ty: "number",
        range: ">= 0.1, <= 86400",
        live: true,
        about: "seconds between two probe rounds",
    },
    KeySpec {
        key: "witness.timeout_ms",
        ty: "integer",
        range: ">= 10, <= 86400000",
        live: true,
        about: "timeout of one TCP probe",
    },
    KeySpec {
        key: "witness.hosts",
        ty: "array",
        range: "[\"name=host:port\"]",
        live: true,
        about: "probed hosts; name is the CSV column",
    },
    KeySpec {
        key: "witness.dir",
        ty: "string",
        range: "path, empty = <record.dir>/witness",
        live: true,
        about: "folder of the witness CSVs (one per local date)",
    },
];

/// Why a removed key cannot be set (None for every other key).
pub fn removed_key_message(key: &str) -> Option<String> {
    let why = match key {
        "record.path" => "replaced by record.dir (folder with records/ and events/)",
        "daemon.rotate_max_mb" => "removed: files rotate only by date, never by size",
        "daemon.rotate_daily" => "removed: files always rotate daily",
        _ => return None,
    };
    Some(format!("config key `{key}` {why}"))
}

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

impl Config {
    /// Value of a dotted key (or of a whole section such as `record`).
    pub fn get(&self, key: &str) -> Result<Value, String> {
        let mut v = self.json();
        for part in key.split('.') {
            v = v
                .get(part)
                .cloned()
                .ok_or_else(|| format!("unknown config key `{key}` (see `config list`)"))?;
        }
        Ok(v)
    }

    /// A copy with `key` set to `value` (JSON scalar), type- and range-checked.
    pub fn set(&self, key: &str, value: Value) -> Result<Config, String> {
        if let Some(m) = removed_key_message(key) {
            return Err(m);
        }
        let spec = KEYS
            .iter()
            .find(|k| k.key == key)
            .ok_or_else(|| format!("unknown config key `{key}` (see `config list`)"))?;
        // `witness.hosts` is the one key whose value is a JSON array; every other key is a scalar.
        if (value.is_array() || value.is_object()) && !(value.is_array() && spec.ty == "array") {
            return Err(format!("value for {key} must be a JSON scalar"));
        }
        if spec.ty == "array" && !value.is_array() {
            return Err(format!("invalid value for {key} ({}: {}): expected a JSON array", spec.ty, spec.range));
        }
        let (section, name) = key.split_once('.').ok_or_else(|| "bad key".to_string())?;
        let mut v = self.json();
        v[section][name] = value;
        let c: Config = serde_json::from_value(v)
            .map_err(|e| format!("invalid value for {key} ({}: {}): {e}", spec.ty, spec.range))?;
        c.validate()
            .map_err(|e| format!("invalid value for {key}: {e}"))?;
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
                (old != nv).then_some(Change {
                    key: k.key,
                    old,
                    new: nv,
                    live: k.live,
                })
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
            "witness": self.json()["witness"],
            "config_path": path.map(|p| p.display().to_string()),
            "restart_required_keys": restart_keys(),
            "keys": keys,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Mode;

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
        assert_eq!(
            c.set("record.mode", json!("off")).unwrap().record.mode,
            Mode::Off
        );
        assert_eq!(
            c.set("record.dir", json!("/x")).unwrap().record.dir,
            "/x"
        );
        for k in ["record.path", "daemon.rotate_max_mb", "daemon.rotate_daily"] {
            let e = c.set(k, json!(1)).unwrap_err();
            assert!(e.contains(k) && (e.contains("replaced") || e.contains("removed")), "{e}");
        }
        assert!(c
            .set("record.mode", json!("nope"))
            .unwrap_err()
            .contains("record.mode"));
        assert!(c.set("record.mode", json!(3)).is_err());
        // `witness.hosts` is the one array key; everything else stays a scalar
        assert_eq!(c.set("witness.hosts", json!(["a=1.1.1.1:80"])).unwrap().witness.hosts.len(), 1);
        assert!(c.set("witness.hosts", json!("a=1.1.1.1:80")).unwrap_err().to_string().contains("JSON array"));
        assert!(c.set("witness.hosts", json!({"a": 1})).unwrap_err().to_string().contains("scalar"));
        assert!(c.set("witness.enabled", json!([true])).unwrap_err().to_string().contains("scalar"));
        assert!(c.set("witness.timeout_ms", json!(1)).unwrap_err().contains(">= 10"));
        assert!(c.set("witness.enabled", json!("yes")).is_err());
        assert!(c.set("record.interval_s", json!("fast")).is_err());
        assert!(c
            .set("record.interval_s", json!(0.01))
            .unwrap_err()
            .contains(">= 0.1"));
        assert!(c.set("record.event_poll_ms", json!(1.5)).is_err());
        assert!(c.set("daemon.fsync", json!("yes")).is_err());
        assert!(c.set("daemon.reconnect_s", json!(99999)).is_err());
        assert!(c.set("daemon.log_level", json!("trace")).is_err());
        assert!(c
            .set("daemon.nope", json!(1))
            .unwrap_err()
            .contains("unknown config key"));
        assert!(c.set("record", json!(1)).is_err());
        assert!(c
            .set("record.mode", json!(["a"]))
            .unwrap_err()
            .contains("scalar"));
        assert!(c.set("record.mode", Value::Null).is_err());
    }

    #[test]
    fn reset_and_changes() {
        let c = Config::default()
            .set("daemon.fsync", json!(false))
            .unwrap()
            .set("daemon.socket", json!("/tmp/s"))
            .unwrap();
        let ch = Config::default().changes(&c);
        assert_eq!(ch.len(), 2);
        assert!(ch
            .iter()
            .any(|x| x.key == "daemon.socket" && !x.live && x.new == json!("/tmp/s")));
        assert!(c.reset(Some("daemon.fsync")).unwrap().daemon.fsync);
        assert_eq!(c.reset(None).unwrap(), Config::default());
        assert!(c.reset(Some("x.y")).is_err());
        assert_eq!(restart_keys(), vec!["daemon.socket"]);
    }

    #[test]
    fn describe_lists_keys() {
        let v = Config::default().describe(Some(Path::new("/x/config.toml")));
        assert_eq!(v["config_path"], json!("/x/config.toml"));
        assert_eq!(v["keys"].as_array().unwrap().len(), KEYS.len());
        assert_eq!(v["restart_required_keys"], json!(["daemon.socket"]));
        assert_eq!(v["daemon"]["reconnect_s"], json!(2.0));
        assert_eq!(v["witness"]["enabled"], json!(false));
        assert_eq!(v["witness"]["timeout_ms"], json!(400));
    }
}
