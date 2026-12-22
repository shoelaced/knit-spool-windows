//! Small size-capped log files: the service's own and the spool's console output.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct RotatingLog {
    path: PathBuf,
    max_bytes: u64,
    file: Mutex<Option<File>>,
}

impl RotatingLog {
    pub fn new(path: PathBuf, max_bytes: u64) -> Self {
        Self {
            path,
            max_bytes,
            file: Mutex::new(None),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn line(&self, text: &str) {
        let mut guard = self.file.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .ok();
        }
        let too_big = guard
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .is_some_and(|m| m.len() > self.max_bytes);
        if too_big {
            *guard = None;
            let _ = std::fs::rename(&self.path, self.path.with_extension("log.1"));
            *guard = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .ok();
        }
        if let Some(f) = guard.as_mut() {
            let _ = writeln!(f, "{} {}", crate::now_rfc3339(), text.trim_end());
        }
    }
}

/// The last `n` lines of a log file, reading no more than its final 256 KiB.
pub fn tail(path: &Path, n: usize) -> Vec<String> {
    let Ok(mut f) = File::open(path) else {
        return Vec::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(256 * 1024);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.lines().collect();
    let skip = lines.len().saturating_sub(n);
    lines[skip..].iter().map(|s| s.to_string()).collect()
}

static SERVICE_LOG: std::sync::OnceLock<RotatingLog> = std::sync::OnceLock::new();

pub fn init_service_log(path: PathBuf) {
    let _ = SERVICE_LOG.set(RotatingLog::new(path, 1024 * 1024));
}

pub fn service_log_path() -> Option<PathBuf> {
    SERVICE_LOG.get().map(|l| l.path().to_path_buf())
}

/// Writes to the service log (and stderr, for console runs).
pub fn info(msg: impl AsRef<str>) {
    let msg = msg.as_ref();
    eprintln!("{msg}");
    if let Some(l) = SERVICE_LOG.get() {
        l.line(msg);
    }
}
