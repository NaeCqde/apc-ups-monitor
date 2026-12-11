//! Config file location, loading and atomic saving.

use super::Config;
use std::path::{Path, PathBuf};

/// Create the directory that holds the config file with mode 0700 when it does not exist yet. It is the
/// daemon's own directory (the socket lives in it by default too); an existing directory is left as it is.
fn create_config_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// Expand a leading `~/` with `$HOME` (or `%USERPROFILE%` on Windows, where `HOME` is often unset).
pub fn expand_tilde(p: &str) -> PathBuf {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    match (p.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(p),
    }
}

/// `$APC_UPS_CONFIG`, else `~/Library/Application Support/apc-ups/config.toml` (macOS, Linux) or
/// `%LOCALAPPDATA%\apc-ups\config.toml` (Windows: no `HOME`, and the roaming profile is not the place for it).
pub fn default_config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("APC_UPS_CONFIG").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local).join("apc-ups").join("config.toml");
    }
    expand_tilde("~/Library/Application Support/apc-ups/config.toml")
}

impl Config {
    /// Read and parse an existing file (no creation).
    pub fn load(path: &Path) -> Result<Self, String> {
        let t = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::parse(&t).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Serialize to TOML.
    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }

    /// Load the file, creating it with defaults when missing.
    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(t) => Self::parse(&t).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let c = Config::default();
                c.save(path)?;
                Ok(c)
            }
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Write the file (creates the directory).
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            create_config_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let tmp = path.with_extension("toml.tmp");
        // A stale temp file from a crash is replaced. `remove_file` never follows a symlink, so a link
        // planted in a shared directory is removed instead of its target, and `create_new` then refuses
        // anything that appears between the two calls.
        match std::fs::remove_file(&tmp) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", tmp.display())),
        }
        let write = |tmp: &Path| -> std::io::Result<()> {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(tmp)?;
            f.write_all(self.to_toml().as_bytes())?;
            f.sync_all()
        };
        write(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn load_creates_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub/config.toml");
        let c = Config::load_or_create(&p).unwrap();
        assert!(p.exists());
        assert_eq!(Config::load_or_create(&p).unwrap(), c);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(p.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        }
    }

    #[test]
    fn persist_is_atomic_and_load_reads_it() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        let c = Config::default().set("record.mode", json!("off")).unwrap();
        c.save(&p).unwrap();
        assert_eq!(Config::load(&p).unwrap(), c);
        assert!(!d.path().join("config.toml.tmp").exists());
        std::fs::write(&p, "[record]\nmode = \"zzz\"").unwrap();
        assert!(Config::load(&p).is_err());
        assert!(Config::load(&d.path().join("missing.toml")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_at_the_temp_path_is_not_followed() {
        use std::os::unix::fs::symlink;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        let victim = d.path().join("victim");
        std::fs::write(&victim, "keep me").unwrap();
        // The old code opened the temp path with `File::create`, which follows this link and would
        // truncate the victim.
        symlink(&victim, p.with_extension("toml.tmp")).unwrap();
        Config::default().set("record.mode", json!("off")).unwrap().save(&p).unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me");
        assert_eq!(Config::load(&p).unwrap().record.mode, crate::config::Mode::Off);
        assert!(!p.with_extension("toml.tmp").exists(), "the temporary file is renamed away");
    }
}
