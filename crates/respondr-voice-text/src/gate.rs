//! The one place texts and calls leave from. Every module sends through [`Messenger`] or
//! [`Dialer`]; both run [`Gate::check`] first and refuse or hold the message when a rule says so.
//!
//! Rules, in order:
//! 1. Client kill switch on: nothing goes out for that client (staff alerts still go, from the alert number).
//! 2. Opted out (STOP), for that channel, anywhere in the client's account: refused.
//! 3. Texts: the client's 10DLC campaign must be approved.
//! 4. Consent: unprompted texts and every outbound call need a granted consent record. Florida
//!    numbers need written consent (not "verbal") for unprompted texts and calls.
//!    The missed-call text-back needs one only when `text_back_requires_consent` is on.
//! 5. Quiet hours (unprompted only): 8am to 9pm in the lead's time; outside that it's held to 8am.
//! 6. Daily limit (unprompted only): at most 3 texts and 3 calls to one person in 24 hours.

use crate::config::Feature;
use crate::services::Services;
use crate::telnyx::DialOptions;
use crate::types::*;
use crate::{Error, Result};
use chrono::{DateTime, Duration, NaiveTime, TimeZone, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockReason {
    KillSwitch,
    OptedOut,
    NotRegistered,
    NoConsent,
    WrittenConsentNeeded,
    DailyLimit,
    NoSendingNumber,
    BadNumber,
}

impl std::fmt::Display for BlockReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            BlockReason::KillSwitch => "the client's kill switch is on",
            BlockReason::OptedOut => "this person opted out",
            BlockReason::NotRegistered => "the client's 10DLC campaign isn't approved",
            BlockReason::NoConsent => "no consent on record",
            BlockReason::WrittenConsentNeeded => "Florida number needs written consent",
            BlockReason::DailyLimit => "daily limit reached for this person",
            BlockReason::NoSendingNumber => "the client has no sending number",
            BlockReason::BadNumber => "not a valid phone number",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    /// Hold until this time (quiet hours), then check again.
    Defer(DateTime<Utc>),
    Block(BlockReason),
}

/// Which rules to apply. New modules always use [`Rules::all`]; the existing Respondr text-back
/// uses [`legacy_rules`], which only applies the compliance features switched on for that client.
#[derive(Debug, Clone, Copy)]
pub struct Rules {
    pub kill_switch: bool,
    pub tendlc: bool,
    pub consent: bool,
    pub quiet_hours: bool,
}

impl Rules {
    pub fn all() -> Self {
        Rules {
            kill_switch: true,
            tendlc: true,
            consent: true,
            quiet_hours: true,
        }
    }
}

pub struct Gate;

impl Gate {
    pub async fn check(
        svc: &Services,
        tenant: &Tenant,
        phone: &str,
        ch: Channel,
        kind: SendKind,
        rules: Rules,
    ) -> Result<Decision> {
        let now = svc.clock.now();
        if crate::phone::normalize(phone).as_deref() != Some(phone) {
            return Ok(Decision::Block(BlockReason::BadNumber));
        }
        if kind == SendKind::StaffAlert {
            return Ok(Decision::Allow);
        }
        if rules.kill_switch {
            if let Some(k) = svc.store.get_kill(&tenant.id).await? {
                if k.on {
                    return Ok(Decision::Block(BlockReason::KillSwitch));
                }
            }
        }
        if svc.store.is_suppressed(&tenant.id, phone, ch).await? {
            return Ok(Decision::Block(BlockReason::OptedOut));
        }
        if rules.tendlc && ch == Channel::Sms {
            let approved = svc
                .store
                .get_registration(&tenant.id)
                .await?
                .map(|r| r.status == TendlcStatus::Approved)
                .unwrap_or(false);
            if !approved {
                return Ok(Decision::Block(BlockReason::NotRegistered));
            }
        }
        let needs_consent = match (ch, kind) {
            (Channel::Voice, _) => true,
            (Channel::Sms, SendKind::Unprompted) => true,
            (Channel::Sms, SendKind::TextBack) => svc.cfg.text_back_requires_consent,
            _ => false,
        };
        if rules.consent && needs_consent {
            match svc.store.latest_consent(&tenant.id, phone, ch).await? {
                Some(c) if c.status == ConsentStatus::Granted => {
                    let florida = crate::phone::us_state_for(phone) == Some("FL");
                    if florida
                        && (kind.is_unprompted() || ch == Channel::Voice)
                        && c.source.to_lowercase().starts_with("verbal")
                    {
                        return Ok(Decision::Block(BlockReason::WrittenConsentNeeded));
                    }
                }
                _ => return Ok(Decision::Block(BlockReason::NoConsent)),
            }
        }
        if rules.quiet_hours && (kind.is_unprompted() || ch == Channel::Voice) {
            let limit = match ch {
                Channel::Sms => svc.cfg.max_unprompted_texts_per_day,
                Channel::Voice => svc.cfg.max_unprompted_calls_per_day,
            };
            if svc
                .store
                .count_unprompted(&tenant.id, phone, ch, now - Duration::hours(24))
                .await?
                >= limit
            {
                return Ok(Decision::Block(BlockReason::DailyLimit));
            }
            let tz = lead_tz(tenant, phone);
            if let Some(open_at) =
                next_open(now, tz, svc.cfg.quiet_start_hour, svc.cfg.quiet_end_hour)
            {
                return Ok(Decision::Defer(open_at));
            }
        }
        Ok(Decision::Allow)
    }
}

