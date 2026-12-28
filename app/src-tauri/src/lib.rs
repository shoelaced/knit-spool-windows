//! The Knit Spool tray app: a tray icon that shows whether the spool is running, and a window for
//! first-run setup, live statistics, sharing the spool with phones, and settings.
//!
//! The app holds no secrets of its own and runs as the signed-in user. Everything about the spool
//! goes through the service's control pipe; Tailscale is driven through its own CLI.

mod appupdate;
mod client;
mod notices;
mod reach;
mod tailscale;
mod tsinstall;
mod watch;
mod winservice;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use ksw_common::config::Settings;
use ksw_common::ipc::{NetworkGuard, Request, SettingsView, SpoolState, Status};
use serde::Serialize;
use tauri::image::Image;
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{
    AppHandle, Emitter, Manager, RunEvent, Theme, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent,
};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_notification::NotificationExt as _;
use tauri_plugin_opener::OpenerExt as _;

use winservice::Down;

const TRAY_RUNNING: &[u8] = include_bytes!("../icons/tray-running.png");
const TRAY_ERROR: &[u8] = include_bytes!("../icons/tray-error.png");
const TRAY_STOPPED: &[u8] = include_bytes!("../icons/tray-stopped.png");
const TRAY_WARNING: &[u8] = include_bytes!("../icons/tray-warning.png");

#[derive(Default)]
struct TrayState {
    icon: Mutex<Option<TrayIcon>>,
    last_kind: Mutex<&'static str>,
    /// Whether the person has been told that the service needs help, until it answers again.
    service_notice: Mutex<bool>,
}

/// Tailscale, Funnel and the check from outside, for the Overview. `refresh` checks now (the
/// Overview's button and the first paint) instead of using the tray's last 5-minute result.
#[tauri::command]
async fn connectivity(app: AppHandle, refresh: bool) -> Res<watch::Connectivity> {
    if refresh {
        let status = call::<Status>(Request::Status).await?;
        return Ok(watch::run(&app, &status, true).await);
    }
    Ok(app.state::<watch::Watch>().snapshot())
}

type Res<T> = Result<T, String>;

async fn call<T: serde::de::DeserializeOwned>(req: Request) -> Res<T> {
    let v = client::call(&req).await?;
    serde_json::from_value(v).map_err(|e| format!("unexpected answer from the service: {e}"))
}

// ---- commands: the spool ----

/// The service's answer, or why there is none.
async fn status_or_why(app: &AppHandle) -> Result<Status, Down> {
    let missing = app.state::<winservice::Missing>();
    match call::<Status>(Request::Status).await {
        Ok(s) => {
            missing.answered();
            Ok(s)
        }
        Err(_) => Err(missing.why()),
    }
}

#[derive(Serialize)]
struct ServiceStatus {
    status: Option<Status>,
    down: Option<Down>,
}

#[tauri::command]
async fn service_status(app: AppHandle) -> ServiceStatus {
    let (status, down) = match status_or_why(&app).await {
        Ok(s) => (Some(s), None),
        Err(d) => (None, Some(d)),
    };
    ServiceStatus { status, down }
}

