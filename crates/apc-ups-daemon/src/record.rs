//! CSV writers: full-snapshot records (with rotation) and the event log.

use apc_ups::Snapshot;
use chrono::{DateTime, Local, NaiveDate};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

/// ISO8601 with milliseconds and numeric offset.
pub fn iso(now: DateTime<Local>) -> String {
    now.format("%Y-%m-%dT%H:%M:%S%.3f%:z").to_string()
}

/// Quote a CSV cell when needed.
pub fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Split one CSV line (supports quotes).
pub fn parse_csv_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            ('"', _) => quoted = !quoted,
            (',', false) => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let stem = path.file_stem().map_or_else(|| "records".into(), |s| s.to_string_lossy().into_owned());
    let ext = path.extension().map_or(String::new(), |e| format!(".{}", e.to_string_lossy()));
    path.with_file_name(format!("{stem}-{suffix}{ext}"))
}

fn free_name(path: &Path, suffix: &str) -> PathBuf {
    let mut p = suffixed(path, suffix);
    let mut n = 2;
    while p.exists() {
        p = suffixed(path, &format!("{suffix}-{n}"));
        n += 1;
    }
    p
}

fn header_for(snap: &Snapshot) -> Vec<String> {
    ["timestamp", "trigger"].into_iter().map(String::from).chain(snap.fields.iter().map(|f| f.name.clone())).collect()
}

/// Writes one full snapshot per row.
pub struct RecordWriter {
    base: PathBuf,
    current: PathBuf,
    max_bytes: u64,
    daily: bool,
    fsync: bool,
    file: Option<File>,
    header: Vec<String>,
    size: u64,
    day: NaiveDate,
}

impl RecordWriter {
    /// Writer for `base` (e.g. `records.csv`); the file is opened on the first row.
    pub fn new(base: PathBuf, max_bytes: u64) -> Self {
        Self { current: base.clone(), base, max_bytes, daily: true, fsync: true, file: None, header: Vec::new(), size: 0, day: Local::now().date_naive() }
    }

    /// Change rotation size, daily rotation and fsync; takes effect on the next row.
    pub fn configure(&mut self, max_bytes: u64, daily: bool, fsync: bool) {
        self.max_bytes = max_bytes;
        self.daily = daily;
        self.fsync = fsync;
    }

    /// The file rows go to now.
    pub fn current_path(&self) -> &Path {
        &self.current
    }

    fn open(&mut self, now: DateTime<Local>, header: &[String]) -> io::Result<()> {
        if let Some(dir) = self.base.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let line = header.iter().map(|h| csv_escape(h)).collect::<Vec<_>>().join(",");
        let meta = std::fs::metadata(&self.base).ok().filter(|m| m.len() > 0);
        if let Some(meta) = meta {
            let mut first = String::new();
            BufReader::new(File::open(&self.base)?).read_line(&mut first)?;
            if first.trim_end() == line {
                self.file = Some(OpenOptions::new().append(true).open(&self.base)?);
                self.current = self.base.clone();
                self.size = meta.len();
                self.day = meta.modified().map(|t| DateTime::<Local>::from(t).date_naive()).unwrap_or_else(|_| now.date_naive());
                self.header = header.to_vec();
                return Ok(());
            }
            // Different field set: never mix columns, start a new file.
            self.current = free_name(&self.base, &now.format("%Y%m%dT%H%M%S").to_string());
        } else {
            self.current = self.base.clone();
        }
        let mut f = OpenOptions::new().create_new(true).append(true).open(&self.current)?;
        writeln!(f, "{line}")?;
        if self.fsync {
            f.sync_data()?;
        }
        self.size = line.len() as u64 + 1;
        self.day = now.date_naive();
        self.header = header.to_vec();
        self.file = Some(f);
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file = None;
        let to = free_name(&self.base, &self.day.format("%Y%m%d").to_string());
        std::fs::rename(&self.current, to)?;
        self.current = self.base.clone();
        Ok(())
    }

    /// Append one row and flush it to disk.
    pub fn write(&mut self, now: DateTime<Local>, trigger: &str, snap: &Snapshot) -> io::Result<()> {
        let header = header_for(snap);
        if self.file.is_some() && header != self.header {
            self.file = None; // field set changed
        }
        if self.file.is_some() && ((self.daily && now.date_naive() != self.day) || self.size >= self.max_bytes) {
            self.rotate()?;
            self.header.clear();
        }
        if self.file.is_none() {
            self.open(now, &header)?;
        }
        let mut cells = vec![csv_escape(&iso(now)), csv_escape(trigger)];
        cells.extend(snap.fields.iter().map(|f| csv_escape(&f.value.to_string())));
        let line = cells.join(",");
        let f = self.file.as_mut().ok_or_else(|| io::Error::other("no file"))?;
        writeln!(f, "{line}")?;
        f.flush()?;
        if self.fsync {
            f.sync_data()?;
        }
        self.size += line.len() as u64 + 1;
        Ok(())
    }
}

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

