//! Agency plan limits, the client cap and the super-admin override.
//!
//! Kanban t_c311b10d · Duet entry 01MAWPQ4P1JKJ61N5W3M5JR0VY (notes 174/175/176/179/181).
//!
//! The three Agency plans (agency-1 / agency-2 / agency-3, migration 000128) are DRAFT rows:
//! every number here is read from the plan the workspace holds (`tenant_plans` → `plans`) and
//! nothing here sells, charges or bills. A super-admin override (`admin_overrides`, David only)
//! lifts one account's limits; the effective value is resolved in ONE place — [`effective_limits`]
//! — so the gate the client-cap check uses and the number the screens print cannot diverge.
use crate::error::AppError;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Longest client cap any plan may honestly carry before the next tier must be chosen.
pub const AGENCY_TOP_TIER_CONTACT: &str = "contact SwiftSoftware";

#[derive(Debug, Clone)]
pub struct AgencyLimits {
    pub plan_slug: Option<String>,
    pub plan_name: Option<String>,
    pub is_agency_plan: bool,
    pub max_client_accounts: Option<i64>,
    pub max_domains: Option<i64>,
    pub included_credits: i64,
    pub line_fee_credits: i64,
    pub setup_credits: i64,
    pub daily_client_ceiling: i64,
    pub override_active: bool,
    pub override_reason: Option<String>,
}

fn json_i64(v: &serde_json::Value, key: &str) -> Option<i64> {
    v.get(key).and_then(|x| x.as_i64())
}

/// The workspace's plan (may be absent for a tenant with no active plan row).
async fn plan_row(
    pool: &PgPool,
    tenant_id: Uuid,
) -> Result<
    Option<(
        String,
        String,
        bool,
        Option<i32>,
        Option<i32>,
        serde_json::Value,
    )>,
    AppError,
> {
    let row = sqlx::query(
        "SELECT p.slug, p.name, p.is_agency_plan, p.max_client_accounts, p.max_domains, \
                COALESCE(p.features, '{}'::jsonb) AS features \
           FROM tenant_plans tp JOIN plans p ON p.id = tp.plan_id \
          WHERE tp.tenant_id = $1 AND tp.status = 'active' \
          ORDER BY tp.created_at DESC LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| {
        (
            r.try_get::<String, _>("slug").unwrap_or_default(),
            r.try_get::<String, _>("name").unwrap_or_default(),
            r.try_get::<bool, _>("is_agency_plan").unwrap_or(false),
            r.try_get::<Option<i32>, _>("max_client_accounts")
                .ok()
                .flatten(),
            r.try_get::<Option<i32>, _>("max_domains").ok().flatten(),
            r.try_get::<serde_json::Value, _>("features")
                .unwrap_or(serde_json::Value::Null),
        )
    }))
}

/// The one active override for this workspace (if any). `admin_overrides` is RLS-scoped to the
/// tenant, so this reads the caller's own override under a tenant session and any override under
/// `service_scope`.
pub async fn active_override(
    pool: &PgPool,
    tenant_id: Uuid,
) -> Result<Option<serde_json::Value>, AppError> {
    let row = sqlx::query(
        "SELECT id, client_cap, max_domains, monthly_credit_cap, daily_credit_ceiling, \
                plan_features, reason, set_by_email, set_by_role, updated_at, created_at \
           FROM admin_overrides \
          WHERE tenant_id = $1 AND is_active = true \
          ORDER BY updated_at DESC LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| {
        serde_json::json!({
            "id": r.try_get::<Uuid, _>("id").ok().map(|u| u.to_string()),
            "client_cap": r.try_get::<Option<i32>, _>("client_cap").ok().flatten(),
            "max_domains": r.try_get::<Option<i32>, _>("max_domains").ok().flatten(),
            "monthly_credit_cap": r.try_get::<Option<i32>, _>("monthly_credit_cap").ok().flatten(),
            "daily_credit_ceiling": r.try_get::<Option<i32>, _>("daily_credit_ceiling").ok().flatten(),
            "plan_features": r.try_get::<Option<serde_json::Value>, _>("plan_features").ok().flatten(),
            "reason": r.try_get::<String, _>("reason").unwrap_or_default(),
            "set_by_email": r.try_get::<Option<String>, _>("set_by_email").ok().flatten(),
            "set_by_role": r.try_get::<Option<String>, _>("set_by_role").ok().flatten(),
            "created_at": r.try_get::<chrono::DateTime<chrono::Utc>, _>("created_at").ok(),
            "updated_at": r.try_get::<chrono::DateTime<chrono::Utc>, _>("updated_at").ok(),
        })
    }))
}