/// The lead's zone from the area code, else the client's zone, else Eastern.
pub fn lead_tz(tenant: &Tenant, phone: &str) -> chrono_tz::Tz {
    crate::phone::tz_for(phone)
        .or_else(|| tenant.timezone.parse().ok())
        .unwrap_or(chrono_tz::America::New_York)
}

/// `None` when `now` is inside the window; otherwise when the window next opens.
pub fn next_open(
    now: DateTime<Utc>,
    tz: chrono_tz::Tz,
    start: u32,
    end: u32,
) -> Option<DateTime<Utc>> {
    let local = now.with_timezone(&tz);
    let h = local.hour();
    if h >= start && h < end {
        return None;
    }
    let day = if h >= end {
        local.date_naive() + Duration::days(1)
    } else {
        local.date_naive()
    };
    let at = day.and_time(NaiveTime::from_hms_opt(start, 0, 0)?);
    tz.from_local_datetime(&at)
        .earliest()
        .map(|d| d.with_timezone(&Utc))
}

/// The rules switched on for the existing Respondr text-back path.
pub async fn legacy_rules(svc: &Services, tenant_id: &str) -> Result<Rules> {
    Ok(Rules {
        kill_switch: svc.on(Feature::KillSwitch, tenant_id).await?,
        tendlc: svc.on(Feature::TendlcGate, tenant_id).await?,
        consent: svc.on(Feature::ConsentRecords, tenant_id).await?,
        quiet_hours: svc.on(Feature::QuietHours, tenant_id).await?,
    })
}

/// Call this from Respondr's existing text-back before it sends. Returns the decision under the
/// compliance features switched on for this client (all off = always Allow, i.e. today's behavior).
pub async fn legacy_guard(
    svc: &Services,
    tenant_id: &str,
    phone: &str,
    kind: SendKind,
) -> Result<Decision> {
    let tenant = svc.tenant(tenant_id).await?;
    let rules = legacy_rules(svc, tenant_id).await?;
    if !(rules.kill_switch || rules.tendlc || rules.consent || rules.quiet_hours) {
        return Ok(Decision::Allow);
    }
    Gate::check(svc, &tenant, phone, Channel::Sms, kind, rules).await
}

#[derive(Debug, Clone, PartialEq)]
pub enum Sent {
    Sent(String),
    Deferred {
        job_id: String,
        until: DateTime<Utc>,
    },
}

/// Sends texts after the gate allows them.
pub struct Messenger<'a> {
    pub svc: &'a Services,
}

impl<'a> Messenger<'a> {
    pub fn new(svc: &'a Services) -> Self {
        Self { svc }
    }

    pub async fn send(
        &self,
        tenant: &Tenant,
        to: &str,
        text: &str,
        kind: SendKind,
    ) -> Result<Sent> {
        let to = crate::phone::normalize(to).ok_or(Error::Blocked(BlockReason::BadNumber))?;
        match Gate::check(self.svc, tenant, &to, Channel::Sms, kind, Rules::all()).await? {
            Decision::Block(r) => {
                tracing::info!(tenant = %tenant.id, reason = %r, "text not sent");
                Err(Error::Blocked(r))
            }
            Decision::Defer(until) => {
                let job = DeferredJob {
                    id: uuid::Uuid::new_v4().to_string(),
                    tenant_id: tenant.id.clone(),
                    phone: to.clone(),
                    job: "sms".into(),
                    payload: json!({"text": text, "kind": kind.as_str()}),
                    run_at: until,
                    attempts: 0,
                    done: false,
                };
                self.svc.store.add_job(&job).await?;
                Ok(Sent::Deferred {
                    job_id: job.id,
                    until,
                })
            }
            Decision::Allow => self.send_now(tenant, &to, text, kind).await,
        }
    }

