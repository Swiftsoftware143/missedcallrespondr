//! Verification of Twilio's `X-Twilio-Signature` (kanban t_f6841613).
//!
//! Twilio signs every webhook request it makes. The algorithm (Twilio's own documentation,
//! "Validating requests are coming from Twilio"):
//!
//! 1. take the FULL URL Twilio requested — scheme, host, path and query string — exactly as
//!    configured on the number (or on the message's StatusCallback);
//! 2. if the request is a POST, sort the POST parameters alphabetically (Unix byte order);
//! 3. append each `name` then `value`, with NO delimiters, to the end of that URL;
//! 4. HMAC-SHA1 the result with the account's Auth Token as the key, then base64-encode.
//!
//! The official example from that page is encoded as a unit test below, so the implementation is
//! pinned to Twilio's published vector rather than to my own reading of it:
//!
//! ```text
//! url    = https://example.com/myapp.php?foo=1&bar=2
//! params = CallSid CA1234567890ABCDE / Caller +14158675310 / Digits 1234
//!          From +14158675310 / To +18005551212
//! token  = 12345
//! sig    = L/OH5YylLD5NRKLltdqwSvS0BnU=
//! ```
//!
//! Two properties matter for this app's receiver:
//!
//! * The URL is reconstructed from the REQUEST HEADERS, not from a constant. The app sits behind
//!   nginx and Cloudflare, so the host/scheme Twilio signed only survive as `x-forwarded-host` /
//!   `x-forwarded-proto`; falling back to `host` + `https` keeps a loopback probe working.
//! * The comparison is constant-time. The signature is a credential: an early-exit `==` leaks its
//!   prefix through timing.

use axum::http::HeaderMap;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use sha1::Sha1;

type HmacSha1 = Hmac<Sha1>;

/// The signature Twilio would have sent for `url` + `params` under `auth_token`.
pub fn expected_signature(auth_token: &str, url: &str, params: &[(String, String)]) -> String {
    let mut sorted: Vec<(&String, &String)> = params.iter().map(|(k, v)| (k, v)).collect();
    sorted.sort();
    let mut payload = String::with_capacity(url.len() + 64);
    payload.push_str(url);
    for (name, value) in sorted {
        payload.push_str(name);
        payload.push_str(value);
    }
    let mut mac =
        HmacSha1::new_from_slice(auth_token.as_bytes()).expect("HMAC accepts a key of any length");
    mac.update(payload.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
}

/// Constant-time comparison of two byte strings.
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right.iter())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

/// Verify the `X-Twilio-Signature` header of one delivery.
///
/// `false` for a missing header, a non-ASCII header, or any mismatch — the caller answers 403 and
/// applies nothing. There is no "unconfigured" arm: the auth token has to exist before this is
/// called, and the caller answers 503 when it does not (see `twilio_handler::webhook`).
pub fn verify(
    auth_token: &str,
    url: &str,
    params: &[(String, String)],
    signature: Option<&str>,
) -> bool {
    let Some(signature) = signature.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if auth_token.trim().is_empty() {
        return false;
    }
    let expected = expected_signature(auth_token, url, params);
    constant_time_eq(expected.as_bytes(), signature.as_bytes())
}

