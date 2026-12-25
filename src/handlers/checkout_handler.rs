//! Payment provider management & checkout session creation.
//!
//! Endpoints:
//! - GET    /api/v1/payment-providers          (list configured providers, keys masked)
//! - POST   /api/v1/payment-providers          (create/update — super admin only)
//! - DELETE /api/v1/payment-providers/{provider_type} (remove — super admin only)
//! - POST   /api/v1/payment-providers/{provider_type}/test  (check a key against the provider
//!   with one READ-ONLY call; a supplied key is never stored, never logged, never echoed)
//!   — kanban t_7bdfcc4a
//! - POST   /api/v1/checkout/create            (create a Stripe/PayPal checkout session)
//! - GET    /api/v1/checkout/status            (what this installation can actually sell: a
//!   provider armed with a usable key, or an active plan carrying its own hosted payment page)
//!   — kanban t_93214280
//! - GET    /api/v1/checkout/sessions          (list checkout sessions for this tenant)
//! - POST   /api/v1/webhooks/stripe            (Stripe webhook receiver — no auth)
//! - POST /api/v1/webhooks/paypal            (PayPal webhook receiver — no bearer auth, but the
//!   `paypal-transmission-sig` signature IS verified before dispatch; unconfigured -> 503)

use axum::{
    extract::{Json, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Extension,
};
use base64::{engine::general_purpose, Engine as _};
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::checkout_rails::{self, Offer, Rail};
use crate::config::Claims;
use crate::email;
use crate::error::AppError;
use crate::security::email_addr;
use crate::security::payment_provider_secrets as provider_secrets;
use crate::state::AppState;
use crate::validation::{check_len, max};

type ApiResult<T> = Result<T, AppError>;

// ──────────────────────────────────────────────
// Admin: Payment Provider CRUD
// ──────────────────────────────────────────────

/// GET /api/v1/payment-providers
/// List all configured payment providers (keys masked)
pub async fn list_payment_providers(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    let rows = sqlx::query(
        r#"SELECT id, provider_type, label, is_active,
                  CASE WHEN api_key_encrypted IS NOT NULL AND api_key_encrypted != '' THEN 'configured' ELSE 'not_configured' END as key_status,
                  COALESCE(publishable_key, '') as publishable_key,
                  api_key_encrypted, webhook_secret_encrypted,
                  is_test_mode, config, created_at, updated_at
           FROM payment_providers
           ORDER BY provider_type ASC"#,
    )
    .fetch_all(&state.pool)
    .await?;

    let providers: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<Uuid,_>("id").map(|u| u.to_string()).unwrap_or_default(),
                "provider_type": r.try_get::<&str,_>("provider_type").unwrap_or(""),
                "label": r.try_get::<&str,_>("label").unwrap_or(""),
                "is_active": r.try_get::<bool,_>("is_active").unwrap_or(false),
                "key_status": r.try_get::<&str,_>("key_status").unwrap_or("not_configured"),
                // At-rest posture of the SAVED credential, measured off the ciphertext COLUMN and
                // never off the decrypted value (kanban t_d1fcda7e). `key_status` says a credential
                // is configured; it does NOT say the copy in the database is encrypted, and this
                // panel promised "stored encrypted" as a flat claim until 2026-10-16. The raw
                // columns are selected so the SAME `is_encrypted` predicate the write path seals
                // with decides this, instead of a second copy of the prefix literal. The webhook
                // secret had no status field at all before this.
                "api_key_set": r.try_get::<&str,_>("key_status").map(|s| s == "configured").unwrap_or(false),
                "api_key_sealed": crate::security::provider_key_crypto::is_encrypted(
                    r.try_get::<&str,_>("api_key_encrypted").unwrap_or("")),
                "webhook_secret_set": !r.try_get::<&str,_>("webhook_secret_encrypted").unwrap_or("").trim().is_empty(),
                "webhook_secret_sealed": crate::security::provider_key_crypto::is_encrypted(
                    r.try_get::<&str,_>("webhook_secret_encrypted").unwrap_or("")),
                "publishable_key": r.try_get::<&str,_>("publishable_key").unwrap_or(""),
                "is_test_mode": r.try_get::<bool,_>("is_test_mode").unwrap_or(true),
                "config": r.try_get::<Value,_>("config").unwrap_or(json!({})),
                "created_at": r.try_get::<chrono::DateTime<chrono::Utc>,_>("created_at")
                    .map(|t| t.to_rfc3339()).unwrap_or_default(),
                "updated_at": r.try_get::<chrono::DateTime<chrono::Utc>,_>("updated_at")
                    .map(|t| t.to_rfc3339()).unwrap_or_default(),
            })
        })
        .collect();

    Ok(Json(json!({"providers": providers})))
}

/// Gate rule 5d (class 14): the provider UPDATE must be a COMPLETE compile-time literal. Two
/// optional fields (api_key, webhook_secret) mean exactly 4 texts; the old code assembled them with
/// `String::from` + `push_str` and computed the placeholder indices by hand. The four literals below
/// carry the same bind order and the same parameter indices as that builder, so the text PostgreSQL
/// receives is byte-identical (pinned in `provider_update_sql_tests`, re-proved on the wire).
const UPD_PROVIDER_NO_SECRETS: &str = "UPDATE payment_providers SET label = $1, is_active = $2, is_test_mode = $3, publishable_key = $4, config = $5, updated_at = NOW() WHERE id = $6";
const UPD_PROVIDER_API_KEY: &str = "UPDATE payment_providers SET label = $1, is_active = $2, is_test_mode = $3, publishable_key = $4, config = $5, updated_at = NOW(), api_key_encrypted = $6 WHERE id = $7";
const UPD_PROVIDER_WEBHOOK: &str = "UPDATE payment_providers SET label = $1, is_active = $2, is_test_mode = $3, publishable_key = $4, config = $5, updated_at = NOW(), webhook_secret_encrypted = $6 WHERE id = $7";
const UPD_PROVIDER_BOTH: &str = "UPDATE payment_providers SET label = $1, is_active = $2, is_test_mode = $3, publishable_key = $4, config = $5, updated_at = NOW(), api_key_encrypted = $6, webhook_secret_encrypted = $7 WHERE id = $8";

/// POST /api/v1/payment-providers
/// Create or update a payment provider configuration (super admin only)
pub async fn upsert_payment_provider(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(req): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    // Platform-admin only, through the ONE definition of that set (kanban t_92ec2f21) — the class
    // gate in `auth_middleware` already fronts `/api/v1/payment-providers`, and the panel that
    // calls this action (admin.missedcallrespondr.com, schema section "2. Payment Providers") is
    // handed to a platform admin. The old inline `role != "super_admin"` made the panel's own
    // action dead for every live role (live census: 2 x admin, 23 x account_owner — no super_admin).
    if !crate::auth::middleware::is_platform_admin(&claims.role) {
        return Err(AppError::Unauthorized(
            "Only platform admins can manage payment providers".into(),
        ));
    }

    let provider_type = req
        .get("provider_type")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            AppError::BadRequest(
                "provider_type is required (stripe, paypal, square, paddle)".into(),
            )
        })?;

    if !["stripe", "paypal", "square", "paddle"].contains(&provider_type) {
        return Err(AppError::BadRequest(
            "Invalid provider_type. Must be stripe, paypal, square, or paddle".into(),
        ));
    }

    let label = req.get("label").and_then(|v| v.as_str()).unwrap_or("");
    let is_active = req
        .get("is_active")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let is_test_mode = req
        .get("is_test_mode")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let publishable_key = req
        .get("publishable_key")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let config = req.get("config").cloned().unwrap_or(json!({}));
    let api_key = req.get("api_key").and_then(|v| v.as_str()).unwrap_or("");
    let webhook_secret = req
        .get("webhook_secret")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    // THE MASKED ROUND-TRIP (measured live 2026-11-07 on FunnelSwift; see
    // `provider_key_crypto::is_mask_like`). Every credential on this screen is displayed to the
    // operator as a masked preview, and re-saving that preview used to replace the REAL credential
    // with it — the screen then looks unchanged while the integration is dead. A preview now means
    // what an empty field already means on the four UPDATE arms below: keep the stored credential.
    // On the create arm, where a key is mandatory, it is refused by name instead of stored.
    let stored_creds: Option<(String, String)> = sqlx::query_as(
        "SELECT COALESCE(api_key_encrypted,''), COALESCE(webhook_secret_encrypted,'') \
           FROM payment_providers WHERE provider_type = $1",
    )
    .bind(provider_type)
    .fetch_optional(&state.pool)
    .await?;
    let has_stored_key = stored_creds
        .as_ref()
        .map(|(k, _)| !k.trim().is_empty())
        .unwrap_or(false);
    let has_stored_secret = stored_creds
        .as_ref()
        .map(|(_, s)| !s.trim().is_empty())
        .unwrap_or(false);
    let key_kept = crate::security::provider_key_crypto::is_mask_like(api_key);
    let secret_kept = crate::security::provider_key_crypto::is_mask_like(webhook_secret);
    if key_kept && !has_stored_key {
        return Err(AppError::BadRequest(
            "That is the masked preview of a saved key, not the key itself — paste the full credential."
                .into(),
        ));
    }
    if secret_kept && !has_stored_secret {
        return Err(AppError::BadRequest(
            "That is the masked preview of a saved signing secret, not the secret itself — paste the full webhook signing secret."
                .into(),
        ));
    }
    // Empty == "keep the stored credential" on the write arms below, so the preview maps to empty.
    let api_key = if key_kept { "" } else { api_key };
    let webhook_secret = if secret_kept { "" } else { webhook_secret };

    // Seal both credentials BEFORE either is bound (the class of kanban t_6104de65, this app's
    // instance). Migration 000010 named these columns after an encryption promise ("Encrypted API
    // credentials (encrypted-at-rest via app-layer encryption)") that this write path never kept:
    // the raw request value went straight into `api_key_encrypted` and `webhook_secret_encrypted`,
    // so a Stripe secret key (which can charge cards) and the endpoint's webhook signing secret
    // (which alone decides whether an anonymous POST /api/v1/webhooks/stripe completes a checkout)
    // sat in the clear at rest, readable by anyone holding a dump, a backup or a read-only SQL
    // grant.
    //
    // `seal_for_write` returns an empty value unchanged — that is the "not submitted" signal the
    // four UPDATE arms below key on — and returns an already sealed value byte-identical, so a
    // masked round-trip cannot double-wrap the credential into an outer envelope the receiver would
    // then use as its HMAC key. A missing master key fails the request instead of storing plaintext
    // (the app's standing fail-closed rule).
    let api_key_sealed = provider_secrets::seal_for_write(&state.pool, api_key).await?;
    let webhook_secret_sealed =
        provider_secrets::seal_for_write(&state.pool, webhook_secret).await?;

    // `provider_type` is already refused unless it is one of four literals (all far shorter than
    // the column), so only the two free-text bounded columns need a length guard: `label` and
    // `publishable_key` are both VARCHAR(255) and answered 500 on a long value before kanban
    // t_dd7be032. Checked before the provider SELECT below.
    check_len("label", label, max::PAYMENT_PROVIDERS_LABEL)?;
    check_len(
        "publishable_key",
        publishable_key,
        max::PAYMENT_PROVIDERS_PUBLISHABLE_KEY,
    )?;

    // Check if provider already exists
    let existing =
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM payment_providers WHERE provider_type = $1")
            .bind(provider_type)
            .fetch_optional(&state.pool)
            .await?;

    if let Some(provider_id) = existing {
        // Update — only overwrite api_key/webhook_secret if provided
        let query = match (api_key.is_empty(), webhook_secret.is_empty()) {
            (false, false) => UPD_PROVIDER_BOTH,
            (false, true) => UPD_PROVIDER_API_KEY,
            (true, false) => UPD_PROVIDER_WEBHOOK,
            (true, true) => UPD_PROVIDER_NO_SECRETS,
        };

        let mut q = sqlx::query(query)
            .bind(label)
            .bind(is_active)
            .bind(is_test_mode)
            .bind(publishable_key)
            .bind(&config);

        if !api_key.is_empty() {
            q = q.bind(&api_key_sealed);
        }
        if !webhook_secret.is_empty() {
            q = q.bind(&webhook_secret_sealed);
        }
        q = q.bind(provider_id);

        q.execute(&state.pool).await?;

        Ok(Json(json!({
            "status": "updated",
            "provider_type": provider_type,
            "message": "Payment provider updated"
        })))
    } else {
        // Insert
        if api_key.is_empty() {
            return Err(AppError::BadRequest(
                "api_key is required when creating a new provider".into(),
            ));
        }

        sqlx::query(
            r#"INSERT INTO payment_providers
               (provider_type, label, is_active, api_key_encrypted, webhook_secret_encrypted,
                publishable_key, config, is_test_mode)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8)"#,
        )
        .bind(provider_type)
        .bind(label)
        .bind(is_active)
        .bind(&api_key_sealed)
        .bind(&webhook_secret_sealed)
        .bind(publishable_key)
        .bind(&config)
        .bind(is_test_mode)
        .execute(&state.pool)
        .await?;

        Ok(Json(json!({
            "status": "created",
            "provider_type": provider_type,
            "message": "Payment provider created"
        })))
    }
}

/// DELETE /api/v1/payment-providers/{provider_type}
/// Remove a payment provider configuration (super admin only)
pub async fn delete_payment_provider(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path(provider_type): Path<String>,
) -> ApiResult<impl IntoResponse> {
    // Platform-admin only, through the ONE definition of that set (kanban t_92ec2f21) — the class
    // gate in `auth_middleware` already fronts `/api/v1/payment-providers`, and the panel that
    // calls this action (admin.missedcallrespondr.com, schema section "2. Payment Providers") is
    // handed to a platform admin. The old inline `role != "super_admin"` made the panel's own
    // action dead for every live role (live census: 2 x admin, 23 x account_owner — no super_admin).
    if !crate::auth::middleware::is_platform_admin(&claims.role) {
        return Err(AppError::Unauthorized(
            "Only platform admins can manage payment providers".into(),
        ));
    }

    let result = sqlx::query("DELETE FROM payment_providers WHERE provider_type = $1")
        .bind(&provider_type)
        .execute(&state.pool)
        .await?;

    if result.rows_affected() == 0 {
        return Err(AppError::NotFound(format!(
            "Payment provider '{}' not found",
            provider_type
        )));
    }

    Ok(Json(
        json!({"status": "deleted", "provider_type": provider_type}),
    ))
}

// ──────────────────────────────────────────────
// Checkout Session Creation
// ──────────────────────────────────────────────

/// The value `plans.payment_provider` holds on a tier that is not sold through a provider (the Free
/// tier, and any tier the operator has not wired up yet). It is a placeholder, never a provider
/// name — see the refusal this produced before 2026-10-19: "No active none provider configured".
const NO_PROVIDER_SENTINEL: &str = "none";

/// A normalised provider name, or `None` when the recorded value names no provider at all.
///
/// Pure on purpose: the rule is what stopped an internal placeholder reaching a buyer's screen, so
/// it is pinned by `provider_sentinel_tests` without needing a database. Trimming and lower-casing
/// happen in one place, which also makes the provider lookup case-insensitive.
fn recorded_provider(raw: &str) -> Option<String> {
    let value = raw.trim().to_ascii_lowercase();
    if value.is_empty() || value == NO_PROVIDER_SENTINEL {
        None
    } else {
        Some(value)
    }
}

/// Every provider_type this install has switched on, ordered so the choice is deterministic.
///
/// The fallback for a plan whose own `payment_provider` is the [`NO_PROVIDER_SENTINEL`]: with
/// exactly one active provider there is no ambiguity about what the customer meant, and the
/// checkout proceeds instead of refusing forever. With zero or several, the caller refuses rather
/// than guessing which account the money should reach.
pub(crate) async fn active_provider_types(pool: &sqlx::PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        "SELECT provider_type FROM payment_providers \
         WHERE is_active = true ORDER BY provider_type",
    )
    .fetch_all(pool)
    .await
}

/// WHICH RAILS THIS INSTALL CAN ACTUALLY TAKE MONEY ON, right now.
///
/// A `payment_providers` row is not enough: the row must also carry a usable credential, because a
/// rail is "offered" only if pressing its button would reach a processor that can charge. That is
/// the whole gate behind ARCHITECTURE 4.17's "do not ship a card button that cannot take money" —
/// and, symmetrically, PayPal is not quoted at list while it is the ONLY rail, because a 5% rise
/// with no cheaper way to pay is a price rise, not a discount.
///
/// The rail is derived from the provider SLOT, never from its brand: every configured processor
/// that is not the PayPal slot puts card money on the card rail.
async fn offered_rails(pool: &sqlx::PgPool) -> Result<Offer, sqlx::Error> {
    let mut offer = Offer::default();
    for provider_type in active_provider_types(pool).await? {
        let usable = matches!(
            get_active_provider(pool, &provider_type).await,
            Ok(Some(p)) if !p["api_key"].as_str().unwrap_or("").trim().is_empty()
        );
        if !usable {
            continue;
        }
        if provider_type == "paypal" {
            offer.paypal = true;
        } else {
            offer.card = true;
        }
    }
    Ok(offer)
}

/// The processor a CARD sale rides: the plan's own choice when it names one that can charge,
/// otherwise the single armed card processor. Several armed with nothing to choose between them
/// answers `None` — the sale refuses rather than guessing which account the money should reach.
async fn card_provider_for(
    pool: &sqlx::PgPool,
    plan_id: Option<Uuid>,
) -> Result<Option<String>, sqlx::Error> {
    let mut usable: Vec<String> = Vec::new();
    for provider_type in active_provider_types(pool).await? {
        if provider_type == "paypal" {
            continue;
        }
        if matches!(
            get_active_provider(pool, &provider_type).await,
            Ok(Some(p)) if !p["api_key"].as_str().unwrap_or("").trim().is_empty()
        ) {
            usable.push(provider_type);
        }
    }
    if usable.len() == 1 {
        return Ok(usable.pop());
    }
    if usable.is_empty() {
        return Ok(None);
    }
    if let Some(pid) = plan_id {
        let named: Option<String> = sqlx::query_scalar::<_, Option<String>>(
            "SELECT payment_provider FROM plans WHERE id = $1",
        )
        .bind(pid)
        .fetch_optional(pool)
        .await?
        .flatten();
        if let Some(named) = named.filter(|n| usable.contains(n)) {
            return Ok(Some(named));
        }
    }
    Ok(None)
}

/// WHICH RAIL THE BUYER CHOSE — or the refusal that says one must be chosen.
///
/// No cookie, no remembered preference, no default: on a two-rail till a purchase that does not say
/// how it is paying is refused in words, before anything is created. On a single-rail install the
/// one rail is implied (there is nothing to choose), and naming the other one is refused rather
/// than silently re-routed to a processor that cannot take it.
fn resolve_rail(req: &Value, offer: Offer) -> Result<Option<Rail>, AppError> {
    const CHOOSE: &str = "Choose how you are paying — by card, or with PayPal — then try again. \
                          Nothing was charged.";
    let raw = req
        .get("rail")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let named = Rail::parse(raw);
    if !raw.is_empty() && named.is_none() {
        // A processor name is not a way to pay, and neither is anything else invented.
        return Err(AppError::BadRequest(CHOOSE.into()));
    }
    if offer.dual() {
        return named
            .map(Some)
            .ok_or_else(|| AppError::BadRequest(CHOOSE.into()));
    }
    match named {
        Some(rail) if offer.offered().contains(&rail) => Ok(Some(rail)),
        Some(_) => Err(AppError::BadRequest(
            "That way of paying is not open on this install right now, so nothing was charged. \
             Use the way of paying shown on the Plans screen."
                .into(),
        )),
        None => Ok(offer.single()),
    }
}

