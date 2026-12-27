//! Operator API for the DRAFT credit pricing v2 (kanban t_26081670, Duet
//! 01MAWH2Y8JNDKW0JDGBYDET6C7).
//!
//! Routes (all under `/api/v1/admin/`, so `auth::middleware`'s platform-admin gate closes them to
//! every workspace session; each handler re-checks the role the way `sms_credits_handler` does):
//!
//!   GET  /api/v1/admin/credit-pricing                 — draft costs, packs, overage, caps, add-ons,
//!                                                       the LIVE values beside them, and (with
//!                                                       ?tenant_id=) one workspace's v2 state
//!   PUT  /api/v1/admin/credit-pricing                 — save the draft document
//!   POST /api/v1/admin/credit-pricing/simulate        — run SIMULATED usage events on a test account
//!   PUT  /api/v1/admin/credit-pricing/tenants/:id     — the workspace's v2 switch, daily ceiling,
//!                                                       test-account mark
//!   GET  /api/v1/admin/add-ons                        — the add-on catalogue
//!   POST /api/v1/admin/add-ons                        — create an add-on (draft by default)
//!   PUT  /api/v1/admin/add-ons/:id                    — edit / activate / deactivate
//!   POST /api/v1/admin/add-ons/:id/assign             — attach an add-on to a workspace (test)
//!
//! No route here sends a text, places a call, charges a card or writes a live price. The simulate
//! arm is the only writer of usage rows, and every row it writes carries `simulated = true`.

use crate::config::Claims;
use crate::credit_pricing::{self, CreditPricing};
use crate::error::AppError;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::{Extension, Json};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

fn require_admin(claims: &Claims) -> Result<(), AppError> {
    if crate::auth::middleware::is_platform_admin(&claims.role) {
        Ok(())
    } else {
        Err(AppError::Forbidden(
            "Only an operator can see or edit credit pricing.".to_string(),
        ))
    }
}

/// `GET /api/v1/admin/credit-pricing[?tenant_id=<uuid>]`
pub async fn get_credit_pricing(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Query(q): Query<CreditPricingQuery>,
) -> Result<Json<Value>, AppError> {
    require_admin(&claims)?;
    let tenant_id = match q.tenant_id.as_deref() {
        Some(s) if !s.trim().is_empty() => Some(
            Uuid::parse_str(s.trim())
                .map_err(|_| AppError::BadRequest("tenant_id is not a uuid".to_string()))?,
        ),
        _ => None,
    };
    let view = credit_pricing::admin_view(&state.pool, tenant_id).await?;
    Ok(Json(view))
}

#[derive(Deserialize)]
pub struct CreditPricingQuery {
    pub tenant_id: Option<String>,
}

/// `PUT /api/v1/admin/credit-pricing` — body is the whole draft document.
pub async fn put_credit_pricing(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(doc): Json<CreditPricing>,
) -> Result<Json<Value>, AppError> {
    require_admin(&claims)?;
    let saved = credit_pricing::save(&state.pool, &doc).await?;
    Ok(Json(json!({
        "success": true,
        "draft": saved.draft,
        "costs": saved.costs,
        "packs": saved.packs,
        "overage": saved.overage,
        "caps": saved.caps,
    })))
}

#[derive(Deserialize)]
pub struct TenantPolicyBody {
    pub credit_policy_v2: Option<bool>,
    pub daily_credit_ceiling: Option<i64>,
    pub is_test_account: Option<bool>,
}

/// `PUT /api/v1/admin/credit-pricing/tenants/:id`
pub async fn put_tenant_policy(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path(id): Path<String>,
    Json(body): Json<TenantPolicyBody>,
) -> Result<Json<Value>, AppError> {
    require_admin(&claims)?;
    let tenant_id = Uuid::parse_str(id.trim())
        .map_err(|_| AppError::BadRequest("tenant id is not a uuid".to_string()))?;
    if let Some(c) = body.daily_credit_ceiling {
        if c < 0 {
            return Err(AppError::BadRequest(
                "daily_credit_ceiling cannot be negative".to_string(),
            ));
        }
    }
    let row = sqlx::query(
        "UPDATE tenants
            SET credit_policy_v2 = COALESCE($2, credit_policy_v2),
                daily_credit_ceiling = COALESCE($3, daily_credit_ceiling),
                is_test_account = COALESCE($4, is_test_account),
                updated_at = NOW()
          WHERE id = $1
          RETURNING id, credit_policy_v2, daily_credit_ceiling, is_test_account",
    )
    .bind(tenant_id)
    .bind(body.credit_policy_v2)
    .bind(body.daily_credit_ceiling.map(|v| v as i32))
    .bind(body.is_test_account)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::NotFound("workspace not found".to_string()))?;

    use sqlx::Row;
    Ok(Json(json!({
        "success": true,
        "tenant_id": row.get::<Uuid, _>("id"),
        "credit_policy_v2": row.get::<bool, _>("credit_policy_v2"),
        "daily_credit_ceiling": row.get::<i32, _>("daily_credit_ceiling"),
        "is_test_account": row.get::<bool, _>("is_test_account"),
    })))
}

