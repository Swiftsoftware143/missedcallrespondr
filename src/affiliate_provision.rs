//! POST /api/internal/provision — the affiliate provisioning receiver (kanban t_c5bfbb0a).
//!
//! Target-side half of the affiliate blueprint. FunnelSwift (the flagship) sells a partner's
//! referral to THIS app; this door turns that event into a free, attributed account and one
//! "claim your account" mail. Contract:
//! `/opt/swift/docs/affiliate-target-side-contract-20261211.md` (behaviour §1-§7, money §"At checkout").
//!
//! WHY THIS DOOR SITS OUTSIDE `/api/v1`
//!   The app's one credential boundary governs `/api/v1` only (`auth::route_policy::is_guarded_path`).
//!   This receiver's credential is not a session and not the shared `x-internal-key`: it is an
//!   HMAC-SHA256 over `timestamp.body`, presented in `X-Timestamp` + `X-Signature`, and it is
//!   verified HERE, on the raw bytes, BEFORE anything is parsed. A caller that cannot sign cannot
//!   make this handler read a single field, and an install with no secret configured refuses every
//!   call (fail closed) instead of accepting an unauthenticated account mint.
//!
//! ATTRIBUTION LIVES ON THE (PERSON, PRODUCT) PAIR (kanban t_d776d77d; David, 2026-12-14: ONE
//! PERSON, ONE RECORD, ONE AFFILIATE PER SOFTWARE)
//!   `affiliate_attributions(person_email, product, affiliate_id)` — UNIQUE (person_email,
//!   product), write-once (`INSERT … ON CONFLICT DO NOTHING`, no UPDATE arm anywhere), so a later
//!   affiliate can never overwrite the first on the same product and an affiliate credited for one
//!   software takes no credit for another. `person_email` is the one person record (the address is
//!   the same identity `users_email_lower_key` declares unique) — the same email signing up for a
//!   second product links to that person, never a second customer row. `tenants
//!   .referred_by_affiliate_id` stays as a MIRROR for this app's own product, written under its
//!   `WHERE … IS NULL` guard; the money path reads ONLY the `missedcallrespondr` pair row.
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{ApiResult, AppError};
use crate::state::AppState;

/// The replay window the contract names: a `X-Timestamp` more than five minutes from now is refused.
const REPLAY_WINDOW_SECS: i64 = 300;

/// The claim link is for a person who may open their mail tomorrow; a week is long enough to be
/// useful and short enough that a leaked mailbox is not a permanent account takeover.
const SETUP_TOKEN_TTL_HOURS: i64 = 168;

/// The only event this receiver acts on.
const EVENT_FREE_ACCOUNT: &str = "provision.free_account";

/// This app's slug in the flagship's `target_app` vocabulary (`tag_handler` / `app_provision`).
pub const APP_SLUG: &str = "missedcallrespondr";

/// The software this app sells — the one product whose free account this app mints.
pub const PRODUCT_MISSEDCALL: &str = "missedcallrespondr";

/// The family's software slugs (the flagship's `affiliate_products.source_app` vocabulary).
/// Attribution is recorded PER product: an affiliate credited for one takes no credit for another.
const FLEET_PRODUCTS: &[&str] = &[
    "adaswift",
    "coreswift",
    "funnelswift",
    "incentiveswift",
    "missedcallrespondr",
    "workflowswift",
];

/// Resolve the software an attribution is FOR: the caller's `target_app`, normalized (trimmed,
/// lowercased). Absent means this app's own product. A slug outside the family's vocabulary is
/// REFUSED rather than stored: a typo must not split one product's attribution into two rows.
/// The one tolerated alias is the short name `missedcall`, which older senders used for this app.
fn resolve_product(target_app: Option<&str>) -> Result<String, AppError> {
    let raw = target_app
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let Some(raw) = raw else {
        return Ok(PRODUCT_MISSEDCALL.to_string());
    };
    if raw == "missedcall" {
        return Ok(PRODUCT_MISSEDCALL.to_string());
    }
    if FLEET_PRODUCTS.contains(&raw.as_str()) {
        Ok(raw)
    } else {
        Err(AppError::Validation(format!(
            "target_app '{raw}' is not a software this fleet sells — attribution is recorded per \
             product, and an unknown product is refused rather than stored against the wrong one"
        )))
    }
}

