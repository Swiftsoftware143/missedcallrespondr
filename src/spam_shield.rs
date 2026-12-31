//! Host wiring for crates/respondr-spam-shield. The only Spam Shield file inside the app.
//!
//! Four functions below are marked WIRE. Each one connects to code that already exists in this
//! app but whose exact signature was not available when this was written. Until a function is
//! connected, leave its name in `NOT_WIRED`: Spam Shield then refuses to go live and every call
//! keeps today's behaviour. Observe mode works without them.

use crate::{config::Claims, state::AppState};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use axum::{
    extract::Request, http::StatusCode, middleware::Next, response::Response, Extension, Router,
};
use respondr_spam_shield::{
    api::{self, ShieldUser},
    engine::{Config, Engine, Verdict},
    model::Claude,
    ports::{Host, Lead, Line, Model, Secret},
    store::Store,
    telnyx::Telnyx,
};
use sqlx::PgPool;
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

/// Delete a name from this list when you connect it.
/// All four are wired (2026-12-30) against this app's real functions.
const NOT_WIRED: &[&str] = &[];

struct AppHost {
    pool: PgPool,
    /// Full app state: `response_rule_eval::run_for_inbound_call` needs it for the missed-call text.
    state: AppState,
    http: reqwest::Client,
    enabled: bool,
    /// The app-wide sending switch. Live mode needs it; Watch mode does not.
    use_on: bool,
    /// Full URL of CoreSwift's contact lookup door, or None until it exists.
    contact_lookup_url: Option<String>,
    internal_key: String,
}

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

/// One switch parser for both env switches: 1 / true / on / yes (case-insensitive).
fn switch_on(name: &str) -> bool {
    env(name).is_some_and(|v| matches!(v.to_lowercase().as_str(), "1" | "true" | "on" | "yes"))
}

#[async_trait]
impl Host for AppHost {
    fn shield_enabled(&self) -> bool {
        self.enabled
    }

