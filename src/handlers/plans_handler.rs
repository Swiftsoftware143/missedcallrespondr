use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, PgPool, Row};
use uuid::Uuid;

use crate::error::AppError;
use crate::state::AppState;
use crate::validation::{check_len, max};

#[derive(Debug, Serialize, Deserialize, FromRow)]
#[allow(dead_code)]
pub struct Plan {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    pub price_monthly: f64,
    pub price_yearly: f64,
    pub features: Option<serde_json::Value>,
    pub is_active: bool,
    pub sort_order: i32,
    pub payment_provider: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

// ---------------------------------------------------------------------------
// Decode helpers
//
// `plans.created_at` / `updated_at` are `timestamp without time zone` and
// `price_monthly` / `price_yearly` are `numeric`. Decoding the timestamps as
// `DateTime<Utc>` and the numerics as `f64` fails in sqlx, and every call site
// used to swallow that failure (`try_get(..).ok()` / `.unwrap_or(0.0)`), so the
// admin plans table rendered NULL dates and $0.00 prices for four live rows with
// no log line and no 500. The types below match the columns; a decode failure is
// now logged instead of collapsing into the chrono/serde default.
// ---------------------------------------------------------------------------

/// A `timestamp without time zone` column, emitted as RFC3339 UTC. This app
/// writes these with `NOW()` from a UTC session, so the naive value is UTC.
fn ts_utc(row: &sqlx::postgres::PgRow, col: &str) -> Option<String> {
    use sqlx::Row;
    match row.try_get::<Option<DateTime<Utc>>, _>(col) {
        Ok(v) => v.map(|d| d.to_rfc3339()),
        Err(e) => {
            tracing::warn!(column = col, error = %e, "plans: timestamp decode failed");
            None
        }
    }
}

/// A `numeric` money column. sqlx has no `f64` decode for NUMERIC, so every
/// SELECT below casts the column to `float8` — the same convention this file
/// already uses in `attribute_plan_upgrade`. If that cast is ever dropped, this
/// says so instead of reporting $0.00 for a paid plan.
fn money(row: &sqlx::postgres::PgRow, col: &str) -> f64 {
    use sqlx::Row;
    match row.try_get::<Option<f64>, _>(col) {
        Ok(Some(v)) => v,
        Ok(None) => 0.0,
        Err(e) => {
            tracing::warn!(
                column = col,
                error = %e,
                "plans: numeric decode failed — the SELECT must cast this column to float8"
            );
            0.0
        }
    }
}

pub async fn list_plans(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    plans_payload(state, false).await
}

/// The TENANT-facing catalogue: `GET /api/v1/plans`.
///
/// WHY THIS IS A SEPARATE HANDLER (measured live 2026-10-18, cron `default`):
/// this route shared `list_plans` with the operator's `/api/v1/admin/plans`, so a signed-in
/// customer's own catalogue carried RETIRED plans. A fresh tenant's `GET /api/v1/plans` answered
/// four tiers, one of them `Pro ($49, is_active=false)` sitting next to the live
/// `Pro Monthly ($49)` — the "two $49 tiles" defect David reported, seen at the API rather than
/// only in the console. Each dashboard hid it with a client-side `.filter(p => p.is_active !==
/// false)`, which is a band-aid: every other client of the payload (the mobile app, any new
/// screen, any integration) shows the duplicate. The operator DOES need inactive rows (its Plans
/// table renders an Active/Inactive badge and can re-activate one), so the admin route keeps
/// `list_plans` and only this one filters.
pub async fn list_active_plans(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    // HOW TO PAY (2026-11-18): the ANONYMOUS arm also carries the operator's own payment details, so
    // a visitor deciding to buy on the public pricing page can see how this install can actually take
    // the money while no card provider is configured. It belongs on the public arm only — the
    // operator's own catalogue (`list_plans`, gated) has no use for it, and the console reads the
    // same words from `/api/v1/admin/billing-settings`. Empty/absent keeps the page exactly as it
    // shipped; the feature switch is the operator's and this module never invents payment details.
    let state_for_pay = state.clone();
    let Json(mut payload) = plans_payload(state, true).await?;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert(
            "payment_instructions".to_string(),
            json!(crate::billing_instructions::load(&state_for_pay.pool).await),
        );
    }
    Ok(Json(payload))
}

async fn plans_payload(
    state: AppState,
    only_active: bool,
) -> Result<Json<serde_json::Value>, AppError> {
    use sqlx::Row;
    // NOTE: price_monthly/price_yearly are `numeric`; the ::float8 cast is what
    // makes them decodable as f64 (see `money`).
    //
    // Ordered as a PRICE LADDER (kanban, cron `default`, 2026-10-13). `ORDER BY sort_order ASC,
    // price_monthly ASC` put the FREE tier BELOW every paid one, because `sort_order` was seeded
    // inconsistently (Enterprise/Pro = 0, Free = 1, Pro Monthly = 2): the operator's Plans table
    // rendered [Pro $49, Enterprise $199, Free $0, Pro Monthly $49]. Cheapest-first is the fleet
    // convention for a plan catalogue (ADASwift: `ORDER BY price ASC`), so the ladder is driven by
    // the price and ties break on the name. Same defect class as IncentiveSwift d5aed10b.
    // One catalogue query, two visibility rules: the tenant arm appends `WHERE is_active = true`
    // so a retired tier never reaches a buyer; the operator arm keeps every row.
    let sql = if only_active {
        "SELECT id, name, slug, description, price_monthly::float8 AS price_monthly, \
         price_yearly::float8 AS price_yearly, features, is_active, sort_order, payment_provider, \
         purchase_url, created_at, updated_at, is_draft, is_agency_plan, max_client_accounts, \
         max_domains FROM plans WHERE is_active = true \
         ORDER BY price_monthly ASC NULLS LAST, name ASC"
    } else {
        "SELECT id, name, slug, description, price_monthly::float8 AS price_monthly, \
         price_yearly::float8 AS price_yearly, features, is_active, sort_order, payment_provider, \
         purchase_url, created_at, updated_at, is_draft, is_agency_plan, max_client_accounts, \
         max_domains FROM plans ORDER BY price_monthly ASC NULLS LAST, name ASC"
    };
    let rows = sqlx::query(sql).fetch_all(&state.pool).await?;

    let plans: Vec<serde_json::Value> = rows.iter().map(|r| {
        json!({
            "id": r.try_get::<Uuid,_>("id").map(|u| u.to_string()).unwrap_or_default(),
            "name": r.try_get::<String,_>("name").unwrap_or_default(),
            "slug": r.try_get::<String,_>("slug").unwrap_or_default(),
            "description": r.try_get::<Option<String>,_>("description").ok().flatten(),
            "price_monthly": money(r, "price_monthly"),
            "price_yearly": money(r, "price_yearly"),
            "features": r.try_get::<Option<serde_json::Value>,_>("features").ok().flatten(),
            "is_active": r.try_get::<bool,_>("is_active").unwrap_or(true),
            "sort_order": r.try_get::<i32, _>("sort_order").unwrap_or(0),
            "payment_provider": r.try_get::<Option<String>,_>("payment_provider").ok().flatten(),
            // The hosted payment page the OPERATOR pasted into the plan (2026-10-24). Read on the
            // catalogue so the operator's own console can show that a plan carries a link; the
            // buyer never needs it in the browser, because `POST /checkout/create` hands them to it
            // server-side (handlers::checkout_handler::create_checkout_session).
            "purchase_url": r.try_get::<Option<String>,_>("purchase_url").ok().flatten(),
            // DRAFT + Agency shape (kanban t_c311b10d, migration 000128): the operator's Plans
            // table marks a draft row and prints the agency caps beside the price.
            "is_draft": r.try_get::<bool,_>("is_draft").unwrap_or(false),
            "is_agency_plan": r.try_get::<bool,_>("is_agency_plan").unwrap_or(false),
            "max_client_accounts": r.try_get::<Option<i32>,_>("max_client_accounts").ok().flatten(),
            "max_domains": r.try_get::<Option<i32>,_>("max_domains").ok().flatten(),
            "created_at": ts_utc(r, "created_at"),
            "updated_at": ts_utc(r, "updated_at"),
        })
    }).collect();

    Ok(Json(json!({"plans": plans, "total": plans.len()})))
}

