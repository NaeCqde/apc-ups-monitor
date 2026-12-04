//! Daemon entry point, reached with `apc-ups-monitor daemon run`.

use apc_ups::Ups;
use clap::{CommandFactory, FromArgMatches, Parser};
use std::path::PathBuf;
use std::process::ExitCode;

use crate::config::{default_config_path, expand_tilde, Config};
use crate::log;
use crate::server::{Daemon, Options};

/// Why the main loop woke up.
enum Wake {
    /// A signal asked for a shutdown (the number is only used in the log).
    Stop(i32),
    /// Reload the config file (SIGHUP; on Windows the `config reload` request instead).
    #[cfg_attr(windows, allow(dead_code))]
    Reload,
}

/// The signals of this platform.
#[cfg(unix)]
struct Signals {
    term: tokio::signal::unix::Signal,
    int: tokio::signal::unix::Signal,
    hup: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl Signals {
    fn new() -> std::io::Result<Self> {
        use tokio::signal::unix::{signal, SignalKind};
        Ok(Self { term: signal(SignalKind::terminate())?, int: signal(SignalKind::interrupt())?, hup: signal(SignalKind::hangup())? })
    }

    async fn next(&mut self) -> Wake {
        tokio::select! {
            _ = self.term.recv() => Wake::Stop(15),
            _ = self.int.recv() => Wake::Stop(2),
            _ = self.hup.recv() => Wake::Reload,
        }
    }
}

/// Windows has no SIGHUP and no SIGTERM: Ctrl+C (or `daemon stop`) is the shutdown, and the config is
/// reloaded with `apc-ups-monitor config reload`.
#[cfg(windows)]
struct Signals;

#[cfg(windows)]
impl Signals {
    fn new() -> std::io::Result<Self> {
        Ok(Self)
    }

    async fn next(&mut self) -> Wake {
        let _ = tokio::signal::ctrl_c().await;
        Wake::Stop(2)
    }
}

#[derive(Parser)]
#[command(name = "apc-ups-monitor daemon run", version, about = "Daemon that owns the APC USB UPS, serves a local socket and records state")]
struct Args {
    /// Endpoint of the daemon (default: $APC_UPS_SOCKET, else the socket path of the platform)
    #[arg(long)]
    socket: Option<PathBuf>,
    /// Config file (default: $APC_UPS_CONFIG or ~/Library/Application Support/apc-ups/config.toml)
    #[arg(long)]
    config: Option<PathBuf>,
}

/// Run the daemon. One thread is enough: the runtime only serves a few local clients and signals;
/// all blocking HID work is on the dedicated device thread.
pub fn run_from<I: IntoIterator<Item = std::ffi::OsString>>(cli: I) -> ExitCode {
    let matches = Args::command().bin_name("apc-ups-monitor daemon run").get_matches_from(cli);
    let args = match Args::from_arg_matches(&matches) {
        Ok(args) => args,
        Err(e) => e.exit(),
    };
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("apc-ups-monitor daemon run: no runtime: {e}");
            return ExitCode::from(1);
        }
    };
    runtime.block_on(run(args))
}

async fn run(args: Args) -> ExitCode {
    let mut signals = match Signals::new() {
        Ok(s) => s,
        Err(e) => {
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
            eprintln!("apc-ups-monitor daemon run: {e}");
            return ExitCode::from(1);
        }
    };
    let mut requested = daemon.stop_requested();
    loop {
        let wake = tokio::select! {
            w = signals.next() => w,
            _ = requested.changed() => Wake::Stop(0),
        };
        match wake {
            Wake::Reload => {
                match daemon.reload().await {
                    Ok(_) => log("SIGHUP: config reloaded"),
                    Err(e) => log(&format!("SIGHUP: reload failed: {}", e.message)),
                }
            }
            Wake::Stop(sig) => {
                log(&format!("signal {sig}, shutting down"));
                break;
            }
        }
    }
    daemon.stop().await;
    ExitCode::SUCCESS
}
