//! Turns Telnyx webhooks into conversation steps, and steps into Telnyx commands.

use crate::machine::{Action, Call, Input, Script, Timing};
use crate::policy::{self, PreDecision, Signals};
use crate::ports::{CallControl, Host, Lead, Model};
use crate::store::{Inserted, Legs, NewCall, Settings, Stepped, Store};
use crate::{copy, phone};
use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use chrono::Utc;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;
use uuid::Uuid;

/// What the host's webhook handler should do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Not ours. Carry on exactly as before Spam Shield existed.
    PassThrough,
    /// Ours. Answer 200 and do nothing else (above all: no second text-back).
    Handled,
    /// Ours, but the database is unavailable. Answer 503 so Telnyx sends it again.
    RetryLater,
}

pub struct Config {
    pub timing: Timing,
    /// Body of Telnyx `transcription_start`.
    pub transcription: Value,
    /// Time allowed for lookups before answering. Telnyx wants the webhook answered within 2 s.
    pub lookup_budget: Duration,
    pub first_command_budget: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            timing: Timing::default(),
            transcription: json!({
                "transcription_engine": "Deepgram",
                "transcription_tracks": "inbound",
                "transcription_engine_config": {
                    "transcription_engine": "Deepgram",
                    "transcription_model": "deepgram/nova-3",
                    "language": "en",
                    "interim_results": false
                }
            }),
            lookup_budget: Duration::from_millis(700),
            first_command_budget: Duration::from_millis(1_000),
        }
    }
}

pub struct Engine {
    pub store: Store,
    host: Arc<dyn Host>,
    phone: Arc<dyn CallControl>,
    model: Option<Arc<dyn Model>>,
    cfg: Config,
}

/// Which leg a webhook is about. Travels through Telnyx as `client_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leg {
    Caller,
    Owner,
}

fn tag(call: Uuid, leg: Leg) -> String {
    B64.encode(format!(
        "ss1:{call}:{}",
        if leg == Leg::Caller { 'c' } else { 'o' }
    ))
}

fn untag(state: &str) -> Option<(Uuid, Leg)> {
    let raw = String::from_utf8(B64.decode(state).ok()?).ok()?;
    let (id, leg) = raw.strip_prefix("ss1:")?.rsplit_once(':')?;
    let leg = match leg {
        "c" => Leg::Caller,
        "o" => Leg::Owner,
        _ => return None,
    };
    Some((id.parse().ok()?, leg))
}

fn text<'a>(p: &'a Value, key: &str) -> Option<&'a str> {
    p[key].as_str().filter(|s| !s.is_empty())
}

enum Plan {
    /// Off, known caller, observing, or over the cap: the host handles the call.
    NotOurs,
    AlreadyRunning,
    Start {
        tenant: String,
        id: Uuid,
        leg: String,
        action: &'static str,
        body: Value,
    },
}

