//! Every booking reads the CoreSwift calendar. One place for it, used by the voice receptionist,
//! booking in the text thread, the flow builder's "Offer times" step and the YES reply.
//!
//! 1. [`offer`] asks CoreSwift for open times (CoreSwift knows the appointments, the business's
//!    calendar hours and its buffers), then drops any time that is too soon (`booking_min_notice_mins`),
//!    too far out (`booking_days_ahead`) or outside the client's own booking hours if it set any
//!    (`knowledge.booking_hours`, a list of time windows).
//! 2. [`book`] asks CoreSwift again, right before booking, that the time is still open. If it
//!    filled in the meantime the person is told and offered new times.
//! 3. If CoreSwift can't be reached, the person gets the booking link instead (and if there is no
//!    link either, the team is told to reach out). Nobody is ever offered a made-up time.
//!
//! The CoreSwift paths are not confirmed against the live API (see `coreswift.rs`, INSTALL.md).

use crate::campaigns::flow::TimeWindow;
use crate::coreswift::{Booking, Slot};
use crate::services::Services;
use crate::types::Tenant;
use chrono::{Datelike, Duration, Timelike};

/// Where the offered times came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Read from the CoreSwift calendar just now.
    Calendar,
    /// CoreSwift couldn't be read; only the booking link is offered.
    LinkOnly,
    /// No times and no link.
    Nothing,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub slots: Vec<Slot>,
    pub link: Option<String>,
    pub source: Source,
}

