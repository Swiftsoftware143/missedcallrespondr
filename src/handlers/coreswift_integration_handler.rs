//! CoreSwift integration surface — per-user (Zapier-style) connection from MissedCall
//! Respondr into CoreSwift CRM. Mirrors the IncentiveSwift/WorkflowSwift integration so
//! the pattern is identical across all top-of-funnel tools.
//!
//!   GET  /api/v1/integrations/coreswift/status  → is the account connected? (+ base_url)
//!   GET  /api/v1/integrations/coreswift/lists   → proxy to CoreSwift /api/external/lists
//!                                                 (for the "connect campaign to a CoreSwift
//!                                                  list" dropdown)
//!   POST /api/v1/integrations/coreswift/push    → THE INBOUND PATH (manual fallback): proxy
//!                                                 hub POST /api/external/contacts
//!
//! The account connects by storing a personal CoreSwift API key (`csk_...`, created in
//! CoreSwift's Integration Center) via the existing `POST /api/v1/provider-keys`
//! with `provider = "coreswift"` (+ optional `base_url`).
//!
//! The automatic path — a captured call/caller pushed into CoreSwift with nobody pressing
//! a button — is `coreswift_external::push_lead_to_coreswift(...)`, called from the real
//! capture paths (`telnyx_handler::webhook`, `call_handler::create_call`,
//! `contact_handler`, `leads_handler`). One CoreSwift code path, not two.

use axum::extract::{Extension, Path, State};
use axum::Json;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    config::Claims,
    error::AppError,
    handlers::coreswift_external::{
        get_coreswift_connection, hub_probe, is_connected, load_sync_settings,
        push_lead_to_coreswift_detailed, resolve_conn, sync_settings_from_value, SOURCE_APP,
        SYNC_SETTINGS_KEY,
    },
    state::AppState,
};

/// GET /api/v1/integrations/coreswift/status
pub async fn status(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    // One resolver, one answer: same connection lookup the push path uses.
    let conn = get_coreswift_connection(&state, &claims.aid).await;
    let connected = conn.is_some();
    let base_url = conn.map(|(_, url)| url);

    // The workspace's OWN switch, so the Integration Center can render the real state instead of
    // guessing (kanban t_4b20c221). `enabled` is what every capture door honours.
    let sync = load_sync_settings(&state.pool, claims.aid).await;

    Ok(Json(json!({
        "connected": connected,
        "base_url": base_url,
        "provider": "coreswift",
        "source_app": SOURCE_APP,
        "sync": {
            "enabled": sync.enabled,
            "list_id": sync.list_id,
            "tags": sync.tags,
            // The Zapier-shaped field mapping, so the console can render the editor from the SAME
            // document the capture doors read (kanban t_25b9a7b8).
            "mapping": sync
                .mapping
                .iter()
                .map(|m| json!({"from": m.from, "to": m.to}))
                .collect::<Vec<_>>(),
        },
    })))
}

