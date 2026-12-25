//! SMS credit wallet — the ONE place that decides how a text message is paid for in this app.
//!
//! Muse bus seq 9484 (David 2026-12-25): bring MissedCall Respondr onto the SAME SMS credits model
//! IncentiveSwift shipped the same day (kanban t_3695b751, Prime's spec), reusing the plan
//! entitlement this app already has.
//!
//! A workspace texts EITHER with MissedCall's Telnyx account (metered, `tenants.sms_mode =
//! 'credits'`) OR with its own Telnyx key (`provider_keys`, mode `'own_key'` — their bill, credits
//! untouched):
//!
//! * 1 credit = 1 text message.
//! * The monthly grant is the plan's own entitlement: `features::plan_credit_allowance`
//!   (`included_credits` + `bonus_credits`, resolved through `feature_limits` first). `-1` is the
//!   fleet's unlimited sentinel (Enterprise), `0`/absent means the plan grants none, `N` grants N.
//!   Nothing here hard-codes an amount.
//! * Unused credits roll over, but the balance never exceeds [`ROLLOVER_CAP_MONTHS`] months of grant
//!   (2 x grant). Going over the cap is recorded on the ledger as a 0-credit grant row.
//! * A credit is taken atomically BEFORE the provider call and refunded if the provider refuses the
//!   text — a refused text is never billed, and two texts racing for the last credit cannot both win.
//! * An empty wallet refuses with one plain sentence ([`NO_CREDITS_SENTENCE`]).
//!
//! The grant is LAZY and CATCHES UP: [`ensure_monthly_grant`] grants every month since the last
//! recorded grant, up to this month, capping the balance at each step. That is the same balance a
//! monthly cron that never missed a tick would produce, so nothing depends on a scheduler being
//! alive; the cron is a convenience (`POST /api/v1/admin/sms/credits/run-grants`).
//!
//! Ledger actions owned by this module: [`GRANT_ACTION`], [`SEND_ACTION`], [`REFUND_ACTION`] in
//! `credit_transactions` (migrations/000120).

use chrono::{DateTime, Datelike, TimeZone, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::AppError;

/// One text message costs one credit.
pub const SMS_COST: i32 = 1;
/// Unused credits carry forward, but never more than this many months of grant.
pub const ROLLOVER_CAP_MONTHS: i32 = 2;

pub const GRANT_ACTION: &str = "sms_credit_grant";
pub const SEND_ACTION: &str = "sms_send";
pub const REFUND_ACTION: &str = "sms_refund";

/// The plain refusal when a credits-mode wallet is empty. ONE constant so the API, the send path
/// and the console screen print the same sentence.
pub const NO_CREDITS_SENTENCE: &str =
    "You have run out of text credits — top up or connect your own Telnyx account.";

/// `own_key` mode with no key stored on the workspace.
pub const NO_KEY_SENTENCE: &str =
    "Connect your own Telnyx account to send texts, or switch back to MissedCall credits on the Plan & Billing screen.";

/// The fraction of the monthly grant below which a low-balance alert fires, as a whole percent.
/// Same default IncentiveSwift shipped (commit 47b55be7, kanban t_3695b751 follow-on).
pub const ALERT_FRACTION_PERCENT: i64 = 20;

/// The alert threshold when the plan grants no monthly credits (pack-only / Free = 0): 10 credits.
pub const PACK_ONLY_ALERT_THRESHOLD: i64 = 10;

/// The default alert threshold for a monthly grant: 20% of the grant, at least 1 credit.
pub fn default_alert_threshold(grant: i64) -> i64 {
    if grant > 0 {
        (grant * ALERT_FRACTION_PERCENT / 100).max(1)
    } else {
        PACK_ONLY_ALERT_THRESHOLD
    }
}

/// The low-balance banner sentence — ONE function so the API and the console print the same words.
/// The number is the live balance, and the sentence never names the platform's provider: it names
/// the customer's OWN account as the alternative.
pub fn low_balance_banner(balance: i64) -> String {
    if balance == 1 {
        "You have 1 text credit left. Buy a pack, connect your own account, or wait for next month's grant."
            .to_string()
    } else {
        format!(
            "You have {balance} text credits left. Buy a pack, connect your own account, or wait for next month's grant."
        )
    }
}

/// The modes a workspace can be in (`tenants.sms_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayMode {
    Credits,
    OwnKey,
}

impl PayMode {
    pub fn as_str(self) -> &'static str {
        match self {
            PayMode::Credits => "credits",
            PayMode::OwnKey => "own_key",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PayMode::Credits => "MissedCall credits",
            PayMode::OwnKey => "My own Telnyx key",
        }
    }
}

// ── months ───────────────────────────────────────────────────────────────────────────────────────

/// `YYYY-MM` (UTC) — the ledger reference_id of a monthly grant row.
pub fn period_of(t: DateTime<Utc>) -> String {
    format!("{:04}-{:02}", t.year(), t.month())
}

