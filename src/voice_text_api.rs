//! Tenant-session API for the fifteen voice + texting drop-in modules (kanban t_79a51143).
//!
//! The crate's own admin routes (`/respondr/admin/...`, see `respondr_voice_text::routes`) are the
//! operator door: they take a bearer key and name the tenant in the path. The customer console
//! cannot use those, so this module is the SECOND door — the same capabilities scoped to the signed-in
//! tenant (`claims.aid`) on the app's normal session boundary:
//!
//!   `GET  /api/v1/voice-text/features`            the gate answer: every capability's app + tenant switch
//!   `PUT  /api/v1/voice-text/features/:key`       owner/admin flips one tenant switch (off by default)
//!   `GET  /api/v1/voice-text/voice-receptionist`  one route per capability, each answering its own panel
//!   `GET  /api/v1/voice-text/outbound-caller`     (+ `POST` = queue a callback for a number)
//!   `GET  /api/v1/voice-text/call-recording`
//!   `GET  /api/v1/voice-text/voicemail-drops`     (+ `POST` = queue a drop for a number)
//!   `GET  /api/v1/voice-text/thread-booking`
//!   `GET  /api/v1/voice-text/two-minute-alarm`
//!   `GET  /api/v1/voice-text/lead-finder`
//!   `GET|PUT|DELETE /api/v1/voice-text/hub-link`
//!   `GET|PUT /api/v1/voice-text/tendlc`           (+ `PUT /tendlc-gate` = record the carrier verdict)
//!   `GET  /api/v1/voice-text/quiet-hours`
//!   `GET|POST /api/v1/voice-text/consent`         (+ `GET /consent.csv`)
//!   `GET|PUT /api/v1/voice-text/kill-switch`
//!   `GET  /api/v1/voice-text/pause-by-text`
//!   `GET  /api/v1/voice-text/leak-check`
//!
//! Every capability is ON twice over (app switch + `respondr_tenant_features` default-on); an
//! operator names one off with `-slug` in `RESPONDR_FEATURES` / `RESPONDR_FEATURE_<NAME>=0`, a
//! client with a row of `enabled = 0`. While `RESPONDR_VOICE_TEXT` is unset the module answers
//! `wiring:false` and every capability endpoint refuses with 409 — the console shows no nav entry
//! for a capability that cannot answer.
//!
//! The crate's client-account row (`respondr_tenants`) is created from THIS app's `tenants` row the
//! first time a capability needs one (its id IS `tenants.id` in text form); an existing row is never
//! overwritten, so settings kept in `respondr_tenants.knowledge` survive.

use axum::extract::{Extension, Path, State};
use axum::http::header;
use axum::routing::{get, put};
use axum::{Json, Router};
use respondr_voice_text::features::{consent, hub_link, kill_switch, tendlc, voicemail_drop};
use respondr_voice_text::types::{
    Channel, ConsentStatus, HubLink, Tenant, TendlcIntake, TendlcStatus,
};
use respondr_voice_text::{Feature, Services};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::config::Claims;
use crate::error::{ApiResult, AppError};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/features", get(features))
        .route("/features/:key", put(set_feature))
        .route("/voice-receptionist", get(voice_receptionist))
        .route(
            "/outbound-caller",
            get(outbound_caller).post(outbound_caller_queue),
        )
        .route("/call-recording", get(call_recording))
        .route(
            "/voicemail-drops",
            get(voicemail_drops).post(voicemail_drop_queue),
        )
        .route("/thread-booking", get(thread_booking))
        .route("/two-minute-alarm", get(two_minute_alarm))
        .route("/lead-finder", get(lead_finder))
        .route(
            "/hub-link",
            get(hub_link_get).put(hub_link_put).delete(hub_link_delete),
        )
        .route("/tendlc", get(tendlc_get).put(tendlc_save))
        .route("/tendlc-gate", get(tendlc_gate_get).put(tendlc_gate))
        .route("/quiet-hours", get(quiet_hours))
        .route("/consent", get(consent_list).post(consent_add))
        .route("/consent.csv", get(consent_csv))
        .route("/kill-switch", get(kill_get).put(kill_set))
        .route("/pause-by-text", get(pause_by_text))
        .route("/leak-check", get(leak_check))
}

