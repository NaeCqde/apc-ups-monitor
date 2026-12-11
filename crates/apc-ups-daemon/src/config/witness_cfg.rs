//! `[witness]` table and the `name=host:port` entries of `witness.hosts`.
//!
//! The witness probes a few LAN hosts every second while the daemon runs, so the CSV shows which
//! devices lost power when the UPS output failed (see SPEC-WITNESS.md).

use super::{expand_tilde, Config, MAX_MS, MAX_SECONDS};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;

/// Longest host name (it is one CSV column).
pub const NAME_MAX: usize = 32;

/// One parsed `name=host:port` entry.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HostSpec {
    /// Column name in the witness CSV: 1..=32 chars of `[A-Za-z0-9_-]`, unique in the list.
    pub name: String,
    /// Hostname or IPv4/IPv6 literal (no brackets, no port).
    pub host: String,
    /// TCP port, 1..=65535.
    pub port: u16,
}

impl HostSpec {
    /// Parse `"name=host:port"`. Every error names the entry it came from.
    pub fn parse(s: &str) -> Result<Self, String> {
        let bad = |why: &str| format!("invalid witness host `{s}`: {why} (want name=host:port)");
        let (name, addr) = s.split_once('=').ok_or_else(|| bad("missing `=`"))?;
        if name.is_empty() || name.chars().count() > NAME_MAX {
            return Err(bad(&format!("name must be 1..={NAME_MAX} characters")));
        }
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return Err(bad("name may only hold A-Z, a-z, 0-9, _ and -"));
        }
        // rsplit: an IPv6 literal keeps its colons; `[::1]:22` is accepted too.
        let (host, port) = addr.rsplit_once(':').ok_or_else(|| bad("missing `:port`"))?;
        let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
        if host.is_empty() {
            return Err(bad("empty host"));
        }
        if !host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-' | '_' | '%')) {
            return Err(bad("host may only be a hostname or an IPv4/IPv6 literal"));
        }
        let port: u16 = port.parse().map_err(|_| bad("port must be 1..=65535"))?;
        if port == 0 {
            return Err(bad("port must be 1..=65535"));
        }
        Ok(Self { name: name.to_string(), host: host.to_string(), port })
    }
}

/// `[witness]` table.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WitnessConfig {
    /// Opt-in: `false` (the default) means the daemon never probes anything.
    pub enabled: bool,
    /// Seconds between two probe rounds.
    pub interval_s: f64,
    /// Timeout of one probe (ms).
    pub timeout_ms: u64,
    /// One `"name=host:port"` per probed host.
    pub hosts: Vec<String>,
    /// Folder of the witness files (empty = `<record.dir>/witness`).
    pub dir: String,
}

impl Default for WitnessConfig {
    fn default() -> Self {
        Self { enabled: false, interval_s: 1.0, timeout_ms: 400, hosts: Vec::new(), dir: String::new() }
    }
}

impl WitnessConfig {
    /// Reject values the witness task cannot honour.
    pub fn validate(&self) -> Result<(), String> {
        if !self.interval_s.is_finite() || self.interval_s < 0.1 || self.interval_s > MAX_SECONDS {
            return Err("interval_s must be >= 0.1 and <= 86400".into());
        }
        if self.timeout_ms < 10 || self.timeout_ms > MAX_MS {
            return Err("timeout_ms must be >= 10 and <= 86400000".into());
        }
        self.hosts_parsed()?;
        Ok(())
    }

    /// The parsed host list; names must be unique (they are the CSV columns).
    pub fn hosts_parsed(&self) -> Result<Vec<HostSpec>, String> {
        let mut seen = HashSet::new();
        let mut out = Vec::with_capacity(self.hosts.len());
        for s in &self.hosts {
            let h = HostSpec::parse(s)?;
            if !seen.insert(h.name.clone()) {
                return Err(format!("invalid witness host `{s}`: name `{}` is used twice", h.name));
            }
            out.push(h);
        }
        Ok(out)
    }

    /// Folder of the witness files: `dir`, or `record.dir`'s `witness` subfolder when empty.
    pub fn log_dir(&self, record_dir: &str) -> PathBuf {
        let dir = self.dir.trim();
        if dir.is_empty() {
            expand_tilde(record_dir).join("witness")
        } else {
            expand_tilde(dir)
        }
    }
}