/// Get active payment provider configuration
pub(crate) async fn get_active_provider(
    pool: &sqlx::PgPool,
    provider_type: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT id, provider_type, api_key_encrypted, publishable_key,
                  webhook_secret_encrypted, config, is_test_mode
           FROM payment_providers
           WHERE provider_type = $1 AND is_active = true
           LIMIT 1"#,
    )
    .bind(provider_type)
    .fetch_optional(pool)
    .await?;

    // Open both credentials after reading (the class of kanban t_6104de65): the columns hold
    // ciphertext at rest (`enc:v1:` + base64, see `crate::security::payment_provider_secrets`) and
    // every caller uses the value AGAINST the provider — `api_key` is the secret key handed to
    // Stripe / PayPal, `webhook_secret` is the HMAC key `verify_stripe_signature` recomputes a
    // delivery's signature with and the id a PayPal delivery is verified against — so the open
    // happens HERE, at the single read choke point, and never returns ciphertext to a caller.
    // A legacy plaintext row is passed through unchanged; an unopenable value becomes empty, leaving
    // the receivers on their documented not-configured arms instead of using the envelope as if it
    // were the secret.
    let Some(r) = row else {
        return Ok(None);
    };

    let api_key_stored: Option<String> = r.try_get("api_key_encrypted").unwrap_or(None);
    let webhook_secret_stored: Option<String> =
        r.try_get("webhook_secret_encrypted").unwrap_or(None);

    Ok(Some(json!({
        "id": r.try_get::<Uuid,_>("id").map(|u| u.to_string()).unwrap_or_default(),
        "provider_type": r.try_get::<&str,_>("provider_type").unwrap_or(""),
        "api_key": provider_secrets::open_for_use(
            pool,
            provider_secrets::API_KEY_COLUMN,
            api_key_stored.as_deref().unwrap_or(""),
        ).await,
        "publishable_key": r.try_get::<Option<&str>,_>("publishable_key").unwrap_or(None).unwrap_or(""),
        "webhook_secret": provider_secrets::open_for_use(
            pool,
            provider_secrets::WEBHOOK_SECRET_COLUMN,
            webhook_secret_stored.as_deref().unwrap_or(""),
        ).await,
        "is_test_mode": r.try_get::<bool,_>("is_test_mode").unwrap_or(true),
    })))
}

/// Read a request header as a `&str`, `""` when it is absent or not valid UTF-8. Header names
/// are matched case-insensitively by `HeaderMap`.
fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

/// Clip an upstream response body for a single log line. Bodies come from a third party and can be
/// arbitrarily long (or echo our own request), so they never reach the log whole and newlines
/// never break the one-line-per-event format.
fn clip_for_log(raw: &str, max: usize) -> String {
    let flat = raw.replace(['\n', '\r'], " ");
    if flat.chars().count() <= max {
        flat
    } else {
        let head: String = flat.chars().take(max).collect();
        format!("{}…(truncated)", head)
    }
}

/// What PayPal's `verify-webhook-signature` call needs: the REST app credentials for Basic auth,
/// the webhook id the signature must verify against, and a log-only label for where the credentials
/// came from. No value in here is ever logged.
struct PaypalVerifyConfig {
    client_id: String,
    client_secret: String,
    webhook_id: String,
    source: &'static str,
}

/// Resolve the receiver's verification configuration, or `None` when PayPal is genuinely not
/// configured. Order:
///
/// 1. webhook id: `PAYPAL_WEBHOOK_ID` (config), then the `webhook_secret` of an ACTIVE `paypal`
///    row in `payment_providers` — the field the shipped admin console's *Payment providers* panel
///    writes, so enabling PayPal needs no redeploy;
/// 2. credentials: that same row's `api_key_encrypted` as `client_id:client_secret` (exactly the
///    value the checkout leg hands to PayPal as Basic auth), then the optional `PAYPAL_CLIENT_ID` /
///    `PAYPAL_CLIENT_SECRET` env pair.
///
/// A database error propagates — it is never collapsed into "not configured", because that would
/// turn a transient DB failure into a permanent 503 that looks like a config problem.
async fn paypal_verify_config(state: &AppState) -> Result<Option<PaypalVerifyConfig>, AppError> {
    let provider = get_active_provider(&state.pool, "paypal").await?;
    let row_api_key = provider
        .as_ref()
        .map(|p| p["api_key"].as_str().unwrap_or("").to_string())
        .unwrap_or_default();
    let row_webhook_id = provider
        .as_ref()
        .map(|p| {
            p["webhook_secret"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string()
        })
        .unwrap_or_default();

    let (client_id, client_secret, source) = match row_api_key.split_once(':') {
        Some((id, secret)) if !id.is_empty() && !secret.is_empty() => {
            (id.to_string(), secret.to_string(), "payment_providers")
        }
        _ => {
            let env_id = std::env::var("PAYPAL_CLIENT_ID").unwrap_or_default();
            let env_secret = std::env::var("PAYPAL_CLIENT_SECRET").unwrap_or_default();
            if env_id.is_empty() || env_secret.is_empty() {
                return Ok(None);
            }
            (env_id, env_secret, "env")
        }
    };

    let env_webhook_id = state.config.paypal_webhook_id.trim().to_string();
    let webhook_id = if env_webhook_id.is_empty() {
        row_webhook_id
    } else {
        env_webhook_id
    };
    if webhook_id.is_empty() {
        return Ok(None);
    }

    Ok(Some(PaypalVerifyConfig {
        client_id,
        client_secret,
        webhook_id,
        source,
    }))
}

/// GET /api/v1/checkout/status
///
/// WHAT THIS INSTALLATION CAN ACTUALLY SELL, answered from the same resolution the sale uses
/// (kanban t_93214280). Until this route existed the customer's Plan & Billing screen carried an
/// "Upgrade to <plan>" button on every paid tier and learned that the install cannot take a payment
/// only AFTER the press, from a refusal: `payment_providers` holds ZERO rows here, so
/// [`create_checkout_session`] could only ever refuse. The screen now asks the till as the view
/// opens and offers the ask-our-team path (the same `plan_request` ticket the refusal arms file)
/// instead of a purchase that cannot be completed.
///
/// THE TILL'S TWO RAILS AS DATA — which rails can take money on this install RIGHT NOW, what each
/// button says, the pinned discount sentence, and every sellable tier's two prices as ready-to-print
/// lines. Read by `checkout_status` below AND by the MCP tool (card t_fe4d0e10), so a machine reads
/// exactly what the screen prints and the two doors cannot drift.
pub(crate) async fn rails_summary(pool: &sqlx::PgPool) -> Result<(Value, Vec<Value>), AppError> {
    let offer = offered_rails(pool).await.unwrap_or_default();
    let rail_rows = sqlx::query(
        "SELECT slug, round(COALESCE(price_monthly, 0) * 100)::bigint AS monthly_cents \
           FROM plans WHERE is_active = true \
          ORDER BY price_monthly ASC NULLS LAST, name ASC",
    )
    .fetch_all(pool)
    .await?;
    let rail_prices: Vec<Value> = rail_rows
        .iter()
        .map(|r| {
            let monthly = r.try_get::<i64, _>("monthly_cents").unwrap_or(0);
            let card = checkout_rails::sale(Rail::Card, monthly, offer);
            let paypal = checkout_rails::sale(Rail::Paypal, monthly, offer);
            let (card_line_raw, list_line) = checkout_rails::rail_lines(Rail::Card, &card);
            // `rail_lines` always names the discount, because that is what the card tile's sentence
            // is FOR. The sentence is a claim about money, so a served line carries it only when both
            // rails are live (the card price really is 5% below the list price PayPal charges). On a
            // single-rail install the two numbers are equal and the line carries the price alone —
            // the same rule `discount_copy` follows, measured on the live install before this fix
            // (it served "$199.00 — 5% off when you pay by card" with discount_cents = 0).
            let card_line = if offer.dual() {
                card_line_raw
            } else {
                checkout_rails::money(card.charged_cents)
            };
            json!({
                "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
                "monthly_cents": monthly,
                "card_cents": card.charged_cents,
                "list_cents": card.list_cents,
                "discount_cents": card.discount_cents,
                "paypal_cents": paypal.charged_cents,
                // What the two buttons say, exactly. The page shows these, it does not build them.
                "card_line": card_line,
                "list_line": list_line,
                "paypal_line": checkout_rails::rail_lines(Rail::Paypal, &paypal).0,
            })
        })
        .collect();
    let rails = json!({
        "card": offer.card,
        "paypal": offer.paypal,
        "dual": offer.dual(),
        "card_button": checkout_rails::CARD_BUTTON,
        "paypal_button": checkout_rails::PAYPAL_BUTTON,
        "discount_copy": if offer.dual() { checkout_rails::CARD_DISCOUNT_COPY } else { "" },
    });
    Ok((rails, rail_prices))
}

/// WHAT A MACHINE READS (the MCP door's rails half, card t_fe4d0e10): the same two rails the till
/// offers, and the two prices per sellable tier. A rail reads `false` when pressing it could not
/// take money — never `true` because a provider row merely exists.
pub async fn mcp_rails(pool: &sqlx::PgPool) -> Result<Value, AppError> {
    let (rails, rail_prices) = rails_summary(pool).await?;
    Ok(json!({
        "rails": rails,
        "rail_prices": rail_prices,
    }))
}

/// Two arms can complete a sale, and NEITHER is assumed: a provider ARMED with a usable key (read
/// through [`get_active_provider`], so the screen and the till cannot disagree), or a plan carrying
/// its OWN hosted payment page (COUNTED through [`is_hosted_payment_url`]). It fails CLOSED and
/// quietly: an unreadable credential answers `can_purchase: false` rather than 500ing the screen.
pub async fn checkout_status(
    State(state): State<AppState>,
    Extension(_claims): Extension<Claims>,
) -> ApiResult<Json<Value>> {
    // The provider a plan checkout would use. The column carries the sentinel `none` on a tier that
    // names no provider, which the sale resolves to the install's single active provider — and
    // refuses to guess between several (see the ladder in [`create_checkout_session`]).
    let plan_provider = sqlx::query_scalar::<_, Option<String>>(
        "SELECT payment_provider FROM plans \
         WHERE is_active = true AND (price_monthly > 0 OR price_yearly > 0) \
         ORDER BY sort_order ASC, slug LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await?
    .flatten();
    let choice: Option<String> = match plan_provider.as_deref().and_then(recorded_provider) {
        Some(named) => Some(named),
        None => match active_provider_types(&state.pool).await?.as_slice() {
            [only] => Some(only.clone()),
            // None, or several with nothing to choose between them: the sale REFUSES rather than
            // guessing which account the money should reach, so this must not claim a provider.
            _ => None,
        },
    };
    let provider_type = choice.clone().unwrap_or_else(|| "stripe".to_string());

    let (configured, reason) = match choice {
        None => (false, Some("payment_provider_not_configured")),
        Some(provider_type) => match get_active_provider(&state.pool, &provider_type).await {
            Ok(Some(p)) if !p["api_key"].as_str().unwrap_or("").trim().is_empty() => (true, None),
            Ok(Some(_)) => (false, Some("payment_provider_key_missing")),
            Ok(None) => (false, Some("payment_provider_not_configured")),
            Err(e) => {
                tracing::error!("checkout/status: provider credential could not be read: {e:?}");
                (false, Some("payment_provider_key_unreadable"))
            }
        },
    };

    // Tiers the operator has already given a hosted payment page. COUNTED, never assumed: the
    // column is operator-typed.
    let links: Vec<String> = sqlx::query_scalar(
        "SELECT COALESCE(BTRIM(purchase_url), '') FROM plans WHERE is_active = true",
    )
    .fetch_all(&state.pool)
    .await?;
    let sellable_links = links
        .iter()
        .filter(|u| is_hosted_payment_url(u.as_str()))
        .count();

    // CONTRACT PARITY (2026-11-16): this route answered configured/reason/provider_type/
    // sellable_links/can_purchase/payment_instructions but NOT `upgrade_path` or `provider`, while
    // every sibling app answers both (FunnelSwift's own comment on this route calls `upgrade_path` a
    // fleet contract). A console or cross-app page written against the fleet's shape read `undefined`
    // here and fell back to the checkout branch by default, on an install whose till can only file a
    // request. The three values are the siblings' own, against THIS app's ladder
    // (`is_hosted_payment_url` is the till's predicate, so this cannot promise a hand-off the sale
    // would refuse). Additive: every key this route answered before keeps its value.
    let can_purchase = configured || sellable_links > 0;
    let upgrade_path = if configured {
        "checkout"
    } else if sellable_links > 0 {
        "payment_link"
    } else {
        "request"
    };

    // TWO RAILS AT THE TILL (ARCHITECTURE 4.17). Which ways of paying can take money on this install
    // right now, the pinned customer-facing sentence, and every sellable tier's two prices as
    // ready-to-print lines. The console prints these strings verbatim, so a page cannot word the
    // discount differently from the server — and no gateway name appears in any of them.
    // Read through `rails_summary`, the same function the MCP tool answers with (card t_fe4d0e10).
    let (rails, rail_prices) = rails_summary(&state.pool).await?;

    Ok(Json(json!({
        "configured": configured,
        "reason": reason,
        // The provider this install would charge through, named the way the siblings name it.
        "provider": provider_type.clone(),
        "provider_type": provider_type,
        "upgrade_path": upgrade_path,
        "sellable_links": sellable_links,
        // A sale can complete on either arm `create_checkout_session` implements.
        "can_purchase": can_purchase,
        // THE TWO RAILS: offered only where the button can actually take money. With one rail the
        // till quotes a single price (today's) and these lines carry no discount copy.
        "rails": rails,
        "rail_prices": rail_prices,
        // HOW TO PAY (2026-11-16). With no provider row the till answers `request`, so a press files
        // a plan request — and until this field existed nothing in the product told the buyer where
        // to send the money. The operator's own words, empty when he has written none (feature off).
        "payment_instructions": crate::billing_instructions::load(&state.pool)
            .await
            .unwrap_or_default(),
    })))
}

/// POST /api/v1/checkout/create
/// Create a Stripe/PayPal checkout session
pub async fn create_checkout_session(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(req): Json<Value>,
) -> ApiResult<Response> {
    let tenant_id: Uuid = claims.aid;
    let user_id: Uuid = claims.sub;

    let purchasable_type = req
        .get("purchasable_type")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::BadRequest("purchasable_type is required".into()))?;

    // The TIER the buyer pressed, when this is a plan checkout. Read here so the no-provider
    // refusals below can record the ask (see `record_checkout_plan_request`).
    let requested_plan_id = if purchasable_type == "plan" {
        req.get("purchasable_id")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok())
    } else {
        None
    };

    // ── A PLAN CAN BE SOLD WITHOUT AN API KEY (2026-10-24) ──────────────────────────────────────
    // `plans.purchase_url` is a hosted payment page the OPERATOR pastes into the plan (a Stripe
    // Payment Link, a PayPal button, anything that takes the money). The column has existed since
    // the plans table shipped and `admin plans` now writes it, but nothing read it at the till — so
    // on this install, whose `payment_providers` holds ZERO rows, every press on Upgrade could only
    // ever be refused even when the operator already had a working way to be paid. A plan that
    // carries a link is SELLABLE: hand the buyer to it, and STILL file the ask, because a hosted
    // page tells this installation nothing — the workspace is seated when the operator resolves the
    // ticket, never by a redirect.
    //
    // Read ONCE here and consulted at every place the provider ladder dead-ends below; the provider
    // arms keep precedence, because a configured provider is a real checkout with a session id a
    // webhook can confirm, which is strictly better than a hand-off.
    let payment_link = if purchasable_type == "plan" {
        hosted_payment_link(&state.pool, requested_plan_id).await
    } else {
        None
    };

    // The money and the ask are read BEFORE the ladder: the hand-off arm needs them, and `amount`
    // was already a hard requirement of this route (400 "amount is required") wherever it sat.
    let amount = req
        .get("amount")
        .and_then(|v| v.as_f64())
        .ok_or_else(|| AppError::BadRequest("amount is required".into()))?;
    let currency = req
        .get("currency")
        .and_then(|v| v.as_str())
        .unwrap_or("USD");
    let purchasable_id = req
        .get("purchasable_id")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok());
    // ── ONE TERM: MONTH-TO-MONTH, CANCEL ANYTIME (David, 2026-12-01) ─────────────────────────────
    // This product is sold month-to-month only. A self-serve purchase therefore records
    // `billing_cycle = monthly`, and an annual ask is REFUSED by name instead of being quietly
    // seated as something else: there is no annual term and no lock-in to sell. The plan row still
    // carries a yearly price (operator data written by the admin panel), which is why the refusal
    // points at the monthly figure rather than claiming the catalogue has no such column.
    match req.get("billing_cycle").and_then(|v| v.as_str()) {
        None => {}
        Some(raw) => {
            let want = raw.trim().to_ascii_lowercase();
            if matches!(
                want.as_str(),
                "year" | "yearly" | "annual" | "annually" | "yr"
            ) {
                return Err(AppError::BadRequest(
                    "This plan is sold month-to-month only — you are charged each month and can \
                     cancel any time, with no annual term and no minimum commitment. Nothing was \
                     charged; reload the Plans screen and choose the monthly price."
                        .into(),
                ));
            }
            if !matches!(want.as_str(), "" | "month" | "monthly" | "mo") {
                return Err(AppError::BadRequest(format!(
                    "billing_cycle must be \"month\" — every plan here is sold month-to-month \
                     only. Got \"{want}\". Nothing was charged."
                )));
            }
        }
    }
    let billing_cycle = "monthly".to_string();
    let mut metadata = req.get("metadata").cloned().unwrap_or(json!({}));
    // The term rides on the session so the payment that settles it seats the plan with the term the
    // buyer chose (`deliver_credentials` reads it back) and so the operator's queue shows it.
    if !metadata.is_object() {
        metadata = json!({});
    }
    if let Some(obj) = metadata.as_object_mut() {
        obj.insert("billing_cycle".into(), json!(billing_cycle));
    }

    // ── THE PRICE CHARGED IS THE CATALOGUE'S, NOT THE CALLER'S (2026-10-25) ─────────────────────
    // MEASURED 2026-10-25 on this live app: this handler took `amount` from the REQUEST BODY and
    // handed it to the provider as the line item (`create_stripe_session`: `unit_amount =
    // amount * 100`), so a workspace could POST `amount: 1` against the $199 Enterprise tier and —
    // the moment an operator configures a key — be charged $1 for it. The paid-session arm seats
    // the plan from the session's `purchasable_id` WITHOUT comparing what was paid, so the cheap
    // session would deliver the plan. Proven live here: a probe plan priced 199 carrying a hosted
    // payment page accepted `amount: 1` (200) and RECORDED `1.00` in `checkout_sessions`. The
    // server had no opinion on the price it was selling at.
    //
    // Every sibling app has one: FunnelSwift derives the amount from the plan row, ADASwift reads
    // `plan_price`, IncentiveSwift documents that the caller's amount "is echoed on a refusal and
    // never trusted as the amount", and WorkflowSwift REFUSES a mismatched amount by name. This
    // app was the last one charging what the buyer asked.
    //
    // A plan checkout must name either the tier's monthly price or its yearly price — both are the
    // catalogue's own numbers, so a future annual button keeps working — and anything else is
    // refused BEFORE a session row is written or a provider is called. A non-plan purchase keeps
    // the caller's amount: this route sells nothing else here, and inventing a price for those
    // would be the same mistake in reverse. A tier with NO price is left to the ladder below, which
    // already answers that case in its own words.
    // ── THE RAIL IS CHOSEN AT THE TILL (ARCHITECTURE 4.17) ──────────────────────────────────────
    // Nothing is remembered and nothing is defaulted. The rails this install may offer are the ones
    // that can take money right now; with both armed the buyer picks one on every purchase.
    let offer = offered_rails(&state.pool).await?;
    let rail = resolve_rail(&req, offer)?;
    // What the chosen rail charges, computed below from the catalogue. `None` means the purchase
    // carries no catalogue price of its own (not a plan), so the caller's amount stands.
    let mut sale_prices: Option<checkout_rails::Prices> = None;

    if purchasable_type == "plan" {
        if let Some(pid) = requested_plan_id {
            // CENTS, straight out of the NUMERIC column, so the plan price never passes through a
            // binary float on its way to a charge, a list price or a discount.
            let catalogue: Option<(String, i64, i64)> = sqlx::query_as(
                "SELECT name, round(COALESCE(price_monthly, 0) * 100)::bigint, \
                        round(COALESCE(price_yearly, 0) * 100)::bigint \
                   FROM plans WHERE id = $1",
            )
            .bind(pid)
            .fetch_optional(&state.pool)
            .await?;
            if let Some((plan_name, monthly_cents, yearly_cents)) = catalogue {
                // The amounts a catalogue figure can legitimately arrive as at the till: today's
                // price (what the card rail charges) and — only when both rails are on offer — the
                // list price (what PayPal charges).
                let accepted = |cents: i64| -> Vec<i64> {
                    let p = checkout_rails::sale(rail.unwrap_or(Rail::Card), cents, offer);
                    if offer.dual() {
                        vec![p.charged_cents, p.list_cents]
                    } else {
                        vec![p.charged_cents]
                    }
                };
                let near_any = |cents: i64| {
                    accepted(cents)
                        .iter()
                        .any(|c| (amount - *c as f64 / 100.0).abs() <= 0.005)
                };
                // The TERM decides which catalogue figure the amount is judged against. A yearly ask
                // is priced from `price_yearly` and refused by name when the tier carries none — the
                // buyer is never sold a year at the monthly rate, and never at a rate they typed.
                let (term_cents, term_label, other_cents, other_label) =
                    if billing_cycle == "yearly" {
                        (yearly_cents, "a year", monthly_cents, "a month")
                    } else {
                        (monthly_cents, "a month", yearly_cents, "a year")
                    };
                if term_cents > 0 {
                    let prices =
                        checkout_rails::sale(rail.unwrap_or(Rail::Card), term_cents, offer);
                    if !near_any(term_cents) {
                        // The refusal names BOTH prices when both are on offer, so a buyer who sent
                        // the list price on the wrong button is told which number is which.
                        let cost = if offer.dual() {
                            format!(
                                "costs ${:.2} by card ({} off the ${:.2} list price) or ${:.2} with PayPal",
                                prices.charged_cents as f64 / 100.0,
                                checkout_rails::CARD_DISCOUNT_COPY,
                                prices.list_cents as f64 / 100.0,
                                prices.list_cents as f64 / 100.0
                            )
                        } else {
                            format!("costs ${:.2}", prices.charged_cents as f64 / 100.0)
                        };
                        return Err(AppError::BadRequest(format!(
                            "The {plan_name} plan {cost} for {term_label} — the request asked for \
                             ${amount:.2}. Nothing was charged; please reload the Plans screen and \
                             try again."
                        )));
                    }
                    sale_prices = Some(prices);
                } else if other_cents > 0 && near_any(other_cents) {
                    // No price for the chosen term, but the other term IS priced: say so, instead of
                    // selling a term this tier does not carry.
                    return Err(AppError::BadRequest(format!(
                        "The {plan_name} plan has no {billing_cycle} price — it is sold at \
                         {:.2} for {other_label}. Nothing was charged; choose that term \
                         on the Plans screen.",
                        other_cents as f64 / 100.0
                    )));
                } else if !near_any(monthly_cents) && !near_any(yearly_cents) {
                    let priced_cents = if monthly_cents > 0 {
                        monthly_cents
                    } else {
                        yearly_cents
                    };
                    if priced_cents > 0 {
                        return Err(AppError::BadRequest(format!(
                            "The {plan_name} plan costs {:.2} — the request asked for \
                             {amount:.2}. Nothing was charged; please reload the Plans screen and \
                             try again.",
                            priced_cents as f64 / 100.0
                        )));
                    }
                }
            }
        }
    }

    // WHAT IS ACTUALLY CHARGED: the number this handler computed from the catalogue and the rail,
    // never the number the buyer typed. Every arm below — provider line item, session row, refusal
    // record — reads the amount from here.
    let amount = match sale_prices {
        Some(p) => p.charged_cents as f64 / 100.0,
        None => amount,
    };

    // Resolve payment provider: THE RAIL DECIDES FIRST, then explicit > plan's payment_provider >
    // error. A card sale never rides the PayPal slot and a PayPal sale never rides a card processor.
    let rail_provider: Option<String> = match rail {
        Some(Rail::Paypal) => Some("paypal".to_string()),
        Some(Rail::Card) => match card_provider_for(&state.pool, requested_plan_id).await? {
            Some(p) => Some(p),
            None => {
                return Err(AppError::ServiceUnavailable(
                    "Card payments are not set up on this install right now, so nothing was \
                     charged. Choose PayPal instead, or ask the platform team to switch card \
                     payments on."
                        .into(),
                ))
            }
        },
        None => None,
    };
    let provider_type = if let Some(from_rail) = rail_provider {
        from_rail
    } else if let Some(pt) = req.get("provider_type").and_then(|v| v.as_str()) {
        pt.to_string()
    } else if purchasable_type == "plan" {
        if let Some(pid) = requested_plan_id {
            match sqlx::query_scalar::<_, Option<String>>(
                "SELECT payment_provider FROM plans WHERE id = $1",
            )
            .bind(pid)
            .fetch_optional(&state.pool)
            .await?
            .flatten()
            {
                Some(stored) => stored,
                // The plan names NO provider at all (a NULL column). Before 2026-10-24 this was a
                // hard 400 even on a plan carrying its own hosted payment page — one of the two
                // places the ladder dead-ended without ever looking at `purchase_url`.
                None => {
                    return match payment_link {
                        Some(url) => Ok(hand_off_to_payment_link(
                            &state,
                            tenant_id,
                            user_id,
                            PaymentLinkHandOff {
                                plan_id: Some(pid),
                                amount,
                                currency,
                                metadata: &metadata,
                                url,
                            },
                        )
                        .await
                        .into_response()),
                        None => Err(AppError::BadRequest(
                            "No provider_type specified and plan has no payment_provider set"
                                .into(),
                        )),
                    };
                }
            }
        } else {
            return Err(AppError::BadRequest(
                "purchasable_id is required for plan checkout".into(),
            ));
        }
    } else {
        return Err(AppError::BadRequest(
            "provider_type is required (stripe, paypal)".into(),
        ));
    };

    // A plan carries the sentinel `none` in `payment_provider` when it is not sold through a
    // provider (the Free tier, and any tier the operator has not wired up yet). Handing that value
    // to the provider lookup produced the refusal the BUYER read on Plan & Billing — the live
    // string "No active none provider configured" (measured 2026-10-19 in a real browser on
    // app.missedcallrespondr.com). Two things were wrong with it: `none` is an internal
    // placeholder, not a provider, and the sentence blames the install for a plan that simply is
    // not on sale. `none`/empty now means "no provider chosen for this plan": fall back to the
    // install's one active provider, and when there is none, refuse in words a customer can act
    // on — the console offers the hand-off request on any refusal that names a provider.
    let provider_type = match recorded_provider(&provider_type) {
        Some(named) => named,
        None => match active_provider_types(&state.pool).await?.as_slice() {
            [only] => only.clone(),
            _ => {
                // Neither a plan-level provider nor exactly one install-wide provider. A plan that
                // carries its own hosted payment page is still sellable: hand the buyer to it.
                if let Some(url) = payment_link {
                    return Ok(hand_off_to_payment_link(
                        &state,
                        tenant_id,
                        user_id,
                        PaymentLinkHandOff {
                            plan_id: requested_plan_id,
                            amount,
                            currency,
                            metadata: &metadata,
                            url,
                        },
                    )
                    .await
                    .into_response());
                }
                let plan_request = record_checkout_plan_request(
                    &state.pool,
                    tenant_id,
                    requested_plan_id,
                    "no payment provider is connected on this installation",
                    true,
                    &billing_cycle,
                )
                .await;
                return Ok(no_provider_refusal(plan_request).into_response());
            }
        },
    };

    // ── WHAT THIS SALE CARRIES ──────────────────────────────────────────────────────────────────
    // The rail, the list price and the discount are decided HERE, once, so the session row and any
    // refusal row written below can never disagree about what was on offer or what was charged.
    let charged_cents = (amount * 100.0).round() as i64;
    let rail_label = rail
        .map(Rail::as_str)
        .unwrap_or(if provider_type == "paypal" {
            Rail::Paypal.as_str()
        } else {
            Rail::Card.as_str()
        });
    let (list_cents, discount_cents) = match sale_prices {
        Some(p) => (p.list_cents, p.discount_cents),
        None => (charged_cents, 0),
    };

    // `plans` has no thank_you_url column (checked against the live DB): the request's own
    // success_url wins, otherwise every plan falls back to the shared thank-you page.
    let success_url = req
        .get("success_url")
        .and_then(|v| v.as_str())
        .map(|url| url.to_string())
        .unwrap_or_else(|| "/thank-you.html".to_string());

    let cancel_url = req
        .get("cancel_url")
        .and_then(|v| v.as_str())
        .unwrap_or("/");

    // The address a paid signup will later be minted under: `deliver_credentials` reads
    // `metadata.customer_email` back out of `checkout_sessions` and creates the tenant/user from it.
    // Refuse a malformed one HERE — before any provider session exists, so nothing is charged against
    // an account that could never be reached (kanban t_54b1ffab). Absent metadata is fine; this route
    // is also used by existing customers who already have an account.
    if let Some(raw) = metadata.get("customer_email").and_then(|v| v.as_str()) {
        email_addr::normalize(raw).map_err(AppError::Unprocessable)?;
    }

    // Get the active provider config
    let provider = match get_active_provider(&state.pool, &provider_type).await? {
        Some(p) => p,
        None => {
            // The plan names a provider this installation has no ACTIVE row for, so nothing here
            // can charge: a plan carrying its own hosted payment page is still sellable, and the
            // hand-off (with the ask) is the answer. A provider row that CAN charge never reaches
            // this arm — it was returned by `get_active_provider` above and keeps precedence.
            if let Some(url) = payment_link {
                return Ok(hand_off_to_payment_link(
                    &state,
                    tenant_id,
                    user_id,
                    PaymentLinkHandOff {
                        plan_id: requested_plan_id,
                        amount,
                        currency,
                        metadata: &metadata,
                        url,
                    },
                )
                .await
                .into_response());
            }
            // The purchase cannot start, so the ask is recorded before the buyer is refused.
            let plan_request = record_checkout_plan_request(
                &state.pool,
                tenant_id,
                requested_plan_id,
                &format!("no active {provider_type} provider is configured"),
                true,
                &billing_cycle,
            )
            .await;
            return Ok(no_provider_refusal(plan_request).into_response());
        }
    };

    let api_key = provider["api_key"].as_str().unwrap_or("").to_string();
    if api_key.is_empty() {
        // The row exists but holds no usable key, so this installation still cannot charge: the
        // plan's own hosted payment page is the sale (the same call as the two arms above).
        if let Some(url) = payment_link {
            return Ok(hand_off_to_payment_link(
                &state,
                tenant_id,
                user_id,
                PaymentLinkHandOff {
                    plan_id: requested_plan_id,
                    amount,
                    currency,
                    metadata: &metadata,
                    url,
                },
            )
            .await
            .into_response());
        }
        let plan_request = record_checkout_plan_request(
            &state.pool,
            tenant_id,
            requested_plan_id,
            &format!("the configured {provider_type} provider has no API key"),
            true,
            &billing_cycle,
        )
        .await;
        return Ok(no_provider_refusal(plan_request).into_response());
    }

    // ── A CONFIGURED PROVIDER THAT REFUSES MUST NOT LOSE THE SALE (2026-11-21) ────────────────
    // Both arms below used to end in a bare `?`, so a provider that was REACHED and REFUSED (a
    // wrong/expired/revoked key, a provider outage) propagated its own sentence straight to the
    // BUYER and left NOTHING on record: no plan request, no receipt, no operator alert. The ladder
    // above already files the ask on its no-provider arms (`no_provider_refusal`); this is the same
    // promise for the arm that did reach a provider. Same class closed in FunnelSwift (d9f10d8),
    // WorkflowSwift (2aaea45) and ADASwift (d41d4ad). The provider's text stays in the LOG, where
    // the operator who can fix the credential reads it — never in the buyer's body.
    // ── AFFILIATE ATTRIBUTION (kanban t_784354d0, contract §"At checkout") ─────────────────────
    // Read from the ACCOUNT at charge time, once, so the two rails cannot disagree about who
    // referred this sale. An unattributed account sends NEITHER gateway field.
    //
    // The two facts ride `metadata`, which is already the object both session builders receive and
    // the row this checkout is recorded with — so the sale record and the gateway agree by
    // construction, and neither builder needs a new argument for it.
    let attribution =
        crate::affiliate_provision::attribution_for_checkout(&state.pool, tenant_id).await?;
    if let Some((affiliate_id, app_slug)) = attribution.as_ref() {
        if let Some(obj) = metadata.as_object_mut() {
            obj.insert("merchant_defined_field_1".into(), json!(affiliate_id));
            obj.insert("merchant_defined_field_2".into(), json!(app_slug));
        }
    }

    let provider_session = match provider_type.as_str() {
        "stripe" => match create_stripe_session(
            &api_key,
            amount,
            currency,
            purchasable_type,
            &success_url,
            cancel_url,
            &metadata,
        )
        .await
        {
            Ok(session) => session,
            Err(e) => {
                return Ok(refuse_provider_failure(
                    &state,
                    RefusedCheckout {
                        tenant_id,
                        user_id,
                        plan_id: requested_plan_id,
                        purchasable_type,
                        purchasable_id,
                        amount,
                        currency,
                        billing_cycle: &billing_cycle,
                        provider_type: &provider_type,
                        metadata: &metadata,
                        rail: rail_label,
                        list_cents,
                        discount_cents,
                    },
                    &e,
                )
                .await
                .into_response())
            }
        },
        "paypal" => match create_paypal_session(
            &api_key,
            amount,
            currency,
            purchasable_type,
            &success_url,
            cancel_url,
            &metadata,
        )
        .await
        {
            Ok(session) => session,
            Err(e) => {
                return Ok(refuse_provider_failure(
                    &state,
                    RefusedCheckout {
                        tenant_id,
                        user_id,
                        plan_id: requested_plan_id,
                        purchasable_type,
                        purchasable_id,
                        amount,
                        currency,
                        billing_cycle: &billing_cycle,
                        provider_type: &provider_type,
                        metadata: &metadata,
                        rail: rail_label,
                        list_cents,
                        discount_cents,
                    },
                    &e,
                )
                .await
                .into_response())
            }
        },
        _ => {
            return Err(AppError::BadRequest(format!(
                "Checkout not supported for provider type: {}",
                provider_type
            )))
        }
    };

    let provider_session_id = provider_session["id"].as_str().unwrap_or("");
    let checkout_url = provider_session["url"].as_str().unwrap_or("");

    // Store the checkout session in our database
    // THE SALE RECORD carries the rail and the discount, not just the amount — so a later
    // reconciliation can answer "what did this PayPal customer pay, and why" from the row itself,
    // without re-deriving a percentage from a catalogue price that may have moved since.
    let session_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO checkout_sessions
           (id, tenant_id, user_id, provider_type, provider_session_id,
            purchasable_type, purchasable_id, amount, currency, status, metadata,
            rail, list_amount, discount_amount)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'pending', $10, $11, $12, $13)"#,
    )
    .bind(session_id)
    .bind(tenant_id)
    .bind(user_id)
    .bind(&provider_type)
    .bind(provider_session_id)
    .bind(purchasable_type)
    .bind(purchasable_id)
    .bind(amount)
    .bind(currency)
    .bind(&metadata)
    .bind(rail_label)
    // CENTS OUT OF THE CATALOGUE, DOLLARS INTO THE ROW: `amount` is NUMERIC dollars and
    // `checkout_sessions_amounts_add_up` holds (list - discount = amount) in that same unit, so
    // binding the integer cents made every sale row violate the constraint. Converted once here,
    // exactly as ADASwift binds it.
    .bind(list_cents as f64 / 100.0)
    .bind(discount_cents as f64 / 100.0)
    .execute(&state.pool)
    .await?;

    Ok(Json(json!({
        "session_id": session_id.to_string(),
        "provider_session_id": provider_session_id,
        "checkout_url": checkout_url,
        "provider_type": provider_type,
        // The sale's own numbers, in cents, so a client never re-derives the percentage.
        "rail": rail_label,
        "amount_cents": charged_cents,
        "list_cents": list_cents,
        "discount_cents": discount_cents,
    }))
    .into_response())
}

