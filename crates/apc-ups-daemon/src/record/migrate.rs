//! One-time move of the old single-folder files (`<dir>/records.csv`, `<dir>/events.csv`) into the dated layout.

use super::csv::parse_csv_line;
use super::daily::free_day_path;
use chrono::{DateTime, Local, NaiveDate};
use std::io;
use std::path::Path;

/// Local date of the last row (first cell is an ISO8601 timestamp), else of the file's mtime.
fn last_row_day(path: &Path) -> io::Result<NaiveDate> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let rows: Vec<&str> = text.lines().skip(1).collect();
    let last = rows.iter().rev().find(|l| !l.trim().is_empty()).and_then(|l| parse_csv_line(l).into_iter().next());
    if let Some(ts) = last {
        if let Ok(t) = DateTime::parse_from_rfc3339(&ts) {
            return Ok(t.with_timezone(&Local).date_naive());
        }
    }
    Ok(DateTime::<Local>::from(std::fs::metadata(path)?.modified()?).date_naive())
}

/// Move `<dir>/records.csv` and `<dir>/events.csv` into `records/` and `events/` under the date of their
/// last row (never overwrites; a taken name gets `-2`, ...). Returns one message per moved file.
pub fn migrate_legacy(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for (old, prefix) in [("records.csv", "records"), ("events.csv", "events")] {
        let from = dir.join(old);
        if !from.is_file() {
            continue;
        }
        let res = last_row_day(&from).and_then(|day| {
            let folder = dir.join(prefix);
            std::fs::create_dir_all(&folder)?;
            let to = free_day_path(&folder, prefix, day);
            std::fs::rename(&from, &to).map(|()| to)
        });
        out.push(match res {
            Ok(to) => format!("migrated {} -> {}", from.display(), to.display()),
            Err(e) => format!("could not migrate {}: {e}", from.display()),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_old_files_under_date_of_last_row() {
        let d = tempfile::tempdir().unwrap();
        let rec = "timestamp,trigger,a\n2026-11-28T23:59:00.000+09:00,interval,1\n2026-11-29T00:00:01.000+09:00,interval,2\n";
        std::fs::write(d.path().join("records.csv"), rec).unwrap();
        std::fs::write(d.path().join("events.csv"), "ts,field,old,new\n2026-11-27T10:00:00.000+09:00,x,1,0\n").unwrap();
        std::fs::create_dir_all(d.path().join("records")).unwrap();
        std::fs::write(d.path().join("records/records-2026-11-29.csv"), "other\n").unwrap();
        let msgs = migrate_legacy(d.path());
        assert_eq!(msgs.len(), 2, "{msgs:?}");
        assert!(!d.path().join("records.csv").exists() && !d.path().join("events.csv").exists());
        // date is the LOCAL date of the last row; allow for the test machine's zone
        let day = DateTime::parse_from_rfc3339("2026-11-29T00:00:01.000+09:00").unwrap().with_timezone(&Local).date_naive();
        let moved = free_day_path(&d.path().join("records"), "records", day);
        assert!(moved.to_string_lossy().ends_with("-3.csv") || moved.to_string_lossy().ends_with("-2.csv"));
        let e_day = DateTime::parse_from_rfc3339("2026-11-27T10:00:00.000+09:00").unwrap().with_timezone(&Local).date_naive();
        let e = d.path().join(format!("events/events-{e_day}.csv"));
        assert_eq!(std::fs::read_to_string(e).unwrap().lines().count(), 2);
        let all: usize = std::fs::read_dir(d.path().join("records")).unwrap().count();
        assert_eq!(all, 2, "existing file kept, old file added under a free name");
        assert!(migrate_legacy(d.path()).is_empty(), "second run does nothing");
    }
}
