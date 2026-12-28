//! Voice + texting drop-in modules — the Rust crate `respondr-voice-text` wired into THIS app
//! (kanban t_79a51143, David 2026-12-27).
//!
//! The crate ships fifteen self-contained capabilities, each behind a switch that is ON by default
//! twice over — app-wide (`RESPONDR_FEATURES` / `RESPONDR_FEATURE_<NAME>`) and per tenant
//! (a `respondr_tenant_features` row of `enabled = 0` is the only opt-out; no row means on).
//! Nothing in this module changes the app's existing behaviour while `RESPONDR_VOICE_TEXT` is unset:
//!
//!   * no crate router is mounted,
//!   * no worker task is spawned.
//!
//! When `RESPONDR_VOICE_TEXT=1` the app builds the crate's [`Services`] over the SERVICE pool
//! (`app.service = on`, which the crate's `respondr_*` RLS policies admit), merges the crate
//! router (`/respondr/telnyx/webhook`, `/respondr/admin/*` — the admin routes require the crate's
//! own `RESPONDR_ADMIN_KEY` bearer of 24+ characters), and spawns the 15-second worker.
//!
//! The crate's store is `PgStore` (`respondr-voice-text::store::postgres`) over the tables created
//! by `migrations/000124_respondr_voice_text.sql`.

use std::sync::Arc;

use respondr_voice_text::brain::RuleBrain;
use respondr_voice_text::plans::NoPlans;
use respondr_voice_text::services::{Services, ServicesBuilder};
use respondr_voice_text::store::postgres::PgStore;
use respondr_voice_text::store::Store;
use sqlx::PgPool;

/// App-wide enable switch for the whole wiring. Unset = off (the app behaves exactly as before).
pub const ENV_ENABLE: &str = "RESPONDR_VOICE_TEXT";

/// True when the crate wiring is switched on for this process.
pub fn enabled() -> bool {
    matches!(
        std::env::var(ENV_ENABLE).as_deref().map(str::trim),
        Ok("1") | Ok("true") | Ok("on")
    )
}

/// The services this process wired, read by the tenant-session API (`voice_text_api.rs`).
static SERVICES: std::sync::OnceLock<Option<Services>> = std::sync::OnceLock::new();

/// Publish the wired services for the tenant-session API. Called once at boot.
pub fn install(svc: Option<Services>) {
    let _ = SERVICES.set(svc);
}

/// The services this process wired, if any (`None` while the wiring is off).
pub fn current() -> Option<Services> {
    SERVICES.get().cloned().flatten()
}

/// The fleet Telnyx API key, read from the app's ONE credential seam — the `telnyx_config` row,
/// sealed at rest with the provider-key crypto and opened by `get_telnyx_config` (kanban
/// t_14f21d76). The same reader the app's own outbound SMS path uses (`handlers/telephony.rs`
/// `resolve_sms`), so there is one Telnyx credential in this app and one place it is stored.
///
/// NEVER a process-wide environment variable: the fleet decision (kanban t_cae39905, David
/// 2026-12-23) is ONE Telnyx account shared by the whole portfolio, and its key lives in the
/// database — not in a server-wide env var that any deploy or dump could expose. `None` when no
/// key is stored (or the row cannot be read), which leaves the crate unmounted (fail closed).
pub async fn resolve_telnyx_key(pool: &PgPool) -> Option<String> {
    match crate::handlers::telnyx_handler::get_telnyx_config(pool).await {
        Ok(Some(cfg)) => {
            let key = cfg.api_key.trim().to_string();
            if key.is_empty() {
                None
            } else {
                Some(key)
            }
        }
        Ok(None) => None,
        Err(e) => {
            tracing::warn!("voice/texting: telnyx_config could not be read ({e:?})");
            None
        }
    }
}

