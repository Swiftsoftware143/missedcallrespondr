//! Runs a campaign flow for one person: step by step along the lines drawn in the builder.
//! A run stops and waits at steps that need something (a Telnyx call event, a text back, a
//! timer) and picks up where it left off when that arrives (see [`super::events`] and [`tick`]).
//!
//! Every text goes through [`crate::gate::Messenger`]: kill switch, STOP, consent, 10DLC, quiet
//! hours and the daily limit always apply. Texts the flow sends after the person has texted are
//! replies; the first text after their call is the text-back; anything else is unprompted and
//! needs consent. Before a step that costs credits the client's wallet is asked first.

use super::flow::{placeholders_in, render, Flow, NodeKind, Trigger};
use super::usage::{segments, started_minutes, Action};
use super::*;
use crate::features::{
    consent::STOP_WORDS, keyword, outbound_caller, receptionist, thread_booking,
};
use crate::gate::{self, BlockReason, Messenger, Sent};
use crate::types::{SendKind, Tenant};
use crate::{Error, Feature, Result};
use chrono::{Datelike, Duration, Timelike};
use serde_json::{json, Value};

/// Most steps one event may move a run, so a loop drawn by mistake can't run away.
const MAX_STEPS: usize = 40;

enum Step {
    Go(String),
    Wait(Waiting, &'static str),
    End,
}

fn waiting_call() -> Waiting {
    Waiting {
        kind: WaitKind::Call,
        until: None,
    }
}

pub(crate) async fn event(
    cs: &CampaignServices,
    run: &Run,
    kind: &str,
    detail: Option<String>,
    credits: u32,
    units: u32,
) -> Result<()> {
    cs.store
        .add_event(&Event {
            id: new_id(),
            tenant_id: run.tenant_id.clone(),
            campaign_id: Some(run.campaign_id.clone()).filter(|x| !x.is_empty()),
            run_id: Some(run.id.clone()).filter(|x| !x.is_empty()),
            phone: run.phone.clone(),
            kind: kind.into(),
            detail,
            split_test_id: run.split_test_id.clone(),
            arm: run.arm.clone(),
            schedule_slot: run.schedule_slot.clone(),
            credits,
            units,
            at: cs.svc.clock.now(),
        })
        .await
}

/// Charges the wallet and records the event. Returns the credits charged.
pub(crate) async fn spend(
    cs: &CampaignServices,
    run: &Run,
    a: Action,
    units: u32,
    kind: &str,
    detail: Option<String>,
) -> Result<u32> {
    let credits = if units == 0 {
        0
    } else {
        cs.costs.cost(a, units)
    };
    if credits > 0 {
        cs.meter.charge(&run.tenant_id, a, units, credits).await?;
    }
    event(cs, run, kind, detail, credits, units).await?;
    Ok(credits)
}

/// Starts a run. For an inbound call the call is answered here and the flow starts on `call.answered`.
pub async fn start(
    cs: &CampaignServices,
    tenant: &Tenant,
    pick: schedule::Pick,
    phone: &str,
    trigger: Trigger,
    call_control_id: Option<String>,
) -> Result<Run> {
    // Use gate off: a campaign can be built, saved, switched live and scheduled on a number (all
    // setup), but no run starts — no flow answers a call, sends a text or dials until the owner
    // turns use on (Duet 01MAY9WHXG).
    if !cs.svc.cfg.use_enabled {
        return Err(Error::Blocked(crate::gate::BlockReason::UseOff));
    }
    let now = cs.svc.clock.now();
    let flow = &pick.campaign.flow;
    let start = flow
        .start()
        .ok_or_else(|| Error::Invalid("campaign has no Start step".into()))?;
    let mut vars = vars_for(tenant, &pick.campaign);
    if let Ok(Some(name)) = cs.svc.store.leads_for_tenant(&tenant.id).await.map(|l| {
        l.into_iter()
            .find(|x| x.phone == phone)
            .and_then(|x| x.name)
    }) {
        vars.insert(
            "caller_first_name".into(),
            name.split_whitespace().next().unwrap_or("").to_string(),
        );
    }
    let mut run = Run {
        id: new_id(),
        tenant_id: tenant.id.clone(),
        campaign_id: pick.campaign.id.clone(),
        phone: phone.into(),
        trigger,
        split_test_id: pick.split_test_id.clone(),
        arm: pick.arm.clone(),
        schedule_slot: pick.schedule_slot.clone(),
        node: start.id.clone(),
        waiting: None,
        call_control_id: call_control_id.clone(),
        call_live: false,
        call_answered_at: None,
        texts_sent: 0,
        last_inbound_at: if trigger == Trigger::InboundText {
            Some(now)
        } else {
            None
        },
        vars,
        status: RunStatus::Active,
        started_at: now,
        updated_at: now,
    };
    event(
        cs,
        &run,
        kinds::ENTERED,
        Some(trigger.as_str().into()),
        0,
        0,
    )
    .await?;
    if trigger == Trigger::InboundCall {
        let cc = call_control_id
            .ok_or_else(|| Error::Invalid("an inbound call needs its call_control_id".into()))?;
        gate::call_action(
            &cs.svc,
            &cc,
            "answer",
            json!({"client_state": base64_state(&run.id)}),
        )
        .await?;
        run.waiting = Some(waiting_call());
        run.vars.insert("_await".into(), "answered".into());
        cs.store.save_run(&run).await?;
        return Ok(run);
    }
    cs.store.save_run(&run).await?;
    advance(cs, tenant, &pick.campaign.flow, &mut run, "next").await?;
    Ok(run)
}

fn base64_state(run_id: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(format!("respondr-run:{run_id}"))
}

/// Moves the run out of its current step through `port`, then on until something waits.
pub async fn advance(
    cs: &CampaignServices,
    tenant: &Tenant,
    flow: &Flow,
    run: &mut Run,
    port: &str,
) -> Result<()> {
    // Use gate off: a run already in flight does not take another step (no text, no call).
    if !cs.svc.cfg.use_enabled {
        return Err(Error::Blocked(crate::gate::BlockReason::UseOff));
    }
    run.waiting = None;
    run.vars.remove("_await");
    let mut port = port.to_string();
    for _ in 0..MAX_STEPS {
        let Some(next) = flow.next(&run.node, &port).cloned() else {
            return finish(cs, run).await;
        };
        run.node = next.id.clone();
        match execute(cs, tenant, run, &next.kind).await? {
            Step::Go(p) => port = p,
            Step::Wait(w, what) => {
                run.waiting = Some(w);
                run.vars.insert("_await".into(), what.into());
                run.updated_at = cs.svc.clock.now();
                return cs.store.save_run(run).await;
            }
            Step::End => return finish(cs, run).await,
        }
    }
    tracing::warn!(run = %run.id, "campaign run stopped: too many steps in one go (loop in the flow?)");
    finish(cs, run).await
}

async fn finish(cs: &CampaignServices, run: &mut Run) -> Result<()> {
    if run.status == RunStatus::Active {
        run.status = RunStatus::Done;
        run.waiting = None;
        run.updated_at = cs.svc.clock.now();
        event(cs, run, kinds::FINISHED, Some(run.node.clone()), 0, 0).await?;
    }
    cs.store.save_run(run).await
}

/// Ends a run now (STOP, kill switch).
pub async fn stop(cs: &CampaignServices, run: &mut Run, why: &str) -> Result<()> {
    event(cs, run, why, None, 0, 0).await?;
    finish(cs, run).await
}

fn send_kind(run: &Run, now: DateTime<Utc>) -> SendKind {
    if run
        .last_inbound_at
        .map(|t| now - t < Duration::hours(24))
        .unwrap_or(false)
    {
        SendKind::Reply
    } else if run.texts_sent == 0
        && matches!(run.trigger, Trigger::InboundCall | Trigger::MissedCall)
    {
        SendKind::TextBack
    } else {
        SendKind::Unprompted
    }
}

/// Sends one flow text. `Ok(false)` means the run should end (opted out, kill switch).
async fn text(cs: &CampaignServices, tenant: &Tenant, run: &mut Run, body: &str) -> Result<bool> {
    let now = cs.svc.clock.now();
    let kind = send_kind(run, now);
    // Agency branding (semi white label — Duet 01MAWPQ4 note 185, kanban t_f35a94f4): the text
    // carries the client's own name with the agency behind it. No agency → the text is unchanged.
    let signed = agency_signed(cs, tenant, body).await;
    let body = signed.as_str();
    if kind == SendKind::Unprompted && cs.store.is_closed(&tenant.id, &run.phone).await? {
        event(
            cs,
            run,
            kinds::SMS_BLOCKED,
            Some("lead closed".into()),
            0,
            0,
        )
        .await?;
        return Ok(true);
    }
    // The gate adds the opt-out line to text-backs and unprompted texts; count it.
    let segs = if matches!(kind, SendKind::TextBack | SendKind::Unprompted)
        && !body.to_uppercase().contains("STOP")
    {
        segments(&format!("{body} Reply STOP to opt out."))
    } else {
        segments(body)
    };
    let cost = cs.costs.cost(Action::SmsSent, segs);
    if !cs
        .meter
        .can_spend(&tenant.id, Action::SmsSent, cost)
        .await?
    {
        event(
            cs,
            run,
            kinds::SMS_BLOCKED,
            Some("out of credits".into()),
            0,
            0,
        )
        .await?;
        return Ok(true);
    }
    match Messenger::new(&cs.svc)
        .send(tenant, &run.phone, body, kind)
        .await
    {
        Ok(Sent::Sent(_)) => {
            run.texts_sent += 1;
            spend(
                cs,
                run,
                Action::SmsSent,
                segs,
                kinds::SMS_SENT,
                Some(kind.as_str().into()),
            )
            .await?;
            Ok(true)
        }
        Ok(Sent::Deferred { until, .. }) => {
            run.texts_sent += 1;
            event(
                cs,
                run,
                kinds::SMS_HELD,
                Some(format!("quiet hours until {}", until.to_rfc3339())),
                0,
                segs,
            )
            .await?;
            Ok(true)
        }
        Err(Error::Blocked(r)) => {
            event(cs, run, kinds::SMS_BLOCKED, Some(r.to_string()), 0, 0).await?;
            Ok(!matches!(
                r,
                BlockReason::OptedOut | BlockReason::KillSwitch
            ))
        }
        Err(e) => Err(e),
    }
}

/// The client's name with the agency behind it (semi white label). The agency's short sender name
/// (or display name) comes from its `respondr_brands` row; a tenant with no agency is untouched,
/// and a text that already names the agency is left alone.
pub(crate) async fn agency_signed(cs: &CampaignServices, tenant: &Tenant, body: &str) -> String {
    let Some(aid) = tenant.agency_id.as_deref() else {
        return body.to_string();
    };
    let Ok(Some(b)) = cs.svc.store.get_brand(aid).await else {
        return body.to_string();
    };
    let agency = if b.sender_name.trim().is_empty() {
        b.display_name
    } else {
        b.sender_name
    };
    let agency = agency.trim();
    if agency.is_empty() || body.to_lowercase().contains(&agency.to_lowercase()) {
        return body.to_string();
    }
    format!("{body}\n{} - via {}", tenant.business_name, agency)
}

async fn staff(cs: &CampaignServices, tenant: &Tenant, run: &Run, msg: &str) -> Result<()> {
    if let Some(owner) = tenant.owner_phone.clone() {
        let body = format!("{msg} Lead: {}.", run.phone);
        if let Err(e) = Messenger::new(&cs.svc)
            .send(tenant, &owner, &body, SendKind::StaffAlert)
            .await
        {
            tracing::warn!(error = %e, "owner alert not sent");
        }
    }
    Ok(())
}

/// Calendar merge fields. `{next_open_date}` and `{next_open_time}` are the first open time on the
/// workspace's CoreSwift calendar, read when the text goes out (the same source the Offer-times
/// step uses). Left unset — so the neutral wording is used — when the calendar is unreachable or
/// not synced, because a time is never promised off an unverified calendar.
async fn fill_calendar_vars(cs: &CampaignServices, tenant: &Tenant, run: &mut Run, text: &str) {
    let needs = placeholders_in(text).into_iter().any(|p| {
        matches!(p.as_str(), "next_open_date" | "next_open_time") && !run.vars.contains_key(&p)
    });
    if !needs {
        return;
    }
    let Ok(slots) = cs.svc.coreswift.open_slots(&tenant.id, 1).await else {
        return;
    };
    let Some(slot) = slots.into_iter().next() else {
        return;
    };
    let tz: chrono_tz::Tz = tenant
        .timezone
        .parse()
        .unwrap_or(chrono_tz::America::New_York);
    let at = slot.starts_at.with_timezone(&tz);
    run.vars
        .insert("next_open_date".into(), at.format("%a, %b %-d").to_string());
    run.vars
        .insert("next_open_time".into(), at.format("%-I:%M %p").to_string());
}

async fn execute(
    cs: &CampaignServices,
    tenant: &Tenant,
    run: &mut Run,
    kind: &NodeKind,
) -> Result<Step> {
    let now = cs.svc.clock.now();
    let r = |t: &str, run: &Run| render(t, &run.vars);
    let cc = run.call_control_id.clone().unwrap_or_default();
    if let Some(f) = kind.needs_feature() {
        if !cs.on(f, &tenant.id).await? {
            // An add-on step whose add-on is off: skip it (first output), never fail the caller.
            event(
                cs,
                run,
                "step_skipped",
                Some(format!("{} needs {}", kind.type_name(), f.as_str())),
                0,
                0,
            )
            .await?;
            return Ok(match kind {
                NodeKind::Receptionist => Step::End,
                NodeKind::OfferTimes { .. } | NodeKind::SendBookingLink { .. } => {
                    // Without booking in the thread, still give the link if there is one.
                    if let Ok(Some(l)) = cs.svc.coreswift.booking_link(&tenant.id, &run.phone).await
                    {
                        if !text(
                            cs,
                            tenant,
                            run,
                            &format!("{}: you can pick a time here: {l}", tenant.business_name),
                        )
                        .await?
                        {
                            return Ok(Step::End);
                        }
                    }
                    Step::Go("next".into())
                }
                other => Step::Go(
                    other
                        .ports()
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "next".into()),
                ),
            });
        }
    }
    Ok(match kind {
        NodeKind::Start => Step::Go("next".into()),
        NodeKind::PlayRecording { text: t, audio_url } => {
            if !run.call_live {
                return Ok(Step::Go("next".into()));
            }
            match audio_url.as_deref().filter(|u| !u.is_empty()) {
                Some(u) => {
                    gate::call_action(&cs.svc, &cc, "playback_start", json!({"audio_url": u}))
                        .await?
                }
                None => gate::say(&cs.svc, &cc, &r(t, run)).await?,
            }
            Step::Wait(waiting_call(), "played")
        }
        NodeKind::Menu {
            prompt,
            digits,
            timeout_secs,
        } => {
            if !run.call_live {
                return Ok(Step::Go("timeout".into()));
            }
            let mut body = crate::telnyx::speak_body(&r(prompt, run));
            body["valid_digits"] = json!(digits.concat());
            body["minimum_digits"] = json!(1);
            body["maximum_digits"] = json!(1);
            body["timeout_millis"] = json!(timeout_secs * 1000);
            gate::call_action(&cs.svc, &cc, "gather_using_speak", body).await?;
            Step::Wait(waiting_call(), "gather")
        }
        NodeKind::CaptureVoicemail { prompt, max_secs } => {
            if !run.call_live {
                return Ok(Step::Go("next".into()));
            }
            run.vars.insert("_vm_max".into(), max_secs.to_string());
            gate::say(&cs.svc, &cc, &r(prompt, run)).await?;
            Step::Wait(waiting_call(), "vm_prompt")
        }
        NodeKind::SendSms { text: t, .. } => {
            fill_calendar_vars(cs, tenant, run, t).await;
            if !text(cs, tenant, run, &r(t, run)).await? {
                return Ok(Step::End);
            }
            Step::Go("next".into())
        }
        NodeKind::WaitForReply { wait_hours, .. } => Step::Wait(
            Waiting {
                kind: WaitKind::Reply,
                until: Some(now + Duration::hours(*wait_hours as i64)),
            },
            "reply",
        ),
        NodeKind::SplitTest { test_key, routes } => {
            let key = format!("{}:{}", run.campaign_id, test_key);
            let w: Vec<u32> = routes.iter().map(|x| x.weight).collect();
            let i = split::bucket(&key, &run.phone, &w);
            let port = routes[i].port.clone();
            if run.split_test_id.is_none() {
                // One test is measured per run: a number-level test wins over one inside the flow.
                run.split_test_id = Some(key);
                run.arm = Some(port.clone());
                event(cs, run, kinds::ENTERED, Some("flow split".into()), 0, 0).await?;
            }
            Step::Go(port)
        }
        NodeKind::Schedule { branches } => {
            let tz: chrono_tz::Tz = tenant
                .timezone
                .parse()
                .unwrap_or(chrono_tz::America::New_York);
            let l = now.with_timezone(&tz);
            let (wd, m) = (
                l.weekday().num_days_from_monday() as u8,
                l.hour() * 60 + l.minute(),
            );
            Step::Go(
                branches
                    .iter()
                    .find(|b| b.window.contains(wd, m))
                    .map(|b| b.port.clone())
                    .unwrap_or_else(|| "otherwise".into()),
            )
        }
        NodeKind::OfferTimes { intro } => {
            fill_calendar_vars(cs, tenant, run, intro).await;
            let offer = crate::booking::offer(&cs.svc, tenant, &run.phone, 3).await;
            let segs = segments(&offer.as_text(intro));
            let cost = cs.costs.cost(Action::SmsSent, segs);
            if !cs
                .meter
                .can_spend(&tenant.id, Action::SmsSent, cost)
                .await?
            {
                event(
                    cs,
                    run,
                    kinds::SMS_BLOCKED,
                    Some("out of credits".into()),
                    0,
                    0,
                )
                .await?;
                return Ok(Step::Go("next".into()));
            }
            match thread_booking::send_offer(&cs.svc, tenant, &run.phone, &offer, &r(intro, run))
                .await
            {
                Ok(Sent::Sent(_)) => {
                    run.texts_sent += 1;
                    spend(
                        cs,
                        run,
                        Action::SmsSent,
                        segs,
                        kinds::SMS_SENT,
                        Some("times".into()),
                    )
                    .await?;
                    event(
                        cs,
                        run,
                        kinds::TIMES_OFFERED,
                        Some(format!("{} times, {:?}", offer.slots.len(), offer.source)),
                        0,
                        offer.slots.len() as u32,
                    )
                    .await?;
                }
                Ok(Sent::Deferred { .. }) => event(cs, run, kinds::SMS_HELD, None, 0, segs).await?,
                Err(Error::Blocked(b)) => {
                    event(cs, run, kinds::SMS_BLOCKED, Some(b.to_string()), 0, 0).await?;
                    if matches!(b, BlockReason::OptedOut | BlockReason::KillSwitch) {
                        return Ok(Step::End);
                    }
                }
                Err(e) => return Err(e),
            }
            Step::Go("next".into())
        }
        NodeKind::SendBookingLink { text: t } => {
            fill_calendar_vars(cs, tenant, run, t).await;
            let link = cs
                .svc
                .coreswift
                .booking_link(&tenant.id, &run.phone)
                .await
                .ok()
                .flatten();
            if let Some(l) = link {
                run.vars.insert("booking_link".into(), l);
            }
            if !text(cs, tenant, run, &r(t, run)).await? {
                return Ok(Step::End);
            }
            Step::Go("next".into())
        }
        NodeKind::OfferCallback { text: t } => {
            fill_calendar_vars(cs, tenant, run, t).await;
            if !t.trim().is_empty() && !text(cs, tenant, run, &r(t, run)).await? {
                return Ok(Step::End);
            }
            let mut detail = "staff asked to call back".to_string();
            if cs.on(Feature::OutboundCaller, &tenant.id).await? {
                match outbound_caller::schedule(
                    &cs.svc,
                    &tenant.id,
                    &run.phone,
                    "asked for a callback by text",
                )
                .await
                {
                    Ok(_) => detail = "automatic callback booked".into(),
                    Err(Error::Blocked(b)) => detail = format!("no automatic callback: {b}"),
                    Err(e) => return Err(e),
                }
            }
            staff(
                cs,
                tenant,
                run,
                &format!(
                    "Call back: a lead in {} asked for a call.",
                    campaign_name(cs, run).await
                ),
            )
            .await?;
            event(cs, run, kinds::CALLBACK_OFFERED, Some(detail), 0, 0).await?;
            Step::Go("next".into())
        }
        NodeKind::NotifyOwner { text: t } => {
            staff(cs, tenant, run, &r(t, run)).await?;
            event(cs, run, kinds::OWNER_NOTIFIED, None, 0, 0).await?;
            Step::Go("next".into())
        }
        NodeKind::OwnerSummary { text: t } => {
            // No text now: the line waits for the owner's daily summary (see `digest`).
            event(cs, run, kinds::OWNER_SUMMARY, Some(r(t, run)), 0, 0).await?;
            Step::Go("next".into())
        }
        NodeKind::CloseLead { reason } => {
            cs.store.close_lead(&tenant.id, &run.phone, now).await?;
            event(cs, run, kinds::CLOSED, Some(reason.clone()), 0, 0).await?;
            Step::Go("next".into())
        }
        NodeKind::Receptionist => {
            if run.call_live {
                run.vars.insert("_handed_off".into(), "receptionist".into());
                receptionist::take_over(&cs.svc, tenant, &cc, &run.phone).await?;
                event(cs, run, kinds::TO_RECEPTIONIST, None, 0, 0).await?;
                charge_call_minutes(cs, run).await?;
                run.call_live = false; // the receptionist owns the call (and its minutes) from here
            }
            Step::End
        }
        NodeKind::Transfer { announce } => {
            if run.call_live {
                match tenant.owner_phone.clone() {
                    Some(owner) => {
                        if !announce.trim().is_empty() {
                            gate::say(&cs.svc, &cc, &r(announce, run)).await?;
                        }
                        run.vars.insert("_handed_off".into(), "transfer".into());
                        gate::call_action(&cs.svc, &cc, "transfer", json!({"to": owner})).await?;
                        spend(cs, run, Action::Transfer, 1, kinds::TRANSFERRED, None).await?;
                    }
                    None => {
                        gate::say(
                            &cs.svc,
                            &cc,
                            "Sorry, no one can take the call right now. We'll text you shortly.",
                        )
                        .await?;
                        gate::call_action(&cs.svc, &cc, "hangup", json!({})).await?;
                    }
                }
            }
            Step::End
        }
        NodeKind::Wait { minutes } => Step::Wait(
            Waiting {
                kind: WaitKind::Timer,
                until: Some(now + Duration::minutes(*minutes as i64)),
            },
            "timer",
        ),
        NodeKind::Hangup => {
            if run.call_live {
                gate::call_action(&cs.svc, &cc, "hangup", json!({})).await?;
                charge_call_minutes(cs, run).await?;
                run.call_live = false;
            }
            Step::Go("next".into())
        }
        NodeKind::End => Step::End,
    })
}