fn parse_period(p: &str) -> Option<(i32, u32)> {
    let (y, m) = p.split_once('-')?;
    let y: i32 = y.parse().ok()?;
    let m: u32 = m.parse().ok()?;
    if !(1..=12).contains(&m) || !(2000..=2200).contains(&y) {
        return None;
    }
    Some((y, m))
}

/// The month after `p` as `YYYY-MM`.
fn next_period(p: &str) -> Option<String> {
    let (y, m) = parse_period(p)?;
    if m == 12 {
        Some(format!("{:04}-01", y + 1))
    } else {
        Some(format!("{:04}-{:02}", y, m + 1))
    }
}

/// First instant of the following month, UTC — when the next monthly grant lands.
pub fn next_grant_at(now: DateTime<Utc>) -> DateTime<Utc> {
    let (y, m) = if now.month() == 12 {
        (now.year() + 1, 1)
    } else {
        (now.year(), now.month() + 1)
    };
    Utc.with_ymd_and_hms(y, m, 1, 0, 0, 0)
        .single()
        .unwrap_or(now)
}

fn month_start(now: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0)
        .single()
        .unwrap_or(now)
}

// ── the plan's monthly grant (DATA) ──────────────────────────────────────────────────────────────

/// The plan's monthly credit grant for this workspace, straight from the entitlement model the
/// Admin console writes (`features::plan_credit_allowance`). -1 unlimited, 0 none, N credits.
pub async fn plan_monthly_grant(pool: &PgPool, tenant_id: Uuid) -> Result<i64, AppError> {
    Ok(crate::features::plan_credit_allowance(pool, tenant_id)
        .await?
        .unwrap_or(0))
}

/// Rollover cap in credits: 2 months of grant. 0 when the grant is unlimited or absent.
pub fn rollover_cap(grant: i64) -> i64 {
    if grant > 0 {
        grant * ROLLOVER_CAP_MONTHS as i64
    } else {
        0
    }
}

// ── the monthly grant ────────────────────────────────────────────────────────────────────────────

/// Credit every monthly grant that is due and not yet recorded, up to and including `now`'s month.
///
/// Idempotent by construction: the ledger's partial unique index
/// (`credit_transactions_sms_grant_uidx`, one row per workspace per month) decides a grant has
/// already happened, and the balance update happens ONLY for the row that actually inserted.
///
/// FIRST RUN ON AN EXISTING WORKSPACE: every workspace was seated with the plan's `included_credits`
/// as a one-off balance (signup, plan seating, the operator's assign-plan door) and has no grant
/// ledger rows yet. That balance IS this month's grant, so the first run records it as a 0-credit
/// baseline row for the current month instead of adding a second month on top: a free workspace
/// holding its 50 starter credits ends up with 50, not 100. Workspaces at 0 get the normal grant.
///
/// Returns the credits added.
pub async fn ensure_monthly_grant(
    pool: &PgPool,
    tenant_id: Uuid,
    now: DateTime<Utc>,
) -> Result<i64, AppError> {
    let grant = plan_monthly_grant(pool, tenant_id).await?;
    if grant <= 0 {
        // -1 = unlimited (nothing to grant, never runs out) | 0 = the plan includes none.
        return Ok(0);
    }
    let cap = rollover_cap(grant);
    let period = period_of(now);

    let last: Option<String> = sqlx::query_scalar(
        "SELECT max(reference_id) FROM credit_transactions
          WHERE tenant_id = $1 AND action = $2",
    )
    .bind(tenant_id)
    .bind(GRANT_ACTION)
    .fetch_one(pool)
    .await?;

    let mut due: Vec<String> = Vec::new();
    match last {
        None => {
            let balance: i64 = sqlx::query_scalar(
                "SELECT COALESCE(credit_balance, 0)::bigint FROM tenant_plans
                  WHERE tenant_id = $1 AND status = 'active' LIMIT 1",
            )
            .bind(tenant_id)
            .fetch_optional(pool)
            .await?
            .unwrap_or(0);
            if balance > 0 {
                // Baseline: this workspace already holds its first month's credits.
                let already = std::cmp::min(balance, cap.max(grant));
                let _ = sqlx::query(
                    "INSERT INTO credit_transactions
                         (tenant_id, amount, balance_after, action, reference_type, reference_id, description)
                     VALUES ($1, 0, $2, $3, 'period', $4, $5)
                     ON CONFLICT DO NOTHING",
                )
                .bind(tenant_id)
                .bind(balance as i32)
                .bind(GRANT_ACTION)
                .bind(&period)
                .bind(format!(
                    "plan grant {period} already held as the seated balance ({} credits)",
                    already
                ))
                .execute(pool)
                .await?;
                return Ok(0);
            }
            due.push(period.clone());
        }
        Some(l) => {
            // Every month after the last recorded grant, up to and including this one.
            let mut cursor = l;
            while let Some(next) = next_period(&cursor) {
                if next > period {
                    break;
                }
                due.push(next.clone());
                cursor = next;
            }
        }
    }

    let mut added = 0i64;
    for p in due {
        let balance: i64 = sqlx::query_scalar(
            "SELECT COALESCE(credit_balance, 0)::bigint FROM tenant_plans
              WHERE tenant_id = $1 AND status = 'active' LIMIT 1",
        )
        .bind(tenant_id)
        .fetch_optional(pool)
        .await?
        .unwrap_or(0);

        let target = std::cmp::min(balance + grant, cap);
        let add = (target - balance).max(0);
        let capped = add < grant;

        // The insert decides: if this month's row exists the balance is NOT touched.
        let inserted: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO credit_transactions
                 (tenant_id, amount, balance_after, action, reference_type, reference_id, description)
             VALUES ($1, $2, $3, $4, 'period', $5, $6)
             ON CONFLICT DO NOTHING
             RETURNING id",
        )
        .bind(tenant_id)
        .bind(add as i32)
        .bind(target as i32)
        .bind(GRANT_ACTION)
        .bind(&p)
        .bind(if capped {
            format!("monthly plan grant {p} ({} credits, capped at {}x the grant)", add, ROLLOVER_CAP_MONTHS)
        } else {
            format!("monthly plan grant {p} ({} credits)", add)
        })
        .fetch_optional(pool)
        .await?;

        if inserted.is_some() {
            sqlx::query(
                "UPDATE tenant_plans
                    SET credit_balance = $1, updated_at = NOW()
                  WHERE tenant_id = $2 AND status = 'active'",
            )
            .bind(target as i32)
            .bind(tenant_id)
            .execute(pool)
            .await?;
            added += add;
        }
    }

    Ok(added)
}

