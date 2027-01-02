//! The fleet's SMS API — the ONE door every other app calls instead of a carrier (card t_6f1e1587).
//!
//! | route | who calls it | what it does |
//! |---|---|---|
//! | `POST /api/v1/sms/send` | CoreSwift playbooks, FunnelSwift, IncentiveSwift, this app | the gate: 10DLC, consent, SHAFT/shortener, business name, first-message footer, quiet hours, then the provider |
//! | `GET  /api/v1/sms/send/:id` | the caller (poll a sent text) | the `messages` row + status |
//! | `GET  /api/v1/sms/status` | any app, the console | registration status, quiet window, sender numbers, queue counts |
//! | `GET  /api/v1/sms/registration` | CoreSwift (READ-ONLY) | the 10DLC verdict it must respect before activating an SMS step |
//! | `PUT  /api/v1/sms/registration` | the MissedCall console | validates the CEO checklist and submits (PENDING) |
//! | `PUT  /api/v1/sms/registration/verdict` | platform admin | applies the carrier's verdict (VERIFIED/REJECTED) |
//! | `GET/PUT /api/v1/sms/quiet-hours` | the console | the window; defaults 09:00–20:00 contact-local |
//! | `POST /api/v1/sms/opt-in` | any capture door (form, checkout, import) | records consent with its provenance |
//! | `GET  /api/v1/sms/keywords` | the console | the STOP/HELP/START audit trail |
//! | `GET  /api/v1/sms/queue` | the console | held / skipped / canceled / refused rows |
//!
//! The workspace credential is the app's own per-tenant API key (`Authorization: Bearer mcr_…`),
//! resolved by `crate::auth::middleware` against `api_keys`, so a sibling app is a TENANT and can
//! never act on another workspace's contacts.

use axum::{
    extract::{Extension, Path, Query, State},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::config::Claims;
use crate::error::AppError;
use crate::sms;
use crate::state::AppState;

// ------------------------------------------------------------------------------------------------
// POST /api/v1/sms/send
// ------------------------------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct SendBody {
    /// `to_number` is the documented field; `to` is accepted because every sibling app already
    /// spells it that way in its own payloads.
    pub to_number: Option<String>,
    pub to: Option<String>,
    pub body: Option<String>,
    pub template_key: Option<String>,
    pub sequence_id: Option<String>,
    pub node_id: Option<String>,
    pub source_app: Option<String>,
    pub from_number: Option<String>,
    pub contact_id: Option<Uuid>,
}

/// Send one text through the fleet gateway.
///
/// Statuses the caller must handle:
/// * `200 sent|queued` — the provider accepted it; `message_id` names the `messages` row;
/// * `200 held` — outside the quiet window; `hold_until` says when it goes, the sequence continues;
/// * `200 skipped` — no consent record / opted out / no mobile; `reason` says which, `message_id` is
///   null, and nothing was sent (this is NOT an error: a sequence skips the step and moves on);
/// * `409` — the workspace's 10DLC registration is not VERIFIED (plain sentence, nothing sent);
/// * `422` — the copy is refused (SHAFT / public shortener), with the sentence to fix.
pub async fn send(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(req): Json<SendBody>,
) -> Result<Json<Value>, AppError> {
    let to_number = req.to_number.clone().or(req.to.clone()).unwrap_or_default();
    if to_number.trim().is_empty() {
        return Err(AppError::BadRequest(
            "to_number is required (E.164, e.g. +18135550101)".to_string(),
        ));
    }
    let request = sms::SendRequest {
        to_number,
        body: req.body.clone(),
        template_key: req.template_key.clone(),
        sequence_id: req.sequence_id.clone(),
        node_id: req.node_id.clone(),
        source_app: req.source_app.clone(),
        from_number: req.from_number.clone(),
        contact_id: req.contact_id,
    };
    let result = sms::send_gate(&state.pool, claims.aid, &request).await?;
    Ok(Json(json!(result)))
}

