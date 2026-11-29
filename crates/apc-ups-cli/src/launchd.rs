//! LaunchAgent plist generation.

/// launchd label.
pub const LABEL: &str = "quest.nae.apc-upsd";

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The LaunchAgent plist text.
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
	<string>Background</string>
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
        let p = plist("/Users/x/.local/bin/apc-upsd", "/Users/x/Library/Logs/apc-ups/apc-upsd.log");
        for needle in [
            "<string>quest.nae.apc-upsd</string>",
            "<key>RunAtLoad</key>\n\t<true/>",
            "<key>KeepAlive</key>\n\t<true/>",
            "<key>ThrottleInterval</key>\n\t<integer>5</integer>",
            "<key>StandardOutPath</key>\n\t<string>/Users/x/Library/Logs/apc-ups/apc-upsd.log</string>",
            "<key>StandardErrorPath</key>\n\t<string>/Users/x/Library/Logs/apc-ups/apc-upsd.log</string>",
            "<key>ProcessType</key>\n\t<string>Background</string>",
            "<array>\n\t\t<string>/Users/x/.local/bin/apc-upsd</string>\n\t</array>",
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