// ── charging a text ──────────────────────────────────────────────────────────────────────────────

pub enum ChargeOutcome {
    Charged {
        balance_after: i64,
    },
    /// The plan is unlimited (`included_credits = -1`): no balance is touched.
    Unlimited,
}

/// Take ONE credit for one text, atomically. `Err(AppError::Conflict)` carries the plain refusal
/// sentence when the wallet is empty.
///
/// The condition lives in the UPDATE: a row is returned only when a credit was really there to
/// spend, so "no credit" moves nothing and two texts racing for the last credit cannot both win.
pub async fn charge_text(
    pool: &PgPool,
    tenant_id: Uuid,
    to: &str,
) -> Result<ChargeOutcome, AppError> {
    let grant = plan_monthly_grant(pool, tenant_id).await?;
    if grant < 0 {
        return Ok(ChargeOutcome::Unlimited);
    }

    if let Err(e) = ensure_monthly_grant(pool, tenant_id, Utc::now()).await {
        tracing::warn!(error = %e, %tenant_id, "monthly text-credit grant could not be applied before a send");
    }

    let balance_after: Option<i32> = sqlx::query_scalar(
        "UPDATE tenant_plans
            SET credit_balance = credit_balance - $1,
                lifetime_credits = lifetime_credits + $1,
                updated_at = NOW()
          WHERE tenant_id = $2
            AND status = 'active'
            AND credit_balance >= $1
         RETURNING credit_balance",
    )
    .bind(SMS_COST)
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?;

    let Some(balance_after) = balance_after else {
        return Err(AppError::Conflict(NO_CREDITS_SENTENCE.to_string()));
    };

    let _ = sqlx::query(
        "INSERT INTO credit_transactions
             (tenant_id, amount, balance_after, action, reference_type, reference_id, description)
         VALUES ($1, $2, $3, $4, 'sms', $5, $6)",
    )
    .bind(tenant_id)
    .bind(-SMS_COST)
    .bind(balance_after)
    .bind(SEND_ACTION)
    .bind(to)
    .bind(format!("1 text message to {to}"))
    .execute(pool)
    .await;

    // The debit may have just crossed the low-balance threshold. Fire the once-per-period email if
    // so. A failure here is logged and swallowed: an alert problem must never block a text.
    if let Err(e) = maybe_alert_low_balance(pool, tenant_id, balance_after as i64).await {
        tracing::warn!(%tenant_id, error = %e, "low-balance alert check failed after a charge");
    }

    Ok(ChargeOutcome::Charged {
        balance_after: balance_after as i64,
    })
}

/// Give the credit back when the provider refused the text. Returns the balance restored to.
pub async fn refund_text(
    pool: &PgPool,
    tenant_id: Uuid,
    to: &str,
    reason: &str,
) -> Result<i64, AppError> {
    let balance_after: Option<i32> = sqlx::query_scalar(
        "UPDATE tenant_plans
            SET credit_balance = credit_balance + $1,
                lifetime_credits = GREATEST(lifetime_credits - $1, 0),
                updated_at = NOW()
          WHERE tenant_id = $2
         RETURNING credit_balance",
    )
    .bind(SMS_COST)
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?;

    let balance_after = balance_after.unwrap_or(0);
    let _ = sqlx::query(
        "INSERT INTO credit_transactions
             (tenant_id, amount, balance_after, action, reference_type, reference_id, description)
         VALUES ($1, $2, $3, $4, 'sms', $5, $6)",
    )
    .bind(tenant_id)
    .bind(SMS_COST)
    .bind(balance_after)
    .bind(REFUND_ACTION)
    .bind(to)
    .bind(format!(
        "refund: the provider refused the text to {to} ({})",
        reason.chars().take(160).collect::<String>()
    ))
    .execute(pool)
    .await;

    Ok(balance_after as i64)
}

