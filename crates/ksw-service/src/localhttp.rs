//! A tiny HTTP/1.0 GET against the spool on loopback: `/healthz` and `/metrics`. No TLS, no
//! redirects, a size cap and a timeout; nothing here ever leaves the machine.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const MAX_RESPONSE: usize = 1024 * 1024;

/// Returns the body of a 200 response, or `None` for anything else.
pub async fn get(port: u16, path_and_query: &str) -> Option<String> {
    let fut = async {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        let req = format!("GET {path_and_query} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nUser-Agent: knit-spool-service\r\n\r\n");
        s.write_all(req.as_bytes()).await.ok()?;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = s.read(&mut chunk).await.ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.len() > MAX_RESPONSE {
                return None;
            }
        }
        let text = String::from_utf8_lossy(&buf).to_string();
        let (head, body) = text.split_once("\r\n\r\n")?;
        let status = head.lines().next()?;
        if status.split_whitespace().nth(1)? != "200" {
            return None;
        }
        Some(body.to_string())
    };
    tokio::time::timeout(Duration::from_secs(5), fut)
        .await
        .ok()
        .flatten()
}

pub async fn healthy(port: u16) -> bool {
    get(port, "/healthz")
        .await
        .is_some_and(|b| b.contains("ok"))
}
