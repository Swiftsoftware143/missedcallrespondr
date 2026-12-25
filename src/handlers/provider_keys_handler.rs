use axum::extract::{Extension, Path, State};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::config::Claims;
use crate::error::AppError;
use crate::state::AppState;
use crate::validation::{check_len, check_opt_len, max};

type ApiResult<T> = Result<T, AppError>;

#[derive(Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct ProviderKey {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub provider: String,
    pub api_key: String,
    pub base_url: Option<String>,
    pub metadata: Option<Value>,
    pub is_active: bool,
    pub scope: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize)]
pub struct MaskedProviderKey {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub provider: String,
    pub api_key: String,
    pub base_url: Option<String>,
    pub metadata: Option<Value>,
    pub is_active: bool,
    pub scope: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UpsertProviderKeyRequest {
    pub provider: String,
    pub api_key: String,
    pub base_url: Option<String>,
    pub metadata: Option<Value>,
    pub scope: Option<String>,
}

pub fn mask_key(key: &str) -> String {
    if key.len() <= 6 {
        return String::from("****");
    }
    let first3 = &key[..3];
    let last3 = &key[key.len() - 3..];
    format!("{}...{}", first3, last3)
}

pub async fn list_provider_keys(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> ApiResult<Json<Vec<MaskedProviderKey>>> {
    let tenant_id: Uuid = claims.aid;

    let keys = sqlx::query_as::<_, ProviderKey>(
        "SELECT pk.id, pk.tenant_id, pk.provider, pk.api_key, pk.base_url, pk.metadata, pk.is_active, pk.scope, pk.created_at, pk.updated_at
         FROM provider_keys pk
         WHERE pk.tenant_id = $1
         ORDER BY pk.provider"
    )
    .bind(tenant_id)
    .fetch_all(&state.pool)
    .await?;

    // `pk.api_key` holds `enc:v1:` ciphertext at rest. Decrypt ONLY to build the mask — the
    // mask must come from the plaintext, because masking the ciphertext would leak the head and
    // tail of the ciphertext and tell the customer nothing. A row that cannot be decrypted still
    // returns a mask instead of failing the whole list, and the ciphertext is never returned.
    let mut masked: Vec<MaskedProviderKey> = Vec::with_capacity(keys.len());
    for k in keys {
        let plaintext = match crate::security::provider_key_crypto::decrypt_from_storage(
            &state.pool,
            &k.api_key,
        )
        .await
        {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(
                    provider = %k.provider,
                    error = %e,
                    "provider key could not be decrypted for masking"
                );
                String::new()
            }
        };

        masked.push(MaskedProviderKey {
            id: k.id,
            tenant_id: k.tenant_id,
            provider: k.provider,
            api_key: mask_key(&plaintext),
            base_url: k.base_url,
            metadata: k.metadata,
            is_active: k.is_active,
            scope: k.scope,
            created_at: k.created_at,
            updated_at: k.updated_at,
        });
    }

    Ok(Json(masked))
}

pub async fn upsert_provider_key(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(req): Json<UpsertProviderKeyRequest>,
) -> ApiResult<Json<Value>> {
    let tenant_id: Uuid = claims.aid;

    check_len("provider", &req.provider, max::PROVIDER_KEYS_PROVIDER)?;
    check_opt_len(
        "base_url",
        req.base_url.as_deref(),
        max::PROVIDER_KEYS_BASE_URL,
    )?;
    check_opt_len("scope", req.scope.as_deref(), max::PROVIDER_KEYS_SCOPE)?;

    // Verify the provider exists — AND that this app can actually SPEND it. A catalogue row whose
    // key no code path in MissedCall Respondr reads is not offerable: storing a credential nothing
    // can spend is the defect this closes (migrations/000036_provider_coming_soon.sql, kanban
    // t_3bdea5eb; same class as the ADASwift e2e0d35 / WorkflowSwift 083-087 thread). `is_active` is
    // deliberately NOT touched — the row stays VISIBLE in both consoles with a Coming Soon badge;
    // only the WRITE is refused here.
    let provider_row = sqlx::query_as::<_, (String, bool)>(
        "SELECT name, coming_soon FROM available_providers WHERE key = $1",
    )
    .bind(&req.provider)
    .fetch_optional(&state.pool)
    .await?;

    let Some((provider_name, coming_soon)) = provider_row else {
        return Err(AppError::BadRequest(format!(
            "Unknown provider: {}",
            req.provider
        )));
    };

    if coming_soon {
        return Err(AppError::BadRequest(format!(
            "{provider_name} is Coming Soon and cannot be connected yet — nothing in MissedCall Respondr reads its key."
        )));
    }

    // BYOK gate: when saving a telephony key, check the tenant's plan allows BYOK. Both providers
    // are telephony credentials this app spends, so both are gated identically (kanban t_f6841613).
    if req.provider == "telnyx" || req.provider == "twilio" {
        let plan_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT plan_id FROM tenant_plans WHERE tenant_id = $1 AND status = 'active'",
        )
        .bind(tenant_id)
        .fetch_optional(&state.pool)
        .await?
        .flatten();

        if let Some(pid) = plan_id {
            // The BYOK grant is read through the ONE feature module (kanban t_dd2f7e32): the same
            // `feature_limits` row the admin panel's "Set plan feature" control writes, so a row the
            // admin assigns is the row this gate reads. Non-zero = granted (`-1` unlimited / `1` on),
            // `0` = not available, absent = refused — the same vocabulary the panel's catalogue
            // reports and `features::resolve_flag` uses.
            let byok_allowed =
                crate::features::entitlement_for_plan(&state.pool, pid, "bring_your_own_key")
                    .await?;

            let allowed = matches!(byok_allowed, Some(v) if v != 0);

            if !allowed {
                return Err(AppError::BadRequest(format!(
                    "Bring Your Own Key is not available on your current plan. Upgrade to Pro or \
                     Enterprise to use your own {} key.",
                    req.provider
                )));
            }
        } else {
            return Err(AppError::BadRequest(String::from(
                "You do not have an active plan. Select a plan before configuring BYOK.",
            )));
        }
    }

