//! Tailscale setup: find the CLI, read its state, keep it running unattended, and publish the
//! spool's loopback port with Funnel. Every command runs as the signed-in user, with fixed
//! arguments; nothing from the page reaches a command line except a validated port number.

use std::process::Stdio;
use std::time::Duration;

use ksw_common::tailscale::{self as serve, PortUse};
use serde::Serialize;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

#[derive(Clone, Debug, Serialize)]
pub struct TsStatus {
    pub installed: bool,
    /// "Running", "NeedsLogin", "Stopped", "NoState", … as Tailscale reports it.
    pub backend_state: Option<String>,
    /// This PC's MagicDNS name, e.g. `my-pc.example.ts.net`.
    pub dns_name: Option<String>,
    pub tailnet: Option<String>,
    /// The account this PC is signed in with, usually an email address.
    pub account: Option<String>,
    pub version: Option<String>,
    /// True when `tailscale status` answered, i.e. Tailscale's background service is running.
    pub answered: bool,
    /// When this PC's Tailscale sign-in (node key) expires; absent if key expiry is turned off.
    pub key_expiry: Option<String>,
    pub key_expired: bool,
}

/// What the tray and the Overview say about Tailscale, once the spool is published through it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Health {
    Ok,
    NotInstalled,
    /// Tailscale's service isn't running, or Tailscale is switched off.
    NotRunning,
    SignedOut,
    Expired,
    /// Tailscale is fine, but Funnel no longer publishes the spool.
    FunnelOff,
    ExpiringSoon {
        days: i64,
    },
}

/// Whether Funnel publishes the spool at `host:port`, forwarding to `local_port`. None if
/// Tailscale didn't answer.
pub async fn funnel_on(host: &str, port: u16, local_port: u16) -> Option<bool> {
    let config = serve_config().await.ok()?;
    Some(serve::is_published(&config, host, port, local_port))
}

/// Everything Tailscale serves or publishes on this PC, this app's entry included.
async fn serve_config() -> Result<serde_json::Value, String> {
    let (ok, out, err) = output(&["serve", "status", "--json"], Duration::from_secs(10)).await?;
    if !ok {
        return Err(clean(
            &err,
            "Tailscale's current sharing settings couldn't be read.",
        ));
    }
    serve::parse_serve_config(&out)
}

/// Warn this many days before the sign-in expires.
pub const WARN_DAYS: i64 = 3;

impl TsStatus {
    pub fn health(&self, now: time::OffsetDateTime) -> Health {
        if !self.installed {
            return Health::NotInstalled;
        }
        let expiry = self.key_expiry.as_deref().and_then(|e| {
            time::OffsetDateTime::parse(e, &time::format_description::well_known::Rfc3339).ok()
        });
        let expired = self.key_expired || expiry.is_some_and(|e| e <= now);
        match self.backend_state.as_deref() {
            _ if !self.answered => Health::NotRunning,
            None | Some("Stopped") | Some("NoState") => Health::NotRunning,
            Some("NeedsLogin") | Some("NeedsMachineAuth") if expired => Health::Expired,
            Some("NeedsLogin") | Some("NeedsMachineAuth") => Health::SignedOut,
            _ if expired => Health::Expired,
            _ => match expiry {
                Some(e) => {
                    let left = e - now;
                    if left <= time::Duration::days(WARN_DAYS) {
                        // Round up, so 30 hours left reads as 2 days.
                        let days = (left.whole_hours() + 23) / 24;
                        Health::ExpiringSoon { days: days.max(1) }
                    } else {
                        Health::Ok
                    }
                }
                None => Health::Ok,
            },
        }
    }
}

fn command(args: &[&str]) -> Option<Command> {
    let mut cmd = Command::new(serve::cli_path()?);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    Some(cmd)
}

async fn output(args: &[&str], timeout: Duration) -> Result<(bool, String, String), String> {
    let mut cmd = command(args).ok_or("Tailscale isn't installed.")?;
    let out = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| "Tailscale didn't respond in time.".to_string())?
        .map_err(|e| format!("couldn't run Tailscale: {e}"))?;
    Ok((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    ))
}

pub async fn status() -> TsStatus {
    let installed = serve::cli_path().is_some();
    let mut s = TsStatus {
        installed,
        backend_state: None,
        dns_name: None,
        tailnet: None,
        account: None,
        version: None,
        answered: false,
        key_expiry: None,
        key_expired: false,
    };
    if !installed {
        return s;
    }
    if let Ok((_, out, _)) = output(&["status", "--json"], Duration::from_secs(10)).await {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&out) {
            s.answered = true;
            s.key_expiry = v["Self"]["KeyExpiry"].as_str().map(str::to_string);
            s.key_expired = v["Self"]["Expired"].as_bool().unwrap_or(false);
            s.backend_state = v["BackendState"].as_str().map(str::to_string);
            s.version = v["Version"]
                .as_str()
                .map(|x| x.split('-').next().unwrap_or(x).to_string());
            s.dns_name = v["Self"]["DNSName"]
                .as_str()
                .map(|d| d.trim_end_matches('.').to_lowercase())
                .filter(|d| ksw_common::config::is_host_name(d));
            s.tailnet = v["CurrentTailnet"]["Name"].as_str().map(str::to_string);
            s.account = account(&v);
        }
    }
    s
}