// ── mode + own key ───────────────────────────────────────────────────────────────────────────────

/// The workspace's chosen texting mode (`tenants.sms_mode`). Unknown values read as `credits`.
pub async fn sms_mode(pool: &PgPool, tenant_id: Uuid) -> Result<PayMode, AppError> {
    let mode: Option<String> = sqlx::query_scalar("SELECT sms_mode FROM tenants WHERE id = $1")
        .bind(tenant_id)
        .fetch_optional(pool)
        .await?;
    Ok(match mode.as_deref() {
        Some("own_key") => PayMode::OwnKey,
        _ => PayMode::Credits,
    })
}

/// Does the workspace hold its own active Telnyx credential?
pub async fn has_own_key(pool: &PgPool, tenant_id: Uuid) -> Result<bool, AppError> {
    crate::handlers::telephony::tenant_has_own_provider(
        pool,
        tenant_id,
        crate::handlers::telephony::TelephonyProvider::Telnyx,
    )
    .await
}

/// True when a text to this workspace is metered against the MissedCall credit wallet: its mode is
/// `credits` (the default). An `own_key` workspace pays its own provider.
pub async fn is_metered(pool: &PgPool, tenant_id: Uuid) -> bool {
    matches!(sms_mode(pool, tenant_id).await, Ok(PayMode::Credits))
}

/// True when a text costs a credit. A carrier-required keyword confirmation (STOP/HELP/START,
/// `compliance_reply = true`) is never billed — every other text is.
///
/// Parity with IncentiveSwift's fix (41ee0be3): the confirmation must reach a person on an empty
/// wallet, so the charge step is skipped for it whichever workspace owns the number it leaves from.
pub fn text_is_billable(compliance_reply: bool) -> bool {
    !compliance_reply
}

// ── low-balance alerts (kanban t_3a2fd1c5) ──────────────────────────────────────────────────────

/// The workspace's effective alert threshold: its own override (`tenants.sms_alert_threshold`), or
/// the default (20% of the monthly grant, or 10 credits when the plan grants none). `grant` is the
/// value `plan_monthly_grant` already resolved.
pub async fn alert_threshold_for(
    pool: &PgPool,
    tenant_id: Uuid,
    grant: i64,
) -> Result<i64, AppError> {
    let overridden: Option<i32> =
        sqlx::query_scalar("SELECT sms_alert_threshold FROM tenants WHERE id = $1")
            .bind(tenant_id)
            .fetch_optional(pool)
            .await?
            .flatten();
    Ok(overridden
        .map(i64::from)
        .unwrap_or_else(|| default_alert_threshold(grant)))
}

