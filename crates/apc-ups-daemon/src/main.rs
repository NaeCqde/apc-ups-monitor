//! `apc-ups-monitor-daemon` binary.

use apc_ups::Ups;
use apc_upsd::config::{default_config_path, expand_tilde, Config};
use apc_upsd::server::{Daemon, Options};
use apc_upsd::log;
use clap::Parser;
use std::path::PathBuf;
use std::process::ExitCode;
use tokio::signal::unix::{signal, SignalKind};

#[derive(Parser)]
#[command(name = "apc-ups-monitor-daemon", version, about = "Daemon that owns the APC USB UPS, serves a local socket and records state")]
struct Args {
    /// Socket path (default: $APC_UPS_SOCKET or ~/Library/Application Support/apc-ups/apc-ups-monitor-daemon.sock)
    #[arg(long)]
    socket: Option<PathBuf>,
    /// Config file (default: $APC_UPS_CONFIG or ~/Library/Application Support/apc-ups/config.toml)
    #[arg(long)]
    config: Option<PathBuf>,
}

/// One thread is enough: the runtime only serves a few local socket clients and signals;
/// all blocking HID work is on the dedicated device thread.
#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = Args::parse();
    let (mut term, mut int, mut hup) = match (signal(SignalKind::terminate()), signal(SignalKind::interrupt()), signal(SignalKind::hangup())) {
        (Ok(a), Ok(b), Ok(c)) => (a, b, c),
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
            eprintln!("signal setup failed: {e}");
            return ExitCode::from(1);
        }
    };
    let config_path = args.config.unwrap_or_else(default_config_path);
    // Socket: --socket, then $APC_UPS_SOCKET, then daemon.socket from the config file, then the default.
    let from_cfg = Config::load(&config_path).ok().map(|c| c.daemon.socket).filter(|s| !s.is_empty()).map(|s| expand_tilde(&s));
    let from_env = std::env::var_os("APC_UPS_SOCKET").filter(|p| !p.is_empty()).map(PathBuf::from);
    let opts = Options {
        socket: args.socket.or(from_env).or(from_cfg).unwrap_or_else(apc_ups::client::default_socket_path),
        config_path,
        factory: Box::new(Ups::open),
        writer_capacity: 0,
    };
    let daemon = match Daemon::start(opts).await {
        Ok(d) => d,
        Err(e) => {
            eprintln!("apc-ups-monitor-daemon: {e}");
            return ExitCode::from(1);
        }
    };
    loop {
        let sig = tokio::select! {
            _ = term.recv() => 15,
            _ = int.recv() => 2,
            _ = hup.recv() => 1,
        };
        if sig == 1 {
            match daemon.reload().await {
                Ok(_) => log("SIGHUP: config reloaded"),
                Err(e) => log(&format!("SIGHUP: reload failed: {}", e.message)),
            }
            continue;
        }
        log(&format!("signal {sig}, shutting down"));
        break;
    }
    daemon.stop().await;
    ExitCode::SUCCESS
}