pub async fn get_plan(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT id, name, slug, description, price_monthly::float8 AS price_monthly, \
         price_yearly::float8 AS price_yearly, features, is_active, sort_order, payment_provider, \
         purchase_url, created_at, updated_at FROM plans WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::NotFound("Plan not found".into()))?;

    Ok(Json(json!({"plan": {
        "id": row.try_get::<Uuid,_>("id").map(|u| u.to_string()).unwrap_or_default(),
        "name": row.try_get::<String,_>("name").unwrap_or_default(),
        "slug": row.try_get::<String,_>("slug").unwrap_or_default(),
        "description": row.try_get::<Option<String>,_>("description").ok().flatten(),
        "price_monthly": money(&row, "price_monthly"),
        "price_yearly": money(&row, "price_yearly"),
        "features": row.try_get::<Option<serde_json::Value>,_>("features").ok().flatten(),
        "is_active": row.try_get::<bool,_>("is_active").unwrap_or(true),
        "sort_order": row.try_get::<i32,_>("sort_order").unwrap_or(0),
        "payment_provider": row.try_get::<Option<String>,_>("payment_provider").ok().flatten(),
        "purchase_url": row.try_get::<Option<String>,_>("purchase_url").ok().flatten(),
        "created_at": ts_utc(&row, "created_at"),
        "updated_at": ts_utc(&row, "updated_at"),
    }})))
}

/// A plan's `purchase_url` is a hosted payment page the OPERATOR types in, so refuse a typo at
/// SAVE time instead of at the till.
///
/// The till already drops an unusable link (`checkout_handler::is_hosted_payment_url`) — but the
/// operator only found out when a customer pressed Buy: measured live 2026-10-25,
/// `POST /api/v1/admin/plans` stored `buy.stripe.com/not-a-url` and answered "Plan created", after
/// which every press on Upgrade fell through to the refusal arm on a plan the operator believed was
/// sellable. A blank box stays allowed (a free plan, or one sold another way, carries no link).
fn require_hosted_payment_url(raw: &str) -> Result<(), AppError> {
    let u = raw.trim();
    if u.is_empty() || crate::handlers::checkout_handler::is_hosted_payment_url(u) {
        return Ok(());
    }
    Err(AppError::BadRequest(
        "The payment link must be a full https:// address, for example https://buy.stripe.com/abc123. \
         It is where a buyer is sent when they pick this plan, so a link without https:// cannot take \
         a payment. Leave the box empty if this plan is not sold by link."
            .to_string(),
    ))
}

/// THE DEAD LINK REFUSED AT SAVE TIME (2026-11-11).
///
/// [`require_hosted_payment_url`] above proves the SHAPE of a payment link; it cannot tell a live page
/// from a slug that was retired, mistyped, or pasted from a different product. Four sibling apps
/// (FunnelSwift, IncentiveSwift, WorkflowSwift, ADASwift) refuse a dead link at the moment the
/// operator pastes it; this app only checked the shape, so a well-formed link to a page that 404s was
/// stored, the console said "Plan updated", and every buyer pressing Upgrade was handed to a broken
/// page. That is the same defect class that made every CoreSwift plan page dead.
///
/// The verdict is deliberately CONSERVATIVE — it refuses only what is definitively dead:
/// * a transport failure that proves there is no such host (`is_connect`: DNS failure, refused
///   connection);
/// * a `404 Not Found` / `410 Gone` from the host that answered.
///
/// Anything else is accepted, including `2xx`/`3xx`, and the 4xx a real payment page returns to a
/// robot (`401`, `403`, `405`, `429`) — refusing those would block the operator's working Stripe /
/// PayPal page for a reason that has nothing to do with the money reaching him. A TIMEOUT is not a
/// verdict either: we could not look, so the save goes through rather than failing on our own network
/// hiccup. The probe never follows more than 6 redirects and never takes longer than 6 s, so an
/// operator's save is not held hostage by a slow host.
///
/// `Ok(None)` means VERIFIED (a real page answered, or no link at all). `Ok(Some(warning))` means the
/// save is allowed but we could not judge the page — `buy.stripe.com` answers `403 AccessDenied` to
/// this box for every slug, live or not, so status alone can never clear a Stripe Payment Link.
/// Saying so out loud is the honest half: the operator is told to open the link once himself instead
/// of being given a silent green tick.
async fn require_hosted_payment_url_resolves(raw: &str) -> Result<Option<String>, AppError> {
    let url = raw.trim().to_string();
    if url.is_empty() {
        return Ok(None);
    }
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(6))
        .redirect(reqwest::redirect::Policy::limited(6))
        .user_agent("Mozilla/5.0 (compatible; MissedCallRespondr-link-check/1.0)")
        .build()
    {
        Ok(c) => c,
        // A client we cannot build is OUR problem, not the operator's: never block the save on it.
        Err(_) => return Ok(Some(unverified_note())),
    };
    match client.get(&url).send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            if status == 404 || status == 410 {
                return Err(AppError::BadRequest(format!(
                    "That payment link did not work, so it was NOT saved: the payment page answered \
                     {status} (it does not exist any more). A buyer pressing Upgrade on this plan \
                     would have landed on that broken page. Open the link in your own browser first, \
                     copy the address a buyer should see, and paste that - or leave the box empty if \
                     this plan is not sold by link."
                )));
            }
            // A page the buyer's browser can load (2xx/3xx) is confirmed. A robot refusal
            // (401/403/405/429) is NOT a verdict about the page, so it is saved with a note.
            if (200..400).contains(&status) {
                Ok(None)
            } else {
                Ok(Some(unverified_note()))
            }
        }
        Err(e) if e.is_connect() => Err(AppError::BadRequest(
            "That payment link did not work, so it was NOT saved: the address could not be reached \
             at all (no such site, or the connection was refused). A buyer pressing Upgrade on this \
             plan would have landed on that broken page. Open the link in your own browser first, \
             copy the address a buyer should see, and paste that - or leave the box empty if this \
             plan is not sold by link."
                .to_string(),
        )),
        // Timeout or a mid-flight failure: we could not verify it, so we do not refuse it.
        Err(_) => Ok(Some(unverified_note())),
    }
}

/// What the console says when a link was saved but could not be judged (see
/// [`require_hosted_payment_url_resolves`]). Worded for the operator, not for a log.
fn unverified_note() -> String {
    "Saved, but we could not confirm that payment page works: it refused our check (a payment \
     provider often blocks automated visits). Open the link once in your own browser to be sure a \
     buyer lands somewhere live."
        .to_string()
}

/// POST /api/v1/admin/plans/payment-pages/check — re-open every plan's stored payment page NOW.
///
/// [`require_hosted_payment_url_resolves`] proves a link ONCE, when the operator pastes it. A page
/// that answered then can answer 404 a month later — measured on a sibling app, where every paid
/// plan's page died after the save gate had passed and buyers were handed to "No Data Found." while
/// the plans still read sellable. This re-asks the question on demand: every plan carrying a link is
/// probed, active or not (a retired plan is often the one an operator is about to re-enable). It sits
/// under `/api/v1/admin/`, so the platform-admin middleware covers it, and it writes nothing.
pub async fn check_plan_payment_pages(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let rows = sqlx::query(
        "SELECT id, name, slug, purchase_url, is_active FROM plans \
         WHERE purchase_url IS NOT NULL AND btrim(purchase_url) <> '' \
         ORDER BY price_monthly ASC NULLS LAST, name ASC",
    )
    .fetch_all(&state.pool)
    .await?;

    // A BROWSER-shaped user agent on purpose: several payment providers answer 403 to a bot UA, and
    // the operator would then see "could not check" on a page that opens fine for them.
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::limited(6))
        .user_agent(
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/131.0.0.0 Safari/537.36",
        )
        .build()
        .map_err(|e| {
            tracing::error!("payment-page check: could not build the HTTP client: {e:?}");
            AppError::Internal("Could not run the payment-page check just now".into())
        })?;

    let mut out: Vec<serde_json::Value> = Vec::with_capacity(rows.len());
    let mut dead = 0usize;
    let mut ok = 0usize;
    for row in rows.iter() {
        let id = row
            .try_get::<Uuid, _>("id")
            .map(|u| u.to_string())
            .unwrap_or_default();
        let name = row.try_get::<String, _>("name").unwrap_or_default();
        let slug = row.try_get::<String, _>("slug").unwrap_or_default();
        let url = row.try_get::<String, _>("purchase_url").unwrap_or_default();
        let is_active = row.try_get::<bool, _>("is_active").unwrap_or(true);
        let (reason, status) = probe_payment_page(&client, url.trim()).await;
        if reason == "dead" {
            dead += 1;
        }
        if reason == "ok" {
            ok += 1;
        }
        out.push(json!({
            "id": id,
            "name": name,
            "slug": slug,
            "active": is_active,
            "url": url,
            "reason": reason,
            "status": status,
        }));
    }

    let checked = out.len();
    let message = if checked == 0 {
        "No plan carries a payment page, so there is nothing to check.".to_string()
    } else if dead == 0 && ok == checked {
        format!("Every one of the {checked} plan payment page(s) opened.")
    } else if dead > 0 {
        format!(
            "{dead} of {checked} plan payment page(s) answered a dead link. Those plans are on \
             sale and a buyer pressing Upgrade would land on a page that does not exist."
        )
    } else {
        format!(
            "{ok} of {checked} page(s) opened; the rest could not be judged from here. Open those \
             in your own browser before relying on them."
        )
    };

    Ok(Json(json!({
        "plans": out,
        "checked": checked,
        "opened": ok,
        "dead": dead,
        "message": message,
    })))
}

