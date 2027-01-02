//! Sender-side opt-out push to ConsentLayer (kanban t_962bd987).
//!
//! WHY. ConsentLayer owns the consent and suppression record for the fleet. The provider feeds
//! (Telnyx texts, Mailgun events) cover what the carriers saw; this is the APP-SIDE half — the
//! opt-outs that happened inside this product and that no provider ever hears about:
//!
//!  * the workspace's own SMS unsubscribe list — `sms_suppression` written with `reason = 'manual'`
//!    (`POST /api/v1/sms/opt-in` with `opt_in: false`), pushed as `channel: sms`, `purpose: null`
//!    (every purpose), `action: suppressed`, `reason: opt_out`, actor `respondr_unsubscribe_list`;
//!  * the do-not-mail list — `email_suppressions` written by the unsubscribe link, the one-click
//!    POST, the operator screen and the MCP door, pushed as `channel: email`, purpose from its class
//!    (`notification` → `service`, `bulk` → `marketing`, `transactional` → `transactional`, `all` →
//!    every purpose), `action: revoked`, `reason: opt_out` (bounce / complaint only for those).
//!
//! WHAT IT NEVER DOES, by design:
//!  * NEVER pushes a Telnyx STOP/START keyword. A verified inbound `message.received` is already
//!    relayed to ConsentLayer `/webhooks/texts/missedcall` (`consent_relay.rs`), so a keyword STOP
//!    would be recorded twice; and a START is a LIFT, which only a ConsentLayer admin may record
//!    with evidence. The SMS push is gated on `reason = 'manual'` — the app-side door only.
//!  * NEVER pushes the Mailgun provider feed (`compliance_events.rs`): those rows are written with
//!    `source = 'provider_event'` and are skipped here (Mailgun's own events already arrive on the
//!    provider feed).
//!  * NEVER delays or fails a person's opt-out. The local row is already committed when this is
//!    called; the POST runs in a spawned task with a 3-second timeout, at most 2 retries on
//!    5xx / `retryable: true`, and every failure is logged and dropped.
//!
//! CONFIG (env only, never code, never the repo): `CONSENT_LAYER_URL` (base URL) and
//! `CONSENT_LAYER_PUSH_TOKEN` (the `system_integration` credential whose `source_system` is
//! `missedcall_respondr`). Either unset turns the push off with one log line — the opt-out stays
//! local, as it always did.

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value};
use std::sync::OnceLock;
use std::time::Duration;
use uuid::Uuid;

/// The `source.system` ConsentLayer expects from this product. A mismatch answers 403.
const SYSTEM: &str = "missedcall_respondr";
/// One attempt's budget. The whole push runs off the request path, so a slow ConsentLayer can
/// never slow a person's opt-out.
const TIMEOUT: Duration = Duration::from_secs(3);
/// The first try plus two retries, on 5xx / `retryable: true` only.
const MAX_ATTEMPTS: u32 = 3;
const FIRST_BACKOFF: Duration = Duration::from_millis(500);

fn base_url() -> Option<&'static str> {
    static URL: OnceLock<Option<String>> = OnceLock::new();
    URL.get_or_init(|| {
        std::env::var("CONSENT_LAYER_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_owned())
            .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
    })
    .as_deref()
}

fn push_token() -> Option<&'static str> {
    static TOKEN: OnceLock<Option<String>> = OnceLock::new();
    TOKEN
        .get_or_init(|| {
            std::env::var("CONSENT_LAYER_PUSH_TOKEN")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .as_deref()
}

fn stamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// The ConsentLayer purpose for one of this app's mail classes. `all` (a blanket do-not-mail) and
/// anything unrecognised means every purpose — `null`.
fn email_purpose(mail_class: &str) -> Option<&'static str> {
    match mail_class {
        "notification" => Some("service"),
        "bulk" | "marketing" => Some("marketing"),
        "transactional" => Some("transactional"),
        _ => None,
    }
}

