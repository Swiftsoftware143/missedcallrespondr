//! Super-admin override of a workspace's plan limits (kanban t_c311b10d, Duet 01MAWPQ4P1JKJ61N5W3M5JR0VY
//! note 174 §"Admin override").
//!
//! David's rule, verbatim in the note: "the super admin only (David) can lift any limit for a chosen
//! account: client cap, number of domains, credit caps and plan features. Every change goes in the
//! audit log with who, when and why. The account's billing screen shows that an override is on."
//!
//! Routes (nested at `/api/v1/admin/agency-overrides` — the `/api/v1/admin/*` prefix is already
//! closed to every workspace session by `auth::middleware::is_admin_surface`, and each handler
//! re-checks the role, because `admin` / `agency_admin` are NOT allowed here: only a
//! `super_admin` session may lift a limit):
//!
//!   GET  /api/v1/admin/agency-overrides?tenant_id=<uuid>   — the overrides in force + the audit trail
//!   PUT  /api/v1/admin/agency-overrides/:tenant_id         — set (or replace) the override; audited
//!   GET  /api/v1/admin/agency-overrides/audit?tenant_id=   — the audit rows only
//!
//! Nothing here charges anyone, changes a plan row or mints a processor object. An override row is
//! read by `crate::agency_plans::effective_limits`, which the client-cap gate and the screens share.

use crate::config::Claims;
use crate::error::AppError;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::routing::get as GET;
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

const SUPER_ADMIN_ONLY: &str = "Only the super admin may lift an account's plan limits.";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", GET(list_overrides))
        .route("/audit", GET(list_audit))
        .route("/:tenant_id", axum::routing::put(put_override))
}

fn require_super_admin(claims: &Claims) -> Result<(), AppError> {
    if claims.role == "super_admin" {
        Ok(())
    } else {
        Err(AppError::Forbidden(SUPER_ADMIN_ONLY.to_string()))
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct OverrideQuery {
    pub tenant_id: Option<String>,
}

fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, AppError> {
    Uuid::parse_str(raw.trim()).map_err(|_| AppError::BadRequest(format!("{field} is not a uuid")))
}

/// The override rows (optionally for one workspace).
pub async fn list_overrides(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Query(q): Query<OverrideQuery>,
) -> Result<Json<Value>, AppError> {
    require_super_admin(&claims)?;
    let tenant_filter = match q.tenant_id.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => Some(parse_uuid(s, "tenant_id")?),
        _ => None,
    };
    let rows = crate::db::service_scope(async {
        sqlx::query(
            "SELECT o.id, o.tenant_id, t.name AS tenant_name, o.client_cap, o.max_domains, \
                    o.monthly_credit_cap, o.daily_credit_ceiling, o.plan_features, o.reason, \
                    o.is_active, o.set_by_email, o.set_by_role, o.created_at, o.updated_at \
               FROM admin_overrides o JOIN tenants t ON t.id = o.tenant_id \
              WHERE ($1::uuid IS NULL OR o.tenant_id = $1) \
              ORDER BY o.updated_at DESC LIMIT 200",
        )
        .bind(tenant_filter)
        .fetch_all(&state.pool)
        .await
    })
    .await?;
    use sqlx::Row;
    let overrides: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<Uuid, _>("id").ok().map(|u| u.to_string()),
                "tenant_id": r.try_get::<Uuid, _>("tenant_id").ok().map(|u| u.to_string()),
                "tenant_name": r.try_get::<String, _>("tenant_name").unwrap_or_default(),
                "client_cap": r.try_get::<Option<i32>, _>("client_cap").ok().flatten(),
                "max_domains": r.try_get::<Option<i32>, _>("max_domains").ok().flatten(),
                "monthly_credit_cap": r.try_get::<Option<i32>, _>("monthly_credit_cap").ok().flatten(),
                "daily_credit_ceiling": r.try_get::<Option<i32>, _>("daily_credit_ceiling").ok().flatten(),
                "plan_features": r.try_get::<Option<Value>, _>("plan_features").ok().flatten(),
                "reason": r.try_get::<String, _>("reason").unwrap_or_default(),
                "is_active": r.try_get::<bool, _>("is_active").unwrap_or(false),
                "set_by_email": r.try_get::<Option<String>, _>("set_by_email").ok().flatten(),
                "set_by_role": r.try_get::<Option<String>, _>("set_by_role").ok().flatten(),
                "created_at": r.try_get::<chrono::DateTime<chrono::Utc>, _>("created_at").ok(),
                "updated_at": r.try_get::<chrono::DateTime<chrono::Utc>, _>("updated_at").ok(),
            })
        })
        .collect();
    Ok(Json(
        json!({"success": true, "overrides": overrides, "count": overrides.len()}),
    ))
}