/// Open one stored payment page. `dead` is reserved for a page that definitively does not exist — a
/// robot refusal (401/403/405/429) is `needs_browser`, never `dead`, so a working Stripe or PayPal
/// page is not called broken because it would not talk to this box.
async fn probe_payment_page(client: &reqwest::Client, url: &str) -> (&'static str, Option<u16>) {
    if !crate::handlers::checkout_handler::is_hosted_payment_url(url) {
        return ("not_https", None);
    }
    match client.get(url).send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            if status == 404 || status == 410 {
                return ("dead", Some(status));
            }
            if (200..400).contains(&status) {
                return ("ok", Some(status));
            }
            ("needs_browser", Some(status))
        }
        Err(e) if e.is_connect() => ("unreachable", None),
        Err(_) => ("needs_browser", None),
    }
}

pub async fn create_plan(
    State(state): State<AppState>,
    Json(req): Json<serde_json::Value>,
) -> Result<(StatusCode, Json<serde_json::Value>), AppError> {
    let id = Uuid::new_v4();
    let name = req
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let slug = req
        .get("slug")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| name.to_lowercase().replace(' ', "-"));
    let description = req
        .get("description")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let price_monthly = req
        .get("price_monthly")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let price_yearly = req
        .get("price_yearly")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let features = req.get("features");
    let is_active = req
        .get("is_active")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    if name.is_empty() {
        return Err(AppError::BadRequest("Plan name is required".into()));
    }

    let payment_provider = req
        .get("payment_provider")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    // ── A PLAN CAN CARRY ITS OWN PAYMENT PAGE (2026-10-24) ──────────────────────────────────
    // `plans.purchase_url` has existed since the plans table shipped and NO code path in this app
    // could write or read it: the admin form had no box for it and the till never looked at the
    // column, so on an install whose `payment_providers` is EMPTY (this one) every press on Upgrade
    // could only be refused even when the operator already had a working way to be paid. An
    // operator who already has one — a Stripe Payment Link, a PayPal button, any hosted page — can
    // now paste it here and the till hands the buyer straight to it.
    // `checkout_handler::is_hosted_payment_url` judges a typo at the till, so a bad value cannot
    // send a buyer somewhere broken. Blank means "no link".
    let purchase_url = req
        .get("purchase_url")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let mut link_warning: Option<String> = None;
    if let Some(url) = purchase_url.as_deref() {
        require_hosted_payment_url(url)?;
        // A well-formed but DEAD link is refused before a buyer can be handed it; one we could
        // not judge is saved with a note the console shows the operator.
        link_warning = require_hosted_payment_url_resolves(url).await?;
    }

    sqlx::query(
        r#"INSERT INTO plans (id, name, slug, description, price_monthly, price_yearly, features, is_active, payment_provider, purchase_url)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)"#
    )
    .bind(id)
    .bind(&name)
    .bind(&slug)
    .bind(&description)
    .bind(price_monthly)
    .bind(price_yearly)
    .bind(features)
    .bind(is_active)
    .bind(&payment_provider)
    .bind(&purchase_url)
    .execute(&state.pool)
    .await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": id, "message": "Plan created", "link_warning": link_warning })),
    ))
}

pub async fn update_plan(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(req): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, AppError> {
    use sqlx::Row;
    // `payment_provider` MUST be selected: the arms below read it (line ~269) and the value is
    // WRITTEN BACK by the UPDATE, so omitting it here turned every save that did not carry the key
    // into `SET payment_provider = NULL` over live data (kanban t_8b053bb3). The `try_get().ok()`
    // there never panics — it just hides the drift and hands the UPDATE a None.
    let existing = sqlx::query(
        "SELECT id, name, slug, description, price_monthly::float8 AS price_monthly, \
         price_yearly::float8 AS price_yearly, features, is_active, payment_provider, sort_order, \
         purchase_url FROM plans WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::NotFound("Plan not found".into()))?;

    let name = req
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let name = if name.is_empty() {
        existing.try_get::<String, _>("name").unwrap_or_default()
    } else {
        name
    };
    let slug = req
        .get("slug")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| existing.try_get::<String, _>("slug").unwrap_or_default());
    let description = req
        .get("description")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let description: Option<String> = description.or_else(|| {
        existing
            .try_get::<Option<String>, _>("description")
            .ok()
            .flatten()
    });
    let price_monthly = req
        .get("price_monthly")
        .and_then(|v| v.as_f64())
        .unwrap_or_else(|| money(&existing, "price_monthly"));
    let price_yearly = req
        .get("price_yearly")
        .and_then(|v| v.as_f64())
        .unwrap_or_else(|| money(&existing, "price_yearly"));
    let features = req.get("features").cloned().or_else(|| {
        existing
            .try_get::<Option<serde_json::Value>, _>("features")
            .ok()
            .flatten()
    });
    let is_active = req
        .get("is_active")
        .and_then(|v| v.as_bool())
        .unwrap_or_else(|| existing.try_get::<bool, _>("is_active").unwrap_or(true));
    let payment_provider: Option<String> = req
        .get("payment_provider")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or_else(|| {
            existing
                .try_get::<Option<String>, _>("payment_provider")
                .ok()
                .flatten()
        });

    // The plan's own hosted payment page. THREE cases, and they must stay distinguishable:
    // an ABSENT field leaves whatever is stored (so an unrelated save cannot wipe a link); a JSON
    // `null` or an empty box CLEARS it (that is how the operator takes a plan off sale-by-link);
    // anything else sets it. A plain `Option<String>` read of the request would collapse "absent"
    // and "null" into one value, which is why the `None`/`Some` arm is spelled out here rather than
    // folded into the `.or_else(existing…)` idiom the other columns use.
    let mut link_warning: Option<String> = None;
    let purchase_url: Option<String> = match req.get("purchase_url") {
        None => existing
            .try_get::<Option<String>, _>("purchase_url")
            .ok()
            .flatten(),
        Some(v) => match v.as_str() {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    require_hosted_payment_url(trimmed)?;
                    // Same save-time verdict as create_plan: a dead page is refused, not stored;
                    // one we could not judge is saved with the note the console shows.
                    link_warning = require_hosted_payment_url_resolves(trimmed).await?;
                    Some(trimmed.to_string())
                }
            }
            // A JSON `null` clears the link, never leaves it.
            None => None,
        },
    };

    sqlx::query(
        r#"UPDATE plans SET name=$1, slug=$2, description=$3, price_monthly=$4, price_yearly=$5,
           features=$6, is_active=$7, payment_provider=$8, purchase_url=$9 WHERE id=$10"#,
    )
    .bind(&name)
    .bind(&slug)
    .bind(&description)
    .bind(price_monthly)
    .bind(price_yearly)
    .bind(&features)
    .bind(is_active)
    .bind(&payment_provider)
    .bind(&purchase_url)
    .bind(id)
    .execute(&state.pool)
    .await?;

    Ok(Json(
        json!({ "message": "Plan updated", "link_warning": link_warning }),
    ))
}

pub async fn delete_plan(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    // A PLAN IN USE IS REFUSED, NOT CASCADED (cron 2026-11-15). `tenant_plans.plan_id` and
    // `feature_limits.plan_id` are both ON DELETE CASCADE, so this handler used to answer 200 to a
    // delete that quietly took the plan away from every workspace seated on it: the workspace row
    // survives with no plan and its limits rows were deleted with it, and the console said only
    // "Plan deleted". Measured on this install before the fix: plans = 4, tenant_plans = 11 —
    // deleting Enterprise (6 workspaces) or Free (5) would have stripped all of them in one click
    // with nothing on screen to say so. The operator's console already has the non-destructive
    // alternative: the Edit Plan dialog carries an `Active` tick that hides the plan from the
    // catalogue without touching a single workspace. So the pre-flight below runs BEFORE any write,
    // names the plan and the count, and changes nothing.
    let holders: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tenant_plans WHERE plan_id = $1")
        .bind(id)
        .fetch_one(&state.pool)
        .await?;
    if holders > 0 {
        let name: String = sqlx::query_scalar("SELECT name FROM plans WHERE id = $1")
            .bind(id)
            .fetch_optional(&state.pool)
            .await?
            .unwrap_or_else(|| "This plan".to_string());
        return Err(AppError::Conflict(format!(
            "{name} is the plan on {holders} workspace{}. Deleting it would leave {} with no plan \
             at all, so nothing was changed. Move those workspaces to another plan first, or untick \
             Active on this plan in Edit — that hides it from the catalogue without touching anyone.",
            if holders == 1 { "" } else { "s" },
            if holders == 1 { "that workspace" } else { "those workspaces" }
        )));
    }

    let result = sqlx::query("DELETE FROM plans WHERE id = $1")
        .bind(id)
        .execute(&state.pool)
        .await?;

    if result.rows_affected() == 0 {
        return Err(AppError::NotFound("Plan not found".into()));
    }

    Ok(Json(json!({"message": "Plan deleted"})))
}

