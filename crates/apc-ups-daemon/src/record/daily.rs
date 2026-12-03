//! A CSV file per local date: `<dir>/<prefix>-YYYY-MM-DD[-N].csv`.
//!
//! All I/O is `tokio::fs` (the writer is an async task; the device thread never touches files).

use chrono::{DateTime, Local, NaiveDate};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::fs::{File, OpenOptions};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Time spent on the last append (write vs sync), for `APC_UPS_SLOW_MS` diagnostics.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timing {
    /// Time to write the line (and header).
    pub write: Duration,
    /// Time to `sync_data` (zero when no sync was asked for).
    pub sync: Duration,
}

/// Appends lines to the file of the day of each row; switches files when the date or the header changes.
pub struct DailyFile {
    dir: PathBuf,
    prefix: &'static str,
    file: Option<File>,
    current: PathBuf,
    day: Option<NaiveDate>,
    header: String,
}

fn day_name(prefix: &str, day: NaiveDate, n: u32) -> String {
    let d = day.format("%Y-%m-%d");
    if n <= 1 { format!("{prefix}-{d}.csv") } else { format!("{prefix}-{d}-{n}.csv") }
}

/// First `<prefix>-<day>[-N].csv` in `dir` that does not exist yet.
pub fn free_day_path(dir: &Path, prefix: &str, day: NaiveDate) -> PathBuf {
    (1..).map(|n| dir.join(day_name(prefix, day, n))).find(|p| !p.exists()).unwrap_or_default()
}

/// Sort key of a file name `<prefix>-YYYY-MM-DD[-N].csv`.
fn name_key(prefix: &str, name: &str) -> Option<(NaiveDate, u32)> {
    let rest = name.strip_prefix(prefix)?.strip_prefix('-')?.strip_suffix(".csv")?;
    let day = NaiveDate::parse_from_str(rest.get(..10)?, "%Y-%m-%d").ok()?;
    match rest.get(10..)? {
        "" => Some((day, 1)),
        s => Some((day, s.strip_prefix('-')?.parse().ok()?)),
    }
}

impl DailyFile {
    /// Files `<dir>/<prefix>-DATE.csv`; nothing is created until the first line.
    pub fn new(dir: PathBuf, prefix: &'static str) -> Self {
        Self { dir, prefix, file: None, current: PathBuf::new(), day: None, header: String::new() }
    }

    /// The file lines currently go to (None before the first line).
    pub fn current(&self) -> Option<&Path> {
        self.file.as_ref().map(|_| self.current.as_path())
    }

    /// The file lines go to now, else the newest file in the folder, else today's name.
    /// Sync on purpose (only the device thread calls it, for `log_tail` before the first row).
    pub fn path(&self) -> PathBuf {
        if self.file.is_some() {
            return self.current.clone();
        }
        let newest = std::fs::read_dir(&self.dir).into_iter().flatten().flatten().filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name_key(self.prefix, &name).map(|k| (k, e.path()))
        });
        newest.max_by_key(|(k, _)| *k).map_or_else(|| self.dir.join(day_name(self.prefix, Local::now().date_naive(), 1)), |(_, p)| p)
    }

    async fn open(&mut self, day: NaiveDate, header: &str) -> io::Result<()> {
        tokio::fs::create_dir_all(&self.dir).await?;
        for n in 1.. {
            let p = self.dir.join(day_name(self.prefix, day, n));
            let existing = tokio::fs::metadata(&p).await.ok().filter(|m| m.len() > 0);
            let mut f = OpenOptions::new().create(true).append(true).open(&p).await?;
            if existing.is_some() {
                let mut first = String::new();
                BufReader::new(File::open(&p).await?).read_line(&mut first).await?;
                if first.trim_end() != header {
                    continue; // other device / column set: never mix, try the next name
                }
            } else {
                f.write_all(format!("{header}\n").as_bytes()).await?;
            }
            self.file = Some(f);
            self.current = p;
            self.day = Some(day);
            self.header = header.to_string();
            return Ok(());
        }
        Ok(())
    }

    /// Append `line` to the file of `now`'s local date (header written into each new file).
    /// `sync` asks for `sync_data` afterwards; the writer decides that per row.
    pub async fn append(&mut self, now: DateTime<Local>, header: &str, line: &str, sync: bool) -> io::Result<Timing> {
        let day = now.date_naive();
        if self.file.is_some() && (self.day != Some(day) || self.header != header) {
            self.file = None;
        }
        let t0 = Instant::now();
        if self.file.is_none() {
            self.open(day, header).await?;
        }
        let f = self.file.as_mut().ok_or_else(|| io::Error::other("no file"))?;
        f.write_all(format!("{line}\n").as_bytes()).await?;
        f.flush().await?;
        let write = t0.elapsed();
        let t1 = Instant::now();
        if sync {
            f.sync_data().await?;
        }
        Ok(Timing { write, sync: t1.elapsed() })
    }

    /// `sync_data` on the open file (nothing when no file was created yet).
    pub async fn sync(&mut self) -> io::Result<()> {
        if let Some(f) = self.file.as_mut() {
            f.sync_data().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::tail;
    use chrono::TimeZone;

    fn at(d: u32, h: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 11, d, h, 0, 0).unwrap()
    }

    async fn put(w: &mut DailyFile, d: u32, h: u32, header: &str, line: &str) {
        w.append(at(d, h), header, line, false).await.unwrap();
    }

    #[tokio::test]
    async fn header_once_across_restart_and_midnight_switch() {
        let d = tempfile::tempdir().unwrap();
        let mut w = DailyFile::new(d.path().to_path_buf(), "records");
        put(&mut w, 29, 22, "timestamp,a", "1").await;
        put(&mut w, 30, 0, "timestamp,a", "2").await;
        let p = d.path().join("records-2026-11-29.csv");
        assert_eq!(tail(&p, 10).unwrap().1.len(), 1);
        let mut w2 = DailyFile::new(d.path().to_path_buf(), "records");
        put(&mut w2, 29, 23, "timestamp,a", "3").await;
        assert_eq!(w2.current(), Some(p.as_path()));
        assert_eq!(tail(&p, 10).unwrap().1.len(), 2);
        assert_eq!(w2.path(), p);
    }

    #[tokio::test]
    async fn other_header_gets_numbered_file_and_old_one_is_reused() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("records-2026-11-30.csv");
        let mut w = DailyFile::new(d.path().to_path_buf(), "records");
        put(&mut w, 30, 1, "timestamp,a", "1").await;
        put(&mut w, 30, 2, "timestamp,a,b", "2").await;
        assert_eq!(w.current(), Some(d.path().join("records-2026-11-30-2.csv").as_path()));
        assert_eq!(tail(&p, 10).unwrap().1.len(), 1, "old file untouched");
        let mut w2 = DailyFile::new(d.path().to_path_buf(), "records");
        put(&mut w2, 30, 3, "timestamp,a", "3").await;
        assert_eq!(w2.current(), Some(p.as_path()));
        assert_eq!(tail(&p, 10).unwrap().1.len(), 2);
        assert!(w2.append(at(30, 4), "timestamp,a", "4", true).await.is_ok());
    }
}