    fn not_wired(&self) -> Vec<&'static str> {
        let mut missing = NOT_WIRED.to_vec();
        if !self.use_on {
            missing.push("RESPONDR_USE_ENABLED is off");
        }
        missing
    }

    async fn line_for(&self, business_number: &str) -> Result<Option<Line>> {
        // Compare the last ten digits: phone_numbers.number may or may not be stored as E.164.
        let last_ten: String = business_number
            .chars()
            .rev()
            .take(10)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT set_config('app.service', 'on', true)")
            .execute(&mut *tx)
            .await?;
        let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT p.tenant_id::text, p.forward_number, r.business_name FROM phone_numbers p \
             LEFT JOIN respondr_tenants r ON r.id = p.tenant_id::text \
             WHERE p.is_active AND right(regexp_replace(p.number, '[^0-9]', '', 'g'), 10) = $1 LIMIT 2",
        )
        .bind(&last_ten)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        // Two tenants claiming one number: never guess whose call it is.
        let [(tenant_id, forward, name)] = rows.as_slice() else {
            return Ok(None);
        };
        Ok(Some(Line {
            tenant_id: tenant_id.clone(),
            business_name: name
                .clone()
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| "our office".into()),
            business_number: business_number.to_owned(),
            forward_number: forward
                .as_deref()
                .and_then(respondr_spam_shield::phone::e164),
        }))
    }

    /// Contract for the CoreSwift side (POST /api/v1/internal/contact-lookup, 2026-12-31):
    ///   header x-internal-key (fleet INTERNAL_SYNC_KEY)
    ///   body   {"workspace_key":"<CoreSwift issued key>","phone":"+172****0100"}  -> {"known":true|false}
    /// CoreSwift's answer: identity is the workspace_key — the CoreSwift key this account already
    /// stores in `provider_keys` (provider='coreswift') to push leads to /api/external/contacts
    /// (`coreswift_external::resolve_conn` decrypts it); the workspace is whatever that key belongs
    /// to. A tenant_id would have to be a CoreSwift workspace uuid (ours is not), so we send the key.
    /// Until the URL is configured, only the Spam Shield allowlist counts as "known".
    async fn is_contact(&self, tenant_id: &str, number: &str) -> Result<bool> {
        let Some(url) = &self.contact_lookup_url else {
            return Ok(false);
        };
        let tenant = Uuid::parse_str(tenant_id).context("contact lookup: tenant id")?;
        let key = crate::db::scoped(None, async move {
            crate::handlers::coreswift_external::resolve_conn(&self.pool, tenant).await
        })
        .await
        .map_err(|e| anyhow::anyhow!("contact lookup: coreswift connection: {e}"))?;
        let Some(conn) = key else {
            return Ok(false); // no CoreSwift link for this workspace -> not a known contact
        };
        let v: serde_json::Value = self
            .http
            .post(url)
            .header("x-internal-key", &self.internal_key)
            .json(&serde_json::json!({ "workspace_key": conn.api_key, "phone": number }))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        v["known"]
            .as_bool()
            .context("contact lookup: no 'known' field")
    }

    /// WIRE 1 (done 2026-12-30). Runs TODAY'S missed-call path for this caller: a missed-call
    /// campaign's text-back if one owns the number, else the tenant's active response rule — the
    /// same `response_rule_eval::run_for_inbound_call` the Telnyx missed-call handler calls, which
    /// sends through `message_handler::send_rule_sms` → `deliver_with_route` (metering, STOP list,
    /// caps, use gate). The `inbound_calls` row for `key` is created first because `messages.call_id`
    /// references it. Err when no outbound message was recorded for this call (the shield retries).
    async fn send_text_back(&self, key: Uuid, line: &Line, to: &str) -> Result<()> {
        let tenant_id = Uuid::parse_str(&line.tenant_id).context("tenant id")?;
        crate::db::scoped(None, async move {
            sqlx::query(
                "INSERT INTO inbound_calls (id, caller_number, called_number, call_time, disposition, tenant_id, provider, created_at, updated_at) \
                 VALUES ($1, $2, $3, now(), 'missed', $4, 'telnyx', now(), now()) ON CONFLICT (id) DO NOTHING",
            )
            .bind(key)
            .bind(to)
            .bind(&line.business_number)
            .bind(tenant_id)
            .execute(&self.pool)
            .await?;
            if let Some(Some(_run)) =
                crate::voice_text_campaigns::on_missed_call(&line.tenant_id, to).await
            {
                return Ok(());
            }
            crate::handlers::response_rule_eval::run_for_inbound_call(
                &self.state,
                tenant_id,
                key,
                to,
                &line.business_number,
            )
            .await;
            let sent: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM messages WHERE tenant_id = $1 AND call_id = $2 AND direction = 'outbound' LIMIT 1",
            )
            .bind(tenant_id)
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
            if sent.is_some() {
                Ok(())
            } else {
                bail!("no missed-call text-back was sent for this call (no matching rule or model)")
            }
        })
        .await
    }

    /// WIRE 2 (done 2026-12-30). Send `body` to the owner's forward number through the one
    /// metered door (`resolve_sms` then `deliver_with_route`), never around it.
    async fn text_owner(&self, _key: Uuid, line: &Line, body: &str) -> Result<()> {
        let tenant_id = Uuid::parse_str(&line.tenant_id).context("tenant id")?;
        let Some(to) = line.forward_number.clone() else {
            bail!("no forward number on this line");
        };
        crate::db::scoped(None, async move {
            let route = crate::handlers::telephony::resolve_sms(
                &self.pool,
                tenant_id,
                &line.business_number,
            )
            .await
            .map_err(|e| anyhow::anyhow!("sms route: {e:?}"))?
            .ok_or_else(|| anyhow::anyhow!("text delivery is not configured for this number"))?;
            let out = crate::handlers::message_handler::deliver_with_route(
                &self.pool,
                tenant_id,
                &route,
                &line.business_number,
                &to,
                body,
                false,
            )
            .await
            .map_err(|e| anyhow::anyhow!("owner text: {e:?}"))?;
            if out.status == "failed" {
                bail!(
                    "owner text failed: {}",
                    out.detail.unwrap_or_else(|| "provider refused".into())
                );
            }
            Ok(())
        })
        .await
    }

    /// WIRE 3 (done 2026-12-30). Writes to the app's `leads` table (the Lead Bank) with provenance.
    /// Same row shape as the voice-text crate's capture insert. `leads.call_id` has a FK to
    /// `inbound_calls`, and the shield call id is not one, so the dedupe key lives in
    /// `custom_fields->>'spam_shield_call_id'` — a retry with the same `lead.call_id` inserts nothing.
    async fn save_lead(&self, lead: Lead) -> Result<()> {
        let tenant_id = Uuid::parse_str(&lead.tenant_id).context("tenant id")?;
        let name = lead
            .name
            .clone()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| lead.phone.clone())
            .unwrap_or_else(|| "Unknown caller".to_string());
        let call_key = lead.call_id.to_string();
        let notes = lead.reason.clone();
        let cf = serde_json::json!({
            "spam_shield_call_id": call_key,
            "emergency": lead.emergency,
        });
        crate::db::scoped(None, async move {
            sqlx::query(
                "INSERT INTO leads (id, tenant_id, name, phone, source, status, notes, tags, arrival_channel, arrival_detail, custom_fields, created_at, updated_at) \
                 SELECT $1, t.id, $2, $3, 'spam_shield', 'new', $4, ARRAY[]::text[], $5, $6, $7, now(), now() \
                   FROM tenants t \
                  WHERE t.id = $8 \
                    AND NOT EXISTS (SELECT 1 FROM leads e WHERE e.tenant_id = t.id AND e.custom_fields->>'spam_shield_call_id' = $9)",
            )
            .bind(Uuid::new_v4())
            .bind(&name)
            .bind(&lead.phone)
            .bind(&notes)
            .bind(lead.arrival_channel)
            .bind(&lead.arrival_detail)
            .bind(&cf)
            .bind(tenant_id)
            .bind(&call_key)
            .execute(&self.pool)
            .await?;
            Ok(())
        })
        .await
    }

    /// WIRE 4 (done 2026-12-30). `telnyx/api_key` is the existing one-read seam
    /// `telnyx_handler::get_telnyx_config` (decrypts enc:v1 at rest). Any other pointer is a
    /// `admin_settings` row named `<provider>_<field>` (e.g. `anthropic/api_key` →
    /// `anthropic_api_key`) whose jsonb value is the secret string or `{"api_key": "..."}`.
    async fn secret(&self, pointer: &str) -> Result<Secret> {
        let pointer = pointer.trim().to_string();
        crate::db::scoped(None, async move {
            match pointer.as_str() {
                "telnyx/api_key" => {
                    let cfg = crate::handlers::telnyx_handler::get_telnyx_config(&self.pool)
                        .await
                        .map_err(|e| anyhow::anyhow!("telnyx config unreadable: {e:?}"))?;
                    match cfg {
                        Some(c) if !c.api_key.trim().is_empty() => Ok(Secret::new(c.api_key)),
                        _ => bail!("telnyx api_key is not configured"),
                    }
                }
                other => {
                    let key = other.replace('/', "_");
                    let v: Option<serde_json::Value> =
                        sqlx::query_scalar("SELECT value FROM admin_settings WHERE key = $1")
                            .bind(&key)
                            .fetch_optional(&self.pool)
                            .await?;
                    let got = v.as_ref().and_then(|v| {
                        v.as_str().map(str::to_string).or_else(|| {
                            v.get("api_key")
                                .and_then(|x| x.as_str())
                                .map(str::to_string)
                        })
                    });
                    match got.filter(|s| !s.trim().is_empty()) {
                        Some(s) => Ok(Secret::new(s)),
                        None => bail!("no vault entry for {other}"),
                    }
                }
            }
        })
        .await
    }
}

