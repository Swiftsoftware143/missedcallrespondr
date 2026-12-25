//! Texting wallet API — the same SMS credits model IncentiveSwift shipped (kanban t_3695b751).
//!
//! Muse bus seq 9484 (David 2026-12-25): MissedCall Respondr reuses Prime's specs on its own
//! schema. Routes (declared here and nested by `routes.rs`, the same pattern `sms_handler` uses —
//! the census in `auth::route_policy.rs` pins the `.route(` literals of `routes.rs` only):
//!
//!   GET  /api/v1/sms/credits               — the wallet: mode, this month used, balance, next grant
//!   PUT  /api/v1/sms/mode                  — choose "MissedCall credits" or "my own Telnyx key"
//!   PUT  /api/v1/sms/credits/threshold     — the workspace's own low-balance alert threshold (null = default)
//!   GET  /api/v1/admin/sms/credits         — operator view: every workspace's balance, below-threshold flagged
//!   POST /api/v1/admin/sms/credits/run-grants — apply this month's plan grant for every workspace
//!
//! All the arithmetic lives in `crate::sms_wallet` (the one send path charges from there too), so
//! the screen can never show a balance the sender would not honour.

use crate::error::AppError;
use crate::sms_wallet;
use crate::state::AppState;
use axum::extract::{Extension, State};
use axum::routing::{get as GET, post as POST};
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

#[derive(Debug, Deserialize)]
pub struct ThresholdInput {
    /// The workspace's own low-balance threshold in credits; null (or omitted) returns to the default.
    pub threshold: Option<i64>,
}

/// PUT /api/v1/sms/credits/threshold — {"threshold": 15} sets the workspace's own low-balance
/// alert level; {"threshold": null} clears it back to the default (20% of the monthly grant, or 10
/// credits when the plan grants none). The threshold is DATA, per workspace (kanban t_3a2fd1c5).
pub async fn set_sms_alert_threshold(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(body): Json<ThresholdInput>,
) -> Result<Json<Value>, AppError> {
    match body.threshold {
        Some(n) => {
            let clamped = i32::try_from(n).map_err(|_| {
                AppError::BadRequest(
                    "Pick a threshold between 0 and 1000000 text credits, or clear it to use the default."
                        .to_string(),
                )
            })?;
            if clamped < 0 {
                return Err(AppError::BadRequest(
                    "Pick a threshold of zero or more text credits, or clear it to use the default."
                        .to_string(),
                ));
            }
            sqlx::query(
                "UPDATE tenants SET sms_alert_threshold = $1, updated_at = now() WHERE id = $2",
            )
            .bind(clamped)
            .bind(claims.aid)
            .execute(&state.pool)
            .await?;
        }
        None => {
            sqlx::query(
                "UPDATE tenants SET sms_alert_threshold = NULL, updated_at = now() WHERE id = $1",
            )
            .bind(claims.aid)
            .execute(&state.pool)
            .await?;
        }
    }
    Ok(Json(summary_json(&state, claims.aid).await?))
}

/// GET /api/v1/admin/sms/credits — the operator view: every workspace's text-credit balance, its
/// plan, its threshold, and whether it is below that threshold (so a low workspace is visible
/// before the owner writes in). Read-only; operator-role only.
pub async fn admin_list_sms_credits(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> Result<Json<Value>, AppError> {
    if !crate::auth::middleware::is_platform_admin(&claims.role) {
        return Err(AppError::Forbidden(
            "Only an operator can see every workspace's text-credit balance.".to_string(),
        ));
    }
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT t.id, t.name, t.slug, t.sms_mode, t.sms_alert_threshold,
                COALESCE((SELECT u.email FROM users u
                           WHERE u.tenant_id = t.id AND btrim(u.email) <> ''
                           ORDER BY (u.role = 'admin') DESC, u.created_at ASC LIMIT 1), '') AS owner_email,
                COALESCE((SELECT p.name FROM tenant_plans tp JOIN plans p ON p.id = tp.plan_id
                           WHERE tp.tenant_id = t.id AND tp.status = 'active' LIMIT 1), '') AS plan_name,
                COALESCE((SELECT tp.credit_balance FROM tenant_plans tp
                           WHERE tp.tenant_id = t.id AND tp.status = 'active' LIMIT 1), 0)::bigint AS balance
           FROM tenants t
          ORDER BY balance ASC, t.created_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;

    let mut accounts: Vec<Value> = Vec::with_capacity(rows.len());
    let mut below = 0i64;
    for row in rows.iter() {
        let id: Uuid = row.get("id");
        let mode: String = row.get("sms_mode");
        let balance: i64 = row.get("balance");
        let overridden: Option<i32> = row.get("sms_alert_threshold");
        // The plan's monthly grant comes from the same resolver the send path uses, so the
        // threshold the operator sees is the one that fired.
        let grant = sms_wallet::plan_monthly_grant(&state.pool, id)
            .await
            .unwrap_or(0);
        let unlimited = grant < 0;
        let alert_threshold = overridden
            .map(i64::from)
            .unwrap_or_else(|| sms_wallet::default_alert_threshold(grant));
        // BYO-key workspaces are silent by design (they pay their own provider bill); the operator
        // list still shows them, flagged `own_key`, but never as "below threshold".
        let below_threshold =
            mode == "credits" && !unlimited && balance >= 1 && balance <= alert_threshold;
        if below_threshold {
            below += 1;
        }
        let banner = if below_threshold {
            Some(sms_wallet::low_balance_banner(balance))
        } else {
            None
        };
        accounts.push(json!({
            "id": id,
            "name": row.get::<String, _>("name"),
            "slug": row.get::<String, _>("slug"),
            "owner_email": row.get::<String, _>("owner_email"),
            "plan_name": row.get::<String, _>("plan_name"),
            "mode": mode,
            "balance": balance,
            "monthly_grant": grant,
            "unlimited": unlimited,
            "alert_threshold": alert_threshold,
            "alert_threshold_override": overridden,
            "below_threshold": below_threshold,
            "banner": banner,
        }));
    }

    Ok(Json(json!({
        "success": true,
        "period": sms_wallet::period_of(Utc::now()),
        "total_accounts": accounts.len(),
        "accounts_below_threshold": below,
        "accounts": accounts,
    })))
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

/// The tenant-facing routes are declared inside `sms_handler::router()` (`/credits`, `/mode`,
/// `/credits/threshold` under `/api/v1/sms`); only the operator router is nested on its own, at
/// `/api/v1/admin/sms` by `routes.rs`:
///
///   GET  /api/v1/admin/sms/credits             — balances, below-threshold flagged
///   POST /api/v1/admin/sms/credits/run-grants  — apply this month's grant for every workspace
pub fn admin_router() -> Router<AppState> {
    Router::new()
        .route("/credits", GET(admin_list_sms_credits))
        .route("/credits/run-grants", POST(admin_run_sms_grants))
}
