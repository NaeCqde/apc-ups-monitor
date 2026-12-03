//! In-memory buffer between the (blocking) device thread and the async writer.
//!
//! The device thread only calls [`RecordSink::offer`] (`try_send`, never blocks); a full channel
//! spills into an overflow deque instead of losing rows. [`RecordStats`] is reported in `ping`.

use apc_ups::Snapshot;
use chrono::{DateTime, Local};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot, Notify};

/// Channel capacity of the fast path.
pub const DEFAULT_CAPACITY: usize = 8192;
/// Overflow rows kept in memory before the oldest is dropped.
pub const OVERFLOW_CAP: usize = 1_000_000;

/// One thing for the writer to persist.
#[derive(Debug)]
pub enum Msg {
    /// A full snapshot row (`trigger` is `interval` or `event:<field>`).
    Row { at: DateTime<Local>, trigger: String, snapshot: Snapshot },
    /// A line for the event log.
    Event { at: DateTime<Local>, field: String, old: String, new: String },
    /// Write everything buffered and sync.
    Flush { done: oneshot::Sender<io::Result<()>> },
    /// Flush, then stop the writer.
    Stop { done: oneshot::Sender<io::Result<()>> },
}

impl Msg {
    /// Whether the message is a data row (counted in the stats).
    fn is_data(&self) -> bool {
        matches!(self, Msg::Row { .. } | Msg::Event { .. })
    }
}

/// Counters shared with `ping` / `record_get`.
#[derive(Debug, Default)]
pub struct RecordStats {
    /// Data messages: accepted but not yet persisted / persisted / dropped.
    pub pending: AtomicU64,
    /// Data messages persisted since start.
    pub written: AtomicU64,
    /// Data messages dropped (overflow full, writer gone).
    pub overflowed: AtomicU64,
    /// Writes or syncs slower than `APC_UPS_SLOW_MS`.
    pub slow_events: AtomicU64,
    last_sync: Mutex<Option<Instant>>,
}

impl RecordStats {
    /// Record that a sync completed.
    pub fn note_sync(&self) {
        *self.last_sync.lock().unwrap() = Some(Instant::now());
    }

    /// JSON form for `ping` and `record_get`.
    pub fn json(&self) -> Value {
        let ago = self.last_sync.lock().unwrap().map(|t| t.elapsed().as_millis() as u64);
        json!({
            "pending": self.pending.load(Ordering::Relaxed),
            "written": self.written.load(Ordering::Relaxed),
            "overflowed": self.overflowed.load(Ordering::Relaxed),
            "slow_events": self.slow_events.load(Ordering::Relaxed),
            "last_sync_ms_ago": ago,
        })
    }
}

/// Where the writer writes and how it syncs (live-changed through the sink).
#[derive(Clone, Debug)]
pub struct WriterConfig {
    /// Folders of the dated record and event files.
    pub records_dir: PathBuf,
    /// Folder of the dated event files.
    pub events_dir: PathBuf,
    /// Sync at all; interval rows are synced at most every `fsync_interval_s`.
    pub fsync: bool,
    /// Interval for row syncs (seconds).
    pub fsync_interval_s: f64,
}

/// State shared by every [`RecordSink`] clone and the writer.
#[derive(Debug)]
pub struct Store {
    /// Counters, overflow, writer settings and the paths the writer publishes.
    pub stats: Arc<RecordStats>,
    pub overflow: Mutex<VecDeque<Msg>>,
    pub notify: Notify,
    pub cfg: Mutex<WriterConfig>,
    pub records_path: Mutex<PathBuf>,
    pub events_path: Mutex<PathBuf>,
    closed_logged: AtomicBool,
    overflow_logged: AtomicBool,
}

/// Cheap, cloneable handle used by the device thread.
#[derive(Clone)]
pub struct RecordSink {
    tx: mpsc::Sender<Msg>,
    store: Arc<Store>,
}

/// The receiving end, owned by the async writer.
pub struct SinkReceiver {
    rx: mpsc::Receiver<Msg>,
    store: Arc<Store>,
}