/// `GET /api/v1/sms/send/:id` — what happened to a text this app sent.
#[allow(clippy::type_complexity)]
pub async fn get_send(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, AppError> {
    let row: Option<(
        String,
        String,
        String,
        String,
        Option<String>,
        bool,
        Option<chrono::DateTime<chrono::Utc>>,
    )> = sqlx::query_as(
        "SELECT to_number, body, status, from_number, provider_message_id, footer_added, sent_at
               FROM messages WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(claims.aid)
    .fetch_optional(&state.pool)
    .await?;
    let (to_number, body, status, from_number, provider_message_id, footer_added, sent_at) =
        row.ok_or_else(|| AppError::NotFound("No such message in this workspace".to_string()))?;
    Ok(Json(json!({
        "message_id": id,
        "to_number": to_number,
        "from_number": from_number,
        "body": body,
        "status": status,
        "footer_added": footer_added,
        "provider_message_id": provider_message_id,
        "sent_at": sent_at,
    })))
}

// ------------------------------------------------------------------------------------------------
// Status + registration
// ------------------------------------------------------------------------------------------------

/// `GET /api/v1/sms/status` — everything a caller or the console needs to know before sending.
pub async fn status(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    status_for(&state, claims.aid).await
}

async fn status_for(state: &AppState, tenant_id: Uuid) -> Result<Json<Value>, AppError> {
    let reg = sms::registration(&state.pool, tenant_id).await?;
    let quiet = sms::quiet_hours(&state.pool, tenant_id).await?;
    let sender = sms::sender_number(&state.pool, tenant_id, None).await?;
    let (hour, tz) = sms::local_hour(&state.pool, quiet.timezone.as_deref()).await?;
    let held: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sms_send_queue WHERE tenant_id = $1 AND status = 'held'",
    )
    .bind(tenant_id)
    .fetch_one(&state.pool)
    .await?;
    let opted_out: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sms_suppression WHERE tenant_id = $1 AND opted_out",
    )
    .bind(tenant_id)
    .fetch_one(&state.pool)
    .await?;
    // The first-message footer is the account's own acknowledgement line from the Legal Library
    // when one is set (fleet standard 2026-12-15); the STOP footer is the compliance fallback.
    // Read live, so editing the account default changes this without a redeploy.
    let (stop_footer, stop_footer_source) =
        match crate::handlers::legal_handler::sms_ack_line(&state.pool, tenant_id).await {
            Some(a) => (a, "legal_library"),
            None => (sms::STOP_FOOTER.to_string(), "default"),
        };
    Ok(Json(json!({
        "workspace_id": tenant_id,
        "sms_mode": if reg.may_send() { "live" } else { "simulated" },
        "registration": {
            "brand_status": reg.brand_status,
            "legal_business_name": reg.legal_business_name,
            "brand_score": reg.brand_score,
            "daily_cap": reg.daily_cap,
            "rejection_reason": reg.rejection_reason,
            "submitted_at": reg.submitted_at,
            "provider": reg.provider,
        },
        "quiet_hours": {
            "start": quiet.start,
            "end": quiet.end,
            "timezone": quiet.timezone,
            "effective_timezone": tz,
            "local_hour": hour,
            "holding_now": sms::in_quiet_hours(hour, quiet.start, quiet.end),
        },
        "sender_number": sender,
        "held_count": held,
        "opted_out_count": opted_out,
        "stop_footer": stop_footer,
        "stop_footer_source": stop_footer_source,
        "privacy_sentence": sms::PRIVACY_SENTENCE,
    })))
}

