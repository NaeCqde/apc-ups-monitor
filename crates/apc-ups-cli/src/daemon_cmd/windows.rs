//! Windows: a per-user Scheduled Task that starts `apc-ups-monitor daemon run` at logon.
//!
//! Windows has no launchd. A logon task (`schtasks /SC ONLOGON`) is the closest equivalent, but a
//! non-elevated shell is usually not allowed to create one, so when that fails the daemon is registered
//! in the per-user `Run` key instead (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`). Both start
//! the daemon when the user logs on; neither restarts it if it crashes, and a task cannot be *run* on
//! demand without elevation either, so `start` just launches the program and `stop` asks the daemon to
//! shut down through the pipe.

use super::DaemonCmd;
use crate::common::tail_file;
use apc_ups::client::{default_socket_path, Client};
use apc_ups::Error;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Name of the scheduled task and of the `Run` value.
const TASK: &str = "apc-ups-monitor-daemon";
/// Where the daemon is copied (`%LOCALAPPDATA%\apc-ups\bin`).
fn bin_dir() -> Result<PathBuf, Error> {
    let local = std::env::var_os("LOCALAPPDATA").ok_or_else(|| err("LOCALAPPDATA is not set"))?;
    Ok(PathBuf::from(local).join("apc-ups").join("bin"))
}

/// The installed copy of this program (`daemon run` selects the daemon inside it).
fn bin_path() -> Result<PathBuf, Error> {
    Ok(bin_dir()?.join("apc-ups-monitor.exe"))
}

/// The daemon's log (the daemon appends to it itself, see `apc_upsd::log`).
fn log_path() -> Result<PathBuf, Error> {
    let local = std::env::var_os("LOCALAPPDATA").ok_or_else(|| err("LOCALAPPDATA is not set"))?;
    Ok(PathBuf::from(local).join("apc-ups").join("logs").join("apc-ups-monitor-daemon.log"))
}

fn err(m: impl Into<String>) -> Error {
    Error::Io(m.into())
}

fn run_cmd(program: &str, args: &[&str]) -> Result<std::process::Output, Error> {
    Command::new(program).args(args).output().map_err(|e| err(format!("{program}: {e}")))
}

fn task_exists() -> bool {
    run_cmd("schtasks", &["/Query", "/TN", TASK]).map(|o| o.status.success()).unwrap_or(false)
}