/// Create a Stripe checkout session via Stripe API
async fn create_stripe_session(
    api_key: &str,
    amount: f64,
    currency: &str,
    purchasable_type: &str,
    success_url: &str,
    cancel_url: &str,
    metadata: &Value,
) -> Result<Value, AppError> {
    let client = reqwest::Client::new();

    // Stripe expects amount in cents
    let amount_cents = (amount * 100.0).round() as u64;

    // Build the line item
    let mut line_item = json!({
        "price_data": {
            "currency": currency.to_lowercase(),
            "product_data": {
                "name": format!("{} purchase", purchasable_type.replace('_', " ")),
            },
            "unit_amount": amount_cents,
        },
        "quantity": 1,
    });

    // Add description from metadata if present
    if let Some(desc) = metadata.get("description").and_then(|v| v.as_str()) {
        line_item["price_data"]["product_data"]["description"] = json!(desc);
    }

    let mut body = json!({
        "mode": "payment",
        "success_url": success_url,
        "cancel_url": cancel_url,
        "line_items": [line_item],
        "metadata": metadata.clone(),
    });

    // ── AFFILIATE ATTRIBUTION (kanban t_784354d0, contract §"At checkout") ─────────────────────
    // `merchant_defined_field_1` carries the affiliate and `_2` this app's slug, taken from the
    // metadata the till already filled from the ACCOUNT at charge time. The session-level copy is
    // what this app's own payment webhook reads back when the money lands; the payment-intent copy
    // is what the processor keeps against the charge itself, so a reconciliation long after the
    // session row is gone still names the affiliate. Absent attribution inserts NOTHING: an empty
    // string is a value to some gateways, and a blank merchant reference reads as a real one.
    if let (Some(affiliate_id), Some(app_slug)) = (
        metadata
            .get("merchant_defined_field_1")
            .and_then(|v| v.as_str()),
        metadata
            .get("merchant_defined_field_2")
            .and_then(|v| v.as_str()),
    ) {
        let fields = json!({
            "merchant_defined_field_1": affiliate_id,
            "merchant_defined_field_2": app_slug,
        });
        if let Some(obj) = body.as_object_mut() {
            obj.insert(
                "payment_intent_data".to_string(),
                json!({ "metadata": fields.clone() }),
            );
            if let Some(m) = obj.get_mut("metadata").and_then(|v| v.as_object_mut()) {
                m.insert("merchant_defined_field_1".to_string(), json!(affiliate_id));
                m.insert("merchant_defined_field_2".to_string(), json!(app_slug));
            }
        }
    }

    // Map metadata to Stripe's flat format — all values must be strings
    if let Some(obj) = body["metadata"].as_object_mut() {
        for (_k, v) in obj.iter_mut() {
            if !v.is_string() {
                *v = json!(v.to_string());
            }
        }
    }

    // `STRIPE_API_BASE` overrides the host (default = production, so unset behaviour is
    // byte-identical). The same override the balance probe already honours, so a checkout can be
    // pointed at a stub and the outgoing body — attribution included — inspected end to end.
    let api_base = std::env::var("STRIPE_API_BASE")
        .unwrap_or_else(|_| "https://api.stripe.com".to_string())
        .trim_end_matches('/')
        .to_string();

    let resp = client
        .post(format!("{api_base}/v1/checkout/sessions"))
        .header("Authorization", format!("Bearer {}", api_key))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .form(&to_stripe_form_data(&body))
        .send()
        .await
        .map_err(|e| AppError::Internal(format!("Stripe API error: {}", e)))?;

    let status = resp.status();
    let response_body: Value = resp
        .json()
        .await
        .map_err(|e| AppError::Internal(format!("Failed to parse Stripe response: {}", e)))?;

    if !status.is_success() {
        // The PROVIDER was reached and refused (bad/revoked/mis-scoped key): a failed dependency on
        // another service, not this app breaking. AppError::UpstreamRefused (424) is already this
        // app's answer for a provider refusal and every sibling app's checkout arm uses the 4xx
        // class with Stripe's own sentence; a 500 told the customer the app was broken.
        let error_msg = response_body["error"]["message"]
            .as_str()
            .unwrap_or("Unknown Stripe error");
        return Err(AppError::UpstreamRefused(format!(
            "Stripe refused the checkout session: {}",
            error_msg
        )));
    }

    Ok(json!({
        "id": response_body["id"].as_str().unwrap_or(""),
        "url": response_body["url"].as_str().unwrap_or(""),
    }))
}

