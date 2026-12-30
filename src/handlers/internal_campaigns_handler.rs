//! Cross-app campaign list for FunnelSwift (`GET /api/v1/internal/campaigns`, plus the
//! POST /api/v1/internal/respondr-campaigns twin the FunnelSwift caller uses).
//!
//! FunnelSwift's mobile app asks the FunnelSwift API for a workspace's MissedCall Respondr
//! campaigns; FunnelSwift then calls THIS door with the shared `x-internal-key`
//! (= `INTERNAL_SYNC_KEY`) and identifies the workspace by the owner's email — the same join
//! key the tag→free-account door (`provision_handler`) already uses.
//!
//! Response (200):
//! ```json
//! { "connected": true, "respondr_number": "(555) 010-0142",
//!   "campaigns": [ { "id": "9", "name": "New customer welcome",
//!                    "summary": "4 texts over 7 days", "keyword": "JOIN", "type": "keyword" } ] }
//! ```
//! `connected: false` (still 200) when no active workspace has that owner email.
//! `type` is the campaign `kind` (keyword, missed-call-text-back, booking, …) so the phone can
//! tell campaign types apart; `keyword` comes from the campaign metadata; `summary` is the
//! text-count/duration summary (metadata `summary`, else derived from text/day counts).

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::HashMap;
use uuid::Uuid;

use crate::error::AppError;
use crate::state::AppState;

/// Fail CLOSED on an empty configured key (same guard as the other x-internal-key doors).
fn check_internal_key(state: &AppState, headers: &HeaderMap) -> Result<(), AppError> {
    let key = headers
        .get("x-internal-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if state.config.internal_sync_key.is_empty() || key != state.config.internal_sync_key {
        return Err(AppError::Unauthorized("Invalid internal key".into()));
    }
    Ok(())
}

fn derive_keyword(metadata: &Value) -> String {
    if let Some(k) = metadata
        .get("keyword")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return k.to_string();
    }
    if let Some(arr) = metadata.get("keywords").and_then(Value::as_array) {
        if let Some(k) = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .find(|s| !s.is_empty())
        {
            return k.to_string();
        }
    }
    String::new()
}

fn derive_summary(metadata: &Value) -> String {
    if let Some(s) = metadata
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return s.to_string();
    }
    let texts = metadata
        .get("text_count")
        .and_then(Value::as_u64)
        .or_else(|| metadata.get("texts").and_then(Value::as_u64))
        .or_else(|| {
            metadata
                .get("texts")
                .and_then(Value::as_array)
                .map(|a| a.len() as u64)
        })
        .or_else(|| {
            metadata
                .get("messages")
                .and_then(Value::as_array)
                .map(|a| a.len() as u64)
        });
    let days = metadata
        .get("days")
        .and_then(Value::as_u64)
        .or_else(|| metadata.get("duration_days").and_then(Value::as_u64));
    let plural = |n: u64, word: &str| format!("{} {}{}", n, word, if n == 1 { "" } else { "s" });
    match (texts, days) {
        (Some(t), Some(d)) => format!("{} over {}", plural(t, "text"), plural(d, "day")),
        (Some(t), None) => plural(t, "text"),
        _ => String::new(),
    }
}

/// The workspace lookup: active (not closed) user carrying this email → its tenant.
async fn tenant_for_email(state: &AppState, email: &str) -> Result<Option<Uuid>, AppError> {
    let email = email.trim();
    if email.is_empty() {
        return Ok(None);
    }
    let row: Option<Uuid> = sqlx::query_scalar(
        "SELECT tenant_id FROM users WHERE lower(email) = lower($1) AND closed_at IS NULL LIMIT 1",
    )
    .bind(email)
    .fetch_optional(&state.pool)
    .await?;
    Ok(row)
}