/// The sign-in name of this PC's own user in `tailscale status --json`.
fn account(status: &serde_json::Value) -> Option<String> {
    let id = status["Self"]["UserID"].as_i64()?.to_string();
    let name = status["User"][&id]["LoginName"].as_str()?;
    (!name.is_empty()).then(|| name.to_string())
}

/// Signs this PC in to Tailscale, or renews a sign-in that is about to expire, and returns the
/// sign-in page's address (Tailscale usually opens it in the browser itself as well).
///
/// A sign-in that works is left alone. Renewing it takes Tailscale offline until the browser part
/// is finished, so doing that when someone has just signed in through Tailscale's own window would
/// undo it if they then closed the page.
///
/// This never uses `tailscale login`, which starts a fresh profile: that would register the PC as
/// a new device with a different address and drop the Funnel setup. A bare `tailscale up` signs the
/// existing profile back in without changing any setting; `--force-reauth` renews a sign-in that
/// still works.
pub async fn sign_in() -> Result<Option<String>, String> {
    let ts = status().await;
    match sign_in_kind(&ts, time::OffsetDateTime::now_utc()) {
        SignIn::NotNeeded => return Ok(None),
        SignIn::Up => {
            return match start_auth(&["up"]).await? {
                Auth::Url(u) => Ok(u),
                Auth::Exited(out) if out.trim().is_empty() => Ok(None),
                Auth::Exited(out) => Err(format!("Tailscale: {}", out.trim())),
            }
        }
        SignIn::Renew => {}
    }
    match start_auth(&["up", "--force-reauth"]).await? {
        Auth::Url(u) => Ok(u),
        Auth::Exited(out) => {
            // Tailscale refuses if this PC has other non-default settings, and prints the same
            // command with those settings spelled out. Run exactly that, and nothing else.
            let Some(args) = suggested_reauth(&out) else {
                return Err(format!("Tailscale: {}", out.trim()));
            };
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            match start_auth(&args).await? {
                Auth::Url(u) => Ok(u),
                Auth::Exited(out) => Err(format!("Tailscale: {}", out.trim())),
            }
        }
    }
}

#[derive(Debug, PartialEq)]
enum SignIn {
    NotNeeded,
    /// Signed out or switched off.
    Up,
    /// Signed in, but expired or about to be.
    Renew,
}

fn sign_in_kind(ts: &TsStatus, now: time::OffsetDateTime) -> SignIn {
    if ts.backend_state.as_deref() != Some("Running") {
        return SignIn::Up;
    }
    match ts.health(now) {
        Health::Expired | Health::ExpiringSoon { .. } => SignIn::Renew,
        _ => SignIn::NotNeeded,
    }
}

/// Signs this PC out, so the next sign-in can use any account. This removes the PC from the old
/// account's network, and the spool's address there stops working.
pub async fn sign_out() -> Result<(), String> {
    let (ok, _, err) = output(&["logout"], Duration::from_secs(30)).await?;
    if ok {
        Ok(())
    } else {
        Err(clean(&err, "Tailscale couldn't sign out."))
    }
}

enum Auth {
    /// The command is waiting for the browser sign-in (address, if it printed one in time).
    Url(Option<String>),
    /// The command finished on its own, with this output.
    Exited(String),
}

/// Runs a Tailscale sign-in command and waits up to 20 seconds for its sign-in address. A command
/// still waiting after that is left to finish in the background, for at most 10 minutes.
async fn start_auth(args: &[&str]) -> Result<Auth, String> {
    let mut cmd = command(args).ok_or("Tailscale isn't installed.")?;
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("couldn't run Tailscale: {e}"))?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    for pipe in [
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
        child.stderr.take().map(|s| Box::new(s) as _),
    ]
    .into_iter()
    .flatten()
    {
        let tx = tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(pipe).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let _ = tx.send(line);
            }
        });
    }
    drop(tx);
    let mut text = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Some(line)) => {
                if let Some(u) = tailscale_url(&line) {
                    tokio::spawn(async move {
                        let _ = tokio::time::timeout(Duration::from_secs(600), child.wait()).await;
                    });
                    return Ok(Auth::Url(Some(u)));
                }
                if text.len() < 4096 {
                    text.push_str(&line);
                    text.push('\n');
                }
            }
            // Both pipes closed: the command has finished.
            Ok(None) => {
                let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
                return Ok(Auth::Exited(text));
            }
            Err(_) => {
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(Duration::from_secs(580), child.wait()).await;
                });
                return Ok(Auth::Url(None));
            }
        }
    }
}

