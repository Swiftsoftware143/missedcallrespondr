//! The pre-sales DEMO LINE routes (Claude design df365616, David approved 2027-01-01 via Muse
//! seq 12645). See `crate::demo_line` for the rules and the caps.
//!
//! Routes:
//!   GET  /demo/:vertical                        — the on-screen demo page (404 while the switch is off)
//!   GET  /api/v1/public/demo/line               — the page's config (enabled / number / caps / templates)
//!   POST /api/v1/public/demo/call               — start a demo call (caps enforced, row recorded)
//!   POST /api/v1/public/demo/call/:id/miss      — the ring ends in a miss; returns the ON-SCREEN text
//!   GET  /api/v1/admin/demo-line                — admin console: the switch and its settings
//!   PUT  /api/v1/admin/demo-line                — admin console: save them
//!
//! NOTHING IS SENT. A demo call records `sms_sent = false` and the text-back is returned as JSON
//! for the page to draw — pre-10DLC (no A2P registration) the demo must not touch a carrier.
//! NOTHING IS SOLD. No route here creates a checkout, a plan request, a ticket or a price row.

use crate::demo_line::{self, Caps, DemoSettings};
use crate::error::{ApiResult, AppError};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Seconds the page keeps the simulated phone RINGING before the miss. Fixed (the demo is a
/// screen-share, not a real call): 3 seconds.
const RING_SECONDS: i64 = 3;

/// A friendly demo business name per vertical, so the on-screen text reads like a real text-back.
fn demo_business(vertical: &str) -> &'static str {
    // The library templates already carry the trade word after {business} in two verticals
    // ("this is {business} Plumbing", "This is {business} Junk Removal"), so the demo name must
    // NOT repeat it.
    match vertical {
        "plumbers" => "Rivera & Sons",
        "handyman" => "Cornerstone Home Repair",
        "junk" => "ClearOut",
        _ => "Demo business",
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn not_found_page() -> Response {
    let html = "<!doctype html><meta charset=\"utf-8\"><meta name=\"robots\" content=\"noindex\">\
                <title>Not found</title><body style=\"font-family:system-ui;padding:48px;\">\
                <h1>404</h1><p>This page is not available.</p></body>";
    (StatusCode::NOT_FOUND, Html(html.to_string())).into_response()
}

/// GET /demo/:vertical — the demo page, served only while the admin switch is ON.
pub async fn demo_page(State(state): State<AppState>, Path(vertical): Path<String>) -> Response {
    crate::db::service_scope(demo_page_inner(state, vertical)).await
}

async fn demo_page_inner(state: AppState, vertical: String) -> Response {
    let Some((slug, title, prefix)) = demo_line::vertical(&vertical) else {
        return not_found_page();
    };
    let settings = demo_line::load(&state.pool).await;
    if !settings.enabled {
        // The switch ships OFF and the page is private until the admin turns it on.
        return not_found_page();
    }
    let templates = demo_line::templates_for(&state.pool, prefix).await;
    let plans = demo_line::diy_plans(&state.pool).await;

    let tabs = demo_line::VERTICALS
        .iter()
        .map(|(s, t, _)| {
            format!(
                "<a href=\"/demo/{s}\" class=\"{}\">{t}</a>",
                if *s == slug { "on" } else { "" }
            )
        })
        .collect::<Vec<_>>()
        .join("");

    let picks = if templates.is_empty() {
        "<div class=\"muted\">No text-back template is loaded for this vertical yet.</div>"
            .to_string()
    } else {
        templates
            .iter()
            .enumerate()
            .map(|(i, t)| {
                format!(
                    "<label><input type=\"radio\" name=\"tpl\" value=\"{}\"{}><span><b>{}</b><br>{}</span></label>",
                    html_escape(&t.id),
                    if i == 0 { " checked" } else { "" },
                    html_escape(&t.name),
                    html_escape(&demo_line::fill_tokens(&t.text, demo_business(slug), "there"))
                )
            })
            .collect::<Vec<_>>()
            .join("")
    };

    let plan_options = plans
        .iter()
        .map(|(name, price)| {
            format!(
                "<option value=\"{}\">{} — ${} a month</option>",
                html_escape(price.trim_end_matches(".00")),
                html_escape(name),
                html_escape(price.trim_end_matches(".00"))
            )
        })
        .collect::<Vec<_>>()
        .join("");

    let demo_number = if settings.demo_number.trim().is_empty() {
        "Not set yet".to_string()
    } else {
        html_escape(settings.demo_number.trim())
    };

    let config = json!({
        "vertical": slug,
        "demo_number": settings.demo_number.trim(),
        "caps": {
            "seconds": settings.caps.seconds,
            "per_day": settings.caps.per_day,
            "window_days": settings.caps.window_days
        }
    });
    // Escaped for embedding inside a <script> block.
    let config_json = serde_json::to_string(&config)
        .unwrap_or_else(|_| "{}".to_string())
        .replace('<', "\\u003c");

    let page = include_str!("demo_page.html")
        .replace("__VTITLE__", title)
        .replace("__TABS__", &tabs)
        .replace("__DEMO_NUMBER__", &demo_number)
        .replace("__TEMPLATE_PICKS__", &picks)
        .replace("__PLAN_OPTIONS__", &plan_options)
        .replace("__CAPS_SECONDS__", &settings.caps.seconds.to_string())
        .replace("__CAPS_PER_DAY__", &settings.caps.per_day.to_string())
        .replace("__CAPS_WINDOW__", &settings.caps.window_days.to_string())
        .replace("__MANAGED_MONTHLY__", &settings.managed.monthly.to_string())
        .replace("__MANAGED_SETUP__", &settings.managed.setup.to_string())
        .replace(
            "__MANAGED_INCLUSIONS__",
            &demo_line::inclusions_line(&settings.managed),
        )
        .replace("__MANAGED_PACK__", &demo_line::pack_line(&settings.managed))
        .replace(
            "__MANAGED_OFFER__",
            &demo_line::offer_line(&settings.managed),
        )
        .replace("__CONFIG_JSON__", &config_json);

    (StatusCode::OK, Html(page)).into_response()
}

#[derive(Deserialize)]
pub struct VerticalQuery {
    pub vertical: Option<String>,
}

/// GET /api/v1/public/demo/line?vertical=plumbers — the demo page's own config read.
/// Answers `{"enabled": false}` while the switch is OFF and leaks nothing else.
pub async fn public_demo_line(
    State(state): State<AppState>,
    Query(q): Query<VerticalQuery>,
) -> ApiResult<Json<Value>> {
    let settings = demo_line::load(&state.pool).await;
    if !settings.enabled {
        return Ok(Json(json!({ "enabled": false })));
    }
    let slug = q.vertical.unwrap_or_else(|| "plumbers".to_string());
    let Some((slug, title, prefix)) = demo_line::vertical(&slug) else {
        return Err(AppError::NotFound("Unknown demo vertical.".to_string()));
    };
    let templates = crate::db::service_scope(demo_line::templates_for(&state.pool, prefix)).await;
    let plans = demo_line::diy_plans(&state.pool).await;
    Ok(Json(json!({
        "enabled": true,
        "vertical": slug,
        "title": title,
        "demo_number": settings.demo_number,
        "caps": settings.caps,
        "managed": settings.managed,
        "templates": templates,
        "diy_plans": plans,
        "sms": false,
        "purchase": false,
    })))
}

#[derive(Deserialize)]
pub struct StartCallBody {
    pub vertical: String,
    pub last4: String,
    pub template_id: Option<String>,
}

/// A stable, non-reversible key for the caps: sha256 of the visitor's address + last 4 digits.
fn visitor_key(headers: &HeaderMap, last4: &str) -> String {
    let ip = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            headers
                .get("x-real-ip")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.trim().to_string())
        })
        .unwrap_or_else(|| "unknown".to_string());
    let mut h = Sha256::new();
    h.update(b"demo-line|");
    h.update(ip.as_bytes());
    h.update(b"|");
    h.update(last4.as_bytes());
    hex::encode(h.finalize())
}

