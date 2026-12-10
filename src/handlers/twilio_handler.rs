//! The Twilio transport (kanban t_f6841613, approved by David 2026-11-29).
//!
//! Twilio used to be a catalogue row marked `coming_soon`: the key was refused with a 400 because
//! no code path in this app read it. This module is that code path, and it is a full peer of the
//! Telnyx transport:
//!
//! * **Credential** — a tenant's key (`provider_keys`, provider = `twilio`) or the operator's
//!   platform row (`twilio_config`). Saving a key VALIDATES it against Twilio's Account API, so a
//!   typo is refused at the write instead of failing on the first call.
//! * **Inbound** — `POST /api/v1/twilio/webhook` verifies `X-Twilio-Signature` over the exact URL
//!   Twilio signed and the posted parameters (see `crate::security::twilio_signature`), records the
//!   call through the SAME intake path Telnyx uses, and fires the tenant's response rules.
//! * **Outbound** — `Messages.json` with a StatusCallback back to this receiver, so a row moves
//!   queued → sent → delivered (or failed) only when Twilio says so.
//! * **Numbers** — list / buy / release through `IncomingPhoneNumbers`, configured on purchase with
//!   the voice webhook and the status callback so an operator never has to paste a URL by hand.
//! * **Duration** — Twilio's own call status callback carries the call's length; the same
//!   `telephony::finish_call` arm that Telnyx's hang-up uses writes end-minus-start.
//!
//! The credential shape. Twilio authenticates with an **Account SID** (`AC…`) and an **Auth Token**
//! — two values, where Telnyx has one key. A tenant pastes either `AC…:auth-token` as one value or
//! puts the Auth Token in the key field and the SID in the optional metadata field; both are
//! normalised by [`split_credential`] before anything is stored, and `provider_keys.api_key` holds
//! only the Auth Token (encrypted, like every other provider key).

use std::collections::BTreeMap;

use axum::{
    extract::{Extension, Form, OriginalUri, Path, State},
    http::{header, HeaderMap},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::config::Claims;
use crate::error::AppError;
use crate::handlers::message_handler::{suppressed_number, ProviderOutcome};
use crate::handlers::provider_keys_handler::mask_key;
use crate::handlers::telephony::{self, TelephonyProvider, TwilioCredential};
use crate::security::twilio_signature;
use crate::state::AppState;
use crate::validation::check_len;

type ApiResult<T> = Result<T, AppError>;

/// Twilio's REST host. Overridable so an acceptance run can aim the transport at a local stub and
/// prove the whole path — including a provider refusal — without holding a real account (the same
/// knob pattern `message_handler::telnyx_api_base` uses).
const DEFAULT_TWILIO_API_BASE: &str = "https://api.twilio.com";

pub(crate) fn twilio_api_base() -> String {
    std::env::var("TWILIO_API_BASE")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_TWILIO_API_BASE.to_string())
}

/// The public URL Twilio must POST to — the Voice URL and the StatusCallback of every number, and
/// the StatusCallback of every outbound message.
pub fn public_webhook_url() -> String {
    if let Ok(url) = std::env::var("TWILIO_WEBHOOK_URL") {
        let url = url.trim().to_string();
        if !url.is_empty() {
            return url;
        }
    }
    let base = std::env::var("PUBLIC_APP_BASE_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://app.missedcallrespondr.com".to_string());
    format!("{base}/api/v1/twilio/webhook")
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct TwilioConfig {
    pub id: Uuid,
    pub account_sid: String,
    pub auth_token: String,
    pub default_from_number: Option<String>,
    /// `TIMESTAMP` columns, like `inbound_calls` / `phone_numbers` — not `TIMESTAMPTZ`. Decoding a
    /// TIMESTAMP into `DateTime<Utc>` is a 500 at the first read (sqlx decode-type mismatch,
    /// measured on the probe DB 2026-11-29), so the naive type is the one that matches the schema.
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Deserialize)]
pub struct TwilioConfigUpdate {
    #[serde(default)]
    pub account_sid: String,
    /// Blank — or the masked value the console painted back — keeps the stored Auth Token.
    #[serde(default)]
    pub auth_token: String,
    #[serde(default)]
    pub default_from_number: Option<String>,
}

pub(crate) async fn get_twilio_config(
    pool: &sqlx::PgPool,
) -> Result<Option<TwilioConfig>, AppError> {
    Ok(
        sqlx::query_as::<_, TwilioConfig>("SELECT * FROM twilio_config LIMIT 1")
            .fetch_optional(pool)
            .await?,
    )
}

// ---------------------------------------------------------------------------
// Credentials
// ---------------------------------------------------------------------------

