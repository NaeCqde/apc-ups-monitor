//! fsync batching: event rows sync immediately, interval rows at most every `fsync_interval_s`.
//!
//! The decision takes the clock as an argument so tests can count syncs without sleeping.

use std::time::{Duration, Instant};

/// Lowest allowed interval.
pub const MIN_INTERVAL_S: f64 = 0.1;

/// When to `sync_data` after writing.
#[derive(Clone, Debug)]
pub struct FsyncPolicy {
    enabled: bool,
    interval: Duration,
    last_sync: Option<Instant>,
}

impl FsyncPolicy {
    /// Policy from the config values (`fsync` = sync at all).
    pub fn new(enabled: bool, interval_s: f64) -> Self {
        Self { enabled, interval: Self::interval(interval_s), last_sync: None }
    }

    fn interval(interval_s: f64) -> Duration {
        if interval_s.is_finite() && interval_s >= MIN_INTERVAL_S {
            Duration::from_secs_f64(interval_s)
        } else {
            Duration::from_secs_f64(MIN_INTERVAL_S)
        }
    }

    /// Apply live config changes.
    pub fn configure(&mut self, enabled: bool, interval_s: f64) {
        self.enabled = enabled;
        self.interval = Self::interval(interval_s);
    }

    /// Whether a row at `now` must be synced (true also marks the sync time).
    pub fn row_due(&self, now: Instant) -> bool {
        self.enabled && self.last_sync.is_none_or(|t| now.saturating_duration_since(t) >= self.interval)
    }

    /// Event rows sync immediately (only `daemon.fsync = false` disables it).
    pub fn event_due(&self) -> bool {
        self.enabled
    }

    /// A `Flush`/`Stop` syncs everything first.
    pub fn flush_due(&self) -> bool {
        self.enabled
    }

    /// Record that a sync happened at `now`.
    pub fn mark(&mut self, now: Instant) {
        self.last_sync = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_batch_and_events_sync_immediately() {
        let t0 = Instant::now();
        let mut p = FsyncPolicy::new(true, 5.0);
        assert!(p.row_due(t0), "first row syncs");
        p.mark(t0);
        assert!(!p.row_due(t0 + Duration::from_secs(4)));
        assert!(p.row_due(t0 + Duration::from_secs(5)));
        p.mark(t0 + Duration::from_secs(5));
        assert!(p.event_due(), "events always sync");
        assert!(p.flush_due());
    }

    #[test]
    fn disabled_syncs_nothing_and_bad_interval_is_clamped() {
        let mut p = FsyncPolicy::new(false, 5.0);
        assert!(!p.row_due(Instant::now()) && !p.event_due() && !p.flush_due());
        p.configure(true, 0.5);
        let t0 = Instant::now();
        assert!(p.row_due(t0));
        p.mark(t0);
        assert!(!p.row_due(t0 + Duration::from_millis(400)));
        assert!(p.row_due(t0 + Duration::from_millis(500)));
        // 0.0 is clamped to MIN_INTERVAL_S, never to "sync every row"
        let mut p = FsyncPolicy::new(true, 0.0);
        let t0 = Instant::now();
        assert!(p.row_due(t0));
        p.mark(t0);
        assert!(!p.row_due(t0 + Duration::from_millis(50)));
    }
}
