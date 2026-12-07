//! `[witness]`: probe a small list of LAN hosts over TCP every `interval_s` and write one CSV row per
//! round, so a UPS output failure can be read from the file afterwards.
//!
//! **Alive means the host answered**, and a refused connect (`ECONNREFUSED`) is an answer: the packet
//! came back with a reset, so the machine is up even though nothing listens on that port. Only a
//! timeout, an unreachable host or no route counts as not alive (the cell is `-`). That is why TCP is
//! used instead of ICMP (a TCP connect needs no root) and why a host whose firewall silently **drops**
//! packets must get a port in `hosts` that answers with a reset: a dropping firewall answers nothing,
//! so it is indistinguishable from a dead machine.
//!
//! **Windows caveat (measured 2026-12-07):** a non-blocking connect to a closed port on a Windows
//! host reports the reset only after about 2 s (a blocking connect refuses at once), so with a
//! `timeout_ms` below that a refused port is recorded as `-`. Give such a host a port it actually
//! listens on; a refused port only proves the machine is up when the refusal arrives in time.
//!
//! The task lives on the tokio runtime; the device thread only publishes new [`Settings`] over a
//! watch channel (never blocking) and the file I/O is `tokio::fs` like the record writer.

use crate::config::{Config, HostSpec};
use crate::record::{iso, DailyFile};
use crate::{log, log_debug, log_warn};
use chrono::{DateTime, Local};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinSet;

/// Prefix of the dated files (`witness-YYYY-MM-DD.csv`).
const PREFIX: &str = "witness";

/// What the task does, resolved from the config (`None` from the channel = stop).
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Opt-in switch: `false` means the task writes nothing.
    pub enabled: bool,
    /// Time between two rounds.
    pub interval: Duration,
    /// Timeout of one probe.
    pub timeout: Duration,
    /// Folder of the dated files.
    pub dir: PathBuf,
    /// Probed hosts, in CSV column order.
    pub hosts: Vec<HostSpec>,
}

/// Settings from a validated [`Config`] (a host list that does not parse turns the feature off).
pub fn settings(cfg: &Config) -> Settings {
    let hosts = cfg.witness.hosts_parsed().unwrap_or_else(|e| {
        // `Config::validate` rejects such a file, so this is a safety net, not a normal path.
        log_warn(&format!("witness: {e}"));
        Vec::new()
    });
    Settings {
        enabled: cfg.witness.enabled,
        interval: Duration::from_secs_f64(cfg.witness.interval_s),
        timeout: Duration::from_millis(cfg.witness.timeout_ms),
        dir: cfg.witness_dir(),
        hosts,
    }
}

/// Start the witness task (inside the tokio runtime). It ends when the sender is dropped or sends `None`.
pub fn spawn(rx: watch::Receiver<Option<Settings>>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(run(rx))
}

/// The alive set of the previous round, to log only changes of it.
struct Alive {
    names: Vec<String>,
    alive: BTreeSet<String>,
}

async fn run(mut rx: watch::Receiver<Option<Settings>>) {
    let mut file: Option<(PathBuf, DailyFile)> = None;
    let mut prev: Option<Alive> = None;
    let mut logged: Option<Settings> = None;
    loop {
        let Some(s) = rx.borrow_and_update().clone() else { return };
        if !s.enabled || s.hosts.is_empty() {
            if s.enabled && logged.as_ref() != Some(&s) {
                log("witness: enabled, but witness.hosts is empty");
                logged = Some(s.clone());
            }
            if rx.changed().await.is_err() {
                return;
            }
            continue;
        }
        if logged.as_ref() != Some(&s) {
            log(&format!(
                "witness: probing {} host(s) every {} s (timeout {} ms) into {}",
                s.hosts.len(),
                s.interval.as_secs_f64(),
                s.timeout.as_millis(),
                s.dir.display()
            ));
            logged = Some(s.clone());
        }
        if file.as_ref().is_none_or(|(d, _)| *d != s.dir) {
            file = Some((s.dir.clone(), DailyFile::new(s.dir.clone(), PREFIX)));
        }
        let mut ticker = tokio::time::interval(s.interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Hosts already given the Local Network advice, so it is said once and not every second.
        let mut hinted: BTreeSet<String> = BTreeSet::new();
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    let Some((_, f)) = file.as_mut() else { return };
                    if let Err(e) = tick(f, &s, &mut prev, &mut hinted, Local::now()).await {
                        log_warn(&format!("witness: write to {} failed: {e}", s.dir.display()));
                    }
                }
                r = rx.changed() => {
                    if r.is_err() {
                        return;
                    }
                    // Restart only for what this loop uses; other keys leave the round timing alone.
                    let Some(n) = rx.borrow_and_update().clone() else { return };
                    if !n.enabled || n.hosts != s.hosts || n.interval != s.interval || n.timeout != s.timeout || n.dir != s.dir {
                        break;
                    }
                }
            }
        }
    }
}

