//! The Knit relay invite link (`docs/RELAY_INVITE.md` in the Knit repo): one tappable
//! `https://getknit.app/r#…` that adds a relay, its token included, on one confirmation.
//!
//! Only the relay half is minted here (`{ v: 1, u: url }`): no commons secret, never a ticket key.

use base64::Engine;

pub const URL_PREFIX: &str = "https://getknit.app/r#";
const MAX_URL_CHARS: usize = 256;
const MAX_BODY_BYTES: usize = 512;

/// The spool URL the Knit app stores: `wss://host[:port]/spool/v1?k=token`.
pub fn spool_url(address: &str, token: &str) -> String {
    format!("wss://{address}{}?k={token}", crate::SPOOL_PATH)
}

/// The invite link for `url`, or why it can't be made.
pub fn mint(url: &str) -> Result<String, String> {
    if !url.starts_with("wss://") {
        return Err("the spool URL must start with wss://".into());
    }
    if url.len() > MAX_URL_CHARS {
        return Err(format!("the spool URL is over {MAX_URL_CHARS} characters"));
    }
    // The dialer's rule: printable ASCII, no '\\' or '#', no whitespace.
    if !url
        .bytes()
        .all(|b| (0x21..=0x7e).contains(&b) && b != b'\\' && b != b'#')
    {
        return Err("the spool URL has a character Knit won't accept".into());
    }
    // Definite-length CBOR map, keys in the spec's order: { "v": 1, "u": url }.
    let mut body = vec![0xa2, 0x61, b'v', 0x01, 0x61, b'u'];
    let n = url.len();
    if n < 24 {
        body.push(0x60 | n as u8);
    } else {
        body.push(0x78);
        body.push(n as u8);
    }
    body.extend_from_slice(url.as_bytes());
    if body.len() > MAX_BODY_BYTES {
        return Err("the invite is too long".into());
    }
    Ok(format!(
        "{URL_PREFIX}{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(body)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `bareInvite`, a golden vector pinned by the Knit repo's `RelayInviteTest`.
    #[test]
    fn matches_bare_invite_vector() {
        assert_eq!(
            mint("wss://lax.spool.getknit.app/spool/v1").unwrap(),
            "https://getknit.app/r#omF2AWF1eCR3c3M6Ly9sYXguc3Bvb2wuZ2V0a25pdC5hcHAvc3Bvb2wvdjE"
        );
    }

    #[test]
    fn refuses_plain_ws_and_fragments() {
        assert!(mint("ws://x/spool/v1").is_err());
        assert!(mint("wss://x/spool/v1#a").is_err());
    }

    #[test]
    fn builds_tokened_url() {
        assert_eq!(
            spool_url("pc.tail.ts.net", "abc"),
            "wss://pc.tail.ts.net/spool/v1?k=abc"
        );
    }
}