#[derive(Deserialize)]
pub struct SimEvent {
    pub action: String,
    #[serde(default)]
    pub units: Option<i64>,
    /// TRUE for the basic missed-call text-back, the one action that may use the 100-credit buffer.
    #[serde(default)]
    pub text_back: bool,
    #[serde(default)]
    pub reference: Option<String>,
}

#[derive(Deserialize)]
pub struct SimulateBody {
    pub tenant_id: String,
    pub events: Vec<SimEvent>,
}

/// `POST /api/v1/admin/credit-pricing/simulate`
///
/// Runs usage events through the same meter a real action uses, with `simulated = true`. No text is
/// sent, no call is placed. Refuses a workspace that is not marked `is_test_account` — a pricing
/// test must never move a customer's balance.
pub async fn simulate_usage(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(body): Json<SimulateBody>,
) -> Result<Json<Value>, AppError> {
    require_admin(&claims)?;
    let tenant_id = Uuid::parse_str(body.tenant_id.trim())
        .map_err(|_| AppError::BadRequest("tenant_id is not a uuid".to_string()))?;
    if body.events.is_empty() {
        return Err(AppError::BadRequest("send at least one event".to_string()));
    }
    if body.events.len() > 200 {
        return Err(AppError::BadRequest(
            "at most 200 events per simulation".to_string(),
        ));
    }
    let st = credit_pricing::tenant_state(&state.pool, tenant_id).await?;
    if !st.is_test_account {
        return Err(AppError::BadRequest(
            "This workspace is not marked as a test account. Simulations only run on a test account."
                .to_string(),
        ));
    }
    if !st.policy_v2 {
        return Err(AppError::BadRequest(
            "The v2 credit policy is off for this workspace. Turn it on for the test account first."
                .to_string(),
        ));
    }

    let now = Utc::now();
    let mut outcomes: Vec<Value> = Vec::with_capacity(body.events.len());
    for ev in &body.events {
        let out = credit_pricing::charge_usage(
            &state.pool,
            tenant_id,
            ev.action.trim(),
            ev.units.unwrap_or(1),
            ev.text_back,
            true,
            ev.reference.as_deref(),
            now,
        )
        .await?;
        outcomes.push(serde_json::to_value(&out).map_err(|e| AppError::Internal(e.to_string()))?);
    }

    let after = credit_pricing::tenant_state(&state.pool, tenant_id).await?;
    Ok(Json(json!({
        "success": true,
        "simulated": true,
        "tenant_id": tenant_id,
        "outcomes": outcomes,
        "balance_before": st.balance,
        "balance_after": after.balance,
        "used_today": credit_pricing::daily_used(&state.pool, tenant_id, now.date_naive()).await.unwrap_or(0),
        "daily_ceiling": after.daily_ceiling,
    })))
}

/// `GET /api/v1/admin/add-ons`
pub async fn list_add_ons(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> Result<Json<Value>, AppError> {
    require_admin(&claims)?;
    let addons = credit_pricing::list_addons(&state.pool).await?;
    Ok(Json(json!({ "addons": addons })))
}

/// `POST /api/v1/admin/add-ons`
pub async fn create_add_on(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(input): Json<credit_pricing::AddonInput>,
) -> Result<Json<Value>, AppError> {
    require_admin(&claims)?;
    let id = credit_pricing::create_addon(&state.pool, &input).await?;
    Ok(Json(json!({ "success": true, "id": id })))
}

/// `PUT /api/v1/admin/add-ons/:id`
pub async fn update_add_on(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path(id): Path<String>,
    Json(input): Json<credit_pricing::AddonInput>,
) -> Result<Json<Value>, AppError> {
    require_admin(&claims)?;
    let addon_id = Uuid::parse_str(id.trim())
        .map_err(|_| AppError::BadRequest("add-on id is not a uuid".to_string()))?;
    credit_pricing::update_addon(&state.pool, addon_id, &input).await?;
    Ok(Json(json!({ "success": true, "id": addon_id })))
}

#[derive(Deserialize)]
pub struct AssignAddonBody {
    pub tenant_id: String,
    /// active | draft | test | cancelled — defaults to test (a test account).
    #[serde(default)]
    pub status: Option<String>,
}

/// `POST /api/v1/admin/add-ons/:id/assign`
pub async fn assign_add_on(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path(id): Path<String>,
    Json(body): Json<AssignAddonBody>,
) -> Result<Json<Value>, AppError> {
    require_admin(&claims)?;
    let addon_id = Uuid::parse_str(id.trim())
        .map_err(|_| AppError::BadRequest("add-on id is not a uuid".to_string()))?;
    let tenant_id = Uuid::parse_str(body.tenant_id.trim())
        .map_err(|_| AppError::BadRequest("tenant_id is not a uuid".to_string()))?;
    let status = body.status.as_deref().unwrap_or("test");
    // Only a test account may be given an add-on while the catalogue is draft: no customer's
    // entitlement changes before David's go.
    let st = credit_pricing::tenant_state(&state.pool, tenant_id).await?;
    if !st.is_test_account {
        return Err(AppError::BadRequest(
            "Add-ons are draft-only: they can only be attached to a test account right now."
                .to_string(),
        ));
    }
    credit_pricing::assign_addon(&state.pool, tenant_id, addon_id, status).await?;
    Ok(Json(json!({
        "success": true,
        "tenant_id": tenant_id,
        "addon_id": addon_id,
        "status": status,
    })))
}
