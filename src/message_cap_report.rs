//! Report MissedCall Respondr's own marketing texts to CoreSwift's message cap.
//!
//! CoreSwift-CRM counts every automated message an account sends to ONE person (2 in 24h / 5 in
//! 7 days; marketing texts 1 a day / 3 a week inside that total — kanban t_3381e438). MissedCall
//! Respondr texts the same people, so each of its own marketing texts is reported to CoreSwift's
//! door `POST /api/v1/message-cap/report` and counts there too (kanban t_21811405).
//!
//! # Which texts count — the signal is the SEND PATH, never the wording
//!
//! | path | counts? | why |
//! |---|---|---|
//! | `sms::deliver_now` (the fleet SMS gateway), `source_app` absent or `missedcallrespondr` | YES | MCR's own text, business-started |
//! | `sms::deliver_now`, any other `source_app` (`coreswift`, a sibling app) | NO | that app's own automation; CoreSwift already counts its own, our report would double count |
//! | response rule text-back (`message_handler::send_rule_sms`) | YES | the unsolicited first text after a missed call |
//! | campaign / voice-text crate `gate::Messenger`, `TextBack` / `Unprompted` | YES | the business started the conversation |
//! | campaign crate `Reply` (answers a person who wrote first) and `StaffAlert` (pages the owner) | NO | not marketing |
//! | inbound auto-reply / keyword confirmation (`sms::send_reply_with`) | NEVER | it answers a person who wrote first; it never routes through this module |
//!
//! A reply is therefore never counted: the conversational path does not call the report at all,
//! and `gateway_text_counts` refuses a `keyword_confirmation` template as a second guard.
//!
//! # Best-effort by contract
//!
//! The report runs AFTER the text left. It is spawned (never awaited on the caller's path), has a
//! 5 second timeout, and every failure is logged — a CoreSwift that is down, slow or answers 404
//! (contact not in that account) can never delay, block or fail the text itself.

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The `source` string CoreSwift stores on the `contact_message_log` row.
pub const SOURCE: &str = "missedcallrespondr";

/// The template key carrier keyword confirmations carry (`sms::send_reply_with`). A confirmation
/// is an answer to a person who wrote first, never a marketing text.
const KEYWORD_CONFIRMATION: &str = "keyword_confirmation";

/// CoreSwift's report door, relative to the workspace's CoreSwift base URL.
const REPORT_PATH: &str = "/api/v1/message-cap/report";

/// How long the report may take before it is abandoned (`best-effort`, never blocks the send).
const REPORT_TIMEOUT_SECS: u64 = 5;

/// Does a text that left through the fleet SMS gateway (`sms::deliver_now`) count as ONE of
/// MissedCall Respondr's own marketing texts?
///
/// `source_app` is who sent it through the gateway:
/// * absent / empty / `missedcallrespondr` — MCR's own text → COUNTS;
/// * anything else (`coreswift`, a sibling app) — that app's own automation, already counted where
///   it belongs → does NOT count (reporting it would double count and would name the wrong app).
///
/// A `keyword_confirmation` template is a reply to a person who wrote first → never counts.
pub fn gateway_text_counts(source_app: Option<&str>, template_key: Option<&str>) -> bool {
    if let Some(key) = template_key {
        if key.trim().eq_ignore_ascii_case(KEYWORD_CONFIRMATION) {
            return false;
        }
    }
    match source_app.map(str::trim).filter(|s| !s.is_empty()) {
        None => true,
        Some(app) => app.eq_ignore_ascii_case(SOURCE),
    }
}

/// Does a text the campaign / voice-text crate sent (`gate::Messenger`) count as marketing?
/// `TextBack` and `Unprompted` do; `Reply` (the person wrote first) and `StaffAlert` (a page to
/// the owner) do not.
pub fn crate_kind_counts(kind: &str) -> bool {
    matches!(kind, "text_back" | "unprompted")
}

