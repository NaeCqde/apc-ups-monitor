//! The device thread: owns the `Ups`, serves commands, records, detects events.

mod commands;
mod connect;
mod poll;
mod settings;

use crate::config::{Config, Mode, RecordConfig};
use crate::events::{is_watched, Detector, Event};
use crate::{log, log_debug, log_warn};
use crate::protocol::{ApiError, Command};
use crate::record::{self, RecordSink, WriterConfig};
use apc_ups::{BeeperMode, Error, Snapshot, TestKind, Ups};
use chrono::{DateTime, Local};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::watch;
use tokio::sync::{broadcast, mpsc, oneshot};
use std::time::{Duration, Instant};

/// Builds the `Ups` on the device thread (so `Ups` itself need not be `Send`).
pub type Factory = Box<dyn FnMut() -> apc_ups::Result<Ups> + Send>;

/// Reply to a request.
pub type Reply = Result<Value, ApiError>;

/// A request for the device thread.
pub struct Request {
    /// The command.
    pub cmd: Command,
    /// Where the answer goes.
    pub reply: oneshot::Sender<Reply>,
}

/// Something pushed to subscribers.
#[derive(Clone)]
pub enum Message {
    /// `{"event":{...}}`
    Event(Value),
    /// `{"snapshot":{...}}`
    Snapshot(Value),
}

/// State shared with the socket threads.
pub struct Shared {
    /// Device is open.
    pub connected: AtomicBool,
    /// Daemon start.
    pub started: Instant,
    /// Push channel to the `subscribe` connections (tasks filter by what they asked for).
    pub bus: broadcast::Sender<Message>,
    /// Connections that want events.
    pub event_subs: AtomicUsize,
    /// Connections that want interval snapshots.
    pub snapshot_subs: AtomicUsize,
    /// Recording sink: the device thread offers, the async writer persists.
    pub record: RecordSink,
    /// Witness settings: the device thread publishes (live config), the witness task follows.
    pub witness: watch::Sender<Option<crate::witness::Settings>>,
}

impl Shared {
    /// Fresh state.
    pub fn new(record: RecordSink, witness: watch::Sender<Option<crate::witness::Settings>>) -> Arc<Self> {
        Arc::new(Self {
            connected: AtomicBool::new(false),
            started: Instant::now(),
            bus: broadcast::channel(1024).0,
            event_subs: AtomicUsize::new(0),
            snapshot_subs: AtomicUsize::new(0),
            record,
            witness,
        })
    }
}

/// Everything the worker needs.
pub struct Worker {
    /// Device factory.
    pub factory: Factory,
    /// Current config.
    pub cfg: Config,
    /// Where to persist config changes (None = do not persist).
    pub cfg_path: Option<PathBuf>,
    /// Incoming requests.
    pub rx: mpsc::UnboundedReceiver<Request>,
    /// Shared state.
    pub shared: Arc<Shared>,
}

const SLICE_MS: u64 = 50;
/// Idle sleep without a device (requests are polled every loop turn).
const IDLE_MS: u64 = 10;

struct State {
    w: Worker,
    ups: Option<Ups>,
    last: Option<Snapshot>,
    det: Detector,
    last_input: HashMap<u8, Vec<u8>>,
    next_interval: Instant,
    next_poll: Instant,
    next_retry: Instant,
    first_connect: bool,
    /// When the last successful reading happened (to say how long the device went quiet).
    last_ok: Option<Instant>,
    /// When the device was last lost (to measure the outage on reconnect).
    lost_at: Option<Instant>,
}

/// `APC_UPS_SLOW_MS`: log loop lateness/slow waits (diagnostics only).
fn slow_limit() -> Option<u128> {
    std::env::var("APC_UPS_SLOW_MS").ok().and_then(|v| v.trim().parse().ok()).filter(|v| *v > 0)
}

fn ts() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f%:z").to_string()
}

