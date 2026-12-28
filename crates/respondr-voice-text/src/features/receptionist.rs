//! Voice Receptionist: answers calls live (all the time, or only after hours), says it's an
//! automated assistant, answers from the business's info, books into CoreSwift, transfers to the
//! owner on request, and takes a message when it can't help.
//!
//! The business's settings live in `tenant.knowledge`:
//! `{"receptionist": {"mode": "after_hours" | "always", "open_hour": 8, "close_hour": 17,
//!   "open_days": [1,2,3,4,5]}, "faq": [{"q": "...", "a": "..."}]}` (days: Monday = 1).

use super::recording;
use crate::brain::Intent;
use crate::config::Feature;
use crate::coreswift::Slot;
use crate::gate::{self, Messenger};
use crate::services::Services;
use crate::types::*;
use crate::Result;
use chrono::{Datelike, Timelike};
use serde_json::{json, Value};

/// Whether the receptionist should pick up this incoming call now.
pub async fn should_answer(svc: &Services, tenant: &Tenant) -> Result<bool> {
    // Use gate off: the receptionist (a switched-on capability) does not answer any call
    // (Duet 01MAY9WHXG).
    if !svc.cfg.use_enabled {
        return Ok(false);
    }
    if !svc.on(Feature::VoiceReceptionist, &tenant.id).await? {
        return Ok(false);
    }
    if crate::features::kill_switch::is_on(svc, &tenant.id).await? {
        return Ok(false);
    }
    let r = &tenant.knowledge["receptionist"];
    if r["mode"].as_str() == Some("always") {
        return Ok(true);
    }
    let tz: chrono_tz::Tz = tenant
        .timezone
        .parse()
        .unwrap_or(chrono_tz::America::New_York);
    let local = svc.clock.now().with_timezone(&tz);
    let open = r["open_hour"].as_u64().unwrap_or(8) as u32;
    let close = r["close_hour"].as_u64().unwrap_or(17) as u32;
    let days: Vec<u32> = r["open_days"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|d| d.as_u64().map(|x| x as u32))
                .collect()
        })
        .unwrap_or_else(|| vec![1, 2, 3, 4, 5]);
    let is_open = days.contains(&local.weekday().number_from_monday())
        && local.hour() >= open
        && local.hour() < close;
    Ok(!is_open)
}

pub fn new_call(
    svc: &Services,
    tenant: &Tenant,
    call_control_id: &str,
    direction: &str,
    purpose: &str,
    caller: &str,
) -> CallRecord {
    CallRecord {
        id: uuid::Uuid::new_v4().to_string(),
        tenant_id: tenant.id.clone(),
        call_control_id: call_control_id.into(),
        direction: direction.into(),
        purpose: purpose.into(),
        caller: caller.into(),
        state: CallState::Ringing,
        turns: 0,
        transcript: vec![],
        recording_url: None,
        urgency: None,
        outcome: None,
        offered_slots: vec![],
        started_at: svc.clock.now(),
        ended_at: None,
        audio_url: None,
    }
}

/// `call.initiated` (incoming) when [`should_answer`] said yes.
pub async fn on_incoming(
    svc: &Services,
    tenant: &Tenant,
    call_control_id: &str,
    caller: &str,
) -> Result<CallRecord> {
    let c = new_call(
        svc,
        tenant,
        call_control_id,
        "inbound",
        "receptionist",
        caller,
    );
    svc.store.save_call(&c).await?;
    gate::call_action(svc, call_control_id, "answer", json!({})).await?;
    Ok(c)
}

/// For a campaign flow that already answered the call and now hands it to the receptionist.
pub async fn take_over(
    svc: &Services,
    tenant: &Tenant,
    call_control_id: &str,
    caller: &str,
) -> Result<CallRecord> {
    let mut c = new_call(
        svc,
        tenant,
        call_control_id,
        "inbound",
        "receptionist",
        caller,
    );
    svc.store.save_call(&c).await?;
    greet(svc, tenant, &mut c, None).await?;
    Ok(c)
}

async fn speak(svc: &Services, call: &mut CallRecord, text: &str) -> Result<()> {
    call.transcript.push(TranscriptLine {
        who: "assistant".into(),
        text: text.into(),
        at: svc.clock.now(),
    });
    gate::say(svc, &call.call_control_id, text).await
}

