//! SSRF-safe outbound HTTP — ARCHITECTURE.md S7 (kanban t_bb329b9f, M4).
//!
//! VENDORED TWIN: this file is byte-identical in missedcallrespondr and ADASwift on purpose (A5).
//! Change it in both repos in the same commit, or not at all.
//!
//! THE CLASS. Every outbound URL in this app is either tenant-supplied (`integration_targets.
//! webhook_url`) or provider-configured. `reqwest::Client::new()` follows redirects and resolves
//! DNS itself, so a stored `https://attacker.example/` that answers `302 -> http://169.254.169.254/`
//! — or a hostname that rebinds to a private address between check and connect — makes the app an
//! oracle for the cloud metadata service and the loopback network. Measured in the Stage-1 audit:
//! `grep -c 'is_private|is_loopback|link_local|169\.254|ssrf'` → **0** in both `src/` trees.
//!
//! THE RULES, and where each one is enforced:
//!   * HTTPS only, absolute, no userinfo, bounded length           -> [`check_url`] (write time AND send time)
//!   * literal private/loopback/link-local/metadata IP refused     -> [`check_url`] (no DNS needed)
//!   * DNS resolved, EVERY answer checked, all refused if any is
//!     private, then the first validated address is PINNED on the
//!     client — the name is never re-resolved at connect time      -> [`post_json`] (send time)
//!   * redirects OFF (`Policy::none`)                              -> [`post_json`]
//!   * 5 s request timeout, 3 s connect timeout                    -> [`post_json`]
//!   * body capped, SHA-256 hashed, never stored raw               -> [`post_json`]
//!
//! WHY PIN. Resolving the name ourselves and then handing reqwest the *name* would re-open the
//! TOCTOU hole this module exists to close (rebinding). Pinning the validated `SocketAddr` with
//! `ClientBuilder::resolve` means the socket is opened to the address that was checked. This is
//! also why the check runs at send time: a URL written today may resolve differently tomorrow.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use serde_json::Value;
use sha2::Digest as _;

use crate::error::AppError;

/// A stored URL longer than this is not a webhook, it is a payload.
const MAX_URL_CHARS: usize = 2048;
/// The whole exchange must fail fast: a caller waiting on an integration must never wait on it.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Bodies are read to be validated/relayed, never archived; cap what we are willing to hold.
const MAX_BODY_BYTES: usize = 512 * 1024;

/// What an outbound call returns: the status, the parsed JSON body when the peer sent JSON, and the
/// SHA-256 of the raw body. The hash is what an audit row stores — never the body itself.
#[derive(Debug)]
pub struct OutboundResponse {
    pub status: u16,
    pub body: Option<Value>,
    pub body_sha256: String,
}