/// Build the crate services over the app's SERVICE pool. `None` (with one log line saying why)
/// whenever the wiring is off or no fleet Telnyx key is stored (`telnyx_config`) — a
/// half-configured voice module must not be mounted at all.
///
/// `telnyx_key` comes from [`resolve_telnyx_key`] (the sealed fleet row); the caller resolves it
/// asynchronously so the route-graph probe (`check_routes_mode`, which opens NO database) can
/// still construct the full graph without a query.
///
/// Other credentials read (all opt-in, none required while the crate is off):
///   `RESPONDR_ADMIN_KEY` (24+ chars; unset = every crate admin route 404s the caller as
///   unauthorized), `TELNYX_PUBLIC_KEY` (crate webhook signature check), `TELNYX_API_BASE`.
pub fn build(service_pool: PgPool, telnyx_key: Option<String>) -> Option<Services> {
    if !enabled() {
        return None;
    }
    let telnyx_key = match telnyx_key {
        Some(v) if !v.trim().is_empty() => v.trim().to_string(),
        _ => {
            tracing::warn!(
                "{ENV_ENABLE}=1 but no Telnyx API key is stored in telnyx_config (fleet account) \
                 — voice/texting modules NOT mounted"
            );
            return None;
        }
    };
    // CoreSwift needs no app-wide key any more: the app's own booking contract (below) resolves
    // each workspace's own connection (`resolve_conn`) and calendar, so the old
    // `CORESWIFT_API_KEY` / `CORESWIFT_BASE_URL` pair is no longer read here.
    let http = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("voice/texting: http client could not be built ({e}) — NOT mounted");
            return None;
        }
    };

    let cfg = respondr_voice_text::Config::from_env();
    let days_ahead = cfg.booking_days_ahead;
    let store: Arc<dyn Store> = Arc::new(PgStore::new(service_pool.clone()));
    let svc = ServicesBuilder {
        store,
        telnyx: Arc::new(respondr_voice_text::telnyx::HttpTelnyx {
            http: http.clone(),
            api_key: telnyx_key,
            base: std::env::var("TELNYX_API_BASE")
                .unwrap_or_else(|_| "https://api.telnyx.com/v2".into()),
        }),
        // CoreSwift: the app's own live booking contract (availability + /api/external/bookings,
        // the workspace's own key), never the crate's guessed /api/v1/{tenant}/calendar/slots.
        coreswift: Arc::new(crate::voice_text_campaigns::AppCoreSwift::new(
            service_pool.clone(),
            days_ahead,
        )),
        brain: Arc::new(RuleBrain),
        plans: Arc::new(NoPlans),
        hub: Arc::new(SealingHub {
            inner: respondr_voice_text::hub::HttpHub { http },
            pool: service_pool,
        }),
        clock: Arc::new(respondr_voice_text::clock::SystemClock),
        switches: respondr_voice_text::Switches::from_env(),
        cfg,
        admin_key: std::env::var("RESPONDR_ADMIN_KEY").ok(),
        telnyx_public_key: std::env::var("TELNYX_PUBLIC_KEY").ok(),
    }
    .build();

    let on: Vec<&str> = respondr_voice_text::Feature::ALL
        .iter()
        .filter(|f| svc.switches.is_on(**f))
        .map(|f| f.as_str())
        .collect();
    tracing::info!(
        "voice/texting crate mounted: app-wide switches on = {:?} (every capability is on by default \
         per tenant too — an enabled = 0 row is the only opt-out); admin routes need RESPONDR_ADMIN_KEY",
        on
    );
    // THE USE GATE (Duet 01MAY9WHXG): availability and use are two switches. Say at boot which one
    // is where, so a log alone answers "are the features on, and is anything allowed to run?".
    if svc.cfg.use_enabled {
        tracing::warn!(
            "voice/texting USE gate ON (RESPONDR_USE_ENABLED=1): texts, calls and campaigns may run"
        );
    } else {
        tracing::info!(
            "voice/texting USE gate OFF (RESPONDR_USE_ENABLED unset/0): every capability above is \
             available and settable, and nothing runs or sends until it is switched on"
        );
    }
    Some(svc)
}

/// Merge the crate router into the app router. No-op when the wiring is off.
pub fn mount(router: axum::Router, svc: &Option<Services>) -> axum::Router {
    match svc {
        Some(s) => router.merge(respondr_voice_text::routes::router(s.clone())),
        None => router,
    }
}

/// Spawn the crate worker (held sends, scheduled callbacks, voicemail drops, two-minute alarm).
/// No-op when the wiring is off.
pub fn spawn_worker(svc: &Option<Services>) {
    if let Some(s) = svc {
        respondr_voice_text::worker::spawn(s.clone());
        tracing::info!("voice/texting worker spawned (15 s tick)");
    }
}

/// The capabilities, as the console and the guides name them.
pub const CAPABILITIES: [(&str, &str); 19] = [
    ("voice_receptionist", "Voice Receptionist"),
    ("outbound_caller", "Outbound Caller"),
    ("call_recording", "Call Recording"),
    ("voicemail_drop", "Voicemail Drops"),
    ("thread_booking", "Thread Booking"),
    ("two_minute_alarm", "Two-Minute Alarm"),
    ("lead_finder", "Lead Finder"),
    ("hub_link", "Agent Hub Link"),
    ("tendlc_intake", "10DLC Intake"),
    ("tendlc_gate", "10DLC Gate"),
    ("quiet_hours", "Quiet Hours"),
    ("consent_records", "Consent Records"),
    ("kill_switch", "Kill Switch"),
    ("pause_by_text", "Pause by Text"),
    ("leak_check", "Leak Check"),
    ("campaign_templates", "Campaign Templates"),
    ("campaign_flows", "Campaign Flows"),
    ("campaign_switching", "Campaign Switching"),
    ("split_testing", "Split Testing"),
];