// ── helpers ─────────────────────────────────────────────────────────────────────────────────────

fn ve(e: respondr_voice_text::Error) -> AppError {
    // A capability that refused on a rule (the use gate, kill switch, consent, 10DLC, daily limit)
    // is a CONFLICT with the sentence the rule itself carries — never a 500. The use gate lands
    // here while `RESPONDR_USE_ENABLED` is off.
    match e {
        respondr_voice_text::Error::Blocked(r) => AppError::Conflict(format!("{r}")),
        other => AppError::Internal(format!("voice/texting store: {other}")),
    }
}

/// The wired services, or a 409 that names the switch (never a 500: the module is simply off).
fn svc() -> ApiResult<Services> {
    crate::voice_text::current().ok_or_else(|| {
        AppError::Conflict(
            "voice/texting modules are switched off on this server (RESPONDR_VOICE_TEXT)".into(),
        )
    })
}

fn tid(claims: &Claims) -> String {
    claims.aid.to_string()
}

/// Owner/admin may flip a capability switch; a member may only look at the panel.
fn require_admin(claims: &Claims) -> ApiResult<()> {
    matches!(
        claims.role.as_str(),
        "owner" | "admin" | "super_admin" | "agency_admin"
    )
    .then_some(())
    .ok_or_else(|| AppError::Forbidden("only a workspace owner or admin may change this".into()))
}

async fn on_of(svc: &Services, f: Feature, tenant: &str) -> bool {
    svc.on(f, tenant).await.unwrap_or(false)
}

/// The crate's client account for this workspace. Built from the app's own `tenants` row the first
/// time; an existing `respondr_tenants` row is returned untouched.
pub(crate) async fn crate_tenant(
    pool: &PgPool,
    svc: &Services,
    tenant_id: &str,
) -> ApiResult<Tenant> {
    if let Some(t) = svc.store.get_tenant(tenant_id).await.map_err(ve)? {
        return Ok(t);
    }
    let id = Uuid::parse_str(tenant_id)
        .map_err(|_| AppError::BadRequest("workspace id is not a uuid".into()))?;
    let row: Option<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT t.name,
                (SELECT pn.number FROM phone_numbers pn
                  WHERE pn.tenant_id = t.id AND pn.is_active = true
                  ORDER BY pn.created_at LIMIT 1),
                (SELECT pn.telnyx_connection_id FROM phone_numbers pn
                  WHERE pn.tenant_id = t.id AND pn.is_active = true
                  ORDER BY pn.created_at LIMIT 1)
           FROM tenants t WHERE t.id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(|e| AppError::Internal(format!("tenant lookup: {e}")))?;
    let (name, number, connection) =
        row.ok_or_else(|| AppError::NotFound("workspace not found".into()))?;
    let t = Tenant {
        id: tenant_id.to_string(),
        business_name: name,
        timezone: "America/New_York".into(),
        sending_number: number,
        call_connection_id: connection,
        messaging_profile_id: None,
        owner_phone: None,
        va_phone: None,
        agency_id: None,
        knowledge: json!({}),
    };
    svc.store.save_tenant(&t).await.map_err(ve)?;
    Ok(t)
}

// ── the gate: which capabilities answer for this workspace ──────────────────────────────────────

pub async fn features(Extension(c): Extension<Claims>) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let wired = crate::voice_text::current();
    let mut caps = Vec::new();
    for (key, label) in crate::voice_text::CAPABILITIES {
        let f = Feature::parse(key)
            .ok_or_else(|| AppError::Internal(format!("capability {key} is not in the crate")))?;
        let (app_switch, tenant_switch) = match &wired {
            Some(s) => (
                s.switches.is_on(f),
                s.store.tenant_feature(&tenant, f).await.map_err(ve)?,
            ),
            None => (false, false),
        };
        caps.push(json!({
            "key": key,
            "label": label,
            "app_switch": app_switch,
            "tenant_switch": tenant_switch,
            "on": app_switch && tenant_switch,
        }));
    }
    Ok(Json(json!({
        "wiring": wired.is_some(),
        // USE vs AVAILABILITY (Duet 01MAY9WHXG): every capability above can be on and set up while
        // this is false; nothing runs or sends until the owner turns use on.
        "use_enabled": crate::use_gate::enabled(),
        "capabilities": caps,
    })))
}

