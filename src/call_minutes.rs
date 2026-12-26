//! Call-minute metering + the approved $0.03/min call overage (kanban t_823a85fe, David 2026-12-25).
//!
//! The approved pricing ladder's call column is a monthly allowance of talk MINUTES
//! (`included_call_minutes` on `feature_limits`, migration 000123). `call_logs.duration` holds each
//! call's length in SECONDS (the Telnyx webhook inserts it; `handlers::telephony` writes the final
//! duration back to both the call row and its `call_logs` twin), so the month's usage is
//!
//!     billable minutes = SUM over the calendar month of CEIL(duration_seconds / 60)   per call
//!
//! A call that never connected (duration 0 or NULL) costs nothing. Minutes beyond the allowance are
//! OVERAGE at `admin_settings.sms_overage.call_minute_cents` ($0.03/min), read through
//! `sms_wallet::overage_rates` — never hardcoded.
//!
//! NOTHING HERE GATES A CALL: the approval is explicit that calls are never cut off when the
//! allowance is passed (`calls_blocked` is always `false`). The call-COUNT cap `max_calls` was
//! retired to unlimited by the same migration.
//!
//! Whether a card till is armed to actually collect an overage is NOT decided here — the caller
//! (the SMS/credits read) already resolves that from `checkout_handler::get_active_provider`.

use crate::error::AppError;
use crate::sms_wallet;
use chrono::{DateTime, Datelike, TimeZone, Utc};
use sqlx::PgPool;
use uuid::Uuid;

/// The plan's monthly included call minutes (feature_limits / plans.features key).
pub const INCLUDED_KEY: &str = "included_call_minutes";

/// One month of call-minute usage as the API and the Plan & Billing screen report it.
#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct CallMinutesSummary {
    /// The calendar month measured, `YYYY-MM` (the same period the text-credit wallet uses).
    pub period: String,
    /// The plan's monthly allowance: -1 unlimited, 0 none, N minutes.
    pub included_minutes: i64,
    pub unlimited: bool,
    /// Talk minutes billed this month (a started minute rounds up, per call).
    pub used_minutes: i64,
    /// Raw talk seconds behind `used_minutes`.
    pub used_seconds: i64,
    /// Calls logged this month (any duration, including unanswered ones that cost 0 minutes).
    pub calls: i64,
    /// Minutes left inside the allowance; `null` when the plan is unlimited.
    pub remaining_minutes: Option<i64>,
    pub overage_minutes: i64,
    /// The approved per-minute overage rate in cents ($0.03 = 3).
    pub call_minute_cents: i64,
    /// `overage_minutes` at `call_minute_cents`.
    pub overage_cents: i64,
    /// Always false: an allowance is never a hard stop for calls.
    pub calls_blocked: bool,
    /// The one sentence the Plan & Billing screen shows.
    pub line: String,
    /// The overage sentence, or `null` when there is no overage.
    pub overage_line: Option<String>,
}

/// Billed minutes for one call: a started minute rounds UP, a call with no talk time costs nothing.
pub fn billable_minutes(duration_seconds: i64) -> i64 {
    if duration_seconds <= 0 {
        0
    } else {
        (duration_seconds + 59) / 60
    }
}

/// Cents as a dollar string: 3 -> "$0.03", 150 -> "$1.50".
pub fn money(cents: i64) -> String {
    format!("${}.{:02}", cents.div_euclid(100), cents.rem_euclid(100))
}

/// The UTC calendar month `now` falls in: `[start, end)`.
fn month_bounds(now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    let (y, m) = (now.year(), now.month());
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    let start = Utc
        .with_ymd_and_hms(y, m, 1, 0, 0, 0)
        .single()
        .unwrap_or(now);
    let end = Utc
        .with_ymd_and_hms(ny, nm, 1, 0, 0, 0)
        .single()
        .unwrap_or(now);
    (start, end)
}

/// The pure arithmetic + wording, so the screen and the API can never disagree (and can be tested
/// without a database).
pub fn shape(
    period: String,
    included: Option<i64>,
    used_minutes: i64,
    used_seconds: i64,
    calls: i64,
    call_minute_cents: i64,
) -> CallMinutesSummary {
    // `None` = the plan declares no allowance (the absence rule) -> nothing to overrun.
    let included = included.unwrap_or(-1);
    let unlimited = included < 0;
    let rate = format!("{}/min", money(call_minute_cents));
    if unlimited {
        return CallMinutesSummary {
            period,
            included_minutes: -1,
            unlimited: true,
            used_minutes,
            used_seconds,
            calls,
            remaining_minutes: None,
            overage_minutes: 0,
            call_minute_cents,
            overage_cents: 0,
            calls_blocked: false,
            line: format!(
                "Your plan includes unlimited call minutes — {used_minutes} minutes used this month."
            ),
            overage_line: None,
        };
    }
    let remaining = (included - used_minutes).max(0);
    let overage = (used_minutes - included).max(0);
    let overage_cents = overage * call_minute_cents;
    let (line, overage_line) = if overage > 0 {
        (
            format!(
                "{used_minutes} of {included} included call minutes used this month — {overage} over at {rate} ({}). Calls are never cut off.",
                money(overage_cents)
            ),
            Some(format!(
                "{overage} call minutes over the {included} included this month at {rate} = {} in overage.",
                money(overage_cents)
            )),
        )
    } else {
        (
            format!(
                "{used_minutes} of {included} included call minutes used this month — {remaining} left. Minutes beyond the allowance are {rate}; calls are never cut off."
            ),
            None,
        )
    };
    CallMinutesSummary {
        period,
        included_minutes: included,
        unlimited: false,
        used_minutes,
        used_seconds,
        calls,
        remaining_minutes: Some(remaining),
        overage_minutes: overage,
        call_minute_cents,
        overage_cents,
        calls_blocked: false,
        line,
        overage_line,
    }
}