/// Starts the service again; Windows asks for permission.
#[tauri::command]
async fn start_service() -> Res<()> {
    tauri::async_runtime::spawn_blocking(winservice::start)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_settings() -> Res<Settings> {
    let v: SettingsView = call(Request::GetSettings).await?;
    Ok(v.settings)
}

#[tauri::command]
async fn save_settings(settings: Settings) -> Res<()> {
    ksw_common::config::validate(&settings)?;
    call::<serde_json::Value>(Request::SaveSettings { settings })
        .await
        .map(|_| ())
}

#[tauri::command]
async fn restart_spool() -> Res<()> {
    call::<serde_json::Value>(Request::Restart)
        .await
        .map(|_| ())
}

/// Stops the spool and leaves the service running, so Windows doesn't ask for permission.
#[tauri::command]
async fn stop_spool() -> Res<()> {
    call::<serde_json::Value>(Request::Stop).await.map(|_| ())
}

#[tauri::command]
async fn start_spool() -> Res<()> {
    call::<serde_json::Value>(Request::Start).await.map(|_| ())
}

#[tauri::command]
async fn check_updates() -> Res<()> {
    call::<serde_json::Value>(Request::CheckForUpdates)
        .await
        .map(|_| ())
}

#[tauri::command]
async fn install_update_now() -> Res<()> {
    call::<serde_json::Value>(Request::InstallUpdateNow)
        .await
        .map(|_| ())
}

#[tauri::command]
async fn rotate_token() -> Res<()> {
    call::<serde_json::Value>(Request::RotateToken)
        .await
        .map(|_| ())
}

#[tauri::command]
async fn finish_token_rotation() -> Res<()> {
    call::<serde_json::Value>(Request::FinishTokenRotation)
        .await
        .map(|_| ())
}

#[tauri::command]
async fn get_logs(lines: usize) -> Res<serde_json::Value> {
    call(Request::Logs {
        lines: lines.min(2000),
    })
    .await
}

#[derive(Serialize)]
struct Connection {
    /// `wss://host/spool/v1?k=token`, for pasting into Knit.
    url: String,
    /// The one-tap relay invite link.
    invite: String,
    /// The invite as an SVG QR code.
    qr_svg: String,
    rotating: bool,
}

/// What a phone needs to add this spool. While a token change is in progress, the new token.
#[tauri::command]
async fn connection_info() -> Res<Option<Connection>> {
    let v: SettingsView = call(Request::GetSettings).await?;
    let Some(address) = v.settings.public_address() else {
        return Ok(None);
    };
    let token = v.token_next.clone().unwrap_or(v.token);
    let url = ksw_common::invite::spool_url(&address, &token);
    let invite = ksw_common::invite::mint(&url)?;
    let code = qrcode::QrCode::with_error_correction_level(invite.as_bytes(), qrcode::EcLevel::M)
        .map_err(|e| e.to_string())?;
    let qr_svg = code
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(240, 240)
        .quiet_zone(true)
        .dark_color(qrcode::render::svg::Color("#12101B"))
        .light_color(qrcode::render::svg::Color("#FFFFFF"))
        .build();
    Ok(Some(Connection {
        url,
        invite,
        qr_svg,
        rotating: v.token_next.is_some(),
    }))
}

// ---- commands: Tailscale ----

#[derive(Serialize)]
struct TailscaleSetup {
    #[serde(flatten)]
    status: tailscale::TsStatus,
    /// The spool's public address, if Tailscale publishes the spool there right now.
    published: Option<String>,
}

/// How far the Tailscale part of setup is, from what Tailscale itself says now.
#[tauri::command]
async fn tailscale_setup() -> Res<TailscaleSetup> {
    let status = tailscale::status().await;
    let mut published = None;
    if status.backend_state.as_deref() == Some("Running") {
        let s = get_settings().await?;
        if let (Some(host), Some(address)) = (&s.public_host, s.public_address()) {
            // After signing in with another account this PC has another name, and the old one is
            // no longer its address.
            if status.dns_name.as_deref() == Some(host)
                && tailscale::funnel_on(host, s.public_port, s.published_local_port()).await
                    == Some(true)
            {
                published = Some(address);
            }
        }
    }
    Ok(TailscaleSetup { status, published })
}

/// Installs Tailscale with winget (Windows asks for permission), and tells the page how far along
/// it is. An error says what to do next.
#[tauri::command]
async fn tailscale_install(app: AppHandle) -> Res<()> {
    tauri::async_runtime::spawn_blocking(move || {
        tsinstall::install(|step| {
            let _ = app.emit("tailscale-install", step);
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn tailscale_login(app: AppHandle) -> Res<()> {
    if let Some(url) = tailscale::sign_in().await? {
        let _ = app.opener().open_url(url, None::<&str>);
    }
    Ok(())
}

#[tauri::command]
async fn tailscale_sign_out() -> Res<()> {
    tailscale::sign_out().await
}

/// Waits for the spool to run on the port in the settings, and returns that port. The service has
/// confirmed that the spool itself is what answers there, so nothing else can be published by
/// mistake (for example when the chosen port belongs to another program).
async fn wait_for_spool() -> Res<u16> {
    for _ in 0..180 {
        let s = call::<Status>(Request::Status).await?;
        match s.spool_state {
            SpoolState::Running if s.listening_port == Some(s.port) => return Ok(s.port),
            SpoolState::Stopped => {
                return Err(
                    "The spool is stopped, so it wasn't published. Start it on the Overview first."
                        .into(),
                )
            }
            SpoolState::Failed => {
                return Err(format!(
                    "The spool isn't running, so it wasn't published. {}",
                    s.message.unwrap_or_default()
                )
                .trim()
                .to_string())
            }
            _ => tokio::time::sleep(Duration::from_millis(500)).await,
        }
    }
    Err(
        "The spool is taking too long to start, so it wasn't published. Try again in a minute."
            .into(),
    )
}

/// Unattended mode, then Funnel to the spool's port, then the public address saved in the settings.
#[tauri::command]
async fn tailscale_publish(app: AppHandle) -> Res<String> {
    let ts = tailscale::status().await;
    if ts.backend_state.as_deref() != Some("Running") {
        return Err("Sign in to Tailscale first.".into());
    }
    let host = ts.dns_name.ok_or(
        "Tailscale didn't report this PC's name. Turn on MagicDNS in the Tailscale admin console.",
    )?;
    // Without unattended mode Tailscale disconnects when nobody is signed in to Windows. Not fatal:
    // the spool still works whenever someone is signed in, and the page says what's missing.
    if let Err(e) = tailscale::set_unattended().await {
        let _ = app.emit("tailscale-warning", format!("Tailscale stays connected only while you're signed in to Windows. To fix that, turn on \"Run unattended\" in Tailscale's tray menu. ({e})"));
    }
    let local_port = wait_for_spool().await?;
    let settings: Settings = get_settings().await?;
    let handle = app.clone();
    let public_port = tailscale::publish(
        &host,
        settings.public_port,
        settings.published_local_port(),
        local_port,
        move |url| {
            let _ = handle.emit("tailscale-approval", url.clone());
            let _ = handle.opener().open_url(url, None::<&str>);
        },
    )
    .await?;
    // Read again: approving Funnel can take minutes, and other settings may have changed.
    let mut settings: Settings = get_settings().await?;
    settings.public_host = Some(host);
    settings.public_port = public_port;
    settings.public_target = Some(local_port);
    let address = settings.public_address().unwrap_or_default();
    save_settings(settings).await?;
    app.state::<watch::Watch>().just_published();
    Ok(address)
}

#[tauri::command]
async fn tailscale_unpublish() -> Res<()> {
    let mut settings: Settings = get_settings().await?;
    if let Some(host) = &settings.public_host {
        tailscale::unpublish(host, settings.public_port, settings.published_local_port()).await?;
    }
    settings.public_host = None;
    settings.public_target = None;
    save_settings(settings).await
}

/// Reaches the spool through its public address, the way a phone would.
#[tauri::command]
async fn verify_public() -> Res<bool> {
    let settings: Settings = get_settings().await?;
    let host = settings
        .public_host
        .ok_or("No public address is set up yet.")?;
    let port = settings.public_port;
    let r = tauri::async_runtime::spawn_blocking(move || reach::check(&host, port))
        .await
        .map_err(|e| e.to_string())?;
    match r {
        reach::Reach::Ok => Ok(true),
        reach::Reach::Blocked { detail }
        | reach::Reach::Starting { detail }
        | reach::Reach::Unknown { detail } => {
            Err(format!("Phones can't reach the spool yet: {detail}"))
        }
    }
}

// ---- commands: the app ----

#[tauri::command]
fn autostart_enabled(app: AppHandle) -> bool {
    app.autolaunch().is_enabled().unwrap_or(false)
}

/// Remembers the "start at login" choice in the user's app data. An upgrade that uninstalls the
/// old version first also removes the login entry, so the app puts it back on its next launch.
fn autostart_marker(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path()
        .app_config_dir()
        .ok()
        .map(|d| d.join("start-at-login"))
}

#[tauri::command]
fn set_autostart(app: AppHandle, enabled: bool) -> Res<()> {
    let a = app.autolaunch();
    if enabled { a.enable() } else { a.disable() }.map_err(|e| e.to_string())?;
    if let Some(m) = autostart_marker(&app) {
        if enabled {
            if let Some(dir) = m.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&m, b"");
        } else {
            let _ = std::fs::remove_file(&m);
        }
    }
    Ok(())
}

fn restore_autostart(app: &AppHandle) {
    let wanted = autostart_marker(app).is_some_and(|m| m.exists());
    let a = app.autolaunch();
    if wanted && !a.is_enabled().unwrap_or(true) {
        let _ = a.enable();
    }
}

/// Opens one of the license texts the installer puts beside the app.
fn open_license(app: &AppHandle, name: &str) -> Res<()> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let file = exe.with_file_name("licenses").join(name);
    if !file.is_file() {
        return Err(format!(
            "{name} is missing. Reinstall the app to get it back."
        ));
    }
    app.opener()
        .open_path(file.to_string_lossy(), None::<&str>)
        .map_err(|e| e.to_string())
}

/// Opens one of a fixed set of pages in the default browser, or a license text in the default text
/// viewer; the page can't name arbitrary URLs or files.
#[tauri::command]
fn open_page(app: AppHandle, page: String, url: Option<String>) -> Res<()> {
    match page.as_str() {
        "license" => return open_license(&app, "LICENSE.txt"),
        "notices" => return open_license(&app, "THIRD-PARTY-NOTICES.txt"),
        _ => {}
    }
    let target = match page.as_str() {
        "tailscale_download" => "https://tailscale.com/download/windows".to_string(),
        "tailscale_admin" => "https://login.tailscale.com/admin/machines".to_string(),
        "knit" => "https://github.com/getknit/knit".to_string(),
        "spool" => "https://github.com/getknit/knit-spool".to_string(),
        "project" => "https://github.com/shoelaced/knit-spool-windows".to_string(),
        "releases" => "https://github.com/shoelaced/knit-spool-windows/releases".to_string(),
        "spool_releases" => "https://github.com/getknit/knit-spool/releases".to_string(),
        "security" => "https://github.com/shoelaced/knit-spool-windows/security".to_string(),
        "tailscale_approval" => url
            .filter(|u| {
                u.starts_with("https://login.tailscale.com/")
                    && u.bytes().all(|b| b.is_ascii_graphic())
            })
            .ok_or("not a Tailscale link")?,
        _ => return Err("unknown page".into()),
    };
    app.opener()
        .open_url(target, None::<&str>)
        .map_err(|e| e.to_string())
}

/// Gives the title bar the colors chosen in Settings: "light", "dark", or empty to follow Windows.
/// The page keeps the choice and applies it to itself.
#[tauri::command]
fn set_theme(window: WebviewWindow, theme: String) -> Res<()> {
    let theme = match theme.as_str() {
        "light" => Some(Theme::Light),
        "dark" => Some(Theme::Dark),
        _ => None,
    };
    window.set_theme(theme).map_err(|e| e.to_string())
}

/// Whether the Settings page has changes that weren't saved.
#[derive(Default)]
struct Unsaved(AtomicBool);

#[tauri::command]
fn set_unsaved(app: AppHandle, unsaved: bool) {
    app.state::<Unsaved>().0.store(unsaved, Ordering::SeqCst);
}

/// Closes the window once the page has asked about unsaved changes.
#[tauri::command]
fn close_window(window: WebviewWindow) -> Res<()> {
    window.destroy().map_err(|e| e.to_string())
}

#[derive(Serialize)]
struct AppInfo {
    version: String,
}

#[tauri::command]
fn app_info(app: AppHandle) -> AppInfo {
    AppInfo {
        version: app.package_info().version.to_string(),
    }
}

#[tauri::command]
async fn check_app_update(app: AppHandle) -> Res<Option<String>> {
    appupdate::check_from_window(&app).await
}

#[tauri::command]
async fn install_app_update(app: AppHandle) -> Res<()> {
    use tauri_plugin_updater::UpdaterExt;
    let updater = app.updater().map_err(|e| e.to_string())?;
    let Some(update) = updater.check().await.map_err(|e| e.to_string())? else {
        return Err("No app update is available.".into());
    };
    // The installer verifies the update's signature before running it.
    let (mut done, mut told) = (0u64, None);
    update
        .download_and_install(
            |chunk, size| {
                done += chunk as u64;
                let percent = size
                    .filter(|s| *s > 0)
                    .map(|s| (done * 100 / s).min(100) as u8);
                if percent != told {
                    told = percent;
                    let _ = app.emit("app-update-progress", percent);
                }
            },
            || {
                let _ = app.emit("app-update-downloaded", ());
            },
        )
        .await
        .map_err(|e| e.to_string())
}

// ---- window and tray ----

fn show_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("Knit Spool")
        .inner_size(1000.0, 720.0)
        // Small enough to fit on the screen at the display scales people with low vision use. The
        // page rearranges itself for narrow windows.
        .min_inner_size(480.0, 400.0)
        .prevent_overflow()
        .center()
        // Ctrl with plus, minus, 0 or the mouse wheel.
        .zoom_hotkeys_enabled(true)
        .build();
    if let Ok(w) = built {
        let _ = w.set_focus();
    }
}

fn tray_image(kind: &str) -> Option<Image<'static>> {
    let bytes = match kind {
        "running" => TRAY_RUNNING,
        "error" => TRAY_ERROR,
        "stopped" => TRAY_STOPPED,
        _ => TRAY_WARNING,
    };
    Image::from_bytes(bytes).ok().map(|i| i.to_owned())
}

/// The tray's mark and tooltip: "running" (no mark), "stopped" (grey square, on purpose), "warning"
/// (amber triangle) or "error" (red circle with a bar, phones are blocked). The shapes differ so
/// that nobody has to tell the colours apart. The Overview's own wording lives in app.js and follows the same order.
fn describe(status: &Result<Status, Down>, c: &watch::Connectivity) -> (&'static str, String) {
    use tailscale::Health;
    let warn = |t: &str| ("warning", format!("Knit Spool: {t}"));
    let s = match status {
        Err(Down::Waiting) => return warn("please wait for the service to start…"),
        Err(_) => return warn("the background service isn't running; open the app for details"),
        Ok(s) => s,
    };
    match s.spool_state {
        SpoolState::Running => {}
        SpoolState::Starting => return warn("starting…"),
        SpoolState::Restarting => return warn("restarting…"),
        SpoolState::Updating => return warn("installing an update…"),
        SpoolState::Stopped => return ("stopped", "Knit Spool: stopped".into()),
        SpoolState::Failed => return warn("the spool isn't running; open the app for details"),
    }
    match s.network {
        NetworkGuard::FirewallOff => {
            return warn("Windows Firewall is off; open the app for details")
        }
        NetworkGuard::RuleMissing => {
            return warn("a firewall rule is missing; open the app for details")
        }
        NetworkGuard::Protected | NetworkGuard::Unknown => {}
    }
    if s.public_host.is_none() {
        return warn("running, not published yet");
    }
    match &c.tailscale {
        Some(Health::NotInstalled) => {
            return warn("phones can't reach it: Tailscale isn't installed")
        }
        Some(Health::NotRunning) => return warn("phones can't reach it: Tailscale isn't running"),
        Some(Health::SignedOut) | Some(Health::Expired) => {
            return warn("phones can't reach it: sign in to Tailscale again")
        }
        Some(Health::FunnelOff) => return warn("phones can't reach it: Tailscale Funnel is off"),
        _ => {}
    }
    if let Some(reach::Reach::Blocked { .. }) = &c.reach {
        let why = match &c.vpn {
            Some(v) => format!("phones are blocked ({v} is running)"),
            None => "phones can't reach it; open the app for details".into(),
        };
        return ("error", format!("Knit Spool: {why}"));
    }
    if let Some(reach::Reach::Starting { .. }) = &c.reach {
        return warn("the public address is still starting up");
    }
    if let Some(Health::ExpiringSoon { days }) = &c.tailscale {
        return warn(&format!(
            "Tailscale sign-in expires in {days} day{}",
            if *days == 1 { "" } else { "s" }
        ));
    }
    if s.conversations_full() {
        return warn("no room for new conversations; open the app for details");
    }
    if s.update.problem.is_some() {
        return warn("a spool update couldn't be installed");
    }
    if s.stability
        .disk_free_bytes
        .is_some_and(|f| f < ksw_common::ipc::LOW_DISK_BYTES)
    {
        return warn("your drive is nearly full");
    }
    if s.stability.warning.is_some() {
        return warn("keeps crashing or dropping; open the app for details");
    }
    let phones = s.metrics.as_ref().map(|m| m.connections).unwrap_or(0);
    let noun = if phones == 1 { "phone" } else { "phones" };
    (
        "running",
        format!("Knit Spool: running · {phones} {noun} connected"),
    )
}

/// One Windows notification when the service needs help. None while it is still on its way, and
/// none when someone stopped it or turned it off themselves.
fn service_notice(app: &AppHandle, status: &Result<Status, Down>) {
    let state = app.state::<TrayState>();
    let mut told = state
        .service_notice
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match status {
        Ok(_) => *told = false,
        Err(Down::NotStarted | Down::Failed | Down::Stuck) if !*told => {
            *told = true;
            watch::notify(
                app,
                "Your spool isn't running",
                "Its background service didn't start. Open Knit Spool to start it.",
            );
        }
        Err(_) => {}
    }
}

async fn tray_loop(app: AppHandle) {
    watch::check_unclean_exit(&app).await;
    loop {
        let status = status_or_why(&app).await;
        service_notice(&app, &status);
        let w = app.state::<watch::Watch>();
        match &status {
            // Checked as soon as it runs.
            Ok(s) if s.spool_state == SpoolState::Starting => {}
            Ok(s) if s.public_host.is_some() && s.spool_state != SpoolState::Stopped => {
                if w.due() {
                    watch::run(&app, s, false).await;
                }
            }
            _ => w.clear(),
        }
        let c = w.snapshot();
        notices::look(&app, status.as_ref().ok(), &c);
        let (kind, tip) = describe(&status, &c);
        let state = app.state::<TrayState>();
        if let Some(tray) = state.icon.lock().ok().and_then(|g| g.clone()) {
            let _ = tray.set_tooltip(Some(&tip));
            let mut last = state.last_kind.lock().unwrap_or_else(|e| e.into_inner());
            if *last != kind {
                *last = kind;
                let _ = tray.set_icon(tray_image(kind));
            }
        }
        // Poll the service often only while the window is open.
        let open = app.get_webview_window("main").is_some();
        tokio::time::sleep(if open {
            Duration::from_secs(3)
        } else {
            Duration::from_secs(15)
        })
        .await;
    }
}

/// Exists from "Exit" until the app is opened again.
fn exit_marker(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path()
        .app_local_data_dir()
        .ok()
        .map(|d| d.join("exited"))
}

/// "Exit" in the tray menu: stops the spool, then closes the app.
async fn stop_and_exit(app: AppHandle) {
    if let Some(m) = exit_marker(&app) {
        let _ = std::fs::write(m, b"");
    }
    // An error means the service isn't answering, and the person still wants the app closed.
    let _ = stop_spool().await;
    app.exit(0);
}

/// Opening the app after "Exit" starts the spool again. One stopped with the Overview's button
/// stays stopped.
async fn start_after_exit(app: &AppHandle) {
    let Some(m) = exit_marker(app).filter(|m| m.exists()) else {
        return;
    };
    let _ = std::fs::remove_file(m);
    // If the service isn't up yet, it starts the spool itself.
    let _ = start_spool().await;
}

fn build_tray(app: &AppHandle) -> tauri::Result<TrayIcon> {
    let open = MenuItemBuilder::with_id("open", "Open Knit Spool").build(app)?;
    let share = MenuItemBuilder::with_id("share", "Connect a phone…").build(app)?;
    let restart = MenuItemBuilder::with_id("restart", "Restart spool").build(app)?;
    let quit =
        MenuItemBuilder::with_id("quit", "Hide tray icon (the spool keeps running)").build(app)?;
    let exit = MenuItemBuilder::with_id("exit", "Exit (stops the spool)").build(app)?;
    let menu = MenuBuilder::new(app)
        .items(&[&open, &share])
        .separator()
        .items(&[&restart])
        .separator()
        .items(&[&quit, &exit])
        .build()?;
    let mut builder = TrayIconBuilder::with_id("main")
        .tooltip("Knit Spool")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_window(app),
            "share" => {
                show_window(app);
                let _ = app.emit("navigate", "share");
            }
            "restart" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    // Without the service, the window says what to do instead.
                    if restart_spool().await.is_err() {
                        show_window(&app);
                    }
                });
            }
            "quit" => app.exit(0),
            "exit" => {
                tauri::async_runtime::spawn(stop_and_exit(app.clone()));
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_window(tray.app_handle());
            }
        });
    if let Some(img) = tray_image("warning") {
        builder = builder.icon(img);
    }
    builder.build(app)
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            show_window(app)
        }))
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .args(["--tray"])
                .build(),
        )
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(Unsaved::default())
        .manage(winservice::Missing::default())
        .manage(TrayState::default())
        .manage(watch::Watch::default())
        .manage(notices::Notices::default())
        .manage(appupdate::AppUpdate::default())
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                // Only once: closing it again closes it, even if the page doesn't answer.
                if window.state::<Unsaved>().0.swap(false, Ordering::SeqCst) {
                    api.prevent_close();
                    let _ = window.unminimize();
                    let _ = window.set_focus();
                    let _ = window.emit("close-asked", ());
                }
            }
        })
        .setup(|app| {
            let handle = app.handle().clone();
            restore_autostart(&handle);
            let tray = build_tray(&handle)?;
            *app.state::<TrayState>().icon.lock().unwrap() = Some(tray);
            let reopened = handle.clone();
            tauri::async_runtime::spawn(async move {
                start_after_exit(&reopened).await;
                tray_loop(reopened).await;
            });
            tauri::async_runtime::spawn(appupdate::watch(handle.clone()));
            // Clicking any of the app's notifications opens the Overview, which has the details.
            let clicked = handle.clone();
            handle.notification().on_action(move |_| {
                show_window(&clicked);
                let _ = clicked.emit("navigate", "overview");
            })?;
            // Open the window on a normal launch, and on a login launch while setup isn't finished.
            let at_login = std::env::args().any(|a| a == "--tray");
            tauri::async_runtime::spawn(async move {
                if !at_login {
                    return show_window(&handle);
                }
                // At sign-in the service often isn't up yet. Only its answer says whether setup
                // is finished, so wait for it instead of opening the window every time.
                loop {
                    if let Ok(s) = call::<Status>(Request::Status).await {
                        if !s.setup_complete {
                            show_window(&handle);
                        }
                        return;
                    }
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            service_status,
            start_service,
            get_settings,
            save_settings,
            restart_spool,
            stop_spool,
            start_spool,
            check_updates,
            install_update_now,
            rotate_token,
            finish_token_rotation,
            get_logs,
            connection_info,
            tailscale_setup,
            connectivity,
            tailscale_install,
            tailscale_login,
            tailscale_sign_out,
            tailscale_publish,
            tailscale_unpublish,
            verify_public,
            autostart_enabled,
            set_autostart,
            open_page,
            app_info,
            set_theme,
            set_unsaved,
            close_window,
            check_app_update,
            install_app_update,
        ])
        .build(tauri::generate_context!())
        .expect("error while building the Knit Spool app")
        .run(|app, event| match event {
            // Closing the window frees its web view; the tray keeps running.
            RunEvent::ExitRequested { api, code, .. } if code.is_none() => api.prevent_exit(),
            RunEvent::Exit => watch::clean_exit(app),
            _ => {}
        });
}
