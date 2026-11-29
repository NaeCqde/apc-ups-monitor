//! The device thread: owns the `Ups`, serves commands, records, detects events.

use crate::config::{Config, Mode, RecordConfig};
use crate::events::{is_watched, Detector, Event};
use crate::log;
use crate::protocol::{ApiError, Command};
use crate::record::{self, EventLog, RecordWriter};
use apc_ups::{BeeperMode, Error, Snapshot, TestKind, Ups};
use chrono::Local;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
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
    pub reply: Sender<Reply>,
}

/// Something pushed to subscribers.
pub enum Message {
    /// `{"event":{...}}`
    Event(Value),
    /// `{"snapshot":{...}}`
    Snapshot(Value),
}

/// One `subscribe` client.
pub struct Subscriber {
    /// Wants events.
    pub events: bool,
    /// Wants interval snapshots.
    pub snapshots: bool,
    /// Channel to its connection thread.
    pub tx: Sender<Message>,
}

/// State shared with the socket threads.
pub struct Shared {
    /// Device is open.
    pub connected: AtomicBool,
    /// Daemon start.
    pub started: Instant,
    /// Subscribers.
    pub subscribers: Mutex<Vec<Subscriber>>,
}

impl Shared {
    /// Fresh state.
    pub fn new() -> Arc<Self> {
        Arc::new(Self { connected: AtomicBool::new(false), started: Instant::now(), subscribers: Mutex::new(Vec::new()) })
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
    pub rx: Receiver<Request>,
    /// Shared state.
    pub shared: Arc<Shared>,
}

const RETRY: Duration = Duration::from_secs(2);
const SLICE_MS: u64 = 50;

struct State {
    w: Worker,
    ups: Option<Ups>,
    last: Option<Snapshot>,
    writer: RecordWriter,
    events: EventLog,
    det: Detector,
    last_input: HashMap<u8, Vec<u8>>,
    next_interval: Instant,
    next_poll: Instant,
    next_retry: Instant,
    first_connect: bool,
}

/// Run until a `None` request channel closes or `stop` is set.
pub fn run(w: Worker, stop: Arc<AtomicBool>) {
    let now = Instant::now();
    let r = w.cfg.record.clone();
    let mut s = State {
        writer: RecordWriter::new(r.records_path(), record::MAX_BYTES),
        events: EventLog::new(r.events_path()),
        det: Detector::new(r.voltage_delta_v),
        ups: None,
        last: None,
        last_input: HashMap::new(),
        next_interval: now,
        next_poll: now,
        next_retry: now,
        first_connect: true,
        w,
    };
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
        let now = Instant::now();
        if self.ups.is_none() {
            if now >= self.next_retry {
                self.next_retry = now + RETRY;
                self.try_connect();
            }
            // Idle wait that still wakes up for requests.
            match self.w.rx.recv_timeout(Duration::from_millis(SLICE_MS)) {
                Ok(req) => self.handle(req),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
            }
            return;
        }
        let poll_every = Duration::from_millis(self.rc().event_poll_ms);
        let want_events = self.rc().mode.records_events() || self.has_subscribers(|s| s.events);
        let mut due = self.next_interval.min(self.next_poll).saturating_duration_since(now).as_millis() as u64;
        due = due.clamp(1, SLICE_MS);
        let mut force_poll = false;
        let read = self.ups.as_mut().map(|u| u.read_input(due as i32));
        match read {
            Some(Ok(Some(bytes))) => {
                // The device repeats input reports periodically; only a changed one is news.
                if let Some(&id) = bytes.first() {
                    let changed = self.last_input.get(&id).is_some_and(|old| *old != bytes);
                    self.last_input.insert(id, bytes);
                    force_poll = changed;
                }
            }
            Some(Err(_)) => std::thread::sleep(Duration::from_millis(SLICE_MS)),
            _ => {}
        }
        let now = Instant::now();
        if want_events && (force_poll || now >= self.next_poll) {
            self.next_poll = now + poll_every;
            self.poll_events();
        }
        let now = Instant::now();
        if self.ups.is_some() && now >= self.next_interval {
            self.next_interval = now + Duration::from_secs_f64(self.rc().interval_s);
            let want_snaps = self.has_subscribers(|s| s.snapshots);
            if self.rc().mode.records_interval() || want_snaps {
                self.interval_snapshot();
            }
        }
    }

    fn has_subscribers(&self, f: impl Fn(&Subscriber) -> bool) -> bool {
        self.w.shared.subscribers.lock().map(|g| g.iter().any(f)).unwrap_or(false)
    }