fn run_key_has_entry() -> bool {
    run_cmd("reg", &["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", TASK])
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Whether the daemon can be reached over the pipe.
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

/// Ask the running daemon to shut down over the pipe (its `shutdown` request), and wait a little.
fn stop_daemon() -> Result<(), Error> {
    let mut c = Client::connect(default_socket_path())?;
    let _ = c.call("shutdown", Value::Null);
    for _ in 0..40 {
        if Client::connect(default_socket_path()).is_err() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(err("the daemon is still running 10 s after the shutdown request"))
}

/// Launch the daemon now, detached: no inherited console, so a caller's pipe (ssh, a script) is not held
/// open by the daemon, and the daemon keeps running after this program exits. It logs to its own file.
fn spawn_daemon() -> Result<(), Error> {
    use std::os::windows::process::CommandExt;
    // DETACHED_PROCESS (no console) | CREATE_NEW_PROCESS_GROUP (its own Ctrl+C group)
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let bin = bin_path()?;
    if !bin.exists() {
        return Err(err(format!("{} not found; run `apc-ups-monitor daemon install`", bin.display())));
    }
    if Client::connect(default_socket_path()).is_ok() {
        println!("already running");
        return Ok(());
    }
    Command::new(&bin)
        .args(["daemon", "run"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map_err(|e| err(format!("{}: {e}", bin.display())))?;
    for _ in 0..40 {
        if Client::connect(default_socket_path()).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(err(format!("{} started but the daemon did not answer within 10 s", bin.display())))
}

fn install() -> Result<(), Error> {
    let src = std::env::current_exe().map_err(|e| err(e.to_string()))?;
    // Replace a stopped daemon's file; a running one cannot be overwritten.
    if Client::connect(default_socket_path()).is_ok() {
        println!("stopping the running daemon to replace its file");
        stop_daemon()?;
    }
    let bin = bin_path()?;
    // A daemon that has just been stopped keeps its image locked for a moment (Windows refuses to replace a
    // running executable), so the copy is retried instead of failing on the first ERROR_ACCESS_DENIED.
    let mut copied = false;
    let mut last = String::new();
    for _ in 0..20 {
        std::fs::create_dir_all(bin_dir()?).map_err(|e| err(e.to_string()))?;
        let tmp = bin.with_extension("exe.new");
        match std::fs::copy(&src, &tmp).and_then(|_| std::fs::rename(&tmp, &bin)) {
            Ok(()) => {
                copied = true;
                break;
            }
            Err(e) => {
                last = e.to_string();
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
    if !copied {
        return Err(err(format!("{}: {last}", bin.display())));
    }
    if let Some(dir) = log_path()?.parent() {
        std::fs::create_dir_all(dir).map_err(|e| err(e.to_string()))?;
    }

    let quoted = format!("\"{}\" daemon run", bin.display());
    // schtasks keeps a quoted command in <Command> and drops what follows it, so the task is registered
    // through PowerShell, which writes <Command> and <Arguments> as two fields.
    let script = format!(
        "$a = New-ScheduledTaskAction -Execute '{}' -Argument 'daemon run'; $t = New-ScheduledTaskTrigger -AtLogOn; Register-ScheduledTask -TaskName '{}' -Action $a -Trigger $t -RunLevel Limited -Force | Out-Null",
        bin.display().to_string().replace('\'', "''"),
        TASK
    );
    let o = run_cmd("powershell", &["-NoProfile", "-NonInteractive", "-Command", &script])?;
    if o.status.success() {
        println!("registered the logon task {TASK} for {}", bin.display());
    } else {
        // Not elevated: the per-user Run key needs no administrator and starts at logon as well.
        let o = run_cmd("reg", &["add", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", TASK, "/t", "REG_SZ", "/d", &quoted, "/f"])?;
        if !o.status.success() {
            return Err(err(format!(
                "could not register the daemon: the logon task failed ({}), and reg failed ({})",
                String::from_utf8_lossy(&o.stderr).trim(),
                String::from_utf8_lossy(&o.stderr).trim()
            )));
        }
        println!("registered the logon entry {TASK} for {} (no administrator rights: the task was denied)", bin.display());
    }
    // A daemon installed by an older release sits next to it under the old name; nothing runs it any more.
    let old = bin_dir()?.join("apc-ups-monitor-daemon.exe");
    if old.exists() {
        println!("note: {} is from an older release and is no longer used; delete it", old.display());
    }
    spawn_daemon()?;
    println!("{}", ping());
    Ok(())
}

fn uninstall() -> Result<(), Error> {
    if Client::connect(default_socket_path()).is_ok() {
        println!("stopping the running daemon");
        stop_daemon()?;
    }
    let mut removed = false;
    if task_exists() {
        let o = run_cmd("schtasks", &["/Delete", "/TN", TASK, "/F"])?;
        if !o.status.success() {
            return Err(err(format!("schtasks /Delete failed: {}", String::from_utf8_lossy(&o.stderr).trim())));
        }
        removed = true;
    }
    if run_key_has_entry() {
        let o = run_cmd("reg", &["delete", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", TASK, "/f"])?;
        if !o.status.success() {
            return Err(err(format!("reg delete failed: {}", String::from_utf8_lossy(&o.stderr).trim())));
        }
        removed = true;
    }
    match std::fs::remove_file(bin_path()?) {
        Ok(()) => removed = true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(err(format!("{}: {e}", bin_path()?.display()))),
    }
    println!("{} (logs and config kept)", if removed { "uninstalled" } else { "not installed" });
    Ok(())
}

fn status() -> Result<(), Error> {
    if task_exists() {
        println!("scheduled task: registered ({TASK})");
    } else if run_key_has_entry() {
        println!("logon entry: registered (HKCU Run, {TASK})");
    } else {
        println!("logon entry: not registered");
    }
    println!("program: {}{}", bin_path()?.display(), if bin_path()?.exists() { "" } else { " (missing)" });
    println!("log: {}", log_path()?.display());
    println!("{}", ping());
    Ok(())
}

pub(super) fn run(cmd: DaemonCmd) -> Result<(), Error> {
    match cmd {
        DaemonCmd::Install => install()?,
        DaemonCmd::Uninstall => uninstall()?,
        DaemonCmd::Start => {
            // A task needs elevation to be started on demand, so the program is launched directly; the
            // registration only matters at the next logon.
            spawn_daemon()?;
            println!("started");
        }
        DaemonCmd::Stop => {
            if Client::connect(default_socket_path()).is_ok() {
                stop_daemon()?;
                println!("stopped");
            } else {
                println!("not running");
            }
        }
        DaemonCmd::Status => status()?,
        DaemonCmd::Logs { n, follow } => {
            let p = log_path()?;
            if !Path::new(&p).exists() {
                return Err(err(format!("{} does not exist yet", p.display())));
            }
            tail_file(&p, n, follow)?;
        }
    }
    Ok(())
}