static SHIELD: OnceLock<Arc<Engine>> = OnceLock::new();

/// Call once in main.rs, after AppState is built and migrations have run, before create_router.
/// Never fails the boot: on bad configuration the app runs as if Spam Shield did not exist.
pub fn init(state: &AppState) {
    match build(state) {
        Ok(engine) => {
            let _ = SHIELD.set(engine);
        }
        Err(e) => tracing::error!(error = %e, "spam shield not started"),
    }
}

/// Call in the Telnyx webhook handler AFTER the signature check and BEFORE any existing voice logic.
/// `Some(status)`: return that status and do nothing else. `None`: carry on as today.
pub async fn gate(event: &serde_json::Value) -> Option<StatusCode> {
    match SHIELD.get()?.on_webhook(event).await {
        Verdict::PassThrough => None,
        Verdict::Handled => Some(StatusCode::OK),
        Verdict::RetryLater => Some(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// Owner screens. Merge into protected_routes, INSIDE auth_middleware.
pub fn routes<S: Clone + Send + Sync + 'static>() -> Router<S> {
    match SHIELD.get() {
        Some(engine) => api::router(engine.clone())
            .layer(axum::middleware::from_fn(identify))
            .with_state(()),
        None => Router::new(),
    }
}

fn build(state: &AppState) -> Result<Arc<Engine>> {
    let host = Arc::new(AppHost {
        pool: state.pool.clone(),
        state: state.clone(),
        http: reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(2))
            .build()?,
        // Watch mode sends nothing, so it never needs the app-wide sending switch; Live mode is
        // refused by the engine's `not_wired()` check while `use_on` is false (watch-mode-fix.md).
        enabled: switch_on("SPAM_SHIELD_ENABLED"),
        use_on: switch_on("RESPONDR_USE_ENABLED"),
        contact_lookup_url: env("SPAM_SHIELD_CONTACT_LOOKUP_URL"),
        internal_key: state.config.internal_sync_key.clone(),
    });
    // Pointers (vault entry names), never the keys themselves.
    let telnyx_key = env("SPAM_SHIELD_TELNYX_KEY_REF").unwrap_or_else(|| "telnyx/api_key".into());
    let phone = Arc::new(Telnyx::new(host.clone(), telnyx_key)?);
    let model: Option<Arc<dyn Model>> = match env("SPAM_SHIELD_MODEL_KEY_REF") {
        Some(pointer) => {
            let name = env("SPAM_SHIELD_MODEL").unwrap_or_else(|| "claude-haiku-5-5".into());
            Some(Arc::new(Claude::new(host.clone(), pointer, name)?))
        }
        None => None, // fixed rules only; still fully functional
    };
    let engine = Engine::new(
        Store::new(state.pool.clone()),
        host.clone(),
        phone,
        model,
        Config::default(),
    );
    if host.enabled {
        tokio::spawn(engine.clone().run_background());
    }
    Ok(engine)
}

async fn identify(Extension(claims): Extension<Claims>, mut req: Request, next: Next) -> Response {
    req.extensions_mut().insert(ShieldUser {
        tenant_id: claims.aid.to_string(),
        // This app's real role names (`users.role` census 2026-12-30: super_admin, admin,
        // account_owner): the account's own person can edit, a plain member cannot.
        can_edit: matches!(
            claims.role.as_str(),
            "super_admin" | "admin" | "account_owner"
        ),
    });
    next.run(req).await
}
