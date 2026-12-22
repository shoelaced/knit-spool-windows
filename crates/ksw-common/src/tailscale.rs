//! What both the tray and the service need to know about Tailscale: where its command is, and how
//! to read its Serve/Funnel settings. Tailscale is shared with whatever else the person uses it
//! for, so nothing here or in its callers may publish, replace or remove an entry that isn't ours.

use std::path::PathBuf;

use serde_json::Value;

/// The public ports Funnel supports, in the order the app prefers them.
pub const PUBLIC_PORTS: [u16; 3] = [443, 8443, 10000];

/// Who is using one of Tailscale's ports on this PC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortUse {
    Free,
    /// Only this app's entry is there.
    Ours,
    /// Something else is there, alone or beside this app's entry.
    Other,
}

pub fn cli_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        ["ProgramFiles", "ProgramW6432"]
            .into_iter()
            .filter_map(std::env::var_os)
            .map(|base| PathBuf::from(base).join("Tailscale").join("tailscale.exe"))
            .find(|p| p.exists())
    }
    #[cfg(not(windows))]
    {
        ["/usr/bin/tailscale", "/usr/local/bin/tailscale"]
            .iter()
            .map(PathBuf::from)
            .find(|p| p.exists())
    }
}

/// Reads `tailscale serve status --json`. An error means the settings aren't known, and callers
/// must then leave them alone.
pub fn parse_serve_config(out: &str) -> Result<Value, String> {
    match serde_json::from_str::<Value>(out.trim()) {
        Ok(v) if v.is_object() || v.is_null() => Ok(v),
        _ => Err("Tailscale's current sharing settings couldn't be read.".into()),
    }
}

/// Where the app's own entry forwards to.
pub fn proxy_target(local_port: u16) -> String {
    format!("http://127.0.0.1:{local_port}")
}

fn port_of(host_port: &str) -> Option<u16> {
    host_port.rsplit_once(':')?.1.parse().ok()
}

fn is_our_handler(handler: &Value, local_port: u16) -> bool {
    handler["Proxy"]
        .as_str()
        .is_some_and(|p| p.trim_end_matches('/') == proxy_target(local_port))
}

/// The handler maps of every web entry on `port`, whatever name they're under (the PC may have
/// been renamed since).
fn web_entries(config: &Value, port: u16) -> impl Iterator<Item = &Value> {
    config["Web"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(move |(k, _)| port_of(k) == Some(port))
        .map(|(_, v)| &v["Handlers"])
}

pub fn port_use(config: &Value, port: u16, local_port: u16) -> PortUse {
    let key = port.to_string();
    // Sessions running in someone's terminal, not in the background.
    let foreground = config["Foreground"].as_object().is_some_and(|sessions| {
        sessions
            .values()
            .any(|s| !s["TCP"][&key].is_null() || web_entries(s, port).next().is_some())
    });
    if foreground {
        return PortUse::Other;
    }
    let mut entries = web_entries(config, port).peekable();
    if entries.peek().is_none() {
        return if config["TCP"][&key].is_null() {
            PortUse::Free
        } else {
            PortUse::Other
        };
    }
    let only_ours = entries.all(|handlers| {
        handlers
            .as_object()
            .is_some_and(|h| h.len() == 1 && is_our_handler(&handlers["/"], local_port))
    });
    if only_ours {
        PortUse::Ours
    } else {
        PortUse::Other
    }
}

/// True if this app's entry is on `port` under the PC's current name, alone or not.
pub fn has_our_entry(config: &Value, host: &str, port: u16, local_port: u16) -> bool {
    entry(&config["Web"], host, port)
        .is_some_and(|web| is_our_handler(&web["Handlers"]["/"], local_port))
}

/// True if this app's entry is on `port` and Funnel publishes it to the internet.
pub fn is_published(config: &Value, host: &str, port: u16, local_port: u16) -> bool {
    has_our_entry(config, host, port, local_port)
        && entry(&config["AllowFunnel"], host, port).and_then(Value::as_bool) == Some(true)
}

fn entry<'a>(map: &'a Value, host: &str, port: u16) -> Option<&'a Value> {
    let key = format!("{host}:{port}");
    map.as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(&key))
        .map(|(_, v)| v)
}

/// The public port to publish on: the current one if it is still only ours or free, so phones keep
/// their address, else the first port nothing else uses. None if every port is taken.
pub fn choose_port(config: &Value, current: u16, local_port: u16) -> Option<u16> {
    std::iter::once(current)
        .chain(PUBLIC_PORTS)
        .find(|p| PUBLIC_PORTS.contains(p) && port_use(config, *p, local_port) != PortUse::Other)
}

