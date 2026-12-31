//! Owner-facing REST routes. The host puts a `ShieldUser` extension on every request;
//! the tenant always comes from the login, never from the URL or the body.

use crate::engine::Engine;
use crate::store::Settings;
use crate::{copy, phone};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Extension, Json, Router,
};
use chrono::{DateTime, NaiveDate, Utc};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct ShieldUser {
    pub tenant_id: String,
    pub can_edit: bool,
}

pub enum ApiError {
    Bad(&'static str),
    Forbidden,
    NotFound,
    Conflict(&'static str),
    Internal(anyhow::Error),
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        Self::Internal(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (code, msg) = match self {
            Self::Bad(m) => (StatusCode::BAD_REQUEST, m),
            Self::Forbidden => (
                StatusCode::FORBIDDEN,
                "You don't have permission to change this.",
            ),
            Self::NotFound => (StatusCode::NOT_FOUND, "Not found."),
            Self::Conflict(m) => (StatusCode::CONFLICT, m),
            Self::Internal(e) => {
                tracing::error!(error = %e, "spam shield api error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something went wrong. Please try again.",
                )
            }
        };
        (code, Json(json!({ "error": msg }))).into_response()
    }
}

type Api<T = Json<serde_json::Value>> = Result<T, ApiError>;
type Ctx = State<Arc<Engine>>;
type User = Extension<ShieldUser>;

pub fn router(engine: Arc<Engine>) -> Router {
    Router::new()
        .route(
            "/api/v1/spam-shield/settings",
            get(get_settings).put(put_settings),
        )
        .route("/api/v1/spam-shield/calls", get(calls))
        .route("/api/v1/spam-shield/calls/:id/feedback", post(feedback))
        .route("/api/v1/spam-shield/numbers", get(numbers).post(add_number))
        .route("/api/v1/spam-shield/numbers/:id", delete(remove_number))
        .route("/api/v1/spam-shield/report", get(report))
        .with_state(engine)
}

fn editor(u: &ShieldUser) -> Result<(), ApiError> {
    u.can_edit.then_some(()).ok_or(ApiError::Forbidden)
}

async fn get_settings(State(e): Ctx, Extension(u): User) -> Api {
    let s = e.store.settings(&u.tenant_id).await?;
    let h = e
        .store
        .caller_history(&u.tenant_id, None, &s.timezone)
        .await?;
    Ok(Json(json!({
        "settings": s,
        "minutes_used": (h.month_seconds + 59) / 60,
        "greeting_preview": copy::opening("your business", s.greeting.as_deref()),
        "can_edit": u.can_edit,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsPatch {
    mode: Option<String>,
    strictness: Option<String>,
    greeting: Option<String>,
    owner_ring_secs: Option<i32>,
    monthly_minute_cap: Option<i32>,
    timezone: Option<String>,
    emergency_words: Option<Vec<String>>,
    trusted_words: Option<Vec<String>>,
    transcript_days: Option<i32>,
}

async fn put_settings(State(e): Ctx, Extension(u): User, Json(p): Json<SettingsPatch>) -> Api {
    editor(&u)?;
    let mut s = e.store.settings(&u.tenant_id).await?;
    if let Some(m) = p.mode {
        if !matches!(m.as_str(), "off" | "observe" | "live") {
            return Err(ApiError::Bad("Mode must be off, observe or live."));
        }
        if m != "off" && !s.operator_released {
            return Err(ApiError::Conflict(
                "Spam Shield isn't switched on for your account yet.",
            ));
        }
        s.mode = m;
    }
    if let Some(v) = p.strictness {
        if crate::policy::Strictness::parse(&v).is_none() {
            return Err(ApiError::Bad(
                "Strictness must be gentle, standard or strict.",
            ));
        }
        s.strictness = v;
    }
    if let Some(g) = p.greeting {
        let g = g.trim();
        if g.chars().count() > 300 {
            return Err(ApiError::Bad(
                "Please keep the greeting under 300 characters.",
            ));
        }
        s.greeting = (!g.is_empty()).then(|| g.to_string());
    }
    if let Some(v) = p.timezone {
        if !e.store.valid_timezone(&v).await? {
            return Err(ApiError::Bad("Unknown time zone."));
        }
        s.timezone = v;
    }
    set_range(&mut s.owner_ring_secs, p.owner_ring_secs, 10, 40)?;
    set_range(&mut s.monthly_minute_cap, p.monthly_minute_cap, 0, 100_000)?;
    set_range(&mut s.transcript_days, p.transcript_days, 1, 365)?;
    set_words(&mut s.emergency_words, p.emergency_words)?;
    set_words(&mut s.trusted_words, p.trusted_words)?;
    e.store.save_settings(&u.tenant_id, &s).await?;
    saved(&s)
}

fn saved(s: &Settings) -> Api {
    Ok(Json(json!({ "settings": s })))
}

fn set_range(slot: &mut i32, v: Option<i32>, min: i32, max: i32) -> Result<(), ApiError> {
    if let Some(v) = v {
        if !(min..=max).contains(&v) {
            return Err(ApiError::Bad("That number is out of range."));
        }
        *slot = v;
    }
    Ok(())
}

fn set_words(slot: &mut Vec<String>, v: Option<Vec<String>>) -> Result<(), ApiError> {
    if let Some(v) = v {
        let v: Vec<String> = v
            .iter()
            .map(|w| w.trim().to_lowercase())
            .filter(|w| !w.is_empty())
            .collect();
        // A one- or two-letter "emergency word" would match nearly every call.
        if v.len() > 50 || v.iter().any(|w| !(3..=60).contains(&w.chars().count())) {
            return Err(ApiError::Bad(
                "Use up to 50 words or phrases, 3 to 60 letters each.",
            ));
        }
        *slot = v;
    }
    Ok(())
}

#[derive(Deserialize)]
struct CallsQuery {
    show: Option<String>,
    before: Option<DateTime<Utc>>,
}

async fn calls(State(e): Ctx, Extension(u): User, Query(q): Query<CallsQuery>) -> Api {
    let v = e
        .store
        .calls(&u.tenant_id, q.show.as_deref(), q.before)
        .await?;
    Ok(Json(json!({ "calls": v })))
}

#[derive(Deserialize)]
struct Tap {
    verdict: String,
}

async fn feedback(
    State(e): Ctx,
    Extension(u): User,
    Path(id): Path<Uuid>,
    Json(t): Json<Tap>,
) -> Api {
    editor(&u)?;
    let spam = match t.verdict.as_str() {
        "spam" => true,
        "real" => false,
        _ => return Err(ApiError::Bad("Verdict must be spam or real.")),
    };
    if !e.store.feedback(&u.tenant_id, id, spam).await? {
        return Err(ApiError::NotFound);
    }
    Ok(Json(json!({ "ok": true })))
}

async fn numbers(State(e): Ctx, Extension(u): User) -> Api {
    Ok(Json(
        json!({ "numbers": e.store.numbers(&u.tenant_id).await? }),
    ))
}

#[derive(Deserialize)]
struct NewNumber {
    number: String,
    list: String,
    label: Option<String>,
}

async fn add_number(State(e): Ctx, Extension(u): User, Json(n): Json<NewNumber>) -> Api {
    editor(&u)?;
    let number =
        phone::e164(&n.number).ok_or(ApiError::Bad("That doesn't look like a phone number."))?;
    let allow = match n.list.as_str() {
        "allow" => true,
        "block" => false,
        _ => return Err(ApiError::Bad("List must be allow or block.")),
    };
    let label = n
        .label
        .as_deref()
        .and_then(|l| crate::classify::clean(l, 80));
    e.store
        .put_number(&u.tenant_id, &number, allow, label.as_deref())
        .await?;
    Ok(Json(json!({ "ok": true, "number": number })))
}

async fn remove_number(State(e): Ctx, Extension(u): User, Path(id): Path<Uuid>) -> Api {
    editor(&u)?;
    if !e.store.delete_number(&u.tenant_id, id).await? {
        return Err(ApiError::NotFound);
    }
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct MonthQuery {
    /// "2027-01"
    month: Option<String>,
}

async fn report(State(e): Ctx, Extension(u): User, Query(q): Query<MonthQuery>) -> Api {
    let month = q
        .month
        .unwrap_or_else(|| Utc::now().format("%Y-%m").to_string());
    let first = NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d")
        .map_err(|_| ApiError::Bad("Month must look like 2027-01."))?;
    let s = e.store.settings(&u.tenant_id).await?;
    let r = e.store.report(&u.tenant_id, first, &s.timezone).await?;
    Ok(Json(json!({
        "month": month,
        "summary": copy::report_line(r.spam_blocked, r.real_passed + r.known_passed, r.missed_recovered),
        "counts": r,
    })))
}