/// Create a PayPal order via PayPal REST API
async fn create_paypal_session(
    api_key: &str,
    amount: f64,
    currency: &str,
    _purchasable_type: &str,
    success_url: &str,
    cancel_url: &str,
    metadata: &Value,
) -> Result<Value, AppError> {
    let client = reqwest::Client::new();

    // `PAYPAL_API_BASE` (default = production) is the same override the webhook verifier already
    // reads, so a checkout can be pointed at a sandbox or a stub without a code change.
    let paypal_api_base = std::env::var("PAYPAL_API_BASE")
        .unwrap_or_else(|_| "https://api-m.paypal.com".to_string())
        .trim_end_matches('/')
        .to_string();

    // PayPal requires an access token first
    let token_resp = client
        .post(format!("{paypal_api_base}/v1/oauth2/token"))
        .header(
            "Authorization",
            format!("Basic {}", base64_encode_auth(api_key)),
        )
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body("grant_type=client_credentials")
        .send()
        .await
        .map_err(|e| AppError::Internal(format!("PayPal auth error: {}", e)))?;

    let token_status = token_resp.status();
    let token_body: Value = token_resp
        .json()
        .await
        .map_err(|e| AppError::Internal(format!("Failed to parse PayPal auth response: {}", e)))?;

    // The PROVIDER was reached and refused the credential (bad / revoked / mis-scoped client id or
    // secret): PayPal answers 401 with no `access_token` and its own `error` + `error_description`.
    // Reading only the access token threw those words away and returned a bare 500, which told the
    // operator the app had broken instead of quoting PayPal. Same class as the order-creation arm
    // below: a failed dependency on another service is a 424.
    if !token_status.is_success() {
        let msg = token_body["error_description"]
            .as_str()
            .or_else(|| token_body["error"].as_str())
            .unwrap_or("PayPal refused the credential");
        return Err(AppError::UpstreamRefused(format!(
            "PayPal refused the credential: {}",
            msg
        )));
    }

    let access_token = token_body["access_token"]
        .as_str()
        .ok_or_else(|| AppError::Internal("Failed to get PayPal access token".into()))?;

    // ── AFFILIATE ATTRIBUTION (kanban t_784354d0, contract §"At checkout") ─────────────────────
    // PayPal has no `merchant_defined_field_*`, so the same two facts ride `custom_id` on the
    // purchase unit: `<affiliate id>|<app slug>`. PayPal echoes `custom_id` back on the capture and
    // on the order resource, so the webhook can name the affiliate even if our own session row is
    // lost. Absent attribution OMITS the key entirely — an empty `custom_id` is a malformed one.
    let custom_id = metadata
        .get("merchant_defined_field_1")
        .and_then(|v| v.as_str())
        .map(|affiliate_id| {
            let slug = metadata
                .get("merchant_defined_field_2")
                .and_then(|v| v.as_str())
                .unwrap_or(crate::affiliate_provision::APP_SLUG);
            format!("{affiliate_id}|{slug}")
        });

    // Create the order
    let mut order_body = json!({
        "intent": "CAPTURE",
        "purchase_units": [{
            "amount": {
                "currency_code": currency.to_uppercase(),
                "value": format!("{:.2}", amount),
            }
        }],
        "payment_source": {
            "paypal": {
                "experience_context": {
                    "payment_method_preference": "IMMEDIATE_PAYMENT_REQUIRED",
                    "landing_page": "LOGIN",
                    "user_action": "PAY_NOW",
                    "return_url": success_url,
                    "cancel_url": cancel_url,
                }
            }
        }
    });

    // Only an attributed sale carries `custom_id`; an unattributed one must not send the key at
    // all (PayPal rejects "" on some flows and treats it as a value on others).
    if let Some(custom_id) = custom_id {
        if let Some(unit) = order_body["purchase_units"]
            .as_array_mut()
            .and_then(|units| units.first_mut())
            .and_then(|u| u.as_object_mut())
        {
            unit.insert("custom_id".to_string(), json!(custom_id));
        }
    }

    let order_resp = client
        .post(format!("{paypal_api_base}/v2/checkout/orders"))
        .header("Authorization", format!("Bearer {}", access_token))
        .header("Content-Type", "application/json")
        .header("PayPal-Request-Id", format!("order-{}", Uuid::new_v4()))
        .json(&order_body)
        .send()
        .await
        .map_err(|e| AppError::Internal(format!("PayPal order error: {}", e)))?;

    let order_status = order_resp.status();
    let order_body: Value = order_resp
        .json()
        .await
        .map_err(|e| AppError::Internal(format!("Failed to parse PayPal order response: {}", e)))?;

    if !order_status.is_success() {
        // Same class as the Stripe arm above: the provider answered and refused, so this is a
        // failed dependency (424), not a 500.
        let error_msg = order_body["message"]
            .as_str()
            .or_else(|| order_body["error_description"].as_str())
            .unwrap_or("Unknown PayPal error");
        return Err(AppError::UpstreamRefused(format!(
            "PayPal refused the checkout order: {}",
            error_msg
        )));
    }

    // Get the approval URL from the links
    let approval_url = order_body["links"]
        .as_array()
        .and_then(|links| {
            links
                .iter()
                .find(|l| l["rel"].as_str() == Some("approve"))
                .and_then(|l| l["href"].as_str())
        })
        .unwrap_or("");

    Ok(json!({
        "id": order_body["id"].as_str().unwrap_or(""),
        "url": approval_url,
    }))
}

// ──────────────────────────────────────────────
// Webhook Handlers (public — no auth)
// ──────────────────────────────────────────────

/// Which arm of the Stripe receiver's failure contract fired. `None` means the delivery
/// verified and may be dispatched.
struct StripeRejection {
    /// What the caller is answered with.
    status: StatusCode,
    /// The `reason` in the response body.
    reason: &'static str,
    /// The `payment_webhook_events.status` this arm records. Two distinct values for two
    /// distinct situations: the column could not tell "nothing is configured to verify with"
    /// from "a signature was presented and did not verify" while both were `failed`.
    audit_status: &'static str,
}

/// Stripe's own documented default tolerance for a `t=` stamp, and this receiver's default: a
/// delivery whose stamp is further than this from THIS host's clock is refused even when its HMAC
/// verifies (see `stripe_webhook`, arm 4). Overridable with `STRIPE_WEBHOOK_TOLERANCE_SECS`.
pub const DEFAULT_STRIPE_SIGNATURE_TOLERANCE_SECS: i64 = 300;

/// The two fields of a `Stripe-Signature` header this receiver cares about — `t=` (when the
/// signature was generated) and `v1=` (the HMAC over `"{t}.{body}"`) — read in ONE place so the
/// verifier and the freshness arm can never disagree about which bytes were signed.
fn stripe_signature_parts(signature: &str) -> (Option<&str>, Option<&str>) {
    let mut timestamp = None;
    let mut v1 = None;
    for part in signature.split(',') {
        if let Some(t) = part.strip_prefix("t=") {
            timestamp = Some(t);
        } else if let Some(s) = part.strip_prefix("v1=") {
            v1 = Some(s);
        }
    }
    (timestamp, v1)
}

/// The `t=` stamp as epoch seconds, when the header carries one that is actually a number. `None`
/// means "this delivery gives no usable time" — the freshness arm refuses that too, because a stamp
/// that cannot be read cannot bound anything.
fn stripe_signature_timestamp(signature: &str) -> Option<i64> {
    stripe_signature_parts(signature)
        .0
        .and_then(|t| t.trim().parse::<i64>().ok())
}

/// The Stripe receiver's refusal contract as a pure function of what the deployment holds
/// (`secret`: the active `stripe` row's signing secret, `None` when there is nothing to verify
/// with), what the delivery carried (`signature`: the `Stripe-Signature` header), the verdict of
/// the HMAC check, and — for the freshness arm — the delivery's own `t=` stamp (`signed_at`),
/// this host's clock (`now`) and the tolerated distance between them (`tolerance_secs`).
/// Unit-tested below; see `stripe_webhook` for why each status was chosen.
///
/// The arms are ordered CONFIG → PRESENCE → AUTHENTICITY → FRESHNESS. Freshness is deliberately
/// last: an ancient stamp on a signature that does not verify says nothing (the signature is not
/// genuine, whenever it claims to be from), so the verification arm names it instead. Only a
/// delivery whose HMAC already verified can be called STALE.
fn stripe_rejection(
    secret: Option<&str>,
    signature: &str,
    signature_ok: bool,
    signed_at: Option<i64>,
    now: i64,
    tolerance_secs: i64,
) -> Option<StripeRejection> {
    // Nothing to verify with — the receiver cannot accept ANY event, and that is a state an
    // operator fixes from the admin panel, so asking for a retry is the right call.
    if secret.is_none() {
        return Some(StripeRejection {
            status: StatusCode::SERVICE_UNAVAILABLE,
            reason: "stripe_not_configured",
            audit_status: "not_configured",
        });
    }
    // A genuine Stripe delivery always carries `Stripe-Signature`; without it there is nothing
    // to verify against, and the secret itself is fine, so this gets its own reason.
    if signature.is_empty() {
        return Some(StripeRejection {
            status: StatusCode::SERVICE_UNAVAILABLE,
            reason: "stripe_signature_missing",
            audit_status: "signature_failed",
        });
    }
    if !signature_ok {
        return Some(StripeRejection {
            status: StatusCode::SERVICE_UNAVAILABLE,
            reason: "stripe_signature_verification_failed",
            audit_status: "signature_failed",
        });
    }
    // The signature is genuine, so the only thing left to decide is whether it is STILL GOOD.
    // `t=` is when Stripe generated the pair, and the pair is a bearer credential for exactly
    // these bytes: without this arm the same header+body verifies for ever (t_4754e612). An
    // absolute difference, so a stamp far in the FUTURE — which would extend the window just as
    // far as a stamp in the past — is refused the same way. `signed_at == None` here means the
    // `t=` field verified as part of the payload but is not a number, so this delivery carries no
    // clock to bound: refused, because an unreadable stamp cannot bound anything.
    if signed_at.is_none_or(|t| (now - t).abs() > tolerance_secs) {
        return Some(StripeRejection {
            status: StatusCode::SERVICE_UNAVAILABLE,
            reason: "stripe_signature_timestamp_out_of_tolerance",
            audit_status: "signature_failed",
        });
    }
    None
}

/// POST /api/v1/webhooks/stripe
/// Handle incoming Stripe webhook events.
///
/// Fail CLOSED and LOUD (kanban t_158bf73d, the same class as t_40b77d6a in WorkflowSwift).
/// Closed: nothing that was not verified reaches `handle_checkout_completed` or
/// `mark_session_expired`. The previous shape accepted a delivery whenever the active `stripe`
/// row carried no signing secret OR the request simply carried no `Stripe-Signature` header, so
/// an anonymous `POST {"type":"checkout.session.expired","data":{"object":{"id":…}}}` moved a
/// pending checkout session's status — measured on the pre-fix binary before this change.
/// Loud: no refusal is answered 2xx. Stripe reads 2xx as "delivered" and never retries it, so
/// the old log-and-200 receiver lost the event for good with only a `payment_webhook_events`
/// row as evidence — a lost payment event, which is not a lost login.
///
/// Per-arm contract, with the reason each status was chosen:
///
/// - no active `stripe` row in `payment_providers`, or one with no signing secret stored ->
///   503 `stripe_not_configured`. The receiver is not able to accept events at all and Stripe
///   retries non-2xx with backoff for up to 3 days, so an event that arrives before the
///   endpoint's secret is pasted in the admin panel is delivered again after it is.
/// - a signing secret IS stored and `Stripe-Signature` is absent -> 503
///   `stripe_signature_missing`.
/// - a signing secret IS stored and the signature does not verify -> 503
///   `stripe_signature_verification_failed`.
/// - the signature VERIFIED but the delivery's `t=` stamp is further from this host's clock than
///   the tolerance (or is not a number at all) -> 503
///   `stripe_signature_timestamp_out_of_tolerance`. See the note on WHY this receiver bounds the
///   age of the stamp, below.
///
///   Why 503 here and the 401 that `paypal_webhook` answers for the same-sounding arm: PayPal's
///   verdict is computed by PayPal itself, so `verification_status != "SUCCESS"` is an
///   authoritative third-party statement that the delivery is not a genuine PayPal event and no
///   retry can change that. Stripe's verdict is computed HERE, as an HMAC over a secret this
///   deployment stores, so a mismatch is at least as likely to be OUR misconfiguration — a wrong
///   or stale secret, a rotation the panel has not applied yet — as a forged body, and the two
///   are indistinguishable from the bytes we are handed. Stripe re-signs every retry attempt, so
///   503 is the only answer that lets a repaired secret recover an already-lost receipt; a
///   permanently bad body costs a bounded number of retries (Stripe's own backoff, capped at 3
///   days) and is loud in three places: the ERROR line below, the audit row, and Stripe's
///   dashboard, which flags the endpoint as failing and tells the account owner.
/// - a body that is not JSON -> 400 `Invalid JSON`, kept deliberately AND parsed before
///   verification: a malformed body cannot be a Stripe event whatever the signature says, so 400
///   names the real problem (a proxy or a caller mangling the payload) instead of sending the
///   operator to the signing secret. This arm writes no audit row — there is no event id and no
///   structured body to store — so its record is the ERROR log line plus Stripe's dashboard.
/// - verified -> `200 processed`, and a failure that happens *after* verification (credential
///   delivery) still answers 5xx on purpose, from `handle_checkout_completed`.
///
/// Every refusal except the malformed body records its delivery in `payment_webhook_events` —
/// the only durable record — with a `status` that names WHICH arm fired (`not_configured` vs
/// `signature_failed`) and the reason in `error_message`.
///
/// WHY THIS RECEIVER BOUNDS THE AGE OF THE `t=` STAMP (the fourth arm; kanban t_4754e612, the port
/// of the arm ADASwift DECIDED in t_08628ca6 and WorkflowSwift shipped in t_72a4bcdf — measured
/// here, not assumed, and the alternative "the replay is harmless" was measured and rejected).
///
/// `{t}.{body}` is a bearer credential for exactly those bytes. The HMAC proves the bytes were
/// signed by someone holding the signing secret; it says nothing about WHEN, so before this arm a
/// `Stripe-Signature` header plus its body — captured from a proxy log, a misbehaving client, a
/// stale retry queue, or any endpoint that echoes headers — verified FOR EVER. That is not
/// theoretical on this receiver: MEASURED against the pre-change binary, a correctly-signed
/// `checkout.session.expired` carrying a stamp an hour old was accepted `200 {"status":
/// "processed"}` and flipped a real `pending` row in `checkout_sessions` to `expired` — the replay
/// capability the card described, reproduced on order state. `checkout.session.completed` no-ops
/// once the session has left `pending`, but the dispatch match is a growth point: every event type
/// added to it inherits the full replay. So the "harmless" answer is false today for `expired` and
/// cannot be kept true for tomorrow, and the bound is the smaller change.
///
/// The value is Stripe's own documented default — 300 s, `DEFAULT_STRIPE_SIGNATURE_TOLERANCE_SECS`,
/// overridable with `STRIPE_WEBHOOK_TOLERANCE_SECS` and clamped 30 s..24 h. It is Stripe's default
/// because that is the window their libraries use and any delivery Stripe itself makes lands inside
/// it; a deliberately smaller value would only add ways to refuse a genuine receipt. The comparison
/// is an ABSOLUTE difference, so a stamp far in the future — which would extend the window just as
/// far as a stamp in the past — is refused identically.
///
/// 503, like the other signature arms and for the same reason: this verdict is computed from THIS
/// host's clock, so a stale stamp is at least as likely to be our clock being wrong (or a box with
/// no NTP) as a replay, and the two are indistinguishable from the bytes. Stripe re-signs every
/// retry attempt — that is what makes the HMAC arm recoverable — so a genuine delivery, or one that
/// sat in a queue, verifies on the next attempt with a fresh stamp, while a captured header never
/// can. 401 would assert "not a genuine Stripe event", which we cannot support; 200 would silently
/// lose a receipt we had already refused. It cannot amplify: a forged request gets a 503 for itself
/// and nothing else.
///
/// Freshness is checked AFTER authenticity (`stripe_rejection` orders the arms), so an ancient stamp
/// on a signature that does not verify is reported as `stripe_signature_verification_failed` —
/// nothing is known to be genuine about it, whenever it claims to be from.
///
/// Distinguishable in the audit row without widening migration 000019's CHECK: the arm writes
/// `status = 'signature_failed'` (a signature that did not pass the receiver's contract for THIS
/// delivery) with `error_message = 'stripe_signature_timestamp_out_of_tolerance'`, names itself in
/// the response body, and logs its own ERROR line with the measured age and the tolerance in force —
/// which is also the line to read if EVERY delivery starts landing here: that means this host's
/// clock, not an attack.
pub async fn stripe_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<impl IntoResponse> {
    let event_body: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(e) => {
            tracing::error!(
                "Stripe webhook rejected — the body is not JSON ({}), so it is not a Stripe \
                 event whatever the signature says. Answering 400; no audit row (no event id, \
                 no structured body to store).",
                e
            );
            return Err(AppError::BadRequest(format!("Invalid JSON: {}", e)));
        }
    };

    let event_type = event_body["type"].as_str().unwrap_or("unknown");
    let event_id = event_body["id"].as_str().unwrap_or("");

    // Read per event, never cached: pasting the endpoint's signing secret makes the very next
    // delivery verify, which is what makes the 503 arm recoverable instead of permanent.
    let provider = get_active_provider(&state.pool, "stripe").await?;
    let signature = header_str(&headers, "stripe-signature");
    let secret = provider
        .as_ref()
        .and_then(|p| p["webhook_secret"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let signature_ok = match (secret, signature.is_empty()) {
        (Some(secret), false) => verify_stripe_signature(&body, signature, secret),
        _ => false,
    };
    // The `t=` stamp is only a clock once the HMAC verified (see `stripe_rejection`'s arm order):
    // an ancient stamp on a FORGED signature is just a forged signature. `now` is read once, here,
    // and the tolerance comes from `AppConfig` so a host with a wandering clock can be widened
    // without a rebuild (STRIPE_WEBHOOK_TOLERANCE_SECS).
    let signed_at = stripe_signature_timestamp(signature);
    let now = chrono::Utc::now().timestamp();
    let rejection = stripe_rejection(
        secret,
        signature,
        signature_ok,
        signed_at,
        now,
        state.config.stripe_signature_tolerance_secs,
    );

    // Log the delivery either way — a refusal is evidence and belongs in the audit table.
    let audit_status = match &rejection {
        None => "received",
        Some(r) => r.audit_status,
    };
    sqlx::query(
        r#"INSERT INTO payment_webhook_events
           (provider_type, event_type, event_id, raw_body, headers, status, error_message)
           VALUES ('stripe', $1, $2, $3, $4, $5, $6)"#,
    )
    .bind(event_type)
    .bind(event_id)
    .bind(&event_body)
    .bind(json!({"stripe-signature": signature}))
    .bind(audit_status)
    .bind(rejection.as_ref().map(|r| r.reason))
    .execute(&state.pool)
    .await?;

    if let Some(rejection) = rejection {
        if rejection.audit_status == "not_configured" {
            tracing::error!(
                "Stripe webhook receiver is NOT CONFIGURED — no active 'stripe' row in \
                 payment_providers, or that row carries no signing secret, so no event can be \
                 verified. Answering 503 so Stripe retries (up to 3 days); paste the endpoint's \
                 whsec_… in the admin panel's payment gateways and the retries verify. \
                 event_id={}",
                event_id
            );
        } else if rejection.reason == "stripe_signature_timestamp_out_of_tolerance" {
            // Its own line, because the operator action is different from "the secret is wrong":
            // the HMAC VERIFIED, so the secret is right and only the delivery's clock is off.
            tracing::error!(
                "Stripe webhook REJECTED — stripe_signature_timestamp_out_of_tolerance \
                 (event_id={}, signed_at={:?}, age={:?}s, tolerance={}s): the signature VERIFIED, \
                 so the signing secret is right, but this delivery's `t=` stamp is further from \
                 this host's clock than the tolerance — which is what stops a captured \
                 Stripe-Signature header from verifying for ever. Answering 503 so Stripe retries: \
                 Stripe re-signs every attempt, so a genuine delivery (or one that sat in a queue) \
                 verifies with a fresh stamp on the retry, while a captured header never can. If \
                 EVERY delivery starts landing here, this host's clock is the suspect — fix it, or \
                 widen STRIPE_WEBHOOK_TOLERANCE_SECS (default {}s).",
                event_id,
                signed_at,
                signed_at.map(|t| now - t),
                state.config.stripe_signature_tolerance_secs,
                DEFAULT_STRIPE_SIGNATURE_TOLERANCE_SECS
            );
        } else {
            tracing::error!(
                "Stripe webhook REJECTED — {} (event_id={}). Answering 503 so Stripe retries: if \
                 the stored signing secret is wrong, stale or mid-rotation, the retry is the only \
                 way this receipt is recovered; a forged body just gets retried and refused. \
                 Stripe marks the endpoint failing after repeated non-2xx.",
                rejection.reason,
                event_id
            );
        }
        return Ok((
            rejection.status,
            Json(json!({"status": "rejected", "reason": rejection.reason})),
        ));
    }

    // ── Verified from here on: only now may order state be touched ──
    match event_type {
        "checkout.session.completed" => {
            handle_checkout_completed(&state, &event_body, "stripe").await?;
        }
        "checkout.session.expired" => {
            if let Some(session) = event_body.get("data").and_then(|d| d.get("object")) {
                let provider_session_id = session["id"].as_str().unwrap_or("");
                mark_session_expired(&state.pool, "stripe", provider_session_id).await?;
            }
        }
        _ => {
            sqlx::query("UPDATE payment_webhook_events SET status = 'ignored' WHERE event_id = $1")
                .bind(event_id)
                .execute(&state.pool)
                .await?;
        }
    }

    Ok((StatusCode::OK, Json(json!({"status": "processed"}))))
}

/// POST /api/v1/webhooks/paypal
/// Handle incoming PayPal webhook events.
///
/// Fail closed, in this order, BEFORE anything is written or dispatched:
/// any of the four `paypal-*` transmission headers missing -> 401
/// `missing_paypal_signature_headers`; no webhook id, or no REST credentials to verify with
/// -> 503 `paypal_not_configured` (PayPal is not called; no row is written); PayPal answered
/// our verification call non-2xx -> 401 `paypal_verification_api_error`; the verification call
/// could not complete -> 401 `paypal_verification_unreachable`;
/// `verification_status != "SUCCESS"` -> 401 `signature_verification_failed`.
/// Only a verified event reaches `payment_webhook_events` and `handle_checkout_completed`.
///
/// Why this arm exists at all (kanban t_5cf44e1b): the receiver used to read one header for a
/// log line and then INSERT the caller-supplied JSON and dispatch fulfilment on it, so an
/// anonymous `POST {"event_type":"PAYMENT.CAPTURE.COMPLETED","resource":{"id":…}}` completed a
/// checkout session and reached fulfilment with no signature whatsoever.
pub async fn paypal_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<impl IntoResponse> {
    let event_body: Value = serde_json::from_slice(&body)
        .map_err(|e| AppError::BadRequest(format!("Invalid JSON: {}", e)))?;

    // ── PayPal signature verification (fail closed) ──
    let trans_id = header_str(&headers, "paypal-transmission-id");
    let trans_time = header_str(&headers, "paypal-transmission-time");
    let trans_sig = header_str(&headers, "paypal-transmission-sig");
    let cert_url = header_str(&headers, "paypal-cert-url");

    if trans_id.is_empty() || trans_time.is_empty() || trans_sig.is_empty() || cert_url.is_empty() {
        tracing::error!("PayPal webhook rejected — missing signature headers");
        return Ok((
            StatusCode::UNAUTHORIZED,
            Json(json!({"status": "rejected", "reason": "missing_paypal_signature_headers"})),
        ));
    }

    // Resolve what the signature must be verified against. With no webhook id or no credentials
    // there is nothing to verify with, so the receiver says so (503) instead of answering 200 as
    // if it had processed the event.
    let verify_cfg = match paypal_verify_config(&state).await? {
        Some(cfg) => cfg,
        None => {
            tracing::error!(
                "PayPal webhook receiver is NOT CONFIGURED — no PAYPAL_WEBHOOK_ID and no webhook \
                 id on an active 'paypal' row in payment_providers, or no \
                 PAYPAL_CLIENT_ID/PAYPAL_CLIENT_SECRET and no usable api_key on that row. \
                 Rejecting without calling PayPal (fail closed)."
            );
            return Ok((
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"status": "rejected", "reason": "paypal_not_configured"})),
            ));
        }
    };

    // PayPal verifies against the webhook id it was configured with, so which id is sent is the
    // difference between a real verdict and a blanket 401. PAYPAL_API_BASE is read per request so
    // the leg is sandbox- and test-addressable.
    let paypal_api_base =
        std::env::var("PAYPAL_API_BASE").unwrap_or_else(|_| "https://api-m.paypal.com".to_string());

    let verify_payload = json!({
        "auth_algo": header_str(&headers, "paypal-auth-algo"),
        "cert_url": cert_url,
        "transmission_id": trans_id,
        "transmission_sig": trans_sig,
        "transmission_time": trans_time,
        "webhook_id": verify_cfg.webhook_id,
        "webhook_event": &event_body,
    });

    // Bounded: a webhook task must not hang on a stalled third party. A timeout lands in the
    // transport arm below, which is a rejection, so the failure direction stays closed.
    let verify_resp = reqwest::Client::new()
        .post(format!(
            "{}/v1/notifications/verify-webhook-signature",
            paypal_api_base
        ))
        .header("Content-Type", "application/json")
        .timeout(std::time::Duration::from_secs(10))
        .basic_auth(&verify_cfg.client_id, Some(&verify_cfg.client_secret))
        .json(&verify_payload)
        .send()
        .await;

    match verify_resp {
        Ok(resp) => {
            let status = resp.status();
            let raw = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                tracing::error!(
                    "PayPal verify-webhook-signature answered non-2xx (status={}, body={}) — \
                     rejecting. Credentials source: {}",
                    status,
                    clip_for_log(&raw, 300),
                    verify_cfg.source
                );
                return Ok((
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"status": "rejected", "reason": "paypal_verification_api_error"})),
                ));
            }
            let body: Value = serde_json::from_str(&raw).unwrap_or_default();
            if body["verification_status"] != "SUCCESS" {
                tracing::error!("PayPal webhook signature verification failed: {:?}", body);
                return Ok((
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"status": "rejected", "reason": "signature_verification_failed"})),
                ));
            }
        }
        Err(e) => {
            tracing::error!(
                "PayPal verify-webhook-signature call could not complete (transport error: {}) — \
                 rejecting. Credentials source: {}",
                e,
                verify_cfg.source
            );
            return Ok((
                StatusCode::UNAUTHORIZED,
                Json(json!({"status": "rejected", "reason": "paypal_verification_unreachable"})),
            ));
        }
    }

    // ── Verified: log the event and dispatch ──
    let event_type = event_body["event_type"].as_str().unwrap_or("unknown");
    let event_id = event_body["id"].as_str().unwrap_or("");

    // Log the webhook event
    let mut hdrs = json!({});
    if let Some(trans_id) = headers
        .get("paypal-transmission-id")
        .and_then(|v| v.to_str().ok())
    {
        hdrs["paypal-transmission-id"] = json!(trans_id);
    }

    sqlx::query(
        r#"INSERT INTO payment_webhook_events
           (provider_type, event_type, event_id, raw_body, headers, status)
           VALUES ('paypal', $1, $2, $3, $4, 'received')"#,
    )
    .bind(event_type)
    .bind(event_id)
    .bind(&event_body)
    .bind(&hdrs)
    .execute(&state.pool)
    .await?;

    match event_type {
        "CHECKOUT.ORDER.APPROVED" | "PAYMENT.CAPTURE.COMPLETED" => {
            handle_checkout_completed(&state, &event_body, "paypal").await?;
        }
        _ => {
            sqlx::query("UPDATE payment_webhook_events SET status = 'ignored' WHERE event_id = $1")
                .bind(event_id)
                .execute(&state.pool)
                .await?;
        }
    }

    Ok((StatusCode::OK, Json(json!({"status": "processed"}))))
}