/// Arguments that publish the spool on `port`. Only valid once [`port_use`] says it isn't `Other`.
pub fn publish_args(port: u16, local_port: u16) -> Vec<String> {
    vec![
        "funnel".into(),
        "--bg".into(),
        "--yes".into(),
        format!("--https={port}"),
        proxy_target(local_port),
    ]
}

/// Arguments that remove the app's entry on `port` and nothing else. The path matters: without
/// it, Tailscale removes every entry on the port.
pub fn unpublish_args(port: u16) -> Vec<String> {
    vec![
        "funnel".into(),
        format!("--https={port}"),
        "--set-path=/".into(),
        "off".into(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HOST: &str = "my-pc.example.ts.net";

    fn web(port: u16, handlers: Value) -> Value {
        json!({
            "TCP": { port.to_string(): { "HTTPS": true } },
            "Web": { format!("{HOST}:{port}"): { "Handlers": handlers } }
        })
    }

    fn ours() -> Value {
        json!({ "/": { "Proxy": "http://127.0.0.1:9470" } })
    }

    #[test]
    fn empty_config_uses_the_usual_port() {
        for c in ["null", "{}", "{\n}\n"] {
            let c = parse_serve_config(c).unwrap();
            assert_eq!(port_use(&c, 443, 9470), PortUse::Free);
            assert_eq!(choose_port(&c, 443, 9470), Some(443));
        }
        assert!(parse_serve_config("").is_err());
        assert!(parse_serve_config("No serve config").is_err());
        assert!(parse_serve_config("[]").is_err());
    }

    #[test]
    fn someone_elses_entries_are_never_shared() {
        let theirs = web(443, json!({ "/": { "Proxy": "http://127.0.0.1:3000" } }));
        assert_eq!(port_use(&theirs, 443, 9470), PortUse::Other);
        assert_eq!(choose_port(&theirs, 443, 9470), Some(8443));

        // A private path beside our entry would become public with it.
        let mixed = web(
            443,
            json!({ "/": { "Proxy": "http://127.0.0.1:9470" }, "/x": { "Text": "hi" } }),
        );
        assert_eq!(port_use(&mixed, 443, 9470), PortUse::Other);
        assert!(has_our_entry(&mixed, HOST, 443, 9470));

        let tcp = json!({ "TCP": { "443": { "TCPForward": "127.0.0.1:22" } } });
        assert_eq!(port_use(&tcp, 443, 9470), PortUse::Other);

        let foreground = json!({ "Foreground": { "abc": theirs } });
        assert_eq!(port_use(&foreground, 443, 9470), PortUse::Other);

        let renamed = json!({ "Web": { "old.example.ts.net:443": { "Handlers": { "/": { "Path": "C:\\x" } } } } });
        assert_eq!(port_use(&renamed, 443, 9470), PortUse::Other);
    }

    #[test]
    fn all_ports_taken() {
        let c = json!({ "TCP": {
            "443": { "TCPForward": "a:1" }, "8443": { "TCPForward": "a:1" }, "10000": { "TCPForward": "a:1" }
        } });
        assert_eq!(choose_port(&c, 443, 9470), None);
        assert_eq!(choose_port(&c, 5000, 9470), None);
    }

    #[test]
    fn keeps_its_own_address() {
        let c = web(8443, ours());
        assert_eq!(port_use(&c, 8443, 9470), PortUse::Ours);
        assert_eq!(choose_port(&c, 8443, 9470), Some(8443));
        // Another local port isn't ours, even on the same PC.
        assert_eq!(port_use(&c, 8443, 9471), PortUse::Other);
        assert_eq!(port_use(&c, 8443, 947), PortUse::Other);
    }

    #[test]
    fn published_needs_funnel_on() {
        let mut c = web(443, ours());
        assert!(!is_published(&c, HOST, 443, 9470));
        c["AllowFunnel"] = json!({ format!("{}:443", HOST.to_uppercase()): true });
        assert!(is_published(&c, HOST, 443, 9470));
        assert!(!is_published(&c, HOST, 8443, 9470));
        assert!(!is_published(&c, HOST, 443, 9471));
    }

    #[test]
    fn commands_name_the_port_and_path() {
        assert_eq!(
            publish_args(8443, 9470).join(" "),
            "funnel --bg --yes --https=8443 http://127.0.0.1:9470"
        );
        assert_eq!(
            unpublish_args(443).join(" "),
            "funnel --https=443 --set-path=/ off"
        );
    }
}