    let scope = req.scope.unwrap_or_else(|| String::from("tenant"));

    // TWILIO CREDENTIAL SHAPE + LIVE VALIDATION (kanban t_f6841613). Twilio authenticates with an
    // Account SID and an Auth Token, where every other provider here has one key. The pair is
    // normalised BEFORE storage — the Auth Token is what goes in `api_key` (encrypted like every
    // other key), the SID rides in `metadata.account_sid` — and the pair is checked against
    // Twilio's Account API, so a typo is refused at the write instead of failing on the first
    // customer call. A masked preview is a no-op save: nothing is re-validated and nothing is
    // overwritten.
    let mut submitted_api_key = req.api_key.clone();
    let mut metadata = req.metadata.clone();
    if req.provider == "twilio" && !crate::security::provider_key_crypto::is_mask_like(&req.api_key)
    {
        let (account_sid, auth_token) =
            crate::handlers::twilio_handler::split_credential(&req.api_key, req.metadata.as_ref())
                .map_err(AppError::BadRequest)?;
        crate::handlers::twilio_handler::validate_credentials(&account_sid, &auth_token)
            .await
            .map_err(AppError::BadRequest)?;
        submitted_api_key = auth_token;
        let mut map = metadata
            .as_ref()
            .and_then(|m| m.as_object())
            .cloned()
            .unwrap_or_default();
        map.insert("account_sid".into(), json!(account_sid));
        metadata = Some(Value::Object(map));
    }