/// Read this month's call minutes for a workspace: the plan's allowance, the metered usage from
/// `call_logs`, and the overage at the seeded rate. Never refuses anything.
pub async fn summary(
    pool: &PgPool,
    tenant_id: Uuid,
    now: DateTime<Utc>,
) -> Result<CallMinutesSummary, AppError> {
    let included = crate::features::limit_for(pool, tenant_id, INCLUDED_KEY).await?;
    let (start, end) = month_bounds(now);
    let row: (i64, i64, i64) = sqlx::query_as(
        "SELECT COALESCE(SUM(CASE WHEN COALESCE(duration, 0) > 0 \
                                  THEN CEIL(COALESCE(duration, 0)::numeric / 60.0) \
                                  ELSE 0 END), 0)::bigint, \
                COALESCE(SUM(GREATEST(COALESCE(duration, 0), 0)), 0)::bigint, \
                COUNT(*)::bigint \
           FROM call_logs \
          WHERE tenant_id = $1 AND created_at >= $2 AND created_at < $3",
    )
    .bind(tenant_id)
    .bind(start)
    .bind(end)
    .fetch_one(pool)
    .await?;
    // (text cents, call cents) — the approved rates live in admin_settings.sms_overage.
    let (_text_cents, call_minute_cents) = sms_wallet::overage_rates(pool).await;
    Ok(shape(
        sms_wallet::period_of(now),
        included,
        row.0,
        row.1,
        row.2,
        call_minute_cents,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_started_minute_rounds_up_and_an_unanswered_call_costs_nothing() {
        assert_eq!(billable_minutes(0), 0);
        assert_eq!(billable_minutes(-5), 0);
        assert_eq!(billable_minutes(1), 1);
        assert_eq!(billable_minutes(60), 1);
        assert_eq!(billable_minutes(61), 2);
        assert_eq!(billable_minutes(3600), 60);
    }

    #[test]
    fn money_formats_cents() {
        assert_eq!(money(3), "$0.03");
        assert_eq!(money(150), "$1.50");
        assert_eq!(money(0), "$0.00");
    }

    #[test]
    fn inside_the_allowance_reports_what_is_left_and_no_overage() {
        let s = shape("2026-12".into(), Some(300), 120, 7_150, 40, 3);
        assert_eq!(s.remaining_minutes, Some(180));
        assert_eq!(s.overage_minutes, 0);
        assert_eq!(s.overage_cents, 0);
        assert!(s.overage_line.is_none());
        assert!(s.line.contains("120 of 300"), "{}", s.line);
        assert!(s.line.contains("$0.03/min"), "{}", s.line);
        assert!(!s.calls_blocked);
    }

    #[test]
    fn past_the_allowance_meters_overage_and_never_blocks() {
        let s = shape("2026-12".into(), Some(30), 45, 2_650, 12, 3);
        assert_eq!(s.remaining_minutes, Some(0));
        assert_eq!(s.overage_minutes, 15);
        assert_eq!(s.overage_cents, 45);
        assert_eq!(
            s.overage_line.as_deref(),
            Some(
                "15 call minutes over the 30 included this month at $0.03/min = $0.45 in overage."
            )
        );
        assert!(s.line.contains("45 of 30"), "{}", s.line);
        assert!(s.line.contains("$0.45"), "{}", s.line);
        assert!(
            !s.calls_blocked,
            "an allowance is never a hard stop for calls"
        );
    }

    #[test]
    fn an_unlimited_plan_has_no_overage_and_an_absent_allowance_is_unlimited() {
        let s = shape("2026-12".into(), Some(-1), 5000, 300_000, 900, 3);
        assert!(s.unlimited);
        assert_eq!(s.included_minutes, -1);
        assert_eq!(s.overage_cents, 0);
        assert_eq!(s.remaining_minutes, None);
        assert!(s.line.contains("unlimited"), "{}", s.line);

        let absent = shape("2026-12".into(), None, 10, 600, 2, 3);
        assert!(
            absent.unlimited,
            "no declared allowance means nothing to overrun"
        );
        assert_eq!(absent.overage_cents, 0);
    }

    #[test]
    fn the_rate_comes_from_the_argument_not_a_constant() {
        let s = shape("2026-12".into(), Some(30), 40, 2_400, 8, 5);
        assert_eq!(s.call_minute_cents, 5);
        assert_eq!(s.overage_cents, 50);
        assert!(s.line.contains("$0.05/min"), "{}", s.line);
    }
}