/// Refuse a URL that is not a plain, absolute HTTPS webhook address.
///
/// This is the part that needs no network: it is cheap enough to run on every write (so a bad URL
/// is refused at the console with a 400 instead of being stored and failing later) and it is run
/// again inside [`post_json`] because a row can predate this check.
pub fn check_url(raw: &str) -> Result<url::Url, AppError> {
    if raw.is_empty() {
        return Err(AppError::BadRequest(
            "webhook_url is required and must be an absolute https URL".into(),
        ));
    }
    if raw.chars().count() > MAX_URL_CHARS {
        return Err(AppError::BadRequest(format!(
            "webhook_url is too long: the maximum is {MAX_URL_CHARS} characters"
        )));
    }
    let parsed = url::Url::parse(raw)
        .map_err(|_| AppError::BadRequest("webhook_url is not a valid absolute URL".into()))?;
    if parsed.scheme() != "https" {
        return Err(AppError::BadRequest(
            "webhook_url must use https (http and other schemes are refused)".into(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AppError::BadRequest(
            "webhook_url must not carry credentials in the URL; use the api_key field".into(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| AppError::BadRequest("webhook_url has no host".into()))?;
    if host.len() > 253 {
        return Err(AppError::BadRequest("webhook_url host is too long".into()));
    }

    let name = host.trim_end_matches('.').to_ascii_lowercase();
    // Names that resolve inside the deployment itself. Refusing them by name costs nothing and
    // keeps the clear error in front of an operator who typed `localhost`.
    if name == "localhost"
        || name.ends_with(".localhost")
        || name.ends_with(".local")
        || name.ends_with(".internal")
        || name.ends_with(".home.arpa")
        || name == "metadata.google.internal"
    {
        return Err(AppError::BadRequest(format!(
            "webhook_url host '{host}' is internal and cannot be called"
        )));
    }

    // Literal addresses are checkable without DNS, and this is the case an attacker reaches for
    // first because it needs no rebinding at all.
    let literal = name.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = literal.parse::<IpAddr>() {
        if is_blocked(ip) {
            return Err(AppError::BadRequest(format!(
                "webhook_url host '{host}' is a private, loopback or link-local address and cannot be called"
            )));
        }
    }
    Ok(parsed)
}

/// True when an address is outside the public internet (or is metadata-adjacent).
///
/// Deliberately over-blocking rather than under-blocking: a tenant webhook to a documentation
/// address is useless anyway, and a miss here is an SSRF.
pub fn is_blocked(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => ipv4_blocked(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return ipv4_blocked(v4);
            }
            let seg = v6.segments();
            v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                // unique-local fc00::/7, link-local fe80::/10
                || (seg[0] & 0xfe00) == 0xfc00
                || (seg[0] & 0xffc0) == 0xfe80
                // documentation 2001:db8::/32
                || (seg[0] == 0x2001 && seg[1] == 0x0db8)
                // 6to4 and Teredo can embed an arbitrary (private) IPv4
                || (seg[0] == 0x2002)
                || (seg[0] == 0x2001 && seg[1] == 0x0000)
                // IPv4-compatible ::a.b.c.d (deprecated, still resolvable)
                || (seg[0] == 0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0)
        }
    }
}

fn ipv4_blocked(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_link_local()          // 169.254/16 — cloud metadata
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_private()             // 10/8, 172.16/12, 192.168/16
        || o[0] == 0                    // "this network"
        || (o[0] == 100 && (64..=127).contains(&o[1])) // CGNAT 100.64/10
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)     // 192.0.0/24 IETF protocol
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19)) // benchmarking 198.18/15
        || o[0] >= 240                  // reserved 240/4
        || (o[0] == 192 && o[1] == 0 && o[2] == 2)     // TEST-NET-1
        || (o[0] == 198 && o[1] == 51 && o[2] == 100)  // TEST-NET-2
        || (o[0] == 203 && o[1] == 0 && o[2] == 113) // TEST-NET-3
}

/// Resolve `url`'s host, refuse if ANY answer is non-public, and return the addresses in order.
async fn resolve_checked(parsed: &url::Url) -> Result<Vec<SocketAddr>, AppError> {
    let host = parsed
        .host_str()
        .ok_or_else(|| AppError::BadRequest("webhook_url has no host".into()))?;
    let port = parsed.port_or_known_default().unwrap_or(443);
    let target = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((target.as_str(), port))
        .await
        .map_err(|e| {
            AppError::ServiceUnavailable(format!("webhook_url host could not be resolved: {e}"))
        })?
        .collect();
    if addrs.is_empty() {
        return Err(AppError::ServiceUnavailable(
            "webhook_url host resolved to no addresses".into(),
        ));
    }
    for addr in &addrs {
        if is_blocked(addr.ip()) {
            return Err(AppError::BadRequest(format!(
                "webhook_url host '{host}' resolves to a private or link-local address ({}); refusing to connect",
                addr.ip()
            )));
        }
    }
    Ok(addrs)
}

/// POST `payload` as JSON to a tenant-supplied webhook, under every S7 rule.
///
/// The URL is validated structurally, its host is resolved and every answer checked, and the
/// client is pinned to the first validated address with redirects disabled — so the socket this
/// call opens is the one that was inspected.
pub async fn post_json(raw_url: &str, payload: &Value) -> Result<OutboundResponse, AppError> {
    post_json_with_headers(raw_url, payload, &[]).await
}

