//! Finding, downloading, verifying and unpacking upstream knit-spool releases.
//!
//! Trust: the release's `SHA256SUMS` and its `.zip` must both come from the upstream repository's
//! GitHub release, over HTTPS with the OS's certificate verification, and the zip must hash to the
//! value listed. Only stable releases (`vX.Y.Z`, not drafts or prereleases) are considered.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use ksw_common::UPSTREAM_REPO;

const MAX_ZIP_BYTES: u64 = 200 * 1024 * 1024;
const MAX_UNPACKED_BYTES: u64 = 500 * 1024 * 1024;
const MAX_SUMS_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug)]
pub struct Release {
    pub version: semver::Version,
    pub published_at: time::OffsetDateTime,
    pub zip_url: String,
    pub sums_url: String,
    pub zip_name: String,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    published_at: Option<String>,
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
}

fn agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .timeout_global(Some(Duration::from_secs(300)))
        .user_agent(concat!("knit-spool-windows/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// The newest stable upstream release, as GitHub reports it.
pub fn latest() -> Result<Release, String> {
    #[cfg(debug_assertions)]
    if let Some(zip) = std::env::var_os("KSW_TEST_RELEASE_ZIP") {
        return test_release(Path::new(&zip));
    }
    let url = format!("https://api.github.com/repos/{UPSTREAM_REPO}/releases/latest");
    let mut resp = agent()
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .map_err(|e| format!("couldn't reach GitHub: {e}"))?;
    let body = resp
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_string()
        .map_err(|e| format!("couldn't read GitHub's answer: {e}"))?;
    let api: ApiRelease =
        serde_json::from_str(&body).map_err(|e| format!("unexpected answer from GitHub: {e}"))?;
    parse_release(api)
}

fn parse_release(api: ApiRelease) -> Result<Release, String> {
    if api.draft || api.prerelease {
        return Err("the latest release is not a stable release".into());
    }
    let v = api
        .tag_name
        .strip_prefix('v')
        .ok_or("release tag doesn't start with v")?;
    let version = semver::Version::parse(v)
        .map_err(|_| format!("release tag {} isn't a version", api.tag_name))?;
    if !version.pre.is_empty() || !version.build.is_empty() {
        return Err("the latest release is a prerelease".into());
    }
    let published_at = api
        .published_at
        .as_deref()
        .and_then(|p| {
            time::OffsetDateTime::parse(p, &time::format_description::well_known::Rfc3339).ok()
        })
        .ok_or("the release has no publication date")?;
    let zip_name = format!("knit-spool-{version}.zip");
    let prefix = format!("https://github.com/{UPSTREAM_REPO}/releases/download/");
    let find = |name: &str| {
        api.assets
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.browser_download_url.clone())
            .filter(|u| u.starts_with(&prefix))
    };
    let zip_url = find(&zip_name).ok_or_else(|| format!("release {version} has no {zip_name}"))?;
    let sums_url =
        find("SHA256SUMS").ok_or_else(|| format!("release {version} has no SHA256SUMS"))?;
    Ok(Release {
        version,
        published_at,
        zip_url,
        sums_url,
        zip_name,
    })
}

/// Debug builds only: a local zip (with `<zip>.sha256` beside it) stands in for GitHub, so the
/// update and rollback paths can be exercised end to end without publishing anything.
#[cfg(debug_assertions)]
fn test_release(zip: &Path) -> Result<Release, String> {
    let name = zip.file_name().unwrap().to_string_lossy().to_string();
    let v = name
        .strip_prefix("knit-spool-")
        .and_then(|n| n.strip_suffix(".zip"))
        .ok_or("bad test zip name")?;
    Ok(Release {
        version: semver::Version::parse(v).map_err(|e| e.to_string())?,
        published_at: time::OffsetDateTime::UNIX_EPOCH,
        zip_url: format!("file://{}", zip.display()),
        sums_url: format!("file://{}.sha256", zip.display()),
        zip_name: name,
    })
}

/// Downloads the release's zip into `dir`, verified against its `SHA256SUMS`. Returns the path.
/// `progress` hears each new percentage, if GitHub says how large the file is.
pub fn download_verified(
    rel: &Release,
    dir: &Path,
    progress: impl Fn(u8),
) -> Result<PathBuf, String> {
    #[cfg(debug_assertions)]
    if let Some(src) = rel.zip_url.strip_prefix("file://") {
        let sums = std::fs::read_to_string(format!("{src}.sha256")).map_err(|e| e.to_string())?;
        let expected = expected_hash(&sums, &rel.zip_name).ok_or("test sums lack the zip")?;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let dest = dir.join(&rel.zip_name);
        std::fs::copy(src, &dest).map_err(|e| e.to_string())?;
        if sha256_file(&dest).map_err(|e| e.to_string())? != expected {
            return Err(format!(
                "{} failed its checksum check and was discarded",
                rel.zip_name
            ));
        }
        return Ok(dest);
    }
    let agent = agent();
    let sums = agent
        .get(&rel.sums_url)
        .call()
        .map_err(|e| format!("couldn't download SHA256SUMS: {e}"))?
        .body_mut()
        .with_config()
        .limit(MAX_SUMS_BYTES)
        .read_to_string()
        .map_err(|e| format!("couldn't read SHA256SUMS: {e}"))?;
    let expected = expected_hash(&sums, &rel.zip_name)
        .ok_or_else(|| format!("SHA256SUMS doesn't list {}", rel.zip_name))?;

    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let dest = dir.join(&rel.zip_name);
    let partial = dir.join(format!("{}.partial", rel.zip_name));
    let mut resp = agent
        .get(&rel.zip_url)
        .call()
        .map_err(|e| format!("couldn't download {}: {e}", rel.zip_name))?;
    let size = resp.body().content_length().filter(|n| *n > 0);
    let mut reader = resp.body_mut().with_config().limit(MAX_ZIP_BYTES).reader();
    let mut file = std::fs::File::create(&partial).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let (mut done, mut told) = (0u64, None);
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("download interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        std::io::Write::write_all(&mut file, &buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        let percent = size.map(|s| (done * 100 / s).min(100) as u8);
        if percent != told {
            told = percent;
            percent.into_iter().for_each(&progress);
        }
    }
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);
    let got = hex::encode(hasher.finalize());
    if !got.eq_ignore_ascii_case(&expected) {
        let _ = std::fs::remove_file(&partial);
        return Err(format!(
            "{} failed its checksum check and was discarded",
            rel.zip_name
        ));
    }
    std::fs::rename(&partial, &dest).map_err(|e| e.to_string())?;
    Ok(dest)
}

