//! The telephony provider seam (kanban t_f6841613).
//!
//! Before this module, "which provider" was decided in a dozen places by the literal `'telnyx'`:
//! the number list filtered on `provider = 'telnyx'`, the send path read `telnyx_config`, the
//! credit check asked for a tenant's Telnyx key, and the inbound receiver spoke only Telnyx's
//! event shape. Twilio could not be added without touching all of them, which is exactly why the
//! key was refused as "Coming Soon" instead of being wired.
//!
//! This module is the ONE place that answers three questions:
//!
//! * Which provider owns a given held number? ([`provider_for_number`])
//! * What credential sends an SMS from that number? ([`resolve_sms`])
//! * Which Twilio account — the tenant's own BYOK, or the operator's platform row — verifies an
//!   inbound delivery for a tenant? ([`resolve_twilio_credentials`])
//!
//! The resolution order is BYOK first, platform second, for BOTH providers: a tenant who pasted
//! their own credential has it spent on their own account, which is what "Bring Your Own Key"
//! means. A missing tenant key falls back to the operator's row exactly as before.
//!
//! Nothing here invents a credential. Every arm returns `None` when the row that would supply one
//! is absent or empty, and the caller answers a 503 naming what an administrator must save.

use serde_json::Value;
use uuid::Uuid;

use crate::error::AppError;
use crate::handlers::twilio_handler::TwilioConfig;
use crate::security::provider_key_crypto;

/// The telephony providers this app can spend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TelephonyProvider {
    Telnyx,
    Twilio,
}

impl TelephonyProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            TelephonyProvider::Telnyx => "telnyx",
            TelephonyProvider::Twilio => "twilio",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "telnyx" => Some(TelephonyProvider::Telnyx),
            "twilio" => Some(TelephonyProvider::Twilio),
            _ => None,
        }
    }
}

/// A Twilio account: the Account SID and the Auth Token that signs for it.
#[derive(Debug, Clone)]
pub struct TwilioCredential {
    pub account_sid: String,
    pub auth_token: String,
}

impl TwilioCredential {
    pub fn is_complete(&self) -> bool {
        !self.account_sid.trim().is_empty() && !self.auth_token.trim().is_empty()
    }
}

/// Everything an outbound SMS needs, already resolved for one sender number.
#[derive(Debug, Clone)]
pub enum SmsRoute {
    Telnyx {
        api_key: String,
        messaging_profile_id: String,
    },
    Twilio(TwilioCredential),
}

impl SmsRoute {
    pub fn provider(&self) -> TelephonyProvider {
        match self {
            SmsRoute::Telnyx { .. } => TelephonyProvider::Telnyx,
            SmsRoute::Twilio(_) => TelephonyProvider::Twilio,
        }
    }
}

/// The provider that owns `number` for `tenant_id`, or Telnyx when nothing says otherwise.
///
/// The caller has already proven the number is HELD by the tenant (the send route does), so a
/// missing row here means the row was written before `provider` existed (migrations/000074 does
/// not backfill it; every number this app ever bought was bought from Telnyx). Defaulting to
/// Telnyx is therefore the honest reading, not a guess.
pub async fn provider_for_number(
    pool: &sqlx::PgPool,
    tenant_id: Uuid,
    number: &str,
) -> Result<TelephonyProvider, AppError> {
    let provider: Option<String> = sqlx::query_scalar(
        "SELECT provider FROM phone_numbers
         WHERE tenant_id = $1 AND is_active = true
           AND regexp_replace(number, '[^0-9]', '', 'g') = regexp_replace($2, '[^0-9]', '', 'g')
         ORDER BY created_at DESC
         LIMIT 1",
    )
    .bind(tenant_id)
    .bind(number)
    .fetch_optional(pool)
    .await?
    .flatten();

    Ok(provider
        .as_deref()
        .and_then(TelephonyProvider::from_key)
        .unwrap_or(TelephonyProvider::Telnyx))
}

/// A tenant's OWN credential for one provider, decrypted, when it exists.
async fn tenant_provider_key(
    pool: &sqlx::PgPool,
    tenant_id: Uuid,
    provider: TelephonyProvider,
) -> Result<Option<(String, Option<Value>)>, AppError> {
    let row: Option<(String, Option<Value>)> = sqlx::query_as(
        "SELECT api_key, metadata FROM provider_keys
         WHERE tenant_id = $1 AND provider = $2 AND is_active = true
         LIMIT 1",
    )
    .bind(tenant_id)
    .bind(provider.as_str())
    .fetch_optional(pool)
    .await?;

    let Some((ciphertext, metadata)) = row else {
        return Ok(None);
    };
    if ciphertext.trim().is_empty() {
        return Ok(None);
    }
    match provider_key_crypto::decrypt_from_storage(pool, ciphertext.trim()).await {
        Ok(plaintext) if !plaintext.trim().is_empty() => Ok(Some((plaintext, metadata))),
        Ok(_) => Ok(None),
        Err(e) => {
            // A stored credential that cannot be decrypted is an operator problem; it must never
            // silently fall through to the platform account and spend the wrong money.
            tracing::warn!(
                %tenant_id,
                provider = provider.as_str(),
                error = %e,
                "provider key could not be decrypted"
            );
            Ok(None)
        }
    }
}

