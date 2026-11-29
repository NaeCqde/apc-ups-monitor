//! `apc-ups` command line tool.

use apc_ups::{list_devices, BeeperMode, Error, FieldValue, Snapshot, TestKind, Ups};
use clap::{Parser, Subcommand, ValueEnum};
use std::fs::OpenOptions;
use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "apc-ups", version, about = "Read and control APC USB UPS devices")]
struct Cli {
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

fn watch(interval: f64, csv: Option<String>) -> Result<(), Error> {
    let mut ups: Option<Ups> = None;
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
        let res = (|| {
            if ups.is_none() {
                ups = Some(open(false)?);
            }
            ups.as_mut().map_or(Err(Error::NoDevice), |u| u.snapshot())
        })();
        // Release the device between polls so `set`/`dump` from another process can open it.
        ups = None;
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
            let s = open(false)?.snapshot()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&s).map_err(|e| Error::Hid(e.to_string()))?);
            } else {
                print_status(&s);
            }
        }
        Cmd::Dump => {
            let mut ups = open(false)?;
            let s = ups.snapshot()?;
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
        Cmd::Watch { interval, csv } => watch(interval, csv)?,
        Cmd::Set { field, value, yes } => {
            require_yes(yes, "set")?;
            let mut ups = open(true)?;
            let back = ups.set_field(&field, value)?;
            println!("{field} = {back} (read back)");
            if (back - value).abs() > 1e-9 {
                eprintln!("warning: read-back differs from the requested value {value}");
            }
        }
        Cmd::Test { kind, yes } => {
            require_yes(yes, "test")?;
            let mut ups = open(true)?;
            ups.self_test(match kind {
                TestArg::Quick => TestKind::Quick,
                TestArg::Deep => TestKind::Deep,
            })?;
            println!("self test requested; check `apc-ups status` (last test) later");
        }
        Cmd::Beep { mode, yes } => {
            require_yes(yes, "beep")?;
            let mut ups = open(true)?;
            ups.set_beeper(match mode {
                BeepArg::On => BeeperMode::Enabled,
                BeepArg::Off => BeeperMode::Disabled,
                BeepArg::Mute => BeeperMode::Muted,
            })?;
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
