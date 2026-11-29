//! Unix socket server and daemon lifecycle.

use crate::config::Config;
use crate::device::{self, Factory, Message, Request, Shared, Subscriber, Worker};
use crate::{log, log_warn};
use crate::protocol::{err_response, ok_response, parse_request, ApiError, Command};
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// Daemon settings.
pub struct Options {
    /// Socket path.
    pub socket: PathBuf,
    /// Config file (loaded or created).
    pub config_path: PathBuf,
    /// Opens the UPS (called on the device thread).
    pub factory: Factory,
}

/// A running daemon.
pub struct Daemon {
    stop: Arc<AtomicBool>,
    tx: Sender<Request>,
    socket: PathBuf,
    threads: Vec<JoinHandle<()>>,
}

impl Daemon {
    /// Bind the socket and start the device and accept threads.
    pub fn start(opts: Options) -> Result<Daemon, String> {
        let cfg = Config::load_or_create(&opts.config_path)?;
        crate::set_log_level(cfg.daemon.log_level);
        let sock = opts.socket;
        if let Some(dir) = sock.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        if sock.exists() {
            if UnixStream::connect(&sock).is_ok() {
                return Err(format!("another apc-upsd is already listening on {}", sock.display()));
            }
            std::fs::remove_file(&sock).map_err(|e| format!("{}: {e}", sock.display()))?;
        }
        let listener = UnixListener::bind(&sock).map_err(|e| format!("{}: {e}", sock.display()))?;
        std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        log(&format!("listening on {}", sock.display()));

        let stop = Arc::new(AtomicBool::new(false));
        let shared = Shared::new();
        let (tx, rx) = channel::<Request>();
        let worker = Worker { factory: opts.factory, cfg, cfg_path: Some(opts.config_path), rx, shared: shared.clone() };
        let st = stop.clone();
        let dev = std::thread::Builder::new().name("device".into()).spawn(move || device::run(worker, st)).map_err(|e| e.to_string())?;
        let acc_tx = tx.clone();
        let st = stop.clone();
        let acc = std::thread::Builder::new()
            .name("accept".into())
            .spawn(move || {
                while !st.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((conn, _)) => {
                            let (tx, shared, st) = (acc_tx.clone(), shared.clone(), st.clone());
                            let _ = std::thread::Builder::new().name("conn".into()).spawn(move || serve(conn, tx, shared, st));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(50)),
                        Err(e) => {
                            log_warn(&format!("accept failed: {e}"));
                            std::thread::sleep(Duration::from_millis(500));
                        }
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Daemon { stop, tx, socket: sock, threads: vec![dev, acc] })
    }

    /// Re-read config.toml and apply it (what SIGHUP does).
    pub fn reload(&self) -> Result<serde_json::Value, ApiError> {
        let (rtx, rrx) = channel();
        self.tx.send(Request { cmd: Command::ConfigReload, reply: rtx }).map_err(|_| ApiError::new("shutting_down", "daemon is stopping"))?;
        rrx.recv_timeout(Duration::from_secs(10)).map_err(|_| ApiError::new("timeout", "device thread did not answer"))?
    }

    /// Stop the threads (writes the stop row), remove the socket.
    pub fn stop(self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads {
            let _ = t.join();
        }
        let _ = std::fs::remove_file(&self.socket);
        log("stopped");
    }
}

fn send(w: &mut UnixStream, line: &str) -> bool {
    w.write_all(line.as_bytes()).and_then(|()| w.write_all(b"\n")).and_then(|()| w.flush()).is_ok()
}

fn serve(conn: UnixStream, dev: Sender<Request>, shared: Arc<Shared>, stop: Arc<AtomicBool>) {
    // Accepted sockets inherit O_NONBLOCK from the listener on BSD/macOS.
    if conn.set_nonblocking(false).is_err() {
        return;
    }
    let Ok(mut out) = conn.try_clone() else { return };
    let mut reader = BufReader::new(conn);
    let mut line = String::new();
    while !stop.load(Ordering::Relaxed) {
        line.clear();
        match reader.by_ref().take(1 << 20).read_line(&mut line) {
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
                if !send(&mut out, &err_response(&id, &e)) {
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
                });
                if !send(&mut out, &ok_response(&id, r)) {
                    return;
                }
            }
            Command::Subscribe { events, snapshots } => {
                let (tx, rx) = channel();
                if let Ok(mut g) = shared.subscribers.lock() {
                    g.push(Subscriber { events, snapshots, tx });
                }
                if !send(&mut out, &ok_response(&id, json!({"events": events, "snapshots": snapshots}))) {
                    return;
                }
                while let Ok(m) = rx.recv() {
                    let l = match m {
                        Message::Event(v) => json!({"event": v}),
                        Message::Snapshot(v) => json!({"snapshot": v}),
                    };
                    if !send(&mut out, &l.to_string()) {
                        return;
                    }
                }
                return;
            }
            other => {
                let (rtx, rrx) = channel();
                let resp = if dev.send(Request { cmd: other, reply: rtx }).is_err() {
                    err_response(&id, &ApiError::new("shutting_down", "daemon is stopping"))
                } else {
                    match rrx.recv_timeout(Duration::from_secs(60)) {
                        Ok(Ok(v)) => ok_response(&id, v),
                        Ok(Err(e)) => err_response(&id, &e),
                        Err(_) => err_response(&id, &ApiError::new("timeout", "device thread did not answer")),
                    }
                };
                if !send(&mut out, &resp) {
                    return;
                }
            }
        }
    }
}
