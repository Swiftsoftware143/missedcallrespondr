//! Voicemail drops as a follow-up step: dials, waits for the voicemail beep, plays the team's
//! recorded message and hangs up. The FCC treats these as calls, so they need voice consent and
//! follow quiet hours and the daily limit (all checked by the gate).

use crate::config::Feature;
use crate::gate::{self, Dialer, Sent};
use crate::services::Services;
use crate::telnyx::DialOptions;
use crate::types::*;
use crate::{Error, Result};
use serde_json::json;

pub async fn drop_voicemail(
    svc: &Services,
    tenant: &Tenant,
    phone: &str,
    audio_url: &str,
) -> Result<Sent> {
    // Use gate off: no voicemail drop is dialled (Duet 01MAY9WHXG).
    if !svc.cfg.use_enabled {
        return Err(Error::Blocked(crate::gate::BlockReason::UseOff));
    }
    svc.require(Feature::VoicemailDrop, &tenant.id).await?;
    if !audio_url.starts_with("https://") {
        return Err(Error::Invalid("audio_url must be an https link".into()));
    }
    let opts = DialOptions {
        answering_machine_detection: Some("detect".into()),
        client_state: Some("respondr:voicemail_drop".into()),
    };
    let sent = Dialer::new(svc)
        .call(
            tenant,
            phone,
            "voicemail_drop",
            json!({"audio_url": audio_url}),
            &opts,
        )
        .await?;
    if let Sent::Sent(id) = &sent {
        let mut c = super::receptionist::new_call(
            svc,
            tenant,
            id,
            "outbound",
            "voicemail_drop",
            &crate::phone::normalize(phone).unwrap_or_default(),
        );
        c.audio_url = Some(audio_url.into());
        svc.store.save_call(&c).await?;
    }
    Ok(sent)
}

/// `call.machine.detection.ended`.
pub async fn on_machine_result(
    svc: &Services,
    tenant: &Tenant,
    call: &mut CallRecord,
    result: &str,
) -> Result<()> {
    if result == "machine" {
        call.state = CallState::Dropping;
        return svc.store.save_call(call).await;
    }
    // A person picked up: don't play a recording at them.
    call.state = CallState::Ended;
    call.outcome = Some("person answered".into());
    svc.store.save_call(call).await?;
    gate::say(
        svc,
        &call.call_control_id,
        &format!(
            "Hi, this is {}. Sorry to bother you, we'll try you another time. Goodbye.",
            tenant.business_name
        ),
    )
    .await
}

/// `call.machine.greeting.ended` (the beep): play the message.
pub async fn on_greeting_ended(svc: &Services, call: &mut CallRecord) -> Result<()> {
    if call.state != CallState::Dropping {
        return Ok(());
    }
    let url = call
        .audio_url
        .clone()
        .ok_or_else(|| Error::Invalid("no audio for this drop".into()))?;
    gate::call_action(
        svc,
        &call.call_control_id,
        "playback_start",
        json!({"audio_url": url}),
    )
    .await
}

/// `call.playback.ended`.
pub async fn on_playback_ended(svc: &Services, call: &mut CallRecord) -> Result<()> {
    call.state = CallState::Ended;
    call.outcome = Some("voicemail dropped".into());
    svc.store.save_call(call).await?;
    gate::call_action(svc, &call.call_control_id, "hangup", json!({})).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    #[tokio::test]
    async fn drops_after_the_beep() {
        let k = kit().await;
        k.grant(CALLER, Channel::Voice, "web form").await;
        let Sent::Sent(id) =
            drop_voicemail(&k.svc, &k.tenant, CALLER, "https://cdn.example.com/vm.mp3")
                .await
                .unwrap()
        else {
            panic!()
        };
        let mut c = k.svc.store.call_by_control_id(&id).await.unwrap().unwrap();
        on_machine_result(&k.svc, &k.tenant, &mut c, "machine")
            .await
            .unwrap();
        on_greeting_ended(&k.svc, &mut c).await.unwrap();
        on_playback_ended(&k.svc, &mut c).await.unwrap();
        let acts: Vec<String> = k
            .telnyx
            .actions
            .lock()
            .unwrap()
            .iter()
            .map(|a| a.1.clone())
            .collect();
        assert_eq!(acts, ["playback_start", "hangup"]);
        assert_eq!(c.outcome.as_deref(), Some("voicemail dropped"));
    }

    #[tokio::test]
    async fn needs_consent_and_https() {
        let k = kit().await;
        assert!(matches!(
            drop_voicemail(&k.svc, &k.tenant, CALLER, "https://cdn.example.com/vm.mp3").await,
            Err(Error::Blocked(_))
        ));
        k.grant(CALLER, Channel::Voice, "web form").await;
        assert!(matches!(
            drop_voicemail(&k.svc, &k.tenant, CALLER, "http://x/vm.mp3").await,
            Err(Error::Invalid(_))
        ));
    }

    #[tokio::test]
    async fn daily_limit() {
        let k = kit().await;
        k.grant(CALLER, Channel::Voice, "web form").await;
        for _ in 0..3 {
            drop_voicemail(&k.svc, &k.tenant, CALLER, "https://cdn.example.com/vm.mp3")
                .await
                .unwrap();
        }
        let e = drop_voicemail(&k.svc, &k.tenant, CALLER, "https://cdn.example.com/vm.mp3")
            .await
            .unwrap_err();
        assert!(matches!(
            e,
            Error::Blocked(crate::gate::BlockReason::DailyLimit)
        ));
    }
}