/// Record the ONE attribution for the (person, product) pair. `true` = this call wrote the row;
/// `false` = a row already existed and NOTHING was changed — first touch wins, the existing
/// affiliate is never overwritten. The unique index on (person_email, product) is the guard and
/// there is no UPDATE arm anywhere: a later affiliate cannot replace the first on the same product.
async fn record_attribution(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    email: &str,
    product: &str,
    affiliate_id: Uuid,
    tenant_id: Option<Uuid>,
    source: &str,
) -> Result<bool, AppError> {
    let inserted: Option<(Uuid,)> = sqlx::query_as(
        "INSERT INTO affiliate_attributions (person_email, product, affiliate_id, tenant_id, source) \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (person_email, product) DO NOTHING \
         RETURNING id",
    )
    .bind(email)
    .bind(product)
    .bind(affiliate_id)
    .bind(tenant_id)
    .bind(source)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(inserted.is_some())
}

/// Is this (person, product) pair already attributed?
async fn attribution_exists(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    email: &str,
    product: &str,
) -> Result<bool, AppError> {
    let found: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM affiliate_attributions WHERE person_email = $1 AND product = $2 LIMIT 1",
    )
    .bind(email)
    .bind(product)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(found.is_some())
}

/// Length-independent compare, so a wrong MAC cannot be found one byte at a time.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= (x ^ y) as usize;
    }
    diff == 0
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// `sha256=<hex HMAC-SHA256(timestamp + "." + raw body)>`, compared in constant time.
///
/// The signature covers the timestamp, so a captured body cannot be replayed with a fresh stamp
/// (that changes the message) and a captured signature cannot be re-used outside the window (§1).
fn signature_ok(secret: &str, timestamp: &str, body: &[u8], presented: &str) -> bool {
    let presented = presented.trim();
    let hex_part = presented.strip_prefix("sha256=").unwrap_or(presented);
    let Ok(presented_bytes) = hex::decode(hex_part) else {
        return false;
    };
    let mut mac = match Hmac::<Sha256>::new_from_slice(secret.as_bytes()) {
        Ok(m) => m,
        Err(_) => return false,
    };
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body);
    ct_eq(&presented_bytes, &mac.finalize().into_bytes())
}

/// Sign one body the way this receiver expects — used by the outbound upgrade event below, and by
/// the proof harness. `None` when the secret is unusable.
pub fn sign(secret: &str, body: &[u8]) -> Option<(String, String)> {
    let timestamp = chrono::Utc::now().timestamp().to_string();
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body);
    Some((
        timestamp,
        format!("sha256={}", hex::encode(mac.finalize().into_bytes())),
    ))
}

#[derive(Debug, Deserialize)]
struct ProvisionBody {
    /// The flagship's event id. The `Idempotency-Key` header is preferred, this is the fallback.
    #[serde(default)]
    event_id: Option<String>,
    /// `provision.free_account` — the only handled event; absent is accepted (older senders).
    #[serde(default)]
    event: Option<String>,
    email: String,
    #[serde(default)]
    full_name: Option<String>,
    /// Tolerated alias: some senders spell the person's name `name`.
    #[serde(default)]
    name: Option<String>,
    /// The partner this customer came from. Absent = an organic free account: it is created (or
    /// found) and left UNATTRIBUTED, which is exactly what the contract asks for.
    #[serde(default)]
    affiliate_id: Option<Uuid>,
    /// The software this attribution is FOR. Absent = this app's own product. A sibling product's
    /// referral records its own (person, product) row and mints NO account here; an unknown slug is
    /// refused (422).
    #[serde(default)]
    target_app: Option<String>,
    /// The workspace label when the flagship knows it (company name).
    #[serde(default)]
    workspace_name: Option<String>,
    #[serde(default)]
    consent: Option<serde_json::Value>,
}

/// Is this address suppressed (bounce / complaint / a full opt-out)? §7: suppressed mints nothing.
async fn suppressed(db: &PgPool, email: &str) -> Result<bool, AppError> {
    let found: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1
             FROM email_suppressions
            WHERE lower(address) = $1
              AND (
                    reason IN ('hard_bounce', 'complaint', 'manual')
                 OR (reason = 'unsubscribed' AND mail_class = 'all')
              )
            LIMIT 1"#,
    )
    .bind(email)
    .fetch_optional(db)
    .await?;
    Ok(found.is_some())
}

