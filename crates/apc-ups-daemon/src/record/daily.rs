//! A CSV file per local date: `<dir>/<prefix>-YYYY-MM-DD[-N].csv`.

use chrono::{DateTime, Local, NaiveDate};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

/// Appends lines to the file of the day of each row; switches files when the date or the header changes.
pub struct DailyFile {
    dir: PathBuf,
    prefix: &'static str,
    fsync: bool,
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
        Self { dir, prefix, fsync: true, file: None, current: PathBuf::new(), day: None, header: String::new() }
    }

    /// `fsync` after every line.
    pub fn set_fsync(&mut self, fsync: bool) {
        self.fsync = fsync;
    }

    /// The file lines go to now, else the newest file in the folder, else today's name.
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

    fn open(&mut self, day: NaiveDate, header: &str) -> io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        for n in 1.. {
            let p = self.dir.join(day_name(self.prefix, day, n));
            let existing = std::fs::metadata(&p).ok().filter(|m| m.len() > 0);
            let mut f = OpenOptions::new().create(true).append(true).open(&p)?;
            if existing.is_some() {
                let mut first = String::new();
                BufReader::new(File::open(&p)?).read_line(&mut first)?;
                if first.trim_end() != header {
                    continue; // other device / column set: never mix, try the next name
                }
            } else {
                writeln!(f, "{header}")?;
                self.sync(&f)?;
            }
            self.file = Some(f);
            self.current = p;
            self.day = Some(day);
            self.header = header.to_string();
            return Ok(());
        }
        Ok(())
    }

    fn sync(&self, f: &File) -> io::Result<()> {
        if self.fsync { f.sync_data() } else { Ok(()) }
    }

    /// Append `line` to the file of `now`'s local date (header written into each new file).
    pub fn append(&mut self, now: DateTime<Local>, header: &str, line: &str) -> io::Result<()> {
        let day = now.date_naive();
        if self.file.is_some() && (self.day != Some(day) || self.header != header) {
            self.file = None;
        }
        if self.file.is_none() {
            self.open(day, header)?;
        }
        let f = self.file.as_mut().ok_or_else(|| io::Error::other("no file"))?;
        let t0 = std::time::Instant::now();
        writeln!(f, "{line}")?;
        f.flush()?;
        let t1 = std::time::Instant::now();
        if self.fsync {
            f.sync_data()?;
        }
        // APC_UPS_SLOW_MS: diagnose missed rows (write vs fsync time).
        if let Some(limit) = std::env::var("APC_UPS_SLOW_MS").ok().and_then(|v| v.trim().parse::<u128>().ok()).filter(|v| *v > 0) {
            let (w, t) = (t1 - t0, t0.elapsed());
            if t.as_millis() >= limit {
                let ts = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f%:z");
                eprintln!("{ts} slow record write {}ms fsync {}ms", w.as_millis(), (t - w).as_millis());
            }
        }
        Ok(())
    }
}
