//! The missed-call ROI calculator (kanban t_8f1d000a).
//!
//! "You missed N calls at an average job value of X — that is Y a month." Every number is read
//! from the workspace's OWN data, never a static page:
//!   * `missed_calls`  — `inbound_calls` rows with `disposition = 'missed'` inside the window;
//!   * `average_job_value` — the mean `value` of the workspace's WON deals, else its open deals,
//!     else 0 (with `has_deals: false` so the console can say "no deals yet");
//!   * `monthly_value_at_risk` — `missed_calls × average_job_value` for the window (default 30 days,
//!     i.e. "a month").
//!
//! Four doors: console (the ROI screen), API with a customer key (this route sits under `/api/v1`),
//! MCP tool (`missedcall_roi_calculator`), inline guide (`roi` key in `appGuidePages`).

use axum::{
    extract::{Extension, Query, State},
    Json,
};
use rust_decimal::prelude::ToPrimitive;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::config::Claims;
use crate::error::{ApiResult, AppError};
use crate::state::AppState;

#[derive(Deserialize)]
pub struct RoiQuery {
    pub period_days: Option<i64>,
}

pub async fn calculator(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Query(q): Query<RoiQuery>,
) -> ApiResult<Json<Value>> {
    Ok(Json(compute(&state.pool, claims.aid, q.period_days).await?))
}

/// The workspace's own ROI numbers. Shared by the axum route (console + customer key) and the MCP
/// `roi_calculator` tool so the two doors can never drift.
pub(crate) async fn compute(
    pool: &PgPool,
    tenant_id: Uuid,
    period_days: Option<i64>,
) -> Result<Value, AppError> {
    let days = period_days.unwrap_or(30).clamp(1, 365);
    let cutoff = chrono::Utc::now() - chrono::Duration::days(days);

    let missed_calls: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM inbound_calls WHERE tenant_id = $1 AND disposition = 'missed' AND call_time >= $2",
    )
    .bind(tenant_id)
    .bind(cutoff.naive_utc())
    .fetch_one(pool)
    .await?;

    let avg_won: Option<rust_decimal::Decimal> =
        sqlx::query_scalar("SELECT AVG(value) FROM deals WHERE tenant_id = $1 AND is_won = true")
            .bind(tenant_id)
            .fetch_one(pool)
            .await?;

    let avg_all: Option<rust_decimal::Decimal> =
        sqlx::query_scalar("SELECT AVG(value) FROM deals WHERE tenant_id = $1")
            .bind(tenant_id)
            .fetch_one(pool)
            .await?;

    let deal_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM deals WHERE tenant_id = $1")
        .bind(tenant_id)
        .fetch_one(pool)
        .await?;

    let avg = avg_won.or(avg_all).unwrap_or(rust_decimal::Decimal::ZERO);
    let average_job_value = avg.round_dp(2).to_f64().unwrap_or(0.0);
    let monthly_value_at_risk = (average_job_value * missed_calls as f64 * 100.0).round() / 100.0;
    let annual_value_at_risk = (monthly_value_at_risk * 12.0 * 100.0).round() / 100.0;

    Ok(json!({
        "period_days": days,
        "missed_calls": missed_calls,
        "average_job_value": average_job_value,
        "has_deals": deal_count > 0,
        "deal_count": deal_count,
        "monthly_value_at_risk": monthly_value_at_risk,
        "annual_value_at_risk": annual_value_at_risk,
        "formula": "missed_calls x average_job_value = monthly_value_at_risk",
    }))
}