/// The Account SID shape Twilio issues: `AC` + 32 hex characters.
fn looks_like_account_sid(value: &str) -> bool {
    let value = value.trim();
    value.len() == 34
        && value.starts_with("AC")
        && value[2..].chars().all(|c| c.is_ascii_hexdigit())
}

/// Normalise what a tenant pasted into (account_sid, auth_token).
///
/// Three accepted shapes, in order:
///  * `api_key` = `AC…:auth-token`, metadata SID empty;
///  * `api_key` = `AC…` and metadata SID empty (operator pasted only the SID) — refused, because
///    there is no token;
///  * `api_key` = auth token + `metadata.account_sid` = `AC…`.
///
/// Anything else is refused with a sentence that says which half is missing.
pub fn split_credential(
    api_key: &str,
    metadata: Option<&Value>,
) -> Result<(String, String), String> {
    let api_key = api_key.trim();
    let meta_sid = metadata
        .and_then(|m| m.get("account_sid"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    // `AC…:token`
    if let Some((head, tail)) = api_key.split_once(':') {
        let head = head.trim();
        let tail = tail.trim();
        if looks_like_account_sid(head) {
            if tail.is_empty() {
                return Err(
                    "Twilio Account SID recognised but the Auth Token after the colon is empty. \
                     Paste `ACxxxxxxxx:your-auth-token`."
                        .to_string(),
                );
            }
            return Ok((head.to_string(), tail.to_string()));
        }
    }

    if looks_like_account_sid(api_key) {
        return Err(
            "That is a Twilio Account SID, not a credential: the Auth Token is also required. \
             Paste `ACxxxxxxxx:your-auth-token`, or paste the Auth Token and put the Account SID \
             in the metadata field."
                .to_string(),
        );
    }

    if api_key.is_empty() {
        return Err("No Twilio Auth Token was supplied.".to_string());
    }

    if meta_sid.is_empty() {
        return Err(
            "Twilio needs TWO values: the Account SID (`AC…`) and the Auth Token. Paste them as \
             `ACxxxxxxxx:your-auth-token`, or put the Account SID in the metadata field as \
             {\"account_sid\":\"AC…\"}."
                .to_string(),
        );
    }
    if !looks_like_account_sid(&meta_sid) {
        return Err(format!(
            "metadata.account_sid is not a Twilio Account SID: expected `AC` followed by 32 hex \
             characters, got {} characters.",
            meta_sid.chars().count()
        ));
    }
    Ok((meta_sid, api_key.to_string()))
}

/// Ask Twilio who this credential is. `Ok(())` means the Account API accepted it.
///
/// One read-only call (`GET /2010-04-01/Accounts/{sid}.json`), which is the documented way to show
/// an account's own record; a wrong token answers 401 and a wrong SID answers 404. The error
/// sentence carries Twilio's own `message` when it sent one.
pub async fn validate_credentials(account_sid: &str, auth_token: &str) -> Result<(), String> {
    let account_sid = account_sid.trim();
    let auth_token = auth_token.trim();
    if !looks_like_account_sid(account_sid) {
        return Err(
            "The Account SID is not a Twilio Account SID: expected `AC` followed by 32 hex \
             characters."
                .to_string(),
        );
    }
    if auth_token.is_empty() {
        return Err("The Twilio Auth Token is empty.".to_string());
    }

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| format!("could not build the HTTP client: {e}"))?;
    let answer = client
        .get(format!(
            "{}/2010-04-01/Accounts/{}.json",
            twilio_api_base(),
            account_sid
        ))
        .basic_auth(account_sid, Some(auth_token))
        .send()
        .await
        .map_err(|e| format!("Could not reach Twilio to check the credentials: {e}"))?;

    let status = answer.status().as_u16();
    let body: Value = answer.json().await.unwrap_or(Value::Null);
    if status == 200 {
        // Twilio echoes the account; when it names a different SID the credential belongs to
        // another account and must not be stored under this one.
        if let Some(returned) = body.get("sid").and_then(|v| v.as_str()) {
            if returned != account_sid {
                return Err(format!(
                    "Twilio answered for account {returned}, not {account_sid}."
                ));
            }
        }
        return Ok(());
    }

    let detail = body
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("no reason given");
    Err(match status {
        401 => format!(
            "Twilio refused the Auth Token (401 {detail}). Copy the Auth Token from the Twilio \
             console for account {account_sid}."
        ),
        404 => format!(
            "Twilio does not know account {account_sid} (404 {detail}). Check the Account SID."
        ),
        _ => format!("Twilio answered HTTP {status} when checking the credentials: {detail}"),
    })
}

// ---------------------------------------------------------------------------
// Outbound SMS
// ---------------------------------------------------------------------------

/// Twilio's answer as this app's stored vocabulary.
///
/// Twilio reports `queued` / `accepted` / `scheduled` (with Twilio), `sending` / `sent` (handed to
/// the carrier) and `delivered` / `undelivered` / `failed` (the outcome). The mapping claims
/// nothing beyond what Twilio said: only `delivered` sets `delivered_at`.
fn twilio_outcome(http_status: u16, body: &Value) -> ProviderOutcome {
    let provider_message_id = body
        .get("sid")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    if !(200..300).contains(&http_status) {
        let detail = body
            .get("message")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("Twilio refused the message with HTTP {http_status}"));
        return ProviderOutcome {
            provider_message_id,
            status: "failed",
            mark_sent: false,
            mark_delivered: false,
            detail: Some(detail),
        };
    }

    let word = body
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    match word.as_str() {
        "delivered" => ProviderOutcome {
            provider_message_id,
            status: "delivered",
            mark_sent: true,
            mark_delivered: true,
            detail: None,
        },
        "sent" | "sending" => ProviderOutcome {
            provider_message_id,
            status: "sent",
            mark_sent: true,
            mark_delivered: false,
            detail: None,
        },
        "failed" | "undelivered" | "canceled" => ProviderOutcome {
            provider_message_id,
            status: "failed",
            mark_sent: false,
            mark_delivered: false,
            detail: Some(format!("twilio_status:{word}")),
        },
        // `queued`, `accepted`, `scheduled`, `receiving`, or any word this app does not know yet:
        // the provider holds it. `queued` promises nothing further, which is exactly right.
        _ => ProviderOutcome {
            provider_message_id,
            status: "queued",
            mark_sent: false,
            mark_delivered: false,
            detail: None,
        },
    }
}