/// The shared secret, or an empty string when this install has none (fail closed).
///
/// `AFFILIATE_HMAC_SECRET` in the environment wins; otherwise the operator's own value in
/// `admin_settings` (key `affiliate_hmac_secret`) is used. Two sources on purpose: the env file is
/// root-only and needs a container recreate to rotate, while the settings row rotates with an
/// UPDATE. BOTH empty means this install cannot verify anybody, so every call is refused.
async fn shared_secret(db: &PgPool) -> String {
    if let Ok(v) = std::env::var("AFFILIATE_HMAC_SECRET") {
        let v = v.trim();
        if !v.is_empty() {
            return v.to_string();
        }
    }
    sqlx::query_scalar::<_, Option<String>>(
        "SELECT value #>> '{}' FROM admin_settings WHERE key = 'affiliate_hmac_secret'",
    )
    .fetch_optional(db)
    .await
    .ok()
    .flatten()
    .flatten()
    .map(|v| v.trim().to_string())
    .unwrap_or_default()
}

/// Drop the idempotency claim so a caller's retry can try again.
///
/// The claim row is committed before the account writer runs (that writer owns its own transaction
/// and cannot be nested), so a failure afterwards must not leave an event id marked done with no
/// account behind it — that would make every retry answer `already_processed` forever.
async fn release_claim(db: &PgPool, event_id: &str) {
    if let Err(e) = sqlx::query("DELETE FROM processed_provisioning_events WHERE event_id = $1")
        .bind(event_id)
        .execute(db)
        .await
    {
        tracing::error!(
            event = "affiliate_provision_claim_release_failed",
            event_id = %event_id,
            error = ?e,
            "the event id stays claimed; a retry will answer already_processed"
        );
    }
}

