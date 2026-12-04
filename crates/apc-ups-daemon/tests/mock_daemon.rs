//! End-to-end test: daemon + mock transport (descriptor and reports from the real RS 1200S dump).

use apc_ups::client::Client;
use apc_ups::{Error, Transport, Ups};
use apc_upsd::server::{Daemon, Options};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DUMP: &str = include_str!("../../apc-ups-core/tests/data/device-dump.txt");

fn hex(s: &str) -> Vec<u8> {
    s.split_whitespace().map(|t| u8::from_str_radix(t, 16).unwrap()).collect()
}

type Reports = Arc<Mutex<HashMap<u8, Vec<u8>>>>;

#[derive(Clone)]
struct Hw {
    reports: Reports,
    unplugged: Arc<AtomicBool>,
    /// Milliseconds added to every feature read while `slow_reads` is above zero.
    read_delay_ms: Arc<AtomicU64>,
    /// How many further reads stay slow (lets a test slow one snapshot, not the whole run).
    slow_reads: Arc<AtomicU64>,
}

struct Mock(Hw);

impl Transport for Mock {
    fn report_descriptor(&self) -> apc_ups::Result<Vec<u8>> {
        let mut l = DUMP.lines();
        while let Some(x) = l.next() {
            if x.starts_with("DESC") {
                return Ok(hex(l.next().unwrap()));
            }
        }
        panic!("no descriptor");
    }
    fn get_feature_report(&self, id: u8, _len: usize) -> apc_ups::Result<Vec<u8>> {
        if self.0.unplugged.load(Ordering::Relaxed) {
            return Err(Error::Hid("unplugged".into()));
        }
        let left = self.0.slow_reads.load(Ordering::Relaxed);
        if left > 0 {
            self.0.slow_reads.store(left - 1, Ordering::Relaxed);
            let ms = self.0.read_delay_ms.load(Ordering::Relaxed);
            if ms > 0 {
                std::thread::sleep(Duration::from_millis(ms));
            }
        }
        self.0.reports.lock().unwrap().get(&id).cloned().ok_or_else(|| Error::Hid("no such report".into()))
    }
    fn send_feature_report(&self, data: &[u8]) -> apc_ups::Result<()> {
        self.0.reports.lock().unwrap().insert(data[0], data.to_vec());
        Ok(())
    }
    fn get_string(&self, i: u32) -> apc_ups::Result<Option<String>> {
        Ok(Some(format!("s{i}")))
    }
}

/// A TOML string for a path: a literal string in single quotes, so a Windows path keeps its backslashes
/// (a basic `"..."` string would read `\U` in `C:\\Users` as a unicode escape).
fn toml_str(p: impl std::fmt::Display) -> String {
    format!("'{}'", p)
}

fn hw() -> Hw {
    let mut m = HashMap::new();
    for l in DUMP.lines().filter(|l| l.starts_with("FEAT ")) {
        let (id, b) = l[5..].split_once(':').unwrap();
        m.insert(u8::from_str_radix(id, 16).unwrap(), hex(b));
    }
    Hw {
        reports: Arc::new(Mutex::new(m)),
        unplugged: Arc::new(AtomicBool::new(false)),
        read_delay_ms: Arc::new(AtomicU64::new(0)),
        slow_reads: Arc::new(AtomicU64::new(0)),
    }
}

/// Set a named field in the mock's report memory.
/// Reads made here are never slowed, so a test can arm a slow device before poking.
fn poke(hw: &Hw, name: &str, raw: i64) {
    let fast = Hw {
        reports: hw.reports.clone(),
        unplugged: hw.unplugged.clone(),
        read_delay_ms: Arc::new(AtomicU64::new(0)),
        slow_reads: Arc::new(AtomicU64::new(0)),
    };
    let ups = Ups::with_transport(Box::new(Mock(fast))).unwrap();
    let f = ups.fields().iter().find(|n| n.name == name).unwrap().field.clone();
    let mut r = hw.reports.lock().unwrap();
    let buf = r.get_mut(&f.report_id).unwrap();
    assert!(f.insert_raw(&mut buf[1..], raw));
}

fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if let Some(v) = f() {
            return v;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    panic!("timeout waiting for {what}");
}

/// Rows (without header) of one CSV file, or of every CSV file in a folder in name order.
fn rows(path: &std::path::Path) -> Vec<Vec<String>> {
    let mut files: Vec<_> = if path.is_dir() { std::fs::read_dir(path).unwrap().flatten().map(|e| e.path()).collect() } else { vec![path.to_path_buf()] };
    files.sort();
    files.iter().flat_map(|f| std::fs::read_to_string(f).unwrap_or_default().lines().skip(1).map(apc_upsd::record::parse_csv_line).collect::<Vec<_>>()).collect()
}


/// Endpoint for one test: a socket file under the temporary directory, or (Windows, where a pipe has no
/// file) a pipe name that is unique to this process and test.
fn endpoint(dir: &std::path::Path) -> std::path::PathBuf {
    #[cfg(unix)]
    {
        let _ = dir;
        dir.join("run/d.sock")
    }
    #[cfg(windows)]
    {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let _ = dir;
        let n = N.fetch_add(1, Ordering::Relaxed);
        std::path::PathBuf::from(format!(r"\\.\pipe\apc-ups-monitor-test-{}-{n}", std::process::id()))
    }
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let sock = endpoint(dir.path());
    let cfg = dir.path().join("config.toml");
    let rec = dir.path().join("logs/records");
    std::fs::write(&cfg, format!("[record]\nmode = \"event\"\ninterval_s = 0.2\nevent_poll_ms = 20\ndir = {}\n", toml_str(dir.path().join("logs").display()))).unwrap();
    let hw = hw();
    let h2 = hw.clone();
    let daemon = Daemon::start(Options {
        socket: sock.clone(),
        config_path: cfg.clone(),
        factory: Box::new(move || {
            if h2.unplugged.load(Ordering::Relaxed) {
                return Err(Error::NoDevice);
            }
            Ups::with_transport(Box::new(Mock(h2.clone())))
        }),
        writer_capacity: 0,
    })
    .await
    .unwrap();

    // The socket file is the user's alone; a pipe has no file to look at.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(sock.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
    }

    let mut c = Client::connect(&sock).unwrap();
    let ping = wait_for("device", || c.call("ping", Value::Null).ok().filter(|p| p["device_connected"] == json!(true)));
    assert!(ping["version"].is_string());
    assert!(ping["record"]["pending"].is_u64() && ping["record"]["written"].is_u64(), "{ping}");
    assert!(ping["record"]["overflowed"].is_u64(), "{ping}");

    // snapshot has the same shape as apc_ups_snapshot_json
    let snap = c.call("snapshot", Value::Null).unwrap();
    assert!(snap["fields"].as_array().unwrap().len() > 40);
    assert!(snap["fields"][0]["name"].is_string());

    // writes: allowlist is enforced, allowed field round-trips
    let e = c.call("set", json!({"name": "battery.charge_pct", "value": 5})).unwrap_err();
    assert!(matches!(&e, Error::Remote { code, .. } if code == "not_writable"), "{e:?}");
    let r = c.call("set", json!({"name": "ups.beeper", "value": 3})).unwrap();
    assert_eq!(r["readback"], json!(3.0));
    let e = c.call("bogus", Value::Null).unwrap_err();
    assert!(matches!(&e, Error::Remote { code, .. } if code == "unknown_cmd"));

    // record_get / record_set persist and apply
    let rg = c.call("record_get", Value::Null).unwrap();
    assert_eq!(rg["mode"], json!("event"));
    assert!(rg["stats"]["pending"].is_u64() && rg["stats"]["written"].is_u64(), "{rg}");
    let n = c.call("record_set", json!({"mode": "both", "interval_s": 0.2})).unwrap();
    assert_eq!(n["mode"], json!("both"));
    assert!(std::fs::read_to_string(&cfg).unwrap().contains("mode = \"both\""));
    let e = c.call("record_set", json!({"mode": "nope"})).unwrap_err();
    assert!(matches!(&e, Error::Remote { code, .. } if code == "invalid_argument"));
    // interval rows appear
    wait_for("interval row", || rows(&rec).iter().any(|r| r[1] == "interval").then_some(()));
    c.call("record_set", json!({"mode": "event"})).unwrap();

    // subscriber + status flip => event row, events.csv line, pushed event
    let mut sub = Client::connect(&sock).unwrap();
    sub.call("subscribe", json!({"events": true})).unwrap();
    poke(&hw, "status.ac_present", 0);
    let ev = sub.next_message().unwrap().unwrap();
    assert_eq!(ev["event"]["name"], json!("status.ac_present"));
    assert_eq!(ev["event"]["old"], json!("1"));
    assert_eq!(ev["event"]["new"], json!("0"));
    wait_for("event row", || rows(&rec).iter().any(|r| r[1] == "event:status.ac_present").then_some(()));
    let evs = rows(&dir.path().join("logs/events"));
    assert!(evs.iter().any(|r| r[1] == "status.ac_present" && r[3] == "0"));
    let tail = c.call("log_tail", json!({"n": 2})).unwrap();
    assert_eq!(tail["rows"].as_array().unwrap().len(), 2);
    assert_eq!(tail["header"][1], json!("trigger"));

    // unplug / replug
    hw.unplugged.store(true, Ordering::Relaxed);
    wait_for("disconnect", || c.call("ping", Value::Null).ok().filter(|p| p["device_connected"] == json!(false)));
    // the moment of the loss is stamped as the last snapshot under event:device_disconnected
    wait_for("disconnect row", || rows(&rec).iter().any(|r| r[1] == "event:device_disconnected").then_some(()));
    let all_rows = rows(&rec);
    let disc = all_rows.iter().find(|r| r[1] == "event:device_disconnected").unwrap();
    assert_eq!(disc.len(), all_rows[0].len(), "the disconnect row has every column");
    assert!(all_rows.iter().all(|r| r.len() == disc.len()), "every row keeps the one format");
    assert!(!all_rows.iter().any(|r| r[1] == "lost"), "no second trigger for the same state");
    let e = c.call("snapshot", Value::Null).unwrap_err();
    assert!(matches!(&e, Error::Remote { code, .. } if code == "no_device"), "{e:?}");
    hw.unplugged.store(false, Ordering::Relaxed);
    wait_for("reconnect", || c.call("ping", Value::Null).ok().filter(|p| p["device_connected"] == json!(true)));
    wait_for("reconnect row", || rows(&rec).iter().any(|r| r[1] == "event:device_reconnected").then_some(()));

    drop(c);
    daemon.stop().await;
    #[cfg(unix)]
    assert!(!sock.exists(), "the socket file is removed on stop");
    let all = rows(&rec);
    assert_eq!(all.first().unwrap()[1], "event:daemon_start");
    assert_eq!(all.last().unwrap()[1], "event:daemon_stop");
    assert!(all.iter().any(|r| r[1] == "event:device_disconnected"));
}