pub async fn admin_update_plan_features(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(req): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, AppError> {
    let features = req
        .get("features")
        .ok_or_else(|| AppError::BadRequest("features object required".into()))?;

    // Shape guard (kanban t_dd2f7e32). This action MERGES jsonb (`features || $1`), and Postgres
    // concatenates array-with-array or object-with-object — so merging an object into a plan whose
    // `features` is an ARRAY of marketing tags (enterprise, pro live that way) APPLIES the object as
    // an extra array ELEMENT: the request answers 200, the panel shows a save, and `features->>'key'`
    // still resolves NULL — i.e. a grant that grants nothing, with no error anywhere. Refuse the
    // mixed write instead of storing a value no gate can read.
    let current: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT features FROM plans WHERE id = $1")
            .bind(id)
            .fetch_optional(&state.pool)
            .await?
            .flatten();
    let current = current.ok_or_else(|| AppError::NotFound("Plan not found".into()))?;
    if current.is_array() != features.is_array() {
        return Err(AppError::BadRequest(format!(
            "plans.features on this plan is a JSON {}; merging a JSON {} into it would append an \
             element no gate can read (silently doing nothing). Grant a registry key with the panel's \
             `Set plan feature` control (PUT /api/v1/admin/plans/entitlement) instead.",
            if current.is_array() { "array" } else { "object" },
            if features.is_array() { "array" } else { "object" }
        )));
    }

    let features_str = features.to_string();
    sqlx::query(
        "UPDATE plans SET features = COALESCE(features::text, '{}')::jsonb || $1::jsonb, updated_at=NOW() WHERE id=$2"
    )
    .bind(&features_str)
    .bind(id)
    .execute(&state.pool)
    .await?;
    Ok(Json(json!({"message": "Features updated"})))
}

/// THE ONE rule for "which plan is the TOP tier" (kanban t_b73c597e).
///
/// The catalogue's own ORDER BY used to *be* the definition: `sort_order ASC, price_monthly DESC`
/// made `plan_registry` and `grant_top_tier` agree only by accident, because `sort_order` carries no
/// intended meaning — it defaults to 0 and only the SEEDED rows set it (migration 000008 puts Free at
/// 1 and Pro Monthly at 2), so Enterprise and Pro both sat at 0 and the winner hung on a tie-break.
/// The top tier is now the most expensive ACTIVE plan, and BOTH surfaces (the registry panel and the
/// `Grant top tier every feature` button) read it from here, so the two cannot disagree.
pub async fn top_plan(db: &PgPool) -> Result<(Uuid, String), AppError> {
    let row: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT id, slug FROM plans WHERE is_active \
         ORDER BY price_monthly DESC NULLS LAST, price_yearly DESC NULLS LAST, slug ASC LIMIT 1",
    )
    .fetch_optional(db)
    .await?;
    row.ok_or_else(|| AppError::NotFound("No active plan is defined".into()))
}

/// Seat THIS app's highest ACTIVE plan on a portfolio tenant.
///
/// David's standing rule (2026-10-04): every portfolio tenant is a sister company he owns, so it
/// always gets the highest level of each software. Measured live 2026-10-17: NEITHER portfolio door
/// wrote a `tenant_plans` row at all — the fleet's own pushed company "Giraudy Capital" sat on no
/// tier — so a sister company arrived with only the free defaults while the operator believed it
/// held the top plan, and every feature gate read that default.
///
/// The write itself is `seat_plan_for_tenant` (the one seat every other door uses). Best-effort ON
/// PURPOSE: the account being provisioned is the deliverable, so an empty catalogue must never fail
/// a provision.
pub async fn seat_top_plan_on(state: &AppState, tenant_id: Uuid) -> Option<String> {
    match top_plan(&state.pool).await {
        Ok((plan_id, slug)) => {
            match seat_plan_for_tenant(state, tenant_id, plan_id, Some("manual")).await {
                Ok(()) => {
                    tracing::info!(tenant = %tenant_id, plan = %slug,
                        "portfolio tenant seated on the top plan");
                    Some(slug)
                }
                Err(e) => {
                    tracing::warn!(tenant = %tenant_id, error = ?e,
                        "portfolio tenant: seating the top plan failed");
                    None
                }
            }
        }
        Err(e) => {
            tracing::warn!(tenant = %tenant_id, error = ?e,
                "portfolio tenant: no active plan exists to seat");
            None
        }
    }
}