impl Config {
    /// Folder of the witness files (see [`WitnessConfig::log_dir`]).
    pub fn witness_dir(&self) -> PathBuf {
        self.witness.log_dir(&self.record.dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(s: &str) -> Result<HostSpec, String> {
        HostSpec::parse(s)
    }

    #[test]
    fn parses_names_hosts_and_ports() {
        assert_eq!(h("router=192.168.0.1:80").unwrap(), HostSpec { name: "router".into(), host: "192.168.0.1".into(), port: 80 });
        assert_eq!(h("win=192.168.0.29:22").unwrap().port, 22);
        assert_eq!(h("inet=1.1.1.1:443").unwrap().name, "inet");
        assert_eq!(h("lo=localhost:8080").unwrap().host, "localhost");
        assert_eq!(h("v6=::1:22").unwrap(), HostSpec { name: "v6".into(), host: "::1".into(), port: 22 });
        assert_eq!(h("v6=[::1]:22").unwrap(), HostSpec { name: "v6".into(), host: "::1".into(), port: 22 });
        assert_eq!(h("a1_-=host.example:65535").unwrap().port, 65535);
    }

    #[test]
    fn rejects_bad_entries_and_names_the_entry() {
        for (s, why) in [
            ("router", "missing `=`"),
            ("=1.1.1.1:80", "name must be"),
            ("x=1.1.1.1", "missing `:port`"),
            ("x=:80", "empty host"),
            ("x=1.1.1.1:0", "port must be"),
            ("x=1.1.1.1:70000", "port must be"),
            ("x=1.1.1.1:http", "port must be"),
            ("bad name=1.1.1.1:80", "name may only hold"),
            ("x=a/b:80", "host may only be"),
        ] {
            let e = h(s).unwrap_err();
            assert!(e.contains(&format!("`{s}`")), "{e}");
            assert!(e.contains(why), "{e}: want {why}");
        }
        assert!(h(&format!("{}=h:1", "n".repeat(NAME_MAX + 1))).is_err());
        assert!(h(&format!("{}=h:1", "n".repeat(NAME_MAX))).is_ok());
    }

    #[test]
    fn config_defaults_validate_and_reject_duplicate_names() {
        let c = Config::default();
        assert!(!c.witness.enabled, "opt-in");
        assert_eq!(c.witness.interval_s, 1.0);
        assert_eq!(c.witness.timeout_ms, 400);
        assert!(c.witness.hosts.is_empty());
        assert_eq!(c.witness_dir(), expand_tilde(&c.record.dir).join("witness"));
        assert!(Config::parse("[witness]\ninterval_s = 0.05\n").is_err());
        assert!(Config::parse("[witness]\ntimeout_ms = 5\n").is_err());
        let dup = "[witness]\nhosts = [\"a=1.1.1.1:80\", \"a=2.2.2.2:80\"]\n";
        let e = Config::parse(dup).unwrap_err();
        assert!(e.contains("`a=2.2.2.2:80`") && e.contains("used twice"), "{e}");
        let ok = Config::parse("[witness]\nenabled = true\nhosts = [\"a=1.1.1.1:80\", \"b=2.2.2.2:22\"]\ndir = \"/tmp/w\"\n").unwrap();
        assert_eq!(ok.witness.hosts_parsed().unwrap().len(), 2);
        assert_eq!(ok.witness.log_dir(&ok.record.dir), PathBuf::from("/tmp/w"));
        assert_eq!(ok.witness.hosts_parsed().unwrap()[1].port, 22);
    }

    #[test]
    fn hosts_are_settable_as_a_list() {
        let c = Config::default().set("witness.hosts", serde_json::json!(["a=1.1.1.1:80"])).unwrap();
        assert_eq!(c.witness.hosts, vec!["a=1.1.1.1:80".to_string()]);
        assert!(Config::default().set("witness.hosts", serde_json::json!(["nope"])).is_err());
        assert!(Config::default().set("witness.hosts", serde_json::json!("a=1.1.1.1:80")).is_err());
        assert!(Config::default().set("witness.hosts", serde_json::json!([1])).is_err());
        assert!(Config::default().set("witness.enabled", serde_json::json!(["yes"])).is_err());
    }
}