/// Probe every host once and append the row stamped `at`.
async fn tick(
    file: &mut DailyFile,
    s: &Settings,
    prev: &mut Option<Alive>,
    hinted: &mut BTreeSet<String>,
    at: DateTime<Local>,
) -> io::Result<()> {
    let probes = round(&s.hosts, s.timeout).await;
    let ms: Vec<Option<u32>> = probes.iter().map(|p| p.ms).collect();
    let (header, line) = row(&s.hosts, &ms, at);
    // No sync: the daemon only witnesses while the machine runs, so a rule that flushes each row
    // (no fsync) is enough and a busy disk can never hold up the probe loop.
    file.append(at, &header, &line, false).await?;
    // Debug detail on every silent host: the CSV only has `-`, and the reason (timeout, refused,
    // unreachable) is what separates a dead machine from a dropping firewall.
    for (h, p) in s.hosts.iter().zip(&probes) {
        let Some(why) = &p.why else {
            hinted.remove(&h.name);
            continue;
        };
        log_debug(&format!("witness: {} no answer ({why})", h.name));
        if let Some(hint) = route_hint(why) {
            if hinted.insert(h.name.clone()) {
                log_warn(&format!("witness: {} no answer ({why}); {hint}", h.name));
            }
        }
    }
    note_changes(s, &probes, prev);
    Ok(())
}

/// What one host answered: the round-trip, or why nothing came back (logged, never in the CSV).
#[derive(Clone, Debug)]
struct Probe {
    ms: Option<u32>,
    why: Option<String>,
}

/// One probe round: every host concurrently, indexed like `hosts`.
async fn round(hosts: &[HostSpec], timeout: Duration) -> Vec<Probe> {
    let mut set = JoinSet::new();
    for (i, h) in hosts.iter().enumerate() {
        let (h, timeout) = (h.clone(), timeout);
        set.spawn(async move { (i, probe(&h, timeout).await) });
    }
    let mut out: Vec<Probe> = hosts.iter().map(|_| Probe { ms: None, why: Some("not probed".into()) }).collect();
    while let Some(r) = set.join_next().await {
        if let Ok((i, p)) = r {
            out[i] = p;
        }
    }
    out
}

/// Round-trip in whole milliseconds, or the reason it did not answer.
async fn probe(h: &HostSpec, timeout: Duration) -> Probe {
    let t0 = Instant::now();
    let round_trip = || Probe { ms: Some(t0.elapsed().as_millis().min(u128::from(u32::MAX)) as u32), why: None };
    match tokio::time::timeout(timeout, TcpStream::connect((h.host.as_str(), h.port))).await {
        Ok(Ok(_stream)) => round_trip(),
        // Refused: the port answered with a reset, so the machine is up (see the module docs).
        // On Windows the reset can take about 2 s to surface here, hence the caveat in the docs.
        Ok(Err(e)) if e.kind() == io::ErrorKind::ConnectionRefused => round_trip(),
        // The reason is kept for the log: a firewall that drops, a wrong port and a dead machine
        // all look the same in the CSV (`-`), and the error is what tells them apart.
        Ok(Err(e)) => Probe { ms: None, why: Some(format!("{:?}: {e}", e.kind())) },
        Err(_) => Probe { ms: None, why: Some(format!("no answer in {} ms", timeout.as_millis())) },
    }
}