/// POST /api/v1/public/demo/call — start a simulated demo call.
/// Enforces the switch and the caps (3 a day, 30-day window) and records ONE `demo_line_calls`
/// row with `sms_sent = false`. No carrier is contacted.
pub async fn start_demo_call(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<StartCallBody>,
) -> ApiResult<Json<Value>> {
    let settings = demo_line::load(&state.pool).await;
    if !settings.enabled {
        return Err(AppError::Forbidden(
            "The demo line is not switched on.".to_string(),
        ));
    }
    let Some((slug, _title, prefix)) = demo_line::vertical(&body.vertical) else {
        return Err(AppError::BadRequest("Unknown demo vertical.".to_string()));
    };
    let last4: String = body.last4.chars().filter(|c| c.is_ascii_digit()).collect();
    if last4.chars().count() != 4 {
        return Err(AppError::BadRequest(
            "Enter the last 4 digits of your phone.".to_string(),
        ));
    }

    let key = visitor_key(&headers, &last4);
    let caps: Caps = settings.caps.clone();
    let decision = crate::db::service_scope(demo_line::check_caps(&state.pool, &key, &caps)).await;
    if !decision.allowed {
        return Err(AppError::Forbidden(decision.reason));
    }

    // Only a template that really is one of this vertical's templates is recorded.
    let templates = crate::db::service_scope(demo_line::templates_for(&state.pool, prefix)).await;
    let chosen = body
        .template_id
        .as_deref()
        .and_then(|id| templates.iter().find(|t| t.id == id))
        .or_else(|| templates.first())
        .map(|t| t.id.clone());

    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO demo_line_calls
            (id, vertical, caller_last4, visitor_key, demo_number, status, template_id, sms_sent)
         VALUES ($1, $2, $3, $4, $5, 'ringing', $6, false)",
    )
    .bind(id)
    .bind(slug)
    .bind(&last4)
    .bind(&key)
    .bind(settings.demo_number.trim())
    .bind(&chosen)
    .execute(&state.pool)
    .await
    .map_err(|e| AppError::Internal(format!("demo call not recorded: {e}")))?;

    Ok(Json(json!({
        "id": id,
        "vertical": slug,
        "ring_seconds": RING_SECONDS,
        "max_seconds": caps.seconds,
        "remaining_today": decision.remaining_today.saturating_sub(1),
        "sms": false,
    })))
}