/// GET /api/v1/admin/plan-registry — the plan × feature CATALOGUE (kanban t_dd2f7e32).
///
/// One row per registry key, one column per live plan, plus the resolved value and its SOURCE for
/// every plan × key. Both halves come from `crate::features::{resolve_limit, resolve_flag}` — the
/// very functions the gates call — so "what the panel shows" is, by construction, the trade the
/// gate enforced (the card's requirement 4: gate == panel).
///
/// `top_plan` comes from `top_plan()` above (the most expensive ACTIVE plan) — not from the plan's
/// name, and no longer from the display order.
///
/// The columns themselves are a PRICE LADDER, cheapest-first (kanban t_b73c597e): the panel used to
/// be ordered `sort_order ASC, price_monthly DESC`, which put the FREE tier ($0) BELOW both paid
/// tiers and the $49 `Pro Monthly` last — the operator read the catalogue in an order no price
/// ladder can produce. Same rule as `list_plans` and the fleet convention (ADASwift: `ORDER BY
/// price ASC`).
pub async fn plan_registry(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT id, name, slug, is_active, sort_order, price_monthly::float8 AS price_monthly, \
         price_yearly::float8 AS price_yearly, price::float8 AS price, purchase_url FROM plans \
         ORDER BY is_active DESC, price_monthly ASC NULLS LAST, name ASC",
    )
    .fetch_all(&state.pool)
    .await?;

    let mut plan_rows: Vec<(Uuid, String, String, bool, i32, f64, f64)> = Vec::new();
    // The panel's plan form is seeded from THIS payload, so the operator's own hosted payment page
    // has to travel with it — otherwise the edit modal opens blank and saving would clear the link.
    let mut purchase_urls: std::collections::HashMap<Uuid, Option<String>> = Default::default();
    for r in &rows {
        purchase_urls.insert(
            r.try_get::<Uuid, _>("id").unwrap_or_default(),
            r.try_get::<Option<String>, _>("purchase_url")
                .ok()
                .flatten(),
        );
        plan_rows.push((
            r.try_get::<Uuid, _>("id").unwrap_or_default(),
            r.try_get::<String, _>("slug").unwrap_or_default(),
            r.try_get::<String, _>("name").unwrap_or_default(),
            r.try_get::<bool, _>("is_active").unwrap_or(true),
            r.try_get::<i32, _>("sort_order").unwrap_or(0),
            money(r, "price_monthly"),
            money(r, "price_yearly"),
        ));
    }
    // The top tier is NOT the first display row (the ladder is cheapest-first); it is the most
    // expensive ACTIVE plan, from the one shared rule so this panel and `grant_top_tier` agree.
    let top_slug = top_plan(&state.pool).await?.1;

    // Resolve every registry key for every plan, remembering value + source per kind.
    let mut limit_vals: std::collections::HashMap<(String, String), Option<i64>> =
        Default::default();
    let mut limit_src: std::collections::HashMap<(String, String), &'static str> =
        Default::default();
    let mut flag_vals: std::collections::HashMap<(String, String), Option<bool>> =
        Default::default();
    let mut flag_src: std::collections::HashMap<(String, String), &'static str> =
        Default::default();
    let mut matrix: Vec<serde_json::Value> = Vec::new();

    for plan in &plan_rows {
        for def in crate::feature_registry::REGISTRY {
            match def.kind {
                crate::feature_registry::FeatureKind::Limit => {
                    let (v, src) =
                        crate::features::resolve_limit(&state.pool, &plan.1, def.key).await?;
                    limit_vals.insert((plan.1.clone(), def.key.to_string()), v);
                    limit_src.insert((plan.1.clone(), def.key.to_string()), src.as_str());
                }
                crate::feature_registry::FeatureKind::Boolean => {
                    let (v, src) =
                        crate::features::resolve_flag(&state.pool, &plan.1, def.key).await?;
                    flag_vals.insert((plan.1.clone(), def.key.to_string()), v);
                    flag_src.insert((plan.1.clone(), def.key.to_string()), src.as_str());
                }
            }
        }
    }

    // The superset claim: no OTHER plan may beat the top tier on any registry key. Asserting it is
    // the whole point of the card — "it has rows now" is not the property.
    let mut violations: Vec<String> = Vec::new();
    for def in crate::feature_registry::REGISTRY {
        for plan in &plan_rows {
            if plan.1 == top_slug {
                continue;
            }
            match def.kind {
                crate::feature_registry::FeatureKind::Limit => {
                    let top = limit_vals
                        .get(&(top_slug.clone(), def.key.to_string()))
                        .copied()
                        .flatten();
                    let other = limit_vals
                        .get(&(plan.1.clone(), def.key.to_string()))
                        .copied()
                        .flatten();
                    let top_unlimited = top.map(|v| v < 0).unwrap_or(true);
                    if top_unlimited {
                        continue;
                    }
                    let top_cap = top.unwrap_or(0);
                    let beats = match other {
                        // unset ⇒ the absence rule ALLOWS, i.e. effectively unlimited ⇒ beats a cap
                        None => true,
                        Some(v) if v < 0 => true,
                        Some(v) => v > top_cap,
                    };
                    if beats {
                        violations.push(format!(
                            "{}: {} resolves {:?} while the top tier ({}) is capped at {}",
                            def.key, plan.1, other, top_slug, top_cap
                        ));
                    }
                }
                crate::feature_registry::FeatureKind::Boolean => {
                    let top = flag_vals
                        .get(&(top_slug.clone(), def.key.to_string()))
                        .copied()
                        .flatten();
                    let other = flag_vals
                        .get(&(plan.1.clone(), def.key.to_string()))
                        .copied()
                        .flatten();
                    if top != Some(true) && other == Some(true) {
                        violations.push(format!(
                            "{}: {} is granted while the top tier ({}) is not",
                            def.key, plan.1, top_slug
                        ));
                    }
                }
            }
        }
    }

    // The panel's table: one row per registry key, one column per live plan, flat strings.
    for def in crate::feature_registry::REGISTRY {
        let mut row = serde_json::Map::new();
        row.insert("feature".into(), json!(def.key));
        row.insert("what".into(), json!(def.label));
        row.insert(
            "kind".into(),
            json!(match def.kind {
                crate::feature_registry::FeatureKind::Limit => "limit",
                crate::feature_registry::FeatureKind::Boolean => "boolean",
            }),
        );
        row.insert("if_unset".into(), json!(def.unset_means()));
        row.insert("enforced_by".into(), json!(def.enforced_by));
        for plan in &plan_rows {
            let cell = match def.kind {
                crate::feature_registry::FeatureKind::Limit => {
                    match limit_vals
                        .get(&(plan.1.clone(), def.key.to_string()))
                        .copied()
                        .flatten()
                    {
                        Some(v) if v < 0 => format!("unlimited ({})", v),
                        Some(0) => "NOT available (0)".to_string(),
                        Some(v) => format!("cap {}", v),
                        None => "unset -> allowed".to_string(),
                    }
                }
                crate::feature_registry::FeatureKind::Boolean => {
                    match flag_vals
                        .get(&(plan.1.clone(), def.key.to_string()))
                        .copied()
                        .flatten()
                    {
                        Some(true) => "granted".to_string(),
                        Some(false) => "NOT granted".to_string(),
                        None => "unset -> refused".to_string(),
                    }
                }
            };
            row.insert(plan.1.clone(), json!(cell));
        }
        matrix.push(serde_json::Value::Object(row));
    }

    // Per-plan detail: the resolved value (typed) + the store it came from.
    let plans_json: Vec<serde_json::Value> = plan_rows
        .iter()
        .map(|p| {
            let mut values = serde_json::Map::new();
            let mut sources = serde_json::Map::new();
            for def in crate::feature_registry::REGISTRY {
                let k = (p.1.clone(), def.key.to_string());
                match def.kind {
                    crate::feature_registry::FeatureKind::Limit => {
                        values.insert(def.key.into(), json!(limit_vals.get(&k).copied().flatten()));
                        sources.insert(
                            def.key.into(),
                            json!(limit_src.get(&k).copied().unwrap_or("unset")),
                        );
                    }
                    crate::feature_registry::FeatureKind::Boolean => {
                        values.insert(def.key.into(), json!(flag_vals.get(&k).copied().flatten()));
                        sources.insert(
                            def.key.into(),
                            json!(flag_src.get(&k).copied().unwrap_or("unset")),
                        );
                    }
                }
            }
            json!({
                "id": p.0.to_string(),
                "slug": p.1,
                "name": p.2,
                "is_active": p.3,
                "sort_order": p.4,
                "price_monthly": p.5,
                "price_yearly": p.6,
                "purchase_url": purchase_urls.get(&p.0).cloned().flatten(),
                "is_top": p.1 == top_slug,
                "values": values,
                "sources": sources,
            })
        })
        .collect();

    let registry_json: Vec<serde_json::Value> = crate::feature_registry::REGISTRY
        .iter()
        .map(|d| {
            json!({
                "key": d.key,
                "label": d.label,
                "kind": match d.kind {
                    crate::feature_registry::FeatureKind::Limit => "limit",
                    crate::feature_registry::FeatureKind::Boolean => "boolean",
                },
                "unit": d.unit,
                "unset_means": d.unset_means(),
                "enforced_by": d.enforced_by,
                "storage": match d.storage {
                    crate::feature_registry::Storage::Column(c) => format!("plans.{c}"),
                    crate::feature_registry::Storage::FeatureLimits => "feature_limits".to_string(),
                },
                "read_by_gate": d.read_by_gate,
            })
        })
        .collect();

    Ok(Json(json!({
        "grant_matrix": matrix,
        "plans": plans_json,
        "registry": registry_json,
        "superset_ok": violations.is_empty(),
        "superset_violations": violations,
        "top_plan": top_slug,
        "top_rule": "the most expensive ACTIVE plan (price_monthly DESC, then price_yearly DESC, then slug ASC); the table itself lists plans cheapest-first",
        "value_legend": "-1 = unlimited/granted, 0 = NOT available on this plan, N>0 = a cap of N; booleans: non-zero = on, 0 = off",
    })))
}

