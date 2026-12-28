//! Answers the tray's requests on the control channel.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use ksw_common::config::{self, ConfigFile};
use ksw_common::ipc::{Request, Response, SettingsView, SpoolState};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

use crate::app::{lock, App, Cmd};
use crate::logs;
use crate::state;

/// Serves one client connection: newline-delimited JSON, each line bounded in size.
pub async fn serve<S: AsyncRead + AsyncWrite + Unpin>(app: Arc<App>, stream: S) {
    let (r, mut w) = tokio::io::split(stream);
    let mut reader = BufReader::new(r);
    loop {
        let mut line = Vec::new();
        let mut limited = (&mut reader).take(ksw_common::ipc::MAX_LINE_BYTES as u64 + 1);
        match limited.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if line.len() > ksw_common::ipc::MAX_LINE_BYTES {
            return;
        }
        let resp = match serde_json::from_slice::<Request>(&line) {
            Ok(req) => handle(&app, req).await,
            Err(e) => Response::Error {
                message: format!("bad request: {e}"),
            },
        };
        let mut out = serde_json::to_vec(&resp).unwrap_or_default();
        out.push(b'\n');
        if w.write_all(&out).await.is_err() {
            return;
        }
    }
}

use tokio::io::AsyncReadExt;

fn ok<T: serde::Serialize>(v: T) -> Response {
    Response::Ok {
        data: serde_json::to_value(v).unwrap_or_default(),
    }
}

fn err(m: impl Into<String>) -> Response {
    Response::Error { message: m.into() }
}

pub(crate) async fn handle(app: &Arc<App>, req: Request) -> Response {
    match req {
        Request::Status => ok(app.status()),
        Request::GetSettings => {
            let c = lock(&app.config).clone();
            ok(SettingsView {
                settings: c.settings,
                token: c.token,
                token_next: c.token_next,
            })
        }
        Request::SaveSettings { settings } => {
            if let Err(e) = config::validate(&settings) {
                return err(e);
            }
            let _one_at_a_time = app.config_change.lock().await;
            let mut next = lock(&app.config).clone();
            let needs_restart = restart_needed(&next, &settings);
            next.settings = settings;
            apply_config(app, next, needs_restart).await
        }
        Request::RotateToken => {
            let _one_at_a_time = app.config_change.lock().await;
            let mut next = lock(&app.config).clone();
            if next.token_next.is_none() {
                next.token_next = Some(ksw_common::random_token());
            }
            apply_config(app, next, true).await
        }
        Request::FinishTokenRotation => {
            let _one_at_a_time = app.config_change.lock().await;
            let mut next = lock(&app.config).clone();
            let Some(new) = next.token_next.take() else {
                return err("No token change is in progress.");
            };
            next.token = new;
            apply_config(app, next, true).await
        }
        Request::Restart => {
            // A stopped spool only has to start.
            if app.wanted.send_replace(true) {
                let _ = app.cmd.send(Cmd::Restart).await;
            }
            ok(())
        }
        Request::Stop => {
            app.wanted.send_replace(false);
            wait_until_stopped(app).await;
            ok(())
        }
        Request::Start => {
            app.wanted.send_replace(true);
            ok(())
        }
        Request::CheckForUpdates => {
            app.check_updates.notify_one();
            ok(())
        }
        Request::InstallUpdateNow => {
            app.force_update.store(true, Ordering::SeqCst);
            app.check_updates.notify_one();
            ok(())
        }
        Request::Logs { lines } => {
            let n = lines.clamp(1, 2000);
            let service = logs::service_log_path()
                .map(|p| logs::tail(&p, n))
                .unwrap_or_default();
            let spool = logs::tail(app.spool_log.path(), n);
            let incidents = logs::tail(app.incidents.path(), n);
            ok(serde_json::json!({ "service": service, "spool": spool, "incidents": incidents }))
        }
        Request::ReportIncident { incident } => {
            app.incidents.tray(incident);
            ok(serde_json::Value::Null)
        }
    }
}

