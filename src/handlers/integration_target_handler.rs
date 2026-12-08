use axum::{
    extract::{Extension, Path, State},
    Json,
};
use serde_json::json;
use uuid::Uuid;

use sqlx::Row;

use crate::features;
use crate::validation::{check_len, max};
use crate::{config::Claims, error::AppError, state::AppState};

/// Mask a stored target credential for read-back: decrypt it, then reduce it to the same
/// `abc...xyz` mask the BYOK surfaces use (`provider_keys_handler::mask_key`).
///
/// The column holds `enc:v1:` ciphertext at rest (migration 000016 + src/security/provider_key_crypto.rs),
/// so a mask can only be honest if it is computed from the DECRYPTED value — masking the ciphertext
/// would leak its head and tail while telling the caller nothing about their own key.
///
/// * empty / NULL column        -> empty mask ("no credential stored", distinguishable from a stored one)
/// * undecryptable row          -> the generic `****` mask instead of failing the whole response
/// * otherwise                  -> `abc...xyz`
///
/// Neither the ciphertext nor the full key is ever returned to a client.
async fn masked_stored_key(pool: &sqlx::PgPool, stored: &str) -> String {
    if stored.is_empty() {
        return String::new();
    }
    match crate::security::provider_key_crypto::decrypt_from_storage(pool, stored).await {
        Ok(plaintext) => crate::handlers::provider_keys_handler::mask_key(&plaintext),
        Err(e) => {
            tracing::warn!(
                error = %e,
                "integration target api_key could not be decrypted for masking"
            );
            crate::handlers::provider_keys_handler::mask_key("")
        }
    }
}

/// Mask of a value the caller just supplied, for the write response. An empty value stays empty so
/// "no credential" is never reported as a present-but-hidden one.
fn mask_supplied(key: &str) -> String {
    if key.is_empty() {
        String::new()
    } else {
        crate::handlers::provider_keys_handler::mask_key(key)
    }
}

pub async fn list_integration_targets(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<Vec<serde_json::Value>>, AppError> {
    let rows = sqlx::query(
        "SELECT id, name, provider, COALESCE(webhook_url, '') as webhook_url, api_key,
                events, is_active, portfolio_company_id, user_id, created_at, updated_at
         FROM integration_targets WHERE tenant_id = $1 ORDER BY name",
    )
    .bind(claims.aid)
    .fetch_all(&state.pool)
    .await?;

    // `api_key` is decrypted only to build a mask (see `masked_stored_key`) — the read path used to
    // echo the stored credential back to the caller verbatim, which turned a stored secret into a
    // response-body leak.
    let mut targets: Vec<serde_json::Value> = Vec::with_capacity(rows.len());
    for r in &rows {
        let pc_id: Option<Uuid> = r.try_get("portfolio_company_id").ok();
        let uid: Option<Uuid> = r.try_get("user_id").ok();
        let stored: String = r
            .try_get::<Option<String>, _>("api_key")
            .ok()
            .flatten()
            .unwrap_or_default();
        targets.push(json!({
            "id": r.try_get::<Uuid,_>("id").map(|u| u.to_string()).unwrap_or_default(),
            "name": r.try_get::<String,_>("name").unwrap_or_default(),
            "provider": r.try_get::<String,_>("provider").unwrap_or_default(),
            "webhook_url": r.try_get::<String,_>("webhook_url").unwrap_or_default(),
            "api_key": masked_stored_key(&state.pool, &stored).await,
            "events": r.try_get::<Vec<String>,_>("events").unwrap_or_default(),
            "is_active": r.try_get::<bool,_>("is_active").unwrap_or(true),
            "portfolio_company_id": pc_id.map(|u| u.to_string()),
            "user_id": uid.map(|u| u.to_string()),
        }));
    }

    Ok(Json(targets))
}

pub async fn create_integration_target(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, AppError> {
    let tenant_id: Uuid = claims.aid;
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::BadRequest("name is required".into()))?;
    let provider = body
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or("webhook");

    check_len("name", name, max::INTEGRATION_TARGETS_NAME)?;
    check_len("provider", provider, max::INTEGRATION_TARGETS_PROVIDER)?;

    // ARCHITECTURE.md S7 / t_bb329b9f M4: a stored webhook URL is an outbound request this app
    // makes from its own network. Refuse anything that is not public HTTPS at the door — and do it
    // BEFORE the plan gate, so a malformed request costs no statement (t_dd7be032's rule).
    let webhook_url = body
        .get("webhook_url")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !webhook_url.is_empty() {
        crate::security::ssrf::check_url(webhook_url)?;
    }

    // The plan gate runs AFTER the request is known to be well-formed (kanban t_dd7be032): a bad
    // request must not pay for a statement, and it was a 500 only because nothing checked the bound.
    features::enforce_feature_limit(
        &state.pool,
        tenant_id,
        "max_integration_targets",
        "Integration Targets",
    )
    .await?;
    let api_key = body.get("api_key").and_then(|v| v.as_str());
    let events: Vec<String> = body
        .get("events")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|e| e.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let portfolio_company_id: Option<Uuid> = body
        .get("portfolio_company_id")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok());

    let id = Uuid::new_v4();

    // Encrypt BEFORE the value reaches the database: the column never holds what the customer
    // typed. A missing / too-short master key fails the request instead of storing the credential
    // in the clear (see crate::security::provider_key_crypto). An absent field stays NULL and an
    // explicit empty string stays an empty string, exactly as before.
    let stored_key: Option<String> = match api_key {
        Some(k) => {
            Some(crate::security::provider_key_crypto::encrypt_for_storage(&state.pool, k).await?)
        }
        None => None,
    };

    sqlx::query(
        "INSERT INTO integration_targets (id, tenant_id, name, provider, webhook_url, api_key, events, portfolio_company_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7::text[], $8)"
    )
    .bind(id)
    .bind(claims.aid)
    .bind(name)
    .bind(provider)
    .bind(webhook_url)
    .bind(&stored_key)
    .bind(&events)
    .bind(portfolio_company_id)
    .execute(&state.pool)
    .await?;

    Ok(Json(json!({
        "id": id.to_string(),
        "name": name,
        "provider": provider,
        "webhook_url": webhook_url,
        // Mask of the value the caller just posted (the column holds ciphertext). The key itself is
        // never echoed back.
        "api_key": api_key.map(mask_supplied).unwrap_or_default(),
        "events": events,
        "is_active": true,
        "portfolio_company_id": portfolio_company_id.map(|u| u.to_string()),
    })))
}