/// Effective limits = the plan's numbers, then the active override on top.
pub async fn effective_limits(pool: &PgPool, tenant_id: Uuid) -> Result<AgencyLimits, AppError> {
    let plan = plan_row(pool, tenant_id).await?;
    let (slug, name, is_agency_plan, max_clients, max_domains, features) = match plan {
        Some(p) => p,
        None => (
            String::new(),
            String::new(),
            false,
            None,
            None,
            serde_json::Value::Null,
        ),
    };
    let mut lim = AgencyLimits {
        plan_slug: if slug.is_empty() { None } else { Some(slug) },
        plan_name: if name.is_empty() { None } else { Some(name) },
        is_agency_plan,
        max_client_accounts: max_clients.map(|v| v as i64),
        max_domains: max_domains.map(|v| v as i64),
        included_credits: json_i64(&features, "included_credits").unwrap_or(0),
        line_fee_credits: json_i64(&features, "client_line_fee_credits").unwrap_or(750),
        setup_credits: json_i64(&features, "client_setup_credits").unwrap_or(1100),
        daily_client_ceiling: json_i64(&features, "client_daily_credit_ceiling").unwrap_or(750),
        override_active: false,
        override_reason: None,
    };

    if let Some(ov) = active_override(pool, tenant_id).await? {
        lim.override_active = true;
        lim.override_reason = ov
            .get("reason")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        if let Some(v) = ov.get("client_cap").and_then(|v| v.as_i64()) {
            lim.max_client_accounts = Some(v);
        }
        if let Some(v) = ov.get("max_domains").and_then(|v| v.as_i64()) {
            lim.max_domains = Some(v);
        }
        if let Some(v) = ov.get("daily_credit_ceiling").and_then(|v| v.as_i64()) {
            lim.daily_client_ceiling = v;
        }
    }
    Ok(lim)
}

/// How many clients the agency holds right now. Active + paused count; an archived (removed)
/// client does not — a plan cannot be down-graded below this number.
pub async fn client_count(pool: &PgPool, tenant_id: Uuid) -> Result<i64, AppError> {
    let n: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM agency_clients WHERE tenant_id = $1 AND status <> 'archived'",
    )
    .bind(tenant_id)
    .fetch_one(pool)
    .await?;
    Ok(n)
}

/// The next Agency tier above `slug` (by max_client_accounts), if one exists.
async fn next_agency_plan(
    pool: &PgPool,
    slug: &str,
) -> Result<Option<serde_json::Value>, AppError> {
    let row = sqlx::query(
        "SELECT p.slug, p.name, p.price_monthly::float8 AS price_monthly, p.max_client_accounts, \
                COALESCE((p.features->>'included_credits')::int, 0) AS included_credits \
           FROM plans p \
          WHERE p.is_agency_plan \
            AND p.max_client_accounts > \
                COALESCE((SELECT max_client_accounts FROM plans WHERE slug = $1), 0) \
          ORDER BY p.max_client_accounts ASC LIMIT 1",
    )
    .bind(slug)
    .fetch_optional(pool)
    .await;
    match row {
        Ok(Some(r)) => Ok(Some(serde_json::json!({
            "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
            "name": r.try_get::<String, _>("name").unwrap_or_default(),
            "price_monthly": r.try_get::<f64, _>("price_monthly").unwrap_or(0.0),
            "max_client_accounts": r.try_get::<Option<i32>, _>("max_client_accounts").ok().flatten(),
        }))),
        Ok(None) => Ok(None),
        Err(_) => Ok(None),
    }
}

/// The refusal the client roster answers when the plan's client cap is reached:
/// `402 Payment Required` with a machine-readable offer the console renders in-app.
pub async fn cap_offer(pool: &PgPool, tenant_id: Uuid) -> Result<serde_json::Value, AppError> {
    let lim = effective_limits(pool, tenant_id).await?;
    let count = client_count(pool, tenant_id).await?;
    let cap = lim.max_client_accounts.unwrap_or(0);
    let slug = lim.plan_slug.clone().unwrap_or_default();
    let next = next_agency_plan(pool, &slug).await?;
    let top = next.is_none();
    let message = if top {
        format!(
            "You have reached {} client accounts on {} — {}.",
            cap,
            lim.plan_name
                .clone()
                .unwrap_or_else(|| "your Agency plan".to_string()),
            AGENCY_TOP_TIER_CONTACT
        )
    } else {
        format!(
            "You have reached {} client accounts on {}.",
            cap,
            lim.plan_name
                .clone()
                .unwrap_or_else(|| "your Agency plan".to_string())
        )
    };
    Ok(serde_json::json!({
        "code": "agency_client_cap",
        "at_cap": true,
        "count": count,
        "cap": cap,
        "plan_slug": lim.plan_slug,
        "plan_name": lim.plan_name,
        "override_active": lim.override_active,
        "cta": if top { "contact" } else { "upgrade" },
        "cta_label": if top { AGENCY_TOP_TIER_CONTACT.to_string() } else { "Your plan is bigger than your client count".to_string() },
        "next_plan": next,
        "message": message,
        "error": message,
    }))
}

/// Append one row to the platform audit trail (who / when / why).
#[allow(clippy::too_many_arguments)]
pub async fn write_audit(
    pool: &PgPool,
    tenant_id: Option<Uuid>,
    actor_id: Option<Uuid>,
    actor_email: Option<&str>,
    actor_role: Option<&str>,
    action: &str,
    target_type: &str,
    target_id: Option<&str>,
    before: Option<&serde_json::Value>,
    after: Option<&serde_json::Value>,
    reason: Option<&str>,
) -> Result<Uuid, AppError> {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO admin_audit_log \
             (tenant_id, actor_id, actor_email, actor_role, action, target_type, target_id, \
              before, after, reason) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING id",
    )
    .bind(tenant_id)
    .bind(actor_id)
    .bind(actor_email)
    .bind(actor_role)
    .bind(action)
    .bind(target_type)
    .bind(target_id)
    .bind(before)
    .bind(after)
    .bind(reason)
    .fetch_one(pool)
    .await?;
    Ok(id)
}
