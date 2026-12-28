//! Credit pricing v2 — DRAFT meter, caps and add-ons (kanban t_26081670, Duet
//! 01MAWH2Y8JNDKW0JDGBYDET6C7, David 2026-12-27 3:28 PM ET).
//!
//! The unit is the one Respondr already sells: 1 credit = one text segment (160 plain chars, 70
//! with an emoji/special chars) = $0.02. David's approved per-action figures are re-expressed in
//! that unit by halving and rounding up (`COSTS` below).
//!
//! NOTHING HERE RUNS FOR A LIVE CUSTOMER. The meter only acts on a workspace whose
//! `tenants.credit_policy_v2` is TRUE — a TEST account (`tenants.is_test_account`). Every other
//! workspace still charges through `sms_wallet::charge_text` exactly as before, so deploying this
//! module changes no balance, no price and no plan. The draft document lives in
//! `admin_settings.credit_pricing` (`"draft": true`), the add-on rows in `plan_addons`
//! (`is_draft = true`), and nothing in this module writes `admin_settings.sms_credit_packs` or
//! `sms_overage` — the live values the app reads today.

use crate::error::AppError;
use crate::sms_wallet;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// `admin_settings` key for the draft pricing document.
pub const SETTINGS_KEY: &str = "credit_pricing";
/// `credit_transactions.action` written by the v2 meter (added by migration 000126).
pub const LEDGER_ACTION: &str = "credit_usage";
pub const LEDGER_REFUND_ACTION: &str = "credit_usage_refund";

/// The eleven per-action credit costs (text credits per unit).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Costs {
    /// Text sent, per segment (160 plain chars / 70 with emoji or special chars).
    pub text_sent: i64,
    /// Text received, per segment.
    pub text_received: i64,
    /// Picture text (MMS) sent.
    pub mms_sent: i64,
    /// Plain call minute (callback leg, transfer leg), per started minute.
    pub call_minute: i64,
    /// AI receptionist minute, per started minute.
    pub ai_receptionist_minute: i64,
    /// Recording + transcript + urgency score, per minute.
    pub recording_minute: i64,
    /// Transfer to owner.
    pub transfer_to_owner: i64,
    /// Callback attempt (first minute + premium machine detection).
    pub callback_attempt: i64,
    /// Voicemail drop.
    pub voicemail_drop: i64,
    /// Lead lookup (caller name + network).
    pub lead_lookup: i64,
    /// Guardrails cost nothing.
    pub guardrails: i64,
}

impl Default for Costs {
    fn default() -> Self {
        Self {
            text_sent: 1,
            text_received: 1,
            mms_sent: 3,
            call_minute: 1,
            ai_receptionist_minute: 8,
            recording_minute: 1,
            transfer_to_owner: 10,
            callback_attempt: 2,
            voicemail_drop: 2,
            lead_lookup: 1,
            guardrails: 0,
        }
    }
}

impl Costs {
    /// The cost of one unit of `action`, or `None` for an action the schedule does not name.
    pub fn cost_for(&self, action: &str) -> Option<i64> {
        Some(match action {
            "text_sent" => self.text_sent,
            "text_received" => self.text_received,
            "mms_sent" => self.mms_sent,
            "call_minute" => self.call_minute,
            "ai_receptionist_minute" => self.ai_receptionist_minute,
            "recording_minute" => self.recording_minute,
            "transfer_to_owner" => self.transfer_to_owner,
            "callback_attempt" => self.callback_attempt,
            "voicemail_drop" => self.voicemail_drop,
            "lead_lookup" => self.lead_lookup,
            "guardrails" => self.guardrails,
            _ => return None,
        })
    }

    /// The action names this schedule knows, in display order.
    pub fn action_names(&self) -> [&'static str; 11] {
        [
            "text_sent",
            "text_received",
            "mms_sent",
            "call_minute",
            "ai_receptionist_minute",
            "recording_minute",
            "transfer_to_owner",
            "callback_attempt",
            "voicemail_drop",
            "lead_lookup",
            "guardrails",
        ]
    }