    // TELNYX WEBHOOK SIGNING-KEY OVERRIDE (the per-tenant half of the deployment-wide key). A
    // workspace on its OWN Telnyx account stores that account's Mission Control public key in the
    // key row's metadata, and the inbound receiver verifies deliveries against it instead of the
    // deployment-wide key. Validated HERE so a value that is not a base64 32-byte Ed25519 key is
    // refused at the write rather than leaving the receiver answering 503 on every delivery. A save
    // that names no `public_key` carries a stored override forward, so re-saving the API key never
    // silently drops the signing key; clearing it means deleting the whole Telnyx key.
    if req.provider == "telnyx" {
        let supplied_pk = metadata
            .as_ref()
            .and_then(|m| m.get("public_key"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match supplied_pk {
            Some(pk) => {
                crate::handlers::telnyx_handler::validate_public_key(pk)
                    .map_err(AppError::BadRequest)?;
            }
            None => {
                let stored_meta: Option<Value> = sqlx::query_scalar(
                    "SELECT metadata FROM provider_keys \
                     WHERE tenant_id = $1 AND provider = 'telnyx'",
                )
                .bind(tenant_id)
                .fetch_optional(&state.pool)
                .await?
                .flatten();
                if let Some(stored_pk) = stored_meta
                    .as_ref()
                    .and_then(|m| m.get("public_key"))
                    .and_then(|v| v.as_str())
                {
                    let mut map = metadata
                        .as_ref()
                        .and_then(|m| m.as_object())
                        .cloned()
                        .unwrap_or_default();
                    map.insert("public_key".into(), json!(stored_pk));
                    metadata = Some(Value::Object(map));
                }
            }
        }
    }

    // THE MASKED ROUND-TRIP (measured live 2026-11-07 on FunnelSwift; see
    // `provider_key_crypto::is_mask_like`). The Integration Center shows every saved key as
    // `abc...xyz`, and this route used to write whatever string it was handed straight over the
    // stored ciphertext — so re-saving the displayed preview replaced a working credential with it
    // and the pane then looked unchanged. A preview keeps the stored ciphertext untouched; a preview
    // with nothing stored is refused, because storing it would create a key that can never
    // authenticate.
    let stored_key: Option<String> = sqlx::query_scalar(
        "SELECT COALESCE(api_key,'') FROM provider_keys WHERE tenant_id = $1 AND provider = $2",
    )
    .bind(tenant_id)
    .bind(&req.provider)
    .fetch_optional(&state.pool)
    .await?;
    let stored_key = stored_key.unwrap_or_default();
    let key_kept = crate::security::provider_key_crypto::is_mask_like(&submitted_api_key);
    if key_kept && stored_key.trim().is_empty() {
        return Err(AppError::BadRequest(String::from(
            "That is the masked preview of a saved key, not the key itself — paste the full credential.",
        )));
    }

    // Encrypt BEFORE the value reaches the database: `api_key` never holds the plaintext. A
    // missing / too-short master key fails the request instead of storing the credential in the
    // clear (see crate::security::provider_key_crypto). A kept credential re-uses the stored
    // CIPHERTEXT, so no plaintext has to exist to serve a no-op save.
    let encrypted_key = if key_kept {
        stored_key.trim().to_string()
    } else {
        crate::security::provider_key_crypto::encrypt_for_storage(&state.pool, &submitted_api_key)
            .await?
    };

    let result = sqlx::query_as::<_, ProviderKey>(
        "INSERT INTO provider_keys (tenant_id, provider, api_key, base_url, metadata, scope)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (tenant_id, provider)
         DO UPDATE SET api_key = EXCLUDED.api_key,
                       base_url = COALESCE(EXCLUDED.base_url, provider_keys.base_url),
                       metadata = COALESCE(EXCLUDED.metadata, provider_keys.metadata),
                       scope = EXCLUDED.scope,
                       updated_at = NOW()
         RETURNING *",
    )
    .bind(tenant_id)
    .bind(&req.provider)
    .bind(&encrypted_key)
    .bind(&req.base_url)
    .bind(&metadata)
    .bind(&scope)
    .fetch_one(&state.pool)
    .await?;

    // CONNECTING IS ENOUGH (David, 2026-11-28): a CoreSwift connection IS the lead-sync switch —
    // once the connection is made, captures push by default. This single upsert is the ONLY save
    // door (the ON CONFLICT arm covers both first-insert and re-save, including the base-url-only
    // flow where the key is masked), so the default is written right here, after the row lands. It
    // writes an explicit `enabled: true` only when the workspace has not expressed a preference —
    // absent row, or a row with no boolean `enabled` — preserving list_id/tags. A deliberate
    // `{"enabled": false}` is never reversed.
    ensure_coreswift_sync_default(&state.pool, tenant_id, &req.provider).await?;

    // SAVING A TELNYX KEY IS CHOOSING YOUR OWN ACCOUNT (migrations/000120, Muse bus 9484). Before
    // the wallet, a stored Telnyx key was silently preferred over the platform account — the same
    // rule as "connecting is enough" above. Keep it: a workspace that saves its own Telnyx key moves
    // to `own_key` (their bill, credits untouched). A workspace that already chose `credits`
    // explicitly stays there.
    if req.provider.eq_ignore_ascii_case("telnyx") {
        let _ = sqlx::query(
            "UPDATE tenants SET sms_mode = 'own_key', updated_at = NOW()
              WHERE id = $1 AND sms_mode = 'credits'",
        )
        .bind(tenant_id)
        .execute(&state.pool)
        .await;
    }

    // The reply masks the credential that is ACTUALLY in the row: for a kept key that is the stored
    // plaintext (decrypted only to build the mask), never the preview the caller sent.
    let response_mask = if key_kept {
        match crate::security::provider_key_crypto::decrypt_from_storage(
            &state.pool,
            encrypted_key.trim(),
        )
        .await
        {
            Ok(p) => mask_key(&p),
            Err(_) => String::from("****"),
        }
    } else {
        mask_key(&submitted_api_key)
    };

    Ok(Json(json!({
        "id": result.id,
        "provider": result.provider,
        "api_key": response_mask,
        "scope": result.scope,
        "is_active": result.is_active
    })))
}

/// A CoreSwift connection IS the lead-sync switch (David, 2026-11-28: "it is just how it's
/// supposed to be by default once the connection is made"). Writes an explicit `enabled: true`
/// only when the workspace has not expressed one — absent row, or a row with no explicit boolean
/// `enabled` — preserving list_id/tags. A deliberate `{"enabled": false}` is never reversed.
async fn ensure_coreswift_sync_default(
    pool: &sqlx::PgPool,
    tenant_id: Uuid,
    provider: &str,
) -> ApiResult<()> {
    if !provider.eq_ignore_ascii_case("coreswift") {
        return Ok(());
    }
    let existing: Option<Value> =
        sqlx::query_scalar("SELECT value FROM tenant_settings WHERE tenant_id = $1 AND key = $2")
            .bind(tenant_id)
            .bind(crate::handlers::coreswift_external::SYNC_SETTINGS_KEY)
            .fetch_optional(pool)
            .await?;
    let needs_default = match &existing {
        None => true,
        Some(v) => v.get("enabled").and_then(|e| e.as_bool()).is_none(),
    };
    if !needs_default {
        return Ok(());
    }
    let mut doc = existing.unwrap_or_else(|| json!({}));
    if let Some(obj) = doc.as_object_mut() {
        obj.insert("enabled".into(), json!(true));
    }
    sqlx::query(
        "INSERT INTO tenant_settings (tenant_id, key, value) VALUES ($1, $2, $3) \
         ON CONFLICT (tenant_id, key) DO UPDATE SET value = EXCLUDED.value",
    )
    .bind(tenant_id)
    .bind(crate::handlers::coreswift_external::SYNC_SETTINGS_KEY)
    .bind(&doc)
    .execute(pool)
    .await?;
    tracing::info!(%tenant_id, "coreswift connected: lead sync defaulted ON");
    Ok(())
}

pub async fn delete_provider_key(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path(provider): Path<String>,
) -> ApiResult<Json<Value>> {
    let tenant_id: Uuid = claims.aid;

    let result = sqlx::query("DELETE FROM provider_keys WHERE tenant_id = $1 AND provider = $2")
        .bind(tenant_id)
        .bind(&provider)
        .execute(&state.pool)
        .await?;

    if result.rows_affected() == 0 {
        let err_msg = "Provider key not found".to_string();
        return Err(AppError::NotFound(err_msg));
    }

    Ok(Json(json!({"deleted": true, "provider": provider})))
}

/// No auth required - public endpoint to list available providers
pub async fn list_available_providers(
    State(state): State<AppState>,
) -> ApiResult<Json<Vec<Value>>> {
    // `coming_soon` rides the catalogue response so BOTH consoles render a non-interactive card
    // (customer dashboard Integrations view) or a labelled refusal (operator console) instead of a
    // key box for a provider this app cannot spend (migrations/000036_provider_coming_soon.sql,
    // kanban t_3bdea5eb). The row stays visible and `is_active` stays true — LABEL, don't hide.
    // Integration Center (David fleet rule 2026-12-15): category + signup_url + sort_order ride the
    // same response so the console's filter chips and "Sign up at …" links are DATA-BACKED — a new
    // connector is a row in available_providers, never a frontend edit.
    let rows = sqlx::query(
        "SELECT key, name, description, requires_base_url, requires_metadata, icon, coming_soon,
                category, signup_url, sort_order
         FROM available_providers ORDER BY sort_order, name ",
    )
    .fetch_all(&state.pool)
    .await?;

    let mut providers: Vec<Value> = Vec::new();
    for row in rows.iter() {
        let key: String = row.get("key");
        let name: String = row.get("name");
        let desc: Option<String> = row.get("description");
        let base_url: bool = row.get("requires_base_url");
        let req_meta: Value = row.get("requires_metadata");
        let icon_val: Option<String> = row.get("icon");
        let coming_soon: bool = row.get("coming_soon");
        let category: String = row.get("category");
        let signup_url: Option<String> = row.get("signup_url");
        let sort_order: i32 = row.get("sort_order");
        providers.push(Value::Object(serde_json::Map::from_iter([
            (String::from("key"), Value::String(key)),
            (String::from("name"), Value::String(name)),
            (String::from("description"), Value::from(desc)),
            (String::from("requires_base_url"), Value::Bool(base_url)),
            (String::from("requires_metadata"), req_meta),
            (String::from("icon"), Value::from(icon_val)),
            (String::from("coming_soon"), Value::Bool(coming_soon)),
            (String::from("category"), Value::String(category)),
            (String::from("signup_url"), Value::from(signup_url)),
            (String::from("sort_order"), Value::from(sort_order)),
        ])));
    }

    Ok(Json(providers))
}
