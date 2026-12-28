//! Two-minute alarm: pages the VA when a missed call has gone two minutes without a text back.
//! Respondr's missed-call path calls [`record_missed`]; a text-back sent through
//! [`crate::gate::Messenger`] (or [`mark_texted`] from the old path) clears it.

use crate::config::Feature;
use crate::gate::Messenger;
use crate::services::Services;
use crate::types::*;
use crate::Result;
use chrono::Duration;

pub async fn record_missed(
    svc: &Services,
    tenant_id: &str,
    caller: &str,
) -> Result<Option<MissedCall>> {
    // Use gate off: no alarm row is recorded, so no page can fire later for calls of this time.
    if !svc.cfg.use_enabled {
        return Ok(None);
    }
    if !svc.on(Feature::TwoMinuteAlarm, tenant_id).await? {
        return Ok(None);
    }
    let m = MissedCall {
        id: uuid::Uuid::new_v4().to_string(),
        tenant_id: tenant_id.into(),
        caller: caller.into(),
        at: svc.clock.now(),
        texted_at: None,
        alarmed_at: None,
    };
    svc.store.add_missed_call(&m).await?;
    Ok(Some(m))
}

/// For Respondr's existing text-back, right after it sends.
pub async fn mark_texted(svc: &Services, tenant_id: &str, caller: &str) -> Result<()> {
    svc.store
        .mark_texted(tenant_id, caller, svc.clock.now())
        .await
}

/// Run every 15 to 30 seconds (the worker does). Returns how many pages went out.
pub async fn tick(svc: &Services) -> Result<usize> {
    // Use gate off: no alarm page goes out (Duet 01MAY9WHXG).
    if !svc.cfg.use_enabled {
        return Ok(0);
    }
    let now = svc.clock.now();
    let mut sent = 0;
    for m in svc
        .store
        .due_alarms(now - Duration::seconds(svc.cfg.alarm_after_secs))
        .await?
    {
        svc.store.mark_alarmed(&m.id, now).await?;
        let Some(t) = svc.store.get_tenant(&m.tenant_id).await? else {
            continue;
        };
        if !svc.on(Feature::TwoMinuteAlarm, &t.id).await? {
            continue;
        }
        let Some(va) = t.va_phone.clone().or(svc.cfg.default_va_phone.clone()) else {
            tracing::warn!(tenant = %t.id, "two-minute alarm has no VA phone");
            continue;
        };
        let mins = (now - m.at).num_minutes().max(2);
        let msg = format!(
            "Respondr alarm: {} missed a call from {} {mins} min ago and no text has gone out yet.",
            t.business_name, m.caller
        );
        match Messenger::new(svc)
            .send(&t, &va, &msg, SendKind::StaffAlert)
            .await
        {
            Ok(_) => sent += 1,
            Err(e) => tracing::warn!(error = %e, "alarm page failed"),
        }
    }
    Ok(sent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    #[tokio::test]
    async fn pages_once_after_two_minutes() {
        let k = kit().await;
        record_missed(&k.svc, "t1", CALLER).await.unwrap();
        assert_eq!(tick(&k.svc).await.unwrap(), 0);
        k.clock.advance(Duration::seconds(121));
        assert_eq!(tick(&k.svc).await.unwrap(), 1);
        assert_eq!(tick(&k.svc).await.unwrap(), 0, "only once");
        assert!(k.telnyx.texts_to(VA)[0].starts_with("Respondr alarm: Acme Plumbing"));
        // Staff alerts go from the alert number, not the client's.
        assert_eq!(k.telnyx.sms.lock().unwrap()[0].0, "+18135550111");
    }

    #[tokio::test]
    async fn text_back_clears_it() {
        let k = kit().await;
        record_missed(&k.svc, "t1", CALLER).await.unwrap();
        Messenger::new(&k.svc)
            .send(
                &k.tenant,
                CALLER,
                "Sorry we missed you!",
                SendKind::TextBack,
            )
            .await
            .unwrap();
        k.clock.advance(Duration::seconds(300));
        assert_eq!(tick(&k.svc).await.unwrap(), 0);
    }
}