/// PUT /api/v1/integrations/coreswift/sync — the WRITE door for the lead-sync switch.
///
/// This app has no generic `PUT /api/v1/settings {key,value}` writer (its Settings route group was
/// retired as decorative, kanban t_f06b1710), so the switch's ONE write door lives on the CoreSwift
/// connector itself — same document the capture doors read, validated the same way, no second storage.
///
/// `enabled: true` with no resolvable hub credential is REFUSED in words: an "on" switch with no key
/// turns every capture into a silent `skipped`, which reads to the customer as "the sync is broken".
pub async fn coreswift_sync_put(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let Some(obj) = body.as_object() else {
        return Err(AppError::BadRequest(
            "expected {\"enabled\": true|false, \"list_id\": \"<hub list id>\"|\"\", \"tags\": [\"...\"]}"
                .into(),
        ));
    };
    let enabled = obj.get("enabled").and_then(|v| v.as_bool());
    let Some(enabled) = enabled else {
        return Err(AppError::BadRequest(
            "coreswift_sync: `enabled` must be true or false".into(),
        ));
    };
    // A list id the hub cannot parse is refused rather than dropped: silently storing a bad id would
    // put every future capture OUTSIDE the list the workspace chose. An EXPLICIT `""` (or blank) is
    // the console's "No list" option and means NONE — a set-only door would leave a workspace unable
    // to ever unset its list (the fleet's set-only-list trap, FunnelSwift t_a5150a75).
    let list_id = match obj.get("list_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(v) => {
            let text = v.as_str().map(str::trim).ok_or_else(|| {
                AppError::BadRequest(
                    "coreswift_sync: `list_id` must be a CoreSwift list id (\"\" for none)".into(),
                )
            })?;
            if Uuid::parse_str(text).is_err() {
                return Err(AppError::BadRequest(
                    "coreswift_sync: `list_id` must be a CoreSwift list id (uuid)".into(),
                ));
            }
            Some(text.to_string())
        }
    };
    if let Some(tags) = obj.get("tags") {
        if !tags.is_null() && !tags.is_array() {
            return Err(AppError::BadRequest(
                "coreswift_sync: `tags` must be a list of tag names".into(),
            ));
        }
    }
    // `mapping` must be a LIST of {from,to} rules when present. A wrong type is REFUSED rather than
    // stored as "no mapping", which would silently erase rules the workspace had not touched.
    if let Some(mapping) = obj.get("mapping") {
        if !mapping.is_null() && !mapping.is_array() {
            return Err(AppError::BadRequest(
                "coreswift_sync: `mapping` must be a list of {\"from\",\"to\"} rules".into(),
            ));
        }
    }
    if enabled {
        let conn = resolve_conn(&state.pool, claims.aid)
            .await
            .map_err(AppError::Internal)?;
        if conn.is_none() {
            return Err(AppError::BadRequest(
                "Connect CoreSwift first: store your CoreSwift API key on the Integration Center, \
                 then switch lead sync on. Without a key there is nothing to push into and no \
                 capture could reach your CRM."
                    .into(),
            ));
        }
    }

    // Normalise through the SAME reader the capture doors use, so the writer and the reader cannot
    // disagree about what was stored.
    //
    // `mapping` PRESERVES when absent/null: every client that predates this field (and any caller
    // toggling just the switch) PUTs a document with no `mapping`, and clearing the rules because a
    // caller did not mention them would delete the Zapier wiring behind a workspace's back. An
    // explicit array — including `[]` — replaces the rules.
    let stored_mapping = match obj.get("mapping") {
        Some(Value::Array(_)) => obj.get("mapping").cloned().unwrap_or_else(|| json!([])),
        _ => {
            let existing = load_sync_settings(&state.pool, claims.aid).await;
            json!(existing
                .mapping
                .iter()
                .map(|m| json!({"from": m.from, "to": m.to}))
                .collect::<Vec<_>>())
        }
    };
    let normalised = sync_settings_from_value(&json!({
        "enabled": enabled,
        "list_id": list_id,
        "tags": obj.get("tags").cloned().unwrap_or_else(|| json!([])),
        "mapping": stored_mapping,
    }));
    let mapping_json = normalised
        .mapping
        .iter()
        .map(|m| json!({"from": m.from, "to": m.to}))
        .collect::<Vec<_>>();
    let stored = json!({
        "enabled": normalised.enabled,
        "list_id": normalised.list_id,
        "tags": normalised.tags,
        "mapping": mapping_json,
    });
    sqlx::query(
        "INSERT INTO tenant_settings (tenant_id, key, value) VALUES ($1, $2, $3) \
         ON CONFLICT (tenant_id, key) DO UPDATE SET value = EXCLUDED.value",
    )
    .bind(claims.aid)
    .bind(SYNC_SETTINGS_KEY)
    .bind(&stored)
    .execute(&state.pool)
    .await?;

    tracing::info!(tenant_id = %claims.aid, enabled = normalised.enabled, "coreswift lead-sync switch written");
    Ok(Json(json!({
        "message": "Lead sync updated",
        "sync": {
            "enabled": normalised.enabled,
            "list_id": normalised.list_id,
            "tags": normalised.tags,
            "mapping": normalised
                .mapping
                .iter()
                .map(|m| json!({"from": m.from, "to": m.to}))
                .collect::<Vec<_>>(),
        },
    })))
}

/// GET /api/v1/integrations/coreswift/lists
/// Proxies CoreSwift's GET /api/external/lists so the UI can render a dropdown of the
/// user's CoreSwift lists to attach a lead/campaign to.
pub async fn lists(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let (api_key, base_url) = get_coreswift_connection(&state, &claims.aid)
        .await
        .ok_or_else(|| {
            // Same condition, same status as `push` below: "not connected" is a client-fixable
            // state, not a missing resource. A 404 here read as a dead endpoint to an authenticated
            // sweep of this route (the console's own call site catches ANY error and shows an empty
            // list), which is exactly the "control calls a missing address" misread this fleet has
            // hit before. 400 keeps the two CoreSwift entry points consistent.
            AppError::BadRequest(
                "CoreSwift is not connected — save your csk_ key first".to_string(),
            )
        })?;

    let url = format!("{base_url}/api/external/lists");
    let resp = reqwest::Client::new()
        .get(&url)
        .bearer_auth(&api_key)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| AppError::UpstreamRefused(format!("CoreSwift unreachable: {e}")))?;

    let status_code = resp.status();
    let body: Value = resp.json().await.unwrap_or_else(|_| json!({ "lists": [] }));

    if !status_code.is_success() {
        // 424, not 500: CoreSwift was reached and refused. A 5xx tells the caller OUR server broke,
        // and this app sits behind Cloudflare, which rewrites an origin 502/504 body — the operator
        // would get a JavaScript parse error instead of CoreSwift's own sentence. The same
        // `UpstreamRefused` variant (424 Failed Dependency) is already this fleet's answer on the
        // provider-failure path of /api/v1/messages.
        return Err(AppError::UpstreamRefused(format!(
            "CoreSwift returned {status_code}: {}",
            serde_json::to_string(&body).unwrap_or_default()
        )));
    }

    Ok(Json(body))
}

