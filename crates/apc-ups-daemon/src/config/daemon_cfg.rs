//! `[daemon]` table and the log level.

use serde::{Deserialize, Serialize};

use super::MAX_SECONDS;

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
    /// `fsync` at all (`false` = never sync, rows still flushed).
    pub fsync: bool,
    /// Interval rows are synced at most this often (seconds); event rows sync immediately.
    pub fsync_interval_s: f64,
    /// Log verbosity.
    pub log_level: LogLevel,
    /// Socket path (empty = default). Read at startup only.
    pub socket: String,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            reconnect_s: 2.0,
            fsync: true,
            fsync_interval_s: 5.0,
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
        if !self.fsync_interval_s.is_finite() || self.fsync_interval_s < 0.1 || self.fsync_interval_s > MAX_SECONDS {
            return Err("fsync_interval_s must be >= 0.1 and <= 86400".into());
        }
        Ok(())
    }

    /// Retry period as a duration.
    pub fn reconnect(&self) -> std::time::Duration {
        std::time::Duration::from_secs_f64(self.reconnect_s)
    }
}
