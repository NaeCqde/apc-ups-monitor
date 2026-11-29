//! `apc-ups daemon ...`: macOS launchd management of `apc-upsd`.

use crate::launchd::{plist, LABEL};
use apc_ups::client::{default_socket_path, Client};
use apc_ups::Error;
use clap::Subcommand;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

#[derive(Subcommand)]
pub enum DaemonCmd {
    /// Copy apc-upsd to ~/.local/bin, write the LaunchAgent and load it
    Install,
    /// Unload the LaunchAgent and remove the plist (logs and config stay)
    Uninstall,
    /// Load (or restart) the LaunchAgent
    Start,
    /// Unload the LaunchAgent (stops the daemon; KeepAlive does not respawn it)
    Stop,
    /// launchd state plus a ping through the socket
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

fn err(m: impl Into<String>) -> Error {
    Error::Io(m.into())
}

fn home() -> Result<PathBuf, Error> {
    std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| err("HOME is not set"))
}

fn plist_path() -> Result<PathBuf, Error> {
    Ok(home()?.join(format!("Library/LaunchAgents/{LABEL}.plist")))
}

fn log_path() -> Result<PathBuf, Error> {
    Ok(home()?.join("Library/Logs/apc-ups/apc-upsd.log"))
}

fn bin_path() -> Result<PathBuf, Error> {
    Ok(home()?.join(".local/bin/apc-upsd"))
}

fn domain() -> Result<String, Error> {
    let out = Command::new("id").arg("-u").output().map_err(|e| err(format!("id -u: {e}")))?;
    Ok(format!("gui/{}", String::from_utf8_lossy(&out.stdout).trim()))
}

fn launchctl(args: &[&str]) -> Result<std::process::Output, Error> {
    Command::new("launchctl").args(args).output().map_err(|e| err(format!("launchctl: {e}")))
}

fn loaded() -> Result<bool, Error> {
    Ok(launchctl(&["print", &format!("{}/{LABEL}", domain()?)])?.status.success())
}

fn bootout() -> Result<(), Error> {
    if loaded()? {
        let o = launchctl(&["bootout", &format!("{}/{LABEL}", domain()?)])?;
        if !o.status.success() {
            return Err(err(format!("launchctl bootout failed: {}", String::from_utf8_lossy(&o.stderr).trim())));
        }
    }
    Ok(())
}

fn bootstrap() -> Result<(), Error> {
    let pl = plist_path()?;
    if !pl.exists() {
        return Err(err("not installed; run `apc-ups daemon install`"));
    }
    let o = launchctl(&["bootstrap", &domain()?, &pl.to_string_lossy()])?;
    if o.status.success() {
        Ok(())
    } else {
        Err(err(format!("launchctl bootstrap failed: {}", String::from_utf8_lossy(&o.stderr).trim())))
    }
}

fn sign(bin: &std::path::Path) -> Result<(), Error> {
    let ids = Command::new("security").args(["find-identity", "-p", "codesigning"]).output();
    let have = ids.map(|o| String::from_utf8_lossy(&o.stdout).contains("gh-updater local signing")).unwrap_or(false);
    if !have {
        println!("note: no \"gh-updater local signing\" identity found; the binary is left unsigned (never ad-hoc signed)");
        return Ok(());
    }
    let o = Command::new("codesign")
        .args(["--force", "--sign", "gh-updater local signing", "--identifier", LABEL])
        .arg(bin)
        .output()
        .map_err(|e| err(format!("codesign: {e}")))?;
    if o.status.success() {
        println!("signed {}", bin.display());
        Ok(())
    } else {
        Err(err(format!("codesign failed: {}", String::from_utf8_lossy(&o.stderr).trim())))
    }
}

fn install() -> Result<(), Error> {
    let exe = std::env::current_exe().map_err(|e| err(e.to_string()))?;
    let src = exe.with_file_name("apc-upsd");
    if !src.exists() {
        return Err(err(format!("{} not found; build it with `cargo build --release`", src.display())));
    }
    let bin = bin_path()?;
    let dir = bin.parent().ok_or_else(|| err("bad path"))?;
    std::fs::create_dir_all(dir).map_err(|e| err(format!("{}: {e}", dir.display())))?;
    bootout()?; // the running binary cannot be replaced safely
    // Copy to a temp name and rename so a running copy is never half-written.
    let tmp = bin.with_extension("new");
    std::fs::copy(&src, &tmp).map_err(|e| err(format!("copy to {}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, &bin).map_err(|e| err(e.to_string()))?;
    sign(&bin)?;
    let log = log_path()?;
    std::fs::create_dir_all(log.parent().ok_or_else(|| err("bad path"))?).map_err(|e| err(e.to_string()))?;
    let pl = plist_path()?;
    std::fs::create_dir_all(pl.parent().ok_or_else(|| err("bad path"))?).map_err(|e| err(e.to_string()))?;
    std::fs::write(&pl, plist(&bin.to_string_lossy(), &log.to_string_lossy())).map_err(|e| err(format!("{}: {e}", pl.display())))?;
    bootstrap()?;
    println!("installed {} and loaded {LABEL}", bin.display());
    Ok(())
}

fn ping() -> String {
    match Client::connect(default_socket_path()).and_then(|mut c| c.call("ping", Value::Null)) {
        Ok(v) => format!(
            "ping ok: version {} uptime {:.0}s device_connected {}",
            v["version"].as_str().unwrap_or("?"),
            v["uptime_s"].as_f64().unwrap_or(0.0),
            v["device_connected"]
        ),
        Err(e) => format!("ping failed: {e}"),
    }
}

pub fn run(cmd: DaemonCmd) -> Result<(), Error> {
    match cmd {
        DaemonCmd::Install => install()?,
        DaemonCmd::Uninstall => {
            bootout()?;
            let pl = plist_path()?;
            match std::fs::remove_file(&pl) {
                Ok(()) => println!("removed {} (logs and config kept)", pl.display()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => println!("not installed"),
                Err(e) => return Err(err(format!("{}: {e}", pl.display()))),
            }
        }
        DaemonCmd::Start => {
            if loaded()? {
                let o = launchctl(&["kickstart", "-k", &format!("{}/{LABEL}", domain()?)])?;
                if !o.status.success() {
                    return Err(err(format!("kickstart failed: {}", String::from_utf8_lossy(&o.stderr).trim())));
                }
            } else {
                bootstrap()?;
            }
            println!("started");
        }
        DaemonCmd::Stop => {
            bootout()?;
            println!("stopped (unloaded)");
        }
        DaemonCmd::Status => {
            let o = launchctl(&["print", &format!("{}/{LABEL}", domain()?)])?;
            if o.status.success() {
                let t = String::from_utf8_lossy(&o.stdout);
                let pick = |k: &str| t.lines().map(str::trim).find(|l| l.starts_with(k)).unwrap_or("").to_string();
                println!("launchd: loaded");
                for k in ["state =", "pid =", "runs =", "last exit code ="] {
                    let l = pick(k);
                    if !l.is_empty() {
                        println!("  {l}");
                    }
                }
            } else {
                println!("launchd: not loaded");
            }
            println!("{}", ping());
        }
        DaemonCmd::Logs { n, follow } => {
            let p = log_path()?;
            let mut c = Command::new("tail");
            c.arg("-n").arg(n.to_string());
            if follow {
                c.arg("-f");
            }
            c.arg(&p);
            c.status().map_err(|e| err(format!("tail: {e}")))?;
        }
    }
    Ok(())
}