impl Engine {
    pub fn new(
        store: Store,
        host: Arc<dyn Host>,
        phone: Arc<dyn CallControl>,
        model: Option<Arc<dyn Model>>,
        cfg: Config,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            host,
            phone,
            model,
            cfg,
        })
    }

    /// Entry point. Call it with the webhook body AFTER the host verified Telnyx's signature
    /// and BEFORE the host's own voice handling.
    pub async fn on_webhook(self: &Arc<Self>, body: &Value) -> Verdict {
        let data = &body["data"];
        let payload = &data["payload"];
        let Some(event) = text(data, "event_type") else {
            return Verdict::PassThrough;
        };
        if !event.starts_with("call.") {
            return Verdict::PassThrough;
        }
        if let Some((id, leg)) = text(payload, "client_state").and_then(untag) {
            return self
                .on_our_event(id, leg, event, text(data, "id"), payload)
                .await;
        }
        if !self.host.shield_enabled() {
            return Verdict::PassThrough;
        }
        if event == "call.initiated" && text(payload, "direction") == Some("incoming") {
            return self.on_inbound(payload).await;
        }
        // A refused call's hangup carries no tag. The host must not mistake it for a missed call.
        match text(payload, "call_control_id") {
            Some(leg) if event == "call.hangup" && self.was_refused(leg).await => Verdict::Handled,
            _ => Verdict::PassThrough,
        }
    }

    async fn was_refused(&self, leg: &str) -> bool {
        match timeout(self.cfg.lookup_budget, self.store.refused(leg)).await {
            Ok(Ok(yes)) => yes,
            _ => false,
        }
    }

    // ---- a new call --------------------------------------------------------

    async fn on_inbound(self: &Arc<Self>, p: &Value) -> Verdict {
        let plan = match timeout(self.cfg.lookup_budget, self.plan(p)).await {
            Ok(Ok(plan)) => plan,
            Ok(Err(e)) => {
                tracing::warn!(error = %e, "spam shield lookup failed; passing the call through");
                return Verdict::PassThrough;
            }
            Err(_) => {
                tracing::warn!("spam shield lookup too slow; passing the call through");
                return Verdict::PassThrough;
            }
        };
        let (tenant, id, leg, action, body) = match plan {
            Plan::NotOurs => return Verdict::PassThrough,
            Plan::AlreadyRunning => return Verdict::Handled,
            Plan::Start {
                tenant,
                id,
                leg,
                action,
                body,
            } => (tenant, id, leg, action, body),
        };
        // Wait for Telnyx to accept the first command. If it does not, nothing has happened to
        // the call yet and today's behaviour can still take over.
        match timeout(
            self.cfg.first_command_budget,
            self.phone.command(&leg, action, body),
        )
        .await
        {
            Ok(Ok(())) => {
                self.arm(tenant, id, self.cfg.timing.answer);
                Verdict::Handled
            }
            other => {
                let why = match other {
                    Ok(Err(e)) => e.to_string(),
                    _ => "timed out".into(),
                };
                tracing::warn!(call = %id, action, why, "first command failed; passing the call through");
                if let Err(e) = self.store.release(&tenant, id).await {
                    tracing::error!(call = %id, error = %e, "could not release call");
                }
                Verdict::PassThrough
            }
        }
    }

    async fn plan(&self, p: &Value) -> Result<Plan> {
        let leg = text(p, "call_control_id").context("no call_control_id")?;
        let session = text(p, "call_session_id").context("no call_session_id")?;
        let connection_id = text(p, "connection_id").context("no connection_id")?;
        let Some(business) = text(p, "to").and_then(phone::e164) else {
            return Ok(Plan::NotOurs);
        };
        let Some(line) = self.host.line_for(&business).await? else {
            return Ok(Plan::NotOurs);
        };
        let set = self.store.settings(&line.tenant_id).await?;
        let live = match set.mode.as_str() {
            "live" => true,
            "observe" => false,
            _ => return Ok(Plan::NotOurs),
        };
        if !set.operator_released || line.forward_number.is_none() {
            return Ok(Plan::NotOurs);
        }
        if live && !self.host.not_wired().is_empty() {
            tracing::error!(missing = ?self.host.not_wired(), "spam shield is not fully wired; refusing to go live");
            return Ok(Plan::NotOurs);
        }

        let caller = text(p, "from").and_then(phone::e164);
        let (signals, month_seconds) = self
            .signals(p, &line.tenant_id, &business, caller.clone(), &set)
            .await?;
        let pre = policy::decide(&signals, set.strictness());
        let over_cap = month_seconds >= i64::from(set.monthly_minute_cap) * 60;

        // Refusing costs no minutes, so it still works after the cap.
        let recorded_only = match pre.decision {
            PreDecision::RingThrough => Some("known_passed"),
            _ if !live => Some("observed"),
            PreDecision::Reject => None,
            _ if over_cap => Some("cap_reached"),
            _ => None,
        };
        let refuse = recorded_only.is_none() && pre.decision == PreDecision::Reject;
        let id = Uuid::new_v4();
        let machine = (recorded_only.is_none() && !refuse).then(|| {
            Call::new(
                script(&line.business_name, &set, self.model.is_some()),
                pre.decision == PreDecision::ScreenHard,
                pre.risk < 20 && pre.decision == PreDecision::Screen,
                caller.clone(),
                Utc::now(),
                &self.cfg.timing,
            )
        });
        let new = self
            .store
            .insert_call(&NewCall {
                id,
                line: &line,
                session,
                caller_leg: leg,
                connection_id,
                caller: caller.as_deref(),
                attestation: signals.attestation.clone().map(|a| {
                    if a == "A" && signals.attestation_valid == Some(true) {
                        "A+".into()
                    } else {
                        a
                    }
                }),
                pre: &pre,
                machine: machine.as_ref(),
                outcome: if refuse {
                    Some("refused")
                } else {
                    recorded_only
                },
            })
            .await?;
        let first = if recorded_only.is_some() {
            None
        } else if refuse {
            Some(("reject", json!({ "cause": "CALL_REJECTED" })))
        } else {
            Some(("answer", json!({ "client_state": tag(id, Leg::Caller) })))
        };
        // A resent webhook must neither start a second conversation nor reach the host's
        // handler while the first copy is being answered.
        if let (Inserted::Duplicate { released }, true) = (new, first.is_some()) {
            return Ok(if released {
                Plan::NotOurs
            } else {
                Plan::AlreadyRunning
            });
        }
        Ok(match first {
            Some((action, body)) => Plan::Start {
                tenant: line.tenant_id,
                id,
                leg: leg.to_owned(),
                action,
                body,
            },
            None => Plan::NotOurs,
        })
    }

    async fn signals(
        &self,
        p: &Value,
        tenant: &str,
        business: &str,
        caller: Option<String>,
        set: &Settings,
    ) -> Result<(Signals, i64)> {
        let history = self
            .store
            .caller_history(tenant, caller.as_deref(), &set.timezone)
            .await?;
        // CoreSwift being slow must not cost us the call: unknown just means "ask who it is".
        let contact = match caller.as_deref() {
            Some(n) if !history.allowed => {
                match timeout(self.cfg.lookup_budget / 2, self.host.is_contact(tenant, n)).await {
                    Ok(Ok(yes)) => yes,
                    Ok(Err(e)) => {
                        tracing::warn!(error = %e, "contact lookup failed; treating caller as unknown");
                        false
                    }
                    Err(_) => {
                        tracing::warn!("contact lookup too slow; treating caller as unknown");
                        false
                    }
                }
            }
            _ => false,
        };
        // Telnyx's docs show this field both as a string and as an object.
        let carrier_flagged = match &p["call_screening_result"] {
            Value::Null => false,
            v => v.to_string().to_lowercase().contains("spam"),
        };
        let attestation = text(p, "shaken_stir_attestation")
            .map(|a| a.trim().to_uppercase())
            .filter(|a| matches!(a.as_str(), "A" | "B" | "C"));
        let signals = Signals {
            caller,
            business: business.to_owned(),
            carrier_flagged,
            attestation,
            attestation_valid: p["shaken_stir_validated"].as_bool(),
            known: history.allowed || contact,
            owner_blocked: history.blocked,
            on_known_spam_list: history.on_known_spam_list,
            calls_last_24h: history.calls_last_24h,
        };
        Ok((signals, history.month_seconds))
    }

    // ---- a call we are handling --------------------------------------------

    async fn on_our_event(
        self: &Arc<Self>,
        id: Uuid,
        leg: Leg,
        event: &str,
        event_id: Option<&str>,
        p: &Value,
    ) -> Verdict {
        let tenant = match self.store.owner_of(id).await {
            Ok(Some((_, true))) => return Verdict::PassThrough, // released back to the host
            Ok(Some((tenant, false))) => tenant,
            Ok(None) => return Verdict::Handled, // our tag, call purged: nobody else's business
            Err(e) => {
                tracing::error!(call = %id, error = %e, "spam shield database error");
                return Verdict::RetryLater;
            }
        };
        let input = match (event, leg) {
            ("call.answered", Leg::Caller) => Input::CallerAnswered,
            ("call.answered", Leg::Owner) => {
                Input::OwnerAnswered(text(p, "call_control_id").unwrap_or_default().into())
            }
            ("call.hangup", Leg::Caller) => Input::CallerHungUp,
            ("call.hangup", Leg::Owner) => Input::OwnerHungUp,
            ("call.bridged", _) => Input::Bridged,
            ("call.speak.ended", Leg::Caller) => Input::SpeakEnded,
            ("call.dtmf.received", Leg::Caller) => {
                Input::CallerPressed(text(p, "digit").unwrap_or_default().into())
            }
            ("call.gather.ended", Leg::Owner) => {
                Input::OwnerPressed(text(p, "digits").unwrap_or_default().into())
            }
            ("call.transcription", Leg::Caller) => {
                let t = &p["transcription_data"];
                if t["is_final"].as_bool() == Some(false) {
                    return Verdict::Handled;
                }
                Input::Heard(text(t, "transcript").unwrap_or_default().into())
            }
            _ => return Verdict::Handled,
        };
        match self.feed(&tenant, id, event_id, input).await {
            Ok(_) => Verdict::Handled,
            Err(e) => {
                tracing::error!(call = %id, error = %e, "spam shield step failed");
                Verdict::RetryLater
            }
        }
    }

    /// Run one step and start its actions in the background. False = the call is over.
    async fn feed(
        self: &Arc<Self>,
        tenant: &str,
        id: Uuid,
        event_id: Option<&str>,
        input: Input,
    ) -> Result<bool> {
        let timing = &self.cfg.timing;
        let is_timeout = input == Input::Timeout;
        let stepped = self
            .store
            .step(tenant, id, event_id, |call| {
                let now = Utc::now();
                // A timer that was set for an earlier moment of the call is stale.
                if is_timeout && call.deadline.is_none_or(|d| d > now) {
                    return None;
                }
                Some(call.step(input, now, timing))
            })
            .await?;
        let Some(s) = stepped else {
            return Ok(false);
        };
        if let Some(d) = s.call.deadline {
            self.arm(
                tenant.to_owned(),
                id,
                (d - Utc::now()).max(chrono::Duration::zero()),
            );
        }
        tokio::spawn(self.clone().run_actions(s));
        Ok(true)
    }

    /// In-process timer. The sweeper in `run_background` covers restarts.
    fn arm(self: &Arc<Self>, tenant: String, id: Uuid, wait: chrono::Duration) {
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(wait.to_std().unwrap_or_default() + Duration::from_millis(20)).await;
            me.expire(&tenant, id).await;
        });
    }

    fn expire<'a>(self: &'a Arc<Self>, tenant: &'a str, id: Uuid) -> futures_box::Boxed<'a> {
        Box::pin(async move {
            if let Err(e) = self.feed(tenant, id, None, Input::Timeout).await {
                tracing::error!(call = %id, error = %e, "timer step failed; the sweeper will retry");
            }
        })
    }

    fn run_actions(self: Arc<Self>, s: Stepped) -> futures_box::Boxed<'static> {
        Box::pin(async move {
            let (id, tenant) = (s.legs.id, s.legs.tenant_id.clone());
            let voice = match self.store.settings(&tenant).await {
                Ok(set) => set.voice,
                Err(_) => Settings::default().voice,
            };
            for action in &s.step.actions {
                let name = action.name();
                match self.run_action(action, &s.legs, &s.call, &voice).await {
                    Ok(None) => {}
                    Ok(Some(input)) => {
                        let new_leg = match &input {
                            Input::OwnerLegCreated(l) => Some(l.clone()),
                            _ => None,
                        };
                        let alive = self.feed(&tenant, id, None, input).await.unwrap_or(false);
                        if let (false, Some(leg)) = (alive, new_leg) {
                            // The caller hung up while we were dialling: stop the owner's phone.
                            let _ = self.phone.command(&leg, "hangup", json!({})).await;
                        }
                    }
                    Err(e) => {
                        tracing::warn!(call = %id, action = name, error = %e, "command failed");
                        if s.step.finish.is_none() {
                            let _ = self
                                .feed(&tenant, id, None, Input::CommandFailed(name))
                                .await;
                            if name != "speak"
                                && name != "alert_owner"
                                && !name.starts_with("hangup")
                            {
                                break;
                            }
                        }
                    }
                }
            }
            if s.step.finish.is_some() {
                if s.call.owner_said_spam {
                    if let Err(e) = self.store.feedback(&tenant, id, true).await {
                        tracing::error!(call = %id, error = %e, "could not save the owner's spam key press");
                    }
                }
                self.follow_up(&tenant, id).await;
            }
        })
    }

    async fn run_action(
        &self,
        a: &Action,
        legs: &Legs,
        call: &Call,
        voice: &str,
    ) -> Result<Option<Input>> {
        let caller = legs.caller_leg.as_str();
        let state = tag(legs.id, Leg::Caller);
        match a {
            Action::StartTranscription => {
                let mut body = self.cfg.transcription.clone();
                body["client_state"] = json!(state);
                self.phone
                    .command(caller, "transcription_start", body)
                    .await?;
            }
            Action::StopTranscription => {
                self.phone
                    .command(
                        caller,
                        "transcription_stop",
                        json!({ "client_state": state }),
                    )
                    .await?;
            }
            Action::Speak(line) => {
                let body = json!({ "payload": line, "voice": voice, "client_state": state });
                self.phone.command(caller, "speak", body).await?;
            }
            Action::SpeakNow(line) => {
                let body = json!({ "payload": line, "voice": voice, "client_state": state, "stop": "all" });
                self.phone.command(caller, "speak", body).await?;
            }
            Action::HangupCaller => self.phone.command(caller, "hangup", json!({})).await?,
            Action::HangupOwner => {
                if let Some(leg) = &call.owner_leg {
                    self.phone.command(leg, "hangup", json!({})).await?;
                }
            }
            Action::DialOwner => {
                let leg = self
                    .phone
                    .dial(json!({
                        "connection_id": legs.connection_id,
                        "to": legs.forward_number,
                        "from": legs.business_number,
                        "link_to": caller,
                        "timeout_secs": call.script.owner_ring_secs,
                        "client_state": tag(legs.id, Leg::Owner),
                    }))
                    .await?;
                return Ok(Some(Input::OwnerLegCreated(leg)));
            }
            Action::Whisper(line) => {
                let leg = call
                    .owner_leg
                    .as_deref()
                    .context("owner leg not known yet")?;
                self.phone
                    .command(
                        leg,
                        "gather_using_speak",
                        json!({
                            "payload": line,
                            "voice": voice,
                            "minimum_digits": 1,
                            "maximum_digits": 1,
                            "valid_digits": "123",
                            "maximum_tries": 1,
                            "timeout_millis": 7000,
                            "client_state": tag(legs.id, Leg::Owner),
                        }),
                    )
                    .await?;
            }
            Action::Bridge => {
                let leg = call
                    .owner_leg
                    .as_deref()
                    .context("owner leg not known yet")?;
                self.phone
                    .command(caller, "bridge", json!({ "call_control_id": leg }))
                    .await?;
            }
            Action::TransferToOwner => {
                self.phone
                    .command(
                        caller,
                        "transfer",
                        json!({
                            "to": legs.forward_number,
                            "from": legs.business_number,
                            "timeout_secs": call.script.owner_ring_secs,
                            "client_state": state,
                            "target_leg_client_state": tag(legs.id, Leg::Owner),
                        }),
                    )
                    .await?;
            }
            Action::AskModel(words) => {
                let opinion = match &self.model {
                    Some(m) => m
                        .judge(&legs.business_name, words)
                        .await
                        .inspect_err(
                            |e| tracing::warn!(call = %legs.id, error = %e, "model unavailable"),
                        )
                        .ok(),
                    None => None,
                };
                return Ok(Some(Input::Model(opinion)));
            }
            Action::AlertOwner(body) => {
                self.host
                    .text_owner(Uuid::new_v4(), &legs.line(), body)
                    .await?
            }
        }
        Ok(None)
    }

    // ---- after the call ----------------------------------------------------

    async fn follow_up(&self, tenant: &str, id: Uuid) {
        let f = match self.store.claim_followup(tenant, id).await {
            Ok(Some(f)) => f,
            Ok(None) => return,
            Err(e) => {
                tracing::error!(call = %id, error = %e, "follow-up not claimed; the sweeper will retry");
                return;
            }
        };
        let line = f.legs.line();
        let due = |s: &str| s == "pending" || s == "failed";
        if due(&f.text_back) {
            let r = match &f.legs.caller_number {
                Some(to) => self.host.send_text_back(id, &line, to).await,
                None => Ok(()),
            };
            self.record(tenant, id, "text_back", r).await;
        }
        if due(&f.lead) {
            let lead = Lead {
                call_id: id,
                tenant_id: tenant.to_owned(),
                phone: f.legs.caller_number.clone(),
                name: f.caller_name.clone(),
                reason: f.reason.clone(),
                emergency: f.emergency,
                arrival_channel: "spam_shield",
                arrival_detail: f.outcome.clone().unwrap_or_default(),
            };
            let r = self.host.save_lead(lead).await;
            self.record(tenant, id, "lead", r).await;
        }
        if due(&f.notify) {
            let note = copy::owner_note(
                f.caller_name.as_deref(),
                f.legs.caller_number.as_deref(),
                f.reason.as_deref(),
                f.emergency,
            );
            let r = self.host.text_owner(id, &line, &note).await;
            self.record(tenant, id, "notify", r).await;
        }
    }

    async fn record(&self, tenant: &str, id: Uuid, what: &str, r: Result<()>) {
        if let Err(e) = &r {
            tracing::warn!(call = %id, what, error = %e, "follow-up failed; will retry");
        }
        if let Err(e) = self
            .store
            .followup_result(tenant, id, what, r.is_ok())
            .await
        {
            tracing::error!(call = %id, what, error = %e, "follow-up result not saved");
        }
    }

    /// Spawn once at boot. Does nothing visible while no tenant is live.
    pub async fn run_background(self: Arc<Self>) {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut n: u64 = 0;
        loop {
            tick.tick().await;
            match self.store.overdue().await {
                Ok(v) => {
                    for (id, tenant) in v {
                        self.expire(&tenant, id).await;
                    }
                }
                Err(e) => tracing::error!(error = %e, "spam shield sweep failed"),
            }
            if n % 15 == 0 {
                for (id, tenant) in self.store.stuck_followups().await.unwrap_or_default() {
                    self.follow_up(&tenant, id).await;
                }
            }
            if n % 1800 == 0 {
                if let Err(e) = self.store.purge().await {
                    tracing::error!(error = %e, "spam shield purge failed");
                }
            }
            n += 1;
        }
    }
}

mod futures_box {
    use std::{future::Future, pin::Pin};
    pub type Boxed<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

fn script(business: &str, s: &Settings, has_model: bool) -> Script {
    Script {
        business: business.to_owned(),
        greeting: s.greeting.clone(),
        strictness: s.strictness(),
        emergency_words: s.emergency_words.clone(),
        trusted_words: s.trusted_words.clone(),
        owner_ring_secs: i64::from(s.owner_ring_secs),
        has_model,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_round_trip_and_reject_strangers() {
        let id = Uuid::new_v4();
        assert_eq!(untag(&tag(id, Leg::Owner)), Some((id, Leg::Owner)));
        assert_eq!(untag(&B64.encode("respondr:campaign:1")), None);
        assert_eq!(untag("not base64!"), None);
    }
}