/// The `tailscale up --force-reauth …` command Tailscale suggests when other settings must be
/// repeated, as arguments. Only flags are accepted, and never `--reset`.
fn suggested_reauth(out: &str) -> Option<Vec<String>> {
    let line = out
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("tailscale up ") && l.contains("--force-reauth"))?;
    let args: Vec<String> = line
        .split_whitespace()
        .skip(1)
        .map(str::to_string)
        .collect();
    let flags_ok = args[1..]
        .iter()
        .all(|a| a.starts_with("--") && !a.starts_with("--reset") && a.is_ascii());
    (args.first().map(String::as_str) == Some("up") && flags_ok).then_some(args)
}

/// Keeps Tailscale connected when nobody is signed in to Windows, so the spool is reachable from
/// the moment the PC starts.
pub async fn set_unattended() -> Result<(), String> {
    let (ok, _, err) = output(&["set", "--unattended=true"], Duration::from_secs(20)).await?;
    if ok {
        Ok(())
    } else {
        Err(clean(&err, "Tailscale couldn't switch to unattended mode."))
    }
}

/// Publishes the spool with Funnel and returns the public port used. `current` is the port it is or
/// was published on, and `previous_target` the local port it forwarded to.
///
/// Tailscale may already serve other things on this PC, privately or not. Turning Funnel on makes
/// everything on that public port public, so only a port that is free or holds nothing but this
/// app's own entry is used. If Tailscale's settings can't be read, nothing is changed.
pub async fn publish(
    host: &str,
    current: u16,
    previous_target: u16,
    local_port: u16,
    on_url: impl Fn(String),
) -> Result<u16, String> {
    let config = serve_config().await?;
    // The app's entry may still forward to the local port used before a change in Settings.
    let known = if serve::has_our_entry(&config, host, current, previous_target) {
        previous_target
    } else {
        local_port
    };
    let port = serve::choose_port(&config, current, known).ok_or(
        "Tailscale is already using all three of its public ports (443, 8443 and 10000) for other things on this PC. Free one of them, then try again.",
    )?;
    enable_funnel(port, local_port, on_url).await?;
    if port != current && serve::has_our_entry(&config, host, current, known) {
        // Something else moved in beside the old entry; take ours out and leave theirs.
        remove_entry(current).await?;
    }
    // Approving Funnel can take minutes. If something else was added to the port meanwhile, it
    // must not stay public because of us.
    let now = serve_config().await?;
    if serve::port_use(&now, port, local_port) != PortUse::Ours {
        if serve::has_our_entry(&now, host, port, local_port) {
            remove_entry(port).await?;
        }
        return Err("Tailscale's settings changed while the spool was being published, so it was not published. Check what you share with Tailscale, then try again.".into());
    }
    Ok(port)
}

/// Runs the Funnel command in the background. If Funnel isn't enabled for the tailnet yet,
/// Tailscale prints an approval link and waits; `on_url` receives it so the app can open it.
async fn enable_funnel(port: u16, local_port: u16, on_url: impl Fn(String)) -> Result<(), String> {
    let args = serve::publish_args(port, local_port);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut cmd = command(&args).ok_or("Tailscale isn't installed.")?;
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("couldn't run Tailscale: {e}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let collected = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let watch = |pipe: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>| {
        let collected = std::sync::Arc::clone(&collected);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            let Some(p) = pipe else { return };
            let mut lines = BufReader::new(p).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(mut c) = collected.lock() {
                    c.push_str(&line);
                    c.push('\n');
                }
                if let Some(u) = tailscale_url(&line) {
                    let _ = tx.send(u);
                }
            }
        });
        rx
    };
    let mut rx1 = watch(stdout.map(|s| Box::new(s) as _));
    let mut rx2 = watch(stderr.map(|s| Box::new(s) as _));
    let wait = async {
        loop {
            tokio::select! {
                Some(u) = rx1.recv() => on_url(u),
                Some(u) = rx2.recv() => on_url(u),
                status = child.wait() => return status,
            }
        }
    };
    let status = tokio::time::timeout(Duration::from_secs(900), wait)
        .await
        .map_err(|_| {
            "Funnel wasn't approved within 15 minutes. Try again when you're ready.".to_string()
        })?
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        let out = collected.lock().map(|c| c.clone()).unwrap_or_default();
        Err(clean(&out, "Tailscale couldn't turn on Funnel."))
    }
}

/// Takes the spool off the internet. Only this app's own entry is removed; if it is already gone,
/// there is nothing to do.
pub async fn unpublish(host: &str, port: u16, local_port: u16) -> Result<(), String> {
    let config = serve_config().await?;
    if serve::has_our_entry(&config, host, port, local_port) {
        remove_entry(port).await?;
    }
    Ok(())
}

