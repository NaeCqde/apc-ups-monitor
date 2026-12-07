//! `apc-ups-monitor` command line tool.

mod commands;
mod common;
mod daemon_cmd;
#[cfg(target_os = "macos")]
mod launchd;

use apc_ups::Error;
use clap::{Parser, Subcommand, ValueEnum};
use commands::{config, dump, events, list, record, set_cmd, status, watch, witness};
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "apc-ups-monitor", version, about = "Read and control APC USB UPS devices")]
struct Cli {
    /// Talk to the USB device directly instead of through the daemon (the device is exclusive: stop the daemon first)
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
    /// Install and control the service (launchd on macOS, a logon task on Windows) that runs `daemon run`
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
    /// Show the host probe setup and today's rows (the `[witness]` feature)
    Witness {
        /// How many rows to print
        #[arg(long, default_value_t = 10)]
        tail: usize,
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
        /// Dotted key, e.g. daemon.reconnect_s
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
        /// Folder for records/ and events/ (one CSV per local date)
        #[arg(long)]
        dir: Option<String>,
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

fn run(cli: Cli) -> Result<(), Error> {
    let direct = cli.direct;
    match cli.cmd {
        Cmd::List => list::run(),
        Cmd::Status { json } => status::run(direct, json),
        Cmd::Dump => dump::run(direct),
        Cmd::Watch { interval, csv } => watch::run(direct, interval, csv),
        Cmd::Record { action } => record::run(action),
        Cmd::Config { action } => config::run(action),
        Cmd::Daemon { action } => daemon_cmd::run(action),
        Cmd::Events { follow, n } => events::run(follow, n),
        Cmd::Witness { tail } => witness::run(tail),
        Cmd::Set { field, value, yes } => set_cmd::set(direct, field, value, yes),
        Cmd::Test { kind, yes } => set_cmd::test(direct, kind, yes),
        Cmd::Beep { mode, yes } => set_cmd::beep(direct, mode, yes),
    }
}

/// `apc-ups-monitor daemon run [...]` is the resident mode of this same binary, started by the OS service.
/// It is taken before clap runs, so the daemon parses its own options and everything else stays here.
fn run_daemon() -> Option<ExitCode> {
    let mut args = std::env::args_os();
    let argv0 = args.next().unwrap_or_else(|| std::ffi::OsString::from("apc-ups-monitor"));
    let rest: Vec<std::ffi::OsString> = args.collect();
    let is = |i: usize, s: &str| rest.get(i).and_then(|a| a.to_str()) == Some(s);
    if !(is(0, "daemon") && is(1, "run")) {
        return None;
    }
    Some(apc_upsd::cli::run_from(std::iter::once(argv0).chain(rest.into_iter().skip(2))))
}

fn main() -> ExitCode {
    if let Some(code) = run_daemon() {
        return code;
    }
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
    }
}
