//! The tray's watch over everything outside the service: Tailscale, Funnel, and whether phones
//! can really reach the spool. Runs every 5 minutes (or on demand from the Overview), keeps the
//! result for the tray and the window, reports changes to the incident log, and shows a Windows
//! notification when the Tailscale sign-in expires. notices.rs has the other notifications.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use ksw_common::ipc::{Request, SpoolState, Status, TrayIncident};
use serde::Serialize;
use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt as _;

use crate::reach::{self, Reach};
use crate::tailscale::{self, Health};

/// How often the tray checks. One `tailscale status` call plus one small HTTPS request: a
/// fraction of a second and a few MB of memory while they run.
pub const EVERY: Duration = Duration::from_secs(5 * 60);
/// Sooner while phones can't get through, so that it clears soon after it works again.
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// Back to `EVERY` after this many failures in a row: about 15 minutes of retries.
const RETRIES: u32 = 30;
/// A new public address can take up to 10 minutes to appear in public DNS, and needs its first
/// certificate. Until this long after publishing, a failure only means it isn't ready yet.
const STARTING_UP: Duration = Duration::from_secs(15 * 60);
/// A check someone is waiting for tries once more after this before it reports a failure.
const SECOND_TRY: Duration = Duration::from_secs(3);

/// What the Overview and the tray show.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Connectivity {
    pub tailscale: Option<Health>,
    /// The check from outside; None when it couldn't run (the spool or Tailscale is down).
    pub reach: Option<Reach>,
    /// A VPN app found running when phones are blocked, e.g. "Windscribe".
    pub vpn: Option<String>,
}

#[derive(Default)]
pub struct Watch {
    pub now: Mutex<Connectivity>,
    last_run: Mutex<Option<Instant>>,
    /// Consecutive failed checks from outside; red only from the second, to ride out blips.
    fails: Mutex<u32>,
    /// Consecutive checks that found Tailscale down.
    downs: Mutex<u32>,
    /// When this app last published the spool.
    published: Mutex<Option<Instant>>,
}

fn wait_after(fails: u32) -> Duration {
    if (1..=RETRIES).contains(&fails) {
        RETRY_AFTER
    } else {
        EVERY
    }
}

