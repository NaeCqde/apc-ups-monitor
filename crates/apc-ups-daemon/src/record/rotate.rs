//! File naming for rotation and the rotate step of [`RecordWriter`].

use super::RecordWriter;
use std::io;
use std::path::{Path, PathBuf};

fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let stem = path.file_stem().map_or_else(|| "records".into(), |s| s.to_string_lossy().into_owned());
    let ext = path.extension().map_or(String::new(), |e| format!(".{}", e.to_string_lossy()));
    path.with_file_name(format!("{stem}-{suffix}{ext}"))
}

pub(super) fn free_name(path: &Path, suffix: &str) -> PathBuf {
    let mut p = suffixed(path, suffix);
    let mut n = 2;
    while p.exists() {
        p = suffixed(path, &format!("{suffix}-{n}"));
        n += 1;
    }
    p
}

impl RecordWriter {
    pub(super) fn rotate(&mut self) -> io::Result<()> {
        self.file = None;
        let to = free_name(&self.base, &self.day.format("%Y%m%d").to_string());
        std::fs::rename(&self.current, to)?;
        self.current = self.base.clone();
        Ok(())
    }
}