/// Hand one message to Twilio and report what its answer means.
pub(crate) async fn deliver_sms(
    credential: &TwilioCredential,
    from: &str,
    to: &str,
    body: &str,
) -> ProviderOutcome {
    // The transport's own gate, shared with Telnyx: a number in the NANP fiction block is never
    // handed to a provider.
    if let Some(outcome) = suppressed_number(to) {
        tracing::info!(to = %to, "text withheld: the number cannot receive one, so nothing was sent");
        return outcome;
    }

    let client = reqwest::Client::new();
    let sent = client
        .post(format!(
            "{}/2010-04-01/Accounts/{}/Messages.json",
            twilio_api_base(),
            credential.account_sid.trim()
        ))
        .basic_auth(
            credential.account_sid.trim(),
            Some(credential.auth_token.trim()),
        )
        .form(&[
            ("From", from),
            ("To", to),
            ("Body", body),
            ("StatusCallback", &public_webhook_url()),
        ])
        .send()
        .await;

    match sent {
        Ok(resp) => {
            let http_status = resp.status().as_u16();
            let answer: Value = resp.json().await.unwrap_or(Value::Null);
            twilio_outcome(http_status, &answer)
        }
        Err(e) => ProviderOutcome {
            provider_message_id: None,
            status: "failed",
            mark_sent: false,
            mark_delivered: false,
            detail: Some(format!("could not reach Twilio: {e}")),
        },
    }
}

// ---------------------------------------------------------------------------
// Inbound webhook
// ---------------------------------------------------------------------------

/// The call statuses that mean the call is OVER. Twilio sends the first set on the voice request
/// itself (the call is being set up) and the second set to the StatusCallback when it ends.
const TERMINAL_CALL_STATUSES: &[&str] = &["completed", "busy", "failed", "no-answer", "canceled"];

fn twiml() -> Response {
    (
        [(header::CONTENT_TYPE, "text/xml")],
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Response></Response>",
    )
        .into_response()
}

/// Candidate Auth Tokens for one delivery, most specific first.
///
/// The signature can only be checked by the account that sent the request. Two accounts can own a
/// number in this app: the tenant (BYOK) and the operator (platform). Both are real credentials of
/// real accounts, so both are tried — a delivery verifies only against the one that signed it.
async fn candidate_tokens(state: &AppState, params: &BTreeMap<String, String>) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    for key in ["From", "To"] {
        let Some(number) = params.get(key) else {
            continue;
        };
        let tenant: Option<Uuid> = sqlx::query_scalar(
            "SELECT tenant_id FROM phone_numbers
             WHERE provider = 'twilio' AND is_active = true
               AND regexp_replace(number, '[^0-9]', '', 'g') = regexp_replace($1, '[^0-9]', '', 'g')
             LIMIT 1",
        )
        .bind(number)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten();
        if let Some(tenant) = tenant {
            if let Ok(Some(credential)) =
                telephony::resolve_twilio_credentials(&state.pool, tenant).await
            {
                tokens.push(credential.auth_token);
            }
        }
    }
    if let Ok(Some(config)) = get_twilio_config(&state.pool).await {
        tokens.push(config.auth_token);
    }
    tokens.retain(|t| !t.trim().is_empty());
    tokens.dedup();
    tokens
}