    fn broadcast(&self, msg: impl Fn(&Subscriber) -> Option<Message>) {
        if let Ok(mut g) = self.w.shared.subscribers.lock() {
            g.retain(|s| msg(s).is_none_or(|m| s.tx.send(m).is_ok()));
        }
    }

    fn emit_event(&self, ev: &Event) {
        let ts = record::iso(Local::now());
        let v = json!({"ts": ts, "name": ev.name, "old": ev.old, "new": ev.new});
        self.broadcast(|s| s.events.then(|| Message::Event(v.clone())));
    }

    fn write_row(&mut self, trigger: &str, snap: &Snapshot) {
        if let Err(e) = self.writer.write(Local::now(), trigger, snap) {
            log(&format!("record write failed: {e}"));
        }
    }

    fn write_event_log(&self, ev: &Event) {
        if let Err(e) = self.events.append(Local::now(), &ev.name, &ev.old, &ev.new) {
            log(&format!("events.csv write failed: {e}"));
        }
    }

    /// Record a lifecycle or detected event with the given snapshot.
    fn record_event(&mut self, ev: Event, snap: Option<&Snapshot>, rows: bool) {
        self.emit_event(&ev);
        if rows {
            self.write_event_log(&ev);
            if let Some(s) = snap {
                self.write_row(&format!("event:{}", ev.name), s);
            }
        }
    }

    fn lifecycle(&self) -> bool {
        self.rc().mode != Mode::Off
    }

    fn try_connect(&mut self) {
        let mut ups = match (self.w.factory)() {
            Ok(u) => u,
            Err(Error::NoDevice) => return,
            Err(e) => {
                log(&format!("cannot open UPS: {e}"));
                return;
            }
        };
        let snap = match ups.snapshot() {
            Ok(s) => s,
            Err(e) => {
                log(&format!("UPS opened but not readable: {e}"));
                return;
            }
        };
        log("UPS connected");
        self.w.shared.connected.store(true, Ordering::Relaxed);
        self.det.reset();
        self.det.diff(&snap); // baseline
        self.last_input.clear();
        self.ups = Some(ups);
        let name = if std::mem::take(&mut self.first_connect) { "daemon_start" } else { "device_reconnected" };
        let rows = self.lifecycle();
        self.record_event(Event { name: name.into(), old: String::new(), new: String::new() }, Some(&snap), rows);
        self.last = Some(snap);
        let now = Instant::now();
        self.next_interval = now + Duration::from_secs_f64(self.rc().interval_s);
        self.next_poll = now;
    }

    fn lost(&mut self, why: &Error) {
        log(&format!("UPS lost: {why}; retrying every 2 s"));
        self.ups = None;
        self.w.shared.connected.store(false, Ordering::Relaxed);
        self.next_retry = Instant::now() + RETRY;
        let rows = self.lifecycle();
        let snap = self.last.clone();
        self.record_event(Event { name: "device_disconnected".into(), old: String::new(), new: String::new() }, snap.as_ref(), rows);
    }

    fn check<T>(&mut self, r: apc_ups::Result<T>) -> Result<T, ApiError> {
        match r {
            Ok(v) => Ok(v),
            Err(e) => {
                if matches!(e, Error::Disconnected(_)) {
                    self.lost(&e);
                }
                Err(ApiError::from(&e))
            }
        }
    }

    fn poll_events(&mut self) {
        let Some(ups) = self.ups.as_mut() else { return };
        let res = ups.snapshot_where(|n| is_watched(&n.name));
        let Ok(part) = self.check(res) else { return };
        let events = self.det.diff(&part);
        if events.is_empty() {
            return;
        }
        let Some(ups) = self.ups.as_mut() else { return };
        let res = ups.snapshot();
        let Ok(full) = self.check(res) else { return };
        let rows = self.rc().mode.records_events();
        for ev in events {
            log(&format!("event {} {} -> {}", ev.name, ev.old, ev.new));
            self.record_event(ev, Some(&full), rows);
        }
        self.last = Some(full);
    }

    fn interval_snapshot(&mut self) {
        let Some(ups) = self.ups.as_mut() else { return };
        let res = ups.snapshot();
        let Ok(snap) = self.check(res) else { return };
        if self.rc().mode.records_interval() {
            self.write_row("interval", &snap);
        }
        if let Ok(v) = serde_json::to_value(&snap) {
            self.broadcast(|s| s.snapshots.then(|| Message::Snapshot(v.clone())));
        }
        self.last = Some(snap);
    }