/// The hash `sha256sum` printed for `name` (it may be written `./name` or `*name`).
pub fn expected_hash(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        let file = file.trim().trim_start_matches('*').trim_start_matches("./");
        (file == name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hash.to_lowercase())
    })
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Unpacks a release zip into `versions\<version>`, dropping its top-level folder. Refuses entries
/// that would land outside the target and archives that don't look like a knit-spool distribution.
pub fn unpack(zip_path: &Path, versions_dir: &Path, version: &str) -> Result<PathBuf, String> {
    let target = versions_dir.join(version);
    if target.join("lib").is_dir() {
        return Ok(target);
    }
    let staging = versions_dir.join(format!("{version}.partial"));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;

    let file = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("not a valid zip: {e}"))?;
    let top = format!("knit-spool-{version}/");
    let mut total: u64 = 0;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(name) = entry.enclosed_name() else {
            return Err(format!(
                "unsafe path in archive: {}",
                entry.name().unwrap_or_default()
            ));
        };
        let name = name.to_string_lossy().replace('\\', "/");
        let Some(rel) = name.strip_prefix(&top) else {
            if name.trim_end_matches('/') == top.trim_end_matches('/') {
                continue;
            }
            return Err(format!("unexpected file in archive: {name}"));
        };
        if rel.is_empty() {
            continue;
        }
        let out = staging.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            continue;
        }
        total += entry.size();
        if total > MAX_UNPACKED_BYTES {
            return Err("archive unpacks to more than 500 MB".into());
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut f = std::fs::File::create(&out).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut f).map_err(|e| e.to_string())?;
    }
    let lib = staging.join("lib");
    let has_daemon = std::fs::read_dir(&lib)
        .map_err(|_| "archive has no lib folder".to_string())?
        .flatten()
        .any(|e| e.file_name().to_string_lossy().starts_with("daemon-"));
    if !has_daemon {
        return Err("archive has no daemon jar".into());
    }
    let _ = std::fs::remove_dir_all(&target);
    std::fs::rename(&staging, &target).map_err(|e| e.to_string())?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_hash_with_dot_slash() {
        let h = "a".repeat(64);
        let sums = format!(
            "{h}  ./knit-spool-0.8.1.zip\n{}  ./knit-spool-0.8.1.tar\n",
            "b".repeat(64)
        );
        assert_eq!(expected_hash(&sums, "knit-spool-0.8.1.zip"), Some(h));
        assert_eq!(expected_hash(&sums, "knit-spool-0.8.zip"), None);
    }

    #[test]
    fn hashes_a_file() {
        let p = std::env::temp_dir().join(format!("ksw-hash-{}", std::process::id()));
        std::fs::write(&p, "abc").unwrap();
        let got = sha256_file(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        // The example in the SHA-256 standard.
        assert_eq!(
            got,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    fn api(tag: &str, url_owner: &str) -> ApiRelease {
        ApiRelease {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            published_at: Some("2026-12-01T00:00:00Z".into()),
            assets: vec![
                ApiAsset {
                    name: format!("knit-spool-{}.zip", &tag[1..]),
                    browser_download_url: format!(
                        "https://github.com/{url_owner}/releases/download/{tag}/knit-spool-{}.zip",
                        &tag[1..]
                    ),
                },
                ApiAsset {
                    name: "SHA256SUMS".into(),
                    browser_download_url: format!(
                        "https://github.com/{url_owner}/releases/download/{tag}/SHA256SUMS"
                    ),
                },
            ],
        }
    }

    #[test]
    fn accepts_upstream_release() {
        let r = parse_release(api("v0.8.1", UPSTREAM_REPO)).unwrap();
        assert_eq!(r.version.to_string(), "0.8.1");
    }

    #[test]
    fn refuses_assets_hosted_elsewhere_and_prereleases() {
        assert!(parse_release(api("v0.8.1", "evil/knit-spool")).is_err());
        assert!(parse_release(api("v0.9.0-rc.1", UPSTREAM_REPO)).is_err());
    }
}