/// Fire the once-per-period low-balance email when a credits-mode workspace is at or below its
/// threshold. Returns true when THIS call claimed the period (whether or not a recipient existed).
///
/// Idempotency is the `tenants.sms_alert_sent_period` claim: the UPDATE below sets the current
/// `YYYY-MM` only when it differs, and only the call that actually changed the row sends. Two
/// readers racing for the first email both observe the claim and exactly one sends — never a
/// second on every text. The email goes through the app's own mail path and never names the
/// platform's provider (the body says "connect your own account", the customer's own bill).
pub async fn maybe_alert_low_balance(
    pool: &PgPool,
    tenant_id: Uuid,
    balance: i64,
) -> Result<bool, AppError> {
    // BYO-key mode is never alerted: the workspace pays its own provider bill, its balance here is
    // untouched, so "low balance" would be a lie about money it never holds.
    if sms_mode(pool, tenant_id).await? != PayMode::Credits {
        return Ok(false);
    }
    let grant = plan_monthly_grant(pool, tenant_id).await?;
    // Unlimited plans never run low.
    if grant < 0 {
        return Ok(false);
    }
    let threshold = alert_threshold_for(pool, tenant_id, grant).await?;
    // At or below threshold, but still holding at least one credit: the EMPTY wallet has its own
    // refusal sentence and needs no email. The 1-credit state IS the last-text warning.
    if balance > threshold || balance < 1 {
        return Ok(false);
    }

    let period = period_of(Utc::now());
    let claimed: Option<Uuid> = sqlx::query_scalar(
        "UPDATE tenants
            SET sms_alert_sent_period = $2, updated_at = now()
          WHERE id = $1 AND (sms_alert_sent_period IS DISTINCT FROM $2)
          RETURNING id",
    )
    .bind(tenant_id)
    .bind(&period)
    .fetch_optional(pool)
    .await?;

    if claimed.is_none() {
        return Ok(false);
    }

    // The workspace's own admin is the person to tell (the same recipient choice the plan-change
    // mail makes): the tier/allowance belongs to them.
    let who: Option<(String, String)> = sqlx::query_as(
        "SELECT email, COALESCE(NULLIF(btrim(name), ''), '') FROM users \
          WHERE tenant_id = $1 AND btrim(email) <> '' \
          ORDER BY (role = 'admin') DESC, created_at ASC LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await
    .unwrap_or(None);
    let Some((to, name)) = who else {
        return Ok(true);
    };

    let vars = serde_json::json!({
        "name": name,
        "balance": balance,
        "threshold": threshold,
    });
    // The period is already claimed; a send failure is logged, not retried (an error here must
    // never turn into a storm of retries, and record_last_send already wrote an honest history row).
    if let Err(e) =
        crate::email::send_template_email(pool, tenant_id, &to, "sms_low_balance", &vars).await
    {
        tracing::warn!(%tenant_id, error = %e, "low-balance SMS alert email failed");
    }
    Ok(true)
}

/// Is this workspace allowed to text at all right now (a yes/no check for the inbound-call gate:
/// it spends NOTHING — the charge happens on the send)?
pub async fn can_text(pool: &PgPool, tenant_id: Uuid) -> Result<bool, AppError> {
    if sms_mode(pool, tenant_id).await? == PayMode::OwnKey {
        return has_own_key(pool, tenant_id).await;
    }
    let grant = plan_monthly_grant(pool, tenant_id).await?;
    if grant < 0 {
        return Ok(true);
    }
    let balance: i64 = sqlx::query_scalar(
        "SELECT COALESCE(credit_balance, 0)::bigint FROM tenant_plans
          WHERE tenant_id = $1 AND status = 'active' LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?
    .unwrap_or(0);
    Ok(balance >= SMS_COST as i64)
}

// ── the console screen's read ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize)]
pub struct LedgerLine {
    pub created_at: DateTime<Utc>,
    pub action: String,
    pub amount: i32,
    pub balance_after: i32,
    pub description: Option<String>,
}

/// One `credit_transactions` row as the wallet read selects it.
type LedgerRow = (DateTime<Utc>, String, i32, i32, Option<String>);

/// Everything the Texting panel (and any API caller) needs, in one read.
#[derive(Debug, Clone, serde::Serialize)]
pub struct WalletSummary {
    pub mode: String,
    pub mode_label: String,
    pub balance: i64,
    /// The plan's monthly grant: -1 unlimited, 0 none, N credits.
    pub monthly_grant: i64,
    pub unlimited: bool,
    pub rollover_cap: i64,
    pub this_month_used: i64,
    pub granted_this_month: i64,
    pub next_grant_at: String,
    /// What the next monthly grant will add if nothing is spent in between.
    pub next_grant_amount: i64,
    pub period: String,
    pub own_key_connected: bool,
    pub platform_ready: bool,
    pub can_text: bool,
    /// The plain sentence shown instead of a text when this workspace cannot send one.
    pub refusal: Option<String>,
    /// The threshold at which the low-balance banner shows: the workspace's own value, or the
    /// default (20% of the monthly grant; 10 credits when the plan grants none).
    pub alert_threshold: i64,
    /// The workspace's own threshold when it has set one; null means the default is in force.
    pub alert_threshold_override: Option<i32>,
    /// True when the low-balance banner is showing: credits mode, metered, at/below the threshold.
    pub below_threshold: bool,
    /// The exact banner sentence, or null when no banner is due. Never shown in BYO-key mode.
    pub low_balance_banner: Option<String>,
    pub last_charged_at: Option<DateTime<Utc>>,
    pub recent: Vec<LedgerLine>,
}

/// Read the wallet: catch up the monthly grant, then report balance, usage, the grant, the cap and
/// whether the workspace can text right now.
pub async fn wallet_summary(
    pool: &PgPool,
    tenant_id: Uuid,
    now: DateTime<Utc>,
) -> Result<WalletSummary, AppError> {
    if let Err(e) = ensure_monthly_grant(pool, tenant_id, now).await {
        tracing::warn!(error = %e, "monthly text-credit grant could not be applied on read");
    }

    let mode = sms_mode(pool, tenant_id).await?;
    let balance: i64 = sqlx::query_scalar(
        "SELECT COALESCE(credit_balance, 0)::bigint FROM tenant_plans
          WHERE tenant_id = $1 AND status = 'active' LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?
    .unwrap_or(0);

    let grant = plan_monthly_grant(pool, tenant_id).await?;
    let unlimited = grant < 0;
    let cap = rollover_cap(grant);
    let period = period_of(now);
    let month_start_at = month_start(now);

    // The low-balance threshold (kanban t_3a2fd1c5): the workspace's own value if it set one, else
    // the default. Read here so the banner, the threshold editor and the email all agree.
    let alert_threshold_override: Option<i32> =
        sqlx::query_scalar("SELECT sms_alert_threshold FROM tenants WHERE id = $1")
            .bind(tenant_id)
            .fetch_optional(pool)
            .await?
            .flatten();
    let alert_threshold = alert_threshold_override
        .map(i64::from)
        .unwrap_or_else(|| default_alert_threshold(grant));
    // A wallet read is a crossing point too: a workspace that lands at/below its threshold without a
    // send in between still gets its one alert for the month (the period claim is the idempotency).
    if let Err(e) = maybe_alert_low_balance(pool, tenant_id, balance).await {
        tracing::warn!(error = %e, "low-balance alert check failed on the wallet read");
    }
    // BYO-key mode is silent: the workspace pays its own provider bill, its balance here is
    // untouched. Unlimited plans never run low. Zero credits has its own refusal sentence.
    let below_threshold =
        mode == PayMode::Credits && !unlimited && balance >= 1 && balance <= alert_threshold;
    let low_balance_banner = if below_threshold {
        Some(low_balance_banner(balance))
    } else {
        None
    };

    let this_month_used: i64 = sqlx::query_scalar(
        "SELECT COALESCE(-SUM(amount), 0)::bigint FROM credit_transactions
          WHERE tenant_id = $1 AND action = $2 AND created_at >= $3",
    )
    .bind(tenant_id)
    .bind(SEND_ACTION)
    .bind(month_start_at)
    .fetch_one(pool)
    .await?;

    let granted_this_month: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(amount), 0)::bigint FROM credit_transactions
          WHERE tenant_id = $1 AND action = $2 AND reference_id = $3",
    )
    .bind(tenant_id)
    .bind(GRANT_ACTION)
    .bind(&period)
    .fetch_one(pool)
    .await?;

    let own_key_connected = has_own_key(pool, tenant_id).await?;
    let platform_ready = crate::handlers::telnyx_handler::get_telnyx_config(pool)
        .await
        .ok()
        .flatten()
        .map(|c| {
            let key = !c.api_key.trim().is_empty();
            let profile = c
                .messaging_profile_id
                .as_deref()
                .map(str::trim)
                .map(|p| !p.is_empty())
                .unwrap_or(false);
            key && profile
        })
        .unwrap_or(false);
    let next_grant_amount = if grant > 0 {
        std::cmp::min(grant, (cap - balance).max(0))
    } else {
        0
    };

    // Can this workspace text right now? and if not, the one plain sentence it reads instead.
    let (can_text, refusal) = if mode == PayMode::OwnKey {
        if own_key_connected {
            (true, None)
        } else {
            (false, Some(NO_KEY_SENTENCE.to_string()))
        }
    } else if !platform_ready {
        (
            false,
            Some(
                "Texting is not switched on for this installation yet. Please contact support."
                    .to_string(),
            ),
        )
    } else if unlimited || balance >= SMS_COST as i64 {
        (true, None)
    } else {
        (false, Some(NO_CREDITS_SENTENCE.to_string()))
    };

    let last_charged_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT max(created_at) FROM credit_transactions WHERE tenant_id = $1 AND action = $2",
    )
    .bind(tenant_id)
    .bind(SEND_ACTION)
    .fetch_one(pool)
    .await?;

    let recent_rows: Vec<LedgerRow> = sqlx::query_as(
        "SELECT created_at, action, amount, balance_after, description
           FROM credit_transactions
          WHERE tenant_id = $1 AND action IN ($2, $3, $4)
          ORDER BY created_at DESC
          LIMIT 8",
    )
    .bind(tenant_id)
    .bind(GRANT_ACTION)
    .bind(SEND_ACTION)
    .bind(REFUND_ACTION)
    .fetch_all(pool)
    .await?;

    let recent = recent_rows
        .into_iter()
        .map(
            |(created_at, action, amount, balance_after, description)| LedgerLine {
                created_at,
                action,
                amount,
                balance_after,
                description,
            },
        )
        .collect();

    Ok(WalletSummary {
        mode: mode.as_str().to_string(),
        mode_label: mode.label().to_string(),
        balance,
        monthly_grant: grant,
        unlimited,
        rollover_cap: cap,
        this_month_used,
        granted_this_month,
        next_grant_at: next_grant_at(now).to_rfc3339(),
        next_grant_amount,
        period,
        own_key_connected,
        platform_ready,
        can_text,
        refusal,
        alert_threshold,
        alert_threshold_override,
        below_threshold,
        low_balance_banner,
        last_charged_at,
        recent,
    })
}

