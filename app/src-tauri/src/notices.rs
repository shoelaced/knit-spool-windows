//! Which problems are worth a Windows notification, and when. The tray icon and the Overview show
//! every problem at once; a notification interrupts, so it is only for what needs the person:
//!
//! - It has to last a few minutes. Restarts and short drops fix themselves.
//! - One per kind of problem, and another only once that has been fine for an hour. Tailscale being
//!   off and the public address not answering are the same kind: phones can't get through.
//! - None while the person is in the app, in the first minutes after Windows starts, or for what
//!   they did themselves with Stop or Exit.
//!
//! A firewall problem and an update that will be tried again show only in the tray and the window.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ksw_common::ipc::{SpoolState, Status, LOW_DISK_BYTES};
use tauri::{AppHandle, Manager};

use crate::reach::Reach;
use crate::tailscale::Health;
use crate::watch::{self, Connectivity};

/// How long a problem has to last.
const LASTS: Duration = Duration::from_secs(3 * 60);
/// How long it has to be fine before the same kind counts as a new problem.
const FINE_AGAIN: Duration = Duration::from_secs(60 * 60);
/// Tailscale and the spool are still starting this soon after Windows.
const AFTER_START: Duration = Duration::from_secs(5 * 60);
/// The tray looks every few seconds, so a longer gap means that the PC was asleep.
const ASLEEP: Duration = Duration::from_secs(2 * 60);
/// After the app is opened again, what it already said counts for this long.
const REMEMBER_SECS: i64 = 24 * 60 * 60;
/// This many crashes in an hour.
const KEEPS_CRASHING: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Kind {
    Spool,
    Unreachable,
    Drive,
    Update,
}

const KINDS: [(Kind, &str); 4] = [
    (Kind::Spool, "spool"),
    (Kind::Unreachable, "unreachable"),
    (Kind::Drive, "drive"),
    (Kind::Update, "update"),
];

#[derive(Debug, PartialEq)]
struct Notice {
    kind: Kind,
    title: &'static str,
    body: String,
}

/// The most important problem that deserves a notification if it lasts, in the tray's order.
fn problem(s: &Status, c: &Connectivity) -> Option<Notice> {
    let notice = |kind, title, body: &str| {
        Some(Notice {
            kind,
            title,
            body: body.into(),
        })
    };
    // Setup says what is wrong itself.
    if !s.setup_complete {
        return None;
    }
    match s.spool_state {
        SpoolState::Stopped | SpoolState::Updating => return None,
        SpoolState::Failed | SpoolState::Starting | SpoolState::Restarting => {
            return notice(
                Kind::Spool,
                "Your spool isn't running",
                "Phones can't connect. Open Knit Spool to see what's wrong.",
            )
        }
        SpoolState::Running => {}
    }
    if s.stability.spool_crashes_last_hour >= KEEPS_CRASHING {
        return notice(
            Kind::Spool,
            "Your spool keeps stopping",
            "It restarts by itself, but phones lose their connection each time. Open Knit Spool for details.",
        );
    }
    if s.public_host.is_some() {
        let unreachable =
            |body: &str| notice(Kind::Unreachable, "Phones can't reach your spool", body);
        match &c.tailscale {
            Some(Health::NotInstalled) => {
                return unreachable(
                    "Tailscale isn't installed any more. Open Knit Spool to set it up again.",
                )
            }
            Some(Health::NotRunning) => {
                return unreachable(
                    "Tailscale is switched off or isn't running. Open Tailscale to connect again.",
                )
            }
            Some(Health::SignedOut) => {
                return unreachable("Tailscale is signed out. Open Knit Spool to sign in again.")
            }
            Some(Health::FunnelOff) => {
                return unreachable(
                    "Tailscale Funnel was switched off. Open Knit Spool to turn it back on.",
                )
            }
            // `watch` has its own notices about the sign-in expiring.
            Some(Health::Expired) => return None,
            Some(Health::Ok | Health::ExpiringSoon { .. }) | None => {}
        }
        if let Some(Reach::Blocked { .. }) = &c.reach {
            return match &c.vpn {
                Some(v) => unreachable(&format!(
                    "{v} is running and may be blocking them. Open Knit Spool for details."
                )),
                None => {
                    unreachable("Its public address isn't answering. Open Knit Spool for details.")
                }
            };
        }
    }
    if s.stability
        .disk_free_bytes
        .is_some_and(|f| f < LOW_DISK_BYTES)
    {
        return notice(
            Kind::Drive,
            "Your drive is nearly full",
            "The spool may stop saving messages. Free up some space.",
        );
    }
    if s.update.rejected {
        return notice(
            Kind::Update,
            "A spool update didn't work",
            "Your spool went back to the version it had, so phones can still connect. Open Knit Spool for details.",
        );
    }
    None
}

