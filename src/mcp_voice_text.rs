//! MCP tools for the fifteen voice + texting drop-in modules (kanban t_79a51143).
//!
//! Same capabilities as the console panels and the tenant-session API (`voice_text_api.rs`), on the
//! app's own MCP door: sixteen read tools (the gate answer plus one per capability) and nine write
//! tools (switch a capability, queue a callback / voicemail drop, link or unlink Agent Hub, save the
//! 10DLC intake, record a carrier verdict, record a consent, set the kill switch).
//!
//! Tenancy: the workspace is taken from the credential (`ctx.scope.ids().first()`), never from an
//! argument. Every capability is ON by default twice over (app switch + `respondr_tenant_features`
//! default-on; only an `enabled = 0` row opts a workspace out),
//! and while `RESPONDR_VOICE_TEXT` is unset every tool answers `Invalid("... switched off ...")` —
//! the same sentence the API's 409 carries. No tool returns the hub `shared_secret` or the 10DLC
//! business tax id (masked to "on file", the same as the console panel). No tool buys a number,
//! sends a text, places a call or erases a row.

use mcp_door::{tool_fn, Ctx, Registry, Role, ToolError, ToolSpec};
use respondr_voice_text::features::{
    consent, hub_link, kill_switch, outbound_caller, recording, tendlc, voicemail_drop,
};
use respondr_voice_text::types::{Channel, ConsentStatus, TendlcIntake, TendlcStatus};
use respondr_voice_text::{Feature, Services};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::error::AppError;
use crate::mcp_door::TOOL_PREFIX;

/// The fifteen capability read tools: (capability key, label, what the panel answers).
const READS: [(&str, &str, &str); 15] = [
    (
        "voice_receptionist",
        "Voice Receptionist",
        "Voice Receptionist state for this workspace: whether the capability is on, the business \
         name / timezone / sending number it answers with, the knowledge it is given, the turn \
         limit and that it answers after hours only.",
    ),
    (
        "outbound_caller",
        "Outbound Caller",
        "Outbound Caller state: whether it is on, the callback delay, the daily unprompted-call \
         cap and how many callbacks are queued.",
    ),
    (
        "call_recording",
        "Call Recording",
        "Call Recording state: whether it is on, the announcement the caller hears, the hot-lead \
         threshold and that recording is not live yet.",
    ),
    (
        "voicemail_drops",
        "Voicemail Drops",
        "Voicemail Drops state: whether it is on, that voice consent is required and the daily \
         unprompted-call cap.",
    ),
    (
        "thread_booking",
        "Thread Booking",
        "Thread Booking state: whether it is on and the minute window offered in a text thread.",
    ),
    (
        "two_minute_alarm",
        "Two-Minute Alarm",
        "Two-Minute Alarm state: whether it is on, the alarm delay and the alert-from number.",
    ),
    (
        "lead_finder",
        "Lead Finder",
        "Lead Finder state: whether it is on, the hot-lead threshold and how many leads have been \
         captured.",
    ),
    (
        "hub_link",
        "Agent Hub Link",
        "Agent Hub link state: whether it is on and the link (base url, deployment key, mode, \
         linked_at, and whether a shared secret is on file — the secret itself is never returned).",
    ),
    (
        "tendlc_intake",
        "10DLC Intake",
        "10DLC intake state: whether intake and the send gate are on, the registration status and \
         campaign id, the intake on file (the business tax id is masked to 'on file') and what is \
         still missing.",
    ),
    (
        "tendlc_gate",
        "10DLC Gate",
        "10DLC gate state: whether the send gate is on, the carrier's verdict, the campaign id and \
         whether texts are currently allowed.",
    ),
    (
        "quiet_hours",
        "Quiet Hours",
        "Quiet Hours state: whether it is on, the quiet window hours and the daily unprompted \
         text/call caps and whether text-back requires consent.",
    ),
    (
        "consent_records",
        "Consent Records",
        "Consent Records state: whether it is on, how many consent records exist and the records \
         themselves.",
    ),
    (
        "kill_switch",
        "Kill Switch",
        "Kill Switch state: whether it is engaged, why, who set it, when, and whether the \
         capability itself is on.",
    ),
    (
        "pause_by_text",
        "Pause by Text",
        "Pause by Text state: whether it is on and the keywords it listens for.",
    ),
    (
        "leak_check",
        "Leak Check",
        "Leak Check state: whether it is on and the keyword it listens for.",
    ),
];

