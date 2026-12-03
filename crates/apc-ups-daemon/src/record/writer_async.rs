//! The async writer: one task owns the CSV files and drains the sink.
//!
//! `tokio::fs` everywhere (file I/O runs on the blocking pool, never on the device thread).

use super::daily::{DailyFile, Timing};
use super::policy::FsyncPolicy;
use super::sink::{Msg, SinkReceiver, Store};
use super::{event_line, record_header, record_line, EVENT_HEADER};
use crate::log_warn;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// How often the writer looks at the fsync timer (it compares against `fsync_interval_s`).
const TICK_MS: u64 = 200;

/// Start the writer task for `rx` (must run inside the tokio runtime).
pub fn spawn(rx: SinkReceiver) -> tokio::task::JoinHandle<()> {
    let store = rx.store().clone();
    tokio::spawn(async move { Writer::new(store).run(rx).await })
}

struct Writer {
    store: Arc<Store>,
    records: DailyFile,
    events: DailyFile,
    dirs: (PathBuf, PathBuf),
    policy: FsyncPolicy,
    /// Rows were written since the last successful sync.
    dirty: bool,
}

/// `APC_UPS_SLOW_MS`: log slow writes/syncs (kept from the synchronous writer).
fn slow_limit() -> Option<u128> {
    std::env::var("APC_UPS_SLOW_MS").ok().and_then(|v| v.trim().parse::<u128>().ok()).filter(|v| *v > 0)
}

impl Writer {
    fn new(store: Arc<Store>) -> Self {
        Self {
            store,
            records: DailyFile::new(PathBuf::new(), "records"),
            events: DailyFile::new(PathBuf::new(), "events"),
            dirs: (PathBuf::new(), PathBuf::new()),
            policy: FsyncPolicy::new(true, super::policy::MIN_INTERVAL_S),
            dirty: false,
        }
    }

