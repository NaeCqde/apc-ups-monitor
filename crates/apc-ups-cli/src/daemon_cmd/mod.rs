//! `apc-ups-monitor daemon ...`: the service manager in front of `apc-ups-monitor daemon run`.
//!
//! macOS runs the daemon as a per-user LaunchAgent, Windows as a per-user Scheduled Task (see
//! [`windows`]); other Unix systems have no support yet and say so.

use apc_ups::Error;
use clap::Subcommand;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[derive(Subcommand)]
pub enum DaemonCmd {
    /// Copy this program next to the user's programs and register `daemon run` at logon
    Install,
    /// Unregister the service (logs and config stay)
    Uninstall,
    /// Load (or restart) the service
    Start,
    /// Unload the service (stops the daemon)
    Stop,
    /// Service manager state plus a ping through the socket
    Status,
    /// Show the end of the daemon log
    Logs {
        /// Number of lines
        #[arg(short, default_value_t = 50)]
        n: usize,
        /// Follow (tail -f)
        #[arg(long, short)]
        follow: bool,
    },
}

pub fn run(cmd: DaemonCmd) -> Result<(), Error> {
    #[cfg(target_os = "macos")]
    {
        macos::run(cmd)
    }
    #[cfg(windows)]
    {
        windows::run(cmd)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = cmd;
        Err(Error::Io("`daemon` manages a launchd service on macOS and a Scheduled Task on Windows; on other systems run `apc-ups-monitor daemon run` from your own supervisor (systemd) instead".into()))
    }
}
