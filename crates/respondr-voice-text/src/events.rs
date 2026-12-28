//! Entry points for Respondr's existing code: Telnyx call events, inbound texts and missed calls.
//! Each returns whether this crate handled it, so the host keeps doing everything else as today.

use crate::features::*;
use crate::gate::{Messenger, Sent};
use crate::services::Services;
use crate::telnyx::LineInfo;
use crate::types::*;
use crate::Result;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handled {
    Yes,
    No,
}

/// Feed every Telnyx Call Control webhook here (`data.event_type`, `data.payload`) before the
/// host's own handling. `No` means the host should handle it as before.
pub async fn on_call_event(svc: &Services, event_type: &str, p: &Value) -> Result<Handled> {
    // Use gate off: an inbound Telnyx event is recorded by the host as before, but no module
    // answers the call, greets, records, or pages anyone (Duet 01MAY9WHXG).
    if !svc.cfg.use_enabled {
        return Ok(Handled::No);
    }
    let id = p["call_control_id"].as_str().unwrap_or("");
    if event_type == "call.initiated" && p["direction"].as_str() == Some("incoming") {
        let to = crate::phone::normalize(p["to"].as_str().unwrap_or("")).unwrap_or_default();
        let from = crate::phone::normalize(p["from"].as_str().unwrap_or("")).unwrap_or_default();
        let Some(t) = svc.store.tenant_by_number(&to).await? else {
            return Ok(Handled::No);
        };
        if receptionist::should_answer(svc, &t).await? {
            receptionist::on_incoming(svc, &t, id, &from).await?;
            return Ok(Handled::Yes);
        }
        return Ok(Handled::No);
    }
    let Some(mut call) = svc.store.call_by_control_id(id).await? else {
        return Ok(Handled::No);
    };
    let Some(t) = svc.store.get_tenant(&call.tenant_id).await? else {
        return Ok(Handled::No);
    };
    match event_type {
        "call.answered" if call.direction == "inbound" => {
            receptionist::greet(svc, &t, &mut call, None).await?
        }
        "call.answered" => {} // outbound: wait for machine detection
        "call.machine.detection.ended" | "call.machine.premium.detection.ended" => {
            let r = p["result"].as_str().unwrap_or("not_sure");
            match call.purpose.as_str() {
                "callback" => outbound_caller::on_machine_result(svc, &t, &mut call, r).await?,
                "voicemail_drop" => {
                    voicemail_drop::on_machine_result(svc, &t, &mut call, r).await?
                }
                _ => {}
            }
        }
        "call.machine.greeting.ended" | "call.machine.premium.greeting.ended" => {
            voicemail_drop::on_greeting_ended(svc, &mut call).await?
        }
        "call.playback.ended" if call.purpose == "voicemail_drop" => {
            voicemail_drop::on_playback_ended(svc, &mut call).await?
        }
        "call.speak.ended" => receptionist::on_speak_ended(svc, &mut call).await?,
        "call.transcription" => {
            if let Some((text, true)) = receptionist::transcript_payload(p) {
                receptionist::on_transcript(svc, &t, &mut call, &text).await?;
            }
        }
        "call.recording.saved" => recording::on_saved(svc, &mut call, p).await?,
        "call.hangup" => receptionist::on_hangup(svc, &t, &mut call).await?,
        _ => return Ok(Handled::No),
    }
    Ok(Handled::Yes)
}