/// `GET /api/v1/sms/registration` — READ-ONLY view for sibling apps (CoreSwift refuses to activate
/// an SMS step while this says anything but VERIFIED; it never duplicates the form).
#[allow(clippy::type_complexity)]
pub async fn get_registration(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let reg = sms::registration(&state.pool, claims.aid).await?;
    let row: Option<(
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Vec<String>,
        Option<chrono::DateTime<chrono::Utc>>,
        Option<chrono::DateTime<chrono::Utc>>,
    )> = sqlx::query_as(
        "SELECT legal_business_name, business_address, ein, website, privacy_policy_url,
                opt_in_proof_url, sample_messages, submitted_at, last_checked_at
           FROM sms_10dlc_registration WHERE tenant_id = $1",
    )
    .bind(claims.aid)
    .fetch_optional(&state.pool)
    .await?;
    let (legal, address, ein, website, privacy, optin, samples, submitted, checked) =
        row.unwrap_or_default();
    Ok(Json(json!({
        "brand_status": reg.brand_status,
        "may_send": reg.may_send(),
        "brand_score": reg.brand_score,
        "daily_cap": reg.daily_cap,
        "rejection_reason": reg.rejection_reason,
        "provider": reg.provider,
        "legal_business_name": legal,
        "business_address": address,
        "ein": ein,
        "website": website,
        "privacy_policy_url": privacy,
        "opt_in_proof_url": optin,
        "sample_messages": samples,
        "submitted_at": submitted,
        "last_checked_at": checked,
        "required_privacy_sentence": sms::PRIVACY_SENTENCE,
        "stop_footer": crate::handlers::legal_handler::sms_ack_line(&state.pool, claims.aid)
            .await
            .unwrap_or_else(|| sms::STOP_FOOTER.to_string()),
    })))
}

#[derive(Debug, Deserialize)]
pub struct RegistrationBody {
    pub legal_business_name: Option<String>,
    pub business_address: Option<String>,
    pub ein: Option<String>,
    pub website: Option<String>,
    pub privacy_policy_url: Option<String>,
    /// TRUE only when the operator confirms the policy page carries the required sentence; the
    /// console shows the sentence and fetches the page, this flag is the operator's assertion.
    pub privacy_policy_has_sentence: Option<bool>,
    pub opt_in_proof_url: Option<String>,
    pub sample_messages: Option<Vec<String>>,
    pub provider: Option<String>,
}

/// `PUT /api/v1/sms/registration` — validate the whole checklist, then store it as PENDING.
///
/// Nothing here decides the carrier's verdict: submitting means "these are the facts", and the
/// verdict is applied by the carrier (through the platform admin surface). A registration that
/// fails one rule stores NOTHING and answers 422 with every problem, so a half-valid submission can
/// never look submitted.
pub async fn put_registration(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(body): Json<RegistrationBody>,
) -> Result<Json<Value>, AppError> {
    let existing = sms::registration(&state.pool, claims.aid).await?;
    if existing.brand_status == "VERIFIED" {
        return Err(AppError::Conflict(
            "This workspace's 10DLC registration is already VERIFIED; editing it would need a new \
             brand review. Contact support to change a verified brand."
                .to_string(),
        ));
    }
    let business = sms::business_name(&state.pool, claims.aid).await?;
    let input = sms::RegistrationInput {
        legal_business_name: body.legal_business_name.unwrap_or_default(),
        business_address: body.business_address.unwrap_or_default(),
        ein: body.ein.unwrap_or_default(),
        website: body.website.unwrap_or_default(),
        privacy_policy_url: body.privacy_policy_url.unwrap_or_default(),
        privacy_policy_has_sentence: body.privacy_policy_has_sentence.unwrap_or(false),
        opt_in_proof_url: body.opt_in_proof_url.unwrap_or_default(),
        sample_messages: body.sample_messages.unwrap_or_default(),
        provider: body.provider.unwrap_or_default(),
    };
    let problems = sms::validate_registration(&input, &business);
    if !problems.is_empty() {
        return Err(AppError::Unprocessable(problems.join(" ")));
    }

    sqlx::query(
        "INSERT INTO sms_10dlc_registration
            (tenant_id, legal_business_name, business_address, ein, website, privacy_policy_url,
             opt_in_proof_url, sample_messages, provider, brand_status, submitted_at, updated_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,'PENDING',now(),now())
         ON CONFLICT (tenant_id) DO UPDATE
            SET legal_business_name = EXCLUDED.legal_business_name,
                business_address = EXCLUDED.business_address,
                ein = EXCLUDED.ein,
                website = EXCLUDED.website,
                privacy_policy_url = EXCLUDED.privacy_policy_url,
                opt_in_proof_url = EXCLUDED.opt_in_proof_url,
                sample_messages = EXCLUDED.sample_messages,
                provider = EXCLUDED.provider,
                brand_status = 'PENDING',
                rejection_reason = NULL,
                submitted_at = now(),
                updated_at = now()",
    )
    .bind(claims.aid)
    .bind(&input.legal_business_name)
    .bind(&input.business_address)
    .bind(&input.ein)
    .bind(&input.website)
    .bind(&input.privacy_policy_url)
    .bind(&input.opt_in_proof_url)
    .bind(&input.sample_messages)
    .bind(&input.provider)
    .execute(&state.pool)
    .await?;

    Ok(Json(json!({
        "brand_status": "PENDING",
        "message": "Registration submitted. SMS stays in simulated mode until the carrier reports \
                    VERIFIED; nothing is sent in the meantime.",
    })))
}