struct Rig {
    dir: tempfile::TempDir,
    daemon: Daemon,
    cfg: std::path::PathBuf,
    rec: std::path::PathBuf,
    hw: Hw,
    c: Client,
}

async fn rig(extra: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let sock = endpoint(dir.path());
    let cfg = dir.path().join("config.toml");
    let rec = dir.path().join("logs/records");
    std::fs::write(&cfg, format!("[record]\nmode = \"off\"\ninterval_s = 0.1\nevent_poll_ms = 20\ndir = {}\n{extra}", toml_str(dir.path().join("logs").display()))).unwrap();
    let hw = hw();
    let h2 = hw.clone();
    let daemon = Daemon::start(Options { socket: sock.clone(), config_path: cfg.clone(), factory: Box::new(move || Ups::with_transport(Box::new(Mock(h2.clone())))), writer_capacity: 0 }).await.unwrap();
    let mut c = Client::connect(&sock).unwrap();
    wait_for("device", || c.call("ping", Value::Null).ok().filter(|p| p["device_connected"] == json!(true)));
    Rig { dir, daemon, cfg, rec, hw, c }
}

fn remote_code(e: &Error) -> &str {
    match e {
        Error::Remote { code, .. } => code,
        _ => "?",
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn config_set_layout_and_mode_live() {
    let mut r = rig("").await;
    // mode off: nothing is recorded beyond lifecycle (none in off mode)
    std::thread::sleep(Duration::from_millis(400));
    assert!(rows(&r.rec).is_empty());
    let n = r.c.call("config_set", json!({"key": "record.mode", "value": "interval"})).unwrap();
    assert_eq!((n["old"].clone(), n["new"].clone(), n["applied"].clone()), (json!("off"), json!("interval"), json!(true)));
    wait_for("interval rows", || (rows(&r.rec).len() >= 2).then_some(()));
    assert!(std::fs::read_to_string(&r.cfg).unwrap().contains("mode = \"interval\""));
    // dated files in separate folders; no size rotation key any more
    let name = format!("records-{}.csv", today());
    assert!(r.rec.join(&name).exists(), "{:?}", std::fs::read_dir(&r.rec).unwrap().collect::<Vec<_>>());
    let e = r.c.call("config_set", json!({"key": "daemon.rotate_max_mb", "value": 0.01})).unwrap_err();
    assert_eq!(remote_code(&e), "invalid_argument");
    assert!(e.to_string().contains("daemon.rotate_max_mb") && e.to_string().contains("removed"), "{e}");
    // mode off again stops rows
    r.c.call("config_set", json!({"key": "record.mode", "value": "off"})).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let before = rows(&r.rec).len();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(rows(&r.rec).len(), before);
    // fsync / log level / reconnect accepted live, record_get alias works
    for (k, v) in [("daemon.fsync", json!(false)), ("daemon.log_level", json!("warn")), ("daemon.reconnect_s", json!(0.5))] {
        assert_eq!(r.c.call("config_set", json!({"key": k, "value": v})).unwrap()["applied"], json!(true), "{k}");
    }
    assert_eq!(r.c.call("record_get", Value::Null).unwrap()["mode"], json!("off"));
    let g = r.c.call("config_get", json!({"key": "daemon.fsync"})).unwrap();
    assert_eq!((g["value"].clone(), g["default"].clone()), (json!(false), json!(true)));
    let all = r.c.call("config_get", Value::Null).unwrap();
    assert_eq!(all["daemon"]["log_level"], json!("warn"));
    assert_eq!(all["restart_required_keys"], json!(["daemon.socket"]));
    assert_eq!(all["config_path"], json!(r.cfg.display().to_string()));
    // restart-only key: persisted, reported, not applied
    let n = r.c.call("config_set", json!({"key": "daemon.socket", "value": "/tmp/x.sock"})).unwrap();
    assert_eq!((n["applied"].clone(), n["restart_required"].clone()), (json!(false), json!(true)));
    // reset one key and all
    let n = r.c.call("config_reset", json!({"key": "daemon.reconnect_s"})).unwrap();
    assert_eq!(n["new"], json!(2.0));
    r.c.call("config_reset", Value::Null).unwrap();
    assert!(!std::fs::read_to_string(&r.cfg).unwrap().contains("off"));
    apc_upsd::set_log_level(apc_upsd::config::LogLevel::Info);
    drop(r.c);
    r.daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn config_reload_and_invalid_values() {
    let mut r = rig("").await;
    // invalid values: clear error, file untouched
    let before = std::fs::read_to_string(&r.cfg).unwrap();
    for (k, v) in [("record.mode", json!("sometimes")), ("record.interval_s", json!(0.0)), ("daemon.rotate_max_mb", json!(5)), ("record.path", json!("/x")), ("daemon.log_level", json!("trace")), ("daemon.nope", json!(1)), ("record.mode", json!([1]))] {
        let e = r.c.call("config_set", json!({"key": k, "value": v})).unwrap_err();
        assert_eq!(remote_code(&e), "invalid_argument", "{k}");
        assert!(e.to_string().contains(k.split('.').nth(1).unwrap()) || e.to_string().contains("scalar"), "{e}");
    }
    assert_eq!(std::fs::read_to_string(&r.cfg).unwrap(), before);
    assert_eq!(r.c.call("config_get", json!({"key": "record.mode"})).unwrap()["value"], json!("off"));
    // edit the file by hand, reload picks it up
    let edited = before.replace("mode = \"off\"", "mode = \"interval\"") + "\n[daemon]\nlog_level = \"debug\"\n";
    std::fs::write(&r.cfg, &edited).unwrap();
    let n = r.c.call("config_reload", Value::Null).unwrap();
    let keys: Vec<&str> = n["changed"].as_array().unwrap().iter().map(|c| c["key"].as_str().unwrap()).collect();
    assert_eq!(keys, vec!["record.mode", "daemon.log_level"]);
    wait_for("rows after reload", || (rows(&r.rec).len() >= 2).then_some(()));
    // broken file: reload fails, running config stays, file untouched
    std::fs::write(&r.cfg, "[record]\nmode = \"zzz\"\n").unwrap();
    let e = r.c.call("config_reload", Value::Null).unwrap_err();
    assert_eq!(remote_code(&e), "invalid_config");
    assert_eq!(std::fs::read_to_string(&r.cfg).unwrap(), "[record]\nmode = \"zzz\"\n");
    assert_eq!(r.c.call("config_get", json!({"key": "record.mode"})).unwrap()["value"], json!("interval"));
    // Daemon::reload (SIGHUP path) with a fixed file
    std::fs::write(&r.cfg, edited.replace("interval", "event")).unwrap();
    let n = r.daemon.reload().await.unwrap();
    assert!(n["changed"].as_array().unwrap().iter().any(|c| c["key"] == "record.mode" && c["new"] == "event"));
    apc_upsd::set_log_level(apc_upsd::config::LogLevel::Info);
    drop(r.c);
    r.daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn folder_layout_and_record_set_dir() {
    let mut r = rig("").await;
    r.c.call("config_set", json!({"key": "record.mode", "value": "interval"})).unwrap();
    let logs = r.dir.path().join("logs");
    wait_for("rows", || (rows(&logs.join("records")).len() >= 2).then_some(()));
    let names: Vec<String> = std::fs::read_dir(logs.join("records")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names, vec![format!("records-{}.csv", today())]);
    assert!(!logs.join("records.csv").exists());
    // moving the dir at runtime starts the new layout there
    let other = r.dir.path().join("other");
    let n = r.c.call("record_set", json!({"dir": other.display().to_string()})).unwrap();
    assert_eq!(n["dir"], json!(other.display().to_string()));
    wait_for("rows in new dir", || (!rows(&other.join("records")).is_empty()).then_some(()));
    let e = r.c.call("record_set", json!({"path": "/x"})).unwrap_err();
    assert!(e.to_string().contains("record.dir"), "{e}");
    r.c.call("config_set", json!({"key": "record.mode", "value": "event"})).unwrap();
    drop(r.c);
    r.daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_config_and_files_are_migrated_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(logs.join("records.csv"), "timestamp,trigger,a\n2026-11-20T10:00:00.000+09:00,interval,1\n").unwrap();
    std::fs::write(logs.join("events.csv"), "ts,field,old,new\n2026-11-20T10:00:00.000+09:00,x,1,0\n").unwrap();
    let cfg = dir.path().join("config.toml");
    std::fs::write(&cfg, format!("[record]\nmode = \"off\"\npath = {}\n[daemon]\nrotate_max_mb = 5\nrotate_daily = true\n", toml_str(logs.join("records.csv").display()))).unwrap();
    let hw = hw();
    let sock = endpoint(dir.path());
    let daemon = Daemon::start(Options { socket: sock.clone(), config_path: cfg, factory: Box::new(move || Ups::with_transport(Box::new(Mock(hw.clone())))), writer_capacity: 0 }).await.unwrap();
    let mut c = Client::connect(&sock).unwrap();
    wait_for("device", || c.call("ping", Value::Null).ok().filter(|p| p["device_connected"] == json!(true)));
    assert_eq!(c.call("config_get", json!({"key": "record.dir"})).unwrap()["value"], json!(logs.display().to_string()));
    assert!(c.call("config_get", json!({"key": "daemon.rotate_max_mb"})).is_err());
    wait_for("migration", || (!logs.join("records.csv").exists() && !logs.join("events.csv").exists()).then_some(()));
    assert_eq!(rows(&logs.join("records")).len(), 1);
    assert_eq!(rows(&logs.join("events")).len(), 1);
    drop(c);
    daemon.stop().await;
}

/// A tiny channel plus a slow consumer forces rows through the overflow; capture keeps every
/// timestamp and `stop()` flushes all buffered rows before the daemon exits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn buffered_rows_survive_and_stop_flushes() {
    let dir = tempfile::tempdir().unwrap();
    let sock = endpoint(dir.path());
    let cfg = dir.path().join("config.toml");
    let logs = dir.path().join("logs");
    std::fs::write(
        &cfg,
        format!("[record]\nmode = \"interval\"\ninterval_s = 0.1\nevent_poll_ms = 20\ndir = {}\n[daemon]\nfsync = false\n", toml_str(logs.display())),
    )
    .unwrap();
    let hw = hw();
    let daemon = Daemon::start(Options {
        socket: sock.clone(),
        config_path: cfg,
        factory: Box::new(move || Ups::with_transport(Box::new(Mock(hw.clone())))),
        writer_capacity: 2,
    })
    .await
    .unwrap();
    let mut c = Client::connect(&sock).unwrap();
    // Wait until enough rows were captured (written or still buffered): the writer can lag behind
    // the 0.1 s interval on a slow CI machine, so a fixed sleep or a `written` threshold is racy.
    let p = wait_for("rows recorded", || {
        c.call("ping", Value::Null).ok().filter(|p| {
            let r = &p["record"];
            r["written"].as_u64().unwrap_or(0) + r["pending"].as_u64().unwrap_or(0) >= 8
        })
    });
    assert!(p["record"]["pending"].as_u64().is_some());
    std::thread::sleep(Duration::from_millis(300));
    drop(c);
    daemon.stop().await;

    let rs = rows(&logs.join("records"));
    assert!(rs.len() >= 8, "rows: {}", rs.len());
    // capture timestamps are kept as they were taken (never decreasing, local ISO8601). Not strictly
    // increasing: the daemon_stop row can share a millisecond with the last interval row.
    for w in rs.windows(2) {
        assert!(w[0][0] <= w[1][0], "{} then {}", w[0][0], w[1][0]);
        assert!(chrono::DateTime::parse_from_rfc3339(&w[0][0]).is_ok(), "{}", w[0][0]);
    }
    // stop flushed the buffered rows, including the daemon_stop row
    assert_eq!(rs.last().unwrap()[1], "event:daemon_stop");
    assert!(rows(&logs.join("events")).iter().any(|r| r[1] == "daemon_stop"));
}

/// A row's time is taken before its read, so a slow device (or a slow disk behind it) cannot
/// shift it. Without that rule the stamp lands after the whole snapshot read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn event_time_is_stamped_before_a_slow_read() {
    let mut r = rig("").await;
    r.c.call("config_set", json!({"key": "record.mode", "value": "event"})).unwrap();
    // one snapshot reads ~90 features; 10 ms each makes it ~0.9 s
    r.hw.read_delay_ms.store(10, Ordering::Relaxed);
    r.hw.slow_reads.store(400, Ordering::Relaxed);
    let t0 = chrono::Local::now();
    poke(&r.hw, "status.ac_present", 0);
    wait_for("event row", || rows(&r.rec).iter().any(|x| x[1] == "event:status.ac_present").then_some(()));
    r.hw.slow_reads.store(0, Ordering::Relaxed);
    let row = rows(&r.rec).into_iter().find(|x| x[1] == "event:status.ac_present").unwrap();
    let ts = chrono::DateTime::parse_from_rfc3339(&row[0]).unwrap().with_timezone(&chrono::Local);
    let lag = (ts - t0).num_milliseconds();
    assert!(lag < 400, "row stamped {lag} ms after the change: the slow read moved the time");
    assert!(lag > -400, "row stamped {lag} ms before the change");
}
