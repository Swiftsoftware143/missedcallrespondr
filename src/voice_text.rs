//! Voice + texting drop-in modules — the Rust crate `respondr-voice-text` wired into THIS app
//! (kanban t_79a51143, David 2026-12-27).
//!
//! The crate ships fifteen self-contained capabilities, each behind a switch that is OFF by
//! default twice over: the app-wide switch (`RESPONDR_FEATURES` / `RESPONDR_FEATURE_<NAME>`) AND a
//! per-tenant `respondr_tenant_features` row. Nothing in this module changes the app's existing
//! behaviour while `RESPONDR_VOICE_TEXT` is unset:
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

/// Build the crate services over the app's SERVICE pool. `None` (with one log line saying why)
/// whenever the wiring is off or the crate's upstream credentials are not in the environment —
/// a half-configured voice module must not be mounted at all.
///
/// Credentials read (all opt-in, none required while the crate is off):
///   `TELNYX_API_KEY`, `CORESWIFT_API_KEY`, `CORESWIFT_BASE_URL` (falls back to this app's own
///   `CORESWIFT_URL`), `RESPONDR_ADMIN_KEY` (24+ chars; unset = every crate admin route 404s the
///   caller as unauthorized), `TELNYX_PUBLIC_KEY` (crate webhook signature check).
pub fn build(service_pool: PgPool) -> Option<Services> {
    if !enabled() {
        return None;
    }
    let telnyx_key = match std::env::var("TELNYX_API_KEY") {
        Ok(v) if !v.trim().is_empty() => v,
        _ => {
            tracing::warn!(
                "{ENV_ENABLE}=1 but TELNYX_API_KEY is not set — voice/texting modules NOT mounted"
            );
            return None;
        }
    };
    let coreswift_key = match std::env::var("CORESWIFT_API_KEY") {
        Ok(v) if !v.trim().is_empty() => v,
        _ => {
            tracing::warn!(
                "{ENV_ENABLE}=1 but CORESWIFT_API_KEY is not set — voice/texting modules NOT mounted"
            );
            return None;
        }
    };
    let coreswift_base = std::env::var("CORESWIFT_BASE_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            std::env::var("CORESWIFT_URL")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .unwrap_or_else(|| "http://127.0.0.1:8081".into());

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

    let store: Arc<dyn Store> = Arc::new(PgStore::new(service_pool));
    let svc = ServicesBuilder {
        store,
        telnyx: Arc::new(respondr_voice_text::telnyx::HttpTelnyx {
            http: http.clone(),
            api_key: telnyx_key,
            base: std::env::var("TELNYX_API_BASE")
                .unwrap_or_else(|_| "https://api.telnyx.com/v2".into()),
        }),
        coreswift: Arc::new(respondr_voice_text::coreswift::HttpCoreSwift {
            http: http.clone(),
            base: coreswift_base,
            api_key: coreswift_key,
            paths: respondr_voice_text::coreswift::CoreSwiftPaths::from_env(),
        }),
        brain: Arc::new(RuleBrain),
        plans: Arc::new(NoPlans),
        hub: Arc::new(respondr_voice_text::hub::HttpHub { http }),
        clock: Arc::new(respondr_voice_text::clock::SystemClock),
        switches: respondr_voice_text::Switches::from_env(),
        cfg: respondr_voice_text::Config::from_env(),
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
        "voice/texting crate mounted: app-wide switches on = {:?} (every capability also needs its \
         per-tenant respondr_tenant_features row); admin routes need RESPONDR_ADMIN_KEY",
        on
    );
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

/// The fifteen capabilities, as the console and the guides name them.
pub const CAPABILITIES: [(&str, &str); 15] = [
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
];