/// [`post_json`] with extra request headers — the signed-webhook arm of the outbound contract
/// (§6B: `X-Event-Signature: sha256=HMAC(body, workspace_secret)` plus the event identity).
///
/// Every rule above still applies unchanged: same URL check, same resolve-and-pin, same
/// redirect-refusal, same timeouts, same body cap. Headers are the ONLY thing the caller can add —
/// never a URL, never a redirect policy, never a client.
pub async fn post_json_with_headers(
    raw_url: &str,
    payload: &Value,
    headers: &[(&str, String)],
) -> Result<OutboundResponse, AppError> {
    let parsed = check_url(raw_url)?;
    let addrs = resolve_checked(&parsed).await?;
    let host = parsed
        .host_str()
        .ok_or_else(|| AppError::BadRequest("webhook_url has no host".into()))?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        // Pin the inspected address: the name is not resolved again at connect time.
        .resolve(&host, addrs[0])
        .build()
        .map_err(|e| AppError::Internal(format!("outbound client could not be built: {e}")))?;

    let mut request = client.post(parsed.clone()).json(payload);
    for (name, value) in headers {
        request = request.header(*name, value);
    }
    let resp = request
        .send()
        .await
        .map_err(|e| AppError::ServiceUnavailable(format!("outbound request failed: {e}")))?;

    let status = resp.status().as_u16();
    if let Some(len) = resp.content_length() {
        if len as usize > MAX_BODY_BYTES {
            return Err(AppError::BadRequest(format!(
                "outbound response body is larger than {MAX_BODY_BYTES} bytes; refusing to read it"
            )));
        }
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| AppError::ServiceUnavailable(format!("outbound response unreadable: {e}")))?;
    if bytes.len() > MAX_BODY_BYTES {
        return Err(AppError::BadRequest(format!(
            "outbound response body is larger than {MAX_BODY_BYTES} bytes; refusing to read it"
        )));
    }
    let body_sha256 = sha2::Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(OutboundResponse {
        status,
        body: serde_json::from_slice(&bytes).ok(),
        body_sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_every_internal_literal() {
        for bad in [
            "https://127.0.0.1/hook",
            "https://127.0.0.2:8443/hook",
            "https://169.254.169.254/latest/meta-data/",
            "https://10.0.0.5/hook",
            "https://172.16.4.4/hook",
            "https://192.168.1.1/hook",
            "https://100.64.0.1/hook",
            "https://0.0.0.0/hook",
            "https://[::1]/hook",
            "https://[fd00::1]/hook",
            "https://[fe80::1]/hook",
            "https://[::ffff:127.0.0.1]/hook",
        ] {
            assert!(check_url(bad).is_err(), "should refuse {bad}");
        }
    }

    #[test]
    fn refuses_scheme_userinfo_and_internal_names() {
        for bad in [
            "http://example.com/hook",
            "ftp://example.com/hook",
            "https://user:pass@example.com/hook",
            "https://localhost/hook",
            "https://box.local/hook",
            "https://metadata.google.internal/computeMetadata/v1/",
            "not a url",
            "",
        ] {
            assert!(check_url(bad).is_err(), "should refuse {bad}");
        }
    }

    #[test]
    fn accepts_a_plain_public_https_url() {
        let u = check_url("https://hooks.zapier.com/hooks/catch/1/abc").expect("public url");
        assert_eq!(u.scheme(), "https");
    }

    #[test]
    fn ipv4_predicate_matches_the_spec() {
        for bad in [
            "127.0.0.1",
            "10.1.2.3",
            "169.254.169.254",
            "192.168.0.1",
            "100.100.100.200",
            "240.0.0.1",
        ] {
            assert!(is_blocked(bad.parse().unwrap()), "{bad} must be blocked");
        }
        for good in ["8.8.8.8", "1.1.1.1", "203.0.114.10"] {
            assert!(!is_blocked(good.parse().unwrap()), "{good} must be allowed");
        }
    }

    /// The send path refuses BEFORE a socket exists: a loopback listener must see zero connections.
    #[tokio::test]
    async fn post_json_never_connects_to_loopback_or_metadata() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let err = post_json(
            &format!("https://{addr}/hook"),
            &serde_json::json!({"a": 1}),
        )
        .await
        .expect_err("loopback must be refused");
        assert!(matches!(err, AppError::BadRequest(_)), "got {err:?}");
        assert!(
            tokio::time::timeout(Duration::from_millis(250), listener.accept())
                .await
                .is_err(),
            "a connection was attempted against loopback"
        );

        let err = post_json(
            "https://169.254.169.254/latest/meta-data/",
            &serde_json::json!({"a": 1}),
        )
        .await
        .expect_err("metadata address must be refused");
        assert!(matches!(err, AppError::BadRequest(_)), "got {err:?}");
    }
}
