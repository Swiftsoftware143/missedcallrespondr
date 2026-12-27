//! Dashboard numbers, worked out from the campaign events table. One call gives the whole
//! dashboard for a client (user menu) or for every client (admin menu): totals, by day, by hour
//! of the week, by campaign, by schedule slot, split-test results, credits by action, and the
//! plan's credits used. Hosts can cache the answer; it reads only `respondr_campaign_events`.

use super::split::{results, SplitResult};
use super::usage::{Action, PlanStatus};
use super::*;
use crate::Result;
use chrono::{Datelike, Duration, Timelike};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Totals {
    pub missed_calls: u32,
    pub calls_answered: u32,
    pub voicemails: u32,
    pub menu_presses: u32,
    pub menu_no_key: u32,
    pub texts_sent: u32,
    pub texts_held_quiet_hours: u32,
    pub texts_blocked: u32,
    pub texts_received: u32,
    /// People who entered a campaign.
    pub people: u32,
    pub people_replied: u32,
    pub reply_rate: f64,
    pub yes: u32,
    pub no: u32,
    pub no_match: u32,
    pub no_reply: u32,
    pub times_offered: u32,
    pub booked: u32,
    pub booking_rate: f64,
    pub callbacks_offered: u32,
    pub owner_alerts: u32,
    pub transferred: u32,
    pub to_receptionist: u32,
    pub receptionist_minutes: u32,
    pub call_minutes: u32,
    pub opted_out: u32,
    pub closed: u32,
    pub credits: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DayRow {
    pub date: String,
    pub missed_calls: u32,
    pub texts_sent: u32,
    pub replied: u32,
    pub booked: u32,
    pub voicemails: u32,
    pub credits: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GroupRow {
    /// Campaign id, schedule slot id, or client id.
    pub id: String,
    pub name: String,
    pub people: u32,
    pub replied: u32,
    pub yes: u32,
    pub booked: u32,
    pub voicemails: u32,
    pub missed_calls: u32,
    pub texts_sent: u32,
    pub credits: u32,
    pub reply_rate: f64,
    pub booking_rate: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CostRow {
    pub action: String,
    pub label: String,
    pub units: u32,
    pub credits: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Dashboard {
    pub tenant_id: Option<String>,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub totals: Totals,
    /// The same totals for the period just before, for "up or down" arrows.
    pub previous: Totals,
    pub by_day: Vec<DayRow>,
    /// Missed calls by weekday (0 = Monday) and hour, in the client's time zone (Eastern for the admin view).
    pub missed_by_hour: Vec<Vec<u32>>,
    pub campaigns: Vec<GroupRow>,
    pub schedule_slots: Vec<GroupRow>,
    pub splits: Vec<SplitResult>,
    pub costs: Vec<CostRow>,
    pub menu_keys: BTreeMap<String, u32>,
    pub plan: Option<PlanStatus>,
    /// Admin view only: one row per client.
    pub clients: Vec<GroupRow>,
}

fn rate(a: u32, b: u32) -> f64 {
    if b == 0 {
        0.0
    } else {
        a as f64 / b as f64
    }
}

fn who(e: &Event) -> String {
    e.run_id
        .clone()
        .unwrap_or_else(|| format!("{}|{}", e.tenant_id, e.phone))
}

pub fn totals(events: &[Event]) -> Totals {
    let mut t = Totals::default();
    let (mut people, mut replied, mut booked): (HashSet<String>, HashSet<String>, HashSet<String>) =
        Default::default();
    for e in events {
        t.credits += e.credits;
        match e.kind.as_str() {
            kinds::MISSED_CALL => t.missed_calls += 1,
            kinds::CALL_ANSWERED => t.calls_answered += 1,
            kinds::VOICEMAIL => t.voicemails += 1,
            kinds::MENU_KEY => t.menu_presses += 1,
            kinds::MENU_TIMEOUT => t.menu_no_key += 1,
            kinds::SMS_SENT => t.texts_sent += 1,
            kinds::SMS_HELD => t.texts_held_quiet_hours += 1,
            kinds::SMS_BLOCKED => t.texts_blocked += 1,
            kinds::SMS_RECEIVED => t.texts_received += 1,
            kinds::ENTERED if e.detail.as_deref() != Some("flow split") => {
                people.insert(who(e));
            }
            kinds::REPLIED => {
                replied.insert(who(e));
            }
            kinds::YES => t.yes += 1,
            kinds::NO => t.no += 1,
            kinds::NO_MATCH => t.no_match += 1,
            kinds::NO_REPLY => t.no_reply += 1,
            kinds::TIMES_OFFERED => t.times_offered += 1,
            kinds::BOOKED => {
                booked.insert(e.detail.clone().unwrap_or_else(|| who(e)));
            }
            kinds::CALLBACK_OFFERED => t.callbacks_offered += 1,
            kinds::OWNER_NOTIFIED => t.owner_alerts += 1,
            kinds::TRANSFERRED => t.transferred += 1,
            kinds::TO_RECEPTIONIST => t.to_receptionist += 1,
            kinds::RECEPTIONIST_MINUTES => t.receptionist_minutes += e.units,
            kinds::CALL_MINUTES => t.call_minutes += e.units,
            kinds::OPTED_OUT => t.opted_out += 1,
            kinds::CLOSED => t.closed += 1,
            _ => {}
        }
    }
    t.people = people.len() as u32;
    t.people_replied = replied.len() as u32;
    t.booked = booked.len() as u32;
    t.reply_rate = rate(t.people_replied, t.people);
    t.booking_rate = rate(t.booked, t.people.max(t.people_replied));
    t
}

fn group(
    events: &[Event],
    key: impl Fn(&Event) -> Option<String>,
    name: impl Fn(&str) -> String,
) -> Vec<GroupRow> {
    let mut by: HashMap<String, Vec<Event>> = HashMap::new();
    for e in events {
        if let Some(k) = key(e) {
            by.entry(k).or_default().push(e.clone());
        }
    }
    let mut rows: Vec<GroupRow> = by
        .into_iter()
        .map(|(k, evs)| {
            let t = totals(&evs);
            GroupRow {
                name: name(&k),
                id: k,
                people: t.people,
                replied: t.people_replied,
                yes: t.yes,
                booked: t.booked,
                voicemails: t.voicemails,
                missed_calls: t.missed_calls,
                texts_sent: t.texts_sent,
                credits: t.credits,
                reply_rate: t.reply_rate,
                booking_rate: t.booking_rate,
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        b.people
            .cmp(&a.people)
            .then(b.missed_calls.cmp(&a.missed_calls))
            .then(a.name.cmp(&b.name))
    });
    rows
}

/// The whole dashboard. `tenant` None = admin view across every client.
pub async fn dashboard(
    cs: &CampaignServices,
    tenant: Option<&crate::types::Tenant>,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Dashboard> {
    let tid = tenant.map(|t| t.id.as_str());
    let events = cs.store.events(tid, from, to).await?;
    let prev = cs.store.events(tid, from - (to - from), from).await?;
    let tz: chrono_tz::Tz = tenant
        .and_then(|t| t.timezone.parse().ok())
        .unwrap_or(chrono_tz::America::New_York);

    let mut days: BTreeMap<String, DayRow> = BTreeMap::new();
    let mut d = from.with_timezone(&tz).date_naive();
    while d <= (to - Duration::seconds(1)).with_timezone(&tz).date_naive() && days.len() < 400 {
        days.insert(
            d.to_string(),
            DayRow {
                date: d.to_string(),
                ..Default::default()
            },
        );
        d = d.succ_opt().unwrap_or(d);
    }
    let mut heat = vec![vec![0u32; 24]; 7];
    let mut replied_seen = HashSet::new();
    let mut booked_seen = HashSet::new();
    for e in &events {
        let local = e.at.with_timezone(&tz);
        let row = days
            .entry(local.date_naive().to_string())
            .or_insert_with(|| DayRow {
                date: local.date_naive().to_string(),
                ..Default::default()
            });
        row.credits += e.credits;
        match e.kind.as_str() {
            kinds::MISSED_CALL => {
                row.missed_calls += 1;
                heat[local.weekday().num_days_from_monday() as usize][local.hour() as usize] += 1;
            }
            kinds::SMS_SENT => row.texts_sent += 1,
            kinds::VOICEMAIL => row.voicemails += 1,
            kinds::REPLIED if replied_seen.insert(who(e)) => row.replied += 1,
            kinds::BOOKED if booked_seen.insert(e.detail.clone().unwrap_or_else(|| who(e))) => {
                row.booked += 1
            }
            _ => {}
        }
    }

    // Names
    let mut campaign_names = HashMap::new();
    let mut tenant_ids: HashSet<String> = events.iter().map(|e| e.tenant_id.clone()).collect();
    if let Some(t) = tid {
        tenant_ids.insert(t.into());
    }
    let mut tenant_names = HashMap::new();
    let mut splits_out = vec![];
    for t in &tenant_ids {
        for c in cs.store.campaigns_for(t).await? {
            campaign_names.insert(c.id.clone(), c.name.clone());
        }
        if let Some(x) = cs.svc.store.get_tenant(t).await? {
            tenant_names.insert(t.clone(), x.business_name);
        }
        if tenant.is_some() {
            for s in cs.store.splits_for(t).await? {
                let keys: Vec<(String, Option<String>)> = s
                    .arms
                    .iter()
                    .map(|a| (a.key.clone(), Some(a.campaign_id.clone())))
                    .collect();
                splits_out.push(results(
                    &s.id,
                    &s.name,
                    s.goal,
                    s.min_sample,
                    &keys,
                    &events,
                ));
            }
        }
    }
    // Split tests drawn inside a flow ("campaign:test_key").
    if tenant.is_some() {
        let mut flow_tests: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for e in events
            .iter()
            .filter(|e| e.kind == kinds::ENTERED && e.detail.as_deref() == Some("flow split"))
        {
            if let (Some(t), Some(a)) = (&e.split_test_id, &e.arm) {
                let v = flow_tests.entry(t.clone()).or_default();
                if !v.contains(a) {
                    v.push(a.clone());
                }
            }
        }
        for (test, mut arms) in flow_tests {
            arms.sort();
            let (cid, key) = test.split_once(':').unwrap_or(("", &test));
            let name = format!(
                "{}: {key}",
                campaign_names
                    .get(cid)
                    .cloned()
                    .unwrap_or_else(|| "Campaign".into())
            );
            let keys: Vec<(String, Option<String>)> = arms.into_iter().map(|a| (a, None)).collect();
            splits_out.push(results(&test, &name, Goal::Booked, 50, &keys, &events));
        }
    }

    let mut costs: Vec<CostRow> = Action::ALL
        .iter()
        .map(|a| {
            let (units, credits) = events
                .iter()
                .filter(|e| e.credits > 0 && action_of(e) == Some(*a))
                .fold((0, 0), |(u, c), e| (u + e.units, c + e.credits));
            CostRow {
                action: a.as_str().into(),
                label: a.label().into(),
                units,
                credits,
            }
        })
        .filter(|r| r.credits > 0)
        .collect();
    costs.sort_by_key(|c| std::cmp::Reverse(c.credits));

    let mut menu_keys = BTreeMap::new();
    for e in events
        .iter()
        .filter(|e| e.kind == kinds::MENU_KEY || e.kind == kinds::MENU_TIMEOUT)
    {
        let k = if e.kind == kinds::MENU_KEY {
            format!("Pressed {}", e.detail.clone().unwrap_or_default())
        } else {
            "No key".into()
        };
        *menu_keys.entry(k).or_insert(0) += 1;
    }

    let plan = match tid {
        Some(t) => cs.meter.plan_status(t).await?,
        None => None,
    };
    let clients = if tenant.is_none() {
        group(
            &events,
            |e| Some(e.tenant_id.clone()),
            |k| {
                tenant_names
                    .get(k)
                    .cloned()
                    .unwrap_or_else(|| k.to_string())
            },
        )
    } else {
        vec![]
    };
    Ok(Dashboard {
        tenant_id: tid.map(String::from),
        from,
        to,
        totals: totals(&events),
        previous: totals(&prev),
        by_day: days.into_values().collect(),
        missed_by_hour: heat,
        campaigns: group(
            &events,
            |e| e.campaign_id.clone(),
            |k| {
                campaign_names
                    .get(k)
                    .cloned()
                    .unwrap_or_else(|| "Removed campaign".into())
            },
        ),
        schedule_slots: group(
            &events,
            |e| e.schedule_slot.clone(),
            |k| match k {
                "manual" => "Manual toggle".into(),
                "default" => "Default".into(),
                other => other.to_string(),
            },
        ),
        splits: splits_out,
        costs,
        menu_keys,
        plan,
        clients,
    })
}

fn action_of(e: &Event) -> Option<Action> {
    Some(match e.kind.as_str() {
        kinds::SMS_SENT => Action::SmsSent,
        kinds::SMS_RECEIVED => Action::SmsReceived,
        kinds::CALL_MINUTES => Action::CallMinute,
        kinds::RECEPTIONIST_MINUTES => Action::ReceptionistMinute,
        kinds::TRANSFERRED => Action::Transfer,
        "lead_lookup" => Action::LeadLookup,
        _ => return None,
    })
}