/// `POST /api/internal/provision`.
///
/// Answers: 201 `provisioned` · 200 `attributed` | `already_attributed` | `already_exists` |
/// `already_processed` | `suppressed` · 401 bad/stale credential · 422 unusable body/address/plan ·
/// 503 secret not configured on this install.
pub async fn handle_provision(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    // ── 1. The credential, fail closed, BEFORE parsing anything ────────────────────────────────
    let secret = shared_secret(&state.pool).await;
    if secret.is_empty() {
        tracing::error!(
            event = "affiliate_provision_refused",
            reason = "secret_not_configured",
            "AFFILIATE_HMAC_SECRET is unset: refusing every provisioning call"
        );
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "status": "refused",
                "reason": "receiver_not_configured",
                "message": "This install has no affiliate provisioning secret configured, so nothing was created.",
            })),
        )
            .into_response());
    }

    let timestamp = match header(&headers, "x-timestamp") {
        Some(v) => v.trim().to_string(),
        None => {
            tracing::warn!(
                event = "affiliate_provision_refused",
                reason = "missing_timestamp"
            );
            return Err(AppError::Unauthorized("missing X-Timestamp".into()));
        }
    };
    let presented = match header(&headers, "x-signature") {
        Some(v) => v.to_string(),
        None => {
            tracing::warn!(
                event = "affiliate_provision_refused",
                reason = "missing_signature"
            );
            return Err(AppError::Unauthorized("missing X-Signature".into()));
        }
    };
    let Ok(sent_at) = timestamp.parse::<i64>() else {
        tracing::warn!(
            event = "affiliate_provision_refused",
            reason = "unparseable_timestamp"
        );
        return Err(AppError::Unauthorized(
            "X-Timestamp is not unix seconds".into(),
        ));
    };
    let skew = chrono::Utc::now().timestamp() - sent_at;
    if skew.abs() > REPLAY_WINDOW_SECS {
        tracing::warn!(
            event = "affiliate_provision_refused",
            reason = "stale_timestamp",
            skew_seconds = skew
        );
        return Err(AppError::Unauthorized(
            "X-Timestamp is outside the 300 s replay window".into(),
        ));
    }
    if !signature_ok(&secret, &timestamp, &body, &presented) {
        tracing::warn!(
            event = "affiliate_provision_refused",
            reason = "bad_signature"
        );
        return Err(AppError::Unauthorized("signature mismatch".into()));
    }

    // ── 2. Parse only now that the bytes are proven to be the sender's ─────────────────────────
    let req: ProvisionBody = serde_json::from_slice(&body)
        .map_err(|e| AppError::BadRequest(format!("invalid provisioning body: {e}")))?;

    if let Some(event) = req.event.as_deref() {
        if event != EVENT_FREE_ACCOUNT {
            return Err(AppError::Validation(format!(
                "event '{event}' is not handled by this receiver (only '{EVENT_FREE_ACCOUNT}')"
            )));
        }
    }

    let event_id = header(&headers, "idempotency-key")
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .or_else(|| req.event_id.clone())
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| {
            AppError::BadRequest(
                "missing Idempotency-Key header (the event id) — refusing to mint without one"
                    .to_string(),
            )
        })?;

    // ── 3. The address ─────────────────────────────────────────────────────────────────────────
    let email = crate::security::email_addr::normalize(&req.email).map_err(AppError::Validation)?;
    // A reserved address (.invalid, example.*, .local …) can never receive the claim link, so a REAL
    // caller naming one is refused: minting it would orphan a workspace and bounce against the
    // sending domain. The fleet's own probe harness announces itself with `x-swift-harness`, and an
    // address on a fleet-owned domain is attributable by itself (`for_machine_door`) — the same two
    // arms the app's other machine doors use, so a probe account stays reapable.
    let harness = crate::probe_harness::from_headers(&headers)
        .or_else(|| crate::probe_harness::for_machine_door(&email));
    if harness.is_none() && crate::security::email_addr::is_reserved_address(&email) {
        return Err(AppError::Validation(format!(
            "email '{email}' can never receive a claim link — refusing to mint an account on it"
        )));
    }

    let name = req
        .full_name
        .as_deref()
        .or(req.name.as_deref())
        .unwrap_or("")
        .trim()
        .to_string();
    let name = if name.is_empty() {
        email
            .split('@')
            .next()
            .unwrap_or("Account Holder")
            .to_string()
    } else {
        name
    };
    let account_name = req
        .workspace_name
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{name}'s Workspace"));

    // ── 4. Suppression: an address that hard-bounced or complained mints nothing ───────────────
    if suppressed(&state.pool, &email).await? {
        tracing::info!(
            event = "affiliate_provision_suppressed",
            event_id = %event_id,
            "address is suppressed: no account created"
        );
        return Ok((StatusCode::OK, Json(json!({ "status": "suppressed" }))).into_response());
    }

    // ── 5. The free plan, resolved IN THIS APP (a sibling's plan name cannot resolve here) ─────
    let plan_slug = crate::handlers::provision_handler::admin_setting_str(
        &state.pool,
        "provision_entry_plan_slug",
        "free",
    )
    .await?;
    let plan_ok: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM plans WHERE slug = $1 AND is_active = true \
           AND price = 0 AND price_monthly = 0 LIMIT 1",
    )
    .bind(&plan_slug)
    .fetch_optional(&state.pool)
    .await?;
    if plan_ok.is_none() {
        return Err(AppError::Validation(format!(
            "no free plan '{plan_slug}' is configured in this app, so nothing was created"
        )));
    }

    // ── 5b. WHICH SOFTWARE this attribution is for (kanban t_d776d77d) ─────────────────────────
    // Attribution is stored on the (person, product) pair, so the product is resolved BEFORE the
    // claim and carried into every write. Absent `target_app` means the software this app sells;
    // an unknown slug is refused (422) rather than stored against the wrong product.
    let product = resolve_product(req.target_app.as_deref())?;
    let is_missedcall = product == PRODUCT_MISSEDCALL;

    // ── 6. Claim the event id. The primary key IS the idempotency guard. ───────────────────────
    let claimed: Option<(String,)> = sqlx::query_as(
        "INSERT INTO processed_provisioning_events (event_id, app, status, email) \
         VALUES ($1, $2, 'processing', $3) \
         ON CONFLICT (event_id) DO NOTHING \
         RETURNING event_id",
    )
    .bind(&event_id)
    .bind(APP_SLUG)
    .bind(&email)
    .fetch_optional(&state.pool)
    .await?;

    if claimed.is_none() {
        tracing::info!(
            event = "affiliate_provision_already_processed",
            event_id = %event_id,
            "the same event id was already applied; nothing changed"
        );
        return Ok((
            StatusCode::OK,
            Json(json!({ "status": "already_processed", "created": false })),
        )
            .into_response());
    }

    // ── 7a. Does this address already hold a login? One address = one account, forever. ───────
    let existing: Option<(Uuid, Uuid)> =
        sqlx::query_as("SELECT id, tenant_id FROM users WHERE lower(email) = $1 LIMIT 1")
            .bind(&email)
            .fetch_optional(&state.pool)
            .await?;

    if let Some((_user_id, tenant_id)) = existing {
        // THE PAIR DECIDES (kanban t_d776d77d; David 2026-12-14: ONE PERSON, ONE RECORD, ONE
        // AFFILIATE PER SOFTWARE): an existing attribution for THIS (person, product) answers
        // `already_attributed` whatever affiliate is asking now — first touch wins on the pair.
        // A referral for a DIFFERENT product gets its own row, so the same person can be credited
        // to a different affiliate for a different software. The same email is the same person
        // (`users_email_lower_key` is UNIQUE): this branch never mints a second customer record.
        let mut tx = state.pool.begin().await?;
        let status = if let Some(affiliate_id) = req.affiliate_id {
            if record_attribution(
                &mut tx,
                &email,
                &product,
                affiliate_id,
                Some(tenant_id),
                "provision",
            )
            .await?
            {
                // The account column stays a MIRROR for the software this app sells, guarded so
                // a concurrent writer cannot overwrite the first attribution.
                if is_missedcall {
                    sqlx::query(
                        "UPDATE tenants SET referred_by_affiliate_id = $1, referred_at = NOW(), \
                          updated_at = NOW() \
                          WHERE id = $2 AND referred_by_affiliate_id IS NULL",
                    )
                    .bind(affiliate_id)
                    .bind(tenant_id)
                    .execute(&mut *tx)
                    .await?;
                }
                "attributed"
            } else {
                "already_attributed"
            }
        } else if attribution_exists(&mut tx, &email, &product).await? {
            "already_attributed"
        } else {
            // No referral in this call (organic) and no attribution on the pair: nothing to do.
            "already_exists"
        };

        sqlx::query(
            "UPDATE processed_provisioning_events SET status = $1, tenant_id = $2 WHERE event_id = $3",
        )
        .bind(status)
        .bind(tenant_id)
        .bind(&event_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        tracing::info!(
            event = "affiliate_provision_existing",
            event_id = %event_id,
            status = status,
            tenant = %tenant_id,
            product = %product
        );
        return Ok((
            StatusCode::OK,
            Json(json!({
                "status": status,
                "account_id": tenant_id.to_string(),
                "product": product,
                "created": false,
            })),
        )
            .into_response());
    }

    // ── 7a2. A software this app does not sell: the person is a shared record and the
    // attribution is a per-product fact, so the row is recorded against the existing person and
    // NO MissedCall Respondr account is minted (there is nothing here to sell them). One email =
    // one person; this arm never creates a second customer row.
    if !is_missedcall {
        let mut tx = state.pool.begin().await?;
        let status = match req.affiliate_id {
            Some(affiliate_id) => {
                if record_attribution(&mut tx, &email, &product, affiliate_id, None, "provision")
                    .await?
                {
                    "attributed"
                } else {
                    "already_attributed"
                }
            }
            None => "no_affiliate",
        };

        sqlx::query("UPDATE processed_provisioning_events SET status = $1 WHERE event_id = $2")
            .bind(status)
            .bind(&event_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;

        tracing::info!(
            event = "affiliate_provision_other_product",
            event_id = %event_id,
            status = status,
            product = %product,
            "attribution recorded for a product this app does not sell; no account minted"
        );
        return Ok((
            StatusCode::OK,
            Json(json!({
                "status": status,
                "product": product,
                "created": false,
            })),
        )
            .into_response());
    }

    // ── 7b. A new account, minted by the app's ONE account writer. The password is random and
    // discarded: the person sets their own through the claim link, so no password travels by mail.
    let password = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let password_hash = crate::auth::models::hash_password(&password)
        .map_err(|e| AppError::Internal(e.to_string()))?;
    let account_slug =
        match crate::auth::signup::unique_account_slug(&state.pool, &account_name).await {
            Ok(s) => s,
            Err(e) => {
                release_claim(&state.pool, &event_id).await;
                return Err(e);
            }
        };

    let ids = match crate::auth::signup::create_account(
        &state,
        crate::auth::signup::NewAccount {
            email: &email,
            name: &name,
            password_hash: &password_hash,
            account_name: &account_name,
            account_slug: Some(&account_slug),
            plan_slug: &plan_slug,
            role: "account_owner",
            probe_harness: harness.as_deref(),
        },
    )
    .await
    {
        Ok(ids) => ids,
        Err(e) => {
            // Nothing was written by the writer itself (it is one transaction), but the claim row is
            // ours to undo so the caller's retry is not refused as a duplicate.
            release_claim(&state.pool, &event_id).await;
            return Err(e);
        }
    };
    let tenant_id = ids.account_id;

    // ── 7c. Attribution + the single-use setup token + the event outcome, one transaction ──────
    let outcome = async {
        let mut tx = state.pool.begin().await?;

        if let Some(affiliate_id) = req.affiliate_id {
            // The pair row IS the attribution (kanban t_d776d77d); the guarded UPDATE below keeps
            // `tenants.referred_by_affiliate_id` as the mirror for this app's own product only.
            record_attribution(
                &mut tx,
                &email,
                &product,
                affiliate_id,
                Some(tenant_id),
                "provision",
            )
            .await?;
            sqlx::query(
                "UPDATE tenants SET referred_by_affiliate_id = $1, referred_at = NOW(), \
                  updated_at = NOW() \
                  WHERE id = $2 AND referred_by_affiliate_id IS NULL",
            )
            .bind(affiliate_id)
            .bind(tenant_id)
            .execute(&mut *tx)
            .await?;
        }

        // The customer holds no password: latch the state that makes the console offer the "choose
        // your own password" door, exactly as it does for a credentials mail that failed.
        sqlx::query("UPDATE users SET password_undelivered = true WHERE id = $1")
            .bind(ids.user_id)
            .execute(&mut *tx)
            .await?;

        // The single-use setup token, in the table the reset flow already uses. This app stores a
        // DIGEST (`security::reset_token::hash`), never the raw bearer; `tenant_id` is NOT NULL
        // (migration 000097) so the account is written at issue time.
        let raw_token = Uuid::new_v4().to_string();
        let expires_at = chrono::Utc::now() + chrono::Duration::hours(SETUP_TOKEN_TTL_HOURS);
        sqlx::query(
            "INSERT INTO password_resets (user_id, token, expires_at, tenant_id) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(ids.user_id)
        .bind(crate::security::reset_token::hash(&raw_token))
        .bind(expires_at)
        .bind(tenant_id)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE processed_provisioning_events SET status = 'provisioned', tenant_id = $1 \
              WHERE event_id = $2",
        )
        .bind(tenant_id)
        .bind(&event_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok::<String, AppError>(raw_token)
    }
    .await;

    let raw_token = match outcome {
        Ok(t) => t,
        Err(e) => {
            // The account exists but has no claim token; the retry must be able to finish it, so the
            // claim row is released and the caller sees the error.
            release_claim(&state.pool, &event_id).await;
            tracing::error!(
                event = "affiliate_provision_incomplete",
                event_id = %event_id,
                tenant = %tenant_id,
                error = ?e,
                "account minted but its claim token/attribution did not commit; event released for retry"
            );
            return Err(e);
        }
    };

    tracing::info!(
        event = "affiliate_provision_created",
        event_id = %event_id,
        tenant = %tenant_id,
        user = %ids.user_id,
        plan = %plan_slug,
        affiliate = req.affiliate_id.map(|a| a.to_string()).unwrap_or_else(|| "-".into()),
        target_app = req.target_app.as_deref().unwrap_or("-"),
        consent = req.consent.is_some(),
        "affiliate_provision: minted an attributed free account"
    );

    // ONE claim mail. Never a password: the token in the link is the only credential that travels.
    crate::email::send_claim_email(&state.pool, tenant_id, &email, &name, &raw_token).await;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "status": "provisioned",
            "account_id": tenant_id.to_string(),
            "plan_slug": plan_slug,
            "login_email": email,
            "created": true,
        })),
    )
        .into_response())
}

