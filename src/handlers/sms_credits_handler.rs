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
    // CALL-MINUTE METER (migration 000123, kanban t_823a85fe): the same read carries the month's
    // included call minutes, the metered usage from `call_logs` and the $0.03/min overage, so the
    // Plan & Billing screen reads the whole meter from ONE answer. `billing_ready` is the same till
    // truth GET /sms/credits/packs reports, so the overage line never claims money was collected.
    let call_minutes = crate::call_minutes::summary(&state.pool, tenant_id, Utc::now()).await?;
    let mut cm =
        serde_json::to_value(&call_minutes).map_err(|e| AppError::Internal(e.to_string()))?;
    let billing_ready =
        crate::handlers::checkout_handler::get_active_provider(&state.pool, "stripe")
            .await
            .ok()
            .flatten()
            .map(|p| !p["api_key"].as_str().unwrap_or("").trim().is_empty())
            .unwrap_or(false);
    if let Some(obj) = cm.as_object_mut() {
        obj.insert("billing_ready".to_string(), json!(billing_ready));
    }
    if let Some(obj) = v.as_object_mut() {
        obj.insert("success".to_string(), json!(true));
        obj.insert("call_minutes".to_string(), cm);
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
/// `/credits/threshold`, `/credits/packs`, `/credits/packs/checkout` under `/api/v1/sms`); only the
/// operator router is nested on its own, at `/api/v1/admin/sms` by `routes.rs`:
///
///   GET  /api/v1/admin/sms/credits             — balances, below-threshold flagged
///   POST /api/v1/admin/sms/credits/run-grants  — apply this month's grant for every workspace
pub fn admin_router() -> Router<AppState> {
    Router::new()
        .route("/credits", GET(admin_list_sms_credits))
        .route("/credits/run-grants", POST(admin_run_sms_grants))
}

// ── paid credit packs — the approved overage (David 2026-12-25, Muse bus 9563) ───────────────────

/// GET /api/v1/sms/credits/packs — the paid top-up packs offered on Plan & Billing, the approved
/// overage rate, and whether this installation can actually take a card payment right now.
///
/// The packs and the rate are DATA (`admin_settings.sms_credit_packs` / `sms_overage`), so the
/// screen never hardcodes a price. `payment_ready` is the truth about the till: this install has
/// ZERO `payment_providers` rows today, so a purchase answers a plain sentence instead of a dead
/// card button (ARCHITECTURE 4.17).
pub async fn get_credit_packs(
    State(state): State<AppState>,
    Extension(_claims): Extension<Claims>,
) -> Result<Json<Value>, AppError> {
    let packs = sms_wallet::credit_packs(&state.pool)
        .await
        .map_err(AppError::Internal)?;
    let (text_cents, call_cents) = sms_wallet::overage_rates(&state.pool).await;
    let payment_ready =
        crate::handlers::checkout_handler::get_active_provider(&state.pool, "stripe")
            .await
            .ok()
            .flatten()
            .map(|p| !p["api_key"].as_str().unwrap_or("").trim().is_empty())
            .unwrap_or(false);
    Ok(Json(json!({
        "success": true,
        "packs": packs,
        "overage": { "text_credit_cents": text_cents, "call_minute_cents": call_cents },
        "payment_ready": payment_ready,
    })))
}

#[derive(Debug, Deserialize)]
pub struct CreditPackCheckoutInput {
    pub pack_id: String,
}

/// POST /api/v1/sms/credits/packs/checkout — {"pack_id": "pack_500"}.
///
/// Answers `{checkout_url}` when a Stripe checkout session was created, or `{checkout_url: null,
/// error: "<plain sentence>"}` (200, the till pattern this app already uses) when no card payment
/// provider is configured, the pack is unknown, or Stripe refused. NEVER charges by itself and
/// NEVER credits by itself: the credits are added only by the verified `checkout.session.completed`
/// webhook (`checkout_handler::handle_checkout_completed` → `sms_wallet::complete_credit_pack`).
pub async fn checkout_credit_pack(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(body): Json<CreditPackCheckoutInput>,
) -> Result<Json<Value>, AppError> {
    let pack = sms_wallet::credit_packs(&state.pool)
        .await
        .map_err(AppError::Internal)?
        .into_iter()
        .find(|p| p.id == body.pack_id.trim());

    let Some(pack) = pack else {
        return Ok(Json(json!({
            "success": false,
            "checkout_url": Value::Null,
            "error": "That credit pack is not available."
        })));
    };

    let api_key = crate::handlers::checkout_handler::get_active_provider(&state.pool, "stripe")
        .await
        .ok()
        .flatten()
        .and_then(|p| p["api_key"].as_str().map(str::to_string))
        .unwrap_or_default();
    let api_key = api_key.trim().to_string();
    if api_key.is_empty() {
        tracing::warn!(
            tenant = %claims.aid,
            pack = %pack.id,
            "text-credit pack REFUSED: no active stripe provider"
        );
        return Ok(Json(json!({
            "success": false,
            "checkout_url": Value::Null,
            "pack": pack,
            "error": "Buying extra text credits is not available yet — card payment is not switched on for this installation. Nothing was charged. Please contact support."
        })));
    }

    let base_url = crate::auth::account_claim::APP_URL;
    let success_url = format!("{base_url}/dashboard/#billing?purchase=success");
    let cancel_url = format!("{base_url}/dashboard/#billing?purchase=cancelled");
    let amount = format!("{:.2}", pack.price_cents as f64 / 100.0);
    let params = [
        ("mode", "payment"),
        ("payment_method_types[]", "card"),
        ("line_items[0][price_data][currency]", "usd"),
        (
            "line_items[0][price_data][unit_amount]",
            &pack.price_cents.to_string(),
        ),
        (
            "line_items[0][price_data][product_data][name]",
            &format!("Text credits — {}", pack.label),
        ),
        ("line_items[0][quantity]", "1"),
        ("success_url", &success_url),
        ("cancel_url", &cancel_url),
        ("metadata[tenant_id]", &claims.aid.to_string()),
        ("metadata[credit_pack_id]", &pack.id),
        ("metadata[credits]", &pack.credits.to_string()),
    ];

    let api_base =
        std::env::var("STRIPE_API_BASE").unwrap_or_else(|_| "https://api.stripe.com".to_string());
    let resp = reqwest::Client::new()
        .post(format!("{api_base}/v1/checkout/sessions"))
        .header("Authorization", format!("Bearer {api_key}"))
        .form(&params)
        .send()
        .await;

    match resp {
        Ok(r) if r.status().is_success() => {
            let json: Value = r
                .json()
                .await
                .map_err(|e| AppError::Internal(e.to_string()))?;
            let stripe_session_id = json["id"].as_str().unwrap_or("").to_string();
            let checkout_url = json["url"].as_str().unwrap_or("").to_string();
            if stripe_session_id.is_empty() || checkout_url.is_empty() {
                return Ok(Json(json!({
                    "success": false,
                    "checkout_url": Value::Null,
                    "error": "No charge was made — the payment processor did not open a checkout page. Please try again."
                })));
            }
            sqlx::query(
                "INSERT INTO checkout_sessions \
                    (id, tenant_id, user_id, provider_type, provider_session_id, purchasable_type, \
                     amount, currency, status, metadata, created_at, updated_at) \
                 VALUES ($1, $2, $3, 'stripe', $4, 'credit_pack', $5::numeric, 'USD', 'pending', $6::jsonb, NOW(), NOW())",
            )
            .bind(Uuid::new_v4())
            .bind(claims.aid)
            .bind(claims.sub)
            .bind(&stripe_session_id)
            .bind(&amount)
            .bind(json!({
                "credit_pack_id": pack.id,
                "credits": pack.credits,
                "price_cents": pack.price_cents,
                "tenant_id": claims.aid,
            }))
            .execute(&state.pool)
            .await?;
            Ok(Json(json!({
                "success": true,
                "checkout_url": checkout_url,
                "session_id": stripe_session_id,
                "pack": pack
            })))
        }
        Ok(r) => {
            let status = r.status();
            tracing::warn!(tenant = %claims.aid, %status, "text-credit pack: Stripe refused the checkout");
            Ok(Json(json!({
                "success": false,
                "checkout_url": Value::Null,
                "error": "No charge was made — the payment processor did not accept the checkout request. Please try again later."
            })))
        }
        Err(e) => {
            tracing::warn!(tenant = %claims.aid, error = %e, "text-credit pack: Stripe unreachable");
            Ok(Json(json!({
                "success": false,
                "checkout_url": Value::Null,
                "error": "No charge was made — the payment processor could not be reached. Please try again later."
            })))
        }
    }
}
