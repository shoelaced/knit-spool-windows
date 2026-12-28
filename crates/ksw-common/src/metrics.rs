//! The handful of spool metrics the tray shows, parsed from `GET /metrics` (Prometheus text).

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Metrics {
    /// Phones connected right now.
    pub connections: u64,
    /// Conversations (scopes) the spool holds.
    pub conversations: u64,
    /// New conversations turned away since the spool started, because it was full.
    #[serde(default)]
    pub conversations_refused: u64,
    /// Bytes of sealed messages and attachments held.
    pub stored_bytes: u64,
    /// Size of the database file, when the store is on disk.
    pub store_file_bytes: Option<u64>,
    /// Counters since the spool last started.
    pub connections_total: u64,
    pub messages_received: u64,
    pub messages_delivered: u64,
    pub bytes_sent: u64,
    pub rate_limited: u64,
}

/// Reads the gauges and counters above. Unknown lines are ignored, so a newer spool still parses.
pub fn parse(text: &str) -> Metrics {
    let mut m = Metrics::default();
    for line in text.lines() {
        if line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (Some(name), Some(value)) = (parts.next(), parts.next()) else {
            continue;
        };
        let Ok(v) = value.parse::<f64>() else {
            continue;
        };
        if !v.is_finite() || v < 0.0 {
            continue;
        }
        let v = v as u64;
        match name {
            "knit_spool_connections_current" => m.connections = v,
            "knit_spool_scopes_current" => m.conversations = v,
            "knit_spool_new_scopes_quota_refused_total" => m.conversations_refused = v,
            "knit_spool_live_bytes" => m.stored_bytes = v,
            "knit_spool_store_file_bytes" => m.store_file_bytes = Some(v),
            "knit_spool_connections_total" => m.connections_total = v,
            "knit_spool_pushes_total" => m.messages_received = v,
            "knit_spool_events_total" => m.messages_delivered = v,
            "knit_spool_egress_bytes_total" => m.bytes_sent = v,
            "knit_spool_rate_limited_total" => m.rate_limited = v,
            _ => {}
        }
    }
    m
}

/// Totals kept across spool restarts and updates, so the tray can show "all time" figures.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Lifetime {
    pub connections: u64,
    pub messages_received: u64,
    pub messages_delivered: u64,
    pub bytes_sent: u64,
    /// The counters as last seen, to add only what is new.
    last: Option<(u64, u64, u64, u64)>,
}

impl Lifetime {
    /// Folds a fresh reading in. A counter that went down means the spool restarted.
    pub fn observe(&mut self, m: &Metrics) {
        let now = (
            m.connections_total,
            m.messages_received,
            m.messages_delivered,
            m.bytes_sent,
        );
        let prev = self.last.unwrap_or((0, 0, 0, 0));
        let restarted = now.0 < prev.0 || now.1 < prev.1 || now.2 < prev.2 || now.3 < prev.3;
        let base = if restarted { (0, 0, 0, 0) } else { prev };
        self.connections += now.0 - base.0;
        self.messages_received += now.1 - base.1;
        self.messages_delivered += now.2 - base.2;
        self.bytes_sent += now.3 - base.3;
        self.last = Some(now);
    }

    /// The spool is about to restart: the next reading starts from zero.
    pub fn reset_baseline(&mut self) {
        self.last = Some((0, 0, 0, 0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# TYPE knit_spool_connections_current gauge\n\
        knit_spool_build_info{version=\"0.8.1\",commit=\"x\"} 1\n\
        knit_spool_connections_current 3\n\
        knit_spool_connections_total 10\n\
        knit_spool_pushes_total 42\n\
        knit_spool_events_total 40\n\
        knit_spool_egress_bytes_total 1000\n\
        knit_spool_scopes_current 2\n\
        knit_spool_live_bytes 2048\n\
        knit_spool_store_file_bytes 65536\n\
        knit_spool_errs_total{code=\"rate\"} 1\n";

    #[test]
    fn parses_sample() {
        let m = parse(SAMPLE);
        assert_eq!(m.connections, 3);
        assert_eq!(m.messages_received, 42);
        assert_eq!(m.messages_delivered, 40);
        assert_eq!(m.conversations, 2);
        assert_eq!(m.store_file_bytes, Some(65536));
    }

    #[test]
    fn lifetime_survives_restart() {
        let mut l = Lifetime::default();
        l.observe(&parse(SAMPLE));
        assert_eq!(l.messages_received, 42);
        l.observe(&parse(SAMPLE));
        assert_eq!(l.messages_received, 42);
        let mut after = parse(SAMPLE);
        after.messages_received = 5;
        after.connections_total = 1;
        after.messages_delivered = 1;
        after.bytes_sent = 1;
        l.observe(&after);
        assert_eq!(l.messages_received, 47);
    }
}