/// The attribution a charge must carry, read from the (person, product) PAIR at charge time.
///
/// `(affiliate_id, app_slug)` or `None`. THE PAIR IS THE SOURCE OF TRUTH (kanban t_d776d77d): the
/// money path reads ONLY the `(owner email, 'missedcallrespondr')` row, so an affiliate credited
/// for another software can never ride this app's charge. `tenants.referred_by_affiliate_id` is
/// only a fallback mirror for an account that predates the pair table. The caller sends NEITHER
/// gateway field when this is `None` — an empty string is a value to some gateways, and a blank
/// merchant reference reads as a real one.
pub async fn attribution_for_checkout(
    db: &PgPool,
    tenant_id: Uuid,
) -> Result<Option<(String, String)>, AppError> {
    let row: Option<(Option<Uuid>,)> = sqlx::query_as(
        "WITH owner AS ( \
             SELECT lower(email) AS person_email \
               FROM users \
              WHERE tenant_id = $1 \
              ORDER BY CASE WHEN role = 'account_owner' THEN 0 WHEN role = 'admin' THEN 1 ELSE 2 END, \
                       created_at ASC \
              LIMIT 1 \
         ) \
         SELECT COALESCE( \
             (SELECT a.affiliate_id \
                FROM affiliate_attributions a \
                JOIN owner o ON a.person_email = o.person_email \
               WHERE a.product = $2 \
               ORDER BY a.created_at ASC \
               LIMIT 1), \
             (SELECT t.referred_by_affiliate_id FROM tenants t WHERE t.id = $1))",
    )
    .bind(tenant_id)
    .bind(PRODUCT_MISSEDCALL)
    .fetch_optional(db)
    .await?;
    Ok(row
        .and_then(|(v,)| v)
        .map(|affiliate| (affiliate.to_string(), APP_SLUG.to_string())))
}