    async fn send_now(
        &self,
        tenant: &Tenant,
        to: &str,
        text: &str,
        kind: SendKind,
    ) -> Result<Sent> {
        let from = if kind == SendKind::StaffAlert {
            self.svc
                .cfg
                .alert_from_number
                .clone()
                .or(tenant.sending_number.clone())
        } else {
            tenant.sending_number.clone()
        }
        .ok_or(Error::Blocked(BlockReason::NoSendingNumber))?;
        let mut body = text.trim().to_string();
        if matches!(kind, SendKind::TextBack | SendKind::Unprompted)
            && !body.to_uppercase().contains("STOP")
        {
            body.push_str(" Reply STOP to opt out.");
        }
        let profile = if kind == SendKind::StaffAlert {
            None
        } else {
            tenant.messaging_profile_id.as_deref()
        };
        let id = self
            .svc
            .telnyx
            .send_message(&from, to, &body, profile)
            .await?;
        let now = self.svc.clock.now();
        self.svc
            .store
            .log_outbound(&OutboundLog {
                tenant_id: tenant.id.clone(),
                phone: to.to_string(),
                channel: Channel::Sms,
                kind,
                at: now,
                body,
            })
            .await?;
        if kind == SendKind::TextBack {
            self.svc.store.mark_texted(&tenant.id, to, now).await?;
        }
        Ok(Sent::Sent(id))
    }
}

/// Places calls after the gate allows them.
pub struct Dialer<'a> {
    pub svc: &'a Services,
}

impl<'a> Dialer<'a> {
    pub fn new(svc: &'a Services) -> Self {
        Self { svc }
    }

    /// `job` is "callback" or "voicemail_drop"; `payload` is kept for a deferred retry.
    pub async fn call(
        &self,
        tenant: &Tenant,
        to: &str,
        job: &str,
        payload: serde_json::Value,
        opts: &DialOptions,
    ) -> Result<Sent> {
        let to = crate::phone::normalize(to).ok_or(Error::Blocked(BlockReason::BadNumber))?;
        match Gate::check(
            self.svc,
            tenant,
            &to,
            Channel::Voice,
            SendKind::Unprompted,
            Rules::all(),
        )
        .await?
        {
            Decision::Block(r) => Err(Error::Blocked(r)),
            Decision::Defer(until) => {
                let j = DeferredJob {
                    id: uuid::Uuid::new_v4().to_string(),
                    tenant_id: tenant.id.clone(),
                    phone: to,
                    job: job.into(),
                    payload,
                    run_at: until,
                    attempts: 0,
                    done: false,
                };
                self.svc.store.add_job(&j).await?;
                Ok(Sent::Deferred {
                    job_id: j.id,
                    until,
                })
            }
            Decision::Allow => {
                let from = tenant
                    .sending_number
                    .clone()
                    .ok_or(Error::Blocked(BlockReason::NoSendingNumber))?;
                let conn = tenant.call_connection_id.clone().ok_or_else(|| {
                    Error::Invalid("client has no Call Control connection".into())
                })?;
                let id = self.svc.telnyx.dial(&conn, &from, &to, opts).await?;
                self.svc
                    .store
                    .log_outbound(&OutboundLog {
                        tenant_id: tenant.id.clone(),
                        phone: to,
                        channel: Channel::Voice,
                        kind: SendKind::Unprompted,
                        at: self.svc.clock.now(),
                        body: job.into(),
                    })
                    .await?;
                Ok(Sent::Sent(id))
            }
        }
    }
}

/// Speaks on a live call. Live calls are already past the gate (inbound, or dialed by [`Dialer`]).
pub async fn say(svc: &Services, call_control_id: &str, text: &str) -> Result<()> {
    svc.telnyx
        .call_action(call_control_id, "speak", crate::telnyx::speak_body(text))
        .await?;
    Ok(())
}

pub async fn call_action(
    svc: &Services,
    call_control_id: &str,
    action: &str,
    body: serde_json::Value,
) -> Result<()> {
    svc.telnyx
        .call_action(call_control_id, action, body)
        .await?;
    Ok(())
}

/// Number lookup (caller name and line type); no message goes out.
pub async fn lookup(svc: &Services, phone: &str) -> Result<crate::telnyx::LineInfo> {
    Ok(svc.telnyx.number_lookup(phone).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn window() {
        let tz = chrono_tz::America::New_York;
        // 7:30am Eastern -> opens 8am same day
        let t = tz
            .with_ymd_and_hms(2027, 1, 5, 7, 30, 0)
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            next_open(t, tz, 8, 21),
            Some(
                tz.with_ymd_and_hms(2027, 1, 5, 8, 0, 0)
                    .unwrap()
                    .with_timezone(&Utc)
            )
        );
        // noon -> inside
        let t = tz
            .with_ymd_and_hms(2027, 1, 5, 12, 0, 0)
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(next_open(t, tz, 8, 21), None);
        // 9:15pm -> next day 8am
        let t = tz
            .with_ymd_and_hms(2027, 1, 5, 21, 15, 0)
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            next_open(t, tz, 8, 21),
            Some(
                tz.with_ymd_and_hms(2027, 1, 6, 8, 0, 0)
                    .unwrap()
                    .with_timezone(&Utc)
            )
        );
    }
}