#[derive(Deserialize)]
pub struct MissBody {
    pub template_id: Option<String>,
}

/// POST /api/v1/public/demo/call/:id/miss — the ring ends unanswered. Records the miss and
/// returns the TEXT-BACK as JSON for the page to draw on screen. No SMS is sent.
pub async fn miss_demo_call(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<MissBody>,
) -> ApiResult<Json<Value>> {
    let settings = demo_line::load(&state.pool).await;
    if !settings.enabled {
        return Err(AppError::Forbidden(
            "The demo line is not switched on.".to_string(),
        ));
    }
    let Ok(id) = Uuid::parse_str(&id) else {
        return Err(AppError::NotFound("Unknown demo call.".to_string()));
    };
    let row: Option<(String, Option<String>, String)> =
        sqlx::query_as("SELECT vertical, template_id, status FROM demo_line_calls WHERE id = $1")
            .bind(id)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| AppError::Internal(format!("demo call lookup failed: {e}")))?;
    let Some((vertical, stored_tpl, status)) = row else {
        return Err(AppError::NotFound("Unknown demo call.".to_string()));
    };
    if status == "missed" {
        return Err(AppError::Conflict(
            "This demo call already ended.".to_string(),
        ));
    }
    let Some((slug, _title, prefix)) = demo_line::vertical(&vertical) else {
        return Err(AppError::Internal("Unknown demo vertical.".to_string()));
    };

    let templates = crate::db::service_scope(demo_line::templates_for(&state.pool, prefix)).await;
    let chosen = body
        .template_id
        .as_deref()
        .and_then(|want| templates.iter().find(|t| t.id == want))
        .or_else(|| {
            stored_tpl
                .as_deref()
                .and_then(|t| templates.iter().find(|x| x.id == t))
        })
        .or_else(|| templates.first());

    let elapsed: i64 = sqlx::query_scalar(
        "SELECT GREATEST(1, LEAST(EXTRACT(EPOCH FROM (NOW() - started_at))::bigint, $2))
           FROM demo_line_calls WHERE id = $1",
    )
    .bind(id)
    .bind(settings.caps.seconds)
    .fetch_one(&state.pool)
    .await
    .unwrap_or(RING_SECONDS);

    sqlx::query(
        "UPDATE demo_line_calls
            SET status = 'missed', missed_at = NOW(), seconds = $2,
                template_id = COALESCE($3, template_id), sms_sent = false, updated_at = NOW()
          WHERE id = $1",
    )
    .bind(id)
    .bind(elapsed)
    .bind(chosen.map(|t| t.id.clone()))
    .execute(&state.pool)
    .await
    .map_err(|e| AppError::Internal(format!("demo call not updated: {e}")))?;

    let (template_name, text) = match chosen {
        Some(t) => (
            t.name.clone(),
            demo_line::fill_tokens(&t.text, demo_business(slug), "there"),
        ),
        None => (
            "Text-back".to_string(),
            format!(
                "Hi there, sorry we missed your call! This is {}.",
                demo_business(slug)
            ),
        ),
    };

    Ok(Json(json!({
        "id": id,
        "status": "missed",
        "seconds": elapsed,
        "template_name": template_name,
        "text": text,
        "on_screen_only": true,
        "sms_sent": false,
    })))
}