/// PUT /api/v1/admin/plans/entitlement — the panel's "Set plan feature" control (kanban
/// t_dd2f7e32). Body: `{"plan": <slug or id>, "feature": <registry key>, "value": <int>}`.
///
/// The grant is only "manageable by David" if the panel can express it: this is the write path the
/// operator console calls, it validates the key against the registry (a typo can never be stored as
/// a dead plan key), and it answers with the RESOLVED value re-read through the gate's own resolver.
pub async fn set_plan_entitlement(
    State(state): State<AppState>,
    Json(req): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, AppError> {
    let plan_ref = req
        .get("plan")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let feature = req
        .get("feature")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let value = req.get("value").and_then(|v| v.as_i64()).ok_or_else(|| {
        AppError::BadRequest(
            "`value` must be an integer (-1 unlimited, 0 not available, N a cap).".into(),
        )
    })?;

    let def = crate::feature_registry::find(&feature).ok_or_else(|| {
        AppError::BadRequest(format!(
            "Unknown feature key '{}'. Valid keys: {}",
            feature,
            crate::feature_registry::keys()
                .collect::<Vec<_>>()
                .join(", ")
        ))
    })?;

    match def.kind {
        crate::feature_registry::FeatureKind::Boolean => {
            if !(-1..=1).contains(&value) {
                return Err(AppError::BadRequest(format!(
                    "'{}' is an on/off feature: send 1 (granted), 0 (not available) or -1 (granted/unlimited).",
                    feature
                )));
            }
        }
        crate::feature_registry::FeatureKind::Limit => {
            if !(-1..=1_000_000_000).contains(&value) {
                return Err(AppError::BadRequest(format!(
                    "'{}' takes -1 (unlimited), 0 (not available) or a positive cap.",
                    feature
                )));
            }
        }
    }

    if plan_ref.is_empty() {
        return Err(AppError::BadRequest(
            "`plan` is required (plan slug, e.g. `enterprise`).".into(),
        ));
    }
    // Slug first (what the panel's field takes), then an id, so both are usable.
    let plan_id: Option<Uuid> = match Uuid::parse_str(&plan_ref) {
        Ok(id) => sqlx::query_scalar("SELECT id FROM plans WHERE id = $1")
            .bind(id)
            .fetch_optional(&state.pool)
            .await?
            .flatten(),
        Err(_) => sqlx::query_scalar("SELECT id FROM plans WHERE slug = $1")
            .bind(&plan_ref)
            .fetch_optional(&state.pool)
            .await?
            .flatten(),
    };
    let plan_id =
        plan_id.ok_or_else(|| AppError::NotFound(format!("No plan matches '{plan_ref}'")))?;

    // An explicit `features->>key` override wins over a dedicated column (talisman of t_0e61628c):
    // say so instead of silently writing a column the gate will not read.
    let mut warning: Option<String> = None;
    match def.storage {
        crate::feature_registry::Storage::Column(col) => {
            let overridden: Option<String> =
                sqlx::query_scalar("SELECT features->>$1 FROM plans WHERE id = $2")
                    .bind(feature.as_str())
                    .bind(plan_id)
                    .fetch_optional(&state.pool)
                    .await?
                    .flatten();
            if overridden.is_some() {
                warning = Some(format!(
                    "this plan carries an explicit features.\"{feature}\" override, which resolves BEFORE plans.{col}; change it with the raw `Set plan features (JSON)` action"
                ));
            }
            // Compile-time literal per key — a query text built from a run-time string is the gate
            // 5d defect this fleet already fixed once (class 14).
            let sql = match col {
                "max_leads" => "UPDATE plans SET max_leads = $2, updated_at = NOW() WHERE id = $1",
                // max_tags joined the registry in t_b578b169; its column is INT4 like max_leads.
                // Without this arm the panel's own "Set plan feature" control answered 500 for the
                // key it advertised — a registry entry the panel can SHOW but not SET is not
                // manageable by the operator.
                "max_tags" => "UPDATE plans SET max_tags = $2, updated_at = NOW() WHERE id = $1",
                _ => {
                    return Err(AppError::Internal(format!(
                        "registry key '{feature}' names column '{col}' with no registered UPDATE"
                    )))
                }
            };
            sqlx::query(sql)
                .bind(plan_id)
                .bind(value as i32)
                .execute(&state.pool)
                .await?;
        }
        crate::feature_registry::Storage::FeatureLimits => {
            sqlx::query(
                "INSERT INTO feature_limits (plan_id, feature_key, limit_value) VALUES ($1, $2, $3) \
                 ON CONFLICT (plan_id, feature_key) DO UPDATE SET limit_value = EXCLUDED.limit_value",
            )
            .bind(plan_id)
            .bind(feature.as_str())
            .bind(value)
            .execute(&state.pool)
            .await?;
        }
    }

    let slug: String = sqlx::query_scalar("SELECT slug FROM plans WHERE id = $1")
        .bind(plan_id)
        .fetch_one(&state.pool)
        .await?;
    // Re-read through the GATE's resolver, so the answer is the trade the app will enforce.
    let (resolved, source) = match def.kind {
        crate::feature_registry::FeatureKind::Limit => {
            let (v, s) = crate::features::resolve_limit(&state.pool, &slug, &feature).await?;
            (json!(v), s.as_str())
        }
        crate::feature_registry::FeatureKind::Boolean => {
            let (v, s) = crate::features::resolve_flag(&state.pool, &slug, &feature).await?;
            (json!(v), s.as_str())
        }
    };

    Ok(Json(json!({
        "success": true,
        "plan": slug,
        "plan_id": plan_id.to_string(),
        "feature": feature,
        "value": value,
        "storage": match def.storage {
            crate::feature_registry::Storage::Column(c) => format!("plans.{c}"),
            crate::feature_registry::Storage::FeatureLimits => "feature_limits".to_string(),
        },
        "resolved": resolved,
        "resolved_from": source,
        "warning": warning,
    })))
}

/// POST /api/v1/admin/plans/grant-top-tier — re-apply David's standing directive ("the top tier
/// plan gets everything") from the panel, idempotently (kanban t_dd2f7e32).
///
/// GAP-FILLING ONLY: a key the top tier already grants is left EXACTLY as it is (a cap David set is
/// never raised to unlimited by pressing this button); only keys that resolve as unset are seated —
/// `-1` (unlimited) for a limit, `1` (granted) for an on/off feature. Running it twice changes
/// nothing the second time, so it is safe to press after adding a key or a plan.
pub async fn grant_top_tier(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    // The SAME rule the registry panel reports as `top_plan` (kanban t_b73c597e) — the button and
    // the table can no longer name different plans for "the top tier".
    let (plan_id, slug) = top_plan(&state.pool).await?;

    let mut granted: Vec<String> = Vec::new();
    let mut already: Vec<String> = Vec::new();
    for def in crate::feature_registry::REGISTRY {
        let unresolved = match def.kind {
            crate::feature_registry::FeatureKind::Limit => {
                crate::features::resolve_limit(&state.pool, &slug, def.key)
                    .await?
                    .0
                    .is_none()
            }
            crate::feature_registry::FeatureKind::Boolean => {
                crate::features::resolve_flag(&state.pool, &slug, def.key)
                    .await?
                    .0
                    .is_none()
            }
        };
        if !unresolved {
            already.push(def.key.to_string());
            continue;
        }
        let value: i64 = match def.kind {
            crate::feature_registry::FeatureKind::Limit => -1, // -1 = unlimited
            crate::feature_registry::FeatureKind::Boolean => 1, // 1 = granted
        };
        match def.storage {
            crate::feature_registry::Storage::Column(col) => {
                let sql = match col {
                    "max_leads" => {
                        "UPDATE plans SET max_leads = $2, updated_at = NOW() WHERE id = $1"
                    }
                    _ => {
                        return Err(AppError::Internal(format!(
                            "registry key '{}' names column '{col}' with no registered UPDATE",
                            def.key
                        )))
                    }
                };
                sqlx::query(sql)
                    .bind(plan_id)
                    .bind(value as i32)
                    .execute(&state.pool)
                    .await?;
            }
            crate::feature_registry::Storage::FeatureLimits => {
                sqlx::query(
                    "INSERT INTO feature_limits (plan_id, feature_key, limit_value) VALUES ($1, $2, $3) \
                     ON CONFLICT (plan_id, feature_key) DO UPDATE SET limit_value = EXCLUDED.limit_value",
                )
                .bind(plan_id)
                .bind(def.key)
                .bind(value)
                .execute(&state.pool)
                .await?;
            }
        }
        granted.push(def.key.to_string());
    }

    Ok(Json(json!({
        "success": true,
        "top_plan": slug,
        "granted": granted,
        "already_granted": already,
        "note": "gap-filling only: a key the top tier already grants was left untouched",
    })))
}

/// Fire-and-forget notification to FunnelSwift that a tenant upgraded to a paid plan,
/// so the referring affiliate is credited (permanent, no expiry).
async fn notify_funnelswift_upgrade(
    funnelswift_url: &str,
    internal_sync_key: &str,
    email: &str,
    plan_name: &str,
    plan_price: f64,
    event_id: &str,
) {
    if email.is_empty() || funnelswift_url.is_empty() {
        return;
    }
    let url = format!(
        "{}/api/v1/internal/affiliate/upgrade-event",
        funnelswift_url.trim_end_matches('/')
    );
    let key = internal_sync_key.to_string();
    let payload = serde_json::json!({
        "source_app": "missedcallrespondr",
        "email": email,
        "plan_name": plan_name,
        "plan_price": plan_price,
        "event_id": event_id,
    });
    tokio::spawn(async move {
        // A fire-and-forget send with the result discarded is invisible in the logs: a referral
        // that never got credited left no trace to grep (kanban t_c3d379c8). One outcome line,
        // same shape as the status sender's.
        match reqwest::Client::new()
            .post(&url)
            .header("x-internal-key", key)
            .json(&payload)
            .timeout(std::time::Duration::from_secs(5))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => tracing::info!(
                event = "affiliate_money_event_sent",
                status = resp.status().as_u16()
            ),
            Ok(resp) => tracing::warn!(
                event = "affiliate_money_event_refused",
                status = resp.status().as_u16(),
                "FunnelSwift refused the affiliate money event"
            ),
            Err(e) => tracing::warn!(
                event = "affiliate_money_event_unreachable",
                error = ?e,
                "FunnelSwift could not be reached for the affiliate money event"
            ),
        }
    });
}

