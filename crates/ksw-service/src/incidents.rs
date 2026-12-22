//! The incident log: crashes and restarts of the spool, the service and the tray app, and
//! Tailscale dropping out. Capped like the other logs (256 KiB, plus one older file), and counted
//! over the last hour and day so the app can warn when they pile up.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ksw_common::ipc::{Stability, TrayIncident};

use crate::logs::RotatingLog;

const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// Reports from the tray beyond this many an hour are dropped, so nothing can flood the log.
const TRAY_REPORTS_PER_HOUR: usize = 60;

#[derive(Default)]
struct Counts {
    spool_crashes: VecDeque<Instant>,
    tunnel_drops: VecDeque<Instant>,
    app_crashes: VecDeque<Instant>,
    tray_reports: VecDeque<Instant>,
    last: Option<String>,
}

pub struct Incidents {
    log: RotatingLog,
    counts: Mutex<Counts>,
}

fn prune(q: &mut VecDeque<Instant>, keep: Duration) {
    while q.front().is_some_and(|t| t.elapsed() > keep) {
        q.pop_front();
    }
}

fn within(q: &VecDeque<Instant>, d: Duration) -> u32 {
    q.iter().filter(|t| t.elapsed() <= d).count() as u32
}

impl Incidents {
    pub fn new(logs_dir: &Path) -> Self {
        Self {
            log: RotatingLog::new(logs_dir.join("incidents.log"), 256 * 1024),
            counts: Mutex::new(Counts::default()),
        }
    }

    pub fn path(&self) -> &Path {
        self.log.path()
    }

    fn write(&self, c: &mut Counts, text: &str) {
        self.log.line(text);
        c.last = Some(format!("{} {}", crate::now_rfc3339(), text));
    }

    pub fn spool_crashed(&self, text: &str) {
        let mut c = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        prune(&mut c.spool_crashes, DAY);
        c.spool_crashes.push_back(Instant::now());
        self.write(&mut c, &format!("spool crashed: {text}"));
    }

    pub fn note(&self, text: &str) {
        let mut c = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        self.write(&mut c, text);
    }

    pub fn tray(&self, incident: TrayIncident) {
        let mut c = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        prune(&mut c.tray_reports, HOUR);
        if c.tray_reports.len() >= TRAY_REPORTS_PER_HOUR {
            return;
        }
        c.tray_reports.push_back(Instant::now());
        let text = match incident {
            TrayIncident::AppRestartedAfterCrash => {
                prune(&mut c.app_crashes, DAY);
                c.app_crashes.push_back(Instant::now());
                "tray app: restarted after it stopped unexpectedly"
            }
            TrayIncident::TailscaleStopped => {
                prune(&mut c.tunnel_drops, DAY);
                c.tunnel_drops.push_back(Instant::now());
                "tunnel: Tailscale stopped or was switched off"
            }
            TrayIncident::TailscaleBack => "tunnel: Tailscale is running again",
            TrayIncident::PhonesBlocked => {
                "tunnel: the public address couldn't reach the spool (phones blocked)"
            }
            TrayIncident::PhonesReachable => "tunnel: phones can reach the spool again",
        };
        self.write(&mut c, text);
    }

    pub fn stability(&self, disk_free_bytes: Option<u64>) -> Stability {
        let c = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = Stability {
            spool_crashes_last_hour: within(&c.spool_crashes, HOUR),
            spool_crashes_last_day: within(&c.spool_crashes, DAY),
            tunnel_drops_last_hour: within(&c.tunnel_drops, HOUR),
            app_crashes_last_day: within(&c.app_crashes, DAY),
            last_incident: c.last.clone(),
            disk_free_bytes,
            warning: None,
        };
        s.compute_warning();
        s
    }
}

/// Free bytes on the drive holding `path`.
#[cfg(windows)]
pub fn disk_free(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

#[cfg(not(windows))]
pub fn disk_free(_path: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_caps() {
        let dir = std::env::temp_dir().join(format!("ksw-inc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let inc = Incidents::new(&dir);
        for _ in 0..3 {
            inc.spool_crashed("exit code 1");
        }
        let s = inc.stability(Some(10 * 1024 * 1024 * 1024));
        assert_eq!(s.spool_crashes_last_hour, 3);
        assert!(s.warning.unwrap().contains("crashed"));
        for _ in 0..100 {
            inc.tray(TrayIncident::TailscaleStopped);
        }
        let s = inc.stability(Some(100));
        assert_eq!(s.tunnel_drops_last_hour, TRAY_REPORTS_PER_HOUR as u32);
        assert!(s.warning.unwrap().contains("drive"));
        let logged = std::fs::read_to_string(inc.path()).unwrap();
        assert_eq!(logged.lines().count(), 3 + TRAY_REPORTS_PER_HOUR);
        let _ = std::fs::remove_dir_all(dir);
    }
}