/// The workspace's MissedCall Respondr from-number: the respondr tenant's sending number first,
/// else the first active phone number on the tenant.
async fn respondr_number_for(state: &AppState, tenant_id: Uuid) -> Result<String, AppError> {
    let sending: Option<Option<String>> = sqlx::query_scalar(
        "SELECT sending_number FROM respondr_tenants WHERE id = $1::text LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(&state.pool)
    .await?;
    if let Some(Some(n)) = sending {
        if !n.trim().is_empty() {
            return Ok(n.trim().to_string());
        }
    }
    let number: Option<String> = sqlx::query_scalar(
        "SELECT number FROM phone_numbers WHERE tenant_id = $1 AND is_active ORDER BY created_at LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(&state.pool)
    .await?;
    Ok(number.unwrap_or_default())
}

/// The voice-text campaign builder store (`respondr_campaigns`): one JSONB row per campaign,
/// columns id + tenant_id + data. Only LIVE campaigns ("sendable now") are returned. `type` is the
/// template it was built from (missed-call-text-back, inbound-text, call-menu-voicemail-or-text,
/// voice-receptionist, …), else derived from the flow trigger; `keyword` only when the campaign
/// carries one; `summary` from `summary`, else "<n> texts over <d> days" from the flow's SMS sends
/// and waits.
fn voice_text_type(data: &Value) -> String {
    if let Some(t) = data
        .get("template_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return t.to_string();
    }
    let trig = data
        .get("flow")
        .and_then(|f| f.get("trigger"))
        .and_then(Value::as_str)
        .unwrap_or("");
    match trig {
        "inbound_text" => "inbound-text",
        "missed_call" => "missed-call-text-back",
        "inbound_call" => "call-menu-voicemail-or-text",
        "script" => "script",
        _ => "",
    }
    .to_string()
}

fn voice_text_summary(data: &Value) -> String {
    if let Some(s) = data
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return s.to_string();
    }
    let Some(nodes) = data
        .get("flow")
        .and_then(|f| f.get("nodes"))
        .and_then(Value::as_array)
    else {
        return String::new();
    };
    let mut texts = 0u64;
    let mut wait_minutes = 0u64;
    for n in nodes {
        // Node has `#[serde(flatten)] kind`, so the tag sits on the node itself ("type": "send_sms");
        // accept a nested "kind" too in case a row was written nested.
        let kind = n.get("kind").unwrap_or(n);
        match kind.get("type").and_then(Value::as_str) {
            Some("send_sms") => texts += 1,
            Some("wait") => {
                wait_minutes += kind.get("minutes").and_then(Value::as_u64).unwrap_or(0);
            }
            Some("wait_for_reply") => {
                wait_minutes += kind.get("wait_hours").and_then(Value::as_u64).unwrap_or(0) * 60;
            }
            _ => {}
        }
    }
    let plural = |n: u64, word: &str| format!("{} {}{}", n, word, if n == 1 { "" } else { "s" });
    if texts == 0 {
        return String::new();
    }
    if wait_minutes == 0 {
        return plural(texts, "text");
    }
    let days = wait_minutes.div_ceil(1440).max(1);
    format!("{} over {}", plural(texts, "text"), plural(days, "day"))
}

fn voice_text_keyword(data: &Value) -> Value {
    for path in [Some("keyword"), Some("vars.keyword")] {
        if let Some(k) = path
            .and_then(|p| {
                p.split('.')
                    .try_fold(data, |v, key| v.get(key))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return json!(k);
        }
    }
    Value::Null
}

async fn voice_text_campaigns(state: &AppState, tenant_id: Uuid) -> Result<Vec<Value>, AppError> {
    let rows = sqlx::query(
        "SELECT id, data FROM respondr_campaigns WHERE tenant_id = $1::text ORDER BY id",
    )
    .bind(tenant_id)
    .fetch_all(&state.pool)
    .await?;

    let mut out = Vec::new();
    for row in rows {
        let row_id: String = row.try_get("id").unwrap_or_default();
        let data: Value = row.try_get("data").unwrap_or_else(|_| json!({}));
        let status = data.get("status").and_then(Value::as_str).unwrap_or("");
        if status != "live" {
            continue;
        }
        let id = data
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(row_id);
        let name = data
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        out.push(json!({
            "id": id,
            "name": name,
            "summary": voice_text_summary(&data),
            "keyword": voice_text_keyword(&data),
            "type": voice_text_type(&data),
        }));
    }
    Ok(out)
}

async fn build_response(state: &AppState, email: &str) -> Result<Json<Value>, AppError> {
    let Some(tenant_id) = tenant_for_email(state, email).await? else {
        return Ok(Json(json!({ "connected": false })));
    };

    let respondr_number = respondr_number_for(state, tenant_id).await?;

    // Store 1: SMS-broadcast campaigns (`campaigns`) — type = kind (manual / drip / blast).
    let rows = sqlx::query(
        "SELECT id, name, kind, metadata FROM campaigns \
         WHERE tenant_id = $1 AND is_active = true AND status = 'active' \
         ORDER BY created_at DESC",
    )
    .bind(tenant_id)
    .fetch_all(&state.pool)
    .await?;

    let mut campaigns = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("id")?;
        let name: String = row.try_get("name").unwrap_or_default();
        let kind: String = row.try_get("kind").unwrap_or_default();
        let metadata: Value = row.try_get("metadata").unwrap_or_else(|_| json!({}));
        let keyword = derive_keyword(&metadata);
        campaigns.push(json!({
            "id": id.to_string(),
            "name": name,
            "summary": derive_summary(&metadata),
            "keyword": if keyword.is_empty() { Value::Null } else { json!(keyword) },
            "type": kind,
        }));
    }

    // Store 2: voice-text campaign builder (`respondr_campaigns`) — live campaigns only.
    campaigns.extend(voice_text_campaigns(state, tenant_id).await?);

    Ok(Json(json!({
        "connected": true,
        "respondr_number": respondr_number,
        "campaigns": campaigns,
    })))
}

// ── Finished message text for one lead + campaign ──────────────────────────────────────────────
// `POST /api/v1/internal/respondr-campaigns/message` — what FunnelSwift's
// `POST /api/v1/campaigns/{id}/message` calls for a MissedCall Respondr campaign. Returns the
// words only; sends nothing. The text is the campaign's own: the voice-text flow's first SMS step,
// or the SMS campaign's metadata message/keyword line.

fn fill_placeholders(text: &str, first_name: &str, business: &str) -> String {
    let mut out = text.to_string();
    for (key, val) in [
        ("business", business),
        ("caller_first_name", first_name),
        ("owner_name", ""),
        ("service", ""),
        ("booking_link", ""),
        ("hours", ""),
        ("website", ""),
    ] {
        out = out.replace(&format!("{{{key}}}"), val);
    }
    // tidy the gaps an emptied placeholder leaves behind
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn first_sms_text(data: &Value) -> Option<String> {
    let nodes = data
        .get("flow")
        .and_then(|f| f.get("nodes"))
        .and_then(Value::as_array)?;
    for n in nodes {
        let kind = n.get("kind").unwrap_or(n);
        if kind.get("type").and_then(Value::as_str) == Some("send_sms") {
            if let Some(t) = kind.get("text").and_then(Value::as_str) {
                if !t.trim().is_empty() {
                    return Some(t.to_string());
                }
            }
        }
    }
    None
}

async fn tenant_name(state: &AppState, tenant_id: Uuid) -> String {
    let name: Option<String> = sqlx::query_scalar("SELECT name FROM tenants WHERE id = $1 LIMIT 1")
        .bind(tenant_id)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten();
    name.unwrap_or_default()
}

async fn message_from_sms_campaign(
    state: &AppState,
    tenant_id: Uuid,
    metadata: &Value,
    first: &str,
    business: &str,
) -> Option<String> {
    for key in ["message", "message_template", "text", "body"] {
        if let Some(t) = metadata
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(fill_placeholders(t, first, business));
        }
    }
    let keyword = derive_keyword(metadata);
    if !keyword.is_empty() {
        let number = respondr_number_for(state, tenant_id)
            .await
            .unwrap_or_default();
        if !number.is_empty() {
            return Some(format!(
                "Hi {first}, text {keyword} to {number} to get started."
            ));
        }
        return Some(format!("Hi {first}, text {keyword} to get started."));
    }
    None
}

/// `POST /api/v1/internal/respondr-campaigns/message`
/// body `{ "source_tenant_id": "...", "email": "...", "campaign_id": "...", "lead_name": "..." }`
/// → 200 `{ "message": "Hi Maya, ...", "campaign_id": "...", "type": "..." }`.
pub async fn respondr_campaign_message_internal(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    check_internal_key(&state, &headers)?;

    let email = body.get("email").and_then(Value::as_str).unwrap_or("");
    let Some(tenant_id) = tenant_for_email(&state, email).await? else {
        return Err(AppError::NotFound("Campaign not found".into()));
    };
    let campaign_id = body
        .get("campaign_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::BadRequest("campaign_id is required".into()))?;
    let lead_name = body
        .get("lead_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("there");
    let first = lead_name.split_whitespace().next().unwrap_or(lead_name);
    let business = tenant_name(&state, tenant_id).await;

    // 1. SMS-broadcast store (`campaigns`)
    if let Ok(cid) = Uuid::parse_str(campaign_id) {
        if let Some(row) = sqlx::query(
            "SELECT kind, metadata FROM campaigns WHERE id = $1 AND tenant_id = $2 LIMIT 1",
        )
        .bind(cid)
        .bind(tenant_id)
        .fetch_optional(&state.pool)
        .await?
        {
            let kind: String = row.try_get("kind").unwrap_or_default();
            let metadata: Value = row.try_get("metadata").unwrap_or_else(|_| json!({}));
            if let Some(msg) =
                message_from_sms_campaign(&state, tenant_id, &metadata, first, &business).await
            {
                return Ok(Json(json!({
                    "message": msg,
                    "campaign_id": campaign_id,
                    "type": kind,
                })));
            }
        }
    }

    // 2. Voice-text campaign builder store (`respondr_campaigns`)
    if let Some(row) = sqlx::query(
        "SELECT data FROM respondr_campaigns WHERE id = $1 AND tenant_id = $2::text LIMIT 1",
    )
    .bind(campaign_id)
    .bind(tenant_id)
    .fetch_optional(&state.pool)
    .await?
    {
        let data: Value = row.try_get("data").unwrap_or_else(|_| json!({}));
        let ctype = voice_text_type(&data);
        if let Some(text) = first_sms_text(&data) {
            return Ok(Json(json!({
                "message": fill_placeholders(&text, first, &business),
                "campaign_id": campaign_id,
                "type": ctype,
            })));
        }
        return Err(AppError::NotFound(
            "This campaign has no text step yet".into(),
        ));
    }

    Err(AppError::NotFound("Campaign not found".into()))
}

/// `GET /api/v1/internal/campaigns?email=<owner email>[&source_tenant_id=<funnelswift tenant>]`
pub async fn list_campaigns_internal(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    check_internal_key(&state, &headers)?;
    let email = params.get("email").map(String::as_str).unwrap_or("");
    build_response(&state, email).await
}

/// `POST /api/v1/internal/respondr-campaigns` — the twin FunnelSwift's caller posts
/// `{ "source_tenant_id": "...", "email": "..." }` to. Same answer, same key.
pub async fn respondr_campaigns_internal(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    check_internal_key(&state, &headers)?;
    let email = body.get("email").and_then(Value::as_str).unwrap_or("");
    build_response(&state, email).await
}

/// Exposed for the empty-key guard tests (kept identical in shape to the other internal doors).
#[allow(dead_code)]
fn _status_marker(_: StatusCode) {}