/// Feed every inbound text here first (`to` is the client's number). STOP/START/HELP are always
/// handled; the rest only when its switch is on. `No` means the host's conversation flow (or
/// Agent Hub's inbound SMS agent) should take it.
pub async fn on_inbound_sms(svc: &Services, to: &str, from: &str, text: &str) -> Result<Handled> {
    // Use gate off: no keyword reply, no lead questions, no booking offer (Duet 01MAY9WHXG).
    if !svc.cfg.use_enabled {
        return Ok(Handled::No);
    }
    let to = crate::phone::normalize(to).unwrap_or_default();
    let Some(from) = crate::phone::normalize(from) else {
        return Ok(Handled::No);
    };
    let Some(t) = svc.store.tenant_by_number(&to).await? else {
        return Ok(Handled::No);
    };
    if consent::handle_keywords(svc, &t, &from, text).await? != consent::Keyword::None {
        return Ok(Handled::Yes);
    }
    if svc.store.is_suppressed(&t.id, &from, Channel::Sms).await? {
        return Ok(Handled::Yes); // opted out: never answer
    }
    for step in [Step::Plan, Step::Leak, Step::Booking, Step::Qualify] {
        let done = match step {
            Step::Plan => pause_by_text::on_inbound(svc, &t, &from, text).await?,
            Step::Leak => leak_check::on_inbound(svc, &t, &from, text).await?,
            Step::Booking => thread_booking::on_inbound(svc, &t, &from, text).await?,
            Step::Qualify => lead_finder::on_inbound(svc, &t, &from, text).await?,
        };
        if done {
            return Ok(Handled::Yes);
        }
    }
    Ok(Handled::No)
}

enum Step {
    Plan,
    Leak,
    Booking,
    Qualify,
}

/// What Respondr should do about a missed call.
#[derive(Debug, Clone, PartialEq)]
pub struct MissedCallPlan {
    pub text_back: bool,
    pub reason: &'static str,
    pub line: Option<LineInfo>,
    pub callback_scheduled: bool,
}

/// Call from Respondr's missed-call path before it texts back.
pub async fn on_missed_call(
    svc: &Services,
    tenant_id: &str,
    caller: &str,
) -> Result<MissedCallPlan> {
    // Use gate off: the plan says "no text back, no callback" — nothing starts on a missed call
    // until the owner turns use on (Duet 01MAY9WHXG).
    if !svc.cfg.use_enabled {
        return Ok(MissedCallPlan {
            text_back: false,
            reason: "use of the features is switched off (RESPONDR_USE_ENABLED)",
            line: None,
            callback_scheduled: false,
        });
    }
    let caller = crate::phone::normalize(caller).unwrap_or_else(|| caller.to_string());
    let t = svc.tenant(tenant_id).await?;
    let mut plan = MissedCallPlan {
        text_back: true,
        reason: "text back",
        line: None,
        callback_scheduled: false,
    };
    if svc.on(crate::Feature::KillSwitch, tenant_id).await?
        && kill_switch::is_on(svc, tenant_id).await?
    {
        plan.text_back = false;
        plan.reason = "kill switch on";
        return Ok(plan);
    }
    alarm::record_missed(svc, tenant_id, &caller).await?;
    let called = t.sending_number.clone().unwrap_or_default();
    if hub_link::hand_off(svc, tenant_id, &caller, &called).await? {
        plan.text_back = false;
        plan.reason = "Agent Hub texts back";
        let _ = alarm::mark_texted(svc, tenant_id, &caller).await; // the hub owns this one
        return Ok(plan);
    }
    plan.line = lead_finder::look_up(svc, &t, &caller).await?;
    if plan
        .line
        .as_ref()
        .map(lead_finder::is_landline)
        .unwrap_or(false)
    {
        plan.text_back = false;
        plan.reason = "landline can't get texts";
    }
    if svc.on(crate::Feature::OutboundCaller, tenant_id).await? {
        plan.callback_scheduled = outbound_caller::schedule(svc, tenant_id, &caller, "missed call")
            .await
            .is_ok();
    }
    Ok(plan)
}

