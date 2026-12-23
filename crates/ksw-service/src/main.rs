//! `knit-spool-service.exe`: the Windows service that runs Knit Spool.
//!
//! - `run`: the service entry point (started by Windows, never by hand).
//! - `install`: (elevated, by the installer) register the service, lock down its data folder,
//!   install the bundled spool release if it is newer, create the settings, start it.
//! - `uninstall`: (elevated) stop and remove the service. `--purge` also deletes its data.
//! - `unpublish`: turn off the app's own public address in Tailscale, before uninstalling.
//! - `stop`: (elevated) stop the service and wait, so the installer can replace files.
//! - `start`: (elevated, by the app's "Start service" button) repair the registration, start the
//!   service and wait until it runs.
//! - `console`: run the same host in the foreground, for development and tests.

mod app;
mod awake;
mod control;
mod incidents;
mod localhttp;
mod logs;
mod netguard;
mod paths;
mod platform;
mod releases;
mod state;
mod unpublish;
mod updater;
#[cfg(windows)]
mod winsec;
#[cfg(windows)]
mod winsvc;

use std::future::Future;
use std::sync::Arc;

use paths::Paths;

pub fn now_rfc3339() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// The service's body: the supervisor, the updater and the control channel, until `stop` resolves.
pub async fn run_host(
    on_running: impl FnOnce(),
    stop: impl Future<Output = ()>,
) -> Result<(), String> {
    let paths = Paths::detect().map_err(|e| e.to_string())?;
    paths
        .ensure_dirs()
        .map_err(|e| format!("couldn't create {}: {e}", paths.root.display()))?;
    logs::init_service_log(paths.logs().join("service.log"));
    logs::info(format!(
        "knit-spool-service {} starting",
        env!("CARGO_PKG_VERSION")
    ));
    let config = state::load_or_create_config(&paths).map_err(|e| e.to_string())?;
    let st = state::load_state(&paths);
    // A marker that exists only while the service runs: finding it at startup means the last run
    // ended without a clean stop (a crash, or the power going out).
    let marker = paths.root.join("service.running");
    let unclean = marker.exists();
    let _ = std::fs::write(&marker, b"");
    let (app, rx) = app::App::new(paths, config, st);
    if unclean {
        app.incidents
            .note("service: started again after it stopped without shutting down cleanly");
    }

    let supervisor = tokio::spawn(app::supervise(Arc::clone(&app), rx));
    let updater = tokio::spawn(updater::run(Arc::clone(&app)));
    let control = tokio::spawn(control::listen(Arc::clone(&app)));
    let awake = tokio::spawn(awake::run(Arc::clone(&app)));
    on_running();

    stop.await;
    logs::info("stopping");
    let _ = app.cmd.send(app::Cmd::Shutdown).await;
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), supervisor).await;
    awake.abort();
    updater.abort();
    control.abort();
    let _ = std::fs::remove_file(marker);
    Ok(())
}

/// Puts the bundled release in place when nothing newer is installed. Verifies its SHA-256 first.
fn install_bundled(paths: &Paths) -> Result<(), String> {
    let Some((version, zip, sha_file)) = paths.bundled_release() else {
        return Err(format!(
            "no bundled spool release in {}",
            paths.install_dir.join("spool").display()
        ));
    };
    let mut st = state::load_state(paths);
    let bundled = semver::Version::parse(&version)
        .map_err(|_| format!("bundled release has a bad version: {version}"))?;
    let newer = st
        .current
        .as_deref()
        .and_then(|c| semver::Version::parse(c).ok())
        .is_none_or(|c| bundled > c);
    let missing = st
        .current
        .as_deref()
        .is_some_and(|c| !paths.version_dir(c).join("lib").is_dir());
    if !newer && !missing {
        return Ok(());
    }
    let expected = std::fs::read_to_string(&sha_file).map_err(|e| e.to_string())?;
    let expected = expected
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_lowercase();
    let got = releases::sha256_file(&zip).map_err(|e| e.to_string())?;
    if expected.len() != 64 || got != expected {
        return Err("the bundled spool release failed its checksum check".into());
    }
    releases::unpack(&zip, &paths.versions(), &version)?;
    if st.current.as_deref() != Some(version.as_str()) && !missing {
        st.previous = st.current.take();
    }
    st.current = Some(version);
    state::save_state(paths, &st).map_err(|e| e.to_string())
}

fn install() -> Result<(), String> {
    let paths = Paths::detect().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        winsvc::stop()?;
        winsvc::register()?;
        winsec::secure_data_dir(&paths.root)
            .map_err(|e| format!("couldn't secure {}: {e}", paths.root.display()))?;
        winsec::block_network(&paths.java(), &paths.app())
            .map_err(|e| format!("couldn't add the firewall rules: {e}"))?;
    }
    paths.ensure_dirs().map_err(|e| e.to_string())?;
    install_bundled(&paths)?;
    state::load_or_create_config(&paths).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    winsvc::start()?;
    Ok(())
}

fn uninstall(purge: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        winsvc::unregister()?;
        winsec::remove_firewall_rules();
    }
    if purge {
        let paths = Paths::detect().map_err(|e| e.to_string())?;
        std::fs::remove_dir_all(&paths.root).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("");
    let result: Result<(), String> = match cmd {
        #[cfg(windows)]
        "run" => winsvc::dispatch().map_err(|e| format!("not started by the service manager: {e}")),
        #[cfg(windows)]
        "stop" => winsvc::stop(),
        #[cfg(windows)]
        "start" => winsvc::repair_and_start(),
        "install" => install(),
        "uninstall" => uninstall(args.iter().any(|a| a == "--purge")),
        "unpublish" => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
            .and_then(|rt| {
                let paths = Paths::detect().map_err(|e| e.to_string())?;
                rt.block_on(unpublish::unpublish(&paths))
            }),
        "console" => tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
            .and_then(|rt| {
                rt.block_on(run_host(|| eprintln!("running; Ctrl+C to stop"), async {
                    let _ = tokio::signal::ctrl_c().await;
                }))
            }),
        _ => Err(
            "usage: knit-spool-service <install|uninstall [--purge]|unpublish|stop|start|console>"
                .into(),
        ),
    };
    if let Err(e) = result {
        eprintln!("knit-spool-service: {e}");
        std::process::exit(1);
    }
}
