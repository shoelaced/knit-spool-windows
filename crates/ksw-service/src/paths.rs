//! Where things live.
//!
//! - Install dir (read-only to the service): this executable, `runtime\` (the bundled Java runtime)
//!   and `spool\` (the spool release the installer ships).
//! - Data root, `%ProgramData%\KnitSpool` (SYSTEM, Administrators and the service's own virtual
//!   account only): `config.json`, `state.json`, `data\spool.db`, `versions\<v>\`, `backups\`,
//!   `logs\`, `tmp\`.
//!
//! `KSW_INSTALL_DIR`, `KSW_DATA_ROOT` and `KSW_JAVA` override these for `console` runs in testing.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Paths {
    pub install_dir: PathBuf,
    pub root: PathBuf,
}

impl Paths {
    pub fn detect() -> std::io::Result<Self> {
        let install_dir = match std::env::var_os("KSW_INSTALL_DIR") {
            Some(d) => PathBuf::from(d),
            None => std::env::current_exe()?
                .parent()
                .map(Path::to_path_buf)
                .ok_or_else(|| std::io::Error::other("executable has no parent directory"))?,
        };
        let root = match std::env::var_os("KSW_DATA_ROOT") {
            Some(d) => PathBuf::from(d),
            None => default_root(),
        };
        Ok(Self { install_dir, root })
    }

    pub fn config(&self) -> PathBuf {
        self.root.join("config.json")
    }
    pub fn state(&self) -> PathBuf {
        self.root.join("state.json")
    }
    pub fn data(&self) -> PathBuf {
        self.root.join("data")
    }
    pub fn versions(&self) -> PathBuf {
        self.root.join("versions")
    }
    pub fn version_dir(&self, v: &str) -> PathBuf {
        self.versions().join(v)
    }
    pub fn backups(&self) -> PathBuf {
        self.root.join("backups")
    }
    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn tmp(&self) -> PathBuf {
        self.root.join("tmp")
    }
    pub fn downloads(&self) -> PathBuf {
        self.root.join("downloads")
    }
    #[cfg(not(windows))]
    pub fn control_socket(&self) -> PathBuf {
        self.root.join("control.sock")
    }

    pub fn java(&self) -> PathBuf {
        if let Some(j) = std::env::var_os("KSW_JAVA") {
            return PathBuf::from(j);
        }
        let exe = if cfg!(windows) { "java.exe" } else { "java" };
        self.install_dir.join("runtime").join("bin").join(exe)
    }

    /// The tray app, which the installer puts beside this executable.
    #[cfg(windows)]
    pub fn app(&self) -> PathBuf {
        self.install_dir.join("knit-spool-tray.exe")
    }

    /// The spool release the installer ships, `spool\knit-spool-<v>.zip`, with its expected
    /// SHA-256 in `spool\knit-spool-<v>.zip.sha256`.
    /// The newest spool release shipped with the installer (with its .sha256 beside it).
    pub fn bundled_release(&self) -> Option<(String, PathBuf, PathBuf)> {
        let dir = self.install_dir.join("spool");
        let entries = std::fs::read_dir(&dir).ok()?;
        let mut best: Option<(semver::Version, String, PathBuf, PathBuf)> = None;
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(v) = name
                .strip_prefix("knit-spool-")
                .and_then(|n| n.strip_suffix(".zip"))
            else {
                continue;
            };
            let sha = dir.join(format!("{name}.sha256"));
            let Ok(parsed) = semver::Version::parse(v) else {
                continue;
            };
            if sha.exists() && best.as_ref().is_none_or(|b| parsed > b.0) {
                best = Some((parsed, v.to_string(), e.path(), sha));
            }
        }
        best.map(|(_, v, zip, sha)| (v, zip, sha))
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for d in [
            self.data(),
            self.versions(),
            self.backups(),
            self.logs(),
            self.tmp(),
            self.downloads(),
        ] {
            std::fs::create_dir_all(d)?;
        }
        Ok(())
    }
}

fn default_root() -> PathBuf {
    if cfg!(windows) {
        let base = std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        base.join("KnitSpool")
    } else {
        PathBuf::from("/var/lib/knit-spool-windows")
    }
}

/// Writes a file so that a crash leaves either the old or the new content, never half of one.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}