#[derive(Default)]
struct Memory {
    /// The current problem, and since when it has been there without a break.
    since: Option<(Kind, Instant)>,
    /// Kinds already mentioned, and when they were last seen.
    told: HashMap<Kind, Instant>,
    looked: Option<Instant>,
}

impl Memory {
    /// Whether to show a notification for `kind`, the current problem, now.
    fn due(&mut self, kind: Option<Kind>, in_app: bool, now: Instant) -> bool {
        let asleep = self.looked.is_some_and(|t| now - t > ASLEEP);
        self.looked = Some(now);
        if asleep {
            // Whatever is wrong right after waking up gets its few minutes again.
            self.since = None;
        }
        self.told
            .retain(|k, seen| Some(*k) == kind || now.duration_since(*seen) < FINE_AGAIN);
        let Some(kind) = kind else {
            self.since = None;
            return false;
        };
        let since = match self.since {
            Some((k, t)) if k == kind => t,
            _ => {
                self.since = Some((kind, now));
                now
            }
        };
        if let Some(seen) = self.told.get_mut(&kind) {
            *seen = now;
            return false;
        }
        if in_app || now - since < LASTS {
            return false;
        }
        self.told.insert(kind, now);
        true
    }
}

#[derive(Default)]
pub struct Notices(Mutex<Option<Memory>>);

/// Call each time the tray has looked. `status` is None while the service doesn't answer, which has
/// its own notice.
pub fn look(app: &AppHandle, status: Option<&Status>, c: &Connectivity) {
    let state = app.state::<Notices>();
    let mut memory = state.0.lock().unwrap_or_else(|e| e.into_inner());
    let memory = memory.get_or_insert_with(|| Memory {
        told: load(app),
        ..Default::default()
    });
    let found = status
        .filter(|_| watch::uptime() >= AFTER_START)
        .and_then(|s| problem(s, c));
    let in_app = app
        .get_webview_window("main")
        .is_some_and(|w| w.is_focused().unwrap_or(false));
    if memory.due(found.as_ref().map(|n| n.kind), in_app, Instant::now()) {
        if let Some(n) = found {
            watch::notify(app, n.title, &n.body);
            save(app, n.kind);
        }
    }
}

fn file(app: &AppHandle) -> Option<PathBuf> {
    let dir = app.path().app_config_dir().ok()?;
    Some(dir.join("problems-notified"))
}

fn unix_now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// The kinds in `text` ("kind unix-time" lines) that were mentioned in the last day.
fn recent(text: &str, now: i64) -> Vec<(Kind, i64)> {
    text.lines()
        .filter_map(|l| {
            let (name, at) = l.trim().split_once(' ')?;
            let (kind, _) = KINDS.iter().find(|(_, n)| *n == name)?;
            let at: i64 = at.parse().ok()?;
            // A time in the future means the PC's clock was wrong then.
            (at <= now && now - at < REMEMBER_SECS).then_some((*kind, at))
        })
        .collect()
}

fn load(app: &AppHandle) -> HashMap<Kind, Instant> {
    let text = file(app)
        .and_then(|f| std::fs::read_to_string(f).ok())
        .unwrap_or_default();
    let now = Instant::now();
    recent(&text, unix_now())
        .into_iter()
        .map(|(k, _)| (k, now))
        .collect()
}