#[derive(Debug, Deserialize)]
pub struct VerdictBody {
    pub brand_status: String,
    pub brand_score: Option<i32>,
    pub daily_cap: Option<i32>,
    pub rejection_reason: Option<String>,
}

/// `PUT /api/v1/sms/registration/verdict` — the CARRIER's verdict, applied by a platform admin.
/// A tenant cannot verify itself: this app is the fleet's carrier authority, and a workspace that
/// could flip its own status would make the whole gate decorative.
pub async fn put_verdict(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(body): Json<VerdictBody>,
) -> Result<Json<Value>, AppError> {
    if !crate::auth::middleware::is_platform_admin(&claims.role) {
        return Err(AppError::Forbidden(
            "Only a platform administrator can apply a carrier verdict to a 10DLC registration."
                .to_string(),
        ));
    }
    let status = body.brand_status.trim().to_uppercase();
    if !matches!(
        status.as_str(),
        "VERIFIED" | "REJECTED" | "PENDING" | "UNVERIFIED"
    ) {
        return Err(AppError::Unprocessable(
            "brand_status must be one of UNVERIFIED, PENDING, VERIFIED, REJECTED.".to_string(),
        ));
    }
    let affected = sqlx::query(
        "UPDATE sms_10dlc_registration
            SET brand_status = $1, brand_score = COALESCE($2, brand_score),
                daily_cap = COALESCE($3, daily_cap), rejection_reason = $4,
                last_checked_at = now(), updated_at = now()
          WHERE tenant_id = $5",
    )
    .bind(&status)
    .bind(body.brand_score)
    .bind(body.daily_cap)
    .bind(body.rejection_reason.as_deref())
    .bind(claims.aid)
    .execute(&state.pool)
    .await?
    .rows_affected();
    if affected == 0 {
        return Err(AppError::NotFound(
            "This workspace has no 10DLC registration to apply a verdict to.".to_string(),
        ));
    }
    Ok(Json(json!({ "brand_status": status })))
}

// ------------------------------------------------------------------------------------------------
// Quiet hours
// ------------------------------------------------------------------------------------------------

/// `GET /api/v1/sms/quiet-hours`
pub async fn get_quiet_hours(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let q = sms::quiet_hours(&state.pool, claims.aid).await?;
    let (hour, tz) = sms::local_hour(&state.pool, q.timezone.as_deref()).await?;
    Ok(Json(json!({
        "start": q.start,
        "end": q.end,
        "timezone": q.timezone,
        "effective_timezone": tz,
        "local_hour": hour,
        "holding_now": sms::in_quiet_hours(hour, q.start, q.end),
        "defaults": { "start": sms::QUIET_START_HOUR, "end": sms::QUIET_END_HOUR },
    })))
}

