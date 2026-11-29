//! `apc-upsd` binary.

use apc_ups::Ups;
use apc_upsd::config::default_config_path;
use apc_upsd::server::{Daemon, Options};
use apc_upsd::log;
use clap::Parser;
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "apc-upsd", version, about = "Daemon that owns the APC USB UPS, serves a local socket and records state")]
struct Args {
    /// Socket path (default: $APC_UPS_SOCKET or ~/Library/Application Support/apc-ups/apc-upsd.sock)
    #[arg(long)]
    socket: Option<PathBuf>,
    /// Config file (default: $APC_UPS_CONFIG or ~/Library/Application Support/apc-ups/config.toml)
    #[arg(long)]
    config: Option<PathBuf>,
}

fn main() -> ExitCode {
    let args = Args::parse();
    let mut signals = match Signals::new([SIGTERM, SIGINT]) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("signal setup failed: {e}");
            return ExitCode::from(1);
        }
    };
    let opts = Options {
        socket: args.socket.unwrap_or_else(apc_ups::client::default_socket_path),
        config_path: args.config.unwrap_or_else(default_config_path),
        factory: Box::new(Ups::open),
    };
    let daemon = match Daemon::start(opts) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("apc-upsd: {e}");
            return ExitCode::from(1);
        }
    };
    if let Some(sig) = signals.forever().next() {
        log(&format!("signal {sig}, shutting down"));
    }
    daemon.stop();
    ExitCode::SUCCESS
}
