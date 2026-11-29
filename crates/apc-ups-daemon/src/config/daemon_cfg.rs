//! `[daemon]` table and the log level.

use serde::{Deserialize, Serialize};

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
        Self {
            reconnect_s: 2.0,
            rotate_max_mb: 50.0,
            rotate_daily: true,
            fsync: true,
            log_level: LogLevel::Info,
            socket: String::new(),
        }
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
