//! Types shared by the Knit Spool service host and the tray app: the settings file, the control
//! pipe's request/response protocol, the spool's Prometheus metrics, and the relay invite link.

pub mod config;
pub mod invite;
pub mod ipc;
pub mod metrics;
pub mod tailscale;

/// The Windows service name. Its virtual account is `NT SERVICE\KnitSpool`.
pub const SERVICE_NAME: &str = "KnitSpool";
pub const SERVICE_DISPLAY_NAME: &str = "Knit Spool";
pub const SERVICE_DESCRIPTION: &str =
    "Runs a private Knit Spool relay on this PC: a blind store-and-forward server for Knit messages.";

/// The control pipe. Created by the service with an ACL that admits SYSTEM, Administrators and
/// interactive (console) users, denies network logons, and rejects remote clients.
pub const PIPE_NAME: &str = r"\\.\pipe\KnitSpool.Control";

/// The upstream project whose releases the service installs.
pub const UPSTREAM_REPO: &str = "getknit/knit-spool";

/// The path every Knit client dials on a spool.
pub const SPOOL_PATH: &str = "/spool/v1";

/// 32 random bytes as unpadded base64url: the spool and metrics tokens.
pub fn random_token() -> String {
    use base64::Engine;
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("the OS random source failed");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}