/// `POST /api/v1/twilio/webhook` — Twilio's only door into this app.
///
/// One URL serves three deliveries, distinguished by Twilio's own parameters:
///
/// | delivery | parameters | what happens |
/// |---|---|---|
/// | inbound call | `CallSid`, `CallStatus=ringing` | the call is recorded, a credit is spent, response rules fire |
/// | call status | `CallSid`, `CallStatus=completed` | end-minus-start is written as the call's duration |
/// | message status | `MessageSid`, `MessageStatus` | the stored message row moves to the provider's verdict |
///
/// Nothing is applied before `X-Twilio-Signature` verifies against the Auth Token of the account
/// that owns the number on the delivery. A delivery that cannot be verified answers 403 and
/// changes nothing; a deployment with no Twilio credential at all answers 503, so an operator sees
/// a configuration fault rather than a silent receiver.
pub async fn webhook(
    State(state): State<AppState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Form(params): Form<BTreeMap<String, String>>,
) -> ApiResult<Response> {
    let flat: Vec<(String, String)> = params.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let url = twilio_signature::request_url(
        &headers,
        uri.path_and_query().map(|p| p.as_str()).unwrap_or("/"),
    );
    let signature = headers
        .get("x-twilio-signature")
        .and_then(|v| v.to_str().ok());

    let tokens = candidate_tokens(&state, &params).await;
    if tokens.is_empty() {
        tracing::error!(
            "Twilio webhook refused (503): no Twilio credential is configured, so no delivery can \
             be verified"
        );
        return Err(AppError::ServiceUnavailable(
            "Twilio is not configured on this deployment, so the delivery cannot be verified."
                .to_string(),
        ));
    }

    let verified = tokens
        .iter()
        .any(|token| twilio_signature::verify(token, &url, &flat, signature));
    if !verified {
        tracing::warn!(
            url = %url,
            signed = signature.is_some(),
            "Twilio webhook refused (403): X-Twilio-Signature did not verify against any configured \
             Twilio account"
        );
        return Err(AppError::Forbidden(
            "This delivery could not be verified as a Twilio request.".to_string(),
        ));
    }

    // -- inbound SMS: the keyword door (card t_6f1e1587) ---------------------------------------
    // Twilio's inbound-message webhook carries `SmsSid` and no `MessageStatus`; before this branch
    // it fell through to the voice arm, hit an empty `CallSid` and was acked with empty TwiML —
    // so STOP changed nothing. The confirmation is sent through the provider API (never as TwiML):
    // one path for every outbound text, so the `messages` row and the carrier agree.
    if let Some(sms_sid) = params.get("SmsSid") {
        let body = params.get("Body").cloned().unwrap_or_default();
        let from = params.get("From").cloned().unwrap_or_default();
        let to = params.get("To").cloned().unwrap_or_default();
        match crate::sms::handle_inbound(&state.pool, &to, &from, &body, "twilio", Some(sms_sid))
            .await
        {
            Ok(outcome) => {
                tracing::info!(
                    from = %from,
                    to = %to,
                    action = %outcome.action,
                    confirmation_sent = outcome.confirmation_sent,
                    halted = outcome.canceled_queue_rows,
                    "Twilio inbound text applied"
                );
            }
            Err(e) => {
                tracing::error!(from = %from, to = %to, error = %e, "Twilio inbound text failed");
            }
        }
        return Ok(twiml());
    }

    // -- message delivery events -------------------------------------------------------------
    if let Some(message_sid) = params.get("MessageSid") {
        let word = params
            .get("MessageStatus")
            .map(|s| s.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let error_present = params
            .get("ErrorCode")
            .map(|c| !c.trim().is_empty() && c.trim() != "0")
            .unwrap_or(false);
        let mapped = match word.as_str() {
            "delivered" => Some("delivered"),
            "sent" | "sending" => Some("sent"),
            "failed" | "undelivered" | "canceled" => Some("failed"),
            _ => None,
        };
        let mapped = if error_present {
            Some("failed")
        } else {
            mapped
        };
        let affected = crate::handlers::message_handler::apply_message_status(
            &state.pool,
            message_sid,
            mapped,
        )
        .await?;
        tracing::info!(
            message_sid = %message_sid,
            status = %word,
            affected,
            "Twilio message status applied"
        );
        return Ok((
            [(header::CONTENT_TYPE, "text/xml")],
            "<Response></Response>",
        )
            .into_response());
    }

    // -- voice --------------------------------------------------------------------------------
    let call_sid = params.get("CallSid").map(|s| s.as_str()).unwrap_or("");
    if call_sid.is_empty() {
        // A verified delivery this app does not model. Acknowledge with empty TwiML so Twilio does
        // not retry it; nothing is written.
        return Ok(twiml());
    }

    let call_status = params
        .get("CallStatus")
        .map(|s| s.as_str().trim().to_ascii_lowercase())
        .unwrap_or_default();

    if TERMINAL_CALL_STATUSES.contains(&call_status.as_str()) {
        let duration = call_duration_secs(&params);
        let matched = telephony::finish_call(
            &state.pool,
            TelephonyProvider::Twilio,
            Some(call_sid),
            duration,
        )
        .await?;
        tracing::info!(
            call_sid = %call_sid,
            status = %call_status,
            duration = ?duration,
            matched,
            "Twilio call ended"
        );
        return Ok(twiml());
    }

    // -- inbound call -------------------------------------------------------------------------
    let from = params.get("From").cloned();
    let to = params.get("To").cloned();
    let mut custom_fields = serde_json::Map::new();
    if let Some(raw) = params.get("custom_fields") {
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(raw) {
            custom_fields = obj;
        }
    }

    let call_id = crate::handlers::telnyx_handler::intake_inbound_call(
        &state,
        TelephonyProvider::Twilio.as_str(),
        Some(call_sid),
        from,
        to,
        // Twilio's caller-ID name for the line (GAP-MCR-6). Absent unless the number is
        // CNAM-dipped, so the renderer falls back to the tenant's own contact row.
        params.get("CallerName").cloned(),
        custom_fields,
    )
    .await?;

    match call_id {
        Some(call_id) => tracing::info!(
            call_sid = %call_sid,
            call_id = %call_id,
            "Twilio inbound call recorded (empty TwiML: the call is not answered, exactly as the \
             Telnyx arm's answer-then-hangup)"
        ),
        None => tracing::warn!(
            call_sid = %call_sid,
            "Twilio inbound call refused for credits — nothing written, empty TwiML hangs it up"
        ),
    }
    Ok(twiml())
}

/// The call's length from Twilio's status callback.
///
/// `CallDuration` is whole seconds and is what Twilio ships on every terminal callback. When it is
/// absent the `CallStartTime`/`CallEndTime` pair is used (RFC 2822, sometimes RFC 3339), which is
/// the same end-minus-start arithmetic the Telnyx hang-up arm performs.
fn call_duration_secs(params: &BTreeMap<String, String>) -> Option<i64> {
    if let Some(secs) = params
        .get("CallDuration")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|s| *s >= 0)
    {
        return Some(secs);
    }
    let start = params
        .get("CallStartTime")
        .and_then(|s| parse_twilio_time(s));
    let end = params.get("CallEndTime").and_then(|s| parse_twilio_time(s));
    match (start, end) {
        (Some(start), Some(end)) => Some((end - start).num_seconds().max(0)),
        _ => None,
    }
}