#[derive(Debug, Deserialize)]
pub struct QuietHoursBody {
    pub start: u8,
    pub end: u8,
    pub timezone: Option<String>,
}

/// `PUT /api/v1/sms/quiet-hours` — the window is hours in the CONTACT's local time, with the
/// workspace timezone as the fallback for contacts that carry none.
pub async fn put_quiet_hours(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(body): Json<QuietHoursBody>,
) -> Result<Json<Value>, AppError> {
    if body.start > 23 || body.end > 24 {
        return Err(AppError::Unprocessable(
            "start must be 0–23 and end 0–24 (24 = midnight).".to_string(),
        ));
    }
    if body.start == body.end {
        return Err(AppError::Unprocessable(
            "start and end must differ: a window of zero hours would mean \"never send\"."
                .to_string(),
        ));
    }
    let tz = body
        .timezone
        .as_deref()
        .map(|t| sms::clean_timezone(Some(t)));
    sqlx::query(
        "INSERT INTO tenant_settings (tenant_id, key, value) VALUES ($1,'sms_quiet_hours',$2)
         ON CONFLICT (tenant_id, key) DO UPDATE SET value = EXCLUDED.value",
    )
    .bind(claims.aid)
    .bind(json!({ "start": body.start, "end": body.end, "timezone": tz }))
    .execute(&state.pool)
    .await?;
    get_quiet_hours(Extension(claims), State(state)).await
}

// ------------------------------------------------------------------------------------------------
// Opt-in capture (the door that collected consent)
// ------------------------------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct OptInBody {
    pub phone: String,
    /// `form` | `checkout` | `import` | `manual`
    pub source: String,
    /// FALSE records an explicit refusal (a person who unticked the box).
    pub opt_in: Option<bool>,
}