/// The Twilio credentials that act for `tenant_id`: the tenant's own BYOK key first, the
/// operator's platform row second.
pub async fn resolve_twilio_credentials(
    pool: &sqlx::PgPool,
    tenant_id: Uuid,
) -> Result<Option<TwilioCredential>, AppError> {
    if let Some((auth_token, metadata)) =
        tenant_provider_key(pool, tenant_id, TelephonyProvider::Twilio).await?
    {
        let account_sid = metadata
            .as_ref()
            .and_then(|m| m.get("account_sid"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let credential = TwilioCredential {
            account_sid,
            auth_token,
        };
        if credential.is_complete() {
            return Ok(Some(credential));
        }
    }

    let config: Option<TwilioConfig> =
        crate::handlers::twilio_handler::get_twilio_config(pool).await?;
    Ok(config
        .map(|c| TwilioCredential {
            account_sid: c.account_sid.trim().to_string(),
            auth_token: c.auth_token.trim().to_string(),
        })
        .filter(TwilioCredential::is_complete))
}

/// The credential that sends an SMS from `from_number` for `tenant_id`.
///
/// `None` means nothing was resolved — the caller answers 503 and writes no row, because no
/// attempt happened.
pub async fn resolve_sms(
    pool: &sqlx::PgPool,
    tenant_id: Uuid,
    from_number: &str,
) -> Result<Option<SmsRoute>, AppError> {
    match provider_for_number(pool, tenant_id, from_number).await? {
        TelephonyProvider::Twilio => Ok(resolve_twilio_credentials(pool, tenant_id)
            .await?
            .map(SmsRoute::Twilio)),
        TelephonyProvider::Telnyx => {
            // WHICH ACCOUNT PAYS (migrations/000120, Muse bus 9484): the workspace's `sms_mode`
            // decides. `own_key` = the workspace's own Telnyx account (their bill, credits
            // untouched); `credits` = MissedCall's account, 1 credit per text. Before the wallet a
            // stored BYOK key was always preferred over the platform row — that rule is now the
            // `own_key` mode itself, and saving a Telnyx key switches the workspace there
            // (`provider_keys_handler`).
            let own_key_mode = matches!(
                crate::sms_wallet::sms_mode(pool, tenant_id).await?,
                crate::sms_wallet::PayMode::OwnKey
            );
            if own_key_mode {
                // A tenant key is only usable when the account also carries the messaging profile
                // id Telnyx requires, which lives in the key row's metadata.
                if let Some((api_key, metadata)) =
                    tenant_provider_key(pool, tenant_id, TelephonyProvider::Telnyx).await?
                {
                    let profile = metadata
                        .as_ref()
                        .and_then(|m| m.get("messaging_profile_id"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !profile.is_empty() {
                        return Ok(Some(SmsRoute::Telnyx {
                            api_key,
                            messaging_profile_id: profile,
                        }));
                    }
                }
                // `own_key` with nothing usable: NO platform fallback — otherwise the workspace
                // would text on MissedCall's account while believing it pays its own bill.
                return Ok(None);
            }

            let config = crate::handlers::telnyx_handler::get_telnyx_config(pool).await?;
            Ok(config
                .filter(|c| !c.api_key.trim().is_empty())
                .and_then(|c| {
                    c.messaging_profile_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                        .map(|profile| SmsRoute::Telnyx {
                            api_key: c.api_key.trim().to_string(),
                            messaging_profile_id: profile.to_string(),
                        })
                }))
        }
    }
}

/// Does this tenant hold its own credential for `provider`? Used by the inbound credit decision:
/// a BYOK tenant pays their provider, not this app's credit meter.
pub async fn tenant_has_own_provider(
    pool: &sqlx::PgPool,
    tenant_id: Uuid,
    provider: TelephonyProvider,
) -> Result<bool, AppError> {
    let count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM provider_keys WHERE tenant_id = $1 AND provider = $2 AND is_active = true",
    )
    .bind(tenant_id)
    .bind(provider.as_str())
    .fetch_one(pool)
    .await?;
    Ok(count > 0)
}

/// Write the provider's end-minus-start duration onto the call the callback is about.
///
/// Matched by the provider's OWN id (`inbound_calls.provider_call_id`), which the intake path
/// stores. Both the call row and its `call_logs` twin are updated in ONE transaction so the
/// console's Call Logs screen and the Calls screen can never disagree.
///
/// `duration_secs = None` is a real case (a hang-up event that carried no timing): the rows are
/// left untouched and `0` is returned, because writing a guessed number would be a fabricated
/// measurement. Returns how many call rows matched.
pub async fn finish_call(
    pool: &sqlx::PgPool,
    provider: TelephonyProvider,
    provider_call_id: Option<&str>,
    duration_secs: Option<i64>,
) -> Result<u64, AppError> {
    let Some(provider_call_id) = provider_call_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(0);
    };
    let Some(duration) = duration_secs.filter(|d| *d >= 0) else {
        return Ok(0);
    };
    let duration = duration.min(24 * 60 * 60) as i32;

    let mut tx = pool.begin().await?;
    let call_id: Option<Uuid> = sqlx::query_scalar(
        "UPDATE inbound_calls
         SET duration = $2, updated_at = NOW()
         WHERE provider_call_id = $1 AND provider = $3
         RETURNING id",
    )
    .bind(provider_call_id)
    .bind(duration)
    .bind(provider.as_str())
    .fetch_optional(&mut *tx)
    .await?
    .flatten();

    if let Some(call_id) = call_id {
        sqlx::query("UPDATE call_logs SET duration = $2 WHERE call_id = $1")
            .bind(call_id)
            .bind(duration)
            .execute(&mut *tx)
            .await?;
        // Rows written before migrations/000074 have no `call_id`; the provider id finds them.
        sqlx::query(
            "UPDATE call_logs SET duration = $2 WHERE provider_call_id = $1 AND call_id IS NULL",
        )
        .bind(provider_call_id)
        .bind(duration)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    tracing::info!(
        provider = provider.as_str(),
        provider_call_id,
        duration,
        matched = call_id.is_some(),
        "call duration written on hang-up"
    );
    Ok(u64::from(call_id.is_some()))
}