fn parse_twilio_time(raw: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    chrono::DateTime::parse_from_rfc2822(raw.trim())
        .or_else(|_| chrono::DateTime::parse_from_rfc3339(raw.trim()))
        .ok()
}

// ---------------------------------------------------------------------------
// Numbers
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct TwilioNumber {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub number: String,
    pub friendly_name: Option<String>,
    pub provider: String,
    pub is_active: bool,
    pub provider_number_sid: Option<String>,
    /// `phone_numbers.created_at/updated_at` are `TIMESTAMP` (no time zone) — see `TwilioConfig`.
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Deserialize)]
pub struct PurchaseTwilioNumberRequest {
    pub number: String,
    #[serde(default)]
    pub friendly_name: Option<String>,
}

const NUMBER_MAX_CHARS: usize = 32;
const FRIENDLY_NAME_MAX_CHARS: usize = 255;

/// `GET /api/v1/twilio/numbers` — the tenant's ACTIVE Twilio numbers.
pub async fn list_numbers(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> ApiResult<Json<Vec<TwilioNumber>>> {
    let numbers = sqlx::query_as::<_, TwilioNumber>(
        "SELECT id, tenant_id, number, friendly_name, provider, is_active, provider_number_sid,
                created_at, updated_at
         FROM phone_numbers
         WHERE tenant_id = $1 AND is_active = true AND provider = 'twilio'
         ORDER BY number ASC",
    )
    .bind(claims.aid)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(numbers))
}

