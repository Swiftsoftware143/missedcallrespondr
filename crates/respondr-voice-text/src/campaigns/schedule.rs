//! Which campaign runs on a number right now. A business with one phone number can run the
//! missed-call text-back on Mondays and Wednesdays, the inbound text campaign on Thursdays and
//! Fridays, a call menu after hours, or a split test between two campaigns. One campaign is
//! active at a time. Order:
//!
//! 1. Manual toggle (until its end time, or until switched back).
//! 2. The first schedule slot that matches the day and time (business's time zone).
//! 3. The number's default.
//! 4. Nothing: Respondr behaves exactly as it does today.
//!
//! The kill switch, STOP, consent and quiet hours still apply to whatever is picked: they are
//! checked again on every text by the gate.

use super::flow::{Problem, TimeWindow};
use super::*;
use crate::Result;
use chrono::{Datelike, Timelike};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum Why {
    Manual { until: Option<DateTime<Utc>> },
    Slot { slot_id: String, label: String },
    Default,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Active {
    pub target: Target,
    pub why: Why,
}

/// What the number's plan points at now, without looking up campaigns.
pub fn resolve(plan: &NumberPlan, tz: chrono_tz::Tz, now: DateTime<Utc>) -> Option<Active> {
    if let Some(m) = &plan.manual {
        if m.until.map(|u| u > now).unwrap_or(true) {
            return Some(Active {
                target: m.target.clone(),
                why: Why::Manual { until: m.until },
            });
        }
    }
    let local = now.with_timezone(&tz);
    let wd = local.weekday().num_days_from_monday() as u8;
    let minute = local.hour() * 60 + local.minute();
    if let Some(s) = plan.slots.iter().find(|s| s.window.contains(wd, minute)) {
        return Some(Active {
            target: s.target.clone(),
            why: Why::Slot {
                slot_id: s.id.clone(),
                label: s.label.clone(),
            },
        });
    }
    plan.default_target.clone().map(|t| Active {
        target: t,
        why: Why::Default,
    })
}

/// The campaign a person gets now on this number, with the split arm if the target is a test.
#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    pub campaign: Campaign,
    pub split_test_id: Option<String>,
    pub arm: Option<String>,
    pub schedule_slot: Option<String>,
}

pub async fn pick(
    cs: &CampaignServices,
    tenant: &crate::types::Tenant,
    number: &str,
    phone: &str,
) -> Result<Option<Pick>> {
    let Some(plan) = cs.store.get_plan(&tenant.id, number).await? else {
        return Ok(None);
    };
    let tz: chrono_tz::Tz = tenant
        .timezone
        .parse()
        .unwrap_or(chrono_tz::America::New_York);
    let now = cs.svc.clock.now();
    let Some(active) = resolve(&plan, tz, now) else {
        return Ok(None);
    };
    let slot = match &active.why {
        Why::Slot { slot_id, .. } => Some(slot_id.clone()),
        Why::Manual { .. } => Some("manual".into()),
        Why::Default => Some("default".into()),
    };
    // Switching between campaigns by schedule is its own switch; without it only the default runs.
    if !matches!(active.why, Why::Default)
        && !cs.on(crate::Feature::CampaignSwitching, &tenant.id).await?
    {
        return Ok(match plan.default_target.clone() {
            Some(t) => resolve_target(cs, tenant, &t, phone, Some("default".into())).await?,
            None => None,
        });
    }
    resolve_target(cs, tenant, &active.target, phone, slot).await
}

async fn resolve_target(
    cs: &CampaignServices,
    tenant: &crate::types::Tenant,
    target: &Target,
    phone: &str,
    slot: Option<String>,
) -> Result<Option<Pick>> {
    let (cid, test, arm) = match target {
        Target::Campaign { campaign_id } => (campaign_id.clone(), None, None),
        Target::Split { test_id } => {
            let Some(t) = cs
                .store
                .get_split(test_id)
                .await?
                .filter(|t| t.status == SplitStatus::Running)
            else {
                return Ok(None);
            };
            if !cs.on(crate::Feature::SplitTesting, &tenant.id).await? {
                // Split testing off: everyone gets the first arm.
                (t.arms[0].campaign_id.clone(), None, None)
            } else {
                let a = super::split::assign(&t, phone).clone();
                (a.campaign_id, Some(t.id.clone()), Some(a.key))
            }
        }
    };
    let Some(c) = cs
        .store
        .get_campaign(&cid)
        .await?
        .filter(|c| c.tenant_id == tenant.id && c.status == CampaignStatus::Live)
    else {
        return Ok(None);
    };
    Ok(Some(Pick {
        campaign: c,
        split_test_id: test,
        arm,
        schedule_slot: slot,
    }))
}