/// Advice for a failure that macOS's Local Network privacy control often causes: the probe to a
/// LAN address is refused at once with `EHOSTUNREACH` and the CSV cell is only `-`. Measured
/// 2026-12-07: the first probe of a signed launchd job was refused; after the one-time Allow in the
/// system prompt (the entry stays in System Settings) the same probe answered in 0 ms.
fn route_hint(why: &str) -> Option<&'static str> {
    let route_shaped = ["HostUnreachable", "NetworkUnreachable", "Unreachable", "AddrNotAvailable"].iter().any(|k| why.contains(k));
    (cfg!(target_os = "macos") && route_shaped).then_some(
        "macOS may be blocking Local Network access: allow apc-ups-monitor in System Settings > Privacy & Security > Local \
         Network, or use its Tailscale address",
    )
}

/// Header line and one row (both without the newline) for these results.
fn row(hosts: &[HostSpec], ms: &[Option<u32>], at: DateTime<Local>) -> (String, String) {
    let header = std::iter::once("timestamp".to_string()).chain(hosts.iter().map(|h| h.name.clone())).collect::<Vec<_>>().join(",");
    let cells = ms.iter().map(|m| m.map_or_else(|| "-".to_string(), |m| m.to_string())).collect::<Vec<_>>().join(",");
    (header, format!("{},{cells}", iso(at)))
}

/// One warning line per change of the alive set (never one per round: the log stays readable).
fn note_changes(s: &Settings, probes: &[Probe], prev: &mut Option<Alive>) {
    let names: Vec<String> = s.hosts.iter().map(|h| h.name.clone()).collect();
    let alive: BTreeSet<String> = s.hosts.iter().zip(probes).filter(|(_, p)| p.ms.is_some()).map(|(h, _)| h.name.clone()).collect();
    if let Some(p) = prev.as_mut() {
        // A changed host list has no meaningful "before".
        if p.names == names {
            // "win stopped answering (Timeout: ...)" - the reason is the whole point of this line.
            let stopped: Vec<String> = p
                .alive
                .difference(&alive)
                .map(|n| {
                    let why = s.hosts.iter().zip(probes).find(|(h, _)| &h.name == n).and_then(|(_, p)| p.why.clone()).unwrap_or_default();
                    format!("{n} ({why})")
                })
                .collect();
            let back: Vec<&str> = alive.difference(&p.alive).map(String::as_str).collect();
            if !stopped.is_empty() {
                let still = if alive.is_empty() { "(nothing still up)".to_string() } else { format!("(still up: {})", alive.iter().map(String::as_str).collect::<Vec<_>>().join(" ")) };
                log_warn(&format!("witness: {} stopped answering {still}", stopped.join(" ")));
            }
            if !back.is_empty() {
                log_warn(&format!("witness: {} answering again", back.join(" ")));
            }
        }
    }
    *prev = Some(Alive { names, alive });
}