/// What to show after a failed check from outside, or None to keep what was shown before.
fn failed(detail: &str, fails: u32, since_published: Option<Duration>) -> Option<Reach> {
    let detail = detail.to_string();
    if since_published.is_some_and(|t| t < STARTING_UP) {
        Some(Reach::Starting { detail })
    } else if fails >= 2 {
        Some(Reach::Blocked { detail })
    } else {
        None
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Watch {
    pub fn due(&self) -> bool {
        let fails = *lock(&self.fails);
        let wait = wait_after(fails.max(*lock(&self.downs)));
        lock(&self.last_run).is_none_or(|t| t.elapsed() >= wait)
    }

    /// The spool was just published, maybe at a new address. What was known before is out of date.
    pub fn just_published(&self) {
        self.clear();
        *lock(&self.published) = Some(Instant::now());
    }

    /// Forgets the last results, so the next check runs as soon as there is something to check.
    pub fn clear(&self) {
        *lock(&self.last_run) = None;
        *lock(&self.now) = Connectivity::default();
        *lock(&self.fails) = 0;
        *lock(&self.downs) = 0;
    }

    pub fn snapshot(&self) -> Connectivity {
        lock(&self.now).clone()
    }
}

async fn report(incident: TrayIncident) {
    let _ = crate::client::call(&Request::ReportIncident { incident }).await;
}

pub fn notify(app: &AppHandle, title: &str, body: &str) {
    let _ = app.notification().builder().title(title).body(body).show();
}

/// Runs every check now. `manual` (someone is looking at the Overview) makes sure of a failure from
/// outside straight away instead of at the next check.
pub async fn run(app: &AppHandle, status: &Status, manual: bool) -> Connectivity {
    let watch = app.state::<Watch>();
    // While the spool is stopped on purpose, what Tailscale does is no problem to report.
    let host = status
        .public_host
        .clone()
        .filter(|_| status.spool_state != SpoolState::Stopped);
    let Some(host) = host else {
        watch.clear();
        return Connectivity::default();
    };
    *lock(&watch.last_run) = Some(Instant::now());
    let before = watch.snapshot();

    let ts = tailscale::status().await;
    let mut health = ts.health(time::OffsetDateTime::now_utc());
    if matches!(health, Health::Ok | Health::ExpiringSoon { .. })
        && tailscale::funnel_on(&host, status.public_port, status.public_target).await
            == Some(false)
    {
        health = Health::FunnelOff;
    }

    {
        let mut downs = lock(&watch.downs);
        *downs = match health {
            Health::Ok | Health::ExpiringSoon { .. } => 0,
            _ => downs.saturating_add(1),
        };
    }

    let was_down = matches!(before.tailscale, Some(Health::NotRunning));
    let is_down = matches!(health, Health::NotRunning);
    if is_down && !was_down {
        report(TrayIncident::TailscaleStopped).await;
    } else if was_down && !is_down {
        report(TrayIncident::TailscaleBack).await;
    }
    expiry_notice(app, &health, ts.key_expiry.as_deref());

    // The check from outside only means something when everything it passes through is up.
    let can_test = status.spool_state == SpoolState::Running
        && matches!(health, Health::Ok | Health::ExpiringSoon { .. });
    let (reach, vpn) = if can_test {
        let (h, port) = (host.clone(), status.public_port);
        let r = check_outside(&h, port).await;
        let r = if manual && matches!(r, Reach::Blocked { .. }) && *lock(&watch.fails) == 0 {
            *lock(&watch.fails) = 1;
            tokio::time::sleep(SECOND_TRY).await;
            check_outside(&h, port).await
        } else {
            r
        };
        let shown = match &r {
            Reach::Blocked { detail } | Reach::Starting { detail } => {
                let fails = {
                    let mut fails = lock(&watch.fails);
                    *fails = fails.saturating_add(1);
                    *fails
                };
                let since = lock(&watch.published).map(|t| t.elapsed());
                failed(detail, fails, since).or(before.reach.clone())
            }
            Reach::Ok => {
                *lock(&watch.fails) = 0;
                Some(r.clone())
            }
            Reach::Unknown { .. } => Some(r.clone()),
        };
        let blocked_now = matches!(shown, Some(Reach::Blocked { .. }));
        let blocked_before = matches!(before.reach, Some(Reach::Blocked { .. }));
        let vpn = if blocked_now {
            tokio::task::spawn_blocking(running_vpn)
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        if blocked_now && !blocked_before {
            report(TrayIncident::PhonesBlocked).await;
        } else if blocked_before && matches!(shown, Some(Reach::Ok)) {
            report(TrayIncident::PhonesReachable).await;
        }
        (shown, vpn)
    } else {
        *lock(&watch.fails) = 0;
        (None, None)
    };

    let c = Connectivity {
        tailscale: Some(health),
        reach,
        vpn,
    };
    *lock(&watch.now) = c.clone();
    c
}

async fn check_outside(host: &str, port: u16) -> Reach {
    let host = host.to_string();
    tauri::async_runtime::spawn_blocking(move || reach::check(&host, port))
        .await
        .unwrap_or(Reach::Unknown {
            detail: "the check didn't finish".into(),
        })
}

/// One Windows notification per sign-in when it is about to expire, and one once it has, across
/// restarts of the app.
fn expiry_notice(app: &AppHandle, health: &Health, key_expiry: Option<&str>) {
    let (key, title, body) = match health {
        Health::ExpiringSoon { days } => (
            "soon",
            "Tailscale sign-in expires soon",
            format!(
                "In {days} day{}. Sign in to Tailscale again so phones can keep reaching your spool.",
                if *days == 1 { "" } else { "s" }
            ),
        ),
        Health::Expired => (
            "expired",
            "Tailscale sign-in has expired",
            "Phones can't reach your spool until you sign in to Tailscale again.".to_string(),
        ),
        _ => return,
    };
    let mark = format!("{key} {}", key_expiry.unwrap_or("-"));
    let file = app
        .path()
        .app_config_dir()
        .ok()
        .map(|d| d.join("tailscale-notified"));
    let seen = file
        .as_ref()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .is_some_and(|s| s.trim() == mark);
    if !seen {
        notify(app, title, &body);
        if let Some(f) = file {
            if let Some(dir) = f.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(f, mark);
        }
    }
}

/// VPN apps known to get in the way, by process name (lowercase) and the name people know.
const VPNS: &[(&str, &str)] = &[
    ("windscribe.exe", "Windscribe"),
    ("windscribeservice.exe", "Windscribe"),
    ("nordvpn.exe", "NordVPN"),
    ("nordvpn-service.exe", "NordVPN"),
    ("expressvpn.exe", "ExpressVPN"),
    ("expressvpnservice.exe", "ExpressVPN"),
    ("protonvpn.exe", "Proton VPN"),
    ("protonvpnservice.exe", "Proton VPN"),
    ("protonvpn.client.exe", "Proton VPN"),
    ("mullvad-daemon.exe", "Mullvad VPN"),
    ("surfshark.exe", "Surfshark"),
    ("surfshark.service.exe", "Surfshark"),
    ("pia-service.exe", "Private Internet Access"),
    ("cyberghost.exe", "CyberGhost"),
    ("tunnelbear.exe", "TunnelBear"),
    ("hsscp.exe", "Hotspot Shield"),
];

/// The first known VPN app that is running, if any.
fn running_vpn() -> Option<String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let system32 = std::path::PathBuf::from(
            std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()),
        )
        .join("System32");
        let out = std::process::Command::new(system32.join("tasklist.exe"))
            .args(["/FO", "CSV", "/NH"])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
        let names: Vec<&str> = text
            .lines()
            .filter_map(|l| l.split(',').next())
            .map(|n| n.trim_matches('"'))
            .collect();
        VPNS.iter()
            .find(|(exe, _)| names.contains(exe))
            .map(|(_, name)| name.to_string())
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Reports a crash of the tray app itself: a marker file exists only while the app runs, so
/// finding one from the current Windows session at startup means the app didn't close properly.
/// A marker from before the PC last started is a shutdown, not a crash.
pub async fn check_unclean_exit(app: &AppHandle) {
    let Some(marker) = app
        .path()
        .app_local_data_dir()
        .ok()
        .map(|d| d.join("running"))
    else {
        return;
    };
    let crashed = std::fs::metadata(&marker)
        .and_then(|m| m.modified())
        .ok()
        .is_some_and(|written| written > boot_time());
    if crashed {
        report(TrayIncident::AppRestartedAfterCrash).await;
    }
    if let Some(dir) = marker.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&marker, b"");
}

pub fn clean_exit(app: &AppHandle) {
    if let Ok(d) = app.path().app_local_data_dir() {
        let _ = std::fs::remove_file(d.join("running"));
    }
}

/// How long ago Windows started.
pub fn uptime() -> Duration {
    #[cfg(windows)]
    let up = Duration::from_millis(unsafe {
        windows_sys::Win32::System::SystemInformation::GetTickCount64()
    });
    #[cfg(not(windows))]
    let up = std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
        .map(Duration::from_secs_f64)
        .unwrap_or_default();
    up
}

fn boot_time() -> std::time::SystemTime {
    std::time::SystemTime::now()
        .checked_sub(uptime())
        .unwrap_or(std::time::UNIX_EPOCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_address_is_starting_up_not_blocked() {
        let detail = || "no answer".to_string();
        let blocked = Some(Reach::Blocked { detail: detail() });
        let starting = Some(Reach::Starting { detail: detail() });
        let minutes = |m: u64| Some(Duration::from_secs(m * 60));
        assert_eq!(failed("no answer", 1, minutes(1)), starting);
        assert_eq!(failed("no answer", 9, minutes(14)), starting);
        assert_eq!(failed("no answer", 9, minutes(15)), blocked);
        assert_eq!(failed("no answer", 1, None), None);
        assert_eq!(failed("no answer", 2, None), blocked);
    }

    #[test]
    fn checks_again_soon_after_a_failure() {
        assert_eq!(wait_after(0), EVERY);
        assert_eq!(wait_after(1), RETRY_AFTER);
        assert_eq!(wait_after(RETRIES), RETRY_AFTER);
        assert_eq!(wait_after(RETRIES + 1), EVERY);
    }
}