/// Checks a number plan before saving it.
pub async fn check(cs: &CampaignServices, plan: &NumberPlan) -> Result<Vec<Problem>> {
    let mut out = vec![];
    let err = |m: String| Problem {
        node: None,
        message: m,
        error: true,
    };
    let warn = |m: String| Problem {
        node: None,
        message: m,
        error: false,
    };
    let mut targets: Vec<&Target> = plan.slots.iter().map(|s| &s.target).collect();
    targets.extend(plan.default_target.iter());
    targets.extend(plan.manual.iter().map(|m| &m.target));
    for t in targets {
        match t {
            Target::Campaign { campaign_id } => match cs.store.get_campaign(campaign_id).await? {
                Some(c) if c.tenant_id == plan.tenant_id => {
                    if c.status != CampaignStatus::Live {
                        out.push(warn(format!(
                            "{} isn't live yet, so its time slots do nothing",
                            c.name
                        )));
                    }
                }
                _ => out.push(err(format!(
                    "campaign {campaign_id} isn't one of this client's campaigns"
                ))),
            },
            Target::Split { test_id } => match cs.store.get_split(test_id).await? {
                Some(s) if s.tenant_id == plan.tenant_id => {}
                _ => out.push(err(format!(
                    "split test {test_id} isn't one of this client's tests"
                ))),
            },
        }
    }
    for (i, a) in plan.slots.iter().enumerate() {
        if a.window.start_min > 1440
            || a.window.end_min > 1440
            || a.window.days.iter().any(|d| *d > 6)
            || a.window.start_min == a.window.end_min
        {
            out.push(err(format!("time slot {} has an invalid time", a.label)));
        }
        for b in plan.slots.iter().skip(i + 1) {
            if overlaps(&a.window, &b.window) {
                out.push(warn(format!(
                    "{} and {} overlap; {} wins where they do",
                    a.label, b.label, a.label
                )));
            }
        }
    }
    Ok(out)
}

fn overlaps(a: &TimeWindow, b: &TimeWindow) -> bool {
    // Sample every 15 minutes of the week: simple and exact enough for 15-minute grids.
    (0..7u8).any(|d| (0..96).any(|q| a.contains(d, q * 15) && b.contains(d, q * 15)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn plan() -> NumberPlan {
        let c = |id: &str| Target::Campaign {
            campaign_id: id.into(),
        };
        NumberPlan {
            tenant_id: "t1".into(),
            number: "+18135550100".into(),
            slots: vec![
                ScheduleSlot {
                    id: "s1".into(),
                    label: "Text-back days".into(),
                    window: TimeWindow::all_day(vec![0, 2]),
                    target: c("textback"),
                },
                ScheduleSlot {
                    id: "s2".into(),
                    label: "Inbound text days".into(),
                    window: TimeWindow::all_day(vec![3, 4]),
                    target: c("inbound"),
                },
                ScheduleSlot {
                    id: "s3".into(),
                    label: "After hours".into(),
                    window: TimeWindow {
                        days: vec![],
                        start_min: 18 * 60,
                        end_min: 8 * 60,
                    },
                    target: c("menu"),
                },
            ],
            default_target: Some(c("textback")),
            manual: None,
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn picks_by_day_time_and_manual() {
        let tz = chrono_tz::America::New_York;
        let at = |d: u32, h: u32| {
            tz.with_ymd_and_hms(2027, 1, d, h, 0, 0)
                .unwrap()
                .with_timezone(&Utc)
        }; // Jan 4 2027 is a Monday
        let p = plan();
        let id = |a: Option<Active>| match a.unwrap().target {
            Target::Campaign { campaign_id } => campaign_id,
            _ => unreachable!(),
        };
        assert_eq!(id(resolve(&p, tz, at(4, 10))), "textback"); // Monday
        assert_eq!(id(resolve(&p, tz, at(7, 10))), "inbound"); // Thursday
        assert_eq!(id(resolve(&p, tz, at(5, 10))), "textback"); // Tuesday: default
        assert_eq!(id(resolve(&p, tz, at(5, 20))), "menu"); // Tuesday after hours
        let mut p2 = p.clone();
        p2.manual = Some(ManualOverride {
            target: Target::Campaign {
                campaign_id: "menu".into(),
            },
            until: Some(at(5, 12)),
            set_at: at(5, 9),
        });
        assert_eq!(id(resolve(&p2, tz, at(5, 11))), "menu");
        assert_eq!(
            id(resolve(&p2, tz, at(5, 13))),
            "textback",
            "toggle ran out"
        );
    }

    #[test]
    fn overlap_detection() {
        let p = plan();
        assert!(overlaps(&p.slots[0].window, &p.slots[2].window)); // Monday all day vs every evening
        assert!(!overlaps(&p.slots[0].window, &p.slots[1].window));
    }
}