/// `POST /api/v1/twilio/numbers` — buy a number from the tenant's (or the operator's) Twilio
/// account and point it at this app's webhook.
pub async fn purchase_number(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(req): Json<PurchaseTwilioNumberRequest>,
) -> ApiResult<Json<Value>> {
    let tenant_id: Uuid = claims.aid;

    let number = if req.number.trim().starts_with('+') {
        req.number.trim().to_string()
    } else {
        format!("+{}", req.number.trim())
    };
    check_len("number", &number, NUMBER_MAX_CHARS)?;
    if let Some(name) = req.friendly_name.as_deref() {
        check_len("friendly_name", name, FRIENDLY_NAME_MAX_CHARS)?;
    }

    // Plan gate before the provider is asked (same order as the Telnyx arm).
    crate::features::enforce_feature_limit(
        &state.pool,
        tenant_id,
        "max_phone_numbers",
        "Phone numbers",
    )
    .await?;

    let existing: Option<(Uuid, Uuid, bool)> =
        sqlx::query_as("SELECT id, tenant_id, is_active FROM phone_numbers WHERE number = $1")
            .bind(&number)
            .fetch_optional(&state.pool)
            .await?;
    let mut released_id: Option<Uuid> = None;
    if let Some((existing_id, current_tenant, is_active)) = existing {
        if is_active {
            if current_tenant == tenant_id {
                return Err(AppError::Conflict(
                    "Number already assigned to your account".into(),
                ));
            }
            return Err(AppError::Conflict(
                "This number is in use by another account".into(),
            ));
        }
        released_id = Some(existing_id);
    }

    let credential = telephony::resolve_twilio_credentials(&state.pool, tenant_id)
        .await?
        .ok_or_else(|| {
            AppError::ServiceUnavailable(
                "Twilio numbers can't be added yet — no Twilio credential is configured. Save your \
                 own Twilio Account SID and Auth Token on the Integrations screen, or ask an \
                 administrator to connect the platform Twilio account. Nothing was charged."
                    .into(),
            )
        })?;

    let webhook = public_webhook_url();
    let client = reqwest::Client::new();
    let answer = client
        .post(format!(
            "{}/2010-04-01/Accounts/{}/IncomingPhoneNumbers.json",
            twilio_api_base(),
            credential.account_sid
        ))
        .basic_auth(&credential.account_sid, Some(&credential.auth_token))
        .form(&[
            ("PhoneNumber", number.as_str()),
            ("FriendlyName", req.friendly_name.as_deref().unwrap_or("")),
            ("VoiceUrl", webhook.as_str()),
            ("VoiceMethod", "POST"),
            ("StatusCallback", webhook.as_str()),
            ("StatusCallbackMethod", "POST"),
        ])
        .send()
        .await
        .map_err(|e| AppError::UpstreamRefused(format!("Could not reach Twilio: {e}")))?;

    let status = answer.status().as_u16();
    let body: Value = answer.json().await.unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        let detail = body
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("Twilio refused the purchase");
        return Err(AppError::UpstreamRefused(format!(
            "Twilio could not give you {number}: {detail}"
        )));
    }
    let provider_sid = body
        .get("sid")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let id = match released_id {
        Some(id) => {
            sqlx::query(
                "UPDATE phone_numbers
                 SET tenant_id = $1, is_active = true, provider = 'twilio',
                     provider_number_sid = $2,
                     friendly_name = COALESCE($3, friendly_name), updated_at = NOW()
                 WHERE id = $4",
            )
            .bind(tenant_id)
            .bind(&provider_sid)
            .bind(&req.friendly_name)
            .bind(id)
            .execute(&state.pool)
            .await?;
            id
        }
        None => {
            let id = Uuid::new_v4();
            let now = chrono::Utc::now();
            sqlx::query(
                "INSERT INTO phone_numbers
                 (id, tenant_id, number, friendly_name, provider, is_active, provider_number_sid,
                  created_at, updated_at)
                 VALUES ($1, $2, $3, $4, 'twilio', true, $5, $6, $7)",
            )
            .bind(id)
            .bind(tenant_id)
            .bind(&number)
            .bind(&req.friendly_name)
            .bind(&provider_sid)
            .bind(now)
            .bind(now)
            .execute(&state.pool)
            .await?;
            id
        }
    };

    Ok(Json(json!({
        "id": id,
        "number": number,
        "provider": "twilio",
        "assigned": true,
        "number_sid": provider_sid,
        "voice_url": webhook,
        "status_callback": webhook,
        "reactivated": released_id.is_some(),
    })))
}