impl SinkReceiver {
    /// The shared state (overflow, counters, settings).
    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    /// Next message from the fast path (or one already queued).
    pub async fn recv(&mut self) -> Option<Msg> {
        self.rx.recv().await
    }

    /// Next message if one is already queued (used while draining before a flush/stop).
    pub fn try_recv(&mut self) -> Result<Msg, tokio::sync::mpsc::error::TryRecvError> {
        self.rx.try_recv()
    }
}

fn initial_paths(cfg: &WriterConfig) -> (PathBuf, PathBuf) {
    let today = Local::now().date_naive().format("%Y-%m-%d");
    (cfg.records_dir.join(format!("records-{today}.csv")), cfg.events_dir.join(format!("events-{today}.csv")))
}

impl RecordSink {
    /// Sink with the default capacity.
    pub fn new(cfg: WriterConfig) -> (RecordSink, SinkReceiver) {
        Self::with_capacity(DEFAULT_CAPACITY, cfg)
    }

    /// Sink with an explicit channel capacity (tests use a tiny one).
    pub fn with_capacity(capacity: usize, cfg: WriterConfig) -> (RecordSink, SinkReceiver) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        let (records_path, events_path) = initial_paths(&cfg);
        let store = Arc::new(Store {
            stats: Arc::new(RecordStats::default()),
            overflow: Mutex::new(VecDeque::new()),
            notify: Notify::new(),
            cfg: Mutex::new(cfg),
            records_path: Mutex::new(records_path),
            events_path: Mutex::new(events_path),
            closed_logged: AtomicBool::new(false),
            overflow_logged: AtomicBool::new(false),
        });
        (RecordSink { tx, store: store.clone() }, SinkReceiver { rx, store })
    }

    /// Counters.
    pub fn stats(&self) -> &Arc<RecordStats> {
        &self.store.stats
    }

    /// Replace the writer settings (dirs / fsync policy). Takes effect with the next message.
    pub fn configure(&self, cfg: WriterConfig) {
        *self.store.cfg.lock().unwrap() = cfg;
    }

    /// The record file rows go to now (or the newest existing one).
    pub fn records_path(&self) -> PathBuf {
        self.published_path(&self.store.records_path, "records")
    }

    /// The event file events go to now (or the newest existing one).
    pub fn events_path(&self) -> PathBuf {
        self.published_path(&self.store.events_path, "events")
    }

    fn published_path(&self, slot: &Mutex<PathBuf>, prefix: &'static str) -> PathBuf {
        let p = slot.lock().unwrap().clone();
        if p.exists() {
            return p;
        }
        let cfg = self.store.cfg.lock().unwrap();
        let dir = if prefix == "records" { cfg.records_dir.clone() } else { cfg.events_dir.clone() };
        drop(cfg);
        super::daily::DailyFile::new(dir, prefix).path()
    }

    /// A full-snapshot row.
    pub fn row(&self, at: DateTime<Local>, trigger: &str, snapshot: &Snapshot) {
        self.offer(Msg::Row { at, trigger: trigger.to_string(), snapshot: snapshot.clone() });
    }

    /// A line for the event log.
    pub fn event(&self, at: DateTime<Local>, field: &str, old: &str, new: &str) {
        self.offer(Msg::Event { at, field: field.to_string(), old: old.to_string(), new: new.to_string() });
    }

    /// Ask the writer to flush and sync (reply awaited by the async side).
    pub fn flush(&self) -> oneshot::Receiver<io::Result<()>> {
        let (done, rx) = oneshot::channel();
        self.offer(Msg::Flush { done });
        rx
    }

    /// Ask the writer to flush, sync and stop; await the result (async side).
    pub fn stop(&self) -> oneshot::Receiver<io::Result<()>> {
        let (done, rx) = oneshot::channel();
        self.offer(Msg::Stop { done });
        rx
    }

    /// Never blocks: `try_send`, overflow on `Full`, log once when the writer is gone.
    pub fn offer(&self, msg: Msg) {
        if msg.is_data() {
            self.store.stats.pending.fetch_add(1, Ordering::Relaxed);
        }
        match self.tx.try_send(msg) {
            Ok(()) => {}
            Err(TrySendError::Full(msg)) => self.push_overflow(msg),
            Err(TrySendError::Closed(msg)) => {
                if msg.is_data() {
                    self.store.stats.pending.fetch_sub(1, Ordering::Relaxed);
                    self.store.stats.overflowed.fetch_add(1, Ordering::Relaxed);
                }
                if !self.store.closed_logged.swap(true, Ordering::Relaxed) {
                    crate::log_warn("record writer is gone; rows are dropped");
                }
            }
        }
    }

    fn push_overflow(&self, msg: Msg) {
        let mut q = self.store.overflow.lock().unwrap();
        while q.len() >= OVERFLOW_CAP {
            let Some(old) = q.pop_front() else { break };
            if old.is_data() {
                self.store.stats.pending.fetch_sub(1, Ordering::Relaxed);
                self.store.stats.overflowed.fetch_add(1, Ordering::Relaxed);
            }
            if !self.store.overflow_logged.swap(true, Ordering::Relaxed) {
                crate::log_warn(&format!("record buffer full ({OVERFLOW_CAP} rows): dropping the oldest rows"));
            }
        }
        q.push_back(msg);
        drop(q);
        self.store.notify.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apc_ups::FieldValue;
    use chrono::TimeZone;

    fn cfg(dir: &std::path::Path) -> WriterConfig {
        WriterConfig { records_dir: dir.join("records"), events_dir: dir.join("events"), fsync: false, fsync_interval_s: 5.0 }
    }

    fn snap(i: usize) -> Snapshot {
        Snapshot {
            fields: vec![FieldValue {
                name: "i".into(),
                usage_page: 0,
                usage: 0,
                report_id: 0,
                value: i as f64,
                raw: i as i64,
                unit: String::new(),
                writable: false,
                text: None,
            }],
        }
    }

    fn at(i: usize) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 11, 30, 1, 0, 0).unwrap() + chrono::Duration::milliseconds(i as i64)
    }

    /// 20k rows with a blocked consumer: nothing lost, both queues keep their order.
    #[test]
    fn overflow_keeps_every_row_and_each_queue_is_ordered() {
        let d = tempfile::tempdir().unwrap();
        let (sink, mut rx) = RecordSink::with_capacity(64, cfg(d.path()));
        for i in 0..20_000 {
            sink.offer(Msg::Row { at: at(i), trigger: i.to_string(), snapshot: snap(i) });
        }
        let stats = sink.stats();
        assert_eq!(stats.pending.load(Ordering::Relaxed), 20_000);
        assert_eq!(stats.written.load(Ordering::Relaxed), 0);
        assert_eq!(stats.overflowed.load(Ordering::Relaxed), 0);
        assert_eq!(sink.store.overflow.lock().unwrap().len(), 20_000 - 64);

        let mut ids = Vec::new();
        while let Some(Msg::Row { trigger, .. }) = sink.store.overflow.lock().unwrap().pop_front() {
            ids.push(trigger.parse::<usize>().unwrap());
        }
        while let Ok(Msg::Row { trigger, .. }) = rx.try_recv() {
            ids.push(trigger.parse::<usize>().unwrap());
        }
        assert_eq!(ids.len(), 20_000, "no row lost");
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..20_000).collect::<Vec<_>>(), "every row exactly once");
        // the overflow segment (oldest rows after the channel was full) and the channel segment
        // each keep the order rows were offered in.
        let (overflow, channel) = ids.split_at(20_000 - 64);
        assert!(overflow.windows(2).all(|w| w[0] < w[1]));
        assert!(channel.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn event_rows_are_counted_and_stats_are_json() {
        let d = tempfile::tempdir().unwrap();
        let (sink, _rx) = RecordSink::with_capacity(1, cfg(d.path()));
        sink.event(at(0), "status.ac_present", "1", "0");
        sink.flush();
        let j = sink.stats().json();
        assert_eq!(j["pending"], json!(1));
        assert_eq!(j["written"], json!(0));
        assert_eq!(j["overflowed"], json!(0));
        assert_eq!(j["last_sync_ms_ago"], json!(null));
    }
}