async fn remove_entry(port: u16) -> Result<(), String> {
    let args = serve::unpublish_args(port);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (ok, _, err) = output(&args, Duration::from_secs(20)).await?;
    if ok {
        Ok(())
    } else {
        Err(clean(&err, "Tailscale couldn't turn off Funnel."))
    }
}

/// Only Tailscale's own sign-in and admin pages are ever opened from Tailscale's output.
fn tailscale_url(line: &str) -> Option<String> {
    line.split_whitespace()
        .find(|w| w.starts_with("https://login.tailscale.com/"))
        .filter(|w| w.bytes().all(|b| b.is_ascii_graphic()))
        .map(str::to_string)
}

fn clean(text: &str, fallback: &str) -> String {
    let t = text.trim();
    if t.is_empty() {
        fallback.to_string()
    } else {
        t.lines()
            .last()
            .unwrap_or(fallback)
            .chars()
            .take(300)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(state: &str, expiry: Option<&str>) -> TsStatus {
        TsStatus {
            installed: true,
            backend_state: Some(state.into()),
            dns_name: None,
            tailnet: None,
            account: None,
            version: None,
            answered: true,
            key_expiry: expiry.map(str::to_string),
            key_expired: false,
        }
    }

    #[test]
    fn reauth_suggestion() {
        let out = "Error: changing settings via 'tailscale up' requires mentioning all\nnon-default flags. To proceed, either re-run your command with --reset or\nuse the command shown below to explicitly mention the current value of\nall non-default settings:\n\n\ttailscale up --force-reauth --unattended\n";
        assert_eq!(
            suggested_reauth(out),
            Some(vec![
                "up".into(),
                "--force-reauth".into(),
                "--unattended".into()
            ])
        );
        assert_eq!(
            suggested_reauth("tailscale up --force-reauth --reset"),
            None
        );
        assert_eq!(suggested_reauth("tailscale up --force-reauth; rm x"), None);
        assert_eq!(suggested_reauth("something else"), None);
    }

    #[test]
    fn health() {
        let now = time::macros::datetime!(2026-12-22 00:00 UTC);
        assert_eq!(ts("Running", None).health(now), Health::Ok);
        assert_eq!(
            ts("Running", Some("2027-06-01T00:00:00Z")).health(now),
            Health::Ok
        );
        assert_eq!(
            ts("Running", Some("2026-12-23T06:00:00Z")).health(now),
            Health::ExpiringSoon { days: 2 }
        );
        assert_eq!(
            ts("Running", Some("2026-12-21T00:00:00Z")).health(now),
            Health::Expired
        );
        assert_eq!(
            ts("NeedsLogin", Some("2026-12-21T00:00:00Z")).health(now),
            Health::Expired
        );
        assert_eq!(ts("NeedsLogin", None).health(now), Health::SignedOut);
        assert_eq!(ts("Stopped", None).health(now), Health::NotRunning);
        let mut down = ts("Running", None);
        down.answered = false;
        assert_eq!(down.health(now), Health::NotRunning);
        down.installed = false;
        assert_eq!(down.health(now), Health::NotInstalled);
    }

    #[test]
    fn a_working_sign_in_is_left_alone() {
        let now = time::macros::datetime!(2026-12-22 00:00 UTC);
        let kind = |state, expiry| sign_in_kind(&ts(state, expiry), now);
        assert_eq!(kind("Running", None), SignIn::NotNeeded);
        assert_eq!(
            kind("Running", Some("2027-06-01T00:00:00Z")),
            SignIn::NotNeeded
        );
        assert_eq!(kind("Running", Some("2026-12-23T00:00:00Z")), SignIn::Renew);
        assert_eq!(kind("Running", Some("2026-12-21T00:00:00Z")), SignIn::Renew);
        for state in ["NeedsLogin", "Stopped", "NoState"] {
            assert_eq!(kind(state, None), SignIn::Up);
        }
    }

    #[test]
    fn signed_in_account() {
        let v = serde_json::json!({
            "Self": { "UserID": 12 },
            "User": { "12": { "LoginName": "a@example.com" }, "13": { "LoginName": "b@example.com" } }
        });
        assert_eq!(account(&v).as_deref(), Some("a@example.com"));
        assert_eq!(account(&serde_json::json!({ "Self": {} })), None);
    }

    #[test]
    fn only_tailscale_urls() {
        assert_eq!(
            tailscale_url("   https://login.tailscale.com/f/funnel?node=abc  "),
            Some("https://login.tailscale.com/f/funnel?node=abc".into())
        );
        assert_eq!(
            tailscale_url("visit https://evil.example/login.tailscale.com/"),
            None
        );
    }
}