// ──────────────────────────────────────────────
// List Checkout Sessions
// ──────────────────────────────────────────────

/// GET /api/v1/checkout/sessions
/// List checkout sessions for the authenticated tenant
pub async fn list_checkout_sessions(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> ApiResult<impl IntoResponse> {
    let tenant_id: Uuid = claims.aid;

    let rows = sqlx::query(
        r#"SELECT id, tenant_id, user_id, provider_type, purchasable_type,
                  purchasable_id::text, amount::text, currency, status,
                  provider_session_id, webhook_event_id, webhook_received_at,
                  created_at, updated_at,
                  rail, list_amount::text AS list_amount, discount_amount::text AS discount_amount
           FROM checkout_sessions
           WHERE tenant_id = $1
           ORDER BY created_at DESC
           LIMIT 50"#,
    )
    .bind(tenant_id)
    .fetch_all(&state.pool)
    .await?;

    let sessions: Vec<Value> = rows.iter().map(|r| {
        json!({
            "id": r.try_get::<Uuid,_>("id").map(|u| u.to_string()).unwrap_or_default(),
            "account_id": r.try_get::<Uuid,_>("tenant_id").map(|u| u.to_string()).unwrap_or_default(),
            "user_id": r.try_get::<Uuid,_>("user_id").map(|u| u.to_string()).unwrap_or_default(),
            "provider_type": r.try_get::<&str,_>("provider_type").unwrap_or(""),
            "purchasable_type": r.try_get::<&str,_>("purchasable_type").unwrap_or(""),
            "purchasable_id": r.try_get::<Option<&str>,_>("purchasable_id").unwrap_or(None),
            "amount": r.try_get::<&str,_>("amount").unwrap_or("0"),
            // WHAT WAS CHARGED AND WHY: the rail, the list price quoted and the discount taken.
            // A refund reads `amount` (what that rail actually charged), never `list_amount`.
            "rail": r.try_get::<Option<&str>,_>("rail").unwrap_or(None),
            "list_amount": r.try_get::<Option<&str>,_>("list_amount").unwrap_or(None),
            "discount_amount": r.try_get::<Option<&str>,_>("discount_amount").unwrap_or(None),
            "currency": r.try_get::<&str,_>("currency").unwrap_or(""),
            "status": r.try_get::<&str,_>("status").unwrap_or(""),
            "provider_session_id": r.try_get::<Option<&str>,_>("provider_session_id").unwrap_or(None),
            "webhook_event_id": r.try_get::<Option<&str>,_>("webhook_event_id").unwrap_or(None),
            "webhook_received_at": r.try_get::<Option<chrono::DateTime<chrono::Utc>>,_>("webhook_received_at")
                .unwrap_or(None)
                .map(|t| t.to_rfc3339()),
            "created_at": r.try_get::<chrono::DateTime<chrono::Utc>,_>("created_at")
                .map(|t| t.to_rfc3339()).unwrap_or_default(),
            "updated_at": r.try_get::<chrono::DateTime<chrono::Utc>,_>("updated_at")
                .map(|t| t.to_rfc3339()).unwrap_or_default(),
        })
    }).collect();

    Ok(Json(json!({"sessions": sessions})))
}

// ──────────────────────────────────────────────
// Internal helpers
// ──────────────────────────────────────────────

// ──────────────────────────────────────────────
// Credential delivery helpers
// ──────────────────────────────────────────────

/// Generate a random temporary password (12 characters, alphanumeric)
/// Hash a password using argon2
pub fn hash_password(password: &str) -> Result<String, AppError> {
    use argon2::{
        password_hash::{rand_core::OsRng, PasswordHasher, SaltString},
        Argon2,
    };
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    let hash = argon2
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| AppError::Internal(format!("Password hashing failed: {}", e)))?;
    Ok(hash.to_string())
}

/// The plan a checkout SESSION was opened for, as this app's own plan identity (`plans.id` +
/// `plans.slug`), or `None` when the session names no plan this app can seat (kanban t_98cb7b36).
///
/// Two spellings are accepted because both are the session's own vocabulary, in this order:
///   * `purchasable_type = "plan"` — the shipped create path's plan purchase, whose plan IS
///     `purchasable_id` (`plans.id`).
///   * `purchasable_type = <the plan's own slug>` — a caller that names the plan directly
///     (`"pro-monthly"`), with the underscored spelling normalised because this very token is what
///     the confirmation mail turns into a label (`"pro_monthly"` → `"Pro Monthly"`).
///
/// An INACTIVE plan resolves to nothing on purpose: seating a plan the app has retired would be a
/// worse lie than refusing. `is_active` is the same predicate `features::plan_slug` reads.
async fn resolve_purchased_plan(
    pool: &sqlx::PgPool,
    purchasable_type: &str,
    purchasable_id: Option<Uuid>,
) -> Result<Option<(Uuid, String)>, sqlx::Error> {
    if purchasable_type == "plan" {
        if let Some(plan_id) = purchasable_id {
            return sqlx::query_as::<_, (Uuid, String)>(
                "SELECT id, slug FROM plans WHERE id = $1 AND is_active = true LIMIT 1",
            )
            .bind(plan_id)
            .fetch_optional(pool)
            .await;
        }
    }
    sqlx::query_as::<_, (Uuid, String)>(
        "SELECT id, slug FROM plans WHERE (slug = $1 OR slug = replace($1, '_', '-')) \
         AND is_active = true ORDER BY (slug = $1) DESC LIMIT 1",
    )
    .bind(purchasable_type)
    .fetch_optional(pool)
    .await
}

/// Deliver what the customer just paid for, to the person who completed the purchase.
/// - If no user exists for the address → MINT the account through the ONE writer
///   (`auth::signup::create_account`), on the plan the session was opened for, and mail the
///   generated password. With no resolvable plan, NOTHING is minted — see the arm below.
/// - If a user exists → SEAT the plan the session was opened for on that user's own tenant
///   (kanban t_3c97243d), then: WITH a password send `purchase_confirmed`; with an EMPTY password
///   generate one, store it, send the credentials. With no resolvable plan nothing is seated (loud).
///
/// The one rule both arms obey: a completed payment seats the plan the session was opened for, on
/// the beneficiary (the delivery address's own account), exactly once — the mint arm seats the tenant
/// it creates; the existing-user arm seats that user's existing tenant and never the payer's.
///
/// The welcome send uses `template_type = "welcome_credentials"`, NOT `"welcome"`: this is the one
/// flow where the password is GENERATED for the customer and is unknowable to them, so the email is
/// the only place it can be delivered. Self-serve signup (`auth::register`) sends `"welcome"`, whose
/// default row deliberately carries no password placeholder — the user chose that password two
/// seconds earlier, and emailing a user-chosen secret only spreads it (card t_46d8d40e).
///
/// `session_account_id` is the tenant that OPENED the session — the payer. It is NOT necessarily the
/// beneficiary's tenant (an address with no user mints its own; an address with a user is seated on
/// THAT user's tenant); it is carried here for the log lines that correlate a refusal or a seat with
/// the session that caused it.
async fn deliver_credentials(
    state: &AppState,
    email: &str,
    customer_name: &str,
    session_account_id: Uuid,
    purchasable_type: &str,
    purchased_plan: Option<(Uuid, String)>,
    billing_cycle: Option<&str>,
) -> Result<(), AppError> {
    // ── Address boundary (kanban t_54b1ffab) ────────────────────────────────────────────────
    // Every statement below runs off this value: the `INSERT INTO users` that mints the account and
    // the credential mail that is this function's entire purpose. Normalise + validate ONCE here so a
    // malformed address (an old `checkout_sessions.metadata` row, or a caller that bypassed
    // `create_checkout_session`'s check) can never become a user row. The caller logs the refusal —
    // no tenant, no user, and therefore no dead account.
    let email = email_addr::normalize(email).map_err(AppError::Unprocessable)?;
    let email = email.as_str();

    // Derive a plan name from purchasable_type
    let plan_name = purchasable_type.replace(['_', '-'], " ");
    let plan_name = plan_name
        .split_whitespace()
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                None => String::new(),
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");

    // Look for existing user by email
    let existing_user =
        sqlx::query("SELECT id, password_hash, name, tenant_id FROM users WHERE email = $1")
            .bind(email)
            .fetch_optional(&state.pool)
            .await?;

    if let Some(user_row) = existing_user {
        let user_id: Uuid = user_row.try_get("id")?;
        let existing_hash: String = user_row.try_get("password_hash")?;
        let existing_name: String = user_row.try_get("name")?;
        let tenant_id: Uuid = user_row.try_get("tenant_id")?;

        // ── Seat the plan the session was opened for on THIS account's own tenant ────────────────
        // (kanban t_3c97243d.) The third and last place the paid path could drop a purchase. Until
        // this card, an EXISTING customer who paid for a plan got a receipt and NOTHING else: their
        // `tenant_plans` row never moved, so they kept the free tier they bought out of. In this app
        // that is the ONLY upgrade route — the tenant dashboard's "See plans & upgrade" link points at
        // `coreswiftcrm.com/pricing` and the tenant app has no billing route, while `admin_assign_plan`
        // is platform-admin only — so nothing else seats what a self-serve buyer paid for.
        //
        // The beneficiary is the delivery ADDRESS's own account (`tenant_id`, this user's tenant), the
        // same rule the mint arm above uses: an existing customer buying for themselves has
        // `tenant_id == session_account_id`, and an address that has no user is handled by the mint
        // arm, which seats the plan on the tenant IT creates. Seating both would double-seat.
        //
        // The cycle is the BUYER'S, read back from the session (`metadata.billing_cycle`, written by
        // `create_checkout_session`). Before 2026-11-10 there was nothing to pass, so a paid session
        // seated a plan with an empty term and the operator's "paying accounts" report could not tell
        // a yearly subscriber from a monthly one. `None` (a session opened by an older build) keeps
        // the previous behaviour exactly.
        match purchased_plan {
            Some((plan_id, plan_slug)) => {
                crate::handlers::plans_handler::seat_plan_for_tenant(
                    state,
                    tenant_id,
                    plan_id,
                    billing_cycle.filter(|c| *c == "monthly" || *c == "yearly"),
                )
                .await?;
                tracing::info!(
                    tenant = %tenant_id,
                    user = %user_id,
                    email = %email,
                    plan = %plan_slug,
                    plan_id = %plan_id,
                    session_tenant = %session_account_id,
                    "paid checkout seated the plan on the buyer's EXISTING account"
                );
            }
            None => {
                // Same posture as the mint arm's refusal, one arm over: the payment WAS received, so
                // the receipt below still goes out, but nothing is seated because the session names no
                // plan this app can resolve. Loud, with the session's own vocabulary, so the operator
                // sees a paid session that changed no plan row.
                tracing::error!(
                    "PAID CHECKOUT SEAT REFUSED — the session names no plan this app can seat, so the \
                     EXISTING account's plan row was NOT moved (purchasable_type={:?}, session \
                     tenant={}, buyer={}): they paid for a plan the app cannot resolve.",
                    purchasable_type,
                    session_account_id,
                    email
                );
            }
        }

        if existing_hash.is_empty() || existing_hash.is_empty() {
            // The account exists with no usable password. ONE email: the single-use set-password
            // link every other door sends (David, 2026-12-14) — never mint and mail a password.
            match crate::auth::account_claim::issue(
                &state.pool,
                tenant_id,
                user_id,
                email,
                &existing_name,
            )
            .await
            {
                Ok(c) if c.emailed => {}
                Ok(c) => tracing::error!(
                    "paid checkout: the SET-PASSWORD LINK EMAIL did not leave for {} — the link is live: {}",
                    email,
                    crate::auth::account_claim::claim_link(&c.token)
                ),
                Err(e) => tracing::error!(
                    "paid checkout: could not mint the set-password link for {}: {}",
                    email,
                    e
                ),
            }
        } else {
            // User exists with password → send purchase confirmed
            let vars = json!({
                "name": &existing_name,
                "plan_name": plan_name,
                "app_url": "https://app.missedcallrespondr.com",
            });
            if let Err(e) = email::send_template_email(
                &state.pool,
                tenant_id,
                email,
                "purchase_confirmed",
                &vars,
            )
            .await
            {
                tracing::error!(
                    "payment processed but the PURCHASE-CONFIRMED EMAIL FAILED for {}: {}",
                    email,
                    e
                );
            }
        }
    } else {
        // ── No user for this address → MINT the account, on the plan the session was opened for ──
        // (kanban t_98cb7b36.) What was here before was WRONG in two ways that only showed once a
        // real payment provider exists:
        //   1. it wrote its own `INSERT INTO tenants` + `INSERT INTO users` — a SECOND account
        //      writer, exactly what the ONE-writer rule (design §3.1 rule 4) forbids; and
        //   2. it seated NO `tenant_plans` row at all, so a customer who PAID got a workspace the
        //      app reads as the FREE tier (`features::plan_slug`'s `free` floor) until an operator
        //      assigned a plan by hand.
        // It also minted `role = 'admin'`, which `auth::middleware::is_platform_admin` treats as a
        // PLATFORM admin — i.e. it handed every paying customer the whole `/api/v1/admin/*` and
        // payment-provider surface (impersonate any tenant, list every tenant, rewrite payment
        // config). `register` and the tag door both mint `account_owner`, and that is what this
        // app's tenant surfaces accept, so that is what is minted here.
        //
        // The account is now the SAME shape every other door mints, because it is the same call:
        // `auth::signup::create_account` with the resolved plan, which writes the tenant, the
        // `account_owner` user AND the `tenant_plans` row, and mails the generated password through
        // `welcome_credentials` (awaited, failure logged) — the same mail this arm used to send.
        //
        // A plan is REQUIRED. With nothing this app can resolve from the session there is no plan
        // to seat, and minting a planless workspace for a paid session is the defect this arm
        // removes. So nothing is created and the refusal is logged with the session's own
        // vocabulary. The session stays `completed` and the webhook still answers 2xx: the payment
        // WAS received, and the provider must not be told to retry a fulfilment whose only missing
        // input is the plan.
        let Some((plan_id, plan_slug)) = purchased_plan else {
            tracing::error!(
                "PAID CHECKOUT MINT REFUSED — the session names no plan this app can seat, so NO \
                 account was created (purchasable_type={:?}, session tenant={}): the buyer would \
                 have been handed a workspace capped at the free tier for a plan they paid for. \
                 Open the session for a plan (purchasable_type=\"plan\" plus the plan's id as \
                 purchasable_id, or purchasable_type = the plan's own slug) and re-deliver.",
                purchasable_type,
                session_account_id
            );
            return Ok(());
        };

        // An UNKNOWABLE placeholder hash: `create_account` mails the single-use set-password link
        // (David, 2026-12-14). Nothing mails a password.
        let password_hash = hash_password(&crate::auth::account_claim::unknown_password())?;
        let account_slug =
            crate::auth::signup::unique_account_slug(&state.pool, customer_name).await?;
        // A provider-signed webhook has no browser and no harness header, so an address on a
        // fleet-owned/RFC-reserved domain is the only signal there is (2026-11-06, same arm as
        // WorkflowSwift 7acd3b5 / IncentiveSwift 0a747e7b). A real buyer's domain matches neither
        // list and the answer stays `None`, written exactly as before.
        let probe_harness = crate::probe_harness::for_machine_door(email);
        let ids = crate::auth::signup::create_account(
            state,
            crate::auth::signup::NewAccount {
                email,
                name: customer_name,
                password_hash: &password_hash,
                account_name: customer_name,
                account_slug: Some(&account_slug),
                plan_slug: &plan_slug,
                role: "account_owner",
                probe_harness: probe_harness.as_deref(),
            },
        )
        .await?;

        // The plan row is the whole point of this arm: a mint that seats no plan is the defect.
        // Logged with the plan so a paid delivery is correlatable with what the buyer received.
        tracing::info!(
            tenant = %ids.account_id,
            user = %ids.user_id,
            email = %email,
            plan = %plan_slug,
            plan_id = %plan_id,
            session_tenant = %session_account_id,
            "paid checkout minted an account on the plan the session was opened for"
        );
    }

    Ok(())
}