async fn campaign_name(cs: &CampaignServices, run: &Run) -> String {
    cs.store
        .get_campaign(&run.campaign_id)
        .await
        .ok()
        .flatten()
        .map(|c| c.name)
        .unwrap_or_else(|| "a campaign".into())
}

/// Bills the call's minutes once, when the flow is done with the call.
async fn charge_call_minutes(cs: &CampaignServices, run: &mut Run) -> Result<()> {
    if run.vars.contains_key("_minutes_billed") {
        return Ok(());
    }
    if let Some(a) = run.call_answered_at {
        let mins = started_minutes((cs.svc.clock.now() - a).num_seconds());
        run.vars.insert("_minutes_billed".into(), mins.to_string());
        spend(cs, run, Action::CallMinute, mins, kinds::CALL_MINUTES, None).await?;
    }
    Ok(())
}

/// A Telnyx call event for a call a run owns.
pub async fn on_call_event(
    cs: &CampaignServices,
    run: &mut Run,
    event_type: &str,
    p: &Value,
) -> Result<()> {
    // Use gate off: a live run takes no further action on its call's events (Duet 01MAY9WHXG).
    if !cs.svc.cfg.use_enabled {
        return Ok(());
    }
    let tenant = cs.svc.tenant(&run.tenant_id).await?;
    let Some(c) = cs.store.get_campaign(&run.campaign_id).await? else {
        return finish(cs, run).await;
    };
    let awaiting = run.vars.get("_await").cloned().unwrap_or_default();
    let cc = run.call_control_id.clone().unwrap_or_default();
    match (event_type, awaiting.as_str()) {
        ("call.answered", "answered") => {
            run.call_live = true;
            run.call_answered_at = Some(cs.svc.clock.now());
            event(cs, run, kinds::CALL_ANSWERED, None, 0, 0).await?;
            advance(cs, &tenant, &c.flow, run, "next").await
        }
        ("call.speak.ended" | "call.playback.ended", "played") => {
            advance(cs, &tenant, &c.flow, run, "next").await
        }
        ("call.speak.ended", "vm_prompt") => {
            let max = run
                .vars
                .get("_vm_max")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(120);
            gate::call_action(&cs.svc, &cc, "record_start", json!({"format": "mp3", "channels": "single", "play_beep": true, "max_length": max, "timeout_secs": 15})).await?;
            run.vars.insert("_await".into(), "vm_record".into());
            cs.store.save_run(run).await
        }
        ("call.gather.ended", "gather") => {
            let digits = p["digits"].as_str().unwrap_or("").to_string();
            let status = p["status"].as_str().unwrap_or("");
            let Some(node) = c.flow.node(&run.node).cloned() else {
                return finish(cs, run).await;
            };
            let valid =
                matches!(&node.kind, NodeKind::Menu { digits: d, .. } if d.contains(&digits));
            let port = if valid {
                "key"
            } else if digits.is_empty() || status == "call_hangup" {
                "timeout"
            } else {
                "invalid"
            };
            if port == "key" {
                run.vars.insert("menu_key".into(), digits.clone());
                event(cs, run, kinds::MENU_KEY, Some(digits.clone()), 0, 0).await?;
                advance(cs, &tenant, &c.flow, run, &digits).await
            } else {
                event(cs, run, kinds::MENU_TIMEOUT, Some(port.into()), 0, 0).await?;
                advance(cs, &tenant, &c.flow, run, port).await
            }
        }
        ("call.recording.saved", "vm_record") => {
            let url = p["recording_urls"]["mp3"]
                .as_str()
                .or(p["public_recording_urls"]["mp3"].as_str())
                .unwrap_or("")
                .to_string();
            let secs = p["recording_duration_millis"]
                .as_i64()
                .map(|ms| ms / 1000)
                .unwrap_or_else(|| {
                    // call.recording.saved carries no duration: derive it from the two timestamps.
                    let t = |k: &str| {
                        p[k].as_str()
                            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    };
                    match (t("recording_started_at"), t("recording_ended_at")) {
                        (Some(a), Some(b)) => (b - a).num_seconds().max(0),
                        _ => 0,
                    }
                });
            if !url.is_empty() {
                run.vars.insert("voicemail_url".into(), url.clone());
                event(cs, run, kinds::VOICEMAIL, Some(format!("{secs}s")), 0, 0).await?;
                let note = format!("Voicemail from {} ({secs}s): {url}", run.phone);
                if let Err(e) = cs
                    .svc
                    .coreswift
                    .add_note(&tenant.id, &run.phone, &note)
                    .await
                {
                    tracing::warn!(error = %e, "voicemail note not saved to CoreSwift");
                }
            }
            advance(cs, &tenant, &c.flow, run, "next").await
        }
        ("call.hangup", _) => {
            if run.call_live {
                charge_call_minutes(cs, run).await?;
            }
            run.call_live = false;
            match awaiting.as_str() {
                // Telnyx still sends recording.saved after a hang-up; wait two minutes for it.
                "vm_record" => {
                    run.waiting = Some(Waiting {
                        kind: WaitKind::Timer,
                        until: Some(cs.svc.clock.now() + Duration::minutes(2)),
                    });
                    cs.store.save_run(run).await
                }
                "gather" => {
                    event(cs, run, kinds::MENU_TIMEOUT, Some("hung up".into()), 0, 0).await?;
                    advance(cs, &tenant, &c.flow, run, "timeout").await
                }
                "played" | "vm_prompt" | "answered" => {
                    advance(cs, &tenant, &c.flow, run, "next").await
                }
                _ => cs.store.save_run(run).await,
            }
        }
        _ => Ok(()),
    }
}