/// Where the affiliate STATUS event is POSTed. One resolver, so what the status reader reports as
/// "configured" is exactly the address `notify_user_upgraded` would use.
fn upgrade_events_url() -> String {
    std::env::var("FUNNELSWIFT_AFFILIATE_EVENTS_URL")
        .ok()
        .or_else(|| {
            std::env::var("FUNNELSWIFT_URL").ok().map(|u| {
                format!(
                    "{}/api/internal/events/user-upgraded",
                    u.trim_end_matches('/')
                )
            })
        })
        .unwrap_or_default()
}

/// WHAT A MACHINE READS (the MCP door's affiliate half, card t_fe4d0e10).
///
/// This app has no affiliate CRUD of its own — the affiliate system lives in FunnelSwift and this
/// app holds only what the provisioning contract gave it: the account's attribution
/// (`tenants.referred_by_affiliate_id`, write-once) and the provisioning events that landed on it.
/// So the read answers exactly that, plus whether the two things the STATUS half needs are armed —
/// without which an upgrade badge in FunnelSwift can never move, which is invisible from this side
/// unless something asks.
pub async fn mcp_status(pool: &PgPool, tenant: Uuid) -> Result<Value, AppError> {
    let account: Option<(Option<Uuid>, Option<chrono::DateTime<chrono::Utc>>)> =
        sqlx::query_as("SELECT referred_by_affiliate_id, referred_at FROM tenants WHERE id = $1")
            .bind(tenant)
            .fetch_optional(pool)
            .await?;
    let (affiliate, referred_at) = account.unwrap_or((None, None));

    type EventRow = (
        String,
        String,
        String,
        Option<chrono::DateTime<chrono::Utc>>,
    );
    let events: Vec<EventRow> = sqlx::query_as(
        "SELECT event_id, app, status, created_at
           FROM processed_provisioning_events
          WHERE tenant_id = $1
          ORDER BY created_at DESC
          LIMIT 50",
    )
    .bind(tenant)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let secret_configured = !shared_secret(pool).await.is_empty();
    let events_url = upgrade_events_url();
    let events_url_configured = !events_url.trim().is_empty();

    Ok(json!({
        "attribution": {
            "attributed": affiliate.is_some(),
            "affiliate_id": affiliate.map(|a| a.to_string()),
            "referred_at": referred_at,
            "app_slug": APP_SLUG,
        },
        "provisioning_events": events.into_iter().map(|(event_id, app, status, created_at)| json!({
            "event_id": event_id,
            "app": app,
            "status": status,
            "created_at": created_at,
        })).collect::<Vec<_>>(),
        // The status half's two arms. A FALSE here is the reason an upgrade badge never moves, and
        // it is reported as a fact about this install, never as a value.
        "flagship": {
            "status_event_armed": secret_configured && events_url_configured,
            "hmac_secret_configured": secret_configured,
            "events_url_configured": events_url_configured,
        },
    }))
}