/// The URL Twilio signed, rebuilt from the request the app received.
///
/// Behind nginx/Cloudflare the scheme and host arrive as `x-forwarded-*`; `OriginalUri` carries
/// the path and query string untouched. A request with neither forwarded header (a loopback probe,
/// or a direct connection) falls back to `host` and `https`, which is what the public vhost
/// serves.
pub fn request_url(headers: &HeaderMap, path_and_query: &str) -> String {
    let first = |value: Option<&axum::http::HeaderValue>| -> Option<String> {
        value
            .and_then(|v| v.to_str().ok())
            .map(|v| v.split(',').next().unwrap_or("").trim().to_string())
            .filter(|v| !v.is_empty())
    };

    let scheme = first(headers.get("x-forwarded-proto")).unwrap_or_else(|| "https".to_string());
    let host = first(headers.get("x-forwarded-host"))
        .or_else(|| first(headers.get(axum::http::header::HOST)))
        .unwrap_or_else(|| "app.missedcallrespondr.com".to_string());
    let path = if path_and_query.starts_with('/') {
        path_and_query.to_string()
    } else {
        format!("/{path_and_query}")
    };
    format!("{scheme}://{host}{path}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Twilio's OWN published example (docs page "Validating requests are coming from Twilio").
    /// If this test ever fails, the receiver would refuse every real delivery — it is the pin.
    #[test]
    fn the_published_twilio_example_produces_the_published_signature() {
        let params = vec![
            ("CallSid".to_string(), "CA1234567890ABCDE".to_string()),
            ("Caller".to_string(), "+14158675310".to_string()),
            ("Digits".to_string(), "1234".to_string()),
            ("From".to_string(), "+14158675310".to_string()),
            ("To".to_string(), "+18005551212".to_string()),
        ];
        assert_eq!(
            expected_signature(
                "12345",
                "https://example.com/myapp.php?foo=1&bar=2",
                &params
            ),
            "L/OH5YylLD5NRKLltdqwSvS0BnU="
        );
    }

    /// A correct signature verifies, and every mutation a stranger could make does not: a changed
    /// parameter value, a changed URL, a wrong token, a missing header, an empty token.
    #[test]
    fn verification_refuses_every_mutation() {
        let params = vec![
            ("CallSid".to_string(), "CA1234567890ABCDE".to_string()),
            ("From".to_string(), "+14158675310".to_string()),
            ("To".to_string(), "+18005551212".to_string()),
        ];
        let url = "https://app.missedcallrespondr.com/api/v1/twilio/webhook";
        let sig = expected_signature("token-abc", url, &params);
        assert!(verify("token-abc", url, &params, Some(&sig)));

        assert!(!verify("token-abc", url, &params, None));
        assert!(!verify("token-abc", url, &params, Some("  ")));
        assert!(!verify("", url, &params, Some(&sig)));
        assert!(!verify("other-token", url, &params, Some(&sig)));
        assert!(!verify(
            "token-abc",
            "https://evil.example.com/api/v1/twilio/webhook",
            &params,
            Some(&sig)
        ));
        let mut tampered = params.clone();
        tampered[2].1 = "+18005559999".to_string();
        assert!(!verify("token-abc", url, &tampered, Some(&sig)));
    }

    /// The parameter ORDER must not matter (Twilio sorts; we sort), and a repeated call is stable.
    #[test]
    fn parameter_order_does_not_change_the_signature() {
        let a = vec![
            ("B".to_string(), "2".to_string()),
            ("A".to_string(), "1".to_string()),
        ];
        let b = vec![
            ("A".to_string(), "1".to_string()),
            ("B".to_string(), "2".to_string()),
        ];
        let url = "https://app.missedcallrespondr.com/api/v1/twilio/webhook";
        assert_eq!(
            expected_signature("t", url, &a),
            expected_signature("t", url, &b)
        );
    }

    /// The URL is rebuilt from the proxy headers nginx/Cloudflare set, and falls back to the public
    /// host when a probe connects directly.
    #[test]
    fn the_signed_url_is_rebuilt_from_the_forwarded_headers() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-proto", "https".parse().unwrap());
        headers.insert(
            "x-forwarded-host",
            "app.missedcallrespondr.com".parse().unwrap(),
        );
        assert_eq!(
            request_url(&headers, "/api/v1/twilio/webhook"),
            "https://app.missedcallrespondr.com/api/v1/twilio/webhook"
        );

        let mut headers = HeaderMap::new();
        headers.insert(axum::http::header::HOST, "127.0.0.1:8081".parse().unwrap());
        assert_eq!(
            request_url(&headers, "/api/v1/twilio/webhook?x=1"),
            "https://127.0.0.1:8081/api/v1/twilio/webhook?x=1"
        );
    }
}