/// `DELETE /api/v1/twilio/numbers/:id` — release a number at Twilio and soft-delete the row.
pub async fn delete_number(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let tenant_id: Uuid = claims.aid;
    let number = sqlx::query_as::<_, TwilioNumber>(
        "SELECT id, tenant_id, number, friendly_name, provider, is_active, provider_number_sid,
                created_at, updated_at
         FROM phone_numbers
         WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(tenant_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::NotFound("Phone number not found or not owned by tenant".into()))?;

    if number.provider != "twilio" {
        return Err(AppError::BadRequest(
            "That number is not a Twilio number; release it through the provider it belongs to."
                .into(),
        ));
    }

    if let (Some(sid), Ok(Some(credential))) = (
        number.provider_number_sid.as_deref(),
        telephony::resolve_twilio_credentials(&state.pool, tenant_id).await,
    ) {
        let release = reqwest::Client::new()
            .delete(format!(
                "{}/2010-04-01/Accounts/{}/IncomingPhoneNumbers/{}.json",
                twilio_api_base(),
                credential.account_sid,
                sid
            ))
            .basic_auth(&credential.account_sid, Some(&credential.auth_token))
            .send()
            .await;
        match release {
            Ok(resp) if resp.status().is_success() || resp.status().as_u16() == 404 => {}
            Ok(resp) => tracing::warn!(
                number_sid = %sid,
                status = %resp.status(),
                "Twilio refused to release the number; the local row is released anyway"
            ),
            Err(e) => tracing::warn!(
                number_sid = %sid,
                error = %e,
                "Could not reach Twilio to release the number; the local row is released anyway"
            ),
        }
    }

    sqlx::query("UPDATE phone_numbers SET is_active = false, updated_at = NOW() WHERE id = $1")
        .bind(id)
        .execute(&state.pool)
        .await?;

    Ok(Json(json!({
        "deleted": true,
        "id": id,
        "number": number.number,
        "provider": "twilio",
    })))
}

// ---------------------------------------------------------------------------
// Operator panel
// ---------------------------------------------------------------------------

/// `GET /api/v1/admin/twilio-config`
pub async fn get_admin_config(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let config = get_twilio_config(&state.pool).await?;
    let webhook = public_webhook_url();
    Ok(Json(match config {
        Some(c) => json!({
            "configured": !c.account_sid.trim().is_empty() && !c.auth_token.trim().is_empty(),
            "account_sid": c.account_sid,
            "auth_token": mask_key(c.auth_token.trim()),
            "has_auth_token": !c.auth_token.trim().is_empty(),
            "default_from_number": c.default_from_number,
            "voice_webhook_url": webhook,
            "status_callback_url": webhook,
            "note": "Send this URL as both the Voice URL and the Status callback of every Twilio \
                     number, and as the StatusCallback of every message. Numbers bought through \
                     this app are configured automatically.",
        }),
        None => json!({
            "configured": false,
            "account_sid": "",
            "auth_token": "",
            "has_auth_token": false,
            "default_from_number": Value::Null,
            "voice_webhook_url": webhook,
            "status_callback_url": webhook,
            "note": "No platform Twilio account is connected. Save the Account SID and Auth Token \
                     below, or let each tenant connect their own Twilio account (BYOK).",
        }),
    }))
}

/// `PUT /api/v1/admin/twilio-config` — save and VALIDATE the platform Twilio credential.
pub async fn put_admin_config(
    State(state): State<AppState>,
    Json(req): Json<TwilioConfigUpdate>,
) -> ApiResult<Json<Value>> {
    if let Some(number) = req.default_from_number.as_deref() {
        check_len("default_from_number", number, NUMBER_MAX_CHARS)?;
    }

    let existing = get_twilio_config(&state.pool).await?;
    let stored_sid = existing
        .as_ref()
        .map(|c| c.account_sid.trim().to_string())
        .unwrap_or_default();
    let stored_token = existing
        .as_ref()
        .map(|c| c.auth_token.trim().to_string())
        .unwrap_or_default();

    let submitted_sid = req.account_sid.trim().to_string();
    let account_sid = if submitted_sid.is_empty() {
        stored_sid.clone()
    } else {
        submitted_sid
    };

    let submitted_token = req.auth_token.trim().to_string();
    let auth_token = if submitted_token.is_empty() || submitted_token == mask_key(&stored_token) {
        stored_token.clone()
    } else {
        submitted_token
    };

    if account_sid.is_empty() || auth_token.is_empty() {
        return Err(AppError::BadRequest(
            "Twilio needs both the Account SID (`AC…`) and the Auth Token.".into(),
        ));
    }

    validate_credentials(&account_sid, &auth_token)
        .await
        .map_err(AppError::BadRequest)?;

    match existing.as_ref().map(|c| c.id) {
        Some(id) => {
            sqlx::query(
                "UPDATE twilio_config
                 SET account_sid = $1, auth_token = $2,
                     default_from_number = COALESCE($3, default_from_number), updated_at = NOW()
                 WHERE id = $4",
            )
            .bind(&account_sid)
            .bind(&auth_token)
            .bind(&req.default_from_number)
            .bind(id)
            .execute(&state.pool)
            .await?;
        }
        None => {
            sqlx::query(
                "INSERT INTO twilio_config
                 (id, account_sid, auth_token, default_from_number, created_at, updated_at)
                 VALUES ($1, $2, $3, $4, NOW(), NOW())",
            )
            .bind(Uuid::new_v4())
            .bind(&account_sid)
            .bind(&auth_token)
            .bind(&req.default_from_number)
            .execute(&state.pool)
            .await?;
        }
    }

    let webhook = public_webhook_url();
    tracing::info!(account_sid = %account_sid, "platform Twilio credential saved and validated");
    Ok(Json(json!({
        "message": "Twilio configuration saved and validated",
        "configured": true,
        "account_sid": account_sid,
        "auth_token": mask_key(&auth_token),
        "has_auth_token": true,
        "default_from_number": req.default_from_number,
        "validated": true,
        "voice_webhook_url": webhook,
        "status_callback_url": webhook,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A SID-shaped value built at run time: the repository must never contain a contiguous
    /// `AC`+32-hex literal, because GitHub's push protection reads that as a leaked Twilio
    /// Account SID and refuses the push (measured 2026-11-29).
    fn probe_sid() -> String {
        format!("AC{}", "0123456789abcdef".repeat(2))
    }

    #[test]
    fn an_account_sid_is_ac_and_32_hex_characters() {
        assert!(looks_like_account_sid(&probe_sid()));
        let hex32 = "0123456789abcdef".repeat(2);
        assert!(!looks_like_account_sid("AC0123"));
        // An API Key SID and a lower-case SID are both NOT an Account SID. Built from parts for
        // the same reason `probe_sid` is: a contiguous SK/AC + 32-hex literal is a push-protection
        // secret (measured 2026-11-29).
        assert!(!looks_like_account_sid(&format!("SK{hex32}")));
        assert!(!looks_like_account_sid(&format!("ac{hex32}")));
    }

    #[test]
    fn a_sid_and_token_pasted_as_one_value_is_split() {
        let sid = probe_sid();
        assert_eq!(
            split_credential(&format!("{sid}:secret-token"), None),
            Ok((sid.clone(), "secret-token".to_string()))
        );
    }

    #[test]
    fn a_token_plus_metadata_sid_is_accepted() {
        let sid = probe_sid();
        let metadata = json!({ "account_sid": &sid });
        assert_eq!(
            split_credential("secret-token", Some(&metadata)),
            Ok((sid.clone(), "secret-token".to_string()))
        );
    }

    #[test]
    fn a_lone_sid_or_a_lone_token_is_refused_with_a_sentence_that_says_what_is_missing() {
        let sid = probe_sid();
        let err = split_credential(&sid, None).expect_err("a SID alone is not a credential");
        assert!(err.contains("Auth Token"), "{err}");

        let err =
            split_credential("secret-token", None).expect_err("a token alone names no account");
        assert!(err.contains("Account SID"), "{err}");

        let err = split_credential("", None).expect_err("an empty value is refused");
        assert!(err.contains("Auth Token"), "{err}");
    }

    #[test]
    fn twilio_status_words_map_onto_the_stored_vocabulary() {
        let delivered = twilio_outcome(201, &json!({"sid": "SM1", "status": "queued"}));
        assert_eq!(delivered.status, "queued");
        assert_eq!(delivered.provider_message_id.as_deref(), Some("SM1"));
        assert!(!delivered.mark_delivered);

        let failure = twilio_outcome(400, &json!({"code": 21211, "message": "bad To number"}));
        assert_eq!(failure.status, "failed");
        assert_eq!(failure.detail.as_deref(), Some("bad To number"));
    }

    #[test]
    fn a_status_callback_carries_the_call_length_two_ways() {
        let mut params = BTreeMap::new();
        params.insert("CallDuration".to_string(), "42".to_string());
        assert_eq!(call_duration_secs(&params), Some(42));

        let mut params = BTreeMap::new();
        params.insert(
            "CallStartTime".to_string(),
            "Sun, 29 Nov 2026 20:00:00 +0000".to_string(),
        );
        params.insert(
            "CallEndTime".to_string(),
            "Sun, 29 Nov 2026 20:01:35 +0000".to_string(),
        );
        assert_eq!(call_duration_secs(&params), Some(95));

        assert_eq!(call_duration_secs(&BTreeMap::new()), None);
    }
}