/// `witness_get` reply: the effective settings, the file rows go to, its row count and the last `n` rows.
pub fn status(cfg: &Config, n: usize) -> Value {
    let w = &cfg.witness;
    let dir = cfg.witness_dir();
    let path = DailyFile::new(dir.clone(), PREFIX).path();
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines = text.lines();
    let header: Vec<String> = lines.next().map(crate::record::parse_csv_line).unwrap_or_default();
    let rows: Vec<Vec<String>> = lines.map(crate::record::parse_csv_line).collect();
    let tail = &rows[rows.len().saturating_sub(n)..];
    json!({
        "enabled": w.enabled,
        "interval_s": w.interval_s,
        "timeout_ms": w.timeout_ms,
        "dir": dir.display().to_string(),
        "hosts": w.hosts,
        "path": path.display().to_string(),
        "rows": rows.len(),
        "header": header,
        "tail": tail,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn spec(s: &str) -> HostSpec {
        HostSpec::parse(s).unwrap()
    }

    fn cfg(dir: &std::path::Path, hosts: Vec<&str>) -> Settings {
        Settings {
            enabled: true,
            interval: Duration::from_secs(1),
            timeout: Duration::from_millis(100),
            dir: dir.to_path_buf(),
            hosts: hosts.into_iter().map(spec).collect(),
        }
    }

    fn probes(values: &[Option<u32>]) -> Vec<Probe> {
        values
            .iter()
            .map(|m| Probe { ms: *m, why: if m.is_some() { None } else { Some("no answer in 100 ms".to_string()) } })
            .collect()
    }

    /// A local listener (answers), a local port nobody listens on (refused = still alive) and
    /// TEST-NET-1 (cannot answer: no route or a timeout).
    ///
    /// The refused cell is only checked off Windows: a non-blocking connect to a closed port on
    /// Windows reports the reset after about 2 s, so a 100 ms round records it as `-` there (see
    /// the module docs).
    #[tokio::test]
    async fn open_refused_and_silent_hosts() {
        let d = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open = listener.local_addr().unwrap().port();
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (up, refused) = (format!("up=127.0.0.1:{open}"), format!("closed=127.0.0.1:{closed}"));
        let s = cfg(d.path(), vec![up.as_str(), refused.as_str(), "dead=192.0.2.1:80"]);
        let mut f = DailyFile::new(s.dir.clone(), PREFIX);
        tick(&mut f, &s, &mut None, &mut BTreeSet::new(), Local::now()).await.unwrap();

        let path = d.path().join(format!("witness-{}.csv", Local::now().format("%Y-%m-%d")));
        assert_eq!(f.current(), Some(path.as_path()));
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert_eq!(lines[0], "timestamp,up,closed,dead");
        let cells = crate::record::parse_csv_line(lines[1]);
        assert_eq!(cells.len(), 4, "{cells:?}");
        assert!(chrono::DateTime::parse_from_rfc3339(&cells[0]).is_ok(), "{}", cells[0]);
        assert!(cells[0].contains('.'), "milliseconds: {}", cells[0]);
        assert!(cells[1].parse::<u32>().is_ok(), "open port not alive: {cells:?}");
        #[cfg(not(windows))]
        assert!(cells[2].parse::<u32>().is_ok(), "a refused port answered, so it is alive: {cells:?}");
        #[cfg(windows)]
        assert_eq!(cells[2], "-", "a Windows refusal takes about 2 s, longer than this round: {cells:?}");
        assert_eq!(cells[3], "-", "a host that cannot answer: {cells:?}");
    }

    #[tokio::test]
    async fn file_name_follows_the_row_date_and_the_header_is_written_once() {
        let d = tempfile::tempdir().unwrap();
        let s = cfg(d.path(), vec!["lo=127.0.0.1:1"]);
        let mut f = DailyFile::new(s.dir.clone(), PREFIX);
        let day1 = Local.with_ymd_and_hms(2026, 11, 29, 23, 59, 59).unwrap();
        let day2 = Local.with_ymd_and_hms(2026, 11, 30, 0, 0, 1).unwrap();
        tick(&mut f, &s, &mut None, &mut BTreeSet::new(), day1).await.unwrap();
        tick(&mut f, &s, &mut None, &mut BTreeSet::new(), day1 + chrono::Duration::milliseconds(500)).await.unwrap();
        tick(&mut f, &s, &mut None, &mut BTreeSet::new(), day2).await.unwrap();
        let p1 = d.path().join("witness-2026-11-29.csv");
        let p2 = d.path().join("witness-2026-11-30.csv");
        assert!(p1.exists() && p2.exists(), "{:?}", std::fs::read_dir(d.path()).unwrap().collect::<Vec<_>>());
        // header once, then one line per round
        let day1_text = std::fs::read_to_string(&p1).unwrap();
        assert_eq!(day1_text.lines().count(), 3, "{day1_text}");
        assert_eq!(day1_text.lines().filter(|l| l.starts_with("timestamp")).count(), 1);
        // a new day gets its own file, header included
        let day2_text = std::fs::read_to_string(&p2).unwrap();
        assert_eq!(day2_text.lines().count(), 2, "{day2_text}");
        assert_eq!(day2_text.lines().next(), Some("timestamp,lo"));
        assert_eq!(f.current(), Some(p2.as_path()));
    }

    #[tokio::test]
    async fn a_changed_host_list_starts_a_file_with_the_new_header() {
        let d = tempfile::tempdir().unwrap();
        let mut f = DailyFile::new(d.path().to_path_buf(), PREFIX);
        let at = Local.with_ymd_and_hms(2026, 11, 30, 1, 0, 0).unwrap();
        tick(&mut f, &cfg(d.path(), vec!["a=127.0.0.1:1"]), &mut None, &mut BTreeSet::new(), at).await.unwrap();
        tick(&mut f, &cfg(d.path(), vec!["a=127.0.0.1:1", "b=127.0.0.1:1"]), &mut None, &mut BTreeSet::new(), at).await.unwrap();
        let day = "witness-2026-11-30";
        assert_eq!(std::fs::read_to_string(d.path().join(format!("{day}.csv"))).unwrap().lines().next(), Some("timestamp,a"));
        assert_eq!(std::fs::read_to_string(d.path().join(format!("{day}-2.csv"))).unwrap().lines().next(), Some("timestamp,a,b"));
    }

    #[tokio::test]
    async fn only_changes_of_the_alive_set_are_logged() {
        let s = cfg(std::path::Path::new("/tmp"), vec!["a=1.1.1.1:1", "b=1.1.1.1:1"]);
        let mut prev = None;
        note_changes(&s, &probes(&[Some(1), Some(2)]), &mut prev);
        note_changes(&s, &probes(&[Some(1), None]), &mut prev);
        let after = prev.as_ref().unwrap();
        assert_eq!(after.alive.iter().collect::<Vec<_>>(), vec!["a"]);
        // a different host list replaces the baseline instead of reporting every host as new
        let other = cfg(std::path::Path::new("/tmp"), vec!["c=1.1.1.1:1"]);
        note_changes(&other, &probes(&[None]), &mut prev);
        assert!(prev.as_ref().unwrap().alive.is_empty());
    }

    #[test]
    fn route_hint_only_for_route_shaped_failures() {
        // On macOS a route-shaped failure may be the Local Network control, so it gets the advice;
        // anywhere else (or for a timeout / a refusal) there is nothing to say.
        let route = route_hint("HostUnreachable: No route to host (os error 65)");
        assert_eq!(route.is_some(), cfg!(target_os = "macos"));
        assert!(route_hint("no answer in 400 ms").is_none());
        assert!(route_hint("ConnectionReset").is_none());
    }

    #[test]
    fn row_cells_and_dash() {
        let at = Local.with_ymd_and_hms(2026, 11, 30, 1, 2, 3).unwrap();
        let (h, l) = row(&[spec("a=1.1.1.1:1"), spec("b=1.1.1.1:1")], &[Some(0), None], at);
        assert_eq!(h, "timestamp,a,b");
        assert!(l.starts_with("2026-11-30T01:02:03.000"), "{l}");
        assert!(l.ends_with(",0,-"), "{l}");
    }

    #[test]
    fn status_reports_the_file_and_its_rows() {
        let d = tempfile::tempdir().unwrap();
        let text = format!("[witness]\nenabled = true\nhosts = [\"a=127.0.0.1:1\"]\ndir = '{}'\n", d.path().display());
        let cfg = Config::parse(&text).unwrap();
        let day = Local::now().format("%Y-%m-%d");
        let path = d.path().join(format!("witness-{day}.csv"));
        std::fs::write(&path, "timestamp,a\n2026-11-30T01:00:00.000+09:00,1\n2026-11-30T01:00:01.000+09:00,-\n").unwrap();
        let v = status(&cfg, 1);
        assert_eq!(v["enabled"], json!(true));
        assert_eq!(v["path"], json!(path.display().to_string()));
        assert_eq!(v["rows"], json!(2));
        assert_eq!(v["header"], json!(["timestamp", "a"]));
        assert_eq!(v["tail"], json!([["2026-11-30T01:00:01.000+09:00", "-"]]));
        // no file yet: an empty report, not an error (an own empty dir: the default one may hold
        // rows of this machine)
        let none = tempfile::tempdir().unwrap();
        let empty = Config::parse(&format!("[witness]\ndir = '{}'\n", none.path().display())).unwrap();
        assert_eq!(status(&empty, 10)["rows"], json!(0));
    }
}
