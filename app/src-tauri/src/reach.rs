//! Checks that phones can really reach the spool: from outside, through Tailscale Funnel, back to
//! this PC and into the spool. Something on the PC (a VPN such as Windscribe, a firewall) can
//! break that path while Tailscale itself still looks connected.
//!
//! Asking this PC's own resolver for the public name would answer with the PC's Tailscale address
//! and never leave the machine, so the public address is looked up with DNS over HTTPS at
//! Cloudflare (1.1.1.1, or Google's 8.8.8.8 if that fails), at most once a day. The request then
//! goes to that public address, exactly as a phone's would, and its certificate is checked
//! against the spool's name.

use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Reach {
    /// The spool answered through its public address.
    Ok,
    /// The public address didn't lead back to the spool.
    Blocked { detail: String },
    /// The same, but the address was published only minutes ago and may just not be ready yet.
    /// `check` never returns this; the watch does, because it knows when that was.
    Starting { detail: String },
    /// Couldn't test (for example, this PC has no internet connection right now).
    Unknown { detail: String },
}

/// Public addresses of the spool's name, and when they were looked up.
static PUBLIC_IPS: Mutex<Option<(String, Instant, Vec<IpAddr>)>> = Mutex::new(None);
const LOOKUP_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

fn tls() -> ureq::tls::TlsConfig {
    ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build()
}

fn config() -> Config {
    ureq::Agent::config_builder()
        .tls_config(tls())
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
}

/// Looks up `host`'s public addresses (IPv4, else IPv6) with DNS over HTTPS. An empty list means
/// the DNS service answered but the name has no public address.
fn lookup(host: &str) -> Result<Vec<IpAddr>, String> {
    let agent: ureq::Agent = config().into();
    let query = |server: &str, kind: &str| -> Result<Vec<IpAddr>, String> {
        let mut r = agent
            .get(server)
            .query("name", host)
            .query("type", kind)
            .header("accept", "application/dns-json")
            .call()
            .map_err(|e| e.to_string())?;
        let body = r
            .body_mut()
            .with_config()
            .limit(64 * 1024)
            .read_to_string()
            .map_err(|e| e.to_string())?;
        let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        Ok(v["Answer"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| a["data"].as_str()?.parse::<IpAddr>().ok())
            .collect())
    };
    let mut result = Err(String::new());
    for server in ["https://1.1.1.1/dns-query", "https://8.8.8.8/resolve"] {
        for kind in ["A", "AAAA"] {
            match query(server, kind) {
                Ok(ips) if !ips.is_empty() => return Ok(ips),
                // Ask the other service too: one that was asked before the address existed keeps
                // answering "no such name" for a while.
                Ok(none) => result = Ok(none),
                Err(e) => {
                    if result.is_err() {
                        result = Err(e);
                    }
                    break;
                }
            }
        }
    }
    result
}

#[derive(Debug)]
struct Fixed(Vec<SocketAddr>);

impl Resolver for Fixed {
    fn resolve(
        &self,
        _uri: &Uri,
        _config: &Config,
        _timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut out = self.empty();
        // `empty()` is pre-filled with placeholders; keep only the real addresses.
        out.truncate(0);
        for a in self.0.iter().take(16) {
            out.push(*a);
        }
        if out.is_empty() {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(out)
    }
}

/// Looks the addresses up again next time, in case they changed.
fn forget_addresses() {
    *PUBLIC_IPS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Fetches the health check at `https://{host}:{port}` the way a phone would. Blocking; call off the UI thread.
pub fn check(host: &str, port: u16) -> Reach {
    let ips = {
        let cached = PUBLIC_IPS.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match cached {
            Some((h, at, ips)) if h == host && at.elapsed() < LOOKUP_EVERY && !ips.is_empty() => {
                ips
            }
            _ => match lookup(host) {
                Ok(ips) => {
                    *PUBLIC_IPS.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some((host.to_string(), Instant::now(), ips.clone()));
                    ips
                }
                Err(e) => {
                    return Reach::Unknown {
                        detail: format!("couldn't look up the public address ({e})"),
                    }
                }
            },
        }
    };
    if ips.is_empty() {
        return Reach::Blocked {
            detail: "the public address doesn't exist on the internet; Funnel may be off".into(),
        };
    }
    let addrs = ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect();
    let agent = ureq::Agent::with_parts(config(), DefaultConnector::new(), Fixed(addrs));
    match agent.get(&format!("https://{host}:{port}/healthz")).call() {
        Ok(mut r) => {
            let ok = r
                .body_mut()
                .with_config()
                .limit(4096)
                .read_to_string()
                .is_ok_and(|b| b.contains("ok"));
            if ok {
                Reach::Ok
            } else {
                forget_addresses();
                Reach::Blocked {
                    detail: "the public address answered, but not with the spool".into(),
                }
            }
        }
        Err(e) => {
            forget_addresses();
            Reach::Blocked {
                detail: e.to_string(),
            }
        }
    }
}
