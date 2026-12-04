//! LaunchAgent plist generation.

/// launchd label.
pub const LABEL: &str = "quest.nae.apc-ups-monitor-daemon";

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The LaunchAgent plist text.
///
/// The arguments after the program select the daemon mode of the same binary (`daemon run`).
///
/// `ProcessType` is `Interactive`: measured 2026-12-03, with `Background` the HID reads of a loaded machine were
/// starved (feature reads of 330-900 ms, loop late 2.5 s, 42 of 75 expected rows recorded); with `Interactive` the
/// same load recorded all 75 rows and nothing was slow. The UPS poll needs to keep its pace, so it must not be
/// treated as background work.
pub fn plist(binary: &str, log_path: &str) -> String {
    let (b, l) = (xml_escape(binary), xml_escape(log_path));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{b}</string>
		<string>daemon</string>
		<string>run</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<true/>
	<key>ThrottleInterval</key>
	<integer>5</integer>
	<key>StandardOutPath</key>
	<string>{l}</string>
	<key>StandardErrorPath</key>
	<string>{l}</string>
	<key>ProcessType</key>
	<string>Interactive</string>
</dict>
</plist>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_has_required_keys() {
        let p = plist("/Users/x/.local/bin/apc-ups-monitor-daemon", "/Users/x/Library/Logs/apc-ups/apc-ups-monitor-daemon.log");
        for needle in [
            "<string>quest.nae.apc-ups-monitor-daemon</string>",
            "<key>RunAtLoad</key>\n\t<true/>",
            "<key>KeepAlive</key>\n\t<true/>",
            "<key>ThrottleInterval</key>\n\t<integer>5</integer>",
            "<key>StandardOutPath</key>\n\t<string>/Users/x/Library/Logs/apc-ups/apc-ups-monitor-daemon.log</string>",
            "<key>StandardErrorPath</key>\n\t<string>/Users/x/Library/Logs/apc-ups/apc-ups-monitor-daemon.log</string>",
            "<key>ProcessType</key>\n\t<string>Interactive</string>",
            "<array>\n\t\t<string>/Users/x/.local/bin/apc-ups-monitor-daemon</string>\n\t\t<string>daemon</string>\n\t\t<string>run</string>\n\t</array>",
        ] {
            assert!(p.contains(needle), "missing {needle:?} in\n{p}");
        }
        assert!(p.starts_with("<?xml"));
    }

    #[test]
    fn plist_escapes() {
        let p = plist("/a&b/<x>", "/l");
        assert!(p.contains("/a&amp;b/&lt;x&gt;"));
    }
}

/// Pid from `launchctl print` output (`pid = N`); `None` when loaded but not running.
pub fn parse_pid(print_output: &str) -> Option<i32> {
    print_output
        .lines()
        .map(str::trim)
        .find_map(|l| l.strip_prefix("pid = "))
        .and_then(|v| v.trim().parse::<i32>().ok())
        .filter(|p| *p > 0)
}

/// True while a process with this pid exists (`kill(pid, 0)`).
pub fn pid_alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks for existence; no signal is delivered.
    let r = unsafe { libc::kill(pid, 0) };
    // EPERM means it exists but belongs to someone else.
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Poll every `poll` until `pid` is gone; `Err(())` if still alive after `timeout`. Never kills.
pub fn wait_pid_gone(pid: i32, timeout: std::time::Duration, poll: std::time::Duration) -> Result<(), ()> {
    let start = std::time::Instant::now();
    while pid_alive(pid) {
        if start.elapsed() >= timeout {
            return Err(());
        }
        std::thread::sleep(poll);
    }
    Ok(())
}

#[cfg(test)]
mod wait_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn parses_pid() {
        let t = "gui/501/quest.nae.apc-ups-monitor-daemon = {\n\tactive count = 1\n\tstate = running\n\tpid = 4242\n\tlast exit code = (never exited)\n}";
        assert_eq!(parse_pid(t), Some(4242));
    }

    #[test]
    fn no_pid_when_loaded_but_not_running() {
        let t = "gui/501/quest.nae.apc-ups-monitor-daemon = {\n\tstate = waiting\n\tlast exit code = 0\n\truns = 3\n}";
        assert_eq!(parse_pid(t), None);
        assert_eq!(parse_pid(""), None);
    }

    #[test]
    fn waits_for_child_exit() {
        let mut c = std::process::Command::new("sleep").arg("1").spawn().unwrap();
        let pid = c.id() as i32;
        let h = std::thread::spawn(move || c.wait().unwrap());
        assert!(wait_pid_gone(pid, Duration::from_secs(10), Duration::from_millis(50)).is_ok());
        h.join().unwrap();
    }

    #[test]
    fn times_out_when_alive() {
        let mut c = std::process::Command::new("sleep").arg("3").spawn().unwrap();
        let pid = c.id() as i32;
        assert!(wait_pid_gone(pid, Duration::from_millis(200), Duration::from_millis(50)).is_err());
        c.kill().unwrap();
        c.wait().unwrap();
    }
}