/// Handle a completed checkout — update session status and trigger credential delivery
async fn handle_checkout_completed(
    state: &AppState,
    event_body: &Value,
    provider_type: &str,
) -> Result<(), AppError> {
    let session = match provider_type {
        "stripe" => event_body["data"]["object"].clone(),
        "paypal" => event_body["resource"].clone(),
        _ => return Ok(()),
    };

    let provider_session_id = match provider_type {
        "stripe" => session["id"].as_str().map(|s| s.to_string()),
        "paypal" => session["id"].as_str().map(|s| s.to_string()),
        _ => None,
    };

    let Some(provider_session_id) = provider_session_id else {
        tracing::warn!("Webhook received without provider session ID");
        return Ok(());
    };

    // Update the checkout session status
    let result = sqlx::query(
        r#"UPDATE checkout_sessions
           SET status = 'completed',
               webhook_received_at = NOW(),
               webhook_event_id = $1,
               updated_at = NOW()
           WHERE provider_session_id = $2
             AND provider_type = $3
             AND status = 'pending'"#,
    )
    .bind(event_body["id"].as_str().unwrap_or(""))
    .bind(&provider_session_id)
    .bind(provider_type)
    .execute(&state.pool)
    .await?;

    if result.rows_affected() == 0 {
        tracing::warn!(
            "No pending checkout session found for provider session: {}",
            provider_session_id
        );
        return Ok(());
    }

    // Mark the webhook event as processed
    sqlx::query("UPDATE payment_webhook_events SET status = 'processed' WHERE event_id = $1")
        .bind(event_body["id"].as_str().unwrap_or(""))
        .execute(&state.pool)
        .await?;

    // ── Credential delivery ──
    // Query the checkout session to get account_id, metadata and what was BOUGHT (kanban
    // t_98cb7b36): `purchasable_type` plus, for a plan purchase, `purchasable_id`. Read in ONE
    // statement so the plan the session was opened for can never be assembled from two rows.
    // Captured here because the affiliate block at the end of this function needs them AFTER the
    // `if let Some(row)` below closes: which tenant opened the session, who the purchase was
    // delivered to, and which plan was actually seated.
    let mut session_account_for_affiliate: Option<Uuid> = None;
    let mut beneficiary_email_for_affiliate: Option<String> = None;
    let mut seated_plan_for_affiliate: Option<(Uuid, String)> = None;

    let session_row = sqlx::query(
        r#"SELECT tenant_id, user_id, metadata, purchasable_type, purchasable_id
           FROM checkout_sessions
           WHERE provider_session_id = $1 AND provider_type = $2"#,
    )
    .bind(&provider_session_id)
    .bind(provider_type)
    .fetch_optional(&state.pool)
    .await?;

    if let Some(row) = session_row {
        let account_id: Uuid = row.try_get("tenant_id")?;
        // ── A PAID TEXT-CREDIT PACK (migration 000122, David 2026-12-25) ─────────────────────────
        // One-off purchase of extra text credits at the approved overage rate. It is NOT a plan
        // purchase: no seat, no credentials mail, no affiliate money event — the money buys
        // credits, so the ONLY effect is the wallet (no rollover cap) plus its ledger row, and
        // `complete_credit_pack` is idempotent by the provider session id.
        let kind: String = row.try_get("purchasable_type")?;
        if kind == "credit_pack" {
            let pack_meta: Value = row.try_get("metadata")?;
            let credits = pack_meta
                .get("credits")
                .and_then(|v| v.as_i64())
                .unwrap_or(0) as i32;
            if credits <= 0 {
                tracing::warn!(
                    %account_id,
                    session = %provider_session_id,
                    "credit pack session carries no credits — nothing credited"
                );
                return Ok(());
            }
            match crate::sms_wallet::complete_credit_pack(
                &state.pool,
                account_id,
                credits,
                &provider_session_id,
            )
            .await
            {
                Ok(Some(balance)) => tracing::info!(
                    %account_id,
                    credits,
                    balance,
                    "text-credit pack purchased — credits added"
                ),
                Ok(None) => tracing::info!(
                    %account_id,
                    session = %provider_session_id,
                    "credit pack already credited — no second credit"
                ),
                Err(e) => tracing::error!(
                    %account_id,
                    credits,
                    error = %e,
                    "credit pack could not be credited — the session is completed but the wallet was not written"
                ),
            }
            return Ok(());
        }
        session_account_for_affiliate = Some(account_id);
        let metadata: Value = row.try_get("metadata")?;
        let customer_email = metadata.get("customer_email").and_then(|v| v.as_str());
        beneficiary_email_for_affiliate = customer_email.map(str::to_string);
        let purchasable_type: String = row.try_get("purchasable_type")?;
        let purchasable_id: Option<Uuid> = row.try_get("purchasable_id")?;

        // Resolve the plan this session was opened for ONCE, here, so the mint below seats exactly
        // what was bought — and a session that names no plan this app can seat mints nothing.
        let purchased_plan =
            resolve_purchased_plan(&state.pool, &purchasable_type, purchasable_id).await?;
        seated_plan_for_affiliate = purchased_plan.clone();

        if let Some(email) = customer_email {
            let customer_name = metadata
                .get("customer_name")
                .and_then(|v| v.as_str())
                .unwrap_or(email.split('@').next().unwrap_or("Customer"));

            if let Err(e) = deliver_credentials(
                state,
                email,
                customer_name,
                account_id,
                &purchasable_type,
                purchased_plan,
                metadata.get("billing_cycle").and_then(|v| v.as_str()),
            )
            .await
            {
                tracing::warn!("Credential delivery failed for {}: {:?}", email, e);
            }
        }
    }

    // ── THE MONEY EVENT (kanban t_784354d0, contract §"At checkout") ────────────────────────────
    // Sent FROM HERE — the payment webhook, after the plan is seated — never from the checkout
    // handler: the money must have arrived before an affiliate is credited. Two properties this
    // block exists to guarantee:
    //
    //   1. THE KEY IS THE PURCHASE, NOT A RANDOM UUID. `event_id` and `provider_session_id` are the
    //      provider's own session id, so a webhook retry (Stripe and PayPal both retry) carries the
    //      SAME key and FunnelSwift's unique `idempotency_key` records exactly ONE commission. A
    //      fresh UUID per attempt is what made a retried purchase pay an affiliate twice.
    //   2. THE AFFILIATE COMES FROM THE ACCOUNT, NOT FROM A COOKIE. `referred_by_affiliate_id` was
    //      written once at provisioning/attach time; it is the referred attribution this app was
    //      promised to report. The session metadata is only a fallback for a caller that put a
    //      referral on the session itself.
    //
    // Fire-and-forget on purpose: a flagship that is down must never fail the customer's upgrade,
    // and the retry that matters is the provider's webhook retry, which arrives with the same key.
    let attribution = match session_account_for_affiliate {
        Some(account_id) => {
            match crate::affiliate_provision::attribution_for_checkout(&state.pool, account_id)
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!(tenant = %account_id, error = ?e, "affiliate attribution lookup failed; no money event sent");
                    None
                }
            }
        }
        None => None,
    };
    let session_meta = sqlx::query_scalar::<_, Value>(
        r#"SELECT COALESCE(metadata, '{}'::jsonb) FROM checkout_sessions
           WHERE provider_session_id = $1 AND provider_type = $2"#,
    )
    .bind(&provider_session_id)
    .bind(provider_type)
    .fetch_optional(&state.pool)
    .await?;

    if let Some(meta) = session_meta {
        let affiliate_id = attribution.as_ref().map(|(a, _)| a.clone()).or_else(|| {
            meta.get("affiliate_id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        });
        let cookie_id = meta
            .get("cookie_id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        if affiliate_id.is_some() || cookie_id.is_some() {
            // The charged amount, as EXACT digits: FunnelSwift parses it as a Decimal, and a
            // float here would round the money before the commission is computed.
            let amount = session["amount_total"]
                .as_i64()
                .map(|c| format!("{}.{:02}", c / 100, c % 100))
                .or_else(|| session["amount"].as_str().map(|s| s.to_string()));
            // The plan bought, by its own slug, so the flagship's product resolver can pick the
            // right catalogue row and rate band.
            let plan_name = seated_plan_for_affiliate
                .as_ref()
                .map(|(_, slug)| slug.clone())
                .or_else(|| {
                    meta.get("plan_slug")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                });

            let payload = serde_json::json!({
                "affiliate_id": affiliate_id,
                "cookie_id": cookie_id,
                "source_app": "missedcallrespondr",
                "event": "upgrade",
                // ONE purchase = ONE key. A retry of this same webhook re-sends these bytes.
                "event_id": provider_session_id,
                "provider_session_id": provider_session_id,
                "product_id": meta.get("product_id").and_then(|v| v.as_str()),
                "product_name": meta.get("product_name").and_then(|v| v.as_str()),
                "plan_name": plan_name,
                "amount": amount,
                "lead_email": meta
                    .get("customer_email")
                    .and_then(|v| v.as_str())
                    .or(beneficiary_email_for_affiliate.as_deref()),
            });

            match reqwest::Client::new()
                .post(format!(
                    "{}/api/v1/webhooks/conversion",
                    state.funnelswift_url
                ))
                .header("X-Internal-Key", &state.config.internal_sync_key)
                .header("Content-Type", "application/json")
                .json(&payload)
                .send()
                .await
            {
                Ok(resp) => tracing::info!(
                    status = resp.status().as_u16(),
                    session = %provider_session_id,
                    "affiliate money event sent"
                ),
                Err(e) => tracing::warn!(
                    session = %provider_session_id,
                    error = ?e,
                    "affiliate money event could not reach the flagship; the provider's retry carries the same key"
                ),
            }
        }
    }

    // The STATUS half, deliberately separate from the money: a dashboard badge may say "upgraded"
    // the moment the plan is seated, and the commission ledger is the flagship's own record of the
    // money. Best effort — an unreachable flagship never fails the customer's upgrade.
    if let (Some(account_id), Some((_, plan_slug))) = (
        session_account_for_affiliate,
        seated_plan_for_affiliate.as_ref(),
    ) {
        crate::affiliate_provision::notify_user_upgraded(&state.pool, account_id, plan_slug).await;
    }

    tracing::info!(
        "Checkout completed: provider_session={}",
        provider_session_id
    );
    Ok(())
}

/// Mark a checkout session as expired
async fn mark_session_expired(
    pool: &sqlx::PgPool,
    provider_type: &str,
    provider_session_id: &str,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE checkout_sessions SET status = 'expired', updated_at = NOW() \
         WHERE provider_session_id = $1 AND provider_type = $2 AND status = 'pending'",
    )
    .bind(provider_session_id)
    .bind(provider_type)
    .execute(pool)
    .await?;

    Ok(())
}

/// GET /api/v1/checkout/session/:id
///
/// Public, id-scoped lookup used by `thank-you.html` after the payment provider
/// redirects the buyer back. Exposes only presentation-safe fields — never
/// account_id, user_id, provider_session_id or metadata.
pub async fn get_checkout_session_public(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    let id = Uuid::parse_str(&session_id)
        .map_err(|_| AppError::NotFound("Checkout session not found".into()))?;

    let row = sqlx::query(
        r#"SELECT cs.id, cs.purchasable_type, cs.amount::text AS amount,
                  cs.currency, cs.status, cs.created_at,
                  cs.rail, cs.list_amount::text AS list_amount,
                  cs.discount_amount::text AS discount_amount,
                  p.name AS plan_name
           FROM checkout_sessions cs
           LEFT JOIN plans p
                  ON cs.purchasable_type = 'plan' AND p.id = cs.purchasable_id
           WHERE cs.id = $1"#,
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;

    let Some(row) = row else {
        tracing::warn!("checkout session lookup miss: {}", id);
        return Ok((
            StatusCode::NOT_FOUND,
            Json(json!({
                "found": false,
                "error": "checkout_session_not_found",
                "note": "No checkout session with that id. If you just paid, your provider receipt is authoritative — contact support if your plan is not active."
            })),
        )
            .into_response());
    };

    Ok((
        StatusCode::OK,
        Json(json!({
            "found": true,
            "id": row.try_get::<Uuid,_>("id").map(|u| u.to_string()).unwrap_or_default(),
            "status": row.try_get::<&str,_>("status").unwrap_or(""),
            "plan_name": row.try_get::<Option<String>,_>("plan_name").unwrap_or(None),
            "purchasable_type": row.try_get::<&str,_>("purchasable_type").unwrap_or(""),
            "amount": row.try_get::<&str,_>("amount").unwrap_or("0"),
            // The rail and the discount ride the receipt too: it is the customer's record of what
            // was charged and why it was that number.
            "rail": row.try_get::<Option<&str>,_>("rail").unwrap_or(None),
            "list_amount": row.try_get::<Option<&str>,_>("list_amount").unwrap_or(None),
            "discount_amount": row.try_get::<Option<&str>,_>("discount_amount").unwrap_or(None),
            "currency": row.try_get::<&str,_>("currency").unwrap_or("USD"),
            "login_url": "/login.html",
            "created_at": row
                .try_get::<chrono::DateTime<chrono::Utc>,_>("created_at")
                .map(|t| t.to_rfc3339())
                .unwrap_or_default(),
        })),
    )
        .into_response())
}

/// Verify Stripe webhook signature using HMAC-SHA256 via `ring`
///
/// This answers ONE question — "do these bytes carry an HMAC made with our signing secret, over
/// exactly this `t=` and exactly this body?" — and nothing about WHEN. Freshness is a separate arm
/// (see `stripe_rejection`); the two read the header through `stripe_signature_parts` so they can
/// never disagree about the bytes that were signed.
fn verify_stripe_signature(body: &[u8], signature: &str, secret: &str) -> bool {
    use ring::hmac;

    // Stripe sends signatures in the format: t=timestamp,v1=signature
    let (timestamp, expected_sig) = stripe_signature_parts(signature);
    let (Some(timestamp), Some(expected_sig)) = (timestamp, expected_sig) else {
        return false;
    };

    if timestamp.is_empty() || expected_sig.is_empty() {
        return false;
    }

    // Build the payload: timestamp + "." + body
    let body_str = std::str::from_utf8(body).unwrap_or("");
    let payload = format!("{}.{}", timestamp, body_str);

    // Compute HMAC-SHA256 using ring
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let computed = hmac::sign(&key, payload.as_bytes());
    let computed_hex = hex::encode(computed.as_ref());

    computed_hex == expected_sig
}

/// Convert a JSON value to URL-encoded form data for Stripe API
fn to_stripe_form_data(value: &Value) -> Vec<(String, String)> {
    let mut pairs = Vec::new();

    fn flatten(prefix: &str, value: &Value, pairs: &mut Vec<(String, String)>) {
        match value {
            Value::Object(map) => {
                for (k, v) in map {
                    let key = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{}[{}]", prefix, k)
                    };
                    flatten(&key, v, pairs);
                }
            }
            Value::Array(arr) => {
                for (i, v) in arr.iter().enumerate() {
                    let key = format!("{}[{}]", prefix, i);
                    flatten(&key, v, pairs);
                }
            }
            Value::String(s) => {
                pairs.push((prefix.to_string(), s.clone()));
            }
            Value::Number(n) => {
                pairs.push((prefix.to_string(), n.to_string()));
            }
            Value::Bool(b) => {
                pairs.push((prefix.to_string(), b.to_string()));
            }
            Value::Null => {
                pairs.push((prefix.to_string(), String::new()));
            }
        }
    }

    flatten("", value, &mut pairs);
    pairs
}

/// Base64-encode a client_id:secret pair for PayPal Basic auth
fn base64_encode_auth(credentials: &str) -> String {
    general_purpose::STANDARD.encode(credentials.as_bytes())
}
#[cfg(test)]
mod stripe_contract_tests {
    //! The per-arm refusal contract of `stripe_webhook` (kanban t_158bf73d), pinned as a pure
    //! function so the status, the response reason and the audit `status` can never drift apart:
    //! the whole point of the card is that a refusal must not be a 2xx (Stripe would never
    //! retry) and that the audit row must name WHICH arm fired.
    use super::*;

    /// The tolerance in force for the tests below: the shipped default.
    const TOL: i64 = DEFAULT_STRIPE_SIGNATURE_TOLERANCE_SECS;
    /// A FIXED "now". The contract is a function of the clock (kanban t_4754e612), so the tests
    /// pass one in rather than reading the wall clock — otherwise a test could flake on a slow
    /// machine.
    const NOW: i64 = 1_800_000_000;

    /// `stripe_rejection`, with an explicit `t=` stamp — `None` meaning "no readable stamp".
    fn arm_at(
        secret: Option<&str>,
        sig: &str,
        ok: bool,
        signed_at: Option<i64>,
    ) -> (&'static str, u16, &'static str) {
        let r = stripe_rejection(secret, sig, ok, signed_at, NOW, TOL).expect("expected a refusal");
        (r.reason, r.status.as_u16(), r.audit_status)
    }

    /// The same, as `"verified"` or `"<status> <reason> <audit_status>"`, so the freshness table
    /// below reads as a table.
    fn arm_str(secret: Option<&str>, sig: &str, ok: bool, signed_at: Option<i64>) -> String {
        match stripe_rejection(secret, sig, ok, signed_at, NOW, TOL) {
            None => "verified".to_string(),
            Some(r) => format!("{} {} {}", r.status.as_u16(), r.reason, r.audit_status),
        }
    }

    /// The delivery's stamp is current (the freshness arm has its own test below).
    fn arm(secret: Option<&str>, sig: &str, ok: bool) -> (&'static str, u16, &'static str) {
        arm_at(secret, sig, ok, Some(NOW))
    }

    #[test]
    fn nothing_to_verify_with_is_not_configured_and_retryable() {
        assert_eq!(
            arm(None, "", false),
            ("stripe_not_configured", 503, "not_configured")
        );
        // A signature that would have verified does not matter: with no secret there is nothing
        // to verify it against, so the arm is still not_configured.
        assert_eq!(
            arm(None, "t=1,v1=deadbeef", true),
            ("stripe_not_configured", 503, "not_configured")
        );
    }

    #[test]
    fn a_stored_secret_with_no_signature_header_is_its_own_arm() {
        assert_eq!(
            arm(Some("whsec_x"), "", false),
            ("stripe_signature_missing", 503, "signature_failed")
        );
    }

    #[test]
    fn a_bad_signature_is_503_not_401() {
        // 503 (not the 401 paypal_webhook answers) so Stripe retries: the verdict is our own
        // HMAC over a secret we store, so a mismatch may well be our misconfiguration.
        assert_eq!(
            arm(Some("whsec_x"), "t=1,v1=0000", false),
            (
                "stripe_signature_verification_failed",
                503,
                "signature_failed"
            )
        );
    }

    #[test]
    fn a_verified_delivery_is_admitted() {
        assert!(
            stripe_rejection(Some("whsec_x"), "t=1,v1=0000", true, Some(NOW), NOW, TOL).is_none()
        );
    }

    /// t_4754e612: a signature that VERIFIES is not a licence to accept the body for ever. The
    /// `{t}.{body}` pair is a bearer credential, so a stamp outside the tolerance is refused even
    /// though the HMAC is genuine — in BOTH directions around this host's clock, and only for a
    /// delivery whose authenticity was already established.
    #[test]
    fn stripe_receiver_refuses_a_signature_whose_stamp_is_not_current() {
        // The ordinary case: a stamp at "now" verifies.
        assert_eq!(
            arm_str(Some("whsec_x"), "t=1,v1=0000", true, Some(NOW)),
            "verified"
        );
        // The boundary is INCLUSIVE (the comparison is `>`), and just inside it still verifies.
        assert_eq!(
            arm_str(Some("whsec_x"), "t=1,v1=0000", true, Some(NOW - TOL)),
            "verified"
        );
        assert_eq!(
            arm_str(Some("whsec_x"), "t=1,v1=0000", true, Some(NOW - TOL + 1)),
            "verified"
        );
        // One second past the bound in the PAST: this is the replay — a header captured earlier,
        // still carrying a genuine HMAC over a body we would act on.
        assert_eq!(
            arm_str(Some("whsec_x"), "t=1,v1=0000", true, Some(NOW - TOL - 1)),
            "503 stripe_signature_timestamp_out_of_tolerance signature_failed"
        );
        // The shape the card describes, and the shape measured live: a delivery captured an hour
        // ago (the harness's L9 leg) and one captured weeks ago.
        assert_eq!(
            arm_str(Some("whsec_x"), "t=1,v1=0000", true, Some(NOW - 3600)),
            "503 stripe_signature_timestamp_out_of_tolerance signature_failed"
        );
        assert_eq!(
            arm_str(
                Some("whsec_x"),
                "t=1,v1=0000",
                true,
                Some(NOW - 86_400 * 30)
            ),
            "503 stripe_signature_timestamp_out_of_tolerance signature_failed"
        );
        // The FUTURE is bounded identically, or a stamp dated next month would hand the same
        // captured pair a month-long window.
        assert_eq!(
            arm_str(
                Some("whsec_x"),
                "t=1,v1=0000",
                true,
                Some(NOW + 86_400 * 30)
            ),
            "503 stripe_signature_timestamp_out_of_tolerance signature_failed"
        );
        // ... while ordinary clock skew is NOT an outage: a few seconds either way still verifies.
        assert_eq!(
            arm_str(Some("whsec_x"), "t=1,v1=0000", true, Some(NOW + 5)),
            "verified"
        );
        assert_eq!(
            arm_str(Some("whsec_x"), "t=1,v1=0000", true, Some(NOW - 5)),
            "verified"
        );
        // A `t=` whose text verified as part of the payload but is not a number carries no clock,
        // so it cannot be bounded — refused rather than waved through.
        assert_eq!(
            arm_str(Some("whsec_x"), "t=nope,v1=0000", true, None),
            "503 stripe_signature_timestamp_out_of_tolerance signature_failed"
        );
        // FRESHNESS IS DECIDED AFTER AUTHENTICITY: an ancient stamp on a FORGED signature is just a
        // forged signature, and the audit row must say that rather than blame this host's clock.
        assert_eq!(
            arm_str(Some("whsec_x"), "t=1,v1=0000", false, Some(NOW - 86_400)),
            "503 stripe_signature_verification_failed signature_failed"
        );
        // ... and a deployment with nothing to verify with is named as not_configured, not as stale.
        assert_eq!(
            arm_str(None, "t=1,v1=0000", true, Some(NOW - 86_400)),
            "503 stripe_not_configured not_configured"
        );
        // The arm answers 503 like every other signature refusal (Stripe retries, so a genuine
        // delivery is re-signed; Stripe also flags the endpoint failing, so a wrong clock is loud),
        // and it lands in the audit table with the existing `signature_failed` vocabulary — the
        // reason in `error_message` is what distinguishes it.
        assert_eq!(
            arm_at(Some("whsec_x"), "t=1,v1=0000", true, Some(NOW - 3 * TOL)),
            (
                "stripe_signature_timestamp_out_of_tolerance",
                503,
                "signature_failed"
            )
        );
    }

    /// Both arms read `Stripe-Signature` through the same parser — the verifier hashes the `t=` text
    /// it is given, and the freshness arm has to agree on what that text is — and the tolerance is
    /// the deliberate 300 s Stripe ships, not whatever a variable happened to hold.
    #[test]
    fn the_header_is_read_once_and_the_tolerance_is_the_decided_value() {
        assert_eq!(stripe_signature_timestamp("t=1800000000,v1=aa"), Some(NOW));
        assert_eq!(stripe_signature_timestamp("v1=aa,t=1800000000"), Some(NOW));
        assert_eq!(stripe_signature_timestamp("t=1800000000"), Some(NOW));
        assert_eq!(stripe_signature_timestamp("v1=aa"), None);
        assert_eq!(stripe_signature_timestamp(""), None);
        assert_eq!(stripe_signature_timestamp("t=nope,v1=aa"), None);
        assert_eq!(DEFAULT_STRIPE_SIGNATURE_TOLERANCE_SECS, 300);
    }

    #[test]
    fn the_hmac_check_still_accepts_a_genuine_signature_and_rejects_a_forged_one() {
        use ring::hmac;
        let body = br#"{"id":"evt_1","type":"customer.created"}"#;
        let secret = "whsec_unit_test";
        let ts = "1700000000";
        let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
        let mac = hmac::sign(
            &key,
            format!("{}.{}", ts, String::from_utf8_lossy(body)).as_bytes(),
        );
        let good = format!("t={},v1={}", ts, hex::encode(mac.as_ref()));

        assert!(verify_stripe_signature(body, &good, secret));
        assert!(!verify_stripe_signature(body, &good, "whsec_other"));
        assert!(!verify_stripe_signature(
            body,
            "t=1700000000,v1=0000",
            secret
        ));
        assert!(!verify_stripe_signature(body, "v1=0000", secret));
    }
}

#[cfg(test)]
mod provider_update_sql_tests {
    //! Gate rule 5d (class 14) pin for the provider UPDATE (kanban t_e7903ef6). The four literals
    //! must carry the text the old `String::from` + `push_str` builder produced, byte for byte —
    //! including the placeholder indices it computed — so this rebuilds the OLD builder from a
    //! `const` base and asserts equality. The base is a `const` and the appended fragments are
    //! clause fragments (no statement keyword, no placeholder followed by a clause keyword), which
    //! is what keeps the test itself out of the rule-5d findings.
    use super::*;

    /// The exact statement BASE the shipped builder started from.
    const LEGACY_BASE: &str = "UPDATE payment_providers SET label = $1, is_active = $2, is_test_mode = $3, publishable_key = $4, config = $5, updated_at = NOW()";

    fn legacy_update_sql(has_api_key: bool, has_webhook_secret: bool) -> String {
        let mut query = LEGACY_BASE.to_string();
        let mut param_idx = 6u8;
        if has_api_key {
            query.push_str(&format!(", api_key_encrypted = ${}", param_idx));
            param_idx += 1;
        }
        if has_webhook_secret {
            query.push_str(&format!(", webhook_secret_encrypted = ${}", param_idx));
            param_idx += 1;
        }
        query.push_str(&format!(" WHERE id = ${}", param_idx));
        query
    }

    #[test]
    fn the_four_literals_are_byte_identical_to_the_old_builder() {
        assert_eq!(UPD_PROVIDER_NO_SECRETS, legacy_update_sql(false, false));
        assert_eq!(UPD_PROVIDER_API_KEY, legacy_update_sql(true, false));
        assert_eq!(UPD_PROVIDER_WEBHOOK, legacy_update_sql(false, true));
        assert_eq!(UPD_PROVIDER_BOTH, legacy_update_sql(true, true));
    }

    #[test]
    fn the_highest_placeholder_is_the_base_binds_plus_the_optional_ones() {
        // 5 base binds, +1 per optional field, +1 for the row id.
        assert!(UPD_PROVIDER_NO_SECRETS.ends_with("WHERE id = $6"));
        assert!(UPD_PROVIDER_API_KEY.ends_with("WHERE id = $7"));
        assert!(UPD_PROVIDER_WEBHOOK.ends_with("WHERE id = $7"));
        assert!(UPD_PROVIDER_BOTH.ends_with("WHERE id = $8"));
    }
}

// ═════════════════════ Verifying the operator's payment key ═════════════════════
//
// kanban t_7bdfcc4a. Until this route existed, the ONLY way to learn that a payment key was wrong,
// truncated or from another account was for a CUSTOMER to press Upgrade and receive the provider's
// own refusal. `payment_providers` is empty in this app (measured 2026-10-16), so every purchase
// refuses `No active … provider configured` — and an operator pasting a key had no way to check it
// before it mattered. This route makes the key verifiable at the moment it is pasted; the shape is
// copied from FunnelSwift b153f98 (kanban t_6a192c06), which shipped and proved the same route one
// app over, so the two apps answer the same body and the same statuses.
//
// The check is a READ: Stripe's `GET /v1/balance`. It moves no money and creates no Stripe object.
//
// One body shape, `{ "api_key": "<key>" }`, and both arms are useful:
//   * `api_key` non-empty -> test THAT key. It is never stored, never logged and never echoed (only
//     [`crate::handlers::provider_keys_handler::mask_key`]-ed), so a typo cannot overwrite a working
//     credential the way a Save would. This is the button beside the Save form.
//   * `api_key` empty/absent -> test the key STORED for this install, resolved EXACTLY as a purchase
//     resolves it ([`get_active_provider`], the app's only provider read), so a key this route calls
//     good is a key `create_checkout_session` will really use.
//
// The response always carries `key_source` ("supplied" | "stored") so an answer is never ambiguous
// about WHICH key was judged. That matters because `Option<Json<Value>>` folds a malformed body into
// the same `None` as an absent one: a caller that sends unparsable JSON is answered about the STORED
// key, and the body says so.
//
// Every refusal is a 4xx class JSON body, never a 502: this app sits behind Cloudflare, which
// REPLACES an origin 502 body with its own error page (measured 2026-10-02, recorded at
// [`AppError::UpstreamRefused`]), so a 502 would deliver the operator a parse error instead of the
// provider's sentence — and that sentence is the entire value of this route.
//
// Only Stripe can be verified. PayPal has a checkout arm in this app but no read-only "is this
// credential good" call, so its key is refused with the same `checkout_not_implemented` reason the
// buy path uses for a provider it will not sell through; `square` / `paddle` have no checkout arm at
// all. Saying "cannot be checked here" is the honest answer; calling an unchecked key good is not.
pub async fn test_payment_provider(
    State(state): State<AppState>,
    Path(provider_type): Path<String>,
    payload: Option<Json<Value>>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let provider = provider_type.trim().to_ascii_lowercase();
    let supplied = payload
        .as_ref()
        .and_then(|j| j.0.get("api_key"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    let (key, source) = if !supplied.is_empty() {
        (supplied, "supplied")
    } else {
        // The stored arm. `get_active_provider` is the ONE read the checkout path uses and it opens
        // both credentials at that choke point, so the value here is the plaintext key a purchase
        // would hand the provider — never the `enc:v1:` envelope.
        let resolved = get_active_provider(&state.pool, &provider).await?;
        let stored = resolved
            .as_ref()
            .map(|p| p["api_key"].as_str().unwrap_or("").trim().to_string())
            .unwrap_or_default();
        if stored.is_empty() {
            return Ok((
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "ok": false,
                    "error": "payment_provider_not_configured",
                    "reason": "payment_provider_not_configured",
                    "provider": provider,
                    "key_source": "stored",
                    "message": format!(
                        "No active '{provider}' provider with a stored key exists in this install, so there is no stored key to test. Paste a key and press Test key, or save one first."
                    ),
                })),
            ));
        }
        (stored, "stored")
    };

    // Stay in step with `create_checkout_session`: whatever that arm will not check, this one must
    // not claim to have verified.
    if provider != "stripe" {
        return Ok((
            StatusCode::NOT_IMPLEMENTED,
            Json(json!({
                "ok": false,
                "error": "checkout_not_implemented",
                "reason": "checkout_not_implemented",
                "provider": provider,
                "key_source": source,
                "message": format!(
                    "'{provider}' cannot be verified: only Stripe has a read-only key check in this app, so a key for any other provider would be accepted here and then fail at the buy button."
                ),
            })),
        ));
    }

    let api_base = std::env::var("STRIPE_API_BASE")
        .unwrap_or_else(|_| "https://api.stripe.com".to_string())
        .trim_end_matches('/')
        .to_string();
    let masked = crate::handlers::provider_keys_handler::mask_key(&key);

    let sent = reqwest::Client::new()
        .get(format!("{api_base}/v1/balance"))
        .bearer_auth(&key)
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await;
    let resp = match sent {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(
                provider = %provider,
                key_source = source,
                error = %e,
                "payment key test could not reach the provider"
            );
            return Ok((
                StatusCode::FAILED_DEPENDENCY,
                Json(json!({
                    "ok": false,
                    "error": "provider_unreachable",
                    "reason": "provider_unreachable",
                    "provider": provider,
                    "key_source": source,
                    "api_key_masked": masked,
                    "message": format!("Could not reach Stripe at all: {e}"),
                })),
            ));
        }
    };
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();

    if status.is_success() {
        // Stripe's `/v1/balance` answers `{ "object": "balance", "livemode": <bool>, … }`. Only
        // `livemode` is read, and reporting it is most of the value: a TEST-mode key is a working key
        // that will never charge anybody, and mistaking one for the other is the exact mistake this
        // route exists to prevent.
        let live = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("livemode").and_then(|b| b.as_bool()));
        let message = match live {
            Some(true) => {
                "Stripe accepted the key and it is a LIVE key — a real customer can be charged."
                    .to_string()
            }
            Some(false) => {
                "Stripe accepted the key but it is a TEST-mode key — no customer will ever be charged. Replace it with the live key before selling.".to_string()
            }
            None => "Stripe accepted the key.".to_string(),
        };
        return Ok((
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "provider": provider,
                "key_source": source,
                "livemode": live,
                "api_key_masked": masked,
                "message": message,
            })),
        ));
    }

    // Never echo the key. Stripe's own sentence is safe and is the whole point of the route.
    let msg = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| format!("Stripe returned {status}"));
    tracing::warn!(
        provider = %provider,
        key_source = source,
        http = %status,
        "payment key was REFUSED by the provider"
    );
    Ok((
        StatusCode::FAILED_DEPENDENCY,
        Json(json!({
            "ok": false,
            "error": "provider_refused",
            "reason": "provider_refused",
            "provider": provider,
            "key_source": source,
            "api_key_masked": masked,
            "message": format!("Stripe refused the key: {msg}"),
        })),
    ))
}