// ── paid credit packs, overage rates, the operator's grant (David 2026-12-25) ───────────────────

/// The ledger action for a one-off credit purchase (a paid pack). NOT a grant: no rollover cap.
pub const PURCHASE_ACTION: &str = "sms_credit_purchase";
/// The ledger action for credits an operator adds by hand (the admin console's grant control).
pub const ADMIN_ADJUST_ACTION: &str = "admin_adjust";

/// One paid credit pack, from `admin_settings.sms_credit_packs` — DATA the operator edits, never
/// code. `price_cents` is the whole pack price (a 500-credit pack at $0.02/credit is 1000).
#[derive(Debug, Clone, serde::Serialize)]
pub struct CreditPack {
    pub id: String,
    pub label: String,
    pub credits: i32,
    pub price_cents: i64,
}

/// The packs offered on Plan & Billing. Empty when the operator has configured none.
pub async fn credit_packs(pool: &PgPool) -> Result<Vec<CreditPack>, String> {
    let value: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT value FROM admin_settings WHERE key = 'sms_credit_packs'")
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("credit pack read failed: {e}"))?;

    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    if let Some(packs) = value.get("packs").and_then(|p| p.as_array()) {
        for p in packs {
            let id = p
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let label = p
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let credits = p.get("credits").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let price_cents = p.get("price_cents").and_then(|v| v.as_i64()).unwrap_or(0);
            if !id.is_empty() && credits > 0 && price_cents > 0 {
                out.push(CreditPack {
                    id,
                    label,
                    credits,
                    price_cents,
                });
            }
        }
    }
    Ok(out)
}