#[derive(Deserialize)]
pub struct ToggleBody {
    pub on: bool,
}

pub async fn set_feature(
    Extension(c): Extension<Claims>,
    Path(key): Path<String>,
    Json(b): Json<ToggleBody>,
) -> ApiResult<Json<Value>> {
    require_admin(&c)?;
    let f = Feature::parse(&key)
        .ok_or_else(|| AppError::NotFound(format!("capability {key} does not exist")))?;
    let s = svc()?;
    if b.on && !s.switches.is_on(f) {
        return Err(AppError::Conflict(format!(
            "{} is switched off for the whole server (env switch) — this workspace cannot switch it on",
            f.as_str()
        )));
    }
    s.store
        .set_tenant_feature(&tid(&c), f, b.on)
        .await
        .map_err(ve)?;
    Ok(Json(json!({
        "key": key,
        "tenant_switch": b.on,
        "on": b.on && s.switches.is_on(f),
    })))
}

// ── one route per capability ───────────────────────────────────────────────────────────────────

pub async fn voice_receptionist(
    Extension(c): Extension<Claims>,
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    let t = crate_tenant(&state.pool, &s, &tenant).await?;
    let on = on_of(&s, Feature::VoiceReceptionist, &tenant).await;
    Ok(Json(json!({
        "on": on,
        "business_name": t.business_name,
        "timezone": t.timezone,
        "sending_number": t.sending_number,
        "knowledge": t.knowledge,
        "max_turns": s.cfg.receptionist_max_turns,
        "after_hours_only": true,
    })))
}

pub async fn outbound_caller(
    Extension(c): Extension<Claims>,
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    let t = crate_tenant(&state.pool, &s, &tenant).await?;
    let on = on_of(&s, Feature::OutboundCaller, &tenant).await;
    let jobs = s
        .store
        .due_jobs(chrono::Utc::now() + chrono::Duration::days(7), 50)
        .await
        .map_err(ve)?
        .into_iter()
        .filter(|j| j.tenant_id == tenant && j.job == "callback")
        .count();
    Ok(Json(json!({
        "on": on,
        "business_name": t.business_name,
        "callback_delay_secs": s.cfg.callback_delay_secs,
        "max_calls_per_day": s.cfg.max_unprompted_calls_per_day,
        "queued_callbacks": jobs,
    })))
}

#[derive(Deserialize)]
pub struct PhoneBody {
    pub phone: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub audio_url: Option<String>,
}

pub async fn outbound_caller_queue(
    Extension(c): Extension<Claims>,
    Json(b): Json<PhoneBody>,
) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    let job = respondr_voice_text::features::outbound_caller::schedule(
        &s,
        &tenant,
        &b.phone,
        b.reason.as_deref().unwrap_or("requested from the console"),
    )
    .await
    .map_err(|e| match e {
        respondr_voice_text::Error::Blocked(r) => AppError::Conflict(r.to_string()),
        respondr_voice_text::Error::Invalid(m) => AppError::BadRequest(m),
        other => ve(other),
    })?;
    Ok(Json(
        json!({"queued": true, "job_id": job.id, "run_at": job.run_at}),
    ))
}

pub async fn call_recording(
    Extension(c): Extension<Claims>,
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    let _t = crate_tenant(&state.pool, &s, &tenant).await?;
    let on = on_of(&s, Feature::CallRecording, &tenant).await;
    let announcement = respondr_voice_text::features::recording::announcement(&s, &tenant)
        .await
        .unwrap_or("");
    Ok(Json(json!({
        "on": on,
        "announcement": announcement,
        "hot_lead_threshold": s.cfg.hot_lead_threshold,
        "recording_live": false,
    })))
}