/// The hosted payment page this plan carries, if it carries a usable one (2026-10-24).
///
/// `plans.purchase_url` is typed in by an OPERATOR — a Stripe Payment Link, a PayPal button, any
/// page that takes the money — so a blank value is "no link" and a typo must not become a redirect.
/// Judged by [`is_hosted_payment_url`] here, at the one read, so every arm of the till agrees about
/// what a usable link is. A database error reads as "no link": the refusal that follows names the
/// provider problem, which is the truth, rather than 500ing a sale that could have been handed off.
async fn hosted_payment_link(pool: &sqlx::PgPool, plan_id: Option<Uuid>) -> Option<String> {
    let plan_id = plan_id?;
    sqlx::query_scalar::<_, Option<String>>(
        "SELECT NULLIF(BTRIM(purchase_url), '') FROM plans WHERE id = $1",
    )
    .bind(plan_id)
    .fetch_optional(pool)
    .await
    .unwrap_or(None)
    .flatten()
    .filter(|u| is_hosted_payment_url(u))
}

/// Is this a URL a browser can be sent to in order to pay?
///
/// `plans.purchase_url` is typed in by an operator, so a typo must REFUSE the sale rather than send
/// a buyer somewhere broken or insecure. https only (a payment page over plain http is a downgrade
/// worth refusing), a host with a dot in it, and no whitespace anywhere — enough to catch the two
/// mistakes an operator actually makes (a bare `stripe.com/pay` with no scheme, a pasted line with a
/// trailing space or a newline in the middle) without pretending to be a URL parser. Same rule as
/// ADASwift/IncentiveSwift/FunnelSwift, so the fleet judges a link the same way.
pub(crate) fn is_hosted_payment_url(raw: &str) -> bool {
    let u = raw.trim();
    let Some(rest) = u.strip_prefix("https://") else {
        return false;
    };
    if u.contains(char::is_whitespace) {
        return false;
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty() && host.contains('.')
}

/// What the till knows when it hands a buyer to the plan's own payment page. A struct because the
/// fact set is fixed, and eight positional arguments to one function is how two of them get swapped.
struct PaymentLinkHandOff<'a> {
    plan_id: Option<Uuid>,
    amount: f64,
    currency: &'a str,
    metadata: &'a Value,
    url: String,
}

/// Hand the buyer to the plan's own hosted payment page, and record everything the operator needs.
///
/// The ASK is filed exactly as the refusal arms file it (a `tickets` row with
/// `source='plan_request'`), because a hosted page tells THIS installation nothing — the workspace
/// is seated when the operator resolves the ticket, never by the redirect. The ticket text says the
/// buyer was handed to the hosted page, not that no provider is configured.
///
/// The hand-off is recorded in `checkout_sessions` with status AND provider `payment_link`, never
/// `pending`: that would promise a webhook for a session this installation does not own.
///
/// The answer is a 200 the console and the customer's own Upgrade button already know how to follow
/// (`checkout_url` / `url`), so no dashboard change is needed.
async fn hand_off_to_payment_link(
    state: &AppState,
    tenant_id: Uuid,
    user_id: Uuid,
    hand_off: PaymentLinkHandOff<'_>,
) -> (StatusCode, Json<Value>) {
    let PaymentLinkHandOff {
        plan_id,
        amount,
        currency,
        metadata,
        url,
    } = hand_off;
    let recorded = record_checkout_plan_request(
        &state.pool,
        tenant_id,
        plan_id,
        &format!("the buyer was handed to the plan's own hosted payment page ({url})"),
        false,
        // This helper is handed the session's metadata, and `create_checkout_session` put the term
        // there — so the ask the operator reads is priced for the term the buyer pressed.
        metadata
            .get("billing_cycle")
            .and_then(|v| v.as_str())
            .unwrap_or("monthly"),
    )
    .await;

    let plan: Option<(String, String)> = match plan_id {
        Some(pid) => {
            sqlx::query_as::<_, (String, String)>("SELECT slug, name FROM plans WHERE id = $1")
                .bind(pid)
                .fetch_optional(&state.pool)
                .await
                .unwrap_or(None)
        }
        None => None,
    };

    // The row is the history of what actually happened. `provider_session_id` keeps its '' default:
    // there is no provider session, because the money is taken on the operator's own page.
    let session_id = Uuid::new_v4();
    let mut stored_meta = if metadata.is_object() {
        metadata.clone()
    } else {
        json!({})
    };
    if let Some(obj) = stored_meta.as_object_mut() {
        obj.insert("reason".into(), json!("hosted_payment_link"));
        obj.insert("purchase_url".into(), json!(url));
        if let Some((slug, name)) = plan.as_ref() {
            obj.insert("plan_slug".into(), json!(slug));
            obj.insert("plan_name".into(), json!(name));
        }
    }
    let written = sqlx::query(
        r#"INSERT INTO checkout_sessions
           (id, tenant_id, user_id, provider_type, purchasable_type, purchasable_id,
            amount, currency, status, metadata)
           VALUES ($1, $2, $3, 'payment_link', 'plan', $4, $5, $6, 'payment_link', $7)"#,
    )
    .bind(session_id)
    .bind(tenant_id)
    .bind(user_id)
    .bind(plan_id)
    .bind(amount)
    .bind(currency)
    .bind(&stored_meta)
    .execute(&state.pool)
    .await;
    if let Err(e) = written {
        // Best effort, like the ticket: a bookkeeping failure must not turn a live sale into a 500.
        tracing::error!("checkout/create: could not record the payment-link hand-off: {e:?}");
    }
    tracing::info!(
        "checkout/create: handing tenant {tenant_id} to the plan's own payment page ({})",
        plan.as_ref().map(|p| p.0.as_str()).unwrap_or("unknown")
    );

    (
        StatusCode::OK,
        Json(json!({
            "status": "payment_link",
            "url": url,
            "checkout_url": url,
            "configured": false,
            "request_recorded": recorded.is_some(),
            "session_id": session_id.to_string(),
            "plan": {
                "id": plan_id.map(|p| p.to_string()),
                "slug": plan.as_ref().map(|p| p.0.clone()),
                "name": plan.as_ref().map(|p| p.1.clone()),
            }
        })),
    )
}