/// Header and the last `n` rows of a CSV file.
pub fn tail(path: &Path, n: usize) -> io::Result<(Vec<String>, Vec<Vec<String>>)> {
    let text = std::fs::read_to_string(path)?;
    let mut lines = text.lines();
    let header = lines.next().map(parse_csv_line).unwrap_or_default();
    let rows: Vec<Vec<String>> = lines.map(parse_csv_line).collect();
    let skip = rows.len().saturating_sub(n);
    Ok((header, rows.into_iter().skip(skip).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use apc_ups::FieldValue;
    use chrono::TimeZone;

    const MAX_BYTES: u64 = 50 * 1024 * 1024;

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

    #[test]
    fn iso_has_millis_and_offset() {
        let s = iso(at(30, 4));
        assert!(s.starts_with("2026-11-30T04:00:00.000"));
        assert!(s.len() == 29 && (s.as_bytes()[23] == b'+' || s.as_bytes()[23] == b'-'), "{s}");
    }

    #[test]
    fn csv_roundtrip() {
        let l = format!("{},{}", csv_escape("a,b"), csv_escape("q\"x"));
        assert_eq!(parse_csv_line(&l), vec!["a,b", "q\"x"]);
    }

    #[test]
    fn writes_header_once_and_appends_across_restart() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("records.csv");
        let s = snap(&["a", "b"], 1.5);
        let mut w = RecordWriter::new(p.clone(), MAX_BYTES);
        w.write(at(30, 1), "interval", &s).unwrap();
        w.write(at(30, 2), "event:a", &s).unwrap();
        let mut w2 = RecordWriter::new(p.clone(), MAX_BYTES);
        w2.write(at(30, 3), "interval", &s).unwrap();
        let (h, rows) = tail(&p, 10).unwrap();
        assert_eq!(h, vec!["timestamp", "trigger", "a", "b"]);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1][1], "event:a");
        assert_eq!(rows[0][2], "1.5");
    }

    #[test]
    fn header_change_starts_new_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("records.csv");
        let mut w = RecordWriter::new(p.clone(), MAX_BYTES);
        w.write(at(30, 1), "interval", &snap(&["a"], 1.0)).unwrap();
        w.write(at(30, 2), "interval", &snap(&["a", "c"], 2.0)).unwrap();
        assert_ne!(w.current_path(), p);
        assert_eq!(tail(&p, 10).unwrap().1.len(), 1, "old file untouched");
        let (h, rows) = tail(w.current_path(), 10).unwrap();
        assert_eq!(h.len(), 4);
        assert_eq!(rows.len(), 1);
        // restart with the old shape: old file still matches and is reused
        let mut w2 = RecordWriter::new(p.clone(), MAX_BYTES);
        w2.write(at(30, 3), "interval", &snap(&["a"], 1.0)).unwrap();
        assert_eq!(w2.current_path(), p);
    }

    #[test]
    fn rotates_on_new_day() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("records.csv");
        let mut w = RecordWriter::new(p.clone(), MAX_BYTES);
        let s = snap(&["a"], 1.0);
        w.write(at(29, 23), "interval", &s).unwrap();
        w.write(at(30, 0), "interval", &s).unwrap();
        assert!(d.path().join("records-20261129.csv").exists());
        assert_eq!(tail(&p, 10).unwrap().1.len(), 1);
        assert_eq!(tail(&d.path().join("records-20261129.csv"), 10).unwrap().1.len(), 1);
    }

    #[test]
    fn rotates_on_size() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("records.csv");
        let mut w = RecordWriter::new(p.clone(), 100);
        let s = snap(&["a", "b", "c"], 1.0);
        for i in 0..6 {
            w.write(at(30, i), "interval", &s).unwrap();
        }
        let n = std::fs::read_dir(d.path()).unwrap().count();
        assert!(n >= 2, "{n} files");
        assert!(d.path().join("records-20261130.csv").exists());
        assert!(d.path().join("records-20261130-2.csv").exists() || n >= 3);
    }

    #[test]
    fn configure_applies_to_next_row() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("records.csv");
        let mut w = RecordWriter::new(p.clone(), MAX_BYTES);
        let s = snap(&["a", "b", "c"], 1.0);
        w.write(at(30, 1), "interval", &s).unwrap();
        w.write(at(30, 2), "interval", &s).unwrap();
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
        w.configure(50, true, false);
        w.write(at(30, 3), "interval", &s).unwrap();
        assert!(d.path().join("records-20261130.csv").exists(), "rotated at the lowered limit");
        // daily rotation off: a different date does not rotate; on: it does
        w.configure(MAX_BYTES, false, true);
        w.write(at(30, 4), "interval", &s).unwrap();
        w.write(at(29, 23), "interval", &s).unwrap();
        assert_eq!(tail(&p, 10).unwrap().1.len(), 3);
        w.configure(MAX_BYTES, true, true);
        w.write(at(29, 22), "interval", &s).unwrap();
        assert!(d.path().join("records-20261130-2.csv").exists());
    }

    #[test]
    fn event_log() {
        let d = tempfile::tempdir().unwrap();
        let e = EventLog::new(d.path().join("events.csv"));
        e.append(at(30, 1), "status.ac_present", "1", "0").unwrap();
        e.append(at(30, 2), "x", "", "y").unwrap();
        let (h, rows) = tail(e.path(), 1).unwrap();
        assert_eq!(h, vec!["ts", "field", "old", "new"]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][1], "x");
    }
}
