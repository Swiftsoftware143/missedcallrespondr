//! Entry points. Call these **in place of** the ones in [`crate::events`]: each runs the
//! campaign that is active on the number (if any) and hands everything else to the existing
//! modules, so with the campaign switches off nothing changes.

use super::flow::Trigger;
use super::usage::Action;
use super::*;
use crate::events::{Handled, MissedCallPlan};
use crate::features::{consent, kill_switch, thread_booking};
use crate::{Feature, Result};
use chrono::Duration;

async fn kill_on(cs: &CampaignServices, tenant_id: &str) -> Result<bool> {
    Ok(cs.on(Feature::KillSwitch, tenant_id).await?
        && kill_switch::is_on(&cs.svc, tenant_id).await?)
}

/// Telnyx call events. Answers an incoming call when the active campaign is a call menu.
pub async fn on_call_event(
    cs: &CampaignServices,
    event_type: &str,
    p: &serde_json::Value,
) -> Result<Handled> {
    // Use gate off: no campaign answers an inbound call or advances a live run — the host's own
    // telephony handling is all that runs (Duet 01MAY9WHXG).
    if !cs.svc.cfg.use_enabled {
        return Ok(Handled::No);
    }
    let id = p["call_control_id"].as_str().unwrap_or("");
    if event_type == "call.initiated" && p["direction"].as_str() == Some("incoming") {
        let to = crate::phone::normalize(p["to"].as_str().unwrap_or("")).unwrap_or_default();
        let from = crate::phone::normalize(p["from"].as_str().unwrap_or("")).unwrap_or_default();
        if let Some(t) = cs.svc.store.tenant_by_number(&to).await? {
            if cs.on(Feature::CampaignFlows, &t.id).await? && !kill_on(cs, &t.id).await? {
                if let Some(pick) = schedule::pick(cs, &t, &to, &from).await? {
                    if pick.campaign.flow.trigger == Trigger::InboundCall {
                        // Out of credits: don't answer, so the call rings through as it did before.
                        if cs
                            .meter
                            .can_spend(
                                &t.id,
                                Action::CallMinute,
                                cs.costs.cost(Action::CallMinute, 1),
                            )
                            .await?
                        {
                            runner::start(
                                cs,
                                &t,
                                pick,
                                &from,
                                Trigger::InboundCall,
                                Some(id.to_string()),
                            )
                            .await?;
                            return Ok(Handled::Yes);
                        }
                    }
                }
            }
        }
        return crate::events::on_call_event(&cs.svc, event_type, p).await;
    }
    if let Some(mut run) = cs.store.run_by_call(id).await? {
        if run.status == RunStatus::Active {
            runner::on_call_event(cs, &mut run, event_type, p).await?;
            return Ok(Handled::Yes);
        }
        if !run.vars.contains_key("_handed_off") {
            return Ok(Handled::Yes); // the flow already finished with this call (e.g. its hang-up event)
        }
    }
    // Calls the existing modules own. Count receptionist minutes and outcomes for the dashboard.
    let before = if event_type == "call.hangup" {
        cs.svc.store.call_by_control_id(id).await?
    } else {
        None
    };
    let h = crate::events::on_call_event(&cs.svc, event_type, p).await?;
    if let Some(call) = before.filter(|c| c.purpose == "receptionist") {
        let after = cs.svc.store.call_by_control_id(id).await?.unwrap_or(call);
        let run = cs
            .store
            .latest_run(
                &after.tenant_id,
                &after.caller,
                after.started_at - Duration::minutes(5),
            )
            .await?;
        let mins = usage::started_minutes(
            (after.ended_at.unwrap_or_else(|| cs.svc.clock.now()) - after.started_at).num_seconds(),
        );
        let base = run
            .clone()
            .unwrap_or_else(|| stub_run(&after.tenant_id, &after.caller, cs.svc.clock.now()));
        runner::spend(
            cs,
            &base,
            Action::ReceptionistMinute,
            mins,
            kinds::RECEPTIONIST_MINUTES,
            None,
        )
        .await?;
        let outcome = after.outcome.clone().unwrap_or_default();
        if outcome.starts_with("booked") {
            runner::event(cs, &base, kinds::BOOKED, Some("by phone".into()), 0, 0).await?;
        } else if outcome == "transferred" {
            runner::spend(cs, &base, Action::Transfer, 1, kinds::TRANSFERRED, None).await?;
        }
    }
    Ok(h)
}