/// `POST /api/v1/sms/opt-in` — record consent with its provenance on every matching contact AND
/// lead of this workspace. The source is required, because "we have consent" without "where it came
/// from" is the exact record a carrier rejects.
pub async fn post_opt_in(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(body): Json<OptInBody>,
) -> Result<Json<Value>, AppError> {
    let source = body.source.trim().to_lowercase();
    if !matches!(source.as_str(), "form" | "checkout" | "import" | "manual") {
        return Err(AppError::Unprocessable(
            "source must name the door that collected consent: form, checkout, import or manual."
                .to_string(),
        ));
    }
    let normalized = sms::normalize_phone(&body.phone);
    if normalized.len() < 10 {
        return Err(AppError::Unprocessable(
            "phone must be a full phone number (at least 10 digits).".to_string(),
        ));
    }
    let opt_in = body.opt_in.unwrap_or(true);

    // The two person tables carry the same consent columns; the SQL is written out per table
    // (never `format!`-concatenated) so the statement the gate reads is the statement that runs.
    const OPT_IN_CONTACTS: &str = "UPDATE contacts SET sms_opt_in = $1,
                   sms_opt_in_at = CASE WHEN $1 THEN now() ELSE NULL END,
                   sms_opt_in_source = $2, updated_at = now()
             WHERE tenant_id = $3
               AND length(regexp_replace(phone, '[^0-9]', '', 'g')) >= 10
               AND right(regexp_replace(phone, '[^0-9]', '', 'g'), 10) = $4";
    const OPT_IN_LEADS: &str = "UPDATE leads SET sms_opt_in = $1,
                   sms_opt_in_at = CASE WHEN $1 THEN now() ELSE NULL END,
                   sms_opt_in_source = $2, updated_at = now()
             WHERE tenant_id = $3
               AND length(regexp_replace(phone, '[^0-9]', '', 'g')) >= 10
               AND right(regexp_replace(phone, '[^0-9]', '', 'g'), 10) = $4";
    let mut updated = 0u64;
    for statement in [OPT_IN_CONTACTS, OPT_IN_LEADS] {
        updated += sqlx::query(statement)
            .bind(opt_in)
            .bind(&source)
            .bind(claims.aid)
            .bind(&normalized)
            .execute(&state.pool)
            .await?
            .rows_affected();
    }

    // An explicit refusal is also a suppression; a fresh opt-in lifts a prior keyword opt-out ONLY
    // for the `manual` door (an operator recording a signed form), never for a self-serve form: a
    // person who replied STOP must text START themselves.
    if !opt_in {
        // `first_opt_out_at` is the moment of THIS opt-out, the same rule the STOP door applies
        // (sms.rs): a fresh row takes now(), a row already opted out keeps its stamp, and a row a
        // manual opt-in had lifted (opted_out = false) starts a new one. It is also the idempotency
        // anchor of the ConsentLayer push, so a re-opt-out after a lift is a NEW event.
        let first_opt_out_at: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
            "INSERT INTO sms_suppression (tenant_id, phone_normalized, opted_out, reason, last_event_at)
             VALUES ($1,$2,true,'manual',now())
             ON CONFLICT (tenant_id, phone_normalized) DO UPDATE
                SET opted_out = true,
                    reason = 'manual',
                    first_opt_out_at = CASE WHEN sms_suppression.opted_out
                                            THEN sms_suppression.first_opt_out_at ELSE now() END,
                    last_event_at = now()
             RETURNING first_opt_out_at",
        )
        .bind(claims.aid)
        .bind(&normalized)
        .fetch_one(&state.pool)
        .await?;
        // The app-side unsubscribe-list opt-out is pushed to ConsentLayer after the row is
        // committed; a failed push never fails the opt-out (consent_push.rs).
        crate::consent_push::sms_opt_out(claims.aid, &normalized, "manual", first_opt_out_at);
    } else if source == "manual" {
        sqlx::query(
            "UPDATE sms_suppression SET opted_out = false, last_event_at = now()
              WHERE tenant_id = $1 AND phone_normalized = $2 AND reason = 'manual'",
        )
        .bind(claims.aid)
        .bind(&normalized)
        .execute(&state.pool)
        .await?;
    }

    if updated == 0 {
        return Err(AppError::Unprocessable(
            "No contact or lead in this workspace carries that number. Create the person at the \
             door that collected consent, then record the opt-in."
                .to_string(),
        ));
    }
    Ok(Json(json!({
        "phone_normalized": normalized,
        "sms_opt_in": opt_in,
        "source": source,
        "records_updated": updated,
    })))
}

// ------------------------------------------------------------------------------------------------
// Audit surfaces
// ------------------------------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct LimitQuery {
    pub limit: Option<i64>,
}

/// `GET /api/v1/sms/keywords` — the STOP/HELP/START trail, newest first.
#[allow(clippy::type_complexity)]
pub async fn list_keywords(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Query(q): Query<LimitQuery>,
) -> Result<Json<Value>, AppError> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let rows: Vec<(
        Uuid,
        String,
        Option<String>,
        String,
        Option<String>,
        bool,
        Option<String>,
        Option<bool>,
        Option<String>,
        Option<String>,
        chrono::DateTime<chrono::Utc>,
    )> = sqlx::query_as(
        "SELECT id, phone_normalized, keyword, action, provider, confirmation_sent,
                reply_body, reply_sent, reply_error, reply_provider_message_id, created_at
           FROM sms_keyword_event WHERE tenant_id = $1 ORDER BY created_at DESC LIMIT $2",
    )
    .bind(claims.aid)
    .bind(limit)
    .fetch_all(&state.pool)
    .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(
            |(id, phone, keyword, action, provider, sent, body, r_sent, err, pid, at)| {
                json!({
                    "id": id,
                    "phone_normalized": phone,
                    "keyword": keyword,
                    "action": action,
                    "provider": provider,
                    "confirmation_sent": sent,
                    // 000085: WHAT we answered with, and the carrier's own refusal when it did not
                    // go out — so the console can quote the sentence and tell "refused" from
                    // "never tried" (card t_6f1e1587).
                    "reply_body": body,
                    "reply_sent": r_sent,
                    "reply_error": err,
                    "reply_provider_message_id": pid,
                    "created_at": at,
                })
            },
        )
        .collect();
    Ok(Json(json!({ "events": items })))
}