/// Sends the text-back through the gate (all rules) and starts lead questions when on. Hosts can
/// use this in place of their own send to get the new modules end to end.
pub async fn text_back(
    svc: &Services,
    tenant_id: &str,
    caller: &str,
    text: &str,
    line: Option<&LineInfo>,
) -> Result<Sent> {
    let t = svc.tenant(tenant_id).await?;
    let caller = crate::phone::normalize(caller).unwrap_or_else(|| caller.to_string());
    let sent = Messenger::new(svc)
        .send(&t, &caller, text, SendKind::TextBack)
        .await?;
    if matches!(sent, Sent::Sent(_)) {
        lead_finder::start(svc, &t, &caller, line).await?;
    }
    Ok(sent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;
    use serde_json::json;

    #[tokio::test]
    async fn full_missed_call_flow() {
        let k = kit().await;
        k.grant(CALLER, Channel::Voice, "web form").await;
        let plan = on_missed_call(&k.svc, "t1", "(813) 555-0123")
            .await
            .unwrap();
        assert!(plan.text_back && plan.callback_scheduled);
        text_back(
            &k.svc,
            "t1",
            CALLER,
            "Acme Plumbing: sorry we missed your call! What do you need help with?",
            plan.line.as_ref(),
        )
        .await
        .unwrap();
        assert!(k.telnyx.texts_to(CALLER)[0].ends_with("Reply STOP to opt out."));
        assert_eq!(
            on_inbound_sms(&k.svc, CLIENT_NUMBER, CALLER, "A leaking water heater")
                .await
                .unwrap(),
            Handled::Yes
        );
        assert_eq!(
            on_inbound_sms(&k.svc, CLIENT_NUMBER, CALLER, "stop")
                .await
                .unwrap(),
            Handled::Yes
        );
        assert_eq!(
            on_inbound_sms(&k.svc, CLIENT_NUMBER, CALLER, "33602")
                .await
                .unwrap(),
            Handled::Yes,
            "opted out: swallowed, not answered"
        );
        assert_eq!(k.telnyx.texts_to(CALLER).len(), 2);
    }

    #[tokio::test]
    async fn landline_gets_no_text() {
        let k = kit().await;
        k.telnyx.line.lock().unwrap().line_type = Some("landline".into());
        let plan = on_missed_call(&k.svc, "t1", CALLER).await.unwrap();
        assert!(!plan.text_back);
    }

    #[tokio::test]
    async fn receptionist_call_through_events() {
        let k = kit().await;
        k.clock.advance(chrono::Duration::hours(9)); // after hours
        let e = |t: &str, extra: Value| {
            let mut p = json!({"call_control_id": "cc-9", "direction": "incoming", "from": CALLER, "to": CLIENT_NUMBER});
            for (a, b) in extra.as_object().unwrap() {
                p[a] = b.clone();
            }
            (t.to_string(), p)
        };
        for (t, p) in [
            e("call.initiated", json!({})),
            e("call.answered", json!({})),
            e("call.speak.ended", json!({})),
            e(
                "call.transcription",
                json!({"transcription_data": {"transcript": "What are your business hours?", "is_final": true}}),
            ),
            e("call.hangup", json!({"hangup_cause": "normal_clearing"})),
        ] {
            assert_eq!(
                on_call_event(&k.svc, &t, &p).await.unwrap(),
                Handled::Yes,
                "{t}"
            );
        }
        assert!(k.telnyx.spoken().iter().any(|s| s.contains("open 8 to 5")));
        assert_eq!(
            on_call_event(
                &k.svc,
                "call.hangup",
                &json!({"call_control_id": "unknown"})
            )
            .await
            .unwrap(),
            Handled::No
        );
    }

    #[tokio::test]
    async fn nothing_happens_with_switches_off() {
        let k = kit_with(crate::Switches::none()).await;
        k.clock.advance(chrono::Duration::hours(9));
        let p = json!({"call_control_id": "cc-1", "direction": "incoming", "from": CALLER, "to": CLIENT_NUMBER});
        assert_eq!(
            on_call_event(&k.svc, "call.initiated", &p).await.unwrap(),
            Handled::No
        );
        assert_eq!(
            on_inbound_sms(&k.svc, CLIENT_NUMBER, CALLER, "book")
                .await
                .unwrap(),
            Handled::No
        );
        let plan = on_missed_call(&k.svc, "t1", CALLER).await.unwrap();
        assert!(plan.text_back && !plan.callback_scheduled && plan.line.is_none());
        assert!(
            k.telnyx.actions.lock().unwrap().is_empty() && k.telnyx.sms.lock().unwrap().is_empty()
        );
    }
}