/// Greets the caller (also used by the outbound callback once a person answers).
pub async fn greet(
    svc: &Services,
    tenant: &Tenant,
    call: &mut CallRecord,
    opener: Option<&str>,
) -> Result<()> {
    let rec = recording::announcement(svc, &tenant.id).await?;
    let hello = opener.map(String::from).unwrap_or_else(|| {
        format!(
            "Thanks for calling {}. You've reached the automated assistant.",
            tenant.business_name
        )
    });
    let text = format!("{hello} {rec} How can I help you today?").replace("  ", " ");
    call.state = CallState::Greeting;
    speak(svc, call, &text).await?;
    svc.store.save_call(call).await
}

/// `call.speak.ended`.
pub async fn on_speak_ended(svc: &Services, call: &mut CallRecord) -> Result<()> {
    match call.state {
        CallState::Greeting => {
            // The recording announcement has been spoken, so recording can start now.
            recording::start(svc, call).await?;
            gate::call_action(svc, &call.call_control_id, "transcription_start", json!({"transcription_engine": "B", "transcription_tracks": "inbound", "language": "en"})).await?;
            call.state = CallState::Listening;
            svc.store.save_call(call).await
        }
        CallState::Ended => {
            gate::call_action(svc, &call.call_control_id, "hangup", json!({})).await
        }
        _ => Ok(()),
    }
}

fn pick(said: &str, n: usize) -> Option<usize> {
    let s = said.to_lowercase();
    let words = [
        ("first", 0),
        ("one", 0),
        ("1", 0),
        ("second", 1),
        ("two", 1),
        ("2", 1),
        ("third", 2),
        ("three", 2),
        ("3", 2),
        ("last", n.saturating_sub(1)),
    ];
    s.split(|c: char| !c.is_alphanumeric())
        .find_map(|w| words.iter().find(|(k, _)| *k == w).map(|(_, i)| *i))
        .filter(|i| *i < n)
}

fn list_slots(slots: &[Slot]) -> String {
    match slots.len() {
        0 => String::new(),
        1 => slots[0].label.clone(),
        2 => format!("{} or {}", slots[0].label, slots[1].label),
        _ => format!(
            "{}, {}, or {}",
            slots[0].label, slots[1].label, slots[2].label
        ),
    }
}

