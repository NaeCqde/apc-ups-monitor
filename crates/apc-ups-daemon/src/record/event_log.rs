//! The event log (`<dir>/events/events-YYYY-MM-DD.csv`).

use super::csv::{csv_escape, iso};
use super::daily::DailyFile;
use chrono::{DateTime, Local};
use std::io;
use std::path::PathBuf;

const HEADER: &str = "ts,field,old,new";

/// Appends `ts,field,old,new` to the file of the row's date.
pub struct EventLog {
    file: DailyFile,
}

impl EventLog {
    /// Log in the folder `dir` (the `events` folder itself).
    pub fn new(dir: PathBuf) -> Self {
        Self { file: DailyFile::new(dir, "events") }
    }

    /// `fsync` after every line.
    pub fn set_fsync(&mut self, fsync: bool) {
        self.file.set_fsync(fsync);
    }

    /// File events go to now (or the newest one).
    pub fn path(&self) -> PathBuf {
        self.file.path()
    }

    /// Append one event.
    pub fn append(&mut self, now: DateTime<Local>, field: &str, old: &str, new: &str) -> io::Result<()> {
        let line = [iso(now).as_str(), field, old, new].map(csv_escape).join(",");
        self.file.append(now, HEADER, &line)
    }
}