/// Run until a `None` request channel closes or `stop` is set.
pub fn run(w: Worker, stop: Arc<AtomicBool>) {
    let now = Instant::now();
    let r = w.cfg.record.clone();
    crate::set_log_level(w.cfg.daemon.log_level);
    for m in record::migrate_legacy(&r.log_dir()) {
        log(&m);
    }
    let mut s = State {
        det: Detector::new(r.voltage_delta_v),
        ups: None,
        last: None,
        last_input: HashMap::new(),
        next_interval: now,
        next_poll: now,
        next_retry: now,
        first_connect: true,
        last_ok: None,
        lost_at: None,
        w,
    };
    s.configure_writers();
    log(&format!("device thread started, record mode {:?}", s.w.cfg.record.mode));
    while !stop.load(Ordering::Relaxed) {
        loop {
            match s.w.rx.try_recv() {
                Ok(req) => s.handle(req),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    s.finish();
                    return;
                }
            }
        }
        s.tick();
    }
    s.finish();
}

impl State {
    fn rc(&self) -> &RecordConfig {
        &self.w.cfg.record
    }

    fn tick(&mut self) {
        let t_enter = Instant::now();
        if self.ups.is_some() {
            let late = t_enter.saturating_duration_since(self.next_interval);
            if slow_limit().is_some_and(|l| late.as_millis() >= l) {
                eprintln!("{} slow loop late {}ms", ts(), late.as_millis());
            }
        }
        let now = Instant::now();
        if self.ups.is_none() {
            if now >= self.next_retry {
                self.next_retry = now + self.w.cfg.daemon.reconnect();
                self.try_connect();
            }
            // Idle wait that still wakes up for requests (the request channel is polled, see `run`).
            std::thread::sleep(Duration::from_millis(IDLE_MS));
            return;
        }
        let poll_every = Duration::from_millis(self.rc().event_poll_ms);
        let want_events = self.rc().mode.records_events() || self.has_event_subscribers();
        let mut due = self.next_interval.min(self.next_poll).saturating_duration_since(now).as_millis() as u64;
        due = due.clamp(1, SLICE_MS);
        let mut force_poll = false;
        let mut changed_at: Option<DateTime<Local>> = None;
        let t_read = Instant::now();
        // Wall clock before the read: the state we are about to read cannot be newer than this.
        let read_at = Local::now();
        let read = self.ups.as_mut().map(|u| u.read_input(due as i32));
        let read_ms = t_read.elapsed().as_millis().saturating_sub(u128::from(due));
        if slow_limit().is_some_and(|l| read_ms >= l) {
            eprintln!("{} slow input read overshoot {}ms (due {due}ms)", ts(), read_ms);
        }
        match read {
            Some(Ok(Some(bytes))) => {
                // The device repeats input reports periodically; only a changed one is news.
                if let Some(&id) = bytes.first() {
                    let changed = self.last_input.get(&id).is_some_and(|old| *old != bytes);
                    self.last_input.insert(id, bytes);
                    force_poll = changed;
                    if changed {
                        // Best evidence of when the change happened: the report just arrived.
                        changed_at = Some(Local::now());
                    }
                }
            }
            Some(Err(_)) => std::thread::sleep(Duration::from_millis(SLICE_MS)),
            _ => {}
        }
        let now = Instant::now();
        if want_events && (force_poll || now >= self.next_poll) {
            self.next_poll = now + poll_every;
            // Stamp the row with when the change was seen, not with when the (slower) full
            // snapshot finished: a busy disk then moves the row's time by nothing.
            self.poll_events(changed_at.unwrap_or(read_at));
        }
        let now = Instant::now();
        if self.ups.is_some() && now >= self.next_interval {
            self.next_interval = now + Duration::from_secs_f64(self.rc().interval_s);
            let want_snaps = self.has_snapshot_subscribers();
            if self.rc().mode.records_interval() || want_snaps {
                self.interval_snapshot(Local::now());
            }
        }
    }
}
