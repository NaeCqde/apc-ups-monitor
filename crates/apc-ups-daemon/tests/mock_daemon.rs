//! End-to-end test: daemon + mock transport (descriptor and reports from the real RS 1200S dump).

use apc_ups::client::Client;
use apc_ups::{Error, Transport, Ups};
use apc_upsd::server::{Daemon, Options};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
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

fn hw() -> Hw {
    let mut m = HashMap::new();
    for l in DUMP.lines().filter(|l| l.starts_with("FEAT ")) {
        let (id, b) = l[5..].split_once(':').unwrap();
        m.insert(u8::from_str_radix(id, 16).unwrap(), hex(b));
    }
    Hw { reports: Arc::new(Mutex::new(m)), unplugged: Arc::new(AtomicBool::new(false)) }
}

/// Set a named field in the mock's report memory.
fn poke(hw: &Hw, name: &str, raw: i64) {
    let ups = Ups::with_transport(Box::new(Mock(hw.clone()))).unwrap();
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

fn rows(path: &std::path::Path) -> Vec<Vec<String>> {
    std::fs::read_to_string(path).map(|t| t.lines().skip(1).map(apc_upsd::record::parse_csv_line).collect()).unwrap_or_default()
}

#[test]
fn daemon_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("run/d.sock");
    let cfg = dir.path().join("config.toml");
    let rec = dir.path().join("logs/records.csv");
    std::fs::write(&cfg, format!("[record]\nmode = \"event\"\ninterval_s = 0.2\nevent_poll_ms = 20\npath = \"{}\"\n", rec.display())).unwrap();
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
    })
    .unwrap();

    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(sock.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);

    let mut c = Client::connect(&sock).unwrap();
    let ping = wait_for("device", || c.call("ping", Value::Null).ok().filter(|p| p["device_connected"] == json!(true)));
    assert!(ping["version"].is_string());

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
    assert_eq!(c.call("record_get", Value::Null).unwrap()["mode"], json!("event"));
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
    let evs = rows(&dir.path().join("logs/events.csv"));
    assert!(evs.iter().any(|r| r[1] == "status.ac_present" && r[3] == "0"));
    let tail = c.call("log_tail", json!({"n": 2})).unwrap();
    assert_eq!(tail["rows"].as_array().unwrap().len(), 2);
    assert_eq!(tail["header"][1], json!("trigger"));

    // unplug / replug
    hw.unplugged.store(true, Ordering::Relaxed);
    wait_for("disconnect", || c.call("ping", Value::Null).ok().filter(|p| p["device_connected"] == json!(false)));
    let e = c.call("snapshot", Value::Null).unwrap_err();
    assert!(matches!(&e, Error::Remote { code, .. } if code == "no_device"), "{e:?}");
    hw.unplugged.store(false, Ordering::Relaxed);
    wait_for("reconnect", || c.call("ping", Value::Null).ok().filter(|p| p["device_connected"] == json!(true)));
    wait_for("reconnect row", || rows(&rec).iter().any(|r| r[1] == "event:device_reconnected").then_some(()));

    drop(c);
    daemon.stop();
    assert!(!sock.exists());
    let all = rows(&rec);
    assert_eq!(all.first().unwrap()[1], "event:daemon_start");
    assert_eq!(all.last().unwrap()[1], "event:daemon_stop");
    assert!(all.iter().any(|r| r[1] == "event:device_disconnected"));
}