pub async fn voicemail_drops(
    Extension(c): Extension<Claims>,
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    let _t = crate_tenant(&state.pool, &s, &tenant).await?;
    Ok(Json(json!({
        "on": on_of(&s, Feature::VoicemailDrop, &tenant).await,
        "requires_voice_consent": true,
        "max_calls_per_day": s.cfg.max_unprompted_calls_per_day,
    })))
}

pub async fn voicemail_drop_queue(
    Extension(c): Extension<Claims>,
    State(state): State<AppState>,
    Json(b): Json<PhoneBody>,
) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    let t = crate_tenant(&state.pool, &s, &tenant).await?;
    let audio = b.audio_url.as_deref().unwrap_or("");
    let sent = voicemail_drop::drop_voicemail(&s, &t, &b.phone, audio)
        .await
        .map_err(|e| match e {
            respondr_voice_text::Error::Blocked(r) => AppError::Conflict(r.to_string()),
            respondr_voice_text::Error::Invalid(m) => AppError::BadRequest(m),
            other => ve(other),
        })?;
    Ok(Json(json!({"queued": true, "sent": format!("{sent:?}")})))
}

pub async fn thread_booking(Extension(c): Extension<Claims>) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    Ok(Json(json!({
        "on": on_of(&s, Feature::ThreadBooking, &tenant).await,
        "offer_minutes": 30,
    })))
}

pub async fn two_minute_alarm(Extension(c): Extension<Claims>) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    Ok(Json(json!({
        "on": on_of(&s, Feature::TwoMinuteAlarm, &tenant).await,
        "alarm_after_secs": s.cfg.alarm_after_secs,
        "alert_from_number": s.cfg.alert_from_number,
    })))
}

pub async fn lead_finder(Extension(c): Extension<Claims>) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    let leads = s.store.leads_for_tenant(&tenant).await.map_err(ve)?;
    Ok(Json(json!({
        "on": on_of(&s, Feature::LeadFinder, &tenant).await,
        "hot_lead_threshold": s.cfg.hot_lead_threshold,
        "leads_captured": leads.len(),
    })))
}

// ── Agent Hub link ──────────────────────────────────────────────────────────────────────────────

fn redacted_link(l: &HubLink) -> Value {
    json!({
        "hub_base_url": l.hub_base_url,
        "deployment_key": l.deployment_key,
        "shared_secret_set": !l.shared_secret.is_empty(),
        "mode": l.mode,
        "linked_at": l.linked_at,
    })
}

pub async fn hub_link_get(Extension(c): Extension<Claims>) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    let link = s.store.get_hub_link(&tenant).await.map_err(ve)?;
    Ok(Json(json!({
        "on": on_of(&s, Feature::HubLink, &tenant).await,
        "link": link.as_ref().map(redacted_link),
    })))
}

#[derive(Deserialize)]
pub struct HubBody {
    pub hub_base_url: String,
    pub deployment_key: String,
    pub shared_secret: String,
}

pub async fn hub_link_put(
    Extension(c): Extension<Claims>,
    State(state): State<AppState>,
    Json(b): Json<HubBody>,
) -> ApiResult<Json<Value>> {
    require_admin(&c)?;
    let tenant = tid(&c);
    let s = svc()?;
    let _t = crate_tenant(&state.pool, &s, &tenant).await?;
    // Seal the shared secret at rest (the same `enc:v1:` provider-key crypto the app uses for BYOK
    // credentials). `SealingHub` in `voice_text.rs` opens it just before the Agent Hub hand-off.
    let secret = if crate::security::provider_key_crypto::is_encrypted(&b.shared_secret) {
        b.shared_secret.clone()
    } else {
        crate::security::provider_key_crypto::encrypt_for_storage(
            &state.pool,
            &b.shared_secret,
        )
        .await
        .map_err(|e| {
            AppError::Conflict(format!(
                "cannot seal the shared secret at rest ({e:?}) — PROVIDER_KEY_ENC_SECRET must be configured"
            ))
        })?
    };
    let l = hub_link::link(&s, &tenant, &b.hub_base_url, &b.deployment_key, &secret)
        .await
        .map_err(|e| match e {
            respondr_voice_text::Error::Invalid(m) => AppError::BadRequest(m),
            other => ve(other),
        })?;
    Ok(Json(json!({"link": redacted_link(&l)})))
}

