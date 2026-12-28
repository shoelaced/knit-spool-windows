//! The service's settings (`%ProgramData%\KnitSpool\config.json`) and how they become the spool's
//! environment. The tray edits [`Settings`]; tokens and the data path are managed by the service.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const DEFAULT_PORT: u16 = 9470;
pub const DEFAULT_HEAP_MB: u32 = 128;
pub const DEFAULT_STORAGE_MB: u64 = 512;
/// The spool's own default. More than a household needs.
pub const DEFAULT_MAX_CONVERSATIONS: u32 = 64;
pub const DEFAULT_SOAK_DAYS: u32 = 3;
/// Far more than a household needs, and few enough that a flood can't exhaust the spool.
pub const DEFAULT_MAX_CONNS: u32 = 256;

const MAX_CONVERSATIONS_VAR: &str = "SPOOL_MAX_SCOPES";
const MAX_CONVERSATIONS: std::ops::RangeInclusive<u32> = 16..=4096;

/// Spool variables the service sets itself. An extra variable may not override one of these.
pub const MANAGED_VARS: &[&str] = &[
    "SPOOL_BIND",
    "SPOOL_PORT",
    "SPOOL_TOKEN",
    "SPOOL_TOKEN_NEXT",
    "SPOOL_METRICS_TOKEN",
    "SPOOL_DATA_DIR",
    "SPOOL_TRUST_PROXY",
    "SPOOL_MAX_BYTES",
    MAX_CONVERSATIONS_VAR,
    "SPOOL_POW_BITS",
    // SIGHUP does not exist on Windows; a reload file would only be read at boot, which the
    // service already does by restarting with new settings.
    "SPOOL_RELOAD_FILE",
    // The service runs unmodified upstream releases, whose default already points at upstream.
    "SPOOL_SOURCE_URL",
];

/// What the person can change from the tray.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// The loopback port the spool listens on. Tailscale Funnel forwards to it.
    pub port: u16,
    /// Java heap ceiling, in MB.
    pub heap_mb: u32,
    /// Total stored payload before the least-active conversation is shed, in MB.
    pub storage_mb: u64,
    /// Conversations the spool holds at once. At the limit, one that is empty and unused makes room
    /// for a new one, and if there is none, the new one is refused.
    pub max_conversations: u32,
    /// Proof-of-work bits for new conversations (0 = off; the token already gates the spool).
    pub pow_bits: u8,
    /// Install new spool releases automatically.
    pub auto_update: bool,
    /// Days a new release must have been public before it is installed automatically.
    pub soak_days: u32,
    /// The public host name (e.g. `pc.tailnet.ts.net`) the tray configured with Tailscale Funnel.
    pub public_host: Option<String>,
    /// The public port of that address. Not 443 when Tailscale already used 443 for something else.
    pub public_port: u16,
    /// The local port Tailscale was last told to forward to, so the app can recognise its own
    /// entry after the port changes. None until something is published.
    pub public_target: Option<u16>,
    /// Further `SPOOL_*` variables for advanced use (commons rooms, limits). Never a managed one.
    pub extra_env: BTreeMap<String, String>,
    /// Keep the PC from falling asleep by itself while the spool runs and the PC is plugged in.
    /// Off in settings saved before this existed; [`ConfigFile::new`] turns it on.
    pub keep_awake: bool,
    /// The first-run setup has been finished.
    pub setup_complete: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            heap_mb: DEFAULT_HEAP_MB,
            storage_mb: DEFAULT_STORAGE_MB,
            max_conversations: DEFAULT_MAX_CONVERSATIONS,
            pow_bits: 0,
            auto_update: true,
            soak_days: DEFAULT_SOAK_DAYS,
            public_host: None,
            public_port: 443,
            public_target: None,
            extra_env: BTreeMap::new(),
            keep_awake: false,
            setup_complete: false,
        }
    }
}

impl Settings {
    /// What phones connect to: the host name, with the port when it isn't the usual one.
    pub fn public_address(&self) -> Option<String> {
        self.public_host.as_ref().map(|h| match self.public_port {
            443 => h.clone(),
            p => format!("{h}:{p}"),
        })
    }

    pub fn published_local_port(&self) -> u16 {
        self.public_target.unwrap_or(self.port)
    }

