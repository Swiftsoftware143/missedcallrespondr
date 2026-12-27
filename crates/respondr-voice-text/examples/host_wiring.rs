//! How MissedCall Respondr wires this crate in. Builds offline; running it needs the env vars in
//! INSTALL.md. Nothing here sends a text or a call until a feature is switched on twice
//! (app-wide in env, and for the client in respondr_tenant_features).

use respondr_voice_text::brain::RuleBrain;
use respondr_voice_text::events::{self, Handled};
use respondr_voice_text::gate::{self, Decision};
use respondr_voice_text::plans::NoPlans;
use respondr_voice_text::store::sqlite::SqliteStore;
use respondr_voice_text::types::SendKind;
use respondr_voice_text::{routes, worker, Services};
use std::sync::Arc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // 1. Store: run the new migrations (tables are all prefixed respondr_).
    let store = SqliteStore::connect(&std::env::var("RESPONDR_DATABASE_URL")?).await?;
    store.migrate().await?;

    // 2. Services from env (Telnyx, CoreSwift, admin key, switches). Swap RuleBrain for the
    //    AI Router adapter and NoPlans for the real recurring-plans lookup when ready.
    let svc = Services::from_env(Arc::new(store), Arc::new(RuleBrain), Arc::new(NoPlans))?;

    // 3. Background worker: held texts, callbacks, voicemail drops, two-minute alarm.
    worker::spawn(svc.clone());

    // 4. Admin routes, merged into the existing Axum router.
    let app = axum::Router::new().merge(routes::router(svc.clone()));
    let _ = app;

    // 5. In Respondr's own Telnyx webhook handler, before its existing logic:
    //
    //    if events::on_call_event(&svc, event_type, &payload).await? == Handled::Yes { return Ok(()) }
    //    if event_type == "message.received"
    //        && events::on_inbound_sms(&svc, to, from, text).await? == Handled::Yes { return Ok(()) }
    //
    // 6. In Respondr's missed-call path, before it texts back:
    //
    //    let plan = events::on_missed_call(&svc, tenant_id, caller).await?;
    //    if !plan.text_back { return Ok(()) }
    //    match gate::legacy_guard(&svc, tenant_id, caller, SendKind::TextBack).await? {
    //        Decision::Allow => { /* existing send */ respondr_voice_text::features::alarm::mark_texted(&svc, tenant_id, caller).await?; }
    //        Decision::Defer(_) | Decision::Block(_) => { /* don't send */ }
    //    }
    //
    //    Or replace the existing send with events::text_back(&svc, tenant_id, caller, text, plan.line.as_ref()).
    let _ = (
        Handled::Yes,
        Decision::Allow,
        SendKind::TextBack,
        gate::legacy_guard,
        events::text_back,
    );
    Ok(())
}