/// For events not tied to a campaign run (receptionist calls, missed calls with no campaign).
fn stub_run(tenant_id: &str, phone: &str, now: DateTime<Utc>) -> Run {
    Run {
        id: String::new(),
        tenant_id: tenant_id.into(),
        campaign_id: String::new(),
        phone: phone.into(),
        trigger: Trigger::MissedCall,
        split_test_id: None,
        arm: None,
        schedule_slot: None,
        node: String::new(),
        waiting: None,
        call_control_id: None,
        call_live: false,
        call_answered_at: None,
        texts_sent: 0,
        last_inbound_at: None,
        vars: Default::default(),
        status: RunStatus::Done,
        started_at: now,
        updated_at: now,
    }
}

/// What happened with a missed call.
#[derive(Debug, Clone, PartialEq)]
pub struct MissedCallResult {
    /// What the existing modules decided (kill switch, landline, Agent Hub, callback).
    pub plan: MissedCallPlan,
    /// A campaign took it. When true the host must **not** send its own text-back.
    pub campaign_run: Option<String>,
}

/// Call from Respondr's missed-call path, before it texts back.
pub async fn on_missed_call(
    cs: &CampaignServices,
    tenant_id: &str,
    caller: &str,
) -> Result<MissedCallResult> {
    // Use gate off: no campaign takes the missed call and the plan says "no text back"
    // (Duet 01MAY9WHXG).
    if !cs.svc.cfg.use_enabled {
        return Ok(MissedCallResult {
            plan: MissedCallPlan {
                text_back: false,
                reason: "use of the features is switched off (RESPONDR_USE_ENABLED)",
                line: None,
                callback_scheduled: false,
            },
            campaign_run: None,
        });
    }
    let caller = crate::phone::normalize(caller).unwrap_or_else(|| caller.to_string());
    let plan = crate::events::on_missed_call(&cs.svc, tenant_id, &caller).await?;
    let t = cs.svc.tenant(tenant_id).await?;
    let now = cs.svc.clock.now();
    let base = stub_run(tenant_id, &caller, now);
    if plan.line.is_some() {
        runner::spend(cs, &base, Action::LeadLookup, 1, "lead_lookup", None).await?;
    }
    runner::event(
        cs,
        &base,
        kinds::MISSED_CALL,
        Some(plan.reason.into()),
        0,
        0,
    )
    .await?;
    let mut out = MissedCallResult {
        plan,
        campaign_run: None,
    };
    if !out.plan.text_back || !cs.on(Feature::CampaignFlows, tenant_id).await? {
        return Ok(out);
    }
    let number = t.sending_number.clone().unwrap_or_default();
    if let Some(pick) = schedule::pick(cs, &t, &number, &caller).await? {
        if pick.campaign.flow.trigger == Trigger::MissedCall {
            let run = runner::start(cs, &t, pick, &caller, Trigger::MissedCall, None).await?;
            out.campaign_run = Some(run.id);
        }
    }
    Ok(out)
}