    /// Before this app had a setting for it, the conversation limit could only be changed as an
    /// extra variable. Keeps what was chosen there.
    pub fn adopt_extra_limit(&mut self) {
        let Some(v) = self.extra_env.remove(MAX_CONVERSATIONS_VAR) else {
            return;
        };
        if let Ok(n) = v.trim().parse::<u32>() {
            self.max_conversations = n.clamp(*MAX_CONVERSATIONS.start(), *MAX_CONVERSATIONS.end());
        }
    }
}

/// The whole file: settings plus the secrets the service generates.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConfigFile {
    pub schema: u32,
    pub settings: Settings,
    /// Clients present this as `?k=`. Unset would make the spool public, which this app never does.
    pub token: String,
    /// The second accepted token during a rotation, so phones that have not been updated keep working.
    #[serde(default)]
    pub token_next: Option<String>,
    /// Only the service reads `/metrics`; a separate credential keeps it from being the client token.
    pub metrics_token: String,
}

impl ConfigFile {
    pub fn new() -> Self {
        Self {
            schema: 1,
            // Setup shows the switch before this has any effect.
            settings: Settings {
                keep_awake: true,
                ..Default::default()
            },
            token: crate::random_token(),
            token_next: None,
            metrics_token: crate::random_token(),
        }
    }
}

impl Default for ConfigFile {
    fn default() -> Self {
        Self::new()
    }
}

/// Checks the person's settings. The spool's own `check` command validates the result again.
pub fn validate(s: &Settings) -> Result<(), String> {
    if s.port < 1024 {
        return Err("Choose a port from 1024 to 65535.".into());
    }
    if !(64..=1024).contains(&s.heap_mb) {
        return Err("Memory limit must be between 64 and 1024 MB.".into());
    }
    if !(16..=65_536).contains(&s.storage_mb) {
        return Err("Storage limit must be between 16 MB and 64 GB.".into());
    }
    if !MAX_CONVERSATIONS.contains(&s.max_conversations) {
        return Err("Conversation limit must be between 16 and 4096.".into());
    }
    if s.pow_bits > 28 {
        return Err("Proof-of-work bits must be 0 to 28.".into());
    }
    if s.soak_days > 60 {
        return Err("Update waiting period must be 0 to 60 days.".into());
    }
    if let Some(host) = &s.public_host {
        if !is_host_name(host) {
            return Err(format!("\"{host}\" is not a valid host name."));
        }
    }
    if !crate::tailscale::PUBLIC_PORTS.contains(&s.public_port) {
        return Err("The public port must be 443, 8443 or 10000.".into());
    }
    for (k, v) in &s.extra_env {
        if !k.starts_with("SPOOL_")
            || k.len() > 64
            || !k
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(format!("\"{k}\" is not a SPOOL_ setting name."));
        }
        if MANAGED_VARS.contains(&k.as_str()) {
            return Err(format!(
                "{k} is managed by Knit Spool for Windows and can't be set here."
            ));
        }
        if v.len() > 4096 || v.chars().any(|c| c.is_control()) {
            return Err(format!(
                "The value of {k} is too long or has control characters."
            ));
        }
    }
    Ok(())
}