/// The ConsentLayer reason for one of this app's own suppression reasons — `opt_out` unless the
/// local row really is a bounce or a complaint.
fn email_reason(local_reason: &str) -> &'static str {
    let r = local_reason.to_ascii_lowercase();
    if r.contains("bounce") {
        "bounce"
    } else if r.contains("complaint") {
        "complaint"
    } else {
        "opt_out"
    }
}

/// The E.164 value ConsentLayer stores for an SMS subject. This app's own `sms::normalize_phone`
/// drops the country code and keeps the last 10 digits (NANP); ConsentLayer normalizes a bare
/// 10-digit number to `+1<10>` (consent-domain `phone()`), so the push must carry the `+1` or the
/// event lands on a DIFFERENT identity (`+5555550101` ≠ `+15555550101`) and the check never matches.
fn e164(phone_normalized: &str) -> String {
    let digits = phone_normalized.trim_start_matches('+');
    if digits.len() == 10 {
        format!("+1{digits}")
    } else {
        format!("+{digits}")
    }
}

/// The exact body of an SMS unsubscribe-list suppression event (the contract's body template).
fn sms_body(tenant_id: Uuid, phone_normalized: &str, first_opt_out_at: DateTime<Utc>) -> Value {
    let at = stamp(first_opt_out_at);
    let digits = phone_normalized.trim_start_matches('+');
    let value = e164(digits);
    json!({
        "subject": { "identifier": { "kind": "phone", "value": value } },
        "event": {
            "channel": "sms",
            "purpose": null,
            "action": "suppressed",
            "reason": "opt_out",
            "source": {
                "system": SYSTEM,
                "record_id": format!("{tenant_id}:{digits}:{at}"),
            },
            "captured_at": at,
            "actor": { "kind": "person", "reference": "respondr_unsubscribe_list" },
            "note": "MissedCall Respondr unsubscribe list",
            "idempotency_key": format!("missedcall_respondr:sms-suppression:{tenant_id}:{digits}:{at}"),
        }
    })
}

/// The exact body of an email do-not-mail suppression event.
fn email_body(
    tenant_id: Uuid,
    address: &str,
    mail_class: &str,
    local_reason: &str,
    row_id: Uuid,
    created_at: DateTime<Utc>,
) -> Value {
    let reason = email_reason(local_reason);
    // A bounce or a complaint is a property of the mailbox, not of one class of mail: it blocks the
    // whole email channel (purpose null). An opt-out keeps the class it was recorded for.
    let purpose = if reason == "opt_out" {
        email_purpose(mail_class)
    } else {
        None
    };
    json!({
        "subject": { "identifier": { "kind": "email", "value": address } },
        "event": {
            "channel": "email",
            "purpose": purpose,
            "action": "revoked",
            "reason": reason,
            "source": {
                "system": SYSTEM,
                "record_id": format!("{tenant_id}:{address}:{mail_class}"),
            },
            "captured_at": stamp(created_at),
            "actor": { "kind": "person", "reference": "respondr_do_not_mail_list" },
            "note": "MissedCall Respondr do-not-mail list",
            "idempotency_key": format!(
                "missedcall_respondr:email-suppression:{tenant_id}:{address}:{mail_class}:{row_id}"
            ),
        }
    })
}

/// Push one local SMS opt-out. `reason` is the reason on the local `sms_suppression` row: only the
/// app-side door (`manual`) is pushed — a Telnyx `stop_keyword` is already on the provider feed and
/// a `start_keyword` lift is never pushed.
pub fn sms_opt_out(
    tenant_id: Uuid,
    phone_normalized: &str,
    reason: &str,
    first_opt_out_at: DateTime<Utc>,
) {
    if reason != "manual" {
        return;
    }
    let digits = crate::sms::normalize_phone(phone_normalized);
    if digits.len() < 10 {
        tracing::warn!(
            phone_len = digits.len(),
            "consent push: sms opt-out carries no full phone number; not pushed"
        );
        return;
    }
    let body = sms_body(tenant_id, &digits, first_opt_out_at);
    spawn_push(
        body,
        format!(
            "sms opt-out tenant={tenant_id} phone=+{}",
            &digits[digits.len() - 4..]
        ),
    );
}