// ── helpers ─────────────────────────────────────────────────────────────────────────────────────

/// The wired services, or the sentence the API's 409 carries (never a 500: the module is simply
/// off on this server).
fn svc() -> Result<Services, ToolError> {
    crate::voice_text::current().ok_or_else(|| {
        ToolError::Invalid(
            "voice/texting modules are switched off on this server (RESPONDR_VOICE_TEXT)".into(),
        )
    })
}

/// The workspace this credential is scoped to — from the token, never from an argument.
fn tenant_of(ctx: &Ctx) -> Result<String, ToolError> {
    ctx.scope
        .ids()
        .first()
        .copied()
        .map(|u| u.to_string())
        .ok_or(ToolError::NotFound)
}

fn api_err(e: AppError) -> ToolError {
    match e {
        AppError::NotFound(_) => ToolError::NotFound,
        AppError::Forbidden(m) => ToolError::Forbidden(m),
        AppError::Unprocessable(m) | AppError::BadRequest(m) | AppError::Conflict(m) => {
            ToolError::Invalid(m)
        }
        other => ToolError::Internal(format!("voice/texting: {other}")),
    }
}

fn ve(e: respondr_voice_text::Error) -> ToolError {
    match e {
        respondr_voice_text::Error::Invalid(m) => ToolError::Invalid(m),
        respondr_voice_text::Error::Blocked(r) => ToolError::Invalid(r.to_string()),
        respondr_voice_text::Error::NotFound(m) => {
            let _ = m;
            ToolError::NotFound
        }
        other => ToolError::Internal(format!("voice/texting store: {other}")),
    }
}

fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn opt_bool(args: &Value, key: &str) -> Result<bool, ToolError> {
    args.get(key)
        .and_then(|v| v.as_bool())
        .ok_or_else(|| ToolError::Invalid(format!("{key} must be true or false")))
}

fn opt_enum<T: for<'de> serde::Deserialize<'de>>(args: &Value, key: &str) -> Result<T, ToolError> {
    let v = args
        .get(key)
        .ok_or_else(|| ToolError::Invalid(format!("{key} is required")))?;
    serde_json::from_value(v.clone())
        .map_err(|e| ToolError::Invalid(format!("{key} is not a valid value ({e})")))
}