/// Resolve the tenant's owner email + plan, and notify FunnelSwift if it's a PAID upgrade.
async fn attribute_plan_upgrade(state: &AppState, tenant_id: Uuid, plan_id: Uuid) {
    let plan: Option<(String, Option<f64>)> =
        match sqlx::query_as("SELECT name, price_monthly::float8 FROM plans WHERE id = $1")
            .bind(plan_id)
            .fetch_optional(&state.pool)
            .await
        {
            Ok(p) => p,
            Err(e) => {
                tracing::error!(
                    "plans.attribute_plan_upgrade: plan lookup failed (plan_id={plan_id}): {e}"
                );
                return;
            }
        };
    let Some((plan_name, price)) = plan else {
        return;
    };
    let plan_price = price.unwrap_or(0.0);
    if plan_price <= 0.0 {
        return;
    }
    let email: Option<String> = match sqlx::query_scalar(
        "SELECT email FROM users WHERE tenant_id = $1 AND role IN ('admin','company_admin','account_owner') LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(e) => e,
        Err(e) => {
            tracing::error!(
                "plans.attribute_plan_upgrade: owner email lookup failed (tenant_id={tenant_id}): {e}"
            );
            return;
        }
    };
    let Some(email) = email else {
        return;
    };
    notify_funnelswift_upgrade(
        &state.funnelswift_url,
        &state.config.internal_sync_key,
        &email,
        &plan_name,
        plan_price,
        &Uuid::new_v4().to_string(),
    )
    .await;
}

/// Seat `plan_id` as the ACTIVE plan on an EXISTING tenant — the "upgrade-shaped" seat, where the
/// tenant may already hold a `tenant_plans` row. ONE statement, two callers; `cycle` is the whole
/// difference between them (kanban t_3c97243d).
///
/// The invariant is one plan row per tenant (`tenant_plans_tenant_id_key`), so an upgrade can only be
/// an UPDATE of that row and an `ON CONFLICT (tenant_id)` upsert is the only correct shape — the
/// UPDATE arm touches neither `credit_balance` nor `lifetime_credits`, because re-seating a plan must
/// not reset a balance.
///
///   * `Some(c)` — the panel's *Assign plan* action (`admin_assign_plan`): the CALLER names the cycle
///     and it is written to both arms (the panel asked for exactly that field; the old statement
///     silently kept the previous cycle, a 2xx that did not change the field the caller asked for).
///   * `None` — the paid-checkout completion arm for a buyer who ALREADY has an account (kanban
///     t_3c97243d): **no cycle can be named, so none is manufactured.** The session carries no cycle
///     (`checkout_sessions` has no such column and its `metadata` is caller-shaped free JSON); this
///     app's `plans` rows price BOTH terms (`price_monthly` + `price_yearly`, no interval column), so
///     no value is derivable from what was bought either; and the doors that already write the column
///     DISAGREE (`'free'` from the signup seat, the caller's value from the panel, `'manual'` from the
///     billing panel). So the UPDATE arm leaves whatever the row already claims and the INSERT arm
///     takes the column's own DEFAULT (`'free'`). Recorded as NEEDS-DAVID: before a paid arm can
///     write a real term, the create path must carry it in the session.
pub(crate) async fn seat_plan_for_tenant(
    state: &AppState,
    tenant_id: Uuid,
    plan_id: Uuid,
    cycle: Option<&str>,
) -> Result<(), sqlx::Error> {
    match cycle {
        Some(cycle) => {
            sqlx::query(
                r#"INSERT INTO tenant_plans (id, tenant_id, plan_id, status, billing_cycle)
                   VALUES ($1, $2, $3, 'active', $4)
                   ON CONFLICT (tenant_id) DO UPDATE SET plan_id=$3, status='active', billing_cycle=$4, updated_at=NOW()"#,
            )
            .bind(Uuid::new_v4())
            .bind(tenant_id)
            .bind(plan_id)
            .bind(cycle)
            .execute(&state.pool)
            .await?;
        }
        None => {
            sqlx::query(
                r#"INSERT INTO tenant_plans (id, tenant_id, plan_id, status)
                   VALUES ($1, $2, $3, 'active')
                   ON CONFLICT (tenant_id) DO UPDATE SET plan_id=$3, status='active', updated_at=NOW()"#,
            )
            .bind(Uuid::new_v4())
            .bind(tenant_id)
            .bind(plan_id)
            .execute(&state.pool)
            .await?;
        }
    }
    // ── The plan's included credits ─────────────────────────────────────────────────────────────
    // Seating a plan by hand used to leave `credit_balance` at its default 0, and the call meter
    // (`telnyx_handler::deduct_credit`) refuses every inbound call unless the balance is positive —
    // so an operator's *Assign plan* handed the customer a plan they could not use (measured
    // 2026-11-18: two live Enterprise workspaces and one portfolio tenant at 0). Grant what the
    // plan declares, and NEVER lower a balance: `GREATEST` keeps a customer who bought extra
    // credits, `lifetime_credits` only moves by the shortfall. An unlimited plan (-1) is not
    // granted here — it is honoured at the meter, so no sentinel ever lands in a balance column.
    match crate::features::plan_credit_allowance_by_id(&state.pool, plan_id).await {
        Ok(Some(allowance)) if allowance > 0 => {
            sqlx::query(
                "UPDATE tenant_plans \
                    SET lifetime_credits = COALESCE(lifetime_credits, 0) \
                                         + GREATEST(0, $2 - COALESCE(credit_balance, 0)), \
                        credit_balance = GREATEST(COALESCE(credit_balance, 0), $2), \
                        updated_at = NOW() \
                  WHERE tenant_id = $1",
            )
            .bind(tenant_id)
            .bind(allowance)
            .execute(&state.pool)
            .await?;
        }
        Ok(_) => {}
        // The seat itself is already written; a grant read failure must not undo the plan change.
        Err(e) => tracing::warn!(
            tenant_id = %tenant_id,
            "plan seated but its credit grant could not be resolved: {e}"
        ),
    }
    Ok(())
}