/// Answers once the spool has stopped, usually at once. An update that is being installed finishes
/// first, which can take minutes, so that isn't waited for: the spool stops right after it.
async fn wait_until_stopped(app: &App) {
    for _ in 0..100 {
        if matches!(
            lock(&app.live).spool_state,
            SpoolState::Stopped | SpoolState::Updating
        ) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Settings the spool reads at startup need a restart; the host name and the update policy don't.
fn restart_needed(old: &ConfigFile, new: &config::Settings) -> bool {
    let o = &old.settings;
    o.port != new.port
        || o.heap_mb != new.heap_mb
        || o.storage_mb != new.storage_mb
        || o.max_conversations != new.max_conversations
        || o.pow_bits != new.pow_bits
        || o.extra_env != new.extra_env
}

/// Validates with the running version's `check`, saves, and restarts the spool when needed. The
/// caller holds `config_change`.
async fn apply_config(app: &Arc<App>, next: ConfigFile, restart: bool) -> Response {
    if restart {
        let current = lock(&app.state).current.clone();
        if let Some(v) = current {
            if let Err(e) = app.check_config(&v, &next).await {
                return err(format!("The spool refused these settings: {e}"));
            }
        }
    }
    // The restart would have to wait for the update, and until then the old settings (or an access
    // key that was just turned off) would still be in use.
    if restart && matches!(lock(&app.live).spool_state, SpoolState::Updating) {
        return err("A spool update is being installed. Try again in a few minutes.");
    }
    if let Err(e) = state::save_config(&app.paths, &next) {
        return err(format!("Couldn't save settings: {e}"));
    }
    *lock(&app.config) = next;
    // A stopped spool stays stopped, and reads the new settings when it starts.
    let restart = restart && *app.wanted.borrow();
    if restart {
        // Already now, so nothing takes the old process for one running with the new settings.
        app.set_live(SpoolState::Restarting, None);
        let _ = app.cmd.send(Cmd::Restart).await;
    }
    logs::info(if restart {
        "settings saved; restarting the spool"
    } else {
        "settings saved"
    });
    ok(())
}

/// The listener: a locked-down named pipe on Windows, a private Unix socket elsewhere (tests).
#[cfg(not(windows))]
pub async fn listen(app: Arc<App>) {
    use std::os::unix::fs::PermissionsExt;
    let path = app.paths.control_socket();
    let _ = std::fs::remove_file(&path);
    let listener = match tokio::net::UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            logs::info(format!("couldn't open the control socket: {e}"));
            return;
        }
    };
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    loop {
        if let Ok((s, _)) = listener.accept().await {
            tokio::spawn(serve(Arc::clone(&app), s));
        }
    }
}

#[cfg(windows)]
fn create_instance(
    sd: &crate::winsec::SecurityDescriptor,
    first: bool,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    use tokio::net::windows::named_pipe::ServerOptions;
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    let mut sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.as_ptr(),
        bInheritHandle: 0,
    };
    // SAFETY: `sa` and the descriptor it points to outlive the call.
    unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .max_instances(8)
            .create_with_security_attributes_raw(
                ksw_common::PIPE_NAME,
                &mut sa as *mut _ as *mut core::ffi::c_void,
            )
    }
}

#[cfg(windows)]
pub async fn listen(app: Arc<App>) {
    // Deny network logons outright; SYSTEM and Administrators full control; interactive (console)
    // users read/write. Remote clients are also rejected at the pipe level. The service's own
    // account needs full control too: Windows checks the existing pipe's ACL each time the service
    // creates the next instance, so without it only the first client could ever connect.
    let me = match crate::winsec::current_user_sid() {
        Ok(sid) => format!("(A;;GA;;;{sid})"),
        Err(e) => {
            logs::info(format!("couldn't read the service's own account: {e}"));
            String::new()
        }
    };
    let sd = match crate::winsec::SecurityDescriptor::from_sddl(&format!(
        "D:P(D;;GA;;;NU)(A;;GA;;;SY)(A;;GA;;;BA){me}(A;;GRGW;;;IU)"
    )) {
        Ok(sd) => sd,
        Err(e) => {
            logs::info(format!(
                "couldn't build the pipe's security descriptor: {e}"
            ));
            return;
        }
    };
    let mut first = true;
    loop {
        let server = create_instance(&sd, first);
        let server = match server {
            Ok(s) => s,
            Err(e) => {
                // If another process grabbed the name first, never serve beside it.
                logs::info(format!("couldn't create the control pipe: {e}"));
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                continue;
            }
        };
        first = false;
        if server.connect().await.is_ok() {
            tokio::spawn(serve(Arc::clone(&app), server));
        }
    }
}
