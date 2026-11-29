//! The event log (`events.csv`).

use super::csv::{csv_escape, iso};
use chrono::{DateTime, Local};
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Appends `ts,field,old,new`.
pub struct EventLog {
    path: PathBuf,
    fsync: bool,
}

impl EventLog {
    /// Log at `path`.
    pub fn new(path: PathBuf) -> Self {
        Self { path, fsync: true }
    }

    /// `fsync` after every line.
    pub fn set_fsync(&mut self, fsync: bool) {
        self.fsync = fsync;
    }

    /// File path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append one event.
    pub fn append(&self, now: DateTime<Local>, field: &str, old: &str, new: &str) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let fresh = std::fs::metadata(&self.path).map(|m| m.len() == 0).unwrap_or(true);
        let mut f = OpenOptions::new().create(true).append(true).open(&self.path)?;
        if fresh {
            writeln!(f, "ts,field,old,new")?;
        }
        writeln!(f, "{},{},{},{}", csv_escape(&iso(now)), csv_escape(field), csv_escape(old), csv_escape(new))?;
        f.flush()?;
        if self.fsync {
            f.sync_data()?;
        }
        Ok(())
    }
}
