//! Keeps the spool current: checks upstream once a day, waits until a release has been public for
//! the configured number of days, then installs it through the supervisor's switch-with-rollback.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::oneshot;

use crate::app::{lock, App, Cmd, SwitchError};
use crate::logs;
use crate::releases;

const FIRST_CHECK_AFTER: Duration = Duration::from_secs(120);
const CHECK_EVERY: Duration = Duration::from_secs(24 * 3600);
const RECHECK_WHILE_WAITING: Duration = Duration::from_secs(6 * 3600);

pub async fn run(app: Arc<App>) {
    let mut wait = FIRST_CHECK_AFTER;
    loop {
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = app.check_updates.notified() => {}
        }
        let force = app.force_update.swap(false, Ordering::SeqCst);
        wait = match check_once(&app, force).await {
            Outcome::Waiting => RECHECK_WHILE_WAITING,
            _ => CHECK_EVERY,
        };
    }
}

enum Outcome {
    UpToDate,
    Waiting,
    Installed,
    Failed,
}

fn set(app: &App, state: &str, result: Option<String>) {
    let mut l = lock(&app.live);
    l.update.state = state.into();
    l.update.percent = None;
    if result.is_some() {
        l.update.last_result = result;
    }
}

/// Records (or clears) an update that couldn't be installed, which the app shows as a warning.
/// `rejected`: the new version itself didn't work here, so it isn't simply tried again.
fn set_problem(app: &App, problem: Option<String>, rejected: bool) {
    let mut l = lock(&app.live);
    l.update.problem = problem;
    l.update.rejected = rejected;
}

async fn check_once(app: &Arc<App>, force: bool) -> Outcome {
    set(app, "checking", None);
    let rel = match tokio::task::spawn_blocking(releases::latest).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            logs::info(format!("update check failed: {e}"));
            set(app, "error", Some(e));
            return Outcome::Failed;
        }
        Err(e) => {
            set(app, "error", Some(e.to_string()));
            return Outcome::Failed;
        }
    };
    let now = time::OffsetDateTime::now_utc();
    let fmt = |t: time::OffsetDateTime| {
        t.format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default()
    };
    let (auto, soak_days) = {
        let c = lock(&app.config);
        (c.settings.auto_update, c.settings.soak_days)
    };
    let eligible = rel.published_at + time::Duration::days(soak_days as i64);
    let version = rel.version.to_string();
    {
        let mut l = lock(&app.live);
        l.update.latest_version = Some(version.clone());
        l.update.latest_published = Some(fmt(rel.published_at));
        l.update.eligible_at = Some(fmt(eligible));
        l.update.last_checked = Some(fmt(now));
    }
    let (current, bad) = {
        let mut st = lock(&app.state);
        st.last_update_check = Some(fmt(now));
        (st.current.clone(), st.bad_versions.contains(&version))
    };
    app.persist_state();

    let newer = current
        .as_deref()
        .and_then(|c| semver::Version::parse(c).ok())
        .is_none_or(|c| rel.version > c);
    if !newer {
        set(app, "idle", Some("Up to date.".into()));
        set_problem(app, None, false);
        return Outcome::UpToDate;
    }
    if bad && !force {
        let msg = format!("Spool {version} failed to start here before, so it won't be installed automatically. The current version keeps running.");
        set(app, "idle", Some(msg.clone()));
        set_problem(app, Some(msg), true);
        return Outcome::UpToDate;
    }
    if !force && (!auto || now < eligible) {
        let why = if auto {
            format!("Spool {version} is available and will install automatically after a {soak_days}-day waiting period.")
        } else {
            format!("Spool {version} is available. Automatic updates are off.")
        };
        set(app, "waiting", Some(why));
        return Outcome::Waiting;
    }

    if !*app.wanted.borrow() {
        return postponed(app, &version);
    }

    set(
        app,
        "downloading",
        Some(format!("Downloading spool {version}…")),
    );
    let downloads = app.paths.downloads();
    let versions = app.paths.versions();
    let v2 = version.clone();
    let handle = Arc::clone(app);
    let prepared = tokio::task::spawn_blocking(move || {
        let zip = releases::download_verified(&rel, &downloads, |percent| {
            lock(&handle.live).update.percent = Some(percent);
        })?;
        let dir = releases::unpack(&zip, &versions, &v2);
        let _ = std::fs::remove_file(&zip);
        dir
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    if let Err(e) = prepared {
        logs::info(format!("update download failed: {e}"));
        set_problem(
            app,
            Some(format!(
                "Spool {version} couldn't be downloaded and verified: {e}"
            )),
            false,
        );
        set(app, "error", Some(e));
        return Outcome::Failed;
    }

    // The new version validates the current settings before anything is switched.
    let cfg = lock(&app.config).clone();
    if let Err(e) = app.check_config(&version, &cfg).await {
        let msg = format!("Spool {version} doesn't accept the current settings: {e}");
        logs::info(&msg);
        let _ = std::fs::remove_dir_all(app.paths.version_dir(&version));
        set_problem(app, Some(msg.clone()), true);
        set(app, "error", Some(msg));
        return Outcome::Failed;
    }

    set(
        app,
        "installing",
        Some(format!("Installing spool {version}…")),
    );
    let (tx, rx) = oneshot::channel();
    if app
        .cmd
        .send(Cmd::Switch {
            version: version.clone(),
            reply: tx,
        })
        .await
        .is_err()
    {
        return Outcome::Failed;
    }
    match rx.await {
        Ok(Ok(())) => {
            set(app, "idle", Some(format!("Updated to spool {version}.")));
            set_problem(app, None, false);
            Outcome::Installed
        }
        Ok(Err(e)) => {
            let msg = not_installed(&version, &e);
            let rejected = !matches!(e, SwitchError::NotTried(_));
            set_problem(app, Some(msg.clone()), rejected);
            set(app, "error", Some(msg));
            Outcome::Failed
        }
        // Stopped while the update was downloading.
        Err(_) => postponed(app, &version),
    }
}

/// What to tell the person. It only says the previous version is back when that was confirmed.
fn not_installed(version: &str, e: &SwitchError) -> String {
    match e {
        SwitchError::NotTried(why) => format!("Spool {version} wasn't installed: {why}"),
        SwitchError::RolledBack(why) => {
            format!("Spool {version} didn't start, so the previous version was restored. {why}")
        }
        SwitchError::NotRecovered { reason, problem } => format!(
            "Spool {version} didn't start, and the previous version couldn't be started right away, so the app kept trying: {problem} (Update: {reason})"
        ),
    }
}

/// Installing an update starts the spool, so a stopped one is left alone.
fn postponed(app: &App, version: &str) -> Outcome {
    set(
        app,
        "waiting",
        Some(format!(
            "Spool {version} is available and can be installed once the spool is started again."
        )),
    );
    Outcome::Waiting
}
