//! Updates to this app itself (the service updates the spool). The tray looks for a new version
//! in the background and reminds the person once a day until it's installed. It never installs by
//! itself: the installer is per-machine, so Windows asks for permission first.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt as _;
use tauri_plugin_updater::UpdaterExt as _;

/// How often to look for a new version: one small file from the project's GitHub releases.
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// Sooner after a failed check, such as at sign-in before the network is up.
const RETRY_AFTER: Duration = Duration::from_secs(15 * 60);
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);
const REMIND_EVERY_SECS: i64 = 24 * 60 * 60;
/// Only remind someone who is at the PC. Many of these PCs stay on day and night, and a
/// notification at 3 AM would go unseen, then repeat at 3 AM the next day.
const AT_THE_PC: Duration = Duration::from_secs(2 * 60);

#[derive(Default)]
pub struct AppUpdate {
    /// The newer version found by the last check that worked.
    available: Mutex<Option<String>>,
    next_check: Mutex<Option<Instant>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Looks for a newer version, and tells the window what it found.
async fn check(app: &AppHandle) -> Result<Option<String>, String> {
    let state = app.state::<AppUpdate>();
    *lock(&state.next_check) = Some(Instant::now() + RETRY_AFTER);
    let updater = app.updater().map_err(|e| e.to_string())?;
    let found = tokio::time::timeout(CHECK_TIMEOUT, updater.check())
        .await
        .map_err(|_| "Couldn't check for app updates: no answer from GitHub.".to_string())?
        .map_err(|e| format!("Couldn't check for app updates: {e}"))?
        .map(|u| u.version);
    *lock(&state.next_check) = Some(Instant::now() + CHECK_EVERY);
    *lock(&state.available) = found.clone();
    let _ = app.emit("app-update", &found);
    Ok(found)
}

/// The window's check. It shows an update in a banner, which counts as today's reminder.
pub async fn check_from_window(app: &AppHandle) -> Result<Option<String>, String> {
    let found = check(app).await?;
    if let Some(version) = &found {
        remember_reminder(app, version);
    }
    Ok(found)
}

/// Runs for as long as the tray does.
pub async fn watch(app: AppHandle) {
    loop {
        let state = app.state::<AppUpdate>();
        let due = lock(&state.next_check).is_none_or(|t| Instant::now() >= t);
        if due {
            let _ = check(&app).await;
        }
        let available = lock(&state.available).clone();
        if let Some(version) = available {
            let last = reminder_file(&app).and_then(|f| std::fs::read_to_string(f).ok());
            if reminder_due(last.as_deref(), &version, now()) && idle_time() < AT_THE_PC {
                let _ = app
                    .notification()
                    .builder()
                    .title("A Knit Spool update is ready")
                    .body(format!("Open Knit Spool to install version {version}."))
                    .show();
                remember_reminder(&app, &version);
            }
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// Holds "version unix-time" of the last reminder, so restarting the PC doesn't repeat it.
fn reminder_file(app: &AppHandle) -> Option<PathBuf> {
    let dir = app.path().app_config_dir().ok()?;
    Some(dir.join("app-update-reminded"))
}

fn remember_reminder(app: &AppHandle, version: &str) {
    if let Some(f) = reminder_file(app) {
        if let Some(dir) = f.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(f, format!("{version} {}", now()));
    }
}

/// Once a day for the same version, and at once for a version not mentioned yet.
fn reminder_due(last: Option<&str>, version: &str, now: i64) -> bool {
    let Some((seen, at)) = last.and_then(|l| l.trim().split_once(' ')) else {
        return true;
    };
    let Ok(at) = at.parse::<i64>() else {
        return true;
    };
    // A time in the future means the PC's clock was wrong then.
    seen != version || at > now || now - at >= REMIND_EVERY_SECS
}

/// How long since the last key press or mouse move.
fn idle_time() -> Duration {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::GetTickCount;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: `info` is a valid LASTINPUTINFO with its size set.
        if unsafe { GetLastInputInfo(&mut info) } == 0 {
            return Duration::ZERO;
        }
        // Both are 32-bit millisecond counters that wrap together.
        let ticks = unsafe { GetTickCount() };
        Duration::from_millis(ticks.wrapping_sub(info.dwTime).into())
    }
    #[cfg(not(windows))]
    {
        Duration::ZERO
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    #[test]
    fn reminds_once_a_day() {
        let at = |secs_ago: i64| format!("0.2.0 {}", NOW - secs_ago);
        assert!(reminder_due(None, "0.2.0", NOW));
        assert!(!reminder_due(Some(&at(0)), "0.2.0", NOW));
        assert!(!reminder_due(
            Some(&at(REMIND_EVERY_SECS - 1)),
            "0.2.0",
            NOW
        ));
        assert!(reminder_due(Some(&at(REMIND_EVERY_SECS)), "0.2.0", NOW));
    }

    #[test]
    fn a_newer_version_does_not_wait() {
        let last = format!("0.2.0 {NOW}");
        assert!(reminder_due(Some(&last), "0.2.1", NOW));
    }

    #[test]
    fn a_bad_record_does_not_silence_reminders() {
        assert!(reminder_due(Some(""), "0.2.0", NOW));
        assert!(reminder_due(Some("0.2.0 soon"), "0.2.0", NOW));
        let future = format!("0.2.0 {}", NOW + 1000);
        assert!(reminder_due(Some(&future), "0.2.0", NOW));
    }
}
