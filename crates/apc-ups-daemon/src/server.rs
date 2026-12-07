//! Local IPC server (tokio) and daemon lifecycle.
//!
//! One accept task, one task per client. The HID device lives on its own std thread
//! (see [`crate::device`]); tasks reach it through an mpsc channel and get the answer on a oneshot.

use crate::config::Config;
use crate::device::{self, Factory, Message, Request, Shared, Worker};
use crate::ipc::{self, Listener};
use crate::protocol::{err_response, ok_response, parse_request, ApiError, Command};
use crate::record::{self, RecordSink, WriterConfig};
use crate::witness;
use crate::{log, log_warn};
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinSet;

/// A client that does not read for this long is dropped.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest wait for the device thread to answer a request.
const REPLY_TIMEOUT: Duration = Duration::from_secs(60);

/// Daemon settings.
pub struct Options {
    /// Endpoint: the socket path, or the pipe name on Windows.
    pub socket: PathBuf,
    /// Config file (loaded or created).
    pub config_path: PathBuf,
    /// Opens the UPS (called on the device thread).
    pub factory: Factory,
    /// Recording sink channel capacity (0 = default 8192; tests use a tiny one).
    pub writer_capacity: usize,
}

fn writer_config(cfg: &Config) -> WriterConfig {
    WriterConfig { records_dir: cfg.record.records_dir(), events_dir: cfg.record.events_dir(), fsync: cfg.daemon.fsync, fsync_interval_s: cfg.daemon.fsync_interval_s }
}

/// A running daemon.
pub struct Daemon {
    stop: Arc<AtomicBool>,
    tx: mpsc::UnboundedSender<Request>,
    shutdown: watch::Sender<bool>,
    stop_request: watch::Sender<bool>,
    device: JoinHandle<()>,
    accept: tokio::task::JoinHandle<()>,
    sink: RecordSink,
    writer: tokio::task::JoinHandle<()>,
    witness: watch::Sender<Option<witness::Settings>>,
    witness_task: tokio::task::JoinHandle<()>,
}

impl Daemon {
    /// Bind the socket, start the device thread and the accept task (must run inside a tokio runtime).
    pub async fn start(opts: Options) -> Result<Daemon, String> {
        let cfg = Config::load_or_create(&opts.config_path)?;
        crate::set_log_level(cfg.daemon.log_level);
        let sock = opts.socket;
        let listener = Listener::bind(&sock).await?;
        log(&format!("listening on {}", listener.describe()));

        let stop = Arc::new(AtomicBool::new(false));
        let (sink, sink_rx) = if opts.writer_capacity > 0 {
            RecordSink::with_capacity(opts.writer_capacity, writer_config(&cfg))
        } else {
            RecordSink::new(writer_config(&cfg))
        };
        let writer = record::spawn(sink_rx);
        // The witness follows `[witness]`: the device thread publishes new settings, this task probes.
        let (witness_tx, witness_rx) = watch::channel(Some(witness::settings(&cfg)));
        let witness_task = witness::spawn(witness_rx);
        let shared = Shared::new(sink.clone(), witness_tx.clone());
        let (tx, rx) = mpsc::unbounded_channel::<Request>();
        let worker = Worker { factory: opts.factory, cfg, cfg_path: Some(opts.config_path), rx, shared: shared.clone() };
        let st = stop.clone();
        let device = std::thread::Builder::new().name("device".into()).spawn(move || device::run(worker, st)).map_err(|e| e.to_string())?;
        let (shutdown, shutdown_rx) = watch::channel(false);
        // Set by a client's `shutdown` request; the main loop watches it the way it watches SIGTERM.
        let (stop_request, _) = watch::channel(false);
        let accept = tokio::spawn(accept_loop(listener, tx.clone(), shared, shutdown_rx, stop_request.clone()));
        Ok(Daemon { stop, tx, shutdown, stop_request, device, accept, sink, writer, witness: witness_tx, witness_task })
    }

    /// A receiver that fires when a client asks the daemon to shut down (`shutdown` request).
    pub fn stop_requested(&self) -> watch::Receiver<bool> {
        self.stop_request.subscribe()
    }

    /// Re-read config.toml and apply it (what SIGHUP does).
    pub async fn reload(&self) -> Result<serde_json::Value, ApiError> {
        let (rtx, rrx) = oneshot::channel();
        self.tx.send(Request { cmd: Command::ConfigReload, reply: rtx }).map_err(|_| ApiError::new("shutting_down", "daemon is stopping"))?;
        match tokio::time::timeout(Duration::from_secs(10), rrx).await {
            Ok(Ok(r)) => r,
            _ => Err(ApiError::new("timeout", "device thread did not answer")),
        }
    }

    /// Graceful stop: close the clients, let the device thread write the stop row, persist it, remove the socket.
    pub async fn stop(self) {
        let _ = self.shutdown.send(true);
        let _ = self.accept.await;
        self.stop.store(true, Ordering::Relaxed);
        // The device thread may still be finishing a ~0.1 s snapshot: join it off the runtime.
        let dev = self.device;
        let _ = tokio::task::spawn_blocking(move || dev.join()).await;
        // The daemon_stop row is buffered: let the writer flush and sync before exiting.
        let reply = self.sink.stop();
        if let Err(e) = record::await_reply(reply, Duration::from_secs(10)).await {
            log_warn(&format!("record writer did not finish cleanly: {e}"));
        }
        let _ = self.writer.await;
        // The witness writes at most one small row per tick: let it stop between two of them.
        let _ = self.witness.send(None);
        let _ = tokio::time::timeout(Duration::from_secs(2), self.witness_task).await;
        log("stopped");
    }
}