/// `GET /api/v1/sms/queue` — held / skipped / canceled / refused rows.
#[allow(clippy::type_complexity)]
pub async fn list_queue(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Query(q): Query<LimitQuery>,
) -> Result<Json<Value>, AppError> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let rows: Vec<(
        Uuid,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<chrono::DateTime<chrono::Utc>>,
        chrono::DateTime<chrono::Utc>,
    )> = sqlx::query_as(
        "SELECT id, to_number, status, hold_reason, sequence_id, release_at, created_at
           FROM sms_send_queue WHERE tenant_id = $1 ORDER BY created_at DESC LIMIT $2",
    )
    .bind(claims.aid)
    .bind(limit)
    .fetch_all(&state.pool)
    .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(id, to, status, reason, sequence_id, release_at, at)| {
            json!({
                "id": id,
                "to_number": to,
                "status": status,
                "hold_reason": reason,
                "sequence_id": sequence_id,
                "release_at": release_at,
                "created_at": at,
            })
        })
        .collect();
    Ok(Json(json!({ "queue": items })))
}

// ------------------------------------------------------------------------------------------------
// The mounted router (card t_6f1e1587)
//
// Declared HERE, not in `src/routes.rs`, for the same reason the SendGrid receiver
// (`private_email::webhook_handler`) and the personal API-key router are: `src/auth/route_policy.rs`
// pins the exact `.route(...)` literal census of the one routing file, so a module declares its own
// routes and `routes.rs` names only the prefix it is nested under. The prefix is
// `/api/v1/sms` (see `protected_routes`), which is where every sibling app and the console call.
// ------------------------------------------------------------------------------------------------
pub fn router() -> axum::Router<AppState> {
    use axum::routing::{get as GET, post as POST, put as PUT};
    axum::Router::new()
        // the gate every app in the fleet calls instead of a carrier
        .route("/send", POST(send))
        .route("/send/:id", GET(get_send))
        // registration / status
        .route("/status", GET(status))
        .route("/registration", GET(get_registration).put(put_registration))
        .route("/registration/verdict", PUT(put_verdict))
        // quiet hours
        .route("/quiet-hours", GET(get_quiet_hours).put(put_quiet_hours))
        // consent
        .route("/opt-in", POST(post_opt_in))
        // the audit surfaces the console renders
        .route("/keywords", GET(list_keywords))
        .route("/queue", GET(list_queue))
        // the text-credit wallet (migrations/000120, Muse bus 9484) — see
        // `crate::handlers::sms_credits_handler`
        .route(
            "/credits",
            GET(crate::handlers::sms_credits_handler::get_sms_credits),
        )
        .route(
            "/mode",
            PUT(crate::handlers::sms_credits_handler::set_sms_mode),
        )
        // the workspace's own low-balance alert threshold (migrations/000121, kanban t_3a2fd1c5)
        .route(
            "/credits/threshold",
            PUT(crate::handlers::sms_credits_handler::set_sms_alert_threshold),
        )
        // paid text-credit packs at the approved overage rate (migrations/000122, David 2026-12-25,
        // Muse bus 9563): the pack list + the checkout arm. Nothing is credited here — only the
        // verified provider webhook adds credits (`sms_wallet::complete_credit_pack`).
        .route(
            "/credits/packs",
            GET(crate::handlers::sms_credits_handler::get_credit_packs),
        )
        .route(
            "/credits/packs/checkout",
            POST(crate::handlers::sms_credits_handler::checkout_credit_pack),
        )
}