/// GET /api/v1/admin/demo-line — the admin console's Demo Line screen.
pub async fn get_demo_line(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let settings = demo_line::load(&state.pool).await;
    let calls_today: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM demo_line_calls WHERE created_at > NOW() - interval '1 day'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);
    let calls_total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM demo_line_calls")
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0);
    let sms_sent: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM demo_line_calls WHERE sms_sent")
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0);
    Ok(Json(json!({
        "enabled": settings.enabled,
        "demo_number": settings.demo_number,
        "caps": settings.caps,
        "managed": settings.managed,
        "calls_today": calls_today,
        "calls_total": calls_total,
        "sms_sent_total": sms_sent,
        "verticals": demo_line::VERTICALS.iter().map(|(s, t, _)| json!({"slug": s, "title": t})).collect::<Vec<_>>(),
        "page_paths": demo_line::VERTICALS.iter().map(|(s, _, _)| format!("/demo/{s}")).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
pub struct PutDemoLineBody {
    pub enabled: Option<bool>,
    pub demo_number: Option<String>,
    pub caps: Option<CapsBody>,
    pub managed: Option<ManagedBody>,
}

#[derive(Deserialize)]
pub struct CapsBody {
    pub seconds: Option<i64>,
    pub per_day: Option<i64>,
    pub window_days: Option<i64>,
}

#[derive(Deserialize)]
pub struct ManagedBody {
    pub monthly: Option<i64>,
    pub setup: Option<i64>,
    pub texts: Option<i64>,
    pub minutes: Option<i64>,
    pub numbers: Option<i64>,
    pub pack_enabled: Option<bool>,
    pub pack_texts: Option<i64>,
    pub pack_minutes: Option<i64>,
    pub pack_price: Option<i64>,
    pub offer_enabled: Option<bool>,
    pub offer_amount: Option<i64>,
    pub offer_first_n: Option<i64>,
    pub offer_days: Option<i64>,
}

/// PUT /api/v1/admin/demo-line — save the switch, the ONE demo number, the caps and the managed
/// price shown in the calculator. Admin only (the `/api/v1/admin/` platform-admin gate).
pub async fn put_demo_line(
    State(state): State<AppState>,
    Json(body): Json<PutDemoLineBody>,
) -> ApiResult<Json<Value>> {
    let current = demo_line::load(&state.pool).await;
    let mut next = DemoSettings {
        enabled: body.enabled.unwrap_or(current.enabled),
        demo_number: body.demo_number.unwrap_or(current.demo_number),
        caps: current.caps.clone(),
        managed: current.managed.clone(),
    };
    if let Some(c) = body.caps {
        if let Some(v) = c.seconds {
            next.caps.seconds = v;
        }
        if let Some(v) = c.per_day {
            next.caps.per_day = v;
        }
        if let Some(v) = c.window_days {
            next.caps.window_days = v;
        }
    }
    if let Some(m) = body.managed {
        if let Some(v) = m.monthly {
            next.managed.monthly = v;
        }
        if let Some(v) = m.setup {
            next.managed.setup = v;
        }
        if let Some(v) = m.texts {
            next.managed.texts = v;
        }
        if let Some(v) = m.minutes {
            next.managed.minutes = v;
        }
        if let Some(v) = m.numbers {
            next.managed.numbers = v;
        }
        if let Some(v) = m.pack_enabled {
            next.managed.pack.enabled = v;
        }
        if let Some(v) = m.pack_texts {
            next.managed.pack.texts = v;
        }
        if let Some(v) = m.pack_minutes {
            next.managed.pack.minutes = v;
        }
        if let Some(v) = m.pack_price {
            next.managed.pack.price = v;
        }
        if let Some(v) = m.offer_enabled {
            next.managed.offer_enabled = v;
        }
        if let Some(v) = m.offer_amount {
            next.managed.offer_amount = v;
        }
        if let Some(v) = m.offer_first_n {
            next.managed.offer_first_n = v;
        }
        if let Some(v) = m.offer_days {
            next.managed.offer_days = v;
        }
    }
    let saved = demo_line::save(&state.pool, &next)
        .await
        .map_err(AppError::BadRequest)?;
    Ok(Json(json!({
        "success": true,
        "enabled": saved.enabled,
        "demo_number": saved.demo_number,
        "caps": saved.caps,
        "managed": saved.managed,
    })))
}

#[cfg(test)]
mod tests {
    /// David's two-sides ruling (Muse seq 12646): the pricing copy names each side and never
    /// blurs them. SaaS DIY = no setup fee, no offer slot. Managed = SwiftImpact Solutions,
    /// one-time setup + monthly, and the setup offer sits on the managed side ONLY.
    const PAGE: &str = include_str!("demo_page.html");

    #[test]
    fn pricing_copy_keeps_the_two_sides_separate() {
        assert!(PAGE.contains("SaaS — do it yourself"));
        assert!(PAGE.contains("<b>no setup fee</b>"));
        assert!(PAGE.contains("Managed by SwiftImpact Solutions"));
        assert!(PAGE.contains("<b>$__MANAGED_SETUP__ one-time setup</b>"));
        assert!(
            !PAGE.contains("Swift Impact"),
            "the customer-facing name is the full one-word SwiftImpact Solutions"
        );
        assert_eq!(PAGE.matches("__MANAGED_OFFER__").count(), 1);
        let diy_at = PAGE.find("class=\"side diy\"").unwrap();
        let managed_at = PAGE.find("class=\"side managed\"").unwrap();
        let offer_at = PAGE.find("__MANAGED_OFFER__").unwrap();
        assert!(diy_at < managed_at && managed_at < offer_at);
        assert!(
            PAGE.contains("__MANAGED_OFFER__\n      </div>"),
            "the offer placeholder sits inside the managed column"
        );
        // The managed default inclusions and the add-on pack live on the MANAGED side only.
        assert_eq!(PAGE.matches("__MANAGED_INCLUSIONS__").count(), 1);
        assert_eq!(PAGE.matches("__MANAGED_PACK__").count(), 1);
        let inc_at = PAGE.find("__MANAGED_INCLUSIONS__").unwrap();
        let pack_at = PAGE.find("__MANAGED_PACK__").unwrap();
        let diy_end = PAGE
            .find("</div>\n      <div class=\"side managed\">")
            .unwrap();
        assert!(
            diy_end < inc_at && diy_end < pack_at,
            "the managed inclusions and the pack sit after the SaaS column, on the managed side"
        );
        assert!(
            PAGE.contains(
                "__MANAGED_INCLUSIONS__\n        __MANAGED_PACK__\n        __MANAGED_OFFER__"
            ),
            "inclusions, pack and offer are stacked in the managed column"
        );
    }
}
