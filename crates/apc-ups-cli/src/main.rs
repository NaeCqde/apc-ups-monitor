//! `apc-ups` command line tool.

mod daemon_cmd;
mod launchd;

use apc_ups::client::{default_socket_path, Client};
use apc_ups::{list_devices, BeeperMode, Error, FieldValue, Snapshot, TestKind, Ups};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{json, Value};
use std::fs::OpenOptions;
use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "apc-ups", version, about = "Read and control APC USB UPS devices")]
struct Cli {
    /// Talk to the USB device directly instead of through `apc-upsd` (the device is exclusive: stop the daemon first)
    #[arg(long, global = true)]
    direct: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List attached APC devices
    List,
    /// Show the main values
    Status {
        /// Print the full snapshot as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show every field (raw and decoded)
    Dump,
    /// Poll continuously, one line per poll
    Watch {
        /// Seconds between polls
        #[arg(long, default_value_t = 1.0)]
        interval: f64,
        /// Also append to this CSV file
        #[arg(long)]
        csv: Option<String>,
    },
    /// Show or change what the daemon records
    Record {
        #[command(subcommand)]
        action: RecordCmd,
    },
    /// Show or change the daemon's configuration while it runs
    Config {
        #[command(subcommand)]
        action: ConfigCmd,
    },
    /// Install and control the launchd service for `apc-upsd`
    Daemon {
        #[command(subcommand)]
        action: daemon_cmd::DaemonCmd,
    },
    /// Print events (status changes) seen by the daemon
    Events {
        /// Keep running and print new events as they happen
        #[arg(long, short)]
        follow: bool,
        /// How many past events to show first
        #[arg(long, short, default_value_t = 20)]
        n: usize,
    },
    /// Set a settable field (WRITES to the UPS)
    Set {
        /// Field name, see `dump` (writable column)
        field: String,
        /// Value in display units (e.g. volts, seconds)
        value: f64,
        /// Confirm the write
        #[arg(long)]
        yes: bool,
    },
    /// Start a battery self test (WRITES to the UPS)
    Test {
        /// quick or deep
        kind: TestArg,
        /// Confirm the write
        #[arg(long)]
        yes: bool,
    },
    /// Change the beeper (WRITES to the UPS)
    Beep {
        /// on, off or mute
        mode: BeepArg,
        /// Confirm the write
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Show the whole config, or one key (e.g. record.mode)
    Get {
        /// Dotted key
        key: Option<String>,
    },
    /// Set a key (applied now and saved); value is a JSON scalar, else a string
    Set {
        /// Dotted key, e.g. daemon.rotate_max_mb
        key: String,
        /// Value: 5, 0.5, true, "text" or bare text
        value: String,
    },
    /// Put one key (or everything) back to the default
    Reset {
        /// Dotted key
        key: Option<String>,
    },
    /// Re-read config.toml and apply it (same as SIGHUP)
    Reload,
    /// Print the config file path
    Path,
    /// List all keys with type, range, default and whether they apply live
    List,
}

#[derive(Subcommand)]
enum RecordCmd {
    /// Show the current recording config
    Get,
    /// Change it (applies immediately and is saved to config.toml)
    Set {
        /// interval, event, both or off
        #[arg(long)]
        mode: Option<String>,
        /// Seconds between interval rows
        #[arg(long)]
        interval: Option<f64>,
        /// Poll period for event detection (ms)
        #[arg(long)]
        event_poll_ms: Option<u64>,
        /// Records CSV path
        #[arg(long)]
        path: Option<String>,
        /// Input voltage change that counts as an event (V)
        #[arg(long)]
        voltage_delta: Option<f64>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum TestArg {
    Quick,
    Deep,
}

#[derive(Clone, Copy, ValueEnum)]
enum BeepArg {
    On,
    Off,
    Mute,
}

fn fmt_value(f: &FieldValue) -> String {
    let mut s = if f.unit.is_empty() { format!("{}", f.value) } else { format!("{} {}", f.value, f.unit) };
    if let Some(t) = &f.text {
        s = format!("{t} ({s})");
    }
    s
}

fn open(write: bool) -> Result<Ups, Error> {
    // The device is opened exclusively (macOS); another process (e.g. `watch`) may hold it for a moment.
    let mut tries = 0;
    let mut ups = loop {
        match Ups::open() {
            Ok(u) => break u,
            Err(e) if tries < 40 && e.to_string().contains("exclusive access") => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(e),
        }
    };
    ups.set_allow_write(write);
    Ok(ups)
}

fn connect() -> Result<Client, Error> {
    Client::connect_default().map_err(|e| {
        Error::Io(format!(
            "cannot reach apc-upsd at {} ({e}). Start it with `apc-ups daemon install` (or `apc-ups daemon start`), or use --direct",
            default_socket_path().display()
        ))
    })
}

/// Snapshot from the daemon or, with `direct`, from the device.
fn get_snapshot(direct: bool) -> Result<Snapshot, Error> {
    if direct {
        return open(false)?.snapshot();
    }
    let v = connect()?.call("snapshot", Value::Null)?;
    serde_json::from_value(v).map_err(|e| Error::Io(format!("bad snapshot from daemon: {e}")))
}

fn print_status(s: &Snapshot) {
    let line = |label: &str, name: &str| {
        if let Some(f) = s.get(name) {
            println!("  {label:<22} {}", fmt_value(f));
        }
    };
    println!("Device");
    line("product", "device.product");
    line("manufacturer", "device.manufacturer");
    line("serial", "device.serial");
    line("manufacture date", "battery.manufacture_date");
    println!("Battery");
    line("charge %", "battery.charge_pct");
    line("runtime", "battery.runtime");
    line("voltage", "battery.voltage");
    line("nominal voltage", "battery.voltage_nominal");
    println!("Input / output");
    line("input voltage", "input.voltage");
    line("transfer low", "input.transfer_low");
    line("transfer high", "input.transfer_high");
    line("sensitivity (raw)", "input.sensitivity");
    line("load %", "ups.load_pct");
    line("nominal power", "ups.power_nominal");
    println!("Settings / test");
    line("beeper", "ups.beeper");
    line("delay shutdown", "ups.delay_shutdown");
    line("last test", "test.result");
    println!("Status flags");
    let on: Vec<&str> = s
        .fields
        .iter()
        .filter(|f| f.name.starts_with("status.") && !f.name.contains('@') && f.raw == 1)
        .map(|f| &f.name[7..])
        .collect();
    println!("  {}", if on.is_empty() { "(none set)".to_string() } else { on.join(", ") });
}

fn short_line(s: &Snapshot) -> String {
    let g = |n: &str| s.get(n).map_or_else(|| "?".to_string(), |f| format!("{}", f.value));
    let ac = s.get("status.ac_present").is_some_and(|f| f.raw == 1);
    let dis = s.get("status.discharging").is_some_and(|f| f.raw == 1);
    let chg = s.get("status.charging").is_some_and(|f| f.raw == 1);
    format!(
        "charge={}% runtime={}s load={}% in={}V batt={}V state={}",
        g("battery.charge_pct"),
        g("battery.runtime"),
        g("ups.load_pct"),
        g("input.voltage"),
        g("battery.voltage"),
        match (ac, dis, chg) {
            (_, true, _) => "on-battery",
            (true, _, true) => "charging",
            (true, _, _) => "online",
            _ => "no-ac",
        }
    )
}

fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn watch(direct: bool, interval: f64, csv: Option<String>) -> Result<(), Error> {
    let mut ups: Option<Ups> = None;
    let mut client: Option<Client> = None;
    let mut header_written = false;
    let mut file = match &csv {
        Some(p) => {
            let existed = std::fs::metadata(p).map(|m| m.len() > 0).unwrap_or(false);
            header_written = existed;
            Some(OpenOptions::new().create(true).append(true).open(p).map_err(|e| Error::InvalidArgument(format!("{p}: {e}")))?)
        }
        None => None,
    };
    loop {
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let res = if direct {
            let r = (|| {
                if ups.is_none() {
                    ups = Some(open(false)?);
                }
                ups.as_mut().map_or(Err(Error::NoDevice), |u| u.snapshot())
            })();
            // Release the device between polls so `set`/`dump` from another process can open it.
            ups = None;
            r
        } else {
            let r = (|| {
                if client.is_none() {
                    client = Some(connect()?);
                }
                let v = client.as_mut().ok_or(Error::NoDevice)?.call("snapshot", Value::Null)?;
                serde_json::from_value::<Snapshot>(v).map_err(|e| Error::Io(e.to_string()))
            })();
            if r.is_err() {
                client = None;
            }
            r
        };
        match res {
            Ok(s) => {
                println!("{now} {}", short_line(&s));
                if let Some(f) = file.as_mut() {
                    if !header_written {
                        let names: Vec<String> = s.fields.iter().map(|f| csv_escape(&f.name)).collect();
                        let _ = writeln!(f, "timestamp,{}", names.join(","));
                        header_written = true;
                    }
                    let vals: Vec<String> = s.fields.iter().map(|f| format!("{}", f.value)).collect();
                    let _ = writeln!(f, "{now},{}", vals.join(","));
                    let _ = f.flush();
                }
            }
            Err(e) => {
                eprintln!("{now} {e} (retrying)");
                ups = None;
            }
        }
        std::thread::sleep(Duration::from_secs_f64(interval.max(0.1)));
    }
}

fn require_yes(yes: bool, what: &str) -> Result<(), Error> {
    if yes {
        Ok(())
    } else {
        Err(Error::InvalidArgument(format!("{what} writes to the UPS; add --yes to confirm")))
    }
}

fn record(action: RecordCmd) -> Result<(), Error> {
    let mut c = connect()?;
    let v = match action {
        RecordCmd::Get => c.call("record_get", Value::Null)?,
        RecordCmd::Set { mode, interval, event_poll_ms, path, voltage_delta } => {
            let mut a = serde_json::Map::new();
            if let Some(m) = mode {
                a.insert("mode".into(), json!(m));
            }
            if let Some(i) = interval {
                a.insert("interval_s".into(), json!(i));
            }
            if let Some(p) = event_poll_ms {
                a.insert("event_poll_ms".into(), json!(p));
            }
            if let Some(p) = path {
                a.insert("path".into(), json!(p));
            }
            if let Some(v) = voltage_delta {
                a.insert("voltage_delta_v".into(), json!(v));
            }
            if a.is_empty() {
                return Err(Error::InvalidArgument("nothing to change; give --mode, --interval, --event-poll-ms, --path or --voltage-delta".into()));
            }
            c.call("record_set", Value::Object(a))?
        }
    };
    if let Some(o) = v.as_object() {
        for (k, v) in o {
            println!("{k:<16} {}", v.as_str().map_or_else(|| v.to_string(), String::from));
        }
    }
    Ok(())
}

/// Parse a command line value as a JSON scalar, falling back to a string.
fn parse_value(s: &str) -> Value {
    match serde_json::from_str::<Value>(s) {
        Ok(v) if !v.is_array() && !v.is_object() => v,
        _ => Value::String(s.to_string()),
    }
}

fn show(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), String::from)
}

fn print_changes(v: &Value) {
    let list = v["changed"].as_array().map(Vec::as_slice).unwrap_or_default();
    if list.is_empty() {
        println!("no changes");
    }
    for c in list {
        print_change(c);
    }
}

fn print_change(c: &Value) {
    let note = if c["restart_required"] == json!(true) { "  (saved; restart required)" } else { "" };
    println!("{}: {} -> {}{note}", show(&c["key"]), show(&c["old"]), show(&c["new"]));
}

fn config(action: ConfigCmd) -> Result<(), Error> {
    if let ConfigCmd::Path = action {
        let p = match connect().and_then(|mut c| c.call("config_get", Value::Null)) {
            Ok(v) if v["config_path"].is_string() => show(&v["config_path"]),
            _ => std::env::var("APC_UPS_CONFIG")
                .ok()
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| format!("{}/Library/Application Support/apc-ups/config.toml", std::env::var("HOME").unwrap_or_default())),
        };
        println!("{p}");
        return Ok(());
    }
    let mut c = connect()?;
    match action {
        ConfigCmd::Path => {}
        ConfigCmd::Get { key: Some(k) } => println!("{}", show(&c.call("config_get", json!({"key": k}))?["value"])),
        ConfigCmd::Get { key: None } => {
            let v = c.call("config_get", Value::Null)?;
            println!("# {}", show(&v["config_path"]));
            for sec in ["record", "daemon"] {
                println!("[{sec}]");
                for (k, x) in v[sec].as_object().into_iter().flatten() {
                    println!("{k:<16} = {}", x);
                }
            }
            println!("# restart required for: {}", v["restart_required_keys"].as_array().map_or(String::new(), |a| a.iter().map(show).collect::<Vec<_>>().join(", ")));
        }
        ConfigCmd::Set { key, value } => print_change(&c.call("config_set", json!({"key": key, "value": parse_value(&value)}))?),
        ConfigCmd::Reset { key } => {
            let v = c.call("config_reset", json!({"key": key}))?;
            if v["key"].is_string() {
                print_change(&v);
            } else {
                print_changes(&v);
            }
        }
        ConfigCmd::Reload => print_changes(&c.call("config_reload", Value::Null)?),
        ConfigCmd::List => {
            println!("{:<24} {:<8} {:<26} {:<30} {:<5} about", "key", "type", "range", "default", "live");
            for k in c.call("config_get", Value::Null)?["keys"].as_array().into_iter().flatten() {
                let live = if k["live"] == json!(true) { "yes" } else { "no" };
                println!("{:<24} {:<8} {:<26} {:<30} {:<5} {}", show(&k["key"]), show(&k["type"]), show(&k["range"]), k["default"], live, show(&k["about"]));
            }
        }
    }
    Ok(())
}

fn print_event(e: &Value) {
    let s = |k: &str| e[k].as_str().unwrap_or("").to_string();
    println!("{} {} {} -> {}", s("ts"), s("name"), s("old"), s("new"));
}

fn events(follow: bool, n: usize) -> Result<(), Error> {
    let mut c = connect()?;
    let tail = c.call("log_tail", json!({"n": n, "which": "events"}));
    match tail {
        Ok(t) => {
            for r in t["rows"].as_array().into_iter().flatten() {
                let g = |i: usize| r[i].as_str().unwrap_or("");
                println!("{} {} {} -> {}", g(0), g(1), g(2), g(3));
            }
        }
        Err(Error::Remote { .. }) if follow => {} // no events.csv yet
        Err(e) => return Err(e),
    }
    if follow {
        let mut sub = connect()?;
        sub.call("subscribe", json!({"events": true}))?;
        while let Some(m) = sub.next_message()? {
            print_event(&m["event"]);
        }
    }
    Ok(())
}

fn run(cli: Cli) -> Result<(), Error> {
    match cli.cmd {
        Cmd::List => {
            let devs = list_devices()?;
            if devs.is_empty() {
                return Err(Error::NoDevice);
            }
            for d in devs {
                println!("{:04x}:{:04x} {} [{}]", d.vendor_id, d.product_id, d.product.unwrap_or_default(), d.path);
            }
        }
        Cmd::Status { json } => {
            let s = get_snapshot(cli.direct)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&s).map_err(|e| Error::Hid(e.to_string()))?);
            } else {
                print_status(&s);
            }
        }
        Cmd::Dump => {
            let s = get_snapshot(cli.direct)?;
            println!("{:<40} {:>4} {:>6} {:>6} {:>12}  {:<3} decoded", "name", "rpt", "page", "usage", "raw", "rw");
            for f in &s.fields {
                println!(
                    "{:<40} {:02x} {:>6x} {:>6x} {:>12}  {:<3} {}",
                    f.name,
                    f.report_id,
                    f.usage_page,
                    f.usage,
                    f.raw,
                    if f.writable { "rw" } else { "ro" },
                    fmt_value(f)
                );
            }
        }
        Cmd::Watch { interval, csv } => watch(cli.direct, interval, csv)?,
        Cmd::Record { action } => record(action)?,
        Cmd::Config { action } => config(action)?,
        Cmd::Daemon { action } => daemon_cmd::run(action)?,
        Cmd::Events { follow, n } => events(follow, n)?,
        Cmd::Set { field, value, yes } => {
            require_yes(yes, "set")?;
            let back = if cli.direct {
                open(true)?.set_field(&field, value)?
            } else {
                connect()?.call("set", json!({"name": field, "value": value}))?["readback"].as_f64().unwrap_or(f64::NAN)
            };
            println!("{field} = {back} (read back)");
            if (back - value).abs() > 1e-9 {
                eprintln!("warning: read-back differs from the requested value {value}");
            }
        }
        Cmd::Test { kind, yes } => {
            require_yes(yes, "test")?;
            if cli.direct {
                open(true)?.self_test(match kind {
                    TestArg::Quick => TestKind::Quick,
                    TestArg::Deep => TestKind::Deep,
                })?;
            } else {
                connect()?.call("self_test", json!({"deep": matches!(kind, TestArg::Deep)}))?;
            }
            println!("self test requested; check `apc-ups status` (last test) later");
        }
        Cmd::Beep { mode, yes } => {
            require_yes(yes, "beep")?;
            if cli.direct {
                open(true)?.set_beeper(match mode {
                    BeepArg::On => BeeperMode::Enabled,
                    BeepArg::Off => BeeperMode::Disabled,
                    BeepArg::Mute => BeeperMode::Muted,
                })?;
            } else {
                connect()?.call("beep", json!({"mode": match mode { BeepArg::On => "on", BeepArg::Off => "off", BeepArg::Mute => "mute" }}))?;
            }
            println!("beeper updated");
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_parse_as_json_scalar_or_string() {
        assert_eq!(parse_value("5"), json!(5));
        assert_eq!(parse_value("0.5"), json!(0.5));
        assert_eq!(parse_value("true"), json!(true));
        assert_eq!(parse_value("\"x\""), json!("x"));
        assert_eq!(parse_value("interval"), json!("interval"));
        assert_eq!(parse_value("[1]"), json!("[1]"));
        assert_eq!(parse_value("~/a b"), json!("~/a b"));
    }
}