async fn accept_loop(mut listener: Listener, dev: mpsc::UnboundedSender<Request>, shared: Arc<Shared>, mut shutdown: watch::Receiver<bool>, stop: watch::Sender<bool>) {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            Some(_) = clients.join_next(), if !clients.is_empty() => {}
            r = listener.accept() => match r {
                Ok(conn) => {
                    clients.spawn(serve(conn, dev.clone(), shared.clone(), stop.clone()));
                }
                Err(e) => {
                    log_warn(&format!("accept failed: {e}"));
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            },
        }
    }
    clients.shutdown().await;
    // Removes the socket file (a pipe has nothing to remove).
    listener.release();
}

async fn send<W: AsyncWriteExt + Unpin>(w: &mut W, line: &str) -> bool {
    let mut buf = Vec::with_capacity(line.len() + 1);
    buf.extend_from_slice(line.as_bytes());
    buf.push(b'\n');
    matches!(tokio::time::timeout(WRITE_TIMEOUT, async { w.write_all(&buf).await?; w.flush().await }).await, Ok(Ok(())))
}

/// Counts a subscriber while it is connected (the device thread skips work nobody wants).
struct SubGuard(Arc<Shared>, bool, bool);

impl SubGuard {
    fn new(shared: &Arc<Shared>, events: bool, snapshots: bool) -> Self {
        if events {
            shared.event_subs.fetch_add(1, Ordering::Relaxed);
        }
        if snapshots {
            shared.snapshot_subs.fetch_add(1, Ordering::Relaxed);
        }
        SubGuard(shared.clone(), events, snapshots)
    }
}

impl Drop for SubGuard {
    fn drop(&mut self) {
        let dec = |c: &AtomicUsize| c.fetch_sub(1, Ordering::Relaxed);
        if self.1 {
            dec(&self.0.event_subs);
        }
        if self.2 {
            dec(&self.0.snapshot_subs);
        }
    }
}

async fn serve(conn: ipc::Conn, dev: mpsc::UnboundedSender<Request>, shared: Arc<Shared>, stop: watch::Sender<bool>) {
    let (rd, mut out) = ipc::split(conn);
    let mut reader = BufReader::new(rd);
    let mut line = String::new();
    loop {
        line.clear();
        match (&mut reader).take(1 << 20).read_line(&mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if line.trim().is_empty() {
            continue;
        }
        let (id, cmd) = match serde_json::from_str(&line) {
            Ok(v) => parse_request(&v),
            Err(e) => (serde_json::Value::Null, Err(ApiError::new("bad_request", format!("invalid JSON: {e}")))),
        };
        let cmd = match cmd {
            Ok(c) => c,
            Err(e) => {
                if !send(&mut out, &err_response(&id, &e)).await {
                    return;
                }
                continue;
            }
        };
        match cmd {
            Command::Ping => {
                let r = json!({
                    "version": env!("CARGO_PKG_VERSION"),
                    "uptime_s": shared.started.elapsed().as_secs_f64(),
                    "device_connected": shared.connected.load(Ordering::Relaxed),
                    "record": shared.record.stats().json() });
                if !send(&mut out, &ok_response(&id, r)).await {
                    return;
                }
            }
            Command::Shutdown => {
                // Answer first, then stop: the client may be gone by the time the daemon exits.
                let _ = send(&mut out, &ok_response(&id, json!({"stopping": true}))).await;
                let _ = stop.send(true);
                return;
            }
            Command::Subscribe { events, snapshots } => {
                let mut rx = shared.bus.subscribe();
                let _guard = SubGuard::new(&shared, events, snapshots);
                if !send(&mut out, &ok_response(&id, json!({"events": events, "snapshots": snapshots}))).await {
                    return;
                }
                loop {
                    let l = match rx.recv().await {
                        Ok(Message::Event(v)) if events => json!({"event": v}),
                        Ok(Message::Snapshot(v)) if snapshots => json!({"snapshot": v}),
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => return,
                    };
                    if !send(&mut out, &l.to_string()).await {
                        return;
                    }
                }
            }
            other => {
                let (rtx, rrx) = oneshot::channel();
                let resp = if dev.send(Request { cmd: other, reply: rtx }).is_err() {
                    err_response(&id, &ApiError::new("shutting_down", "daemon is stopping"))
                } else {
                    match tokio::time::timeout(REPLY_TIMEOUT, rrx).await {
                        Ok(Ok(Ok(v))) => ok_response(&id, v),
                        Ok(Ok(Err(e))) => err_response(&id, &e),
                        _ => err_response(&id, &ApiError::new("timeout", "device thread did not answer")),
                    }
                };
                if !send(&mut out, &resp).await {
                    return;
                }
            }
        }
    }
}