/// Manual "push now" fallback body — every field is optional; the caller sends whatever
/// it captured. This is the same body shape the automatic capture paths build.
#[derive(Debug, Default, serde::Deserialize)]
pub struct PushLeadRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub list_id: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    /// Extra data points the caller captured (e.g. `{"company_size": 999}`). They ride into the hub
    /// as `fields`, which is exactly what a `field:<name>` mapping rule reads — so a Zapier-style
    /// caller can feed the mapping without inventing a custom field first.
    #[serde(default)]
    pub fields: Option<serde_json::Map<String, Value>>,
}

/// POST /api/v1/integrations/coreswift/push — the inbound path.
///
/// Proxies CoreSwift's POST /api/external/contacts through the SAME helper the automatic
/// capture paths use. Not connected → a clean 400 (never a crash, never a silent success);
/// a provider that was reached and refused (or could not be reached) → a 424 carrying the
/// provider's OWN words, not a 500 and not a generic sentence.
pub async fn push(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    body: Option<Json<PushLeadRequest>>,
) -> Result<Json<Value>, AppError> {
    let connected = is_connected(&state, &claims.aid).await;
    if !connected {
        return Err(AppError::BadRequest(
            "CoreSwift is not connected — save your csk_ key first".to_string(),
        ));
    }

    let req = body.map(|Json(b)| b).unwrap_or_default();

    // The delivery path refuses a reserved (harness) address before any request is made. Surface
    // THAT as itself — a 422 naming the address — instead of letting it fall through to the 424
    // "CoreSwift refused the push", which would blame the hub for a request it never received
    // (measured 2026-10-20 against a probe address).
    if let Some(addr) = req
        .email
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
    {
        if crate::security::email_addr::is_reserved_address(addr) {
            return Err(AppError::Unprocessable(format!(
                "{addr} is a reserved test address, so no CRM contact was created"
            )));
        }
    }
    let name = req.name.unwrap_or_default();
    let source = req
        .source
        .unwrap_or_else(|| SOURCE_APP.to_string())
        .trim()
        .to_string();

    let empty_fields = serde_json::Map::new();
    let extra_fields = req.fields.as_ref().unwrap_or(&empty_fields);

    // The DETAILED form: the manual "Push now" button is the one place the operator is waiting on
    // the answer, so it must carry the provider's reason rather than a fixed sentence. The automatic
    // capture paths keep the bool form (a CRM outage never blocks an entry save).
    if let Err(reason) = push_lead_to_coreswift_detailed(
        &state,
        &claims.aid,
        &name,
        req.company.as_deref(),
        req.email.as_deref(),
        req.phone.as_deref(),
        &req.tags,
        req.list_id.as_deref(),
        Some(source.as_str()),
        req.notes.as_deref(),
        extra_fields,
    )
    .await
    {
        return Err(AppError::UpstreamRefused(format!(
            "CoreSwift refused the push: {reason}"
        )));
    }

    Ok(Json(json!({
        "status": "pushed",
        "pushed": true,
        "provider": "coreswift",
        "source": source,
        "source_app": SOURCE_APP,
    })))
}

/// POST /api/v1/provider-keys/:provider/test — live "Test connection" probe for the
/// Integration Center. Only CoreSwift has a meaningful probe (an authed hub call); other
/// providers report `ok: null` rather than pretending.
pub async fn test_provider_key(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(provider): Path<String>,
) -> Result<Json<Value>, AppError> {
    // Twilio (kanban t_f6841613): the same read-only Account API call the save path makes, so
    // "Test connection" tells an operator the truth about the credential that is stored.
    if provider == "twilio" {
        let credential =
            crate::handlers::telephony::resolve_twilio_credentials(&state.pool, claims.aid).await?;
        let Some(credential) = credential else {
            return Ok(Json(json!({
                "provider": "twilio",
                "ok": false,
                "message": "No Twilio credentials are saved for this account — paste the Account \
                            SID and Auth Token first.",
            })));
        };
        return Ok(
            match crate::handlers::twilio_handler::validate_credentials(
                &credential.account_sid,
                &credential.auth_token,
            )
            .await
            {
                Ok(()) => Json(json!({
                    "provider": "twilio",
                    "ok": true,
                    "status": 200,
                    "message": format!(
                        "Twilio account {} reachable — credentials accepted",
                        credential.account_sid
                    ),
                })),
                Err(message) => Json(json!({
                    "provider": "twilio",
                    "ok": false,
                    "message": message,
                })),
            },
        );
    }

    if provider != "coreswift" {
        return Ok(Json(json!({
            "provider": provider,
            "ok": Value::Null,
            "message": "No live connection test available for this provider yet",
        })));
    }

    match hub_probe(&state, &claims.aid).await {
        Ok((code, body)) => Ok(Json(json!({
            "provider": "coreswift",
            "ok": code == 200,
            "status": code,
            "message": if code == 200 {
                "CoreSwift reachable — key accepted".to_string()
            } else {
                format!("CoreSwift returned {code}: {body}")
            },
        }))),
        Err(e) => Ok(Json(json!({
            "provider": "coreswift",
            "ok": false,
            "message": e,
        }))),
    }
}