/// A DNS host name: dot-separated labels of letters, digits and hyphens. No port, no scheme.
pub fn is_host_name(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// The spool's environment, given where its data lives.
pub fn spool_env(cfg: &ConfigFile, data_dir: &str) -> BTreeMap<String, String> {
    let s = &cfg.settings;
    let mut env: BTreeMap<String, String> = s.extra_env.clone();
    env.entry("SPOOL_MAX_CONNS".into())
        .or_insert_with(|| DEFAULT_MAX_CONNS.to_string());
    // Loopback only: the one way in from outside is the Tailscale Funnel on this machine.
    env.insert("SPOOL_BIND".into(), "127.0.0.1".into());
    env.insert("SPOOL_PORT".into(), s.port.to_string());
    env.insert("SPOOL_TOKEN".into(), cfg.token.clone());
    if let Some(next) = &cfg.token_next {
        env.insert("SPOOL_TOKEN_NEXT".into(), next.clone());
    }
    env.insert("SPOOL_METRICS_TOKEN".into(), cfg.metrics_token.clone());
    env.insert("SPOOL_DATA_DIR".into(), data_dir.into());
    // Funnel sets X-Forwarded-For to the real client, so per-address limits apply per phone
    // rather than to every phone at once. Only loopback can reach the listener.
    env.insert("SPOOL_TRUST_PROXY".into(), "true".into());
    env.insert(
        "SPOOL_MAX_BYTES".into(),
        (s.storage_mb * 1024 * 1024).to_string(),
    );
    env.insert(
        MAX_CONVERSATIONS_VAR.into(),
        s.max_conversations.to_string(),
    );
    env.insert("SPOOL_POW_BITS".into(), s.pow_bits.to_string());
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_validate() {
        assert!(validate(&Settings::default()).is_ok());
    }

    #[test]
    fn staying_awake_is_on_for_new_installs_only() {
        assert!(ConfigFile::new().settings.keep_awake);
        let from_before: Settings = serde_json::from_str(r#"{"setup_complete":true}"#).unwrap();
        assert!(!from_before.keep_awake);
    }

    #[test]
    fn managed_vars_cannot_be_overridden() {
        let mut s = Settings::default();
        s.extra_env.insert("SPOOL_BIND".into(), "0.0.0.0".into());
        assert!(validate(&s).is_err());
    }

    #[test]
    fn extra_vars_must_be_spool_names() {
        let mut s = Settings::default();
        s.extra_env
            .insert("JAVA_TOOL_OPTIONS".into(), "-javaagent:x".into());
        assert!(validate(&s).is_err());
        let mut s = Settings::default();
        s.extra_env
            .insert("SPOOL_COMMONS_ID".into(), "ab".repeat(32));
        assert!(validate(&s).is_ok());
    }

    #[test]
    fn env_binds_loopback_and_sets_token() {
        let cfg = ConfigFile::new();
        let env = spool_env(&cfg, r"C:\ProgramData\KnitSpool\data");
        assert_eq!(env["SPOOL_BIND"], "127.0.0.1");
        assert_eq!(env["SPOOL_TOKEN"], cfg.token);
        assert_eq!(env["SPOOL_MAX_CONNS"], DEFAULT_MAX_CONNS.to_string());
        assert_eq!(env["SPOOL_MAX_BYTES"], (512u64 * 1024 * 1024).to_string());
    }

    #[test]
    fn connection_limit_can_be_changed() {
        let mut cfg = ConfigFile::new();
        cfg.settings
            .extra_env
            .insert("SPOOL_MAX_CONNS".into(), "40".into());
        assert_eq!(spool_env(&cfg, "x")["SPOOL_MAX_CONNS"], "40");
    }

    #[test]
    fn conversation_limit() {
        let mut cfg = ConfigFile::new();
        assert_eq!(spool_env(&cfg, "x")["SPOOL_MAX_SCOPES"], "64");
        cfg.settings.max_conversations = 256;
        assert!(validate(&cfg.settings).is_ok());
        assert_eq!(spool_env(&cfg, "x")["SPOOL_MAX_SCOPES"], "256");
        cfg.settings.max_conversations = 0;
        assert!(validate(&cfg.settings).is_err());
    }

    #[test]
    fn a_limit_set_as_an_extra_variable_is_kept() {
        for (extra, limit) in [("200", 200), ("5", 16), ("99999", 4096), ("many", 64)] {
            let mut s = Settings::default();
            s.extra_env.insert("SPOOL_MAX_SCOPES".into(), extra.into());
            s.adopt_extra_limit();
            assert_eq!(s.max_conversations, limit);
            assert!(validate(&s).is_ok());
        }
    }

    #[test]
    fn public_addresses() {
        let mut s = Settings::default();
        assert_eq!(s.public_address(), None);
        s.public_host = Some("my-pc.example.ts.net".into());
        assert_eq!(s.public_address().unwrap(), "my-pc.example.ts.net");
        s.public_port = 8443;
        assert_eq!(s.public_address().unwrap(), "my-pc.example.ts.net:8443");
        assert!(validate(&s).is_ok());
        s.public_port = 22;
        assert!(validate(&s).is_err());
        // Settings saved before the public port existed.
        let old: Settings = serde_json::from_str(r#"{"public_host":"a.b","port":9470}"#).unwrap();
        assert_eq!(old.public_address().unwrap(), "a.b");
    }

    #[test]
    fn host_names() {
        assert!(is_host_name("my-pc.example.ts.net"));
        assert!(!is_host_name("my-pc.ts.net:443"));
        assert!(!is_host_name("https://x"));
        assert!(!is_host_name("a..b"));
    }

    #[test]
    fn tokens_are_url_safe() {
        let t = crate::random_token();
        assert_eq!(t.len(), 43);
        assert!(t
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
    }
}