/// Remembers the notification, so that opening the app again doesn't repeat it.
fn save(app: &AppHandle, kind: Kind) {
    let Some(f) = file(app) else { return };
    let now = unix_now();
    let mut told = recent(&std::fs::read_to_string(&f).unwrap_or_default(), now);
    told.retain(|(k, _)| *k != kind);
    told.push((kind, now));
    let text: String = told
        .iter()
        .filter_map(|(k, at)| {
            let (_, name) = KINDS.iter().find(|(kind, _)| kind == k)?;
            Some(format!("{name} {at}\n"))
        })
        .collect();
    if let Some(dir) = f.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(f, text);
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOK: u64 = 15;

    /// Looks every 15 seconds from `from` to `to` (in minutes), and returns the minutes at which a
    /// notification was shown.
    fn watch(m: &mut Memory, start: Instant, from: u64, to: u64, kind: Option<Kind>) -> Vec<u64> {
        (from * 60..to * 60)
            .step_by(LOOK as usize)
            .filter(|s| m.due(kind, false, start + Duration::from_secs(*s)))
            .map(|s| s / 60)
            .collect()
    }

    #[test]
    fn short_problems_stay_quiet() {
        let (mut m, t) = (Memory::default(), Instant::now());
        for i in 0..10 {
            let at = i * 5;
            assert!(watch(&mut m, t, at, at + 2, Some(Kind::Spool)).is_empty());
            assert!(watch(&mut m, t, at + 2, at + 5, None).is_empty());
        }
    }

    #[test]
    fn a_lasting_problem_is_mentioned_once() {
        let (mut m, t) = (Memory::default(), Instant::now());
        assert_eq!(
            watch(&mut m, t, 0, 48 * 60, Some(Kind::Unreachable)),
            vec![3]
        );
    }

    #[test]
    fn coming_and_going_is_one_problem() {
        let (mut m, t) = (Memory::default(), Instant::now());
        assert_eq!(watch(&mut m, t, 0, 10, Some(Kind::Unreachable)), vec![3]);
        watch(&mut m, t, 10, 60, None);
        assert!(watch(&mut m, t, 60, 70, Some(Kind::Unreachable)).is_empty());
        // Fine for an hour, so this is a new one.
        watch(&mut m, t, 70, 131, None);
        assert_eq!(
            watch(&mut m, t, 131, 140, Some(Kind::Unreachable)),
            vec![134]
        );
    }

    #[test]
    fn waking_up_starts_the_clock_again() {
        let (mut m, t) = (Memory::default(), Instant::now());
        watch(&mut m, t, 0, 1, Some(Kind::Unreachable));
        // Eight hours of sleep, and Tailscale is back two minutes later.
        assert!(watch(&mut m, t, 480, 482, Some(Kind::Unreachable)).is_empty());
        assert!(watch(&mut m, t, 482, 490, None).is_empty());
    }

    #[test]
    fn waits_until_the_person_leaves_the_app() {
        let (mut m, t) = (Memory::default(), Instant::now());
        for s in (0..600).step_by(3) {
            assert!(!m.due(Some(Kind::Spool), true, t + Duration::from_secs(s)));
        }
        assert!(m.due(Some(Kind::Spool), false, t + Duration::from_secs(603)));
    }

    fn status() -> Status {
        serde_json::from_value(serde_json::json!({
            "service_version": "1", "spool_state": "running", "port": 9470,
            "public_host": "my-pc.example.ts.net", "setup_complete": true,
            "lifetime": {}, "update": { "state": "idle" }, "rotating_token": false,
        }))
        .unwrap()
    }

    fn with(tailscale: Health) -> Connectivity {
        Connectivity {
            tailscale: Some(tailscale),
            ..Default::default()
        }
    }

    fn kind(s: &Status, c: &Connectivity) -> Option<Kind> {
        problem(s, c).map(|n| n.kind)
    }

    #[test]
    fn what_deserves_a_notification() {
        let ok = with(Health::Ok);
        assert_eq!(kind(&status(), &ok), None);
        for h in [
            Health::NotInstalled,
            Health::NotRunning,
            Health::SignedOut,
            Health::FunnelOff,
        ] {
            assert_eq!(kind(&status(), &with(h)), Some(Kind::Unreachable));
        }
        assert_eq!(kind(&status(), &with(Health::Expired)), None);

        let mut s = status();
        s.spool_state = SpoolState::Failed;
        assert_eq!(kind(&s, &ok), Some(Kind::Spool));
        s.setup_complete = false;
        assert_eq!(kind(&s, &ok), None);
        // Stopped by the person, whatever else is wrong.
        let mut s = status();
        s.spool_state = SpoolState::Stopped;
        s.stability.disk_free_bytes = Some(1);
        assert_eq!(kind(&s, &with(Health::NotRunning)), None);

        let mut s = status();
        s.stability.disk_free_bytes = Some(LOW_DISK_BYTES - 1);
        assert_eq!(kind(&s, &ok), Some(Kind::Drive));
        // A download that is tried again tomorrow needs nobody.
        let mut s = status();
        s.update.problem = Some("couldn't be downloaded".into());
        assert_eq!(kind(&s, &ok), None);
        s.update.rejected = true;
        assert_eq!(kind(&s, &ok), Some(Kind::Update));
    }

    #[test]
    fn remembers_for_a_day() {
        let now = 1_800_000_000;
        let text = format!(
            "spool {}\nunreachable {}\ndrive {}\nother 5\nupdate soon\n",
            now - 60,
            now - REMEMBER_SECS,
            now + 60
        );
        assert_eq!(recent(&text, now), vec![(Kind::Spool, now - 60)]);
    }
}