pub async fn hub_link_delete(Extension(c): Extension<Claims>) -> ApiResult<Json<Value>> {
    require_admin(&c)?;
    let s = svc()?;
    hub_link::unlink(&s, &tid(&c)).await.map_err(ve)?;
    Ok(Json(json!({"unlinked": true})))
}

// ── 10DLC ───────────────────────────────────────────────────────────────────────────────────────

pub async fn tendlc_get(Extension(c): Extension<Claims>) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    let reg = s.store.get_registration(&tenant).await.map_err(ve)?;
    let intake_on = on_of(&s, Feature::TendlcIntake, &tenant).await;
    let gate_on = on_of(&s, Feature::TendlcGate, &tenant).await;
    Ok(Json(json!({
        "intake_on": intake_on,
        "gate_on": gate_on,
        "status": reg.as_ref().map(|r| r.status),
        "campaign_id": reg.as_ref().and_then(|r| r.campaign_id.clone()),
        "updated_at": reg.as_ref().map(|r| r.updated_at),
        "intake": reg.as_ref().map(|r| {
            let mut i = r.intake.clone();
            // The business tax id never leaves the store through this door.
            i.tax_id = i.tax_id.map(|_| "on file".to_string());
            i
        }),
        "problems": reg.as_ref().map(|r| tendlc::check(&r.intake)).unwrap_or_default(),
    })))
}

pub async fn tendlc_save(
    Extension(c): Extension<Claims>,
    State(state): State<AppState>,
    Json(intake): Json<TendlcIntake>,
) -> ApiResult<Json<Value>> {
    require_admin(&c)?;
    let tenant = tid(&c);
    let s = svc()?;
    let _t = crate_tenant(&state.pool, &s, &tenant).await?;
    let (r, problems) = tendlc::save_intake(&s, &tenant, intake)
        .await
        .map_err(|e| match e {
            respondr_voice_text::Error::Invalid(m) => AppError::BadRequest(m),
            other => ve(other),
        })?;
    Ok(Json(json!({"status": r.status, "problems": problems})))
}

#[derive(Deserialize)]
pub struct StatusBody {
    pub status: TendlcStatus,
    #[serde(default)]
    pub campaign_id: Option<String>,
}

/// The 10DLC gate panel's own read: is the send gate on for this workspace, and what does the
/// carrier currently say (a text is only allowed when the registration is `approved`).
pub async fn tendlc_gate_get(Extension(c): Extension<Claims>) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    let reg = s.store.get_registration(&tenant).await.map_err(ve)?;
    let gate_on = on_of(&s, Feature::TendlcGate, &tenant).await;
    Ok(Json(json!({
        "on": gate_on,
        "status": reg.as_ref().map(|r| r.status),
        "campaign_id": reg.as_ref().and_then(|r| r.campaign_id.clone()),
        "texts_allowed": gate_on
            && reg.as_ref().map(|r| r.status == TendlcStatus::Approved).unwrap_or(false),
    })))
}

pub async fn tendlc_gate(
    Extension(c): Extension<Claims>,
    State(state): State<AppState>,
    Json(b): Json<StatusBody>,
) -> ApiResult<Json<Value>> {
    require_admin(&c)?;
    let tenant = tid(&c);
    let s = svc()?;
    let _t = crate_tenant(&state.pool, &s, &tenant).await?;
    let r = tendlc::set_status(&s, &tenant, b.status, b.campaign_id)
        .await
        .map_err(|e| match e {
            respondr_voice_text::Error::Invalid(m) => AppError::BadRequest(m),
            other => ve(other),
        })?;
    Ok(Json(
        json!({"status": r.status, "campaign_id": r.campaign_id}),
    ))
}

// ── quiet hours ─────────────────────────────────────────────────────────────────────────────────