/// The approved overage rates in cents: (per extra text credit, per extra call minute). Reads
/// `admin_settings.sms_overage`; the approved defaults are $0.02 and $0.03.
pub async fn overage_rates(pool: &PgPool) -> (i64, i64) {
    let value: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT value FROM admin_settings WHERE key = 'sms_overage'")
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    let text = value
        .as_ref()
        .and_then(|v| v.get("text_credit_cents"))
        .and_then(|v| v.as_i64())
        .unwrap_or(2);
    let call = value
        .as_ref()
        .and_then(|v| v.get("call_minute_cents"))
        .and_then(|v| v.as_i64())
        .unwrap_or(3);
    (text, call)
}

/// Add `amount` credits to a workspace on the operator's authority — NO rollover cap, and ONE
/// ledger row (`admin_adjust`) naming the operator. Returns the new balance.
///
/// The workspace's plan row is created on the cheapest ACTIVE plan when it has none (the same
/// rule `admin_handler::add_credits` has always used: a grant is not a purchase).
pub async fn admin_grant_credits(
    pool: &PgPool,
    tenant_id: Uuid,
    amount: i32,
    admin_user_id: Uuid,
    admin_email: &str,
    note: &str,
) -> Result<i32, String> {
    if amount <= 0 {
        return Err("Amount must be positive".to_string());
    }
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| format!("admin grant tx failed: {e}"))?;

    let updated: Option<i32> = sqlx::query_scalar(
        "UPDATE tenant_plans \
            SET credit_balance = credit_balance + $1, lifetime_credits = lifetime_credits + $1, \
                updated_at = NOW() \
          WHERE tenant_id = $2 \
      RETURNING credit_balance",
    )
    .bind(amount)
    .bind(tenant_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| format!("admin grant balance write failed: {e}"))?;

    let new_balance = match updated {
        Some(b) => b,
        None => {
            let plan: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM plans WHERE is_active = true \
                  ORDER BY price_monthly ASC NULLS LAST, sort_order ASC, name ASC LIMIT 1",
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| format!("admin grant plan lookup failed: {e}"))?;
            let Some(plan_id) = plan else {
                return Err("No plans exist. Create a plan first.".to_string());
            };
            let bal: i32 = sqlx::query_scalar(
                "INSERT INTO tenant_plans \
                     (tenant_id, plan_id, credit_balance, lifetime_credits, status, billing_cycle) \
                 VALUES ($1, $2, $3, $3, 'active', 'manual') RETURNING credit_balance",
            )
            .bind(tenant_id)
            .bind(plan_id)
            .bind(amount)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| format!("admin grant seat write failed: {e}"))?;
            bal
        }
    };

    let note = note.trim();
    let description = if note.is_empty() {
        format!(
            "Admin credit grant by {admin_email}: {amount} text credit(s) added. Balance is now {new_balance}."
        )
    } else {
        format!(
            "Admin credit grant by {admin_email}: {amount} text credit(s) added \u{2014} {note}. Balance is now {new_balance}."
        )
    };

    sqlx::query(
        "INSERT INTO credit_transactions \
            (tenant_id, amount, balance_after, action, reference_type, reference_id, description) \
         VALUES ($1, $2, $3, $4, 'admin_grant', $5, $6)",
    )
    .bind(tenant_id)
    .bind(amount)
    .bind(new_balance)
    .bind(ADMIN_ADJUST_ACTION)
    .bind(admin_user_id.to_string())
    .bind(&description)
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("admin grant ledger write failed: {e}"))?;

    tx.commit()
        .await
        .map_err(|e| format!("admin grant commit failed: {e}"))?;
    Ok(new_balance)
}