    async fn run(mut self, mut rx: SinkReceiver) {
        let mut tick = tokio::time::interval(Duration::from_millis(TICK_MS));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let Some(msg) = self.next(&mut rx, &mut tick).await else { break };
            match msg {
                Msg::Flush { done } => {
                    self.drain_data(&mut rx).await;
                    let r = self.sync_now().await;
                    let _ = done.send(r);
                }
                Msg::Stop { done } => {
                    self.drain_data(&mut rx).await;
                    let r = self.sync_now().await;
                    let _ = done.send(r);
                    break;
                }
                data => self.write(data).await,
            }
        }
        if let Err(e) = self.sync_now().await {
            log_warn(&format!("record final sync failed: {e}"));
        }
    }

    /// Next message: overflow first, then the channel (with the fsync timer running).
    async fn next(&mut self, rx: &mut SinkReceiver, tick: &mut tokio::time::Interval) -> Option<Msg> {
        loop {
            if let Some(m) = self.pop_overflow() {
                return Some(m);
            }
            tokio::select! {
                biased;
                _ = self.store.notify.notified() => {}
                _ = tick.tick() => self.tick().await,
                msg = rx.recv() => return msg,
            }
        }
    }

    fn pop_overflow(&self) -> Option<Msg> {
        self.store.overflow.lock().unwrap().pop_front()
    }

    /// Everything still queued, without waiting (used before a `Flush`/`Stop` is answered).
    async fn drain_data(&mut self, rx: &mut SinkReceiver) {
        loop {
            let Some(msg) = self.pop_overflow().or_else(|| rx.try_recv().ok()) else { return };
            match msg {
                Msg::Flush { done } | Msg::Stop { done } => {
                    let _ = done.send(Ok(()));
                }
                data => self.write(data).await,
            }
        }
    }

    /// Persist one row or event.
    async fn write(&mut self, msg: Msg) {
        self.refresh();
        match msg {
            Msg::Row { at, trigger, snapshot } => {
                let header = record_header(&snapshot);
                let line = record_line(at, &trigger, &snapshot);
                let now = Instant::now();
                let sync = self.policy.row_due(now);
                let res = self.records.append(at, &header, &line, sync).await;
                self.note("row", &res, sync, now);
                let path = self.records.current().map(PathBuf::from);
                self.finish_data(res.is_ok(), path, true);
            }
            Msg::Event { at, field, old, new } => {
                let line = event_line(at, &field, &old, &new);
                let now = Instant::now();
                let sync = self.policy.event_due();
                let res = self.events.append(at, EVENT_HEADER, &line, sync).await;
                self.note("event", &res, sync, now);
                let path = self.events.current().map(PathBuf::from);
                self.finish_data(res.is_ok(), path, false);
            }
            Msg::Flush { .. } | Msg::Stop { .. } => {}
        }
    }

    /// Live config (dirs and fsync policy).
    fn refresh(&mut self) {
        let cfg = self.store.cfg.lock().unwrap().clone();
        if self.dirs != (cfg.records_dir.clone(), cfg.events_dir.clone()) {
            self.records = DailyFile::new(cfg.records_dir.clone(), "records");
            self.events = DailyFile::new(cfg.events_dir.clone(), "events");
            self.dirs = (cfg.records_dir.clone(), cfg.events_dir.clone());
            self.dirty = false;
        }
        self.policy.configure(cfg.fsync, cfg.fsync_interval_s);
    }

    /// Book-keeping after a data message, plus the published path.
    fn finish_data(&mut self, ok: bool, path: Option<PathBuf>, record: bool) {
        self.store.stats.pending.fetch_sub(1, Ordering::Relaxed);
        if !ok {
            return;
        }
        self.store.stats.written.fetch_add(1, Ordering::Relaxed);
        if let Some(p) = path {
            let lock = if record { &self.store.records_path } else { &self.store.events_path };
            *lock.lock().unwrap() = p;
        }
    }

    /// Timing book-keeping and the `APC_UPS_SLOW_MS` diagnostic.
    fn note(&mut self, what: &str, res: &io::Result<Timing>, sync: bool, now: Instant) {
        match res {
            Ok(t) => {
                if sync {
                    self.policy.mark(now);
                    self.store.stats.note_sync();
                    self.dirty = false;
                } else {
                    self.dirty = true;
                }
                let Some(limit) = slow_limit() else { return };
                if t.write.saturating_add(t.sync).as_millis() >= limit {
                    let ts = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f%:z");
                    eprintln!("{ts} slow record write {}ms fsync {}ms", t.write.as_millis(), t.sync.as_millis());
                    self.store.stats.slow_events.fetch_add(1, Ordering::Relaxed);
                }
            }
            Err(e) => log_warn(&format!("record {what} write failed: {e}")),
        }
    }

    /// Write the dirty rows out when the fsync interval has passed (timer tick).
    async fn tick(&mut self) {
        self.refresh();
        let now = Instant::now();
        if !self.dirty || !self.policy.row_due(now) {
            return;
        }
        match self.sync_files().await {
            Ok(()) => {
                self.policy.mark(now);
                self.store.stats.note_sync();
                self.dirty = false;
            }
            Err(e) => log_warn(&format!("record sync failed: {e}")),
        }
    }

    /// Sync both files (used by `Flush`, `Stop` and the timer).
    async fn sync_files(&mut self) -> io::Result<()> {
        self.records.sync().await?;
        self.events.sync().await
    }

    /// Flush + sync according to `daemon.fsync`; always succeeds when syncing is disabled.
    async fn sync_now(&mut self) -> io::Result<()> {
        self.refresh();
        if !self.policy.flush_due() {
            return Ok(());
        }
        let r = self.sync_files().await;
        if r.is_ok() {
            self.policy.mark(Instant::now());
            self.store.stats.note_sync();
            self.dirty = false;
        }
        r
    }
}

/// Await a flush/stop reply with a timeout; `Ok(())` only when the writer confirmed it.
pub async fn await_reply(rx: oneshot::Receiver<io::Result<()>>, timeout: Duration) -> Result<(), String> {
    match tokio::time::timeout(timeout, rx).await {
        Ok(Ok(Ok(()))) => Ok(()),
        Ok(Ok(Err(e))) => Err(e.to_string()),
        Ok(Err(_)) => Err("writer exited without replying".into()),
        Err(_) => Err("writer did not answer in time".into()),
    }
}
