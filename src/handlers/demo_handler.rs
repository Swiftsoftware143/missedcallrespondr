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

/// A friendly demo business name per niche lives on the niche row (`demo_line::Niche::business`):
/// the library templates already carry the trade word after {business} in three niches
/// ("this is {business} Plumbing", "This is {business} Junk Removal"), so the demo name must NOT
/// repeat it.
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

/// GET /demo/:slug — the demo page, served only while the admin switch is ON.
/// `/demo/saas` and `/demo/managed` are the two side pages (SaaS do-it-yourself and the managed
/// service); any other slug is a niche, kept for old links. ALL of them carry the niche FLIP
/// CARDS and the picked niche selects its own flow template.
pub async fn demo_page(State(state): State<AppState>, Path(vertical): Path<String>) -> Response {
    crate::db::service_scope(demo_page_inner(state, vertical)).await
}

/// The flip-card grid: one button per niche. The front names the niche; the back lists the flow
/// templates the library holds for that niche (the picked niche selects them).
fn niche_cards(
    rows: &[(&demo_line::Niche, Vec<demo_line::DemoTemplate>)],
    selected: &str,
) -> String {
    rows.iter()
        .map(|(n, templates)| {
            let on = n.slug == selected;
            let flows = if templates.is_empty() {
                "No flow template loaded for this niche yet".to_string()
            } else {
                templates
                    .iter()
                    .map(|t| html_escape(short_kind(&t.name)))
                    .collect::<Vec<_>>()
                    .join(" · ")
            };
            format!(
                "      <button type=\"button\" class=\"flip{}\" role=\"radio\" aria-checked=\"{}\" data-niche=\"{}\" aria-label=\"Pick {} — {}\">\n        <span class=\"turn\">\n          <span class=\"face front\">\n            <span class=\"ico\" aria-hidden=\"true\">{}</span>\n            <span class=\"name\">{}</span>\n            <span class=\"blurb\">{}</span>\n            <span class=\"pick\">Pick this niche</span>\n          </span>\n          <span class=\"face back\">\n            <span class=\"flow\">{} flow template{} for this niche</span>\n            <span class=\"flows\">{}</span>\n            <span class=\"pick\">Selected ✓</span>\n          </span>\n        </span>\n      </button>",
                if on { " selected" } else { "" },
                if on { "true" } else { "false" },
                n.slug,
                html_escape(n.title),
                html_escape(n.blurb),
                n.icon,
                html_escape(n.title),
                html_escape(n.blurb),
                templates.len(),
                if templates.len() == 1 { "" } else { "s" },
                flows,
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The short flow kind after the em dash ("Apologize", "Discount", "With another client").
fn short_kind(name: &str) -> &str {
    name.rsplit_once(" — ").map(|(_, k)| k).unwrap_or(name)
}

/// The radio list of the picked niche's flow templates, each with its filled on-screen text.
fn template_picks(templates: &[demo_line::DemoTemplate], business: &str) -> String {
    if templates.is_empty() {
        return "<div class=\"muted\">No text-back template is loaded for this niche yet.</div>"
            .to_string();
    }
    templates
        .iter()
        .enumerate()
        .map(|(i, t)| {
            format!(
                "<label><input type=\"radio\" name=\"tpl\" value=\"{}\"{}><span><b>{}</b><br>{}</span></label>",
                html_escape(&t.id),
                if i == 0 { " checked" } else { "" },
                html_escape(&t.name),
                html_escape(&demo_line::fill_tokens(&t.text, business, "there"))
            )
        })
        .collect::<Vec<_>>()
        .join("")
}

/// The page config: every niche with its own library flow templates (already filled), so the
/// flip cards can switch the template list without another request.
fn niches_json(rows: &[(&demo_line::Niche, Vec<demo_line::DemoTemplate>)]) -> Value {
    Value::Array(
        rows.iter()
            .map(|(n, templates)| {
                json!({
                    "slug": n.slug,
                    "title": n.title,
                    "blurb": n.blurb,
                    "icon": n.icon,
                    "business": n.business,
                    "job_value": n.job_value,
                    "templates": templates
                        .iter()
                        .map(|t| {
                            json!({
                                "id": t.id,
                                "name": t.name,
                                "text": demo_line::fill_tokens(&t.text, n.business, "there"),
                            })
                        })
                        .collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

/// The 6-step onboarding (managed side only), one list item per step.
fn onboarding_steps() -> String {
    demo_line::ONBOARDING_STEPS
        .iter()
        .enumerate()
        .map(|(i, (title, detail))| {
            format!(
                "        <li class=\"step\"><span class=\"num\">{}</span><div><h3>{}</h3><p>{}</p></div></li>",
                i + 1,
                html_escape(title),
                html_escape(detail)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn demo_page_inner(state: AppState, slug: String) -> Response {
    let side = demo_line::side_of(&slug);
    let initial: &'static demo_line::Niche = match side {
        Some(_) => demo_line::landing_niche(),
        None => match demo_line::niche(&slug) {
            Some(n) => n,
            None => return not_found_page(),
        },
    };
    let settings = demo_line::load(&state.pool).await;
    if !settings.enabled {
        // The switch ships OFF and the page is private until the admin turns it on.
        return not_found_page();
    }
    let rows = demo_line::niche_templates(&state.pool).await;
    let plans = demo_line::diy_plans(&state.pool).await;

    // One page template serves the combined page and the two side pages: `keep_blocks` keeps
    // only the pricing blocks that page shows, so the SaaS page never mentions the managed side
    // and the managed page never mentions SaaS.
    //
    // The MANAGED side is a CLONE of the swiftimpactsolutions.com MissedCallRespondr page
    // (David's final demo build, Muse seq 12662): its own template (demo_managed.html) carries
    // the SwiftImpact Solutions brand, the cloned "What are missed calls costing you?"
    // calculator, the same managed plan card and FAQ, the 6-step onboarding and the calendar
    // callback. The SaaS page and the combined page keep demo_page.html.
    const DEMO_LEDE: &str = "Type the last 4 digits of your phone, press call, and watch the demo line ring, go unanswered, and send the text back — on this screen.";
    let (page_title, heading, lede, pricing_heading, keep): (
        String,
        String,
        &str,
        String,
        Vec<&str>,
    ) = match side {
        Some(demo_line::Side::Saas) => (
            "MissedCall Respondr demo — see it work".to_string(),
            "See it work — pick your niche".to_string(),
            DEMO_LEDE,
            "What it costs — do it yourself".to_string(),
            vec!["saas", "cta-saas"],
        ),
        Some(demo_line::Side::Managed) => (
            "MissedCall Respondr: Automatic Text Backs for Missed Calls — SwiftImpact Solutions"
                .to_string(),
            demo_line::MANAGED_HEADING.to_string(),
            demo_line::MANAGED_LEDE,
            "What it costs — managed by SwiftImpact Solutions".to_string(),
            vec!["managed", "cta-managed"],
        ),
        None => (
            format!("{} demo — MissedCall Respondr", initial.title),
            format!("{}: what one missed call turns into", initial.title),
            DEMO_LEDE,
            "What it costs — two separate sides, never mixed".to_string(),
            vec!["saas", "managed", "note-both"],
        ),
    };

    let cards = niche_cards(&rows, initial.slug);
    let initial_templates: &[demo_line::DemoTemplate] = rows
        .iter()
        .find(|(n, _)| n.slug == initial.slug)
        .map(|(_, t)| t.as_slice())
        .unwrap_or(&[]);
    let picks = template_picks(initial_templates, initial.business);
    let picked_line = match initial_templates.first() {
        Some(t) => format!(
            "{} → flow template “{}” ({} flows in the library for this niche).",
            html_escape(initial.title),
            html_escape(&t.name),
            initial_templates.len()
        ),
        None => format!(
            "No flow template is loaded for {} yet.",
            html_escape(initial.title)
        ),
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
        "side": side.map(|s| s.slug()),
        "niche": initial.slug,
        "vertical": initial.slug,
        "demo_number": settings.demo_number.trim(),
        "caps": {
            "seconds": settings.caps.seconds,
            "per_day": settings.caps.per_day,
            "window_days": settings.caps.window_days
        },
        "niches": niches_json(&rows),
    });
    // Escaped for embedding inside a <script> block.
    let config_json = serde_json::to_string(&config)
        .unwrap_or_else(|_| "{}".to_string())
        .replace('<', "\\u003c");

    let managed_clone = side == Some(demo_line::Side::Managed);
    let template = if managed_clone {
        include_str!("demo_managed.html")
    } else {
        include_str!("demo_page.html")
    };
    let kept = if managed_clone {
        template.to_string()
    } else {
        demo_line::keep_blocks(template, &keep)
    };
    let page = kept
        .replace("__PAGE_TITLE__", &html_escape(&page_title))
        .replace("__HEADING__", &html_escape(&heading))
        .replace("__LEDE__", lede)
        .replace("__NICHE_CARDS__", &cards)
        .replace("__PICKED_LINE__", &picked_line)
        .replace("__DEMO_NUMBER__", &demo_number)
        .replace("__TEMPLATE_PICKS__", &picks)
        .replace("__PLAN_OPTIONS__", &plan_options)
        .replace("__CAPS_SECONDS__", &settings.caps.seconds.to_string())
        .replace("__CAPS_PER_DAY__", &settings.caps.per_day.to_string())
        .replace("__CAPS_WINDOW__", &settings.caps.window_days.to_string())
        .replace("__PRICING_HEADING__", &pricing_heading)
        .replace(
            "__CALC_CLASS__",
            if side.is_some() {
                "calc single"
            } else {
                "calc"
            },
        )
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
        .replace("__CONFIG_JSON__", &config_json)
        // Managed clone only (no-op on the other templates): the demo business name, the
        // calculator's niche default job value, the 6-step onboarding and the calendar callback.
        .replace("__BUSINESS__", &html_escape(initial.business))
        .replace("__CALC_JOB_VALUE__", initial.job_value)
        .replace("__ONBOARDING_STEPS__", &onboarding_steps())
        .replace("__CAL_URL__", &html_escape(demo_line::CAL_CALLBACK_URL))
        .replace("__CAL_LABEL__", &html_escape(demo_line::CAL_CALLBACK_LABEL));

    (StatusCode::OK, Html(page)).into_response()
}

#[derive(Deserialize)]
pub struct VerticalQuery {
    pub niche: Option<String>,
    pub vertical: Option<String>,
}

/// GET /api/v1/public/demo/line?niche=home-services — the demo page's own config read.
/// Answers `{"enabled": false}` while the switch is OFF and leaks nothing else.
pub async fn public_demo_line(
    State(state): State<AppState>,
    Query(q): Query<VerticalQuery>,
) -> ApiResult<Json<Value>> {
    let settings = demo_line::load(&state.pool).await;
    if !settings.enabled {
        return Ok(Json(json!({ "enabled": false })));
    }
    let want = q
        .niche
        .or(q.vertical)
        .unwrap_or_else(|| demo_line::landing_niche().slug.to_string());
    let Some(n) = demo_line::niche(&want) else {
        return Err(AppError::NotFound("Unknown demo niche.".to_string()));
    };
    let rows = crate::db::service_scope(demo_line::niche_templates(&state.pool)).await;
    let templates = rows
        .iter()
        .find(|(x, _)| x.slug == n.slug)
        .map(|(_, t)| t.clone())
        .unwrap_or_default();
    let plans = demo_line::diy_plans(&state.pool).await;
    Ok(Json(json!({
        "enabled": true,
        "niche": n.slug,
        "vertical": n.slug,
        "title": n.title,
        "business": n.business,
        "demo_number": settings.demo_number,
        "caps": settings.caps,
        "managed": settings.managed,
        "niches": niches_json(&rows),
        "templates": templates,
        "diy_plans": plans,
        "sms": false,
        "purchase": false,
    })))
}

#[derive(Deserialize)]
pub struct StartCallBody {
    /// The picked niche card's slug (`niche` accepted as an alias).
    #[serde(alias = "niche")]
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
    let Some(n) = demo_line::niche(&body.vertical) else {
        return Err(AppError::BadRequest("Unknown demo niche.".to_string()));
    };
    let slug = n.slug;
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

    // Only a template that really is one of this niche's templates is recorded.
    let templates = crate::db::service_scope(demo_line::templates_for(&state.pool, n.prefix)).await;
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
        "niche": slug,
        "ring_seconds": RING_SECONDS,
        "max_seconds": caps.seconds,
        "remaining_today": decision.remaining_today.saturating_sub(1),
        "sms": false,
    })))
}

#[derive(Deserialize)]
pub struct MissBody {
    pub template_id: Option<String>,
    /// The visitor's own business name typed on the demo page (optional): the text-back reads
    /// as their business instead of the niche's demo name. Cleaned, never stored.
    pub business: Option<String>,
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
    let Some(n) = demo_line::niche(&vertical) else {
        return Err(AppError::Internal("Unknown demo niche.".to_string()));
    };

    let templates = crate::db::service_scope(demo_line::templates_for(&state.pool, n.prefix)).await;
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

    // The visitor's own business name (optional) personalises the on-screen text-back.
    let business = demo_line::clean_business(body.business.as_deref());
    let biz = business.as_deref().unwrap_or(n.business);

    let (template_name, text) = match chosen {
        Some(t) => (
            t.name.clone(),
            demo_line::fill_tokens(&t.text, biz, "there"),
        ),
        None => (
            "Text-back".to_string(),
            format!("Hi there, sorry we missed your call! This is {biz}."),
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
        "niches": demo_line::NICHES.iter().map(|n| json!({"slug": n.slug, "title": n.title, "prefix": n.prefix})).collect::<Vec<_>>(),
        "verticals": demo_line::NICHES.iter().map(|n| json!({"slug": n.slug, "title": n.title})).collect::<Vec<_>>(),
        "page_paths": demo_line::NICHES
            .iter()
            .map(|n| format!("/demo/{}", n.slug))
            .chain(["/demo/saas".to_string(), "/demo/managed".to_string()])
            .collect::<Vec<_>>(),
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
    use super::*;
    use crate::demo_line::{keep_blocks, NICHES};

    /// David's two-sides ruling (Muse seq 12646) + the demo UI refinement (Muse seq 12675): the
    /// page template carries the niche FLIP CARDS and both pricing sides; keep_blocks decides
    /// which pricing blocks each of the three demo pages (combined / saas / managed) shows.
    /// The MANAGED side is its own template: a CLONE of the swiftimpactsolutions.com
    /// MissedCallRespondr page (David's final demo build, Muse seq 12662).
    const PAGE: &str = include_str!("demo_page.html");
    const MANAGED_PAGE: &str = include_str!("demo_managed.html");

    fn combined() -> String {
        keep_blocks(PAGE, &["saas", "managed", "note-both"])
    }
    fn saas_page() -> String {
        keep_blocks(PAGE, &["saas", "cta-saas"])
    }
    fn managed_page() -> String {
        MANAGED_PAGE.to_string()
    }

    #[test]
    fn pricing_copy_keeps_the_two_sides_separate() {
        let p = combined();
        assert!(p.contains("SaaS — do it yourself"));
        assert!(p.contains("<b>no setup fee</b>"));
        assert!(p.contains("Managed by SwiftImpact Solutions"));
        assert!(p.contains("<b>$__MANAGED_SETUP__ one-time setup</b>"));
        assert!(
            !p.contains("Swift Impact"),
            "the customer-facing name is the full one-word SwiftImpact Solutions"
        );
        assert_eq!(p.matches("__MANAGED_OFFER__").count(), 1);
        let diy_at = p.find("class=\"side diy\"").unwrap();
        let managed_at = p.find("class=\"side managed\"").unwrap();
        let offer_at = p.find("__MANAGED_OFFER__").unwrap();
        assert!(diy_at < managed_at && managed_at < offer_at);
        assert!(
            p.contains("__MANAGED_OFFER__\n      </div>"),
            "the offer placeholder sits inside the managed column"
        );
        // The managed default inclusions and the add-on pack live on the MANAGED side only.
        assert_eq!(p.matches("__MANAGED_INCLUSIONS__").count(), 1);
        assert_eq!(p.matches("__MANAGED_PACK__").count(), 1);
        let inc_at = p.find("__MANAGED_INCLUSIONS__").unwrap();
        let pack_at = p.find("__MANAGED_PACK__").unwrap();
        let diy_end = p
            .find("class=\"side diy\"")
            .and_then(|i| p[i..].find("</div>\n").map(|j| i + j))
            .unwrap();
        assert!(
            diy_end < inc_at && diy_end < pack_at,
            "the managed inclusions and the pack sit after the SaaS column, on the managed side"
        );
        assert!(
            p.contains(
                "__MANAGED_INCLUSIONS__\n        __MANAGED_PACK__\n        __MANAGED_OFFER__"
            ),
            "inclusions, pack and offer are stacked in the managed column"
        );
        assert!(!p.contains("<!--"), "block markers never reach the browser");
    }

    #[test]
    fn the_saas_page_shows_only_the_saas_side_and_its_signup_redirect() {
        let p = saas_page();
        assert!(p.contains("SaaS — do it yourself"));
        assert!(p.contains("<b>no setup fee</b>"));
        assert!(
            !p.contains("SwiftImpact") && !p.contains("Managed by"),
            "the SaaS demo page never cross-references the managed page"
        );
        assert!(!p.contains("__MANAGED_"));
        assert!(p.contains("__PLAN_OPTIONS__"));
        assert!(p.contains("https://app.missedcallrespondr.com/register/"));
        assert!(!p.contains("chat.swiftimpactsolutions.com"));
        assert!(!p.contains("<!--"));
    }

    #[test]
    fn the_managed_page_is_the_swiftimpact_clone_and_carries_no_saas_side() {
        let p = managed_page();
        // The clone of swiftimpactsolutions.com's MissedCallRespondr page: brand, the hero, the
        // "What are missed calls costing you?" calculator, the managed plan card and the FAQ.
        assert!(
            p.contains("SwiftImpact <span>Solutions</span>"),
            "the SwiftImpact Solutions brand is on the clone"
        );
        assert!(p.contains("__HEADING__"));
        assert_eq!(
            demo_line::MANAGED_HEADING,
            "MissedCall Respondr: Automatic Text Backs for Missed Calls"
        );
        assert!(demo_line::MANAGED_LEDE.contains("personalized text reply"));
        assert!(p.contains("What are missed calls costing you?"));
        assert!(p.contains("id=\"mcc-calc\""));
        assert!(p.contains("Frequently asked questions"));
        assert!(p.contains("Managed by SwiftImpact Solutions"));
        assert!(p.contains("$__MANAGED_SETUP__"));
        assert!(p.contains("$__MANAGED_MONTHLY__"));
        assert!(p.contains("__MANAGED_INCLUSIONS__"));
        assert!(p.contains("__MANAGED_PACK__"));
        assert!(p.contains("__MANAGED_OFFER__"));
        assert!(
            !p.contains("Swift Impact"),
            "the customer-facing name is the one-word SwiftImpact Solutions"
        );
        // The visitor's own business name personalises the text-back (Demo v2).
        assert!(p.contains("id=\"bizName\""));
        // The SaaS side never appears on the managed page: no signup redirect, no SaaS words.
        assert!(
            !p.contains("SaaS") && !p.contains("do it yourself") && !p.contains("side diy"),
            "the managed demo page never cross-references the SaaS page"
        );
        assert!(!p.contains("app.missedcallrespondr.com/register"));
        assert!(
            p.contains("__CAL_URL__"),
            "the callback destination is filled by the handler with the live SwiftImpact link"
        );
        assert!(!p.contains("<!--"));
    }

    #[test]
    fn the_managed_page_carries_the_six_step_onboarding_and_the_calendar_callback() {
        let p = managed_page();
        assert!(p.contains("__ONBOARDING_STEPS__"));
        assert!(p.contains("six steps"));
        assert!(p.contains("__CAL_URL__"));
        assert!(p.contains("__CAL_LABEL__"));
        assert_eq!(demo_line::ONBOARDING_STEPS.len(), 6);
        assert!(
            demo_line::ONBOARDING_STEPS[1]
                .0
                .to_lowercase()
                .contains("niche intake"),
            "step 2 is the niche intake (swiftimpact-ceo, seq 12677)"
        );
        let html = onboarding_steps();
        assert_eq!(html.matches("class=\"step\"").count(), 6);
        for (i, (title, _)) in demo_line::ONBOARDING_STEPS.iter().enumerate() {
            assert!(
                html.contains(&format!(">{}</h3>", html_escape(title))),
                "step {} renders: {}",
                i + 1,
                title
            );
        }
        // The calendar callback is the live SwiftImpact booking link — never a dead link.
        assert!(
            demo_line::CAL_CALLBACK_URL.starts_with("https://chat.swiftimpactsolutions.com/"),
            "the callback destination must be the live SwiftImpact booking link"
        );
    }

    #[test]
    fn the_visitor_business_name_personalises_the_managed_page_flow() {
        let p = managed_page();
        assert!(p.contains("bizName"));
        assert!(
            p.contains("personalize("),
            "the page personalises the template text"
        );
        assert!(
            p.contains("business: bizName() || null"),
            "the typed business name rides the miss call to the server"
        );
        assert_ne!(demo_line::clean_business(None), Some(String::new()));
    }

    #[test]
    fn both_demo_pages_carry_the_flip_card_niche_picker() {
        for (name, p) in [
            ("saas", saas_page()),
            ("managed", managed_page()),
            ("combined", combined()),
        ] {
            assert!(p.contains("class=\"nichegrid\""), "{name}: flip-card grid");
            assert!(p.contains("__NICHE_CARDS__"), "{name}: cards slot");
            assert!(p.contains("perspective:900px"), "{name}: 3d flip");
            assert!(p.contains("rotateY(180deg)"), "{name}: flip turns the card");
            assert!(
                p.contains("data-niche"),
                "{name}: the picker script keys the cards by niche"
            );
            assert!(
                p.contains("role=\"radiogroup\""),
                "{name}: picker is a radio group"
            );
            // The v1 text tabs and the old template picker are gone.
            assert!(!p.contains("nav class=\"tabs\""), "{name}: no v1 tabs");
            assert!(!p.contains("__TABS__"), "{name}: no tabs slot");
            assert!(!p.contains("__VTITLE__"), "{name}: no v1 title slot");
            // Picking a card drives the flow template list.
            assert!(
                p.contains("tplpick"),
                "{name}: template list follows the pick"
            );
        }
    }

    #[test]
    fn the_niche_cards_are_home_services_others_then_generic() {
        let rows: Vec<(&demo_line::Niche, Vec<demo_line::DemoTemplate>)> =
            NICHES.iter().map(|n| (n, Vec::new())).collect();
        let html = niche_cards(&rows, "home-services");
        assert_eq!(html.matches("class=\"flip").count(), NICHES.len());
        assert_eq!(html.matches("aria-checked=\"true\"").count(), 1);
        assert!(html.contains("aria-checked=\"true\"") && html.contains("selected"));
        let hs = html.find("data-niche=\"home-services\"").unwrap();
        let gen = html.find("data-niche=\"generic\"").unwrap();
        let hv = html.find("data-niche=\"hvac\"").unwrap();
        assert!(
            hs < hv && hv < gen,
            "Home Services first, Generic / Other last"
        );
        assert!(html.contains("Generic / Other"));
        // The back of the card lists the niche's flow templates.
        let one = vec![demo_line::DemoTemplate {
            id: "home-services-apologize".to_string(),
            name: "Home Services — Apologize".to_string(),
            text: "Sorry we missed your call!".to_string(),
        }];
        let back = niche_cards(&[(&NICHES[0], one)], "generic");
        assert!(back.contains("1 flow template for this niche"));
        assert!(back.contains("Apologize"));
    }

    #[test]
    fn the_config_carries_every_niche_with_its_own_flow_templates() {
        let rows = vec![(
            &NICHES[0],
            vec![demo_line::DemoTemplate {
                id: "home-services-apologize".to_string(),
                name: "Home Services — Apologize".to_string(),
                text: "Sorry we missed your call! This is {business}.".to_string(),
            }],
        )];
        let cfg = niches_json(&rows);
        assert_eq!(cfg[0]["slug"], "home-services");
        assert_eq!(cfg[0]["business"], "Rivera & Sons");
        assert_eq!(cfg[0]["templates"][0]["id"], "home-services-apologize");
        assert_eq!(
            cfg[0]["templates"][0]["text"],
            "Sorry we missed your call! This is Rivera & Sons."
        );
    }
}