/// Push one local email suppression row. `source` is the provenance written on the row: a
/// `provider_event` row came from the Mailgun webhook and is NEVER pushed (the provider feed
/// already records it).
pub fn email_suppression(
    tenant_id: Uuid,
    address: &str,
    mail_class: &str,
    local_reason: &str,
    source: &str,
    row_id: Uuid,
    created_at: DateTime<Utc>,
) {
    if source == "provider_event" {
        return;
    }
    let addr = crate::compliance::normalise(address);
    if addr.is_empty() || !addr.contains('@') {
        tracing::warn!("consent push: email suppression carries no address; not pushed");
        return;
    }
    let body = email_body(
        tenant_id,
        &addr,
        mail_class,
        local_reason,
        row_id,
        created_at,
    );
    spawn_push(
        body,
        format!("email suppression tenant={tenant_id} class={mail_class}"),
    );
}

/// Fire-and-forget POST of one suppression event to ConsentLayer, with a bounded retry.
fn spawn_push(body: Value, label: String) {
    let (Some(base), Some(token)) = (base_url(), push_token()) else {
        tracing::warn!(
            %label,
            "consent push: CONSENT_LAYER_URL / CONSENT_LAYER_PUSH_TOKEN not configured — opt-out kept local only"
        );
        return;
    };
    let url = format!("{base}/v1/suppression-events");
    tokio::spawn(async move {
        let Ok(client) = reqwest::Client::builder().timeout(TIMEOUT).build() else {
            tracing::warn!(%label, "consent push: could not build an HTTP client");
            return;
        };
        let mut backoff = FIRST_BACKOFF;
        for attempt in 1..=MAX_ATTEMPTS {
            match client
                .post(&url)
                .bearer_auth(token)
                .json(&body)
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => {
                    tracing::info!(%label, status = r.status().as_u16(), attempt, "consent push: suppression event accepted by ConsentLayer");
                    return;
                }
                Ok(r) => {
                    let status = r.status().as_u16();
                    let retryable = r
                        .json::<Value>()
                        .await
                        .ok()
                        .and_then(|v| v.get("retryable").and_then(Value::as_bool))
                        .unwrap_or(false);
                    if status >= 500 || retryable {
                        if attempt < MAX_ATTEMPTS {
                            tokio::time::sleep(backoff).await;
                            backoff *= 2;
                            continue;
                        }
                        tracing::warn!(%label, status, attempt, "consent push: ConsentLayer kept failing; giving up (the local opt-out stands)");
                    } else {
                        // 4xx is a bug (bad body, wrong source_system, bad token) — log it, do not retry.
                        tracing::warn!(%label, status, "consent push: ConsentLayer refused the event (4xx); not retried");
                    }
                    return;
                }
                Err(e) => {
                    if attempt < MAX_ATTEMPTS {
                        tokio::time::sleep(backoff).await;
                        backoff *= 2;
                        continue;
                    }
                    tracing::warn!(%label, error = %e, attempt, "consent push: ConsentLayer unreachable; the local opt-out stands");
                    return;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: &str = "01a2d2a4-34dc-7684-9d6d-76635726d0b9";

    #[test]
    fn sms_body_matches_the_contract_template() {
        let tenant: Uuid = T.parse().expect("tenant uuid");
        let at: DateTime<Utc> = "2027-01-02T04:10:11Z".parse().expect("ts");
        let b = sms_body(tenant, "5555550100", at);
        assert_eq!(b["subject"]["identifier"]["kind"], "phone");
        assert_eq!(b["subject"]["identifier"]["value"], "+15555550100");
        let e = &b["event"];
        assert_eq!(e["channel"], "sms");
        assert!(
            e["purpose"].is_null(),
            "purpose must be null = every purpose"
        );
        assert_eq!(e["action"], "suppressed");
        assert_eq!(e["reason"], "opt_out");
        assert_eq!(e["source"]["system"], "missedcall_respondr");
        assert_eq!(e["captured_at"], "2027-01-02T04:10:11Z");
        assert_eq!(e["actor"]["reference"], "respondr_unsubscribe_list");
        assert_eq!(
            e["idempotency_key"],
            format!("missedcall_respondr:sms-suppression:{tenant}:5555550100:2027-01-02T04:10:11Z")
        );
        // The same opt-out replayed builds the same body; a fresh first_opt_out_at is a new key.
        assert_eq!(b, sms_body(tenant, "5555550100", at));
        let later: DateTime<Utc> = "2027-01-03T00:00:00Z".parse().expect("ts");
        assert_ne!(
            e["idempotency_key"],
            sms_body(tenant, "5555550100", later)["event"]["idempotency_key"]
        );
    }

    #[test]
    fn sms_push_is_gated_to_the_app_side_door() {
        // stop_keyword / start_keyword never reach the push: the gate returns before any spawn.
        sms_opt_out(T.parse().unwrap(), "5555550100", "stop_keyword", Utc::now());
        sms_opt_out(
            T.parse().unwrap(),
            "5555550100",
            "start_keyword",
            Utc::now(),
        );
    }

    #[test]
    fn email_purpose_follows_the_class() {
        assert_eq!(email_purpose("notification"), Some("service"));
        assert_eq!(email_purpose("bulk"), Some("marketing"));
        assert_eq!(email_purpose("transactional"), Some("transactional"));
        assert_eq!(email_purpose("all"), None);
    }

    #[test]
    fn email_body_shape_and_reason() {
        let tenant: Uuid = T.parse().expect("tenant uuid");
        let at: DateTime<Utc> = "2027-01-02T04:10:11Z".parse().expect("ts");
        let row: Uuid = "11111111-2222-3333-4444-555555555555"
            .parse()
            .expect("uuid");
        let b = email_body(
            tenant,
            "probe@example.invalid",
            "notification",
            "recipient unsubscribed",
            row,
            at,
        );
        let e = &b["event"];
        assert_eq!(b["subject"]["identifier"]["kind"], "email");
        assert_eq!(e["channel"], "email");
        assert_eq!(e["purpose"], "service");
        assert_eq!(e["action"], "revoked");
        assert_eq!(e["reason"], "opt_out");
        assert_eq!(e["source"]["system"], "missedcall_respondr");
        assert_eq!(
            e["idempotency_key"],
            format!("missedcall_respondr:email-suppression:{tenant}:probe@example.invalid:notification:{row}")
        );
        // a bounce blocks the whole channel; a complaint is its own reason
        let bounce = email_body(
            tenant,
            "probe@example.invalid",
            "notification",
            "hard_bounce",
            row,
            at,
        );
        assert_eq!(bounce["event"]["reason"], "bounce");
        assert!(bounce["event"]["purpose"].is_null());
        let complaint = email_body(
            tenant,
            "probe@example.invalid",
            "notification",
            "complaint",
            row,
            at,
        );
        assert_eq!(complaint["event"]["reason"], "complaint");
        assert!(complaint["event"]["purpose"].is_null());
    }

    #[test]
    fn mailgun_provider_rows_are_never_pushed() {
        // provider_event returns immediately: no spawn, no log about a missing credential.
        email_suppression(
            T.parse().unwrap(),
            "probe@example.invalid",
            "all",
            "hard_bounce",
            "provider_event",
            Uuid::new_v4(),
            Utc::now(),
        );
    }
}