    /// Every cost must be a non-negative whole number of credits.
    fn validate(&self) -> Result<(), String> {
        for name in self.action_names() {
            let v = self.cost_for(name).unwrap_or(-1);
            if v < 0 {
                return Err(format!("cost for '{name}' cannot be negative"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Pack {
    pub id: String,
    pub label: String,
    pub credits: i64,
    pub price_cents: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Overage {
    pub text_credit_cents: i64,
    pub call_minute_cents: i64,
    pub enabled_by_default: bool,
}

impl Default for Overage {
    fn default() -> Self {
        Self {
            text_credit_cents: 2,
            call_minute_cents: 3,
            enabled_by_default: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Caps {
    pub alert_percentages: Vec<i64>,
    pub zero_credit_stop: bool,
    pub textback_buffer_credits: i64,
    pub daily_ceiling_default: i64,
    pub ai_call_max_minutes: i64,
}

impl Default for Caps {
    fn default() -> Self {
        Self {
            alert_percentages: vec![80, 100],
            zero_credit_stop: true,
            textback_buffer_credits: 50,
            daily_ceiling_default: 750,
            ai_call_max_minutes: 10,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Unit {
    pub credit: String,
    pub cents: i64,
}

impl Default for Unit {
    fn default() -> Self {
        Self {
            credit: "one text segment".to_string(),
            cents: 2,
        }
    }
}

/// The whole draft pricing document (`admin_settings.credit_pricing`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CreditPricing {
    /// TRUE while this document is draft-only: the live screens and the live charge path do not
    /// read it. Going live is an operator decision (David's go).
    pub draft: bool,
    pub unit: Unit,
    pub costs: Costs,
    pub byok_billable: bool,
    pub packs: Vec<Pack>,
    pub overage: Overage,
    pub caps: Caps,
    pub always_included: Vec<String>,
    pub ungated: Vec<String>,
}

impl Default for CreditPricing {
    fn default() -> Self {
        Self {
            draft: true,
            unit: Unit::default(),
            costs: Costs::default(),
            byok_billable: false,
            packs: vec![
                Pack {
                    id: "pack_500".into(),
                    label: "500 text credits".into(),
                    credits: 500,
                    price_cents: 1000,
                },
                Pack {
                    id: "pack_1300".into(),
                    label: "1,300 text credits".into(),
                    credits: 1300,
                    price_cents: 2500,
                },
                Pack {
                    id: "pack_5500".into(),
                    label: "5,500 text credits".into(),
                    credits: 5500,
                    price_cents: 10000,
                },
            ],
            overage: Overage::default(),
            caps: Caps::default(),
            always_included: vec![
                "kill_switch".into(),
                "consent_records".into(),
                "quiet_hours".into(),
                "tendlc_intake".into(),
                "tendlc_gate".into(),
            ],
            ungated: vec!["hub_link".into(), "leak_check".into()],
        }
    }
}

impl CreditPricing {
    fn validate(&self) -> Result<(), String> {
        self.costs.validate()?;
        if self.unit.cents < 0 {
            return Err("unit.cents cannot be negative".to_string());
        }
        if self.overage.text_credit_cents < 0 || self.overage.call_minute_cents < 0 {
            return Err("overage rates cannot be negative".to_string());
        }
        if self.caps.textback_buffer_credits < 0 {
            return Err("caps.textback_buffer_credits cannot be negative".to_string());
        }
        if self.caps.daily_ceiling_default < 0 {
            return Err("caps.daily_ceiling_default cannot be negative".to_string());
        }
        if self.caps.ai_call_max_minutes < 0 {
            return Err("caps.ai_call_max_minutes cannot be negative".to_string());
        }
        for p in &self.caps.alert_percentages {
            if !(1..=1000).contains(p) {
                return Err(format!("alert percentage {p} is out of range"));
            }
        }
        if self.packs.is_empty() {
            return Err("at least one credit pack is required".to_string());
        }
        for p in &self.packs {
            if p.id.trim().is_empty() {
                return Err("every pack needs an id".to_string());
            }
            if p.credits <= 0 || p.price_cents <= 0 {
                return Err(format!("pack '{}' needs positive credits and price", p.id));
            }
        }
        Ok(())
    }
}

/// Read the draft document. A missing row, or a row that does not parse, answers the approved
/// defaults — the meter never guesses a different price for a missing field.
pub async fn load(pool: &PgPool) -> Result<CreditPricing, AppError> {
    let raw: Option<String> =
        sqlx::query_scalar("SELECT value::text FROM admin_settings WHERE key = $1")
            .bind(SETTINGS_KEY)
            .fetch_optional(pool)
            .await?;
    let Some(raw) = raw else {
        return Ok(CreditPricing::default());
    };
    Ok(serde_json::from_str::<CreditPricing>(&raw).unwrap_or_default())
}

/// Save the draft document (operator edit). Validated before it is stored.
pub async fn save(pool: &PgPool, doc: &CreditPricing) -> Result<CreditPricing, AppError> {
    doc.validate().map_err(AppError::BadRequest)?;
    let value = serde_json::to_value(doc).map_err(|e| AppError::Internal(e.to_string()))?;
    sqlx::query(
        "INSERT INTO admin_settings (key, value, description, updated_at)
         VALUES ($1, $2, 'Credit pricing v2 (DRAFT): per-action credit costs, packs, overage and caps.', NOW())
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
    )
    .bind(SETTINGS_KEY)
    .bind(value)
    .execute(pool)
    .await?;
    load(pool).await
}

/// The workspace's v2 state, read once per metered action.
#[derive(Debug, Clone)]
pub struct TenantState {
    pub sms_mode: String,
    pub policy_v2: bool,
    pub is_test_account: bool,
    pub daily_ceiling: i64,
    pub plan_slug: String,
    pub overage_enabled: bool,
    pub plan_grant: i64,
    pub balance: i64,
}

pub async fn tenant_state(pool: &PgPool, tenant_id: Uuid) -> Result<TenantState, AppError> {
    let row = sqlx::query(
        "SELECT t.sms_mode, t.credit_policy_v2, t.is_test_account, t.daily_credit_ceiling,
                COALESCE(p.slug, 'free') AS plan_slug,
                COALESCE(p.overage_enabled, false) AS overage_enabled,
                COALESCE((SELECT tp.credit_balance FROM tenant_plans tp
                           WHERE tp.tenant_id = t.id AND tp.status = 'active' LIMIT 1), 0)::bigint AS balance
           FROM tenants t
           LEFT JOIN tenant_plans tp ON tp.tenant_id = t.id AND tp.status = 'active'
           LEFT JOIN plans p ON p.id = tp.plan_id
          WHERE t.id = $1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AppError::NotFound("workspace not found".to_string()))?;

    let plan_grant = sms_wallet::plan_monthly_grant(pool, tenant_id)
        .await
        .unwrap_or(0);

    Ok(TenantState {
        sms_mode: row.get("sms_mode"),
        policy_v2: row.get("credit_policy_v2"),
        is_test_account: row.get("is_test_account"),
        daily_ceiling: i64::from(row.get::<i32, _>("daily_credit_ceiling")),
        plan_slug: row.get("plan_slug"),
        overage_enabled: row.get("overage_enabled"),
        plan_grant,
        balance: row.get("balance"),
    })
}

/// Credits already spent on `day` (UTC) by the workspace — every outcome that moved the balance.
pub async fn daily_used(
    pool: &PgPool,
    tenant_id: Uuid,
    day: chrono::NaiveDate,
) -> Result<i64, AppError> {
    let used: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(credits), 0)::bigint
           FROM credit_usage_events
          WHERE tenant_id = $1 AND day = $2
            AND outcome IN ('charged', 'buffer_used', 'overage')",
    )
    .bind(tenant_id)
    .bind(day)
    .fetch_one(pool)
    .await?;
    Ok(used)
}

/// One metered action's result.
#[derive(Debug, Clone, Serialize)]
pub struct UsageOutcome {
    pub action: String,
    pub units: i64,
    pub cost_per_unit: i64,
    pub credits: i64,
    pub billable: bool,
    /// charged | buffer_used | overage | stopped_zero_credit | free_no_overage |
    /// stopped_daily_ceiling | byok_nonbillable | unlimited | draft_not_applied
    pub outcome: String,
    pub balance_after: i64,
    pub daily_used: i64,
    pub daily_ceiling: i64,
    /// Alert thresholds that fired on this action (80 / 100).
    pub alerts: Vec<i64>,
}

/// The single entry point of the v2 meter: charge `units` of `action` to the workspace.
///
/// `text_back` marks the basic missed-call text-back, the one action that may run on the
/// `caps.textback_buffer_credits` once the balance is spent. `simulated` marks a synthetic test
/// event (no real text or call was sent): the row is recorded with `simulated = true` and the
/// arithmetic is the production one.
///
/// A workspace whose `credit_policy_v2` is false is answered `draft_not_applied` and nothing is
/// debited — that is what keeps a live customer untouched.
#[allow(clippy::too_many_arguments)]
pub async fn charge_usage(
    pool: &PgPool,
    tenant_id: Uuid,
    action: &str,
    units: i64,
    text_back: bool,
    simulated: bool,
    reference: Option<&str>,
    now: DateTime<Utc>,
) -> Result<UsageOutcome, AppError> {
    if units <= 0 {
        return Err(AppError::BadRequest("units must be at least 1".to_string()));
    }
    let pricing = load(pool).await?;
    let cost_per_unit = pricing
        .costs
        .cost_for(action)
        .ok_or_else(|| AppError::BadRequest(format!("unknown credit action '{action}'")))?;
    let st = tenant_state(pool, tenant_id).await?;
    let day = now.date_naive();
    let already = daily_used(pool, tenant_id, day).await?;

    // The live path: only a workspace flagged for the v2 policy is metered. A real (non-simulated)
    // event for any other workspace is answered without writing, without a debit.
    if !st.policy_v2 {
        return Ok(UsageOutcome {
            action: action.to_string(),
            units,
            cost_per_unit,
            credits: 0,
            billable: false,
            outcome: "draft_not_applied".to_string(),
            balance_after: st.balance,
            daily_used: already,
            daily_ceiling: st.daily_ceiling,
            alerts: vec![],
        });
    }

    let the_unit = cost_per_unit * units;

    // (1) own-key (BYOK) workspace: no credits, recorded not billable.
    if st.sms_mode == "own_key" && !pricing.byok_billable {
        record_event(
            pool,
            tenant_id,
            action,
            units,
            0,
            false,
            "byok_nonbillable",
            simulated,
            reference,
            day,
        )
        .await?;
        return Ok(UsageOutcome {
            action: action.to_string(),
            units,
            cost_per_unit,
            credits: 0,
            billable: false,
            outcome: "byok_nonbillable".to_string(),
            balance_after: st.balance,
            daily_used: already,
            daily_ceiling: st.daily_ceiling,
            alerts: vec![],
        });
    }

    // (2) unlimited plan: nothing is metered.
    if st.plan_grant < 0 {
        return Ok(UsageOutcome {
            action: action.to_string(),
            units,
            cost_per_unit,
            credits: 0,
            billable: false,
            outcome: "unlimited".to_string(),
            balance_after: st.balance,
            daily_used: already,
            daily_ceiling: st.daily_ceiling,
            alerts: vec![],
        });
    }

    // (3) guardrails and any other zero-cost action: recorded, never charged.
    if the_unit == 0 {
        record_event(
            pool, tenant_id, action, units, 0, false, "charged", simulated, reference, day,
        )
        .await?;
        return Ok(UsageOutcome {
            action: action.to_string(),
            units,
            cost_per_unit,
            credits: 0,
            billable: false,
            outcome: "charged".to_string(),
            balance_after: st.balance,
            daily_used: already,
            daily_ceiling: st.daily_ceiling,
            alerts: vec![],
        });
    }

    // (4) the daily ceiling: a hard stop, whatever the balance.
    if st.daily_ceiling > 0 && already + the_unit > st.daily_ceiling {
        record_event(
            pool,
            tenant_id,
            action,
            units,
            0,
            false,
            "stopped_daily_ceiling",
            simulated,
            reference,
            day,
        )
        .await?;
        return Ok(UsageOutcome {
            action: action.to_string(),
            units,
            cost_per_unit,
            credits: 0,
            billable: false,
            outcome: "stopped_daily_ceiling".to_string(),
            balance_after: st.balance,
            daily_used: already,
            daily_ceiling: st.daily_ceiling,
            alerts: vec![],
        });
    }

    // (5) decide what pays for it.
    let decision = decide_payment(
        st.balance,
        the_unit,
        text_back,
        st.plan_slug == "free",
        st.overage_enabled,
        pricing.caps.textback_buffer_credits,
    );
    let Some(outcome) = decision else {
        let label = if st.plan_slug == "free" {
            "free_no_overage"
        } else {
            "stopped_zero_credit"
        };
        record_event(
            pool, tenant_id, action, units, 0, false, label, simulated, reference, day,
        )
        .await?;
        return Ok(UsageOutcome {
            action: action.to_string(),
            units,
            cost_per_unit,
            credits: 0,
            billable: false,
            outcome: label.to_string(),
            balance_after: st.balance,
            daily_used: already,
            daily_ceiling: st.daily_ceiling,
            alerts: vec![],
        });
    };

    // (6) debit atomically and write the ledger row.
    let balance_after: Option<i32> = sqlx::query_scalar(
        "UPDATE tenant_plans
            SET credit_balance = credit_balance - $1,
                lifetime_credits = lifetime_credits + $1,
                updated_at = NOW()
          WHERE tenant_id = $2 AND status = 'active'
         RETURNING credit_balance",
    )
    .bind(the_unit as i32)
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?;
    let Some(balance_after) = balance_after else {
        return Err(AppError::Conflict(
            "this workspace has no active plan row to charge".to_string(),
        ));
    };
    let balance_after = i64::from(balance_after);

    let _ = sqlx::query(
        "INSERT INTO credit_transactions
             (tenant_id, amount, balance_after, action, reference_type, reference_id, description)
         VALUES ($1, $2, $3, $4, 'credit_usage', $5, $6)",
    )
    .bind(tenant_id)
    .bind(-the_unit as i32)
    .bind(balance_after as i32)
    .bind(LEDGER_ACTION)
    .bind(action)
    .bind(format!(
        "{units} x {action} at {cost_per_unit} credits ({outcome}){}",
        if simulated { " [simulated]" } else { "" }
    ))
    .execute(pool)
    .await;

    record_event(
        pool, tenant_id, action, units, the_unit, true, outcome, simulated, reference, day,
    )
    .await?;

    // (7) the 80% / 100% alerts: one row per threshold per monthly period.
    let alerts = fire_alerts(pool, tenant_id, st.plan_grant, balance_after, now).await;

    Ok(UsageOutcome {
        action: action.to_string(),
        units,
        cost_per_unit,
        credits: the_unit,
        billable: true,
        outcome: outcome.to_string(),
        balance_after,
        daily_used: already + the_unit,
        daily_ceiling: st.daily_ceiling,
        alerts,
    })
}

/// Who pays for a charge of `credits` out of `balance`? `None` = the action stops.
///
/// Order: the balance pays while it holds the cost; the missed-call text-back alone may run on the
/// buffer once the balance is spent; a plan David marked for overage keeps running past zero —
/// except the Free tier, which never overages. (`caps.zero_credit_stop` is the default rule the
/// screen shows; a plan with overage switched on pays instead of stopping.)
pub fn decide_payment(
    balance: i64,
    credits: i64,
    text_back: bool,
    is_free_plan: bool,
    overage_enabled: bool,
    textback_buffer_credits: i64,
) -> Option<&'static str> {
    if credits <= 0 {
        return Some("charged");
    }
    if balance >= credits {
        return Some("charged");
    }
    if text_back && balance - credits >= -textback_buffer_credits {
        return Some("buffer_used");
    }
    if !is_free_plan && overage_enabled {
        return Some("overage");
    }
    None
}

/// Which alert thresholds this balance has crossed (80 / 100 by default).
///
/// `used_pct` is measured against the monthly grant. A workspace with no grant (pack-only / Free)
/// never alerts on a percentage — there is no month's allowance to be a percentage of.
pub fn alert_thresholds_crossed(grant: i64, balance_after: i64, percentages: &[i64]) -> Vec<i64> {
    if grant <= 0 {
        return Vec::new();
    }
    let used = grant - balance_after;
    let used_pct = used * 100 / grant;
    let mut out: Vec<i64> = percentages
        .iter()
        .copied()
        .filter(|p| *p > 0 && used_pct >= *p)
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Record the alert rows that fired, idempotent per (workspace, period, threshold).
async fn fire_alerts(
    pool: &PgPool,
    tenant_id: Uuid,
    grant: i64,
    balance_after: i64,
    now: DateTime<Utc>,
) -> Vec<i64> {
    let pricing = match load(pool).await {
        Ok(p) => p,
        Err(_) => return Vec::new(),
    };
    let crossed = alert_thresholds_crossed(grant, balance_after, &pricing.caps.alert_percentages);
    if crossed.is_empty() {
        return Vec::new();
    }
    let period = sms_wallet::period_of(now);
    let mut fired = Vec::new();
    for threshold in crossed {
        let inserted: Result<Option<Uuid>, sqlx::Error> = sqlx::query_scalar(
            "INSERT INTO credit_alert_events
                 (tenant_id, period, threshold, balance_after, credits_used, credits_grant)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (tenant_id, period, threshold) DO NOTHING
             RETURNING id",
        )
        .bind(tenant_id)
        .bind(&period)
        .bind(threshold as i32)
        .bind(balance_after as i32)
        .bind((grant - balance_after) as i32)
        .bind(grant as i32)
        .fetch_optional(pool)
        .await;
        match inserted {
            Ok(Some(_)) => fired.push(threshold),
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(%tenant_id, error = %e, "credit alert row could not be written");
            }
        }
    }
    fired
}

#[allow(clippy::too_many_arguments)]
async fn record_event(
    pool: &PgPool,
    tenant_id: Uuid,
    action: &str,
    units: i64,
    credits: i64,
    billable: bool,
    outcome: &str,
    simulated: bool,
    reference: Option<&str>,
    day: chrono::NaiveDate,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO credit_usage_events
             (tenant_id, action, units, credits, billable, outcome, simulated, day, reference)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(tenant_id)
    .bind(action)
    .bind(units as i32)
    .bind(credits as i32)
    .bind(billable)
    .bind(outcome)
    .bind(simulated)
    .bind(day)
    .bind(reference)
    .execute(pool)
    .await?;
    Ok(())
}

// ── add-ons ─────────────────────────────────────────────────────────────────────────────────────

/// One row of the add-on catalogue.
#[derive(Debug, Clone, Serialize)]
pub struct Addon {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    pub price_monthly_cents: i64,
    pub credits_monthly: i64,
    pub unlocks: Vec<String>,
    pub is_draft: bool,
    pub is_active: bool,
    pub sort_order: i64,
    /// How many workspaces hold it (a test account's row is counted too, never hidden).
    pub holders: i64,
    /// Monthly price for an AGENCY client: 20% off the list price (000128).
    pub agency_price_cents: Option<i64>,
    /// TRUE for add-ons only an Agency plan may hold (own domain). 000128.
    pub agency_only: bool,
}

pub async fn list_addons(pool: &PgPool) -> Result<Vec<Addon>, AppError> {
    let rows = sqlx::query(
        "SELECT a.id, a.slug, a.name, a.description, a.price_monthly_cents, a.credits_monthly,
                a.unlocks, a.is_draft, a.is_active, a.sort_order, a.agency_price_cents,
                a.agency_only,
                (SELECT COUNT(*) FROM tenant_addons ta WHERE ta.addon_id = a.id)::bigint AS holders
           FROM plan_addons a
          ORDER BY a.sort_order, a.name",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|r| Addon {
            id: r.get("id"),
            slug: r.get("slug"),
            name: r.get("name"),
            description: r.get("description"),
            price_monthly_cents: i64::from(r.get::<i32, _>("price_monthly_cents")),
            credits_monthly: i64::from(r.get::<i32, _>("credits_monthly")),
            unlocks: r.get("unlocks"),
            is_draft: r.get("is_draft"),
            is_active: r.get("is_active"),
            sort_order: i64::from(r.get::<i32, _>("sort_order")),
            holders: r.get("holders"),
            agency_price_cents: r.get::<Option<i32>, _>("agency_price_cents").map(i64::from),
            agency_only: r.get::<bool, _>("agency_only"),
        })
        .collect())
}

/// Input for creating or editing an add-on.
#[derive(Debug, Clone, Deserialize)]
pub struct AddonInput {
    pub slug: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub price_monthly_cents: Option<i64>,
    pub credits_monthly: Option<i64>,
    pub unlocks: Option<Vec<String>>,
    pub is_active: Option<bool>,
    pub is_draft: Option<bool>,
    pub sort_order: Option<i64>,
}

/// Create an add-on. Always draft (`is_draft = true`) unless the caller says otherwise.
pub async fn create_addon(pool: &PgPool, input: &AddonInput) -> Result<Uuid, AppError> {
    let slug = input
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::BadRequest("slug is required".to_string()))?;
    let name = input
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::BadRequest("name is required".to_string()))?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO plan_addons
             (slug, name, description, price_monthly_cents, credits_monthly, unlocks, is_draft, is_active, sort_order)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         RETURNING id",
    )
    .bind(slug)
    .bind(name)
    .bind(input.description.as_deref())
    .bind((input.price_monthly_cents.unwrap_or(0).max(0)) as i32)
    .bind((input.credits_monthly.unwrap_or(0).max(0)) as i32)
    .bind(input.unlocks.clone().unwrap_or_default())
    .bind(input.is_draft.unwrap_or(true))
    .bind(input.is_active.unwrap_or(false))
    .bind(input.sort_order.unwrap_or(0) as i32)
    .fetch_one(pool)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(ref d) if d.constraint() == Some("plan_addons_slug_key") => {
            AppError::Conflict(format!("an add-on with slug '{slug}' already exists"))
        }
        other => AppError::Internal(other.to_string()),
    })?;
    Ok(id)
}

/// Edit an add-on. Every field is optional; an absent field keeps the stored value.
pub async fn update_addon(pool: &PgPool, id: Uuid, input: &AddonInput) -> Result<(), AppError> {
    let changed = sqlx::query(
        "UPDATE plan_addons
            SET name = COALESCE($2, name),
                description = COALESCE($3, description),
                price_monthly_cents = COALESCE($4, price_monthly_cents),
                credits_monthly = COALESCE($5, credits_monthly),
                unlocks = COALESCE($6, unlocks),
                is_active = COALESCE($7, is_active),
                is_draft = COALESCE($8, is_draft),
                sort_order = COALESCE($9, sort_order),
                updated_at = NOW()
          WHERE id = $1",
    )
    .bind(id)
    .bind(input.name.as_deref())
    .bind(input.description.as_deref())
    .bind(input.price_monthly_cents.map(|v| v.max(0) as i32))
    .bind(input.credits_monthly.map(|v| v.max(0) as i32))
    .bind(input.unlocks.clone())
    .bind(input.is_active)
    .bind(input.is_draft)
    .bind(input.sort_order.map(|v| v as i32))
    .execute(pool)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(AppError::NotFound("add-on not found".to_string()));
    }
    Ok(())
}

/// Attach an add-on to a workspace (a test account for now: `status` defaults to `test`).
pub async fn assign_addon(
    pool: &PgPool,
    tenant_id: Uuid,
    addon_id: Uuid,
    status: &str,
) -> Result<(), AppError> {
    if !["active", "draft", "test", "cancelled"].contains(&status) {
        return Err(AppError::BadRequest(format!(
            "unknown add-on status '{status}'"
        )));
    }
    let exists: Option<Uuid> = sqlx::query_scalar("SELECT id FROM tenants WHERE id = $1")
        .bind(tenant_id)
        .fetch_optional(pool)
        .await?;
    if exists.is_none() {
        return Err(AppError::NotFound("workspace not found".to_string()));
    }
    sqlx::query(
        "INSERT INTO tenant_addons (tenant_id, addon_id, status, is_test)
         VALUES ($1, $2, $3, true)
         ON CONFLICT (tenant_id, addon_id)
         DO UPDATE SET status = EXCLUDED.status, updated_at = NOW()",
    )
    .bind(tenant_id)
    .bind(addon_id)
    .bind(status)
    .execute(pool)
    .await?;
    Ok(())
}

/// The whole operator view: draft document, add-on catalogue, and one workspace's v2 state.
pub async fn admin_view(pool: &PgPool, tenant_id: Option<Uuid>) -> Result<Value, AppError> {
    let pricing = load(pool).await?;
    let addons = list_addons(pool).await?;
    let mut out = json!({
        "draft": pricing.draft,
        "unit": pricing.unit,
        "costs": pricing.costs,
        "byok_billable": pricing.byok_billable,
        "packs": pricing.packs,
        "overage": pricing.overage,
        "caps": pricing.caps,
        "always_included": pricing.always_included,
        "ungated": pricing.ungated,
        "addons": addons,
        // The live values the app reads today, so the screen can show draft-vs-live side by side.
        "live": {
            "packs": sms_wallet::credit_packs(pool).await.unwrap_or_default(),
            "overage": sms_wallet::overage_rates(pool).await,
        },
    });
    if let Some(tid) = tenant_id {
        let st = tenant_state(pool, tid).await?;
        let day = Utc::now().date_naive();
        let used_today = daily_used(pool, tid, day).await.unwrap_or(0);
        let alerts: Vec<Value> = sqlx::query(
            "SELECT period, threshold, balance_after, credits_used, credits_grant, created_at
               FROM credit_alert_events WHERE tenant_id = $1
              ORDER BY created_at DESC LIMIT 20",
        )
        .bind(tid)
        .fetch_all(pool)
        .await?
        .iter()
        .map(|r| {
            json!({
                "period": r.get::<String, _>("period"),
                "threshold": r.get::<i32, _>("threshold"),
                "balance_after": r.get::<Option<i32>, _>("balance_after"),
                "credits_used": r.get::<Option<i32>, _>("credits_used"),
                "credits_grant": r.get::<Option<i32>, _>("credits_grant"),
                "created_at": r.get::<DateTime<Utc>, _>("created_at"),
            })
        })
        .collect();
        let events: Vec<Value> = sqlx::query(
            "SELECT action, units, credits, billable, outcome, simulated, day, created_at
               FROM credit_usage_events WHERE tenant_id = $1
              ORDER BY created_at DESC LIMIT 40",
        )
        .bind(tid)
        .fetch_all(pool)
        .await?
        .iter()
        .map(|r| {
            json!({
                "action": r.get::<String, _>("action"),
                "units": r.get::<i32, _>("units"),
                "credits": r.get::<i32, _>("credits"),
                "billable": r.get::<bool, _>("billable"),
                "outcome": r.get::<String, _>("outcome"),
                "simulated": r.get::<bool, _>("simulated"),
                "day": r.get::<chrono::NaiveDate, _>("day"),
                "created_at": r.get::<DateTime<Utc>, _>("created_at"),
            })
        })
        .collect();
        if let Some(obj) = out.as_object_mut() {
            obj.insert(
                "tenant".to_string(),
                json!({
                    "id": tid,
                    "sms_mode": st.sms_mode,
                    "credit_policy_v2": st.policy_v2,
                    "is_test_account": st.is_test_account,
                    "daily_ceiling": st.daily_ceiling,
                    "plan_slug": st.plan_slug,
                    "plan_grant": st.plan_grant,
                    "balance": st.balance,
                    "overage_enabled": st.overage_enabled,
                    "used_today": used_today,
                    "alerts": alerts,
                    "events": events,
                }),
            );
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approved_per_action_costs() {
        let c = Costs::default();
        assert_eq!(c.text_sent, 1);
        assert_eq!(c.text_received, 1);
        assert_eq!(c.mms_sent, 3);
        assert_eq!(c.call_minute, 1);
        assert_eq!(c.ai_receptionist_minute, 8);
        assert_eq!(c.recording_minute, 1);
        assert_eq!(c.transfer_to_owner, 10);
        assert_eq!(c.callback_attempt, 2);
        assert_eq!(c.voicemail_drop, 2);
        assert_eq!(c.lead_lookup, 1);
        assert_eq!(c.guardrails, 0);
        assert!(c.cost_for("nope").is_none());
    }

    #[test]
    fn approved_packs() {
        let p = CreditPricing::default();
        assert_eq!(p.packs.len(), 3);
        assert_eq!(p.packs[0].price_cents, 1000);
        assert_eq!(p.packs[0].credits, 500);
        assert_eq!(p.packs[1].price_cents, 2500);
        assert_eq!(p.packs[1].credits, 1300);
        assert_eq!(p.packs[2].price_cents, 10000);
        assert_eq!(p.packs[2].credits, 5500);
    }

    #[test]
    fn approved_caps_are_50_and_750() {
        let c = Caps::default();
        assert_eq!(c.textback_buffer_credits, 50);
        assert_eq!(c.daily_ceiling_default, 750);
        assert_eq!(c.alert_percentages, vec![80, 100]);
        assert!(c.zero_credit_stop);
        assert_eq!(c.ai_call_max_minutes, 10);
        assert_eq!(CreditPricing::default().caps, c);
    }

    #[test]
    fn payment_decision_order() {
        // balance pays while it holds the cost
        assert_eq!(
            decide_payment(10, 3, false, false, false, 100),
            Some("charged")
        );
        // spent balance, non text-back action: stops
        assert_eq!(decide_payment(2, 3, false, false, false, 100), None);
        // text-back may run on the 50-credit buffer
        assert_eq!(
            decide_payment(2, 3, true, false, false, 50),
            Some("buffer_used")
        );
        // ...but not past it
        assert_eq!(decide_payment(-48, 3, true, false, false, 50), None);
        // overage only when the plan is marked for it, and never on Free
        assert_eq!(
            decide_payment(0, 3, false, false, true, 100),
            Some("overage")
        );
        assert_eq!(decide_payment(0, 3, false, true, true, 100), None);
        assert_eq!(decide_payment(0, 3, false, false, false, 100), None);
    }

    #[test]
    fn alerts_cross_at_80_and_100() {
        // 1,500 grant: 1,200 spent = 80%
        assert_eq!(alert_thresholds_crossed(1500, 300, &[80, 100]), vec![80]);
        assert_eq!(alert_thresholds_crossed(1500, 0, &[80, 100]), vec![80, 100]);
        assert_eq!(
            alert_thresholds_crossed(1500, 1500, &[80, 100]),
            Vec::<i64>::new()
        );
        assert_eq!(
            alert_thresholds_crossed(0, 0, &[80, 100]),
            Vec::<i64>::new()
        );
    }
}
