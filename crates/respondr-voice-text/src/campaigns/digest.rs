//! The owner's daily summary.
//!
//! Steps marked "Add to daily summary" (`owner_summary` nodes, such as a lead who replied NO)
//! don't text the owner straight away. They wait here, and the host sends one summary text a day.
//! Call [`send_daily`] once a day per client from the host's scheduler (for example at 6 PM in the
//! client's time zone); it sends nothing when there is nothing to report. Owner texts go through the
//! gate as staff alerts, so the kill switch still applies.

use super::*;
use crate::gate::Messenger;
use crate::types::SendKind;
use crate::types::Tenant;
use crate::Result;
use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;

/// Most lines one summary lists before it says "and N more".
pub const MAX_LINES: usize = 15;

/// One day in the client's own time zone, as a UTC range.
pub fn day_range(tenant: &Tenant, day: NaiveDate) -> (DateTime<Utc>, DateTime<Utc>) {
    let tz: Tz = tenant
        .timezone
        .parse()
        .unwrap_or(chrono_tz::America::New_York);
    let start = tz
        .from_local_datetime(&day.and_hms_opt(0, 0, 0).unwrap())
        .earliest()
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&day.and_hms_opt(0, 0, 0).unwrap()));
    (start, start + Duration::days(1))
}

/// The summary text for a range, or `None` when nothing waited for it.
pub async fn summary(
    cs: &CampaignServices,
    tenant: &Tenant,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Option<String>> {
    let events = cs.store.events(Some(&tenant.id), from, to).await?;
    let lines: Vec<String> = events
        .iter()
        .filter(|e| e.kind == kinds::OWNER_SUMMARY)
        .map(|e| format!("- {}: {}", e.phone, e.detail.clone().unwrap_or_default()))
        .collect();
    if lines.is_empty() {
        return Ok(None);
    }
    let mut s = format!(
        "{} daily summary: {} lead{} to know about.\n",
        tenant.business_name,
        lines.len(),
        if lines.len() == 1 { "" } else { "s" }
    );
    for l in lines.iter().take(MAX_LINES) {
        s.push_str(l);
        s.push('\n');
    }
    if lines.len() > MAX_LINES {
        s.push_str(&format!(
            "and {} more in your dashboard.\n",
            lines.len() - MAX_LINES
        ));
    }
    Ok(Some(s.trim_end().to_string()))
}

/// Sends the owner the summary for `day` (client's time zone). Returns whether a text went out.
pub async fn send_daily(cs: &CampaignServices, tenant: &Tenant, day: NaiveDate) -> Result<bool> {
    let Some(owner) = tenant.owner_phone.clone() else {
        return Ok(false);
    };
    let (from, to) = day_range(tenant, day);
    let Some(text) = summary(cs, tenant, from, to).await? else {
        return Ok(false);
    };
    match Messenger::new(&cs.svc)
        .send(tenant, &owner, &text, SendKind::StaffAlert)
        .await
    {
        Ok(_) => Ok(true),
        Err(e) => {
            tracing::warn!(error = %e, "daily summary not sent");
            Ok(false)
        }
    }
}

/// A closed lead texted back: this one is worth an alert now.
pub async fn alert_reopened(cs: &CampaignServices, tenant: &Tenant, phone: &str) -> Result<()> {
    if let Some(owner) = tenant.owner_phone.clone() {
        let body = format!("A lead you closed as not interested just texted back, so it's open again. Lead: {phone}.");
        if let Err(e) = Messenger::new(&cs.svc)
            .send(tenant, &owner, &body, SendKind::StaffAlert)
            .await
        {
            tracing::warn!(error = %e, "owner alert not sent");
        }
    }
    Ok(())
}