/// The customer-facing refusal for a plan checkout that cannot start, and the ask it carries.
///
/// BUYER-FIRST (parity with FunnelSwift, ADASwift, WorkflowSwift and IncentiveSwift): the two facts
/// a buyer needs come first — nothing was charged, and their request exists — and the operator's
/// setup detail stays in a parenthesis for whoever reads it next. `error` keeps the words
/// "payment provider" because the console keys its hand-off offer on /provider|not configured/i;
/// `request_recorded` tells that console the ask is already filed, so it need not file a twin.
fn no_provider_refusal(plan_request: Option<Value>) -> (StatusCode, Json<Value>) {
    let recorded = plan_request.is_some();
    // Did the buyer ALSO get an email? Only the customer-facing sentence changes on this flag; the
    // row is the record either way, so a mail failure never downgrades `request_recorded`.
    let receipt_sent = plan_request
        .as_ref()
        .and_then(|v| v.get("receipt_emailed"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    // THE BUYER'S BODY AND THE OPERATOR'S SETUP NOTE ARE DIFFERENT AUDIENCES (2026-10-25).
    // The note used to be appended to `message`, which this route hands to the CUSTOMER: the console
    // paints it into the upgrade panel and every other client (a mobile app, a direct API caller)
    // shows it verbatim, so "connect a provider's key in the admin panel" was an instruction
    // addressed to the operator being delivered to the person trying to pay. It is logged here
    // instead, which is where the operator actually reads it.
    tracing::warn!("checkout: {NO_PROVIDER_OPERATOR_NOTE}");
    let message = if recorded {
        let base = "No charge was made — nothing was sent to a payment provider, so you cannot be \
                    billed. Your request has been recorded for the platform team, who can switch \
                    this workspace onto the plan you picked by hand.";
        if receipt_sent {
            format!("{base} A copy of this request is in your inbox.")
        } else {
            base.to_string()
        }
    } else {
        "No charge was made — nothing was sent to a payment provider, so you cannot be billed. \
         Upgrades are not switched on for this installation yet, and your request could not be \
         recorded this time. Press Upgrade again in a moment; if it keeps failing, contact support."
            .to_string()
    };
    (
        // 424, not 503 (2026-11-17): this is the BUYER's arm, and it now matches ADASwift,
        // FunnelSwift, IncentiveSwift and WorkflowSwift, which all answer `FAILED_DEPENDENCY` with
        // this same `payment_provider_not_configured` code. A missing configuration is not a dead
        // service, and a 5xx is the one class this fleet's CDN may replace with its own error page,
        // which would swallow the buyer-first sentence below. Error code, message and the
        // request_recorded / receipt_emailed / plan_request facts are unchanged.
        StatusCode::FAILED_DEPENDENCY,
        Json(json!({
            "error": "payment_provider_not_configured",
            "message": message,
            "configured": false,
            "request_recorded": recorded,
            "receipt_emailed": receipt_sent,
            "plan_request": plan_request,
        })),
    )
}

const NO_PROVIDER_OPERATOR_NOTE: &str =
    "(Operator: connect a provider's key in the admin panel under Payment providers; until then \
     every upgrade press on a paid tier files a request in the Plan requests queue.)";

/// Everything the provider-refusal arm needs to write down what the buyer asked for.
///
/// Bundled rather than passed positionally: the arm needs ten facts, and a ten-argument function
/// is a place where two same-typed values (amount vs a uuid, currency vs billing_cycle) get
/// swapped without the compiler noticing.
struct RefusedCheckout<'a> {
    tenant_id: Uuid,
    user_id: Uuid,
    plan_id: Option<Uuid>,
    purchasable_type: &'a str,
    purchasable_id: Option<Uuid>,
    amount: f64,
    currency: &'a str,
    billing_cycle: &'a str,
    provider_type: &'a str,
    metadata: &'a Value,
    /// The rail the buyer chose, the list price it was quoted against and the discount it carried:
    /// a refused branch of the till is still a sale attempt, and its record must say which way the
    /// buyer tried to pay.
    rail: &'a str,
    list_cents: i64,
    discount_cents: i64,
}

/// A CONFIGURED PROVIDER THAT REFUSES IS NOT THE BUYER'S ERROR (2026-11-21).
///
/// The two create-session arms used to end in a bare `?`. Every OTHER dead end on this route
/// (`no_provider_refusal`, the hosted-payment-link hand-off) files the ask, mails the buyer a
/// receipt and tells the operator — but a provider that was configured and refused answered the
/// BUYER with the provider's own sentence ("Stripe refused the checkout session: Invalid API Key
/// provided: sk_test_…") while NO plan request was filed, NO receipt went out and NOBODY was told a
/// sale had just been attempted. The buyer cannot act on a credential error, and the operator never
/// learned a customer pressed Upgrade.
///
/// What this does, in the order the sibling apps proved (FunnelSwift d9f10d8, WorkflowSwift
/// 2aaea45, ADASwift d41d4ad): keep the provider's raw text in the LOG (the operator is the person
/// who can fix a key), write a `provider_error` row so the attempt is visible in the workspace's
/// history, file the plan request through the SAME dedupe the other refusal arms use, mail the
/// receipt and alert the operator (both senders suppress a synthetic requester — `probe_addr`), and
/// answer 424 with a buyer-first sentence that promises only what the record actually says.
///
/// Deliberately NOT returned to the buyer: the provider's message. It names a credential prefix, a
/// provider URL or an internal reason code, none of which the buyer can use and any of which reads
/// as this app leaking something.
async fn refuse_provider_failure(
    state: &AppState,
    refused: RefusedCheckout<'_>,
    provider_error: &AppError,
) -> (StatusCode, Json<Value>) {
    tracing::error!(
        tenant = %refused.tenant_id,
        provider = %refused.provider_type,
        plan = %refused.plan_id.map(|p| p.to_string()).unwrap_or_else(|| "none".to_string()),
        "checkout/create REFUSED by the payment provider: {provider_error:?}"
    );

    // The tier's own names, so the history row and the operator's queue agree on what was asked.
    let plan: Option<(String, String)> = match refused.plan_id {
        Some(pid) => {
            sqlx::query_as::<_, (String, String)>("SELECT slug, name FROM plans WHERE id = $1")
                .bind(pid)
                .fetch_optional(&state.pool)
                .await
                .unwrap_or(None)
        }
        None => None,
    };

    let mut stored_meta = if refused.metadata.is_object() {
        refused.metadata.clone()
    } else {
        json!({})
    };
    if let Some(obj) = stored_meta.as_object_mut() {
        obj.insert("reason".into(), json!("payment_provider_refused"));
        if let Some((slug, name)) = plan.as_ref() {
            obj.insert("plan_slug".into(), json!(slug));
            obj.insert("plan_name".into(), json!(name));
        }
    }
    // `provider_session_id` keeps its '' default: the provider never gave us one. The status is
    // what tells the history apart from a `pending` session a webhook is still expected for.
    let session_id = Uuid::new_v4();
    let written = sqlx::query(
        r#"INSERT INTO checkout_sessions
           (id, tenant_id, user_id, provider_type, purchasable_type, purchasable_id,
            amount, currency, status, metadata, rail, list_amount, discount_amount)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'provider_error', $9, $10, $11, $12)"#,
    )
    .bind(session_id)
    .bind(refused.tenant_id)
    .bind(refused.user_id)
    .bind(refused.provider_type)
    .bind(refused.purchasable_type)
    .bind(refused.purchasable_id)
    .bind(refused.amount)
    .bind(refused.currency)
    .bind(&stored_meta)
    .bind(refused.rail)
    // Same unit rule as the pending row: `amount` is dollars, so the two catalogue figures go in as
    // dollars too — otherwise the amounts-add-up CHECK rejects the history row and the attempt is
    // silently unrecorded.
    .bind(refused.list_cents as f64 / 100.0)
    .bind(refused.discount_cents as f64 / 100.0)
    .execute(&state.pool)
    .await;
    if let Err(e) = written {
        // Best effort: the buyer's ask and the operator's queue matter more than the history row,
        // and a bookkeeping failure must not turn a lost sale into a 500.
        tracing::error!("checkout/create: could not record the provider refusal: {e:?}");
    }

    let plan_request = record_checkout_plan_request(
        &state.pool,
        refused.tenant_id,
        refused.plan_id,
        "the payment provider refused the checkout session",
        true,
        refused.billing_cycle,
    )
    .await;
    let recorded = plan_request.is_some();
    // A second press while the first ask is open returns the existing row and mails NOTHING (the
    // dedupe is also the mail dedupe), so this is false on the repeat and true only on the fresh ask.
    let receipt_emailed = plan_request
        .as_ref()
        .and_then(|v| v.get("receipt_emailed"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let message = if recorded {
        "Nothing was charged — the payment provider could not start a checkout just now. Your \
         request has been recorded for the platform team, who can switch this workspace onto the \
         plan you picked by hand."
    } else {
        "Nothing was charged — the payment provider could not start a checkout just now. Your \
         request could not be recorded this time. Press Upgrade again in a moment; if it keeps \
         failing, contact support."
    };
    (
        // 424, the same class the no-provider arm answers with: the buyer's arm, passed through
        // Cloudflare verbatim (a 5xx is the one class the edge may replace with its own page).
        StatusCode::FAILED_DEPENDENCY,
        Json(json!({
            "error": "checkout_session_failed",
            "message": message,
            "configured": true,
            "request_recorded": recorded,
            "receipt_emailed": receipt_emailed,
            "plan_request": plan_request,
            "session_id": session_id.to_string(),
        })),
    )
}

/// File the customer's ask in the place the operator can act on it.
///
/// THE ASK USED TO DEPEND ON THE BROWSER FINISHING (2026-10-23). The console filed the request with
/// its own second call to `POST /tickets`, so a buyer who closed the tab between the refusal and
/// that call had asked for nothing, and the operator's "Plan requests waiting" tile stayed at 0
/// while customers were waiting. FunnelSwift shipped the server-side arm first; this is the same
/// shape on THIS app's own queue: a `tickets` row with `source='plan_request'` and `plan_slug`,
/// which is what `platform_stats` counts and what the operator's Plan requests queue resolves.
///
/// Deduped on ONE open request per (tenant, tier) — the key the customer door in
/// `tickets_handler.rs` already uses — so a second press, or the console's own follow-up call,
/// returns the existing row instead of a twin.
///
/// THE BUYER IS TOLD (2026-11-05). This used to file the row in silence — "no mail is queued here:
/// nothing was charged" — which is true about the MONEY and wrong about the CUSTOMER: pressing
/// Upgrade is the buying path while checkout is dark, and the sibling door (`POST /api/v1/tickets`)
/// has emailed a `billing_request_receipt` for the same ask since 2026-10-20. A second press while
/// the first is open returns the existing row and sends NOTHING (the dedupe is also the mail
/// dedupe), so one ask produces one receipt. `send_receipt` lets the hosted-payment-page hand-off
/// opt out: that buyer is on their way to pay, not waiting to hear from us.
async fn record_checkout_plan_request(
    db: &sqlx::PgPool,
    tenant_id: Uuid,
    plan_id: Option<Uuid>,
    why: &str,
    send_receipt: bool,
    billing_cycle: &str,
) -> Option<Value> {
    let plan_id = plan_id?;
    // BOTH figures, so the ask the operator reads is priced for the term the buyer pressed. A yearly
    // request quoted at the monthly rate is an invoice raised at the wrong amount.
    let plan: Result<Option<(String, String, f64, f64)>, sqlx::Error> = sqlx::query_as(
        "SELECT slug, name, COALESCE(NULLIF(price_monthly, 0), price)::float8, \
                COALESCE(price_yearly, 0)::float8 \
           FROM plans WHERE id = $1",
    )
    .bind(plan_id)
    .fetch_optional(db)
    .await;
    let (slug, name, monthly, yearly) = match plan {
        Ok(Some(row)) => row,
        Ok(None) => return None,
        Err(e) => {
            tracing::error!("checkout/create: could not read plan {plan_id}: {e:?}");
            return None;
        }
    };
    let yearly_ask = billing_cycle == "yearly";
    let price = if yearly_ask { yearly } else { monthly };
    let term_label = if yearly_ask { "year" } else { "month" };
    // A term the tier does not price is not an ask anybody can act on: the buyer is told on the
    // Plans screen (the button is not offered there) and no ticket is filed at a made-up rate.
    if price <= 0.0 {
        return None;
    }
    // The subject carries the term, and the dedupe keys on it, so a yearly ask and a monthly ask on
    // the same tier stay two distinct asks while a second press of the SAME one stays one ticket.
    let subject = if yearly_ask {
        format!("Upgrade request: {name} plan (yearly)")
    } else {
        format!("Upgrade request: {name} plan")
    };
    let open: Option<Uuid> = match sqlx::query_scalar(
        "SELECT id FROM tickets \
          WHERE tenant_id = $1 AND source = 'plan_request' \
            AND status IN ('open','in_progress') \
            AND plan_slug IS NOT DISTINCT FROM $2 \
            AND subject = $3 \
          ORDER BY created_at DESC LIMIT 1",
    )
    .bind(tenant_id)
    .bind(&slug)
    .bind(&subject)
    .fetch_optional(db)
    .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::error!("checkout/create: could not look for an open plan request: {e:?}");
            return None;
        }
    };
    if let Some(id) = open {
        return Some(json!({
            "id": id.to_string(),
            "plan_slug": slug,
            "plan_name": name,
            "already_open": true,
        }));
    }
    let id = Uuid::new_v4();
    let now = chrono::Utc::now();
    let body = format!(
        "This workspace pressed Upgrade on the {name} plan (${price:.2}/{term_label}) from Plan & \
         Billing and no charge was made: {why}, so the switch has to be completed by the team. The \
         buyer chose the {billing_cycle} term, so quote that price when the invoice is raised. Filed \
         by the checkout route itself, so the ask stands even if the buyer closed the tab."
    );
    let written: Result<(), sqlx::Error> = async {
        sqlx::query(
            "INSERT INTO tickets (id, tenant_id, subject, status, priority, assigned_to, \
                                  contact_id, source, created_at, updated_at, plan_slug) \
             VALUES ($1,$2,$3,'open','medium',NULL,NULL,'plan_request',$4,$4,$5)",
        )
        .bind(id)
        .bind(tenant_id)
        .bind(&subject)
        .bind(now)
        .bind(&slug)
        .execute(db)
        .await?;
        sqlx::query(
            "INSERT INTO ticket_messages (id, ticket_id, sender_type, sender_id, body, created_at) \
             VALUES ($1,$2,'agent',NULL,$3,$4)",
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(&body)
        .bind(now)
        .execute(db)
        .await?;
        Ok(())
    }
    .await;
    if let Err(e) = written {
        tracing::error!("checkout/create: could not record the plan request: {e:?}");
        return None;
    }
    // ONE ask, one receipt — the dedupe above is also the mail dedupe, so a second press in the
    // same state adds neither a ticket nor a message.
    let receipt_emailed = if send_receipt {
        super::tickets_handler::send_billing_request_receipt(db, tenant_id, &subject).await
    } else {
        false
    };
    if send_receipt {
        tracing::info!(
            "checkout/create: plan request {id} for tenant {tenant_id} — receipt emailed={receipt_emailed}"
        );
        // The customer was told; the OPERATOR must be too (2026-11-09). Only on the arm where the
        // request IS the buying path (`send_receipt` false means the buyer was handed to the plan's
        // own hosted payment page, so a completed payment settles it by webhook and an alert would
        // be noise). Best effort: the row is already written.
        if let Err(e) =
            crate::email::send_plan_request_operator_alert(db, tenant_id, &format!("{name} plan"))
                .await
        {
            tracing::warn!(
                "checkout/create: plan request {id} for tenant {tenant_id}: operator alert not sent: {e}"
            );
        }
    }
    Some(json!({
        "id": id.to_string(),
        "plan_slug": slug,
        "plan_name": name,
        "already_open": false,
        "receipt_emailed": receipt_emailed,
    }))
}

#[cfg(test)]
mod provider_sentinel_tests {
    //! A plan's `payment_provider` may hold the placeholder `none` (the Free tier, and any tier the
    //! operator has not wired up yet). Before 2026-10-19 that placeholder was handed straight to the
    //! provider lookup and its name was read back to the buyer on Plan & Billing:
    //! `No active none provider configured` — measured live in a browser on
    //! app.missedcallrespondr.com. These tests pin the rule that stops it.
    use super::*;

    #[test]
    fn the_placeholder_never_reads_as_a_provider_name() {
        for raw in ["none", "NONE", "None", "  none  ", "\tnone\n", "", "   "] {
            assert_eq!(
                recorded_provider(raw),
                None,
                "{raw:?} must not name a provider"
            );
        }
    }

    #[test]
    fn a_real_provider_survives_normalised() {
        assert_eq!(recorded_provider("stripe").as_deref(), Some("stripe"));
        assert_eq!(recorded_provider(" Stripe ").as_deref(), Some("stripe"));
        assert_eq!(recorded_provider("PAYPAL").as_deref(), Some("paypal"));
        assert_eq!(recorded_provider("square").as_deref(), Some("square"));
        assert_eq!(recorded_provider("paddle").as_deref(), Some("paddle"));
    }

    #[test]
    fn the_refusal_a_customer_reads_names_no_placeholder() {
        // Asserted against the REAL body the route returns, not a copied sentence (cron 2026-10-23:
        // the old version quoted a literal, so it would have kept passing after the route changed).
        // Two things must hold: the refusal keeps the words "payment provider" (the console keys its
        // "request the plan by hand" offer on /provider|not configured/i, and `handle()` throws
        // `error` first), and the buyer's own line never reads the internal `none` sentinel.
        let (status, body) = no_provider_refusal(None);
        // 424 since 2026-11-17, matching every sibling app's buyer arm (a 5xx is the class the CDN
        // may replace with its own page, which would hide the sentence asserted just below).
        assert_eq!(status, StatusCode::FAILED_DEPENDENCY);
        let value = body.0;
        let err = value["error"].as_str().unwrap_or("");
        let msg = value["message"].as_str().unwrap_or("");
        assert!(err.contains("provider"), "console key lost: {err:?}");
        assert!(
            msg.contains("No charge was made"),
            "buyer line missing: {msg:?}"
        );
        assert!(!msg.to_ascii_lowercase().contains(NO_PROVIDER_SENTINEL));
        // 2026-10-25: the operator's setup note belongs in the log, never in the buyer's body.
        // This route's `message` is painted into the CUSTOMER's upgrade panel (and shown verbatim
        // by every non-console client), so "connect a provider's key in the admin panel" must not
        // appear here at all.
        assert!(
            !msg.contains("Operator:") && !msg.contains("admin panel"),
            "the buyer's line carries the operator's setup note: {msg:?}"
        );
        assert_eq!(value["request_recorded"], serde_json::Value::Bool(false));
    }

    #[test]
    fn a_recorded_ask_is_told_to_the_buyer_and_to_the_console() {
        let recorded = json!({
            "id": Uuid::new_v4().to_string(),
            "plan_slug": "pro-monthly",
            "plan_name": "Pro Monthly",
            "already_open": false,
        });
        let (_status, body) = no_provider_refusal(Some(recorded));
        let value = body.0;
        assert_eq!(value["request_recorded"], serde_json::Value::Bool(true));
        assert_eq!(value["plan_request"]["plan_slug"], "pro-monthly");
        let msg = value["message"].as_str().unwrap_or("");
        assert!(msg.contains("request has been recorded"), "{msg:?}");
        assert!(msg.contains("No charge was made"), "{msg:?}");
    }
}
