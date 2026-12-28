//! Outbound Caller: rings missed callers and new leads back within about two minutes, only when a
//! voice consent record exists (checked by the gate at dial time, with quiet hours and the daily
//! limit). When a person answers, the receptionist takes over the conversation.

use super::receptionist;
use crate::config::Feature;
use crate::gate::{Dialer, Sent};
use crate::services::Services;
use crate::telnyx::DialOptions;
use crate::types::*;
use crate::{Error, Result};
use chrono::Duration;
use serde_json::json;

/// Queues a callback `callback_delay_secs` from now. The worker dials it.
pub async fn schedule(
    svc: &Services,
    tenant_id: &str,
    phone: &str,
    reason: &str,
) -> Result<DeferredJob> {
    // Use gate off: nothing is queued, so nothing piles up for a later dispatch (Duet 01MAY9WHXG).
    if !svc.cfg.use_enabled {
        return Err(Error::Blocked(crate::gate::BlockReason::UseOff));
    }
    svc.require(Feature::OutboundCaller, tenant_id).await?;
    let phone =
        crate::phone::normalize(phone).ok_or_else(|| Error::Invalid("bad phone number".into()))?;
    // Fail early (no job) when there is no consent; the gate checks again when it dials.
    let has = svc
        .store
        .latest_consent(tenant_id, &phone, Channel::Voice)
        .await?
        .map(|c| c.status == ConsentStatus::Granted)
        .unwrap_or(false);
    if !has {
        return Err(Error::Blocked(crate::gate::BlockReason::NoConsent));
    }
    let j = DeferredJob {
        id: uuid::Uuid::new_v4().to_string(),
        tenant_id: tenant_id.into(),
        phone,
        job: "callback".into(),
        payload: json!({"reason": reason}),
        run_at: svc.clock.now() + Duration::seconds(svc.cfg.callback_delay_secs),
        attempts: 0,
        done: false,
    };
    svc.store.add_job(&j).await?;
    Ok(j)
}

/// Dials now (from the worker). Returns the call when it was placed.
pub async fn dial(
    svc: &Services,
    tenant: &Tenant,
    phone: &str,
    payload: serde_json::Value,
) -> Result<Option<CallRecord>> {
    svc.require(Feature::OutboundCaller, &tenant.id).await?;
    let opts = DialOptions {
        answering_machine_detection: Some("detect".into()),
        client_state: Some("respondr:callback".into()),
    };
    match Dialer::new(svc)
        .call(tenant, phone, "callback", payload, &opts)
        .await?
    {
        Sent::Sent(id) => {
            let c = receptionist::new_call(svc, tenant, &id, "outbound", "callback", phone);
            svc.store.save_call(&c).await?;
            Ok(Some(c))
        }
        Sent::Deferred { .. } => Ok(None),
    }
}

/// `call.machine.detection.ended` on a callback.
pub async fn on_machine_result(
    svc: &Services,
    tenant: &Tenant,
    call: &mut CallRecord,
    result: &str,
) -> Result<()> {
    if result == "human" || result == "not_sure" {
        let opener = format!("Hi, this is the automated assistant for {}, calling you back about your call a few minutes ago.", tenant.business_name);
        return receptionist::greet(svc, tenant, call, Some(&opener)).await;
    }
    // A machine: leave the team's voicemail if voicemail drops are on and one is set, else hang up.
    let audio = tenant.knowledge["voicemail_drop"]["callback_audio_url"]
        .as_str()
        .map(String::from);
    if let (true, Some(url)) = (svc.on(Feature::VoicemailDrop, &tenant.id).await?, audio) {
        call.purpose = "voicemail_drop".into();
        call.audio_url = Some(url);
        call.state = CallState::Dropping;
        svc.store.save_call(call).await
    } else {
        call.state = CallState::Ended;
        call.outcome = Some("no answer (machine)".into());
        svc.store.save_call(call).await?;
        crate::gate::call_action(svc, &call.call_control_id, "hangup", json!({})).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    #[tokio::test]
    async fn no_consent_no_callback() {
        let k = kit().await;
        let e = schedule(&k.svc, "t1", CALLER, "missed call")
            .await
            .unwrap_err();
        assert!(matches!(
            e,
            Error::Blocked(crate::gate::BlockReason::NoConsent)
        ));
        assert!(k
            .store
            .due_jobs(k.svc.clock.now() + Duration::days(2), 10)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn calls_back_then_hands_to_receptionist() {
        let k = kit().await;
        k.grant(CALLER, Channel::Voice, "web form").await;
        let j = schedule(&k.svc, "t1", CALLER, "missed call").await.unwrap();
        assert_eq!((j.run_at - k.svc.clock.now()).num_seconds(), 60);
        let mut c = dial(&k.svc, &k.tenant, CALLER, j.payload)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            k.telnyx.dials.lock().unwrap()[0]
                .2
                .answering_machine_detection
                .as_deref(),
            Some("detect")
        );
        on_machine_result(&k.svc, &k.tenant, &mut c, "human")
            .await
            .unwrap();
        assert!(k.telnyx.spoken()[0].contains("calling you back"));
        assert_eq!(c.state, CallState::Greeting);
    }

    #[tokio::test]
    async fn verbal_consent_is_not_enough_in_florida() {
        let k = kit().await;
        k.grant(CALLER, Channel::Voice, "verbal on call").await;
        let e = dial(&k.svc, &k.tenant, CALLER, json!({}))
            .await
            .unwrap_err();
        assert!(matches!(
            e,
            Error::Blocked(crate::gate::BlockReason::WrittenConsentNeeded)
        ));
    }

    #[tokio::test]
    async fn quiet_hours_hold_the_call() {
        let k = kit().await;
        k.grant(CALLER, Channel::Voice, "web form").await;
        k.clock.advance(Duration::hours(10)); // 10pm Eastern
        assert!(dial(&k.svc, &k.tenant, CALLER, json!({}))
            .await
            .unwrap()
            .is_none());
        assert!(k.telnyx.dials.lock().unwrap().is_empty());
        let jobs = k
            .store
            .due_jobs(k.svc.clock.now() + Duration::hours(12), 10)
            .await
            .unwrap();
        assert_eq!(jobs.len(), 1);
    }
}
