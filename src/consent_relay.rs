//! Relay a verified inbound Telnyx text to ConsentLayer (kanban t_b1e9c375).
//!
//! WHY. ConsentLayer owns the consent and suppression record, and it verifies Telnyx deliveries
//! itself with the account Ed25519 public key. Telnyx's messaging profile carries ONE `webhook_url`
//! and it points at this receiver (`GET /v2/messaging_profiles/{id}` measured 2027-01-01:
//! `https://app.missedcallrespondr.com/api/v1/telnyx/webhook`), which is load-bearing for live
//! inbound SMS and call events — repointing it would stop STOPs landing here. Telnyx has no second
//! URL to fan out to, so this receiver relays the delivery it has already verified: the EXACT bytes
//! and the provider's own `telnyx-signature-ed25519` / `telnyx-timestamp` headers, so ConsentLayer's
//! own signature and freshness check runs on the genuine delivery, not on a rewrite.
//!
//! WHAT IT NEVER DOES. It never delays or fails the receiver: the relay runs in a spawned task
//! with a 5-second timeout AFTER the STOP has been applied, and an error is logged and dropped.
//! `CONSENT_TELNYX_FORWARD_URL` unset (or empty) turns it off completely.
//!
//! Only `message.received` is relayed: a delivery receipt or a call event cannot carry a keyword.

use axum::body::Bytes;
use axum::http::HeaderMap;
use std::sync::OnceLock;
use std::time::Duration;

/// The ConsentLayer text-webhook endpoint, from `CONSENT_TELNYX_FORWARD_URL`. Read once.
fn endpoint() -> Option<&'static str> {
    static URL: OnceLock<Option<String>> = OnceLock::new();
    URL.get_or_init(|| {
        std::env::var("CONSENT_TELNYX_FORWARD_URL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
    })
    .as_deref()
}

/// Fire-and-forget relay of one verified `message.received` delivery.
pub fn forward_text(headers: &HeaderMap, body: &Bytes) {
    let Some(url) = endpoint() else { return };
    let signature = headers
        .get("telnyx-signature-ed25519")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let timestamp = headers
        .get("telnyx-timestamp")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let (Some(signature), Some(timestamp)) = (signature, timestamp) else {
        tracing::warn!("consent relay: verified delivery carried no Telnyx signature headers");
        return;
    };
    let body = body.clone();
    tokio::spawn(async move {
        let Ok(client) = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
        else {
            tracing::warn!("consent relay: could not build an HTTP client");
            return;
        };
        match client
            .post(url)
            .header("telnyx-signature-ed25519", signature)
            .header("telnyx-timestamp", timestamp)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => {
                tracing::info!(
                    status = r.status().as_u16(),
                    "consent relay: inbound text accepted by ConsentLayer"
                )
            }
            Ok(r) => tracing::warn!(
                status = r.status().as_u16(),
                "consent relay: ConsentLayer refused the delivery"
            ),
            Err(e) => {
                tracing::warn!(error = %e, "consent relay: ConsentLayer unreachable; delivery not relayed")
            }
        }
    });
}