/// How a text back is routed at a Wait for reply step.
pub fn classify(text: &str, yes: &[String], no: &[String]) -> &'static str {
    let w = keyword(text);
    let first = w.split_whitespace().next().unwrap_or("");
    let hit = |list: &[String]| {
        list.iter()
            .map(|x| keyword(x))
            .any(|x| x == w || (!x.contains(' ') && x == first))
    };
    if hit(no) {
        "no" // checked first, so "no, yes later" is a no
    } else if hit(yes) {
        "yes"
    } else {
        "no_match"
    }
}

/// A text from a person whose run is waiting for a reply. Returns true when the run took it.
pub async fn on_reply(
    cs: &CampaignServices,
    tenant: &Tenant,
    run: &mut Run,
    text: &str,
) -> Result<bool> {
    // Use gate off: an inbound reply takes no step and sends nothing back (Duet 01MAY9WHXG).
    if !cs.svc.cfg.use_enabled {
        return Ok(false);
    }
    if STOP_WORDS.contains(&keyword(text).as_str()) {
        return Ok(false); // handled by consent before this is ever called
    }
    let now = cs.svc.clock.now();
    let first_reply = run.last_inbound_at.is_none()
        || run.trigger == Trigger::InboundText && !run.vars.contains_key("_replied");
    run.last_inbound_at = Some(now);
    spend(
        cs,
        run,
        Action::SmsReceived,
        segments(text),
        kinds::SMS_RECEIVED,
        None,
    )
    .await?;
    if first_reply {
        run.vars.insert("_replied".into(), "1".into());
        event(cs, run, kinds::REPLIED, None, 0, 0).await?;
    }
    let waiting_reply = run
        .waiting
        .as_ref()
        .map(|w| w.kind == WaitKind::Reply)
        .unwrap_or(false);
    if !waiting_reply {
        cs.store.save_run(run).await?;
        return Ok(false);
    }
    let Some(c) = cs.store.get_campaign(&run.campaign_id).await? else {
        return Ok(false);
    };
    let Some(NodeKind::WaitForReply {
        yes_words,
        no_words,
        ..
    }) = c.flow.node(&run.node).map(|n| n.kind.clone())
    else {
        return Ok(false);
    };
    let port = classify(text, &yes_words, &no_words);
    let k = match port {
        "yes" => kinds::YES,
        "no" => kinds::NO,
        _ => kinds::NO_MATCH,
    };
    event(cs, run, k, Some(text.chars().take(160).collect()), 0, 0).await?;
    if cs.store.is_closed(&tenant.id, &run.phone).await? {
        cs.store.reopen_lead(&tenant.id, &run.phone).await?;
    }
    advance(cs, tenant, &c.flow, run, port).await?;
    Ok(true)
}