/// The plan slug a workspace currently sits on, or `None` when it holds no subscription row.
///
/// Read BEFORE a hand-move, so the customer is only told about a plan that actually moved. One row
/// per tenant is the invariant (`tenant_plans_tenant_id_key`), so this cannot pick a stale sibling.
async fn current_plan_slug(pool: &sqlx::PgPool, tenant_id: Uuid) -> Option<String> {
    sqlx::query_scalar::<_, String>(
        "SELECT p.slug FROM tenant_plans tp JOIN plans p ON p.id = tp.plan_id \
         WHERE tp.tenant_id = $1 LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await
    .unwrap_or(None)
}

/// Tell the customer their workspace now sits on a different plan (2026-11-12).
///
/// WHY THIS EXISTS. Self-serve checkout needs a payment provider, and no install in this fleet has
/// one (measured 2026-11-12), so every paid seat is given BY HAND from the operator console. That
/// switch was silent: the tier changed and the customer's only clue was a screen whose allowances had
/// moved. A customer deserves the same confirmation a card payment sends — which plan they are on,
/// that nothing was charged, and where to see what it includes.
///
/// The mail goes through `email::send_plan_changed_email`, the app's one transactional funnel, so it
/// inherits the workspace's own branding and the fleet's reserved-address gate (a probe/harness
/// recipient is recorded `withheld` and never handed to a relay — no extra check needed here). Best
/// effort by design: the plan is already written, so a mail failure is logged and never fails the
/// assignment.
///
/// Returns `(emailed, reason)` with reason `emailed` | `unchanged` | `no_recipient` | `mail_failed`,
/// so the operator's screen can say what happened instead of guessing.
pub(crate) async fn notify_plan_change(
    pool: &sqlx::PgPool,
    tenant_id: Uuid,
    plan_id: Uuid,
    previous_slug: Option<&str>,
) -> (bool, &'static str) {
    let plan: Option<(String, String)> =
        sqlx::query_as("SELECT slug, name FROM plans WHERE id = $1")
            .bind(plan_id)
            .fetch_optional(pool)
            .await
            .unwrap_or(None);
    let Some((slug, plan_name)) = plan else {
        return (false, "unchanged");
    };
    // A second save of the SAME plan must not mail the customer again.
    if previous_slug == Some(slug.as_str()) {
        return (false, "unchanged");
    }
    // The workspace's own admin is the person to tell: the tier change is about their allowances.
    let who: Option<(String, String)> = sqlx::query_as(
        "SELECT email, COALESCE(NULLIF(btrim(name), ''), '') FROM users \
          WHERE tenant_id = $1 AND btrim(email) <> '' \
          ORDER BY (role = 'admin') DESC, created_at ASC LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await
    .unwrap_or(None);
    let Some((email, name)) = who else {
        return (false, "no_recipient");
    };
    let to = email.trim();
    if to.is_empty() {
        return (false, "no_recipient");
    }
    match crate::email::send_plan_changed_email(pool, tenant_id, to, name.trim(), &plan_name).await
    {
        Ok(()) => {
            tracing::info!(
                tenant = %tenant_id, plan = %plan_name,
                "plan change: the customer was told"
            );
            (true, "emailed")
        }
        Err(e) => {
            tracing::warn!(
                tenant = %tenant_id, plan = %plan_name, error = %e,
                "plan change: the customer could not be told"
            );
            (false, "mail_failed")
        }
    }
}

pub async fn admin_assign_plan(
    State(state): State<AppState>,
    Json(req): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, AppError> {
    let tenant_id = req
        .get("tenant_id")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| AppError::BadRequest("Valid tenant_id is required".into()))?;
    let plan_id = req
        .get("plan_id")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| AppError::BadRequest("Valid plan_id is required".into()))?;
    let billing_cycle = req
        .get("billing_cycle")
        .and_then(|v| v.as_str())
        .unwrap_or("monthly");
    // The panel sends this string straight into `tenant_plans.billing_cycle VARCHAR(50)`; before
    // kanban t_dd7be032 a 51-character cycle answered 500 after the plan had been re-assigned, i.e.
    // a refused request that still changed data. Checked before any statement.
    check_len(
        "billing_cycle",
        billing_cycle,
        max::TENANT_PLANS_BILLING_CYCLE,
    )?;

    // Validate the two foreign keys BEFORE the write (measured live 2026-10-04): the INSERT
    // below carries `tenant_plans_tenant_id_fkey` AND `tenant_plans_plan_id_fkey`, so a
    // non-existent tenant_id (or plan_id) aborted the statement and the panel's assign
    // action answered 500 {"error":"Database error"}. Both are caller errors — name them.
    let tenant_exists: Option<Uuid> = sqlx::query_scalar("SELECT id FROM tenants WHERE id = $1")
        .bind(tenant_id)
        .fetch_optional(&state.pool)
        .await?;
    if tenant_exists.is_none() {
        return Err(AppError::NotFound(format!("No tenant with id {tenant_id}")));
    }
    // The plan must exist AND still be on sale. MEASURED LIVE 2026-10-20: this action accepted
    // the RETIRED `Pro` row (`is_active = false`, slug `pro`) — `POST /api/v1/admin/plans/assign`
    // answered 200, `tenant_plans` moved to it, and the customer's own `/auth/me` then reported
    // `plan_name: "Pro"` while their billing screen offered only Free / Pro Monthly / Enterprise.
    // A workspace was therefore seated on a tier no surface sells, could not see it in its own
    // catalogue, and could not pick it again. The operator DOES have a re-activate control on the
    // Plans table, so seating a retired tier is never the intended action — refuse it by name.
    let plan: Option<(Uuid, String, bool, bool)> =
        sqlx::query_as("SELECT id, name, is_active, is_draft FROM plans WHERE id = $1")
            .bind(plan_id)
            .fetch_optional(&state.pool)
            .await?;
    let Some((_, plan_name, plan_active, plan_draft)) = plan else {
        return Err(AppError::NotFound(format!("No plan with id {plan_id}")));
    };
    // A DRAFT plan (the three Agency tiers, migration 000128) may be seated ONLY on a test
    // account: a customer must never be moved onto a tier the billing screen does not list.
    let tenant_is_test: bool =
        sqlx::query_scalar("SELECT is_test_account FROM tenants WHERE id = $1")
            .bind(tenant_id)
            .fetch_optional(&state.pool)
            .await?
            .flatten()
            .unwrap_or(false);
    if !plan_active && !(plan_draft && tenant_is_test) {
        return Err(AppError::Conflict(format!(
            "'{plan_name}' is retired, so it cannot be assigned: the customer's billing screen \
             would not list the plan they are on. Re-activate it on the Plans table first, then \
             assign it."
        )));
    }

    // AGENCY DOWNGRADE GUARD (kanban t_c311b10d, Duet 01MAWPQ4 note 174): an account may not be
    // moved to a plan whose client cap is below the client accounts it already holds. Remove
    // (archive) clients first — the roster is never silently truncated.
    let new_max_clients: Option<i32> =
        sqlx::query_scalar("SELECT max_client_accounts FROM plans WHERE id = $1")
            .bind(plan_id)
            .fetch_optional(&state.pool)
            .await?
            .flatten();
    if let Some(cap) = new_max_clients {
        let held: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM agency_clients WHERE tenant_id = $1 AND status <> 'archived'",
        )
        .bind(tenant_id)
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0);
        if held > cap as i64 {
            return Err(AppError::Conflict(format!(
                "This account holds {held} client accounts, so it cannot move to '{plan_name}', \
                 which allows {cap}. Archive clients first, then change the plan."
            )));
        }
    }

    // ONE row per tenant is the invariant this upsert relies on (kanban t_f5494ad5): the conflict
    // target `(tenant_id)` resolves against `tenant_plans_tenant_id_key`, the unique constraint the
    // live database was missing — without it this statement aborted with Postgres 42P10 and the
    // panel's action answered 500 for every caller (migrations/000020_tenant_plans_one_row_per_tenant.sql
    // restores it). The statement itself lives in `seat_plan_for_tenant` so this panel action and the
    // paid-checkout seat (kanban t_3c97243d) cannot drift apart; the panel names the cycle, hence
    // `Some(billing_cycle)`.
    // WHAT THE WORKSPACE IS LEAVING — read before the swap, so the customer is only told about a plan
    // that actually moved (2026-11-12).
    let previous_slug = current_plan_slug(&state.pool, tenant_id).await;
    seat_plan_for_tenant(&state, tenant_id, plan_id, Some(billing_cycle)).await?;
    // The plan the workspace now sits on, read back from the row rather than assumed from the request.
    let new_slug = current_plan_slug(&state.pool, tenant_id).await;

    // Credit the referring affiliate if this is a paid-plan assignment.
    attribute_plan_upgrade(&state, tenant_id, plan_id).await;

    // THE AFFILIATE'S DASHBOARD BADGE, Free -> Upgraded (kanban t_c3d379c8). The money event above
    // credits the partner; this is the STATUS half, which travels separately because a dashboard
    // must not claim an upgrade that has not happened. This console action is the ONLY door an
    // operator can use on an installation with no payment provider (measured: zero
    // `payment_providers` rows ever), so without this line the badge could never move for a
    // MissedCall account however the plan was sold. Best effort by design — the sender logs and
    // returns, so a flagship that is down never fails the seat that is already committed.
    if let Some(slug) = new_slug.as_deref() {
        crate::affiliate_provision::notify_user_upgraded(&state.pool, tenant_id, slug).await;
    }

    // TELL THE CUSTOMER THEY WERE MOVED (2026-11-12). With no payment provider on this install the
    // operator's click IS the purchase, and it used to be silent. Best effort: the plan is written.
    let (notified, notify_reason) =
        notify_plan_change(&state.pool, tenant_id, plan_id, previous_slug.as_deref()).await;

    Ok(Json(json!({
        "message": "Plan assigned to account",
        "plan_slug": new_slug,
        "notified": notified,
        "notify_reason": notify_reason,
    })))
}

#[cfg(test)]
mod swallow_proof {
    //! t_08faed51: `attribute_plan_upgrade` used to run its two lookups behind
    //! `.ok().flatten()`, so a DB failure returned silently instead of logging. Its only
    //! live caller (`admin_assign_plan`) writes `tenant_plans` first, and no lock can
    //! block this lookup without blocking that write, so the failure is forced here
    //! against a Postgres that genuinely refuses the connection.
    use super::*;
    use crate::handlers::swallow_tests::{capture, dead_pool, test_state};

    #[test]
    fn attribute_plan_upgrade_logs_a_failed_plan_lookup() {
        let (_out, log) = capture(|| {
            let state: AppState = test_state();
            async move {
                attribute_plan_upgrade(&state, Uuid::nil(), Uuid::nil()).await;
            }
        });
        assert!(
            log.contains("attribute_plan_upgrade: plan lookup failed"),
            "the failed lookup must be logged: {log}"
        );
    }

    #[test]
    fn attribute_plan_upgrade_old_shape_was_silent() {
        // control leg: the exact pre-fix expression on the same dead pool.
        let (plan, log) = capture(|| {
            let pool = dead_pool();
            async move {
                let p: Option<(String, Option<f64>)> =
                    sqlx::query_as("SELECT name, price_monthly::float8 FROM plans WHERE id = $1")
                        .bind(Uuid::nil())
                        .fetch_optional(&pool)
                        .await
                        .ok()
                        .flatten();
                p
            }
        });
        assert!(
            plan.is_none(),
            "control: the pre-fix shape returned None for a failed query"
        );
        assert!(
            !log.contains("attribute_plan_upgrade"),
            "control: the pre-fix shape logged nothing at all: {log}"
        );
    }
}