/// The panel payload for one capability — the same shape `GET /api/v1/voice-text/<capability>`
/// answers, so an agent reading a capability sees exactly what the console shows.
async fn cap_state(
    s: &Services,
    pool: &PgPool,
    tenant: &str,
    key: &str,
) -> Result<Value, ToolError> {
    let v = match key {
        "voice_receptionist" => {
            let t = crate::voice_text_api::crate_tenant(pool, s, tenant)
                .await
                .map_err(api_err)?;
            json!({
                "on": s.on(Feature::VoiceReceptionist, tenant).await.unwrap_or(false),
                "business_name": t.business_name,
                "timezone": t.timezone,
                "sending_number": t.sending_number,
                "knowledge": t.knowledge,
                "max_turns": s.cfg.receptionist_max_turns,
                "after_hours_only": true,
            })
        }
        "outbound_caller" => {
            let t = crate::voice_text_api::crate_tenant(pool, s, tenant)
                .await
                .map_err(api_err)?;
            let jobs = s
                .store
                .due_jobs(chrono::Utc::now() + chrono::Duration::days(7), 50)
                .await
                .map_err(ve)?
                .into_iter()
                .filter(|j| j.tenant_id == tenant && j.job == "callback")
                .count();
            json!({
                "on": s.on(Feature::OutboundCaller, tenant).await.unwrap_or(false),
                "business_name": t.business_name,
                "callback_delay_secs": s.cfg.callback_delay_secs,
                "max_calls_per_day": s.cfg.max_unprompted_calls_per_day,
                "queued_callbacks": jobs,
            })
        }
        "call_recording" => {
            let _t = crate::voice_text_api::crate_tenant(pool, s, tenant)
                .await
                .map_err(api_err)?;
            let announcement = recording::announcement(s, tenant).await.unwrap_or_default();
            json!({
                "on": s.on(Feature::CallRecording, tenant).await.unwrap_or(false),
                "announcement": announcement,
                "hot_lead_threshold": s.cfg.hot_lead_threshold,
                "recording_live": false,
            })
        }
        "voicemail_drops" => {
            let _t = crate::voice_text_api::crate_tenant(pool, s, tenant)
                .await
                .map_err(api_err)?;
            json!({
                "on": s.on(Feature::VoicemailDrop, tenant).await.unwrap_or(false),
                "requires_voice_consent": true,
                "max_calls_per_day": s.cfg.max_unprompted_calls_per_day,
            })
        }
        "thread_booking" => json!({
            "on": s.on(Feature::ThreadBooking, tenant).await.unwrap_or(false),
            "offer_minutes": 30,
        }),
        "two_minute_alarm" => json!({
            "on": s.on(Feature::TwoMinuteAlarm, tenant).await.unwrap_or(false),
            "alarm_after_secs": s.cfg.alarm_after_secs,
            "alert_from_number": s.cfg.alert_from_number,
        }),
        "lead_finder" => {
            let leads = s.store.leads_for_tenant(tenant).await.map_err(ve)?;
            json!({
                "on": s.on(Feature::LeadFinder, tenant).await.unwrap_or(false),
                "hot_lead_threshold": s.cfg.hot_lead_threshold,
                "leads_captured": leads.len(),
            })
        }
        "hub_link" => {
            let link = s.store.get_hub_link(tenant).await.map_err(ve)?;
            json!({
                "on": s.on(Feature::HubLink, tenant).await.unwrap_or(false),
                "link": link.as_ref().map(|l| json!({
                    "hub_base_url": l.hub_base_url,
                    "deployment_key": l.deployment_key,
                    "shared_secret_set": !l.shared_secret.is_empty(),
                    "mode": l.mode,
                    "linked_at": l.linked_at,
                })),
            })
        }
        "tendlc_intake" => {
            let reg = s.store.get_registration(tenant).await.map_err(ve)?;
            json!({
                "intake_on": s.on(Feature::TendlcIntake, tenant).await.unwrap_or(false),
                "gate_on": s.on(Feature::TendlcGate, tenant).await.unwrap_or(false),
                "status": reg.as_ref().map(|r| r.status),
                "campaign_id": reg.as_ref().and_then(|r| r.campaign_id.clone()),
                "updated_at": reg.as_ref().map(|r| r.updated_at),
                "intake": reg.as_ref().map(|r| {
                    let mut i = r.intake.clone();
                    i.tax_id = i.tax_id.map(|_| "on file".to_string());
                    i
                }),
                "problems": reg.as_ref().map(|r| tendlc::check(&r.intake)).unwrap_or_default(),
            })
        }
        "tendlc_gate" => {
            let reg = s.store.get_registration(tenant).await.map_err(ve)?;
            let gate_on = s.on(Feature::TendlcGate, tenant).await.unwrap_or(false);
            json!({
                "on": gate_on,
                "status": reg.as_ref().map(|r| r.status),
                "campaign_id": reg.as_ref().and_then(|r| r.campaign_id.clone()),
                "texts_allowed": gate_on
                    && reg.as_ref().map(|r| r.status == TendlcStatus::Approved).unwrap_or(false),
            })
        }
        "quiet_hours" => json!({
            "on": s.on(Feature::QuietHours, tenant).await.unwrap_or(false),
            "quiet_start_hour": s.cfg.quiet_start_hour,
            "quiet_end_hour": s.cfg.quiet_end_hour,
            "max_unprompted_texts_per_day": s.cfg.max_unprompted_texts_per_day,
            "max_unprompted_calls_per_day": s.cfg.max_unprompted_calls_per_day,
            "text_back_requires_consent": s.cfg.text_back_requires_consent,
        }),
        "consent_records" => {
            let rows = s.store.consents_for_tenant(tenant).await.map_err(ve)?;
            json!({
                "on": s.on(Feature::ConsentRecords, tenant).await.unwrap_or(false),
                "count": rows.len(),
                "records": rows,
            })
        }
        "kill_switch" => {
            let k = s.store.get_kill(tenant).await.map_err(ve)?;
            json!({
                "engaged": k.as_ref().map(|k| k.on).unwrap_or(false),
                "reason": k.as_ref().map(|k| k.reason.clone()),
                "set_by": k.as_ref().map(|k| k.set_by.clone()),
                "at": k.as_ref().map(|k| k.at),
                "capability_on": s.on(Feature::KillSwitch, tenant).await.unwrap_or(false),
            })
        }
        "pause_by_text" => json!({
            "on": s.on(Feature::PauseByText, tenant).await.unwrap_or(false),
            "keywords": ["PAUSE", "RESUME", "SKIP", "CANCEL PLAN"],
        }),
        "leak_check" => json!({
            "on": s.on(Feature::LeakCheck, tenant).await.unwrap_or(false),
            "keyword": "LEAK",
        }),
        other => return Err(ToolError::Invalid(format!("unknown capability {other}"))),
    };
    Ok(v)
}