pub async fn quiet_hours(Extension(c): Extension<Claims>) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    Ok(Json(json!({
        "on": on_of(&s, Feature::QuietHours, &tenant).await,
        "quiet_start_hour": s.cfg.quiet_start_hour,
        "quiet_end_hour": s.cfg.quiet_end_hour,
        "max_unprompted_texts_per_day": s.cfg.max_unprompted_texts_per_day,
        "max_unprompted_calls_per_day": s.cfg.max_unprompted_calls_per_day,
        "text_back_requires_consent": s.cfg.text_back_requires_consent,
    })))
}

// ── consent records ─────────────────────────────────────────────────────────────────────────────

pub async fn consent_list(Extension(c): Extension<Claims>) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    let rows = s.store.consents_for_tenant(&tenant).await.map_err(ve)?;
    Ok(Json(json!({
        "on": on_of(&s, Feature::ConsentRecords, &tenant).await,
        "count": rows.len(),
        "records": rows,
    })))
}

#[derive(Deserialize)]
pub struct ConsentBody {
    pub phone: String,
    /// "sms" or "voice".
    pub channel: Channel,
    /// granted (default) or revoked.
    #[serde(default)]
    pub status: Option<ConsentStatus>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub evidence: Option<String>,
}

pub async fn consent_add(
    Extension(c): Extension<Claims>,
    Json(b): Json<ConsentBody>,
) -> ApiResult<Json<Value>> {
    require_admin(&c)?;
    let tenant = tid(&c);
    let s = svc()?;
    let phone = respondr_voice_text::phone::normalize(&b.phone)
        .ok_or_else(|| AppError::BadRequest("phone must be a real number".into()))?;
    let r = consent::record(
        &s,
        &tenant,
        &phone,
        b.channel,
        b.status.unwrap_or(ConsentStatus::Granted),
        b.source.as_deref().unwrap_or("console"),
        b.evidence.as_deref().unwrap_or(""),
    )
    .await
    .map_err(ve)?;
    Ok(Json(json!({"recorded": true, "id": r.id})))
}

pub async fn consent_csv(
    Extension(c): Extension<Claims>,
) -> ApiResult<([(header::HeaderName, &'static str); 2], String)> {
    let tenant = tid(&c);
    let s = svc()?;
    let csv = consent::export_csv(&s, &tenant).await.map_err(ve)?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"consent-records.csv\"",
            ),
        ],
        csv,
    ))
}

// ── kill switch ─────────────────────────────────────────────────────────────────────────────────

pub async fn kill_get(Extension(c): Extension<Claims>) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    let k = s.store.get_kill(&tenant).await.map_err(ve)?;
    Ok(Json(json!({
        "engaged": k.as_ref().map(|k| k.on).unwrap_or(false),
        "reason": k.as_ref().map(|k| k.reason.clone()),
        "set_by": k.as_ref().map(|k| k.set_by.clone()),
        "at": k.as_ref().map(|k| k.at),
        "capability_on": on_of(&s, Feature::KillSwitch, &tenant).await,
    })))
}

#[derive(Deserialize)]
pub struct KillBody {
    pub engaged: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

pub async fn kill_set(
    Extension(c): Extension<Claims>,
    State(state): State<AppState>,
    Json(b): Json<KillBody>,
) -> ApiResult<Json<Value>> {
    require_admin(&c)?;
    let tenant = tid(&c);
    let s = svc()?;
    let _t = crate_tenant(&state.pool, &s, &tenant).await?;
    let k = kill_switch::set(
        &s,
        &tenant,
        b.engaged,
        b.reason.as_deref().unwrap_or(""),
        &c.email,
    )
    .await
    .map_err(ve)?;
    Ok(Json(json!({"on": k.on, "at": k.at})))
}

pub async fn pause_by_text(Extension(c): Extension<Claims>) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    Ok(Json(json!({
        "on": on_of(&s, Feature::PauseByText, &tenant).await,
        "keywords": ["PAUSE", "RESUME", "SKIP", "CANCEL PLAN"],
    })))
}

pub async fn leak_check(Extension(c): Extension<Claims>) -> ApiResult<Json<Value>> {
    let tenant = tid(&c);
    let s = svc()?;
    Ok(Json(json!({
        "on": on_of(&s, Feature::LeakCheck, &tenant).await,
        "keyword": "LEAK",
    })))
}