/// Complete a paid credit-pack purchase: add the credits with NO rollover cap and write the
/// `sms_credit_purchase` ledger row. Idempotent by `reference` (the provider session id): a second
/// call for the same session answers `Ok(None)` and adds nothing.
pub async fn complete_credit_pack(
    pool: &PgPool,
    tenant_id: Uuid,
    credits: i32,
    reference: &str,
) -> Result<Option<i32>, String> {
    if credits <= 0 {
        return Err("credit pack credits must be positive".to_string());
    }
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| format!("credit pack tx failed: {e}"))?;

    let already: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM credit_transactions \
          WHERE tenant_id = $1 AND action = $2 AND reference_id = $3 LIMIT 1",
    )
    .bind(tenant_id)
    .bind(PURCHASE_ACTION)
    .bind(reference)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| format!("credit pack idempotency read failed: {e}"))?;
    if already.is_some() {
        tx.rollback().await.ok();
        return Ok(None);
    }

    let new_balance: Option<i32> = sqlx::query_scalar(
        "UPDATE tenant_plans \
            SET credit_balance = credit_balance + $1, lifetime_credits = lifetime_credits + $1, \
                updated_at = NOW() \
          WHERE tenant_id = $2 \
      RETURNING credit_balance",
    )
    .bind(credits)
    .bind(tenant_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| format!("credit pack balance write failed: {e}"))?;

    let Some(new_balance) = new_balance else {
        tx.rollback().await.ok();
        return Err("this workspace has no plan row to credit".to_string());
    };

    sqlx::query(
        "INSERT INTO credit_transactions \
            (tenant_id, amount, balance_after, action, reference_type, reference_id, description) \
         VALUES ($1, $2, $3, $4, 'credit_pack', $5, $6)",
    )
    .bind(tenant_id)
    .bind(credits)
    .bind(new_balance)
    .bind(PURCHASE_ACTION)
    .bind(reference)
    .bind(format!(
        "Bought {credits} text credits \u{2014} a one-off purchase, not part of the monthly grant."
    ))
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("credit pack ledger write failed: {e}"))?;

    tx.commit()
        .await
        .map_err(|e| format!("credit pack commit failed: {e}"))?;
    Ok(Some(new_balance))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grant_period_is_utc_year_month() {
        let t = Utc.with_ymd_and_hms(2026, 12, 25, 19, 0, 0).unwrap();
        assert_eq!(period_of(t), "2026-12");
    }

    #[test]
    fn the_next_period_rolls_the_year() {
        assert_eq!(next_period("2026-12").as_deref(), Some("2027-01"));
        assert_eq!(next_period("2026-01").as_deref(), Some("2026-02"));
        assert_eq!(next_period("nope"), None);
    }

    #[test]
    fn the_rollover_cap_is_two_months_of_grant() {
        assert_eq!(rollover_cap(50), 100);
        assert_eq!(rollover_cap(0), 0);
        assert_eq!(rollover_cap(-1), 0);
    }

    #[test]
    fn the_next_grant_is_the_first_of_next_month() {
        let t = Utc.with_ymd_and_hms(2026, 12, 25, 19, 0, 0).unwrap();
        let next = next_grant_at(t);
        assert_eq!(period_of(next), "2027-01");
        assert_eq!(next.day(), 1);
    }

    #[test]
    fn the_default_alert_threshold_is_twenty_percent_of_the_grant() {
        assert_eq!(default_alert_threshold(50), 10);
        assert_eq!(default_alert_threshold(10), 2);
        // A tiny grant still gets a threshold of at least one credit, never zero.
        assert_eq!(default_alert_threshold(1), 1);
        // Unlimited (-1) never alerts; a pack-only / no-grant plan falls back to 10 credits.
        assert_eq!(default_alert_threshold(-1), 10);
        assert_eq!(default_alert_threshold(0), 10);
    }

    #[test]
    fn a_carrier_keyword_confirmation_is_never_billable() {
        // STOP/HELP/START confirmations answer a message the person just sent (the carrier's own
        // customer-care exemption) and the law requires them, so they are never charged — they must
        // still reach a person on an empty wallet. Parity with IncentiveSwift 41ee0be3.
        assert!(!text_is_billable(true));
        assert!(text_is_billable(false));
    }

    #[test]
    fn the_banner_sentence_is_the_exact_pattern_and_never_names_the_provider() {
        assert_eq!(
            low_balance_banner(13),
            "You have 13 text credits left. Buy a pack, connect your own account, or wait for next month's grant."
        );
        // The last-text warning keeps the same sentence with the singular noun.
        assert_eq!(
            low_balance_banner(1),
            "You have 1 text credit left. Buy a pack, connect your own account, or wait for next month's grant."
        );
        for n in [1, 2, 10, 13] {
            assert!(!low_balance_banner(n).to_lowercase().contains("telnyx"));
        }
    }
}