fn read_spec(name: &str, title: &str, description: &str) -> ToolSpec {
    ToolSpec::read(&format!("{TOOL_PREFIX}vt_{name}"), description)
        .title(title)
        .schema(json!({ "type": "object", "properties": {}, "additionalProperties": false }))
        .min_role(Role::ReadOnly)
}

fn write_spec(name: &str, title: &str, description: &str, schema: Value) -> ToolSpec {
    ToolSpec::write(&format!("{TOOL_PREFIX}vt_{name}"), description)
        .title(title)
        .schema(schema)
        .min_role(Role::Workspace)
}

/// Add the twenty-five voice/texting tools to a registry. Called once from `mcp_door::registry`.
pub fn register(reg: &mut Registry, pool: PgPool) {
    // ── the gate answer ─────────────────────────────────────────────────────────────────────────
    let p = pool.clone();
    reg.register(tool_fn(
        read_spec(
            "features",
            "Voice/texting capabilities",
            "The gate answer for the fifteen voice + texting drop-in modules: for each capability \
             its app-wide switch, this workspace's switch, and whether it is on (both). `wiring` \
             is false while the modules are not mounted on this server. Read-only.",
        ),
        move |ctx, _args| {
            let _ = &p;
            Box::pin(async move {
                let tenant = tenant_of(&ctx)?;
                let wired = crate::voice_text::current();
                let mut caps = Vec::new();
                for (key, label) in crate::voice_text::CAPABILITIES {
                    let f = Feature::parse(key)
                        .ok_or_else(|| ToolError::Internal(format!("capability {key} unknown")))?;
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
                Ok(json!({
                    "wiring": wired.is_some(),
                    "use_enabled": crate::use_gate::enabled(),
                    "capabilities": caps,
                }))
            })
        },
    ));

    // ── one read tool per capability ────────────────────────────────────────────────────────────
    for (key, label, description) in READS {
        let p = pool.clone();
        reg.register(tool_fn(
            read_spec(key, label, description),
            move |ctx, _args| {
                let pool = p.clone();
                Box::pin(async move {
                    let tenant = tenant_of(&ctx)?;
                    let s = svc()?;
                    cap_state(&s, &pool, &tenant, key).await
                })
            },
        ));
    }

    // ── writes ──────────────────────────────────────────────────────────────────────────────────
    let str_prop = |d: &str| json!({ "type": "string", "description": d });

    // 1. switch one capability on/off for this workspace
    let p = pool.clone();
    reg.register(tool_fn(
        write_spec(
            "set_feature",
            "Switch a capability",
            "Turn one voice/texting capability on or off for this workspace. Off is the default. \
             Turning one on is refused while the app-wide env switch for it is off — that switch \
             is the operator's, not a workspace's.",
            json!({
                "type": "object",
                "properties": {
                    "key": str_prop("The capability key (e.g. voice_receptionist, quiet_hours)"),
                    "on": { "type": "boolean", "description": "true to switch on, false to switch off" }
                },
                "required": ["key", "on"],
                "additionalProperties": false
            }),
        ),
        move |ctx, args| {
            let _ = &p;
            Box::pin(async move {
                let tenant = tenant_of(&ctx)?;
                let s = svc()?;
                let key = ctx.str_arg(&args, "key")?;
                let on = opt_bool(&args, "on")?;
                let f = Feature::parse(key)
                    .ok_or_else(|| ToolError::Invalid(format!("capability {key} does not exist")))?;
                if on && !s.switches.is_on(f) {
                    return Err(ToolError::Invalid(format!(
                        "{} is switched off for the whole server (env switch) — this workspace \
                         cannot switch it on",
                        f.as_str()
                    )));
                }
                s.store
                    .set_tenant_feature(&tenant, f, on)
                    .await
                    .map_err(ve)?;
                Ok(json!({
                    "key": key,
                    "tenant_switch": on,
                    "on": on && s.switches.is_on(f),
                }))
            })
        },
    ));

    // 2. queue an outbound callback
    let p = pool.clone();
    reg.register(tool_fn(
        write_spec(
            "queue_callback",
            "Queue an outbound callback",
            "Queue an outbound callback for a phone number. The callback goes out only when \
             Outbound Caller is on for this workspace and the daily cap allows it.",
            json!({
                "type": "object",
                "properties": {
                    "phone": str_prop("The number to call back (required)"),
                    "reason": str_prop("Why the callback is queued (optional)")
                },
                "required": ["phone"],
                "additionalProperties": false
            }),
        ),
        move |ctx, args| {
            let _ = &p;
            Box::pin(async move {
                let tenant = tenant_of(&ctx)?;
                let s = svc()?;
                let phone = ctx.str_arg(&args, "phone")?;
                let reason = opt_str(&args, "reason");
                let job = outbound_caller::schedule(
                    &s,
                    &tenant,
                    phone,
                    reason.as_deref().unwrap_or("requested over MCP"),
                )
                .await
                .map_err(ve)?;
                Ok(json!({ "queued": true, "job_id": job.id, "run_at": job.run_at }))
            })
        },
    ));

    // 3. queue a voicemail drop
    let p = pool.clone();
    reg.register(tool_fn(
        write_spec(
            "queue_voicemail_drop",
            "Queue a voicemail drop",
            "Queue a voicemail drop for a phone number. Refused unless Voicemail Drops is on and \
             the number has voice consent on file.",
            json!({
                "type": "object",
                "properties": {
                    "phone": str_prop("The number to drop the voicemail on (required)"),
                    "audio_url": str_prop("The recording to play (optional)")
                },
                "required": ["phone"],
                "additionalProperties": false
            }),
        ),
        move |ctx, args| {
            let pool = p.clone();
            Box::pin(async move {
                let tenant = tenant_of(&ctx)?;
                let s = svc()?;
                let t = crate::voice_text_api::crate_tenant(&pool, &s, &tenant)
                    .await
                    .map_err(api_err)?;
                let phone = ctx.str_arg(&args, "phone")?;
                let audio = opt_str(&args, "audio_url").unwrap_or_default();
                let sent = voicemail_drop::drop_voicemail(&s, &t, phone, &audio)
                    .await
                    .map_err(ve)?;
                Ok(json!({ "queued": true, "sent": format!("{sent:?}") }))
            })
        },
    ));

    // 4. link Agent Hub
    let p = pool.clone();
    reg.register(tool_fn(
        write_spec(
            "set_hub_link",
            "Link Agent Hub",
            "Save (or replace) this workspace's Agent Hub link: hub base url, deployment key and \
             the shared secret Agent Hub expects. The secret is never returned by any tool.",
            json!({
                "type": "object",
                "properties": {
                    "hub_base_url": str_prop("Agent Hub base url (required)"),
                    "deployment_key": str_prop("The Agent Hub deployment key (required)"),
                    "shared_secret": str_prop("The shared secret, 16+ characters (required)")
                },
                "required": ["hub_base_url", "deployment_key", "shared_secret"],
                "additionalProperties": false
            }),
        ),
        move |ctx, args| {
            let pool = p.clone();
            Box::pin(async move {
                let tenant = tenant_of(&ctx)?;
                let s = svc()?;
                let _t = crate::voice_text_api::crate_tenant(&pool, &s, &tenant)
                    .await
                    .map_err(api_err)?;
                // Seal the shared secret at rest, exactly as the console door does.
                let given = ctx.str_arg(&args, "shared_secret")?;
                let secret = if crate::security::provider_key_crypto::is_encrypted(given) {
                    given.to_string()
                } else {
                    crate::security::provider_key_crypto::encrypt_for_storage(&pool, given)
                        .await
                        .map_err(|e| {
                            ToolError::Invalid(format!(
                                "cannot seal the shared secret at rest ({e:?}) — \
                                 PROVIDER_KEY_ENC_SECRET must be configured"
                            ))
                        })?
                };
                let l = hub_link::link(
                    &s,
                    &tenant,
                    ctx.str_arg(&args, "hub_base_url")?,
                    ctx.str_arg(&args, "deployment_key")?,
                    &secret,
                )
                .await
                .map_err(ve)?;
                Ok(json!({
                    "link": {
                        "hub_base_url": l.hub_base_url,
                        "deployment_key": l.deployment_key,
                        "shared_secret_set": !l.shared_secret.is_empty(),
                        "mode": l.mode,
                        "linked_at": l.linked_at,
                    }
                }))
            })
        },
    ));

    // 5. unlink Agent Hub
    let p = pool.clone();
    reg.register(tool_fn(
        write_spec(
            "unlink_hub",
            "Unlink Agent Hub",
            "Remove this workspace's Agent Hub link.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        move |ctx, _args| {
            let _ = &p;
            Box::pin(async move {
                let tenant = tenant_of(&ctx)?;
                let s = svc()?;
                hub_link::unlink(&s, &tenant).await.map_err(ve)?;
                Ok(json!({ "unlinked": true }))
            })
        },
    ));

    // 6. save the 10DLC intake
    let p = pool.clone();
    reg.register(tool_fn(
        write_spec(
            "save_tendlc_intake",
            "Save 10DLC intake",
            "Save this workspace's 10DLC brand/campaign intake. Answers the resulting status and \
             the fields the carrier still needs. The intake object is the same shape the 10DLC \
             Intake panel posts.",
            json!({
                "type": "object",
                "properties": {
                    "intake": { "type": "object", "description": "The 10DLC intake (required)" }
                },
                "required": ["intake"],
                "additionalProperties": false
            }),
        ),
        move |ctx, args| {
            let pool = p.clone();
            Box::pin(async move {
                let tenant = tenant_of(&ctx)?;
                let s = svc()?;
                let _t = crate::voice_text_api::crate_tenant(&pool, &s, &tenant)
                    .await
                    .map_err(api_err)?;
                let intake: TendlcIntake = opt_enum(&args, "intake")?;
                let (r, problems) = tendlc::save_intake(&s, &tenant, intake).await.map_err(ve)?;
                Ok(json!({ "status": r.status, "problems": problems }))
            })
        },
    ));

    // 7. record the carrier verdict
    let p = pool.clone();
    reg.register(tool_fn(
        write_spec(
            "set_tendlc_status",
            "Record 10DLC verdict",
            "Record the carrier's verdict on this workspace's 10DLC registration (draft, \
             submitted, approved or rejected) and, optionally, its campaign id.",
            json!({
                "type": "object",
                "properties": {
                    "status": str_prop("draft, submitted, approved or rejected (required)"),
                    "campaign_id": str_prop("The carrier campaign id (optional)")
                },
                "required": ["status"],
                "additionalProperties": false
            }),
        ),
        move |ctx, args| {
            let pool = p.clone();
            Box::pin(async move {
                let tenant = tenant_of(&ctx)?;
                let s = svc()?;
                let _t = crate::voice_text_api::crate_tenant(&pool, &s, &tenant)
                    .await
                    .map_err(api_err)?;
                let status: TendlcStatus = opt_enum(&args, "status")?;
                let r = tendlc::set_status(&s, &tenant, status, opt_str(&args, "campaign_id"))
                    .await
                    .map_err(ve)?;
                Ok(json!({ "status": r.status, "campaign_id": r.campaign_id }))
            })
        },
    ));

    // 8. record a consent
    let p = pool.clone();
    reg.register(tool_fn(
        write_spec(
            "record_consent",
            "Record a consent",
            "Record a consent record for a phone number on one channel (sms or voice): granted \
             (the default) or revoked, with an optional source and evidence.",
            json!({
                "type": "object",
                "properties": {
                    "phone": str_prop("The number the consent covers (required)"),
                    "channel": str_prop("sms or voice (required)"),
                    "status": str_prop("granted (default) or revoked"),
                    "source": str_prop("Where the consent came from (default 'mcp')"),
                    "evidence": str_prop("What proves it (optional)")
                },
                "required": ["phone", "channel"],
                "additionalProperties": false
            }),
        ),
        move |ctx, args| {
            let _ = &p;
            Box::pin(async move {
                let tenant = tenant_of(&ctx)?;
                let s = svc()?;
                let phone = respondr_voice_text::phone::normalize(ctx.str_arg(&args, "phone")?)
                    .ok_or_else(|| ToolError::Invalid("phone must be a real number".into()))?;
                let channel: Channel = opt_enum(&args, "channel")?;
                let status: ConsentStatus = match opt_str(&args, "status").as_deref() {
                    None => ConsentStatus::Granted,
                    Some(_) => opt_enum(&args, "status")?,
                };
                let source = opt_str(&args, "source").unwrap_or_else(|| "mcp".into());
                let evidence = opt_str(&args, "evidence").unwrap_or_default();
                let r = consent::record(&s, &tenant, &phone, channel, status, &source, &evidence)
                    .await
                    .map_err(ve)?;
                Ok(json!({ "recorded": true, "id": r.id }))
            })
        },
    ));

    // 9. set the kill switch
    let p = pool.clone();
    reg.register(tool_fn(
        write_spec(
            "set_kill_switch",
            "Set the kill switch",
            "Engage or release this workspace's voice/texting kill switch. Engaged stops every \
             unprompted text and call from the drop-in modules for this workspace.",
            json!({
                "type": "object",
                "properties": {
                    "engaged": { "type": "boolean", "description": "true to engage, false to release" },
                    "reason": str_prop("Why (optional)")
                },
                "required": ["engaged"],
                "additionalProperties": false
            }),
        ),
        move |ctx, args| {
            let pool = p.clone();
            Box::pin(async move {
                let tenant = tenant_of(&ctx)?;
                let s = svc()?;
                let _t = crate::voice_text_api::crate_tenant(&pool, &s, &tenant)
                    .await
                    .map_err(api_err)?;
                let engaged = opt_bool(&args, "engaged")?;
                let reason = opt_str(&args, "reason").unwrap_or_default();
                let k = kill_switch::set(&s, &tenant, engaged, &reason, "mcp").await.map_err(ve)?;
                Ok(json!({ "on": k.on, "at": k.at }))
            })
        },
    ));
}