/// Final transcript of what the caller just said.
pub async fn on_transcript(
    svc: &Services,
    tenant: &Tenant,
    call: &mut CallRecord,
    said: &str,
) -> Result<()> {
    let said = said.trim();
    if said.is_empty() || call.state == CallState::Ended || call.state == CallState::Transferring {
        return Ok(());
    }
    call.transcript.push(TranscriptLine {
        who: "caller".into(),
        text: said.into(),
        at: svc.clock.now(),
    });
    call.turns += 1;
    if call.turns > svc.cfg.receptionist_max_turns && call.state != CallState::TakingMessage {
        call.state = CallState::TakingMessage;
        speak(svc, call, "Let me take a message so the team can call you back. What would you like them to know?").await?;
        return svc.store.save_call(call).await;
    }
    match call.state {
        CallState::Offering => {
            if let Some(i) = pick(said, call.offered_slots.len()) {
                let slot = call.offered_slots[i].clone();
                match crate::booking::book(
                    svc,
                    tenant,
                    &slot,
                    &call.caller,
                    None,
                    "Booked by phone with the voice receptionist",
                )
                .await
                {
                    crate::booking::Booked::Booked(b) => {
                        call.outcome = Some(format!("booked {}", b.id));
                        call.offered_slots.clear();
                        call.state = CallState::Listening;
                        speak(svc, call, &format!("You're booked for {}. I'll text you a confirmation. Is there anything else?", slot.label)).await?;
                        let _ = Messenger::new(svc).send(tenant, &call.caller, &format!("{}: you're booked for {}. Reply here if you need to change it.", tenant.business_name, slot.label), SendKind::Reply).await;
                    }
                    crate::booking::Booked::Taken { fresh } if !fresh.slots.is_empty() => {
                        let t = format!(
                            "Sorry, that time was just taken. I have {}. Which works best?",
                            list_slots(&fresh.slots)
                        );
                        call.offered_slots = fresh.slots;
                        speak(svc, call, &t).await?;
                    }
                    crate::booking::Booked::Taken {
                        fresh: crate::booking::Offer { link, .. },
                    }
                    | crate::booking::Booked::Failed { link } => {
                        call.state = CallState::TakingMessage;
                        if let Some(l) = link {
                            let _ = Messenger::new(svc)
                                .send(
                                    tenant,
                                    &call.caller,
                                    &format!(
                                        "{}: you can pick a time that works for you here: {l}",
                                        tenant.business_name
                                    ),
                                    SendKind::Reply,
                                )
                                .await;
                            speak(svc, call, "Sorry, I couldn't book that time. I've texted you a link to pick a time, and I can take a message for the team too. What should they know?").await?;
                        } else {
                            speak(svc, call, "Sorry, I couldn't book that time. Let me take a message and the team will call you to set it up. What should they know?").await?;
                        }
                    }
                }
            } else {
                call.state = CallState::TakingMessage;
                speak(svc, call, "No problem. Let me take a message and the team will find a time with you. What should they know?").await?;
            }
        }
        CallState::TakingMessage => {
            let note = format!("Phone message from {}: {said}", call.caller);
            if let Err(e) = svc
                .coreswift
                .add_note(&tenant.id, &call.caller, &note)
                .await
            {
                tracing::warn!(error = %e, "couldn't save message");
            }
            if let Some(owner) = &tenant.owner_phone {
                let _ = Messenger::new(svc)
                    .send(
                        tenant,
                        owner,
                        &format!(
                            "New message for {} from {}: {}",
                            tenant.business_name,
                            call.caller,
                            said.chars().take(300).collect::<String>()
                        ),
                        SendKind::StaffAlert,
                    )
                    .await;
            }
            call.outcome.get_or_insert_with(|| "message taken".into());
            call.state = CallState::Ended;
            speak(svc, call, "Got it. I've passed that to the team, and they'll get back to you. Thanks for calling. Goodbye.").await?;
        }
        _ => {
            let u = svc.brain.understand(&tenant.knowledge, said).await?;
            match u.intent {
                Intent::Book => {
                    let offer = crate::booking::offer(svc, tenant, &call.caller, 3).await;
                    if !offer.slots.is_empty() {
                        let t = format!("I have {}. Which works best?", list_slots(&offer.slots));
                        call.offered_slots = offer.slots;
                        call.state = CallState::Offering;
                        speak(svc, call, &t).await?;
                    } else if let Some(l) = offer.link {
                        let _ = Messenger::new(svc)
                            .send(
                                tenant,
                                &call.caller,
                                &format!(
                                    "{}: you can pick a time that works for you here: {l}",
                                    tenant.business_name
                                ),
                                SendKind::Reply,
                            )
                            .await;
                        call.state = CallState::TakingMessage;
                        speak(svc, call, "I can't see the calendar right now, so I've texted you a link to pick a time. I can also take a message for the team. What should they know?").await?;
                    } else {
                        call.state = CallState::TakingMessage;
                        speak(svc, call, "I don't see open times right now. Let me take a message and the team will call you to book. What should they know?").await?;
                    }
                }
                Intent::Question => {
                    let a = u.answer.unwrap_or_default();
                    speak(
                        svc,
                        call,
                        &format!("{a} Is there anything else I can help with?"),
                    )
                    .await?;
                }
                Intent::Human => {
                    if let Some(owner) = tenant.owner_phone.clone() {
                        call.state = CallState::Transferring;
                        call.outcome = Some("transferred".into());
                        speak(svc, call, "Sure, connecting you now.").await?;
                        gate::call_action(
                            svc,
                            &call.call_control_id,
                            "transfer",
                            json!({"to": owner}),
                        )
                        .await?;
                    } else {
                        call.state = CallState::TakingMessage;
                        speak(svc, call, "The team isn't available right now, but I can take a message. What should they know?").await?;
                    }
                }
                Intent::LeaveMessage => {
                    call.state = CallState::TakingMessage;
                    speak(svc, call, "Sure. What's your message?").await?;
                }
                Intent::Goodbye => {
                    call.state = CallState::Ended;
                    call.outcome.get_or_insert_with(|| "caller finished".into());
                    speak(svc, call, "Thanks for calling. Goodbye.").await?;
                }
                Intent::Unknown => {
                    call.state = CallState::TakingMessage;
                    speak(svc, call, "I'm not sure about that one, but I can take a message for the team. What would you like them to know?").await?;
                }
            }
        }
    }
    svc.store.save_call(call).await
}

/// `call.hangup`.
pub async fn on_hangup(svc: &Services, tenant: &Tenant, call: &mut CallRecord) -> Result<()> {
    call.state = CallState::Ended;
    call.ended_at = Some(svc.clock.now());
    call.outcome.get_or_insert_with(|| "hung up".into());
    svc.store.save_call(call).await?;
    recording::score(svc, tenant, call).await
}

