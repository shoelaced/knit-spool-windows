//! Turns off the app's public address when it is uninstalled, so Tailscale isn't left publishing a
//! port nothing of ours uses any more. Leaves every other Tailscale setting alone.

use std::process::Stdio;
use std::time::Duration;

use ksw_common::tailscale;

use crate::paths::Paths;
use crate::state;

async fn run(args: &[String]) -> Result<String, String> {
    let cli = tailscale::cli_path().ok_or("Tailscale isn't installed")?;
    let mut cmd = tokio::process::Command::new(cli);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(20), cmd.output())
        .await
        .map_err(|_| "Tailscale didn't respond in time".to_string())?
        .map_err(|e| format!("couldn't run Tailscale: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

pub async fn unpublish(paths: &Paths) -> Result<(), String> {
    // Without settings nothing was ever published; don't create them here.
    if !paths.config().exists() {
        return Ok(());
    }
    let mut cfg = state::load_or_create_config(paths).map_err(|e| e.to_string())?;
    let Some(host) = cfg.settings.public_host.clone() else {
        return Ok(());
    };
    if tailscale::cli_path().is_some() {
        let status = run(&["serve".into(), "status".into(), "--json".into()]).await?;
        let config = tailscale::parse_serve_config(&status)?;
        let (port, local) = (
            cfg.settings.public_port,
            cfg.settings.published_local_port(),
        );
        if tailscale::has_our_entry(&config, &host, port, local) {
            run(&tailscale::unpublish_args(port)).await?;
        }
    }
    cfg.settings.public_host = None;
    cfg.settings.public_target = None;
    state::save_config(paths, &cfg).map_err(|e| e.to_string())
}
