//! The control pipe's protocol: one JSON request per line, one JSON response per line.

use serde::{Deserialize, Serialize};

use crate::config::Settings;
use crate::metrics::{Lifetime, Metrics};

/// Bounds a single line either way, so neither side can be made to buffer without limit.
pub const MAX_LINE_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
    /// The settings plus what a phone needs to connect (the token).
    GetSettings,
    /// Validated by the service, then by the spool's own `check`, before anything is saved.
    SaveSettings {
        settings: Settings,
    },
    /// Starts a token rotation: the new token is accepted beside the old one until finished.
    RotateToken,
    /// Ends a rotation: only the new token is accepted from now on.
    FinishTokenRotation,
    Restart,
    /// Stops the spool and keeps it stopped until `Start`, `Restart`, or the service itself starts
    /// again (so a PC restart always brings it back).
    Stop,
    Start,
    CheckForUpdates,
    /// Installs the newest release now, skipping the waiting period.
    InstallUpdateNow,
    Logs {
        lines: usize,
    },
    /// Something the tray app noticed, for the incident log. A fixed set: no free text.
    ReportIncident {
        incident: TrayIncident,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TrayIncident {
    /// The tray app started after it had stopped without shutting down properly.
    AppRestartedAfterCrash,
    /// Tailscale stopped running, or was switched off.
    TailscaleStopped,
    TailscaleBack,
    /// The check from outside couldn't reach the spool.
    PhonesBlocked,
    PhonesReachable,
}

/// Restarts and drops over the recent past, and free disk space.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Stability {
    pub spool_crashes_last_hour: u32,
    pub spool_crashes_last_day: u32,
    pub tunnel_drops_last_hour: u32,
    pub app_crashes_last_day: u32,
    /// The latest line of the incident log.
    pub last_incident: Option<String>,
    /// Free space on the drive that holds the spool's data.
    pub disk_free_bytes: Option<u64>,
    /// A sentence for the person when crashes or drops have piled up, or the drive is nearly full.
    pub warning: Option<String>,
}

/// Below this much free space the spool may be unable to save messages.
pub const LOW_DISK_BYTES: u64 = 1024 * 1024 * 1024;

impl Stability {
    pub fn compute_warning(&mut self) {
        let mut parts = Vec::new();
        if let Some(free) = self.disk_free_bytes {
            if free < LOW_DISK_BYTES {
                parts.push(format!(
                    "Your drive has only {} MB free; the spool may stop saving messages. Free up some space.",
                    free / (1024 * 1024)
                ));
            }
        }
        if self.spool_crashes_last_hour >= 3 || self.spool_crashes_last_day >= 6 {
            parts.push(format!(
                "The spool has crashed and restarted {} times today ({} in the last hour). See Logs → Incidents.",
                self.spool_crashes_last_day, self.spool_crashes_last_hour
            ));
        }
        if self.tunnel_drops_last_hour >= 3 {
            parts.push(format!(
                "Tailscale has dropped {} times in the last hour. See Logs → Incidents.",
                self.tunnel_drops_last_hour
            ));
        }
        if self.app_crashes_last_day >= 3 {
            parts.push(format!(
                "This app has crashed {} times today. See Logs → Incidents.",
                self.app_crashes_last_day
            ));
        }
        self.warning = (!parts.is_empty()).then(|| parts.join(" "));
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Response {
    Ok { data: serde_json::Value },
    Error { message: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SpoolState {
    Starting,
    Running,
    Restarting,
    Updating,
    /// Stopped on purpose, not by a problem.
    Stopped,
    Failed,
}

/// How the spool is shielded from this PC's own networks.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NetworkGuard {
    /// Not checked yet, or the spool isn't running.
    #[default]
    Unknown,
    Protected,
    /// Windows Firewall is off, so devices on the same network may be able to connect.
    FirewallOff,
    /// One of the app's firewall rules is gone, turned off or changed.
    RuleMissing,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateStatus {
    /// "idle", "checking", "downloading", "waiting" (soaking), "installing", "error".
    pub state: String,
    /// How much of the update is downloaded, while "downloading".
    #[serde(default)]
    pub percent: Option<u8>,
    pub latest_version: Option<String>,
    pub latest_published: Option<String>,
    /// When the latest release becomes eligible for automatic install.
    pub eligible_at: Option<String>,
    pub last_checked: Option<String>,
    pub last_result: Option<String>,
    /// Set when an update couldn't be installed (as opposed to a check that just failed to connect).
    #[serde(default)]
    pub problem: Option<String>,
    /// The problem is the new version itself, so it isn't simply tried again.
    #[serde(default)]
    pub rejected: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Status {
    pub service_version: String,
    pub spool_state: SpoolState,
    /// A sentence for the person when the spool is not running normally.
    pub message: Option<String>,
    pub spool_version: Option<String>,
    pub port: u16,
    pub public_host: Option<String>,
    #[serde(default)]
    pub public_port: u16,
    /// Host and port as phones use them.
    #[serde(default)]
    pub public_address: Option<String>,
    /// The local port Tailscale should be forwarding to.
    #[serde(default)]
    pub public_target: u16,
    /// The port the running spool was confirmed to answer on; None while it isn't running.
    #[serde(default)]
    pub listening_port: Option<u16>,
    #[serde(default)]
    pub network: NetworkGuard,
    pub setup_complete: bool,
    #[serde(default)]
    pub max_conversations: u32,
    pub uptime_secs: Option<u64>,
    /// The Java process's working set.
    pub memory_bytes: Option<u64>,
    pub metrics: Option<Metrics>,
    pub lifetime: Lifetime,
    pub update: UpdateStatus,
    pub rotating_token: bool,
    #[serde(default)]
    pub stability: Stability,
}

impl Status {
    /// The spool holds as many conversations as it may, and has turned new ones away. Being at the
    /// limit alone is fine: unused ones make room.
    pub fn conversations_full(&self) -> bool {
        self.metrics.as_ref().is_some_and(|m| {
            m.conversations_refused > 0 && m.conversations >= self.max_conversations.into()
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SettingsView {
    pub settings: Settings,
    pub token: String,
    pub token_next: Option<String>,
}
