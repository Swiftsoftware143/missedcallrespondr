//! Spam Shield operator screen (admin console): see each tenant's Spam Shield state and
//! release / unrelease it for call screening.
//!
//! Routes (nested at `/api/v1/admin/spam-shield` — the `/api/v1/admin/*` prefix is already closed
//! to every workspace session by `auth::middleware::is_admin_surface`; the handlers also check the
//! platform-admin role):
//!
//!   GET  /api/v1/admin/spam-shield               — every tenant with its Spam Shield row
//!   PUT  /api/v1/admin/spam-shield/:tenant_id    — {operator_released?, mode?} (off|observe|live)
//!
//! The owner picks Off / Watch / On on their own Spam Shield screen; this screen is the operator's
//! release switch (it replaces touching `spam_shield_settings` in the database by hand).

use crate::config::Claims;
use crate::error::AppError;
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::routing::{get as GET, put};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", GET(list))
        .route("/:tenant_id", put(set))
}

fn require_admin(claims: &Claims) -> Result<(), AppError> {
    if matches!(claims.role.as_str(), "admin" | "super_admin") {
        Ok(())
    } else {
        Err(AppError::Forbidden(
            "Platform admin role required".to_string(),
        ))
    }
}

/// Every tenant with its Spam Shield state (rows that have never been touched read as
/// `operator_released: false, mode: "off"` — the shipped default).
pub async fn list(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> Result<Json<Value>, AppError> {
    require_admin(&claims)?;
    let pool = state.pool.clone();
    let rows = crate::db::service_scope(async {
        sqlx::query(
            "SELECT t.id::text AS tenant_id, t.name AS tenant_name, \
                    COALESCE(s.operator_released, false) AS operator_released, \
                    COALESCE(s.mode, 'off') AS mode, \
                    COALESCE(s.strictness, 'standard') AS strictness, \
                    to_char(s.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS updated_at, \
                    (SELECT count(*) FROM spam_shield_calls c WHERE c.tenant_id = t.id::text) AS calls, \
                    (SELECT count(*) FROM spam_shield_calls c WHERE c.tenant_id = t.id::text AND c.outcome = 'observed') AS observed \
               FROM tenants t \
               LEFT JOIN spam_shield_settings s ON s.tenant_id = t.id::text \
              ORDER BY t.name",
        )
        .fetch_all(&pool)
        .await
    })
    .await?;
    let tenants: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "tenant_id": r.get::<String, _>("tenant_id"),
                "tenant_name": r.get::<String, _>("tenant_name"),
                "operator_released": r.get::<bool, _>("operator_released"),
                "mode": r.get::<String, _>("mode"),
                "strictness": r.get::<String, _>("strictness"),
                "updated_at": r.get::<Option<String>, _>("updated_at"),
                "calls": r.get::<i64, _>("calls"),
                "observed": r.get::<i64, _>("observed"),
            })
        })
        .collect();
    Ok(Json(json!({ "tenants": tenants })))
}

#[derive(Debug, Deserialize)]
pub struct SetBody {
    pub operator_released: Option<bool>,
    pub mode: Option<String>,
}

/// Release (or unrelease) a tenant, and optionally set its mode. A tenant cannot be left in
/// `live` without being released — the owner screen would show On while nothing ran.
pub async fn set(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path(tenant_id): Path<String>,
    Json(body): Json<SetBody>,
) -> Result<Json<Value>, AppError> {
    require_admin(&claims)?;
    let tid = Uuid::parse_str(tenant_id.trim())
        .map_err(|_| AppError::BadRequest("tenant_id is not a uuid".to_string()))?;
    let mode = body
        .mode
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty());
    if let Some(m) = mode {
        if !matches!(m, "off" | "observe" | "live") {
            return Err(AppError::BadRequest(
                "mode must be off, observe or live".to_string(),
            ));
        }
    }
    if body.operator_released.is_none() && mode.is_none() {
        return Err(AppError::BadRequest(
            "nothing to change: send operator_released and/or mode".to_string(),
        ));
    }
    let tid_text = tid.to_string();
    let released = body.operator_released;
    let mode_owned = mode.map(str::to_string);
    let pool = state.pool.clone();
    let row: Option<(bool, String)> = crate::db::service_scope(async {
        let exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM tenants WHERE id = $1")
            .bind(tid)
            .fetch_optional(&pool)
            .await?;
        if exists.is_none() {
            return Ok::<_, sqlx::Error>(None);
        }
        let cur: Option<(bool, String)> = sqlx::query_as(
            "SELECT operator_released, mode FROM spam_shield_settings WHERE tenant_id = $1",
        )
        .bind(&tid_text)
        .fetch_optional(&pool)
        .await?;
        let (cur_released, cur_mode) = cur.unwrap_or((false, "off".to_string()));
        let next_released = released.unwrap_or(cur_released);
        let next_mode = mode_owned.clone().unwrap_or(cur_mode);
        if next_mode == "live" && !next_released {
            return Ok(Some((false, "NEEDS_RELEASE".to_string())));
        }
        sqlx::query(
            "INSERT INTO spam_shield_settings (tenant_id, operator_released, mode) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (tenant_id) DO UPDATE SET \
               operator_released = EXCLUDED.operator_released, \
               mode = EXCLUDED.mode, \
               updated_at = now()",
        )
        .bind(&tid_text)
        .bind(next_released)
        .bind(&next_mode)
        .execute(&pool)
        .await?;
        Ok(Some((next_released, next_mode)))
    })
    .await?;
    match row {
        None => Err(AppError::NotFound("Tenant not found".to_string())),
        Some((_, ref m)) if m == "NEEDS_RELEASE" => Err(AppError::Conflict(
            "Release the tenant (operator_released = true) before setting mode to live."
                .to_string(),
        )),
        Some((r, m)) => Ok(Json(json!({
            "tenant_id": tid_text,
            "operator_released": r,
            "mode": m,
        }))),
    }
}