// ── Agent Hub shared secret sealing ─────────────────────────────────────────────────────────────

/// The Agent Hub client the crate calls. The `shared_secret` written through the app's own door
/// (`voice_text_api::hub_link_put`) is SEALED AT REST with the app's provider-key crypto
/// (`enc:v1:` ciphertext, the same master key as BYOK provider keys), so a database dump never
/// hands over a per-workspace Agent Hub secret. This wrapper opens it just before the hand-off
/// call; a legacy plaintext row (or one written by the crate's own operator admin route) is passed
/// through unchanged, so nothing breaks while a workspace has not re-saved its link.
pub struct SealingHub {
    pub inner: respondr_voice_text::hub::HttpHub,
    pub pool: PgPool,
}

#[async_trait::async_trait]
impl respondr_voice_text::hub::HubClient for SealingHub {
    async fn missed_call(
        &self,
        base_url: &str,
        deployment_key: &str,
        secret: &str,
        from: &str,
        to: &str,
    ) -> anyhow::Result<()> {
        let opened = if crate::security::provider_key_crypto::is_encrypted(secret) {
            let plain =
                crate::security::provider_key_crypto::decrypt_from_storage(&self.pool, secret)
                    .await
                    .map_err(|e| anyhow::anyhow!("hub shared secret could not be opened: {e:?}"))?;
            Some(plain)
        } else {
            None
        };
        let secret = opened.as_deref().unwrap_or(secret);
        self.inner
            .missed_call(base_url, deployment_key, secret, from, to)
            .await
    }
}

// ── Telnyx / inbound-text event hookup ──────────────────────────────────────────────────────────

/// Second switch: feed verified Telnyx deliveries (`data.event_type` / `data.payload`) into the
/// crate's event entry points (`events::on_call_event` / `events::on_inbound_sms`). Unset = off, so
/// the app's own telephony handling is the ONLY handler of a delivery, exactly as before. Both
/// switches are needed: this one AND `RESPONDR_VOICE_TEXT` (the mount) AND the crate's own per-app +
/// per-workspace capability switches.
pub const ENV_EVENTS: &str = "RESPONDR_VOICE_TEXT_EVENTS";

/// True when verified Telnyx deliveries may be handed to the crate.
pub fn events_enabled() -> bool {
    matches!(
        std::env::var(ENV_EVENTS).as_deref().map(str::trim),
        Ok("1") | Ok("true") | Ok("on")
    )
}

/// Hand one verified Telnyx delivery to the crate. The caller keeps its own handling either way:
/// the crate answers `Handled::Yes` only for the events its switched-on capabilities act on
/// (receptionist greeting, recording saved, consent keyword, lead-finder qualification, …), and
/// nothing here short-circuits the app's existing receivers. Returns whether the delivery was fed.
pub fn forward_event(event_type: &str, body: &serde_json::Value) -> bool {
    if !(enabled() && events_enabled()) {
        return false;
    }
    // THE USE GATE (Duet 01MAY9WHXG): the event feed still exists, but while use is off a Telnyx
    // delivery is never handed to the crate — the app's own receiver records it as before and no
    // receptionist, consent reply, lead question or campaign acts on it.
    if !crate::use_gate::enabled() {
        return false;
    }
    let Some(svc) = current() else {
        return false;
    };
    let event = event_type.to_string();
    let p = body
        .pointer("/data/payload")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    tokio::spawn(async move {
        use respondr_voice_text::events::Handled;
        // Campaigns first when the campaigns wiring is mounted: the crate's campaign entry points
        // fall through to the base modules for everything a campaign does not take.
        let r = if event == "message.received" {
            let to = p["to"][0]["phone_number"].as_str().unwrap_or("");
            let from = p["from"]["phone_number"].as_str().unwrap_or("");
            let text = p["text"].as_str().unwrap_or("");
            match crate::voice_text_campaigns::current() {
                Some(cs) => {
                    respondr_voice_text::campaigns::events::on_inbound_sms(&cs, to, from, text)
                        .await
                }
                None => respondr_voice_text::events::on_inbound_sms(&svc, to, from, text).await,
            }
        } else {
            match crate::voice_text_campaigns::current() {
                Some(cs) => {
                    respondr_voice_text::campaigns::events::on_call_event(&cs, &event, &p).await
                }
                None => respondr_voice_text::events::on_call_event(&svc, &event, &p).await,
            }
        };
        match r {
            Ok(Handled::Yes) => {
                tracing::info!(event = %event, "voice/texting modules handled the Telnyx delivery")
            }
            Ok(Handled::No) => {}
            Err(e) => {
                tracing::warn!(error = %e, event = %event, "voice/texting modules failed on the Telnyx delivery")
            }
        }
    });
    true
}
