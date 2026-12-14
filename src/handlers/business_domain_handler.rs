//! `business_domain_handler` — the account settings door for the BUSINESS DOMAIN (David, 2026-12-14).
//!
//! Routes (both authenticated; the workspace comes from the token's `aid` claim):
//!
//! * `GET /api/v1/settings/business-domain` — the caller's own workspace domain, `""` when unset.
//! * `PUT /api/v1/settings/business-domain` — `{ "business_domain": "acme.com" }` (a full URL is
//!   accepted too). Normalised by the ONE normaliser (`crate::business_domain::normalise_domain`)
//!   so the store matches the FunnelSwift tag door and the wizard answer. A value that is not a
//!   hostname answers 422 and writes nothing. An empty string clears the field.
//!
//! This is the "add it later" door: the tag may not send a domain, the wizard question is optional,
//! so the owner can fill it at any time from the Profile screen's **Business domain** card.

use axum::{extract::Extension, extract::State, Json};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::config::Claims;
use crate::error::AppError;
use crate::state::AppState;

/// Read the workspace's stored business domain (`""` when never set).
async fn stored_domain(state: &AppState, tenant: Uuid) -> Result<String, AppError> {
    let domain: Option<String> =
        sqlx::query_scalar("SELECT business_domain FROM tenants WHERE id = $1")
            .bind(tenant)
            .fetch_optional(&state.pool)
            .await?;
    Ok(domain.unwrap_or_default())
}

/// `GET /api/v1/settings/business-domain`
pub async fn get_business_domain(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let business_domain = stored_domain(&state, claims.aid).await?;
    Ok(Json(json!({
        "business_domain": business_domain,
        "is_set": crate::business_domain::is_set(&business_domain),
    })))
}

/// `PUT /api/v1/settings/business-domain`
pub async fn put_business_domain(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let raw = body
        .get("business_domain")
        .and_then(Value::as_str)
        .map(str::trim)
        .ok_or_else(|| {
            AppError::Unprocessable(
                "business_domain: send the business domain as a string (\"\" to clear it)".into(),
            )
        })?;

    let normalised: String = if raw.is_empty() {
        String::new()
    } else {
        crate::business_domain::normalise_domain(raw).ok_or_else(|| {
            AppError::Unprocessable(
                "business_domain: enter a business website address, for example yourbusiness.com"
                    .into(),
            )
        })?
    };

    sqlx::query("UPDATE tenants SET business_domain = $1, updated_at = NOW() WHERE id = $2")
        .bind(&normalised)
        .bind(claims.aid)
        .execute(&state.pool)
        .await?;

    Ok(Json(json!({
        "business_domain": normalised,
        "is_set": crate::business_domain::is_set(&normalised),
        "saved": true,
    })))
}