/// Inbound texts. STOP / START / HELP always first; then a run waiting for this person's reply;
/// then a time offer; then an inbound-text campaign; then the existing modules.
pub async fn on_inbound_sms(
    cs: &CampaignServices,
    to: &str,
    from: &str,
    text: &str,
) -> Result<Handled> {
    // Use gate off: no keyword confirmation, no booking offer, no inbound-text campaign
    // (Duet 01MAY9WHXG).
    if !cs.svc.cfg.use_enabled {
        return Ok(Handled::No);
    }
    let to = crate::phone::normalize(to).unwrap_or_default();
    let Some(from) = crate::phone::normalize(from) else {
        return Ok(Handled::No);
    };
    let Some(t) = cs.svc.store.tenant_by_number(&to).await? else {
        return Ok(Handled::No);
    };
    match consent::handle_keywords(&cs.svc, &t, &from, text).await? {
        consent::Keyword::OptedOut => {
            if let Some(mut run) = cs.store.active_run(&t.id, &from).await? {
                runner::stop(cs, &mut run, kinds::OPTED_OUT).await?;
            }
            return Ok(Handled::Yes);
        }
        consent::Keyword::None => {}
        _ => return Ok(Handled::Yes),
    }
    if cs
        .svc
        .store
        .is_suppressed(&t.id, &from, crate::types::Channel::Sms)
        .await?
    {
        return Ok(Handled::Yes);
    }
    let flows_on = cs.on(Feature::CampaignFlows, &t.id).await?;
    // A lead closed as not interested who texts again is a lead again (STOP was handled above).
    if flows_on && cs.store.is_closed(&t.id, &from).await? {
        cs.store.reopen_lead(&t.id, &from).await?;
        let now = cs.svc.clock.now();
        let run = cs
            .store
            .latest_run(&t.id, &from, now - Duration::days(365))
            .await?
            .unwrap_or_else(|| stub_run(&t.id, &from, now));
        runner::event(
            cs,
            &run,
            kinds::REOPENED,
            Some(text.chars().take(160).collect()),
            0,
            0,
        )
        .await?;
        digest::alert_reopened(cs, &t, &from).await?;
    }
    let active = if flows_on {
        cs.store.active_run(&t.id, &from).await?
    } else {
        None
    };
    // A reply to times we offered ("2") books before anything else reads it.
    if cs
        .svc
        .store
        .get_thread(&t.id, &from)
        .await?
        .map(|s| s.kind == "booking_offer")
        .unwrap_or(false)
    {
        match thread_booking::handle(&cs.svc, &t, &from, text).await? {
            thread_booking::Outcome::Booked(b) => {
                record_booking(cs, &t.id, &from, Some(&b.id)).await?;
                return Ok(Handled::Yes);
            }
            thread_booking::Outcome::Answered => return Ok(Handled::Yes),
            thread_booking::Outcome::NotMine => {}
        }
    }
    if let Some(mut run) = active {
        if runner::on_reply(cs, &t, &mut run, text).await? {
            return Ok(Handled::Yes);
        }
    }
    if flows_on && !kill_on(cs, &t.id).await? && cs.store.active_run(&t.id, &from).await?.is_none()
    {
        if let Some(pick) = schedule::pick(cs, &t, &to, &from).await? {
            if pick.campaign.flow.trigger == Trigger::InboundText
                && pick.campaign.flow.keyword_match(text)
            {
                let mut run =
                    runner::start(cs, &t, pick, &from, Trigger::InboundText, None).await?;
                runner::spend(
                    cs,
                    &run,
                    Action::SmsReceived,
                    usage::segments(text),
                    kinds::SMS_RECEIVED,
                    None,
                )
                .await?;
                run.vars.insert("_replied".into(), "1".into());
                runner::event(cs, &run, kinds::REPLIED, Some("texted first".into()), 0, 0).await?;
                cs.store.save_run(&run).await?;
                return Ok(Handled::Yes);
            }
        }
    }
    // Anything else: existing modules (booking keyword, lead questions, pause by text, Leak Check).
    crate::events::on_inbound_sms(&cs.svc, &to, &from, text).await
}

/// Credits a booking to the person's latest campaign run (last 14 days). Called for bookings made
/// by text here; call it from CoreSwift's booking webhook for bookings made through the link.
pub async fn record_booking(
    cs: &CampaignServices,
    tenant_id: &str,
    phone: &str,
    booking_id: Option<&str>,
) -> Result<()> {
    let now = cs.svc.clock.now();
    let run = cs
        .store
        .latest_run(tenant_id, phone, now - Duration::days(14))
        .await?
        .unwrap_or_else(|| stub_run(tenant_id, phone, now));
    runner::event(cs, &run, kinds::BOOKED, booking_id.map(String::from), 0, 0).await
}