/// Tell the flagship an attributed account upgraded, so the affiliate's dashboard badge moves
/// Free -> Upgraded (kanban t_c5bfbb0a, comment 2026-12-11).
///
/// Money and status travel separately on purpose: a payment webhook can lag behind the upgrade, and
/// the dashboard must not claim an upgrade that has not happened. This is the status half, and it is
/// sent AFTER the plan change is committed. Best effort: a flagship that is down must never fail the
/// customer's upgrade, so this logs and returns.
pub async fn notify_user_upgraded(pool: &PgPool, tenant_id: Uuid, new_plan_tier: &str) {
    let attribution = match attribution_for_checkout(pool, tenant_id).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(event = "affiliate_user_upgraded_lookup_failed", tenant = %tenant_id, error = ?e);
            return;
        }
    };
    let Some((affiliate, _slug)) = attribution else {
        return; // Not an attributed account: nothing to tell the flagship.
    };

    let owner_email: Option<String> = sqlx::query_scalar(
        "SELECT email FROM users WHERE tenant_id = $1 AND role = 'account_owner' \
          ORDER BY created_at ASC LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await
    .unwrap_or(None);
    let Some(owner_email) = owner_email else {
        tracing::warn!(
            event = "affiliate_user_upgraded_no_owner",
            tenant = %tenant_id,
            "attributed account has no active user to name; no upgrade event sent"
        );
        return;
    };

    let secret = shared_secret(pool).await;
    if secret.is_empty() {
        tracing::warn!(
            event = "affiliate_user_upgraded_skipped",
            reason = "secret_not_configured",
            "AFFILIATE_HMAC_SECRET is unset; the flagship cannot verify an upgrade event"
        );
        return;
    }

    let base = upgrade_events_url();
    if base.trim().is_empty() {
        tracing::warn!(
            event = "affiliate_user_upgraded_skipped",
            reason = "no_funnelswift_url",
            "neither FUNNELSWIFT_AFFILIATE_EVENTS_URL nor FUNNELSWIFT_URL is set"
        );
        return;
    }

    let body = json!({
        "email": owner_email,
        "target_app_slug": APP_SLUG,
        "affiliate_id": affiliate,
        "new_plan_tier": new_plan_tier,
    })
    .to_string();
    let Some((timestamp, signature)) = sign(&secret, body.as_bytes()) else {
        tracing::warn!(
            event = "affiliate_user_upgraded_skipped",
            reason = "signing_failed"
        );
        return;
    };

    match reqwest::Client::new()
        .post(&base)
        .header("Content-Type", "application/json")
        .header("X-Timestamp", timestamp)
        .header("X-Signature", signature)
        .body(body)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => tracing::info!(
            event = "affiliate_user_upgraded_sent",
            tenant = %tenant_id,
            tier = new_plan_tier,
            status = resp.status().as_u16()
        ),
        Ok(resp) => tracing::warn!(
            event = "affiliate_user_upgraded_refused",
            tenant = %tenant_id,
            status = resp.status().as_u16(),
            "the flagship refused the upgrade event"
        ),
        Err(e) => tracing::warn!(
            event = "affiliate_user_upgraded_unreachable",
            tenant = %tenant_id,
            error = ?e,
            "the flagship could not be reached for the upgrade event"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mac(secret: &str, ts: &str, body: &[u8]) -> String {
        let mut m = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        m.update(ts.as_bytes());
        m.update(b".");
        m.update(body);
        format!("sha256={}", hex::encode(m.finalize().into_bytes()))
    }

    #[test]
    fn signature_accepts_the_sender_and_refuses_a_changed_body() {
        let body = br#"{"email":"a@b.co"}"#;
        let good = mac("s3cret", "1700000000", body);
        assert!(signature_ok("s3cret", "1700000000", body, &good));
        assert!(signature_ok(
            "s3cret",
            "1700000000",
            body,
            good.trim_start_matches("sha256=")
        ));
        assert!(!signature_ok(
            "s3cret",
            "1700000000",
            br#"{"email":"x@b.co"}"#,
            &good
        ));
        assert!(!signature_ok("other", "1700000000", body, &good));
        assert!(!signature_ok("s3cret", "1700000001", body, &good));
        assert!(!signature_ok("s3cret", "1700000000", body, "sha256=zz"));
        assert!(!signature_ok("s3cret", "1700000000", body, ""));
    }

    #[test]
    fn sign_round_trips_through_the_verifier() {
        let body = br#"{"a":1}"#;
        let (ts, sig) = sign("k", body).expect("sign");
        assert!(signature_ok("k", &ts, body, &sig));
    }

    #[test]
    fn product_defaults_to_this_app_and_refuses_an_unknown_slug() {
        assert_eq!(resolve_product(None).unwrap(), "missedcallrespondr");
        assert_eq!(resolve_product(Some("  ")).unwrap(), "missedcallrespondr");
        // Case and padding are normalised, so one product is one key.
        assert_eq!(
            resolve_product(Some(" MissedCallRespondr ")).unwrap(),
            "missedcallrespondr"
        );
        assert_eq!(
            resolve_product(Some("missedcall")).unwrap(),
            "missedcallrespondr"
        );
        assert_eq!(resolve_product(Some("ADASwift")).unwrap(), "adaswift");
        // An unknown slug is refused rather than stored (no silent split of a product's rows).
        assert!(resolve_product(Some("missedcall-respondr")).is_err());
        assert!(resolve_product(Some("not_an_app")).is_err());
    }
}