/// POST one counted marketing text to CoreSwift's report door.
///
/// `Ok(())` when reported **or** when the workspace has no CoreSwift connection (the normal state
/// for an account that never connected). `Err(reason)` carries the sentence to log; the caller
/// decides — the text was already sent either way.
///
/// Runs in the calling task's database scope: callers inside a spawned task must wrap this in
/// [`crate::db::tenant_scope`] (see [`spawn_report`]).
pub async fn report_sent_text(
    pool: &PgPool,
    tenant_id: Uuid,
    phone: &str,
    sent_at: Option<DateTime<Utc>>,
    detail: Value,
) -> Result<(), String> {
    let Some(conn) = crate::handlers::coreswift_external::resolve_conn(pool, tenant_id).await?
    else {
        // Not connected to CoreSwift — nothing to report to, not an error.
        return Ok(());
    };

    let url = format!("{}{REPORT_PATH}", conn.base_url.trim_end_matches('/'));
    let mut body = json!({
        "phone": phone,
        "channel": "sms",
        "source": SOURCE,
        "detail": detail,
    });
    if let Some(at) = sent_at {
        body["sent_at"] = json!(at.to_rfc3339());
    }

    let resp = reqwest::Client::new()
        .post(&url)
        .bearer_auth(&conn.api_key)
        .json(&body)
        .timeout(std::time::Duration::from_secs(REPORT_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| format!("CoreSwift message-cap report failed at {url}: {e}"))?;

    let status = resp.status();
    if !status.is_success() {
        let text: String = resp
            .text()
            .await
            .unwrap_or_default()
            .chars()
            .take(300)
            .collect();
        return Err(format!(
            "CoreSwift message-cap report answered {status} at {url}: {text}"
        ));
    }
    Ok(())
}

/// Best-effort report on its own task: returns immediately, logs any failure, never touches the
/// send that already succeeded. `detail` is the free-form note stored on CoreSwift's log row
/// (which path sent the text, the message id, etc.) — never a body or personal data.
pub fn spawn_report(
    pool: PgPool,
    tenant_id: Uuid,
    phone: String,
    sent_at: Option<DateTime<Utc>>,
    detail: Value,
) {
    tokio::spawn(async move {
        // A spawned task carries no task-local database scope: set the tenant's scope here so
        // `provider_keys` resolves to this account's CoreSwift connection.
        let result = crate::db::tenant_scope(
            tenant_id,
            report_sent_text(&pool, tenant_id, &phone, sent_at, detail),
        )
        .await;
        if let Err(reason) = result {
            tracing::warn!(
                %tenant_id,
                error = %reason,
                "message-cap report failed; the text was still sent"
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_texts_from_this_app_count_and_sibling_apps_do_not() {
        // MCR's own text — no source_app, or named.
        assert!(gateway_text_counts(None, None));
        assert!(gateway_text_counts(Some(""), None));
        assert!(gateway_text_counts(Some("missedcallrespondr"), None));
        // CoreSwift's own automations and any sibling's texts already count where they belong.
        assert!(!gateway_text_counts(Some("coreswift"), None));
        assert!(!gateway_text_counts(Some("funnelswift"), None));
        assert!(!gateway_text_counts(
            Some("incentiveswift"),
            Some("welcome")
        ));
    }

    #[test]
    fn a_keyword_confirmation_is_a_reply_and_never_counts() {
        assert!(!gateway_text_counts(
            Some("missedcallrespondr"),
            Some("keyword_confirmation")
        ));
        assert!(!gateway_text_counts(None, Some("keyword_confirmation")));
    }

    #[test]
    fn campaign_kinds_count_only_when_the_business_started_the_text() {
        assert!(crate_kind_counts("text_back"));
        assert!(crate_kind_counts("unprompted"));
        assert!(!crate_kind_counts("reply"));
        assert!(!crate_kind_counts("staff_alert"));
    }

    /// LIVE PROOF (kanban t_21811405) — posts ONE text to the probe phone through the real report
    /// path against the live CoreSwift door. Ignored by default; run on purpose with the live
    /// app database and the workspace's stored CoreSwift key:
    ///
    /// ```text
    /// MCR_CAP_PROOF_TENANT=<workspace uuid> MCR_CAP_PROOF_PHONE=+1... \
    ///   cargo test --bin missedcallrespondr message_cap_report_live -- --ignored --nocapture
    /// ```
    #[tokio::test]
    #[ignore]
    async fn message_cap_report_live() {
        let tenant: Uuid = std::env::var("MCR_CAP_PROOF_TENANT")
            .expect("MCR_CAP_PROOF_TENANT")
            .parse()
            .expect("MCR_CAP_PROOF_TENANT must be a uuid");
        let phone = std::env::var("MCR_CAP_PROOF_PHONE").expect("MCR_CAP_PROOF_PHONE");
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL");
        let pool = crate::db::connect_service(&url, 2)
            .await
            .expect("connect to the app database");
        report_sent_text(
            &pool,
            tenant,
            &phone,
            Some(Utc::now()),
            json!({"via": "proof", "kanban": "t_21811405"}),
        )
        .await
        .expect("the report door answered 201");
        println!("reported one marketing text to {phone} for tenant {tenant}");
    }
}
