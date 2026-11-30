//! CSV writers: full-snapshot records and the event log, one file per local date in separate folders.
//!
//! Layout: `<dir>/records/records-YYYY-MM-DD.csv`, `<dir>/events/events-YYYY-MM-DD.csv`.

mod csv;
mod daily;
mod event_log;
mod migrate;

pub use csv::{csv_escape, iso, parse_csv_line, tail};
pub use daily::DailyFile;
pub use event_log::EventLog;
pub use migrate::migrate_legacy;

use apc_ups::Snapshot;
use chrono::{DateTime, Local};
use csv::header_for;
use std::io;
use std::path::PathBuf;

/// Writes one full snapshot per row.
pub struct RecordWriter {
    file: DailyFile,
}

impl RecordWriter {
    /// Writer into the folder `dir` (the `records` folder itself); files are created on the first row.
    pub fn new(dir: PathBuf) -> Self {
        Self { file: DailyFile::new(dir, "records") }
    }

    /// Change fsync; takes effect on the next row.
    pub fn configure(&mut self, fsync: bool) {
        self.file.set_fsync(fsync);
    }

    /// The file rows go to now (or the newest one).
    pub fn current_path(&self) -> PathBuf {
        self.file.path()
    }

    /// Append one row to the file of `now`'s local date and flush it to disk.
    pub fn write(&mut self, now: DateTime<Local>, trigger: &str, snap: &Snapshot) -> io::Result<()> {
        let header = header_for(snap).iter().map(|h| csv_escape(h)).collect::<Vec<_>>().join(",");
        let mut cells = vec![csv_escape(&iso(now)), csv_escape(trigger)];
        cells.extend(snap.fields.iter().map(|f| csv_escape(&f.value.to_string())));
        self.file.append(now, &header, &cells.join(","))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apc_ups::FieldValue;
    use chrono::TimeZone;

    fn snap(names: &[&str], v: f64) -> Snapshot {
        Snapshot {
            fields: names
                .iter()
                .map(|n| FieldValue { name: (*n).into(), usage_page: 0, usage: 0, report_id: 0, value: v, raw: 0, unit: String::new(), writable: false, text: None })
                .collect(),
        }
    }

    fn at(d: u32, h: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 11, d, h, 0, 0).unwrap()
    }

    fn count(p: &std::path::Path) -> usize {
        std::fs::read_dir(p).map(|d| d.count()).unwrap_or(0)
    }

    fn day(d: u32) -> String {
        format!("2026-11-{d:02}")
    }

    #[test]
    fn writes_header_once_and_appends_across_restart() {
        let d = tempfile::tempdir().unwrap();
        let s = snap(&["a", "b"], 1.5);
        let mut w = RecordWriter::new(d.path().to_path_buf());
        w.write(at(30, 1), "interval", &s).unwrap();
        w.write(at(30, 2), "event:a", &s).unwrap();
        let mut w2 = RecordWriter::new(d.path().to_path_buf());
        w2.write(at(30, 3), "interval", &s).unwrap();
        let p = d.path().join("records-2026-11-30.csv");
        let (h, rows) = tail(&p, 10).unwrap();
        assert_eq!(h, vec!["timestamp", "trigger", "a", "b"]);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1][1], "event:a");
        assert_eq!(rows[0][2], "1.5");
    }

    #[test]
    fn header_change_uses_numbered_file_and_old_one_is_reused() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("records-2026-11-30.csv");
        let mut w = RecordWriter::new(d.path().to_path_buf());
        w.write(at(30, 1), "interval", &snap(&["a"], 1.0)).unwrap();
        w.write(at(30, 2), "interval", &snap(&["a", "c"], 2.0)).unwrap();
        assert_eq!(w.current_path(), d.path().join("records-2026-11-30-2.csv"));
        assert_eq!(tail(&p, 10).unwrap().1.len(), 1, "old file untouched");
        let (h, rows) = tail(&w.current_path(), 10).unwrap();
        assert_eq!((h.len(), rows.len()), (4, 1));
        let mut w2 = RecordWriter::new(d.path().to_path_buf());
        w2.write(at(30, 3), "interval", &snap(&["a"], 1.0)).unwrap();
        assert_eq!(w2.current_path(), p);
        assert_eq!(tail(&p, 10).unwrap().1.len(), 2);
    }

    #[test]
    fn switches_file_at_local_midnight_by_row_timestamp() {
        let d = tempfile::tempdir().unwrap();
        let mut w = RecordWriter::new(d.path().to_path_buf());
        let s = snap(&["a"], 1.0);
        for (dd, h) in [(29, 22), (29, 23), (30, 0), (30, 5)] {
            w.write(at(dd, h), "interval", &s).unwrap();
        }
        assert_eq!(count(d.path()), 2, "no size rotation, only dates");
        for (dd, n) in [(29, 2), (30, 2)] {
            let p = d.path().join(format!("records-{}.csv", day(dd)));
            assert_eq!(tail(&p, 10).unwrap().1.len(), n, "{p:?}");
        }
        assert_eq!(w.current_path(), d.path().join("records-2026-11-30.csv"));
    }

    #[test]
    fn never_rotates_by_size() {
        let d = tempfile::tempdir().unwrap();
        let mut w = RecordWriter::new(d.path().to_path_buf());
        let s = snap(&["a", "b", "c"], 1.0);
        for i in 0..200 {
            w.write(at(30, i % 24), "interval", &s).unwrap();
        }
        assert_eq!(count(d.path()), 1);
    }

    #[test]
    fn creates_folders_and_newest_file_is_found_before_first_row() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("x/records");
        let mut w = RecordWriter::new(dir.clone());
        w.configure(false);
        w.write(at(29, 1), "interval", &snap(&["a"], 1.0)).unwrap();
        w.write(at(30, 1), "interval", &snap(&["a", "b"], 1.0)).unwrap();
        w.write(at(30, 2), "interval", &snap(&["a"], 1.0)).unwrap();
        assert!(dir.join("records-2026-11-29.csv").exists());
        let fresh = RecordWriter::new(dir.clone());
        assert_eq!(fresh.current_path(), dir.join("records-2026-11-30-2.csv"));
    }

    #[test]
    fn event_log() {
        let d = tempfile::tempdir().unwrap();
        let mut e = EventLog::new(d.path().join("events"));
        e.append(at(29, 23), "status.ac_present", "1", "0").unwrap();
        e.append(at(30, 0), "x", "", "y").unwrap();
        assert!(d.path().join("events/events-2026-11-29.csv").exists());
        let (h, rows) = tail(&e.path(), 5).unwrap();
        assert_eq!(h, vec!["ts", "field", "old", "new"]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][1], "x");
    }
}