/// The audit trail (newest first), optionally filtered to one workspace.
pub async fn list_audit(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Query(q): Query<OverrideQuery>,
) -> Result<Json<Value>, AppError> {
    require_super_admin(&claims)?;
    let tenant_filter = match q.tenant_id.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => Some(parse_uuid(s, "tenant_id")?),
        _ => None,
    };
    let rows = crate::db::service_scope(async {
        sqlx::query(
            "SELECT id, tenant_id, actor_email, actor_role, action, target_type, target_id, \
                    before, after, reason, created_at \
               FROM admin_audit_log \
              WHERE ($1::uuid IS NULL OR tenant_id = $1) \
              ORDER BY created_at DESC LIMIT 200",
        )
        .bind(tenant_filter)
        .fetch_all(&state.pool)
        .await
    })
    .await?;
    use sqlx::Row;
    let entries: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<Uuid, _>("id").ok().map(|u| u.to_string()),
                "tenant_id": r.try_get::<Option<Uuid>, _>("tenant_id").ok().flatten().map(|u| u.to_string()),
                "actor_email": r.try_get::<Option<String>, _>("actor_email").ok().flatten(),
                "actor_role": r.try_get::<Option<String>, _>("actor_role").ok().flatten(),
                "action": r.try_get::<String, _>("action").unwrap_or_default(),
                "target_type": r.try_get::<String, _>("target_type").unwrap_or_default(),
                "target_id": r.try_get::<Option<String>, _>("target_id").ok().flatten(),
                "before": r.try_get::<Option<Value>, _>("before").ok().flatten(),
                "after": r.try_get::<Option<Value>, _>("after").ok().flatten(),
                "reason": r.try_get::<Option<String>, _>("reason").ok().flatten(),
                "created_at": r.try_get::<chrono::DateTime<chrono::Utc>, _>("created_at").ok(),
            })
        })
        .collect();
    Ok(Json(
        json!({"success": true, "audit": entries, "count": entries.len()}),
    ))
}

#[derive(Debug, Deserialize)]
pub struct OverrideInput {
    pub client_cap: Option<i32>,
    pub max_domains: Option<i32>,
    pub monthly_credit_cap: Option<i32>,
    pub daily_credit_ceiling: Option<i32>,
    pub plan_features: Option<Value>,
    pub reason: Option<String>,
    /// Send `false` to clear the override (audited like any other change).
    #[serde(default)]
    pub is_active: Option<bool>,
}

/// `PUT /api/v1/admin/agency-overrides/:tenant_id` — lift (or change, or clear) one workspace's
/// limits. A reason is REQUIRED: the audit row is the point of the feature.
pub async fn put_override(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path(tenant_raw): Path<String>,
    Json(body): Json<OverrideInput>,
) -> Result<Json<Value>, AppError> {
    require_super_admin(&claims)?;
    let tenant_id = parse_uuid(&tenant_raw, "tenant_id")?;
    let reason = body
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::BadRequest(
                "A reason is required — the audit log records who, when and why.".to_string(),
            )
        })?
        .to_string();

    let tenant_exists: Option<String> = crate::db::service_scope(async {
        sqlx::query_scalar::<_, String>("SELECT name FROM tenants WHERE id = $1")
            .bind(tenant_id)
            .fetch_optional(&state.pool)
            .await
    })
    .await?;
    let Some(tenant_name) = tenant_exists else {
        return Err(AppError::NotFound("Tenant not found".to_string()));
    };

    let before =
        crate::db::service_scope(crate::agency_plans::active_override(&state.pool, tenant_id))
            .await?;

    let is_active = body.is_active.unwrap_or(true);

    let after = crate::db::service_scope(async {
        // One active override per workspace: deactivate the old row, insert the new one.
        sqlx::query(
            "UPDATE admin_overrides SET is_active = false, updated_at = now() \
              WHERE tenant_id = $1 AND is_active = true",
        )
        .bind(tenant_id)
        .execute(&state.pool)
        .await?;
        if !is_active {
            return Ok::<Option<Value>, sqlx::Error>(None);
        }
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO admin_overrides \
                 (tenant_id, client_cap, max_domains, monthly_credit_cap, daily_credit_ceiling, \
                  plan_features, reason, is_active, set_by, set_by_email, set_by_role) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,true,$8,$9,$10) RETURNING id",
        )
        .bind(tenant_id)
        .bind(body.client_cap)
        .bind(body.max_domains)
        .bind(body.monthly_credit_cap)
        .bind(body.daily_credit_ceiling)
        .bind(body.plan_features.as_ref())
        .bind(&reason)
        .bind(claims.sub)
        .bind(&claims.email)
        .bind(&claims.role)
        .fetch_one(&state.pool)
        .await?;
        Ok::<Option<Value>, sqlx::Error>(Some(json!({
            "id": id,
            "tenant_id": tenant_id,
            "tenant_name": tenant_name,
            "client_cap": body.client_cap,
            "max_domains": body.max_domains,
            "monthly_credit_cap": body.monthly_credit_cap,
            "daily_credit_ceiling": body.daily_credit_ceiling,
            "plan_features": body.plan_features,
            "reason": reason.clone(),
            "is_active": true,
            "set_by_email": claims.email.clone(),
            "set_by_role": claims.role.clone(),
        })))
    })
    .await?;

    let action = if is_active {
        if before.is_some() {
            "override.updated"
        } else {
            "override.created"
        }
    } else {
        "override.cleared"
    };
    crate::db::service_scope(crate::agency_plans::write_audit(
        &state.pool,
        Some(tenant_id),
        Some(claims.sub),
        Some(&claims.email),
        Some(&claims.role),
        action,
        "tenant",
        Some(&tenant_id.to_string()),
        before.as_ref(),
        after.as_ref(),
        Some(&reason),
    ))
    .await?;

    Ok(Json(json!({
        "success": true,
        "action": action,
        "override": after,
        "reason": reason,
    })))
}
