//! Texting wallet API — the same SMS credits model IncentiveSwift shipped (kanban t_3695b751).
//!
//! Muse bus seq 9484 (David 2026-12-25): MissedCall Respondr reuses Prime's specs on its own
//! schema. Routes (declared here and nested by `routes.rs`, the same pattern `sms_handler` uses —
//! the census in `auth::route_policy.rs` pins the `.route(` literals of `routes.rs` only):
//!
//!   GET  /api/v1/sms/credits               — the wallet: mode, this month used, balance, next grant
//!   PUT  /api/v1/sms/mode                  — choose "MissedCall credits" or "my own Telnyx key"
//!   POST /api/v1/admin/sms/credits/run-grants — apply this month's plan grant for every workspace
//!
//! All the arithmetic lives in `crate::sms_wallet` (the one send path charges from there too), so
//! the screen can never show a balance the sender would not honour.

use crate::error::AppError;
use crate::sms_wallet;
use crate::state::AppState;
use axum::extract::{Extension, State};
use axum::routing::post as POST;
use axum::{Json, Router};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::config::Claims;

async fn summary_json(state: &AppState, tenant_id: Uuid) -> Result<Value, AppError> {
    let summary = sms_wallet::wallet_summary(&state.pool, tenant_id, Utc::now()).await?;
    let mut v = serde_json::to_value(&summary).map_err(|e| AppError::Internal(e.to_string()))?;
    if let Some(obj) = v.as_object_mut() {
        obj.insert("success".to_string(), json!(true));
    }
    Ok(v)
}

/// GET /api/v1/sms/credits
pub async fn get_sms_credits(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(summary_json(&state, claims.aid).await?))
}

#[derive(Debug, Deserialize)]
pub struct ModeInput {
    pub mode: String,
}

/// PUT /api/v1/sms/mode — {"mode": "credits" | "own_key"}.
///
/// "own_key" is only accepted once the workspace has actually stored its Telnyx key: switching to a
/// mode that cannot send would only make the next text fail with a setup sentence.
pub async fn set_sms_mode(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(body): Json<ModeInput>,
) -> Result<Json<Value>, AppError> {
    let mode = body.mode.trim().to_ascii_lowercase();
    if mode != "credits" && mode != "own_key" {
        return Err(AppError::BadRequest(
            "Pick either MissedCall credits or your own Telnyx account.".to_string(),
        ));
    }
    if mode == "own_key" {
        let has_key = sms_wallet::has_own_key(&state.pool, claims.aid).await?;
        if !has_key {
            return Err(AppError::BadRequest(
                sms_wallet::NO_KEY_SENTENCE.to_string(),
            ));
        }
    }
    sqlx::query("UPDATE tenants SET sms_mode = $1, updated_at = now() WHERE id = $2")
        .bind(&mode)
        .bind(claims.aid)
        .execute(&state.pool)
        .await?;
    Ok(Json(summary_json(&state, claims.aid).await?))
}

/// POST /api/v1/admin/sms/credits/run-grants — apply the monthly grant for every workspace.
///
/// A convenience for a monthly scheduler: the grant is lazy and catches up on its own (on the
/// wallet read and before any send), so a missed month is never lost. Idempotent.
pub async fn admin_run_sms_grants(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> Result<Json<Value>, AppError> {
    if !crate::auth::middleware::is_platform_admin(&claims.role) {
        return Err(AppError::Forbidden(
            "Only an operator can run the monthly text-message grant.".to_string(),
        ));
    }
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM tenants ORDER BY created_at ASC")
        .fetch_all(&state.pool)
        .await?;
    let now = Utc::now();
    let mut applied = 0i64;
    let mut credits_added = 0i64;
    let mut skipped = 0i64;
    let mut failures: Vec<String> = Vec::new();

    for id in &ids {
        match sms_wallet::plan_monthly_grant(&state.pool, *id).await {
            Ok(g) if g <= 0 => skipped += 1,
            Ok(_) => match sms_wallet::ensure_monthly_grant(&state.pool, *id, now).await {
                Ok(added) => {
                    applied += 1;
                    credits_added += added;
                }
                Err(e) => failures.push(format!("{id}: {e}")),
            },
            Err(e) => failures.push(format!("{id}: {e}")),
        }
    }

    Ok(Json(json!({
        "success": failures.is_empty(),
        "period": sms_wallet::period_of(now),
        "accounts": ids.len(),
        "accounts_with_a_grant": applied,
        "accounts_skipped_no_grant": skipped,
        "credits_added": credits_added,
        "failures": failures,
    })))
}

/// The tenant-facing routes are declared inside `sms_handler::router()` (`/credits`, `/mode`
/// under `/api/v1/sms`); only the operator router is nested on its own, at
/// `/api/v1/admin/sms/credits` by `routes.rs`.
pub fn admin_router() -> Router<AppState> {
    Router::new().route("/run-grants", POST(admin_run_sms_grants))
}