pub async fn update_integration_target(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, AppError> {
    let _existing =
        sqlx::query("SELECT id FROM integration_targets WHERE id = $1 AND tenant_id = $2")
            .bind(id)
            .bind(claims.aid)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::NotFound("Integration target not found".into()))?;

    let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let provider = body.get("provider").and_then(|v| v.as_str()).unwrap_or("");
    check_len("name", name, max::INTEGRATION_TARGETS_NAME)?;
    check_len("provider", provider, max::INTEGRATION_TARGETS_PROVIDER)?;
    let webhook_url = body
        .get("webhook_url")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    // ARCHITECTURE.md S7 / t_bb329b9f M4: same door check as create. An empty string means "leave
    // the stored URL alone" (`COALESCE(NULLIF($3,''), webhook_url)` below), so only a non-empty
    // replacement is validated.
    if !webhook_url.is_empty() {
        crate::security::ssrf::check_url(webhook_url)?;
    }
    let api_key = body.get("api_key").and_then(|v| v.as_str());
    let events: Option<Vec<String>> = body.get("events").and_then(|v| v.as_array()).map(|arr| {
        arr.iter()
            .filter_map(|e| e.as_str().map(String::from))
            .collect()
    });
    let is_active = body.get("is_active").and_then(|v| v.as_bool());
    let portfolio_company_id: Option<Option<Uuid>> = if body.get("portfolio_company_id").is_some() {
        Some(
            body.get("portfolio_company_id")
                .and_then(|v| v.as_str())
                .and_then(|s| Uuid::parse_str(s).ok()),
        )
    } else {
        None
    };

    // Same fail-closed rule as create: encrypt before the value reaches the column. `None` keeps the
    // stored credential untouched (COALESCE below), so a caller that omits the field cannot wipe it.
    let stored_key: Option<String> = match api_key {
        Some(k) => {
            Some(crate::security::provider_key_crypto::encrypt_for_storage(&state.pool, k).await?)
        }
        None => None,
    };

    sqlx::query(
        "UPDATE integration_targets SET
            name = COALESCE(NULLIF($1, ''), name),
            provider = COALESCE(NULLIF($2, ''), provider),
            webhook_url = COALESCE(NULLIF($3, ''), webhook_url),
            api_key = COALESCE($4, api_key),
            events = CASE WHEN $5::text[] = '{}'::text[] THEN events ELSE $5::text[] END,
            is_active = COALESCE($6, is_active),
            portfolio_company_id = COALESCE($7, portfolio_company_id),
            updated_at = NOW()
         WHERE id = $8",
    )
    .bind(name)
    .bind(provider)
    .bind(webhook_url)
    .bind(&stored_key)
    .bind(events.unwrap_or_default())
    .bind(is_active)
    .bind(portfolio_company_id)
    .bind(id)
    .execute(&state.pool)
    .await?;

    let row = sqlx::query(
        "SELECT id, name, provider, COALESCE(webhook_url, '') as webhook_url, api_key,
                events, is_active, portfolio_company_id, user_id
         FROM integration_targets WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&state.pool)
    .await?;

    let pc_id: Option<Uuid> = row.try_get("portfolio_company_id").ok();
    let uid: Option<Uuid> = row.try_get("user_id").ok();
    let stored: String = row
        .try_get::<Option<String>, _>("api_key")
        .ok()
        .flatten()
        .unwrap_or_default();
    Ok(Json(json!({
        "id": row.try_get::<Uuid,_>("id").map(|u| u.to_string()).unwrap_or_default(),
        "name": row.try_get::<String,_>("name").unwrap_or_default(),
        "provider": row.try_get::<String,_>("provider").unwrap_or_default(),
        "webhook_url": row.try_get::<String,_>("webhook_url").unwrap_or_default(),
        // Mask of the STORED credential (decrypted for masking) — never the key, never the ciphertext.
        "api_key": masked_stored_key(&state.pool, &stored).await,
        "events": row.try_get::<Vec<String>,_>("events").unwrap_or_default(),
        "is_active": row.try_get::<bool,_>("is_active").unwrap_or(true),
        "portfolio_company_id": pc_id.map(|u| u.to_string()),
        "user_id": uid.map(|u| u.to_string()),
    })))
}