    fn finish(&mut self) {
        if let Some(ups) = self.ups.as_mut() {
            if let Ok(s) = ups.snapshot() {
                self.last = Some(s);
            }
        }
        if self.lifecycle() {
            let snap = self.last.clone();
            self.record_event(Event { name: "daemon_stop".into(), old: String::new(), new: String::new() }, snap.as_ref(), true);
        }
        log("device thread stopped");
    }

    fn handle(&mut self, req: Request) {
        let r = self.execute(req.cmd);
        let _ = req.reply.send(r);
    }

    fn with_ups<T>(&mut self, f: impl FnOnce(&mut Ups) -> apc_ups::Result<T>) -> Result<T, ApiError> {
        let Some(ups) = self.ups.as_mut() else { return Err(ApiError::new("no_device", "no UPS connected")) };
        let r = f(ups);
        self.check(r)
    }

    fn with_write<T>(&mut self, f: impl FnOnce(&mut Ups) -> apc_ups::Result<T>) -> Result<T, ApiError> {
        self.with_ups(|u| {
            u.set_allow_write(true);
            let r = f(u);
            u.set_allow_write(false);
            r
        })
    }

    fn execute(&mut self, cmd: Command) -> Reply {
        match cmd {
            Command::Snapshot => {
                let snap = self.with_ups(|u| u.snapshot())?;
                let v = serde_json::to_value(&snap).map_err(|e| ApiError::new("internal", e.to_string()))?;
                self.last = Some(snap);
                Ok(v)
            }
            Command::Set { name, value } => {
                let back = self.with_write(|u| u.set_field(&name, value))?;
                log(&format!("set {name} = {value} (read back {back})"));
                Ok(json!({"readback": back}))
            }
            Command::SelfTest { deep } => {
                self.with_write(|u| u.self_test(if deep { TestKind::Deep } else { TestKind::Quick }))?;
                log(&format!("self test requested (deep={deep})"));
                Ok(json!({"started": true}))
            }
            Command::Beep { mode } => {
                let m = match mode.as_str() {
                    "on" => BeeperMode::Enabled,
                    "off" => BeeperMode::Disabled,
                    "mute" => BeeperMode::Muted,
                    _ => return Err(ApiError::new("invalid_argument", "mode must be on, off or mute")),
                };
                self.with_write(|u| u.set_beeper(m))?;
                log(&format!("beeper set to {mode}"));
                Ok(json!({"mode": mode}))
            }
            Command::RecordGet => serde_json::to_value(self.rc()).map_err(|e| ApiError::new("internal", e.to_string())),
            Command::RecordSet(m) => self.record_set(m),
            Command::LogTail { n, which } => {
                let path = match which.as_str() {
                    "records" => self.writer.current_path().to_path_buf(),
                    "events" => self.events.path().to_path_buf(),
                    _ => return Err(ApiError::new("invalid_argument", "which must be records or events")),
                };
                let (header, rows) = record::tail(&path, n).map_err(|e| ApiError::new("io_error", format!("{}: {e}", path.display())))?;
                Ok(json!({"header": header, "rows": rows}))
            }
            Command::Ping | Command::Subscribe { .. } => Err(ApiError::new("internal", "not a device command")),
        }
    }

    fn record_set(&mut self, m: serde_json::Map<String, Value>) -> Reply {
        let mut cur = serde_json::to_value(self.rc()).map_err(|e| ApiError::new("internal", e.to_string()))?;
        let obj = cur.as_object_mut().ok_or_else(|| ApiError::new("internal", "config is not an object"))?;
        for (k, v) in m {
            if !obj.contains_key(&k) {
                return Err(ApiError::new("invalid_argument", format!("unknown record setting: {k}")));
            }
            obj.insert(k, v);
        }
        let new: RecordConfig = serde_json::from_value(cur).map_err(|e| ApiError::new("invalid_argument", e.to_string()))?;
        new.validate().map_err(|e| ApiError::new("invalid_argument", e))?;
        let cfg = Config { record: new.clone() };
        if let Some(p) = &self.w.cfg_path {
            cfg.save(p).map_err(|e| ApiError::new("io_error", e))?;
        }
        let paths_changed = new.path != self.rc().path;
        self.w.cfg = cfg;
        if paths_changed {
            self.writer = RecordWriter::new(new.records_path(), record::MAX_BYTES);
            self.events = EventLog::new(new.events_path());
        }
        self.det.set_voltage_delta(new.voltage_delta_v);
        let now = Instant::now();
        self.next_interval = now;
        self.next_poll = now;
        log(&format!("record config changed: {:?}", new));
        serde_json::to_value(&new).map_err(|e| ApiError::new("internal", e.to_string()))
    }
}
