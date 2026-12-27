//! The service's persistent state (`state.json`) and settings file (`config.json`).

use std::path::Path;

use ksw_common::config::ConfigFile;
use ksw_common::metrics::Lifetime;
use serde::{Deserialize, Serialize};

use crate::paths::{write_atomic, Paths};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The spool version that runs.
    pub current: Option<String>,
    /// The one before, kept so a failed update can roll back.
    pub previous: Option<String>,
    /// Versions that failed to start here; never installed automatically again.
    pub bad_versions: Vec<String>,
    /// The database backup (a folder in `backups`) to put back before the spool starts. Set while a
    /// new version is on trial, so an update that is cut off is undone too.
    pub restore_from: Option<String>,
    pub lifetime: Lifetime,
    pub last_update_check: Option<String>,
}

pub fn load_state(paths: &Paths) -> State {
    read_json(&paths.state()).unwrap_or_default()
}

pub fn save_state(paths: &Paths, s: &State) -> std::io::Result<()> {
    write_atomic(&paths.state(), &serde_json::to_vec_pretty(s)?)
}

/// Loads the settings file, creating one with fresh tokens the first time.
pub fn load_or_create_config(paths: &Paths) -> std::io::Result<ConfigFile> {
    let p = paths.config();
    if p.exists() {
        let bytes = std::fs::read(&p)?;
        let mut cfg: ConfigFile = serde_json::from_slice(&bytes)
            .map_err(|e| std::io::Error::other(format!("{} is not valid: {e}", p.display())))?;
        // Published by a version that didn't record this: it always forwarded to the current port.
        if cfg.settings.public_host.is_some() && cfg.settings.public_target.is_none() {
            cfg.settings.public_target = Some(cfg.settings.port);
        }
        cfg.settings.adopt_extra_limit();
        return Ok(cfg);
    }
    let cfg = ConfigFile::new();
    save_config(paths, &cfg)?;
    Ok(cfg)
}

pub fn save_config(paths: &Paths, cfg: &ConfigFile) -> std::io::Result<()> {
    write_atomic(&paths.config(), &serde_json::to_vec_pretty(cfg)?)
}

fn read_json<T: for<'de> Deserialize<'de>>(p: &Path) -> Option<T> {
    let bytes = std::fs::read(p).ok()?;
    serde_json::from_slice(&bytes).ok()
}