impl Offer {
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty() && self.link.is_none()
    }
    /// The numbered list used in a text.
    pub fn as_text(&self, intro: &str) -> String {
        let mut msg = intro.trim().to_string();
        for (i, s) in self.slots.iter().enumerate() {
            msg.push_str(&format!("\n{}) {}", i + 1, s.label));
        }
        if !self.slots.is_empty() {
            msg.push_str(&format!(
                "\nReply {} to book.",
                (1..=self.slots.len())
                    .map(|n| n.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if let Some(l) = &self.link {
            msg.push_str(&format!(
                "\n{} {l}",
                if self.slots.is_empty() {
                    "Pick a time here:"
                } else {
                    "Or pick any time here:"
                }
            ));
        }
        msg
    }
}

/// The client's own booking hours, if it set any in its business info.
pub fn booking_hours(tenant: &Tenant) -> Vec<TimeWindow> {
    serde_json::from_value(tenant.knowledge["booking_hours"].clone()).unwrap_or_default()
}

fn allowed(svc: &Services, tenant: &Tenant, s: &Slot, hours: &[TimeWindow]) -> bool {
    let now = svc.clock.now();
    if s.starts_at < now + Duration::minutes(svc.cfg.booking_min_notice_mins)
        || s.starts_at > now + Duration::days(svc.cfg.booking_days_ahead)
    {
        return false;
    }
    if hours.is_empty() {
        return true;
    }
    let tz: chrono_tz::Tz = tenant
        .timezone
        .parse()
        .unwrap_or(chrono_tz::America::New_York);
    let local = s.starts_at.with_timezone(&tz);
    let wd = local.weekday().num_days_from_monday() as u8;
    hours
        .iter()
        .any(|w| w.contains(wd, local.hour() * 60 + local.minute()))
}

/// Open times to offer (at most `limit`), read from the CoreSwift calendar now.
pub async fn offer(svc: &Services, tenant: &Tenant, phone: &str, limit: usize) -> Offer {
    let link = svc
        .coreswift
        .booking_link(&tenant.id, phone)
        .await
        .ok()
        .flatten();
    let hours = booking_hours(tenant);
    match svc
        .coreswift
        .open_slots(&tenant.id, (limit * 4).max(8))
        .await
    {
        Ok(all) => {
            let slots: Vec<Slot> = all
                .into_iter()
                .filter(|s| allowed(svc, tenant, s, &hours))
                .take(limit)
                .collect();
            let source = if slots.is_empty() && link.is_none() {
                Source::Nothing
            } else {
                Source::Calendar
            };
            Offer {
                slots,
                link,
                source,
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, tenant = %tenant.id, "CoreSwift calendar unreachable; offering the link");
            let source = if link.is_some() {
                Source::LinkOnly
            } else {
                Source::Nothing
            };
            Offer {
                slots: vec![],
                link,
                source,
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Booked {
    Booked(Booking),
    /// The time filled before the person picked it. `fresh` holds new times.
    Taken {
        fresh: Offer,
    },
    /// CoreSwift couldn't be reached or refused; `link` is the fallback.
    Failed {
        link: Option<String>,
    },
}

/// Re-checks that the time is still open on the calendar, then books it.
pub async fn book(
    svc: &Services,
    tenant: &Tenant,
    slot: &Slot,
    phone: &str,
    name: Option<&str>,
    note: &str,
) -> Booked {
    let link = || async {
        svc.coreswift
            .booking_link(&tenant.id, phone)
            .await
            .ok()
            .flatten()
    };
    match svc.coreswift.open_slots(&tenant.id, 50).await {
        Ok(now_open) => {
            if !now_open
                .iter()
                .any(|s| s.id == slot.id && s.starts_at == slot.starts_at)
                || !allowed(svc, tenant, slot, &booking_hours(tenant))
            {
                return Booked::Taken {
                    fresh: offer(svc, tenant, phone, 3).await,
                };
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "CoreSwift calendar unreachable before booking");
            return Booked::Failed { link: link().await };
        }
    }
    match svc
        .coreswift
        .book(&tenant.id, &slot.id, phone, name, note)
        .await
    {
        Ok(b) => Booked::Booked(b),
        Err(e) => {
            tracing::warn!(error = %e, "CoreSwift booking failed");
            Booked::Failed { link: link().await }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    #[tokio::test]
    async fn offers_calendar_times_and_respects_booking_hours() {
        let k = kit().await;
        let o = offer(&k.svc, &k.tenant, CALLER, 3).await;
        assert_eq!(o.source, Source::Calendar);
        assert_eq!(o.slots.len(), 3);
        // Only mornings: the mock calendar's times are 9am, 11am, 1pm... Eastern on Jan 6.
        let mut t = k.tenant.clone();
        t.knowledge["booking_hours"] =
            serde_json::json!([{"days": [], "start_min": 540, "end_min": 720}]);
        let o = offer(&k.svc, &t, CALLER, 3).await;
        assert_eq!(
            o.slots.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            vec!["slot-1", "slot-2"]
        );
    }

    #[tokio::test]
    async fn too_soon_is_dropped() {
        let k = kit().await;
        *k.cs.base.lock().unwrap() = Some(k.svc.clock.now() + Duration::minutes(20)); // first slot in 20 min
        let o = offer(&k.svc, &k.tenant, CALLER, 3).await;
        assert!(o.slots.iter().all(|s| s.id != "slot-1"));
    }

    #[tokio::test]
    async fn rechecks_before_booking_and_falls_back() {
        let k = kit().await;
        let o = offer(&k.svc, &k.tenant, CALLER, 3).await;
        k.cs.taken.lock().unwrap().push("slot-1".into());
        assert!(matches!(
            book(&k.svc, &k.tenant, &o.slots[0], CALLER, None, "t").await,
            Booked::Taken { .. }
        ));
        assert!(k.cs.booked.lock().unwrap().is_empty());
        assert!(matches!(
            book(&k.svc, &k.tenant, &o.slots[1], CALLER, None, "t").await,
            Booked::Booked(_)
        ));
        *k.cs.down.lock().unwrap() = true;
        let o = offer(&k.svc, &k.tenant, CALLER, 3).await;
        assert_eq!(o.source, Source::LinkOnly);
        assert!(o
            .as_text("Pick a time:")
            .contains("https://book.example.com/acme"));
        assert!(matches!(
            book(
                &k.svc,
                &k.tenant,
                &o.slots.first().cloned().unwrap_or_else(|| Slot {
                    id: "slot-3".into(),
                    starts_at: k.svc.clock.now(),
                    label: "x".into()
                }),
                CALLER,
                None,
                "t"
            )
            .await,
            Booked::Failed { link: Some(_) }
        ));
    }
}