pub async fn delete_integration_target(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let result = sqlx::query("DELETE FROM integration_targets WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(claims.aid)
        .execute(&state.pool)
        .await?;

    if result.rows_affected() == 0 {
        return Err(AppError::NotFound("Integration target not found".into()));
    }
    Ok(Json(json!({"message": "Integration target deleted"})))
}

// ── Delivery state + the mapper's live catalog (contract §3.2 / §8, card t_797826c8) ─────────────
//
// WHY THESE EXIST. `integration_targets` could be created, edited and deleted from the console while
// nothing in the app ever POSTed to it — a customer had no way to tell a working webhook from a
// silent one. The screen now shows, per target, what the queue owes and what happened to each owed
// event (queued / sending / delivered / dead with the last reason), and offers the one action that
// answers "is my URL reachable at all?": a test event that goes through the SAME worker path.

/// `GET /api/v1/integration-targets/:id/deliveries` — delivery state for ONE target.
///
/// Returns per-status counts (the headline), the ladder as the worker will actually apply it
/// (`DELIVERY_RETRY_SECONDS` aware, so a test config is visible rather than guessed), and the 50
/// newest rows. `payload` is deliberately NOT returned: the console needs the outcome, not a copy of
/// the customer's captured data on a second surface.
pub async fn delivery_state(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let owned: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM integration_targets WHERE id = $1 AND tenant_id = $2")
            .bind(id)
            .bind(claims.aid)
            .fetch_optional(&state.pool)
            .await?;
    if owned.is_none() {
        return Err(AppError::NotFound("Integration target not found".into()));
    }

    let rows = sqlx::query(
        "SELECT id, event, event_id, status, attempts, last_error, last_status_code,
                next_attempt_at, created_at, sent_at
           FROM delivery_job
          WHERE target_id = $1 AND tenant_id = $2
          ORDER BY created_at DESC
          LIMIT 50",
    )
    .bind(id)
    .bind(claims.aid)
    .fetch_all(&state.pool)
    .await?;

    let mut counts: std::collections::HashMap<&'static str, i64> =
        [("pending", 0i64), ("sending", 0), ("sent", 0), ("dead", 0)]
            .into_iter()
            .collect();
    let mut recent: Vec<serde_json::Value> = Vec::with_capacity(rows.len());
    for r in &rows {
        let status: String = r.try_get("status").unwrap_or_default();
        let bucket = match status.as_str() {
            "pending" => Some("pending"),
            "sending" => Some("sending"),
            "sent" => Some("sent"),
            "dead" => Some("dead"),
            _ => None,
        };
        if let Some(n) = bucket.and_then(|k| counts.get_mut(k)) {
            *n += 1;
        }
        recent.push(json!({
            "id": r.try_get::<Uuid, _>("id").map(|u| u.to_string()).unwrap_or_default(),
            "event": r.try_get::<String, _>("event").unwrap_or_default(),
            "event_id": r.try_get::<Uuid, _>("event_id").map(|u| u.to_string()).unwrap_or_default(),
            "status": status,
            "attempts": r.try_get::<i32, _>("attempts").unwrap_or(0),
            "last_error": r.try_get::<Option<String>, _>("last_error").ok().flatten(),
            "last_status_code": r.try_get::<Option<i32>, _>("last_status_code").ok().flatten(),
            "next_attempt_at": r.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("next_attempt_at")
                .ok().flatten().map(|d| d.to_rfc3339()),
            "created_at": r.try_get::<chrono::DateTime<chrono::Utc>, _>("created_at")
                .ok().map(|d| d.to_rfc3339()),
            "sent_at": r.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("sent_at")
                .ok().flatten().map(|d| d.to_rfc3339()),
        }));
    }

    Ok(Json(json!({
        "target_id": id.to_string(),
        "ladder": crate::delivery::worker::ladder_description(),
        "tick_seconds": crate::delivery::worker::tick_secs(),
        "counts": counts,
        "recent": recent,
    })))
}

/// `POST /api/v1/integration-targets/:id/test` — queue ONE test event at this target.
///
/// Queued, not sent: the console gets a receipt immediately and the worker makes the real call, so
/// the button exercises the exact production path (SSRF client, signature, retries) instead of a
/// second, kinder one. Each press uses a fresh `event_id`, so pressing it twice really does deliver
/// twice — unlike a replayed business event, which is de-duplicated.
pub async fn send_test_event(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    match crate::delivery::queue::test_event(&state.pool, claims.aid, id).await {
        Ok((event_id, target_name)) => Ok(Json(json!({
            "queued": true,
            "event_id": event_id.to_string(),
            "target": target_name,
            "message": "Test event queued — the worker sends it within one tick; the result appears under Delivery.",
        }))),
        Err(e) => Err(AppError::NotFound(e)),
    }
}

/// `GET /api/v1/integration-targets/field-catalog` — what a mapper screen may map TO.
///
/// LIVE, not a hardcoded list: the envelope keys come from the event catalogue and the contact
/// fields come from THIS workspace's own `contact_custom_fields`, so a field the customer added a
/// minute ago is mapable without a deploy, and a field they archived disappears.
pub async fn field_catalog(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let fields = sqlx::query(
        "SELECT field_name, field_type, is_required
           FROM contact_custom_fields
          WHERE tenant_id = $1 AND archived_at IS NULL
          ORDER BY field_order ASC, field_name ASC",
    )
    .bind(claims.aid)
    .fetch_all(&state.pool)
    .await?;

    let contact_fields: Vec<serde_json::Value> = fields
        .iter()
        .map(|r| {
            json!({
                "key": r.try_get::<String, _>("field_name").unwrap_or_default(),
                "type": r.try_get::<String, _>("field_type").unwrap_or_else(|_| "text".into()),
                "required": r.try_get::<bool, _>("is_required").unwrap_or(false),
                "source": "contact_field",
            })
        })
        .collect();

    Ok(Json(json!({
        "events": crate::delivery::event_keys(),
        "envelope": ["id", "event", "event_id", "occurred_at", "source", "workspace_id",
                     "person.first_name", "person.last_name", "person.email", "person.phone",
                     "data", "tags", "metadata"],
        "contact_fields": contact_fields,
    })))
}