pub fn transcript_payload(p: &Value) -> Option<(String, bool)> {
    let d = &p["transcription_data"];
    let t = d["transcript"].as_str()?.to_string();
    Some((t, d["is_final"].as_bool().unwrap_or(true)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    async fn answered(k: &Kit) -> CallRecord {
        let mut t = k.tenant.clone();
        t.knowledge["receptionist"] = json!({"mode": "always"});
        k.store.save_tenant(&t).await.unwrap();
        assert!(should_answer(&k.svc, &t).await.unwrap());
        let mut c = on_incoming(&k.svc, &t, "cc-1", CALLER).await.unwrap();
        greet(&k.svc, &t, &mut c, None).await.unwrap();
        on_speak_ended(&k.svc, &mut c).await.unwrap();
        c
    }

    #[tokio::test]
    async fn answers_discloses_records_and_books() {
        let k = kit().await;
        let mut c = answered(&k).await;
        let spoken = k.telnyx.spoken();
        assert!(spoken[0].contains("automated assistant"));
        assert!(spoken[0].contains("recorded"));
        let order: Vec<String> = k
            .telnyx
            .actions
            .lock()
            .unwrap()
            .iter()
            .map(|a| a.1.clone())
            .collect();
        assert_eq!(
            order,
            ["answer", "speak", "record_start", "transcription_start"],
            "recording starts only after the announcement"
        );
        on_transcript(
            &k.svc,
            &k.tenant,
            &mut c,
            "I need to book someone to look at a leak",
        )
        .await
        .unwrap();
        assert_eq!(c.state, CallState::Offering);
        on_transcript(&k.svc, &k.tenant, &mut c, "the second one please")
            .await
            .unwrap();
        assert_eq!(k.cs.booked.lock().unwrap()[0].0, "slot-2");
        assert!(k.telnyx.texts_to(CALLER)[0].contains("you're booked"));
        on_transcript(&k.svc, &k.tenant, &mut c, "no thanks, bye")
            .await
            .unwrap();
        assert_eq!(c.state, CallState::Ended);
        on_speak_ended(&k.svc, &mut c).await.unwrap();
        assert_eq!(k.telnyx.actions_named("hangup").len(), 1);
    }

    #[tokio::test]
    async fn takes_a_message_and_scores_a_hot_lead() {
        let k = kit().await;
        let mut c = answered(&k).await;
        on_transcript(&k.svc, &k.tenant, &mut c, "Purple monkey dishwasher")
            .await
            .unwrap();
        assert_eq!(c.state, CallState::TakingMessage);
        on_transcript(
            &k.svc,
            &k.tenant,
            &mut c,
            "Water is flooding my kitchen, it's an emergency, call me right now",
        )
        .await
        .unwrap();
        assert!(k.telnyx.texts_to(OWNER)[0].starts_with("New message for Acme Plumbing"));
        on_hangup(&k.svc, &k.tenant, &mut c).await.unwrap();
        assert!(c.urgency.unwrap() >= 70);
        assert!(k
            .telnyx
            .texts_to(OWNER)
            .iter()
            .any(|t| t.starts_with("Hot lead")));
        assert!(!k.cs.notes.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn transfers_on_request() {
        let k = kit().await;
        let mut c = answered(&k).await;
        on_transcript(&k.svc, &k.tenant, &mut c, "Can I talk to a real person")
            .await
            .unwrap();
        let t = k.telnyx.actions_named("transfer");
        assert_eq!(t[0].1["to"], OWNER);
    }

    #[tokio::test]
    async fn after_hours_mode() {
        let k = kit().await;
        // Tuesday noon Eastern: open, so the phone rings through.
        assert!(!should_answer(&k.svc, &k.tenant).await.unwrap());
        k.clock.advance(chrono::Duration::hours(8)); // 8pm
        assert!(should_answer(&k.svc, &k.tenant).await.unwrap());
        k.store
            .set_tenant_feature("t1", Feature::VoiceReceptionist, false)
            .await
            .unwrap();
        assert!(!should_answer(&k.svc, &k.tenant).await.unwrap());
    }

    #[test]
    fn picks() {
        assert_eq!(pick("The first one", 3), Some(0));
        assert_eq!(pick("number 3", 3), Some(2));
        assert_eq!(pick("the last", 2), Some(1));
        assert_eq!(pick("none of those", 3), None);
    }
}