/// Timers and reply waits that ran out. Call from the host's scheduler (or [`spawn`]).
pub async fn tick(cs: &CampaignServices) -> Result<usize> {
    // Use gate off: timers and reply waits do not move and nothing is dispatched (Duet 01MAY9WHXG).
    if !cs.svc.cfg.use_enabled {
        return Ok(0);
    }
    // Monthly template drops: any queued drop whose release date has arrived goes out once.
    if let Err(e) = super::drops::deliver_due(cs).await {
        tracing::warn!(error = %e, "template drop delivery failed");
    }
    let now = cs.svc.clock.now();
    let mut n = 0;
    for mut run in cs.store.due_runs(now, 100).await? {
        let Some(tenant) = cs.svc.store.get_tenant(&run.tenant_id).await? else {
            continue;
        };
        let Some(c) = cs.store.get_campaign(&run.campaign_id).await? else {
            finish(cs, &mut run).await?;
            continue;
        };
        let port = match run.waiting.as_ref().map(|w| w.kind) {
            Some(WaitKind::Reply) => {
                event(cs, &run, kinds::NO_REPLY, None, 0, 0).await?;
                "timeout"
            }
            _ => "next",
        };
        advance(cs, &tenant, &c.flow, &mut run, port).await?;
        n += 1;
    }
    Ok(n)
}

/// Runs [`tick`] every 30 seconds.
pub fn spawn(cs: CampaignServices) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if let Err(e) = tick(&cs).await {
                tracing::warn!(error = %e, "campaign tick failed");
            }
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        }
    })
}
