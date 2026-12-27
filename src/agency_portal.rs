//! agency_portal — the host wiring of the Agency plan's client portal (kanban t_f35a94f4,
//! Duet 01MAWPQ4P1JKJ61N5W3M5JR0VY note 175).
//!
//! The portal itself is tested crate code in `crates/respondr-voice-text/src/portal` over the
//! 000129 tables: branded login page, analytics-only client dashboard wired to the campaigns
//! analytics (`reports::client_dashboard`), PDF/CSV reports over the agency's chosen metrics, the
//! invite + sign-in + monthly-report emails on the agency's own domain, team roles
//! (owner/manager/read-only), per-client monthly credit caps, the activity log, the DNS check and
//! the on-demand TLS allow-list. What was missing was the host side — nothing mounted it. This
//! module is that wiring:
//!
//! - [`PgPortalStore`]: `PortalStore` against the 000129 tables. The columns the host's own Agency
//!   settings tab (000128 `agency_settings`) already owns — logo, colours, support email, report
//!   metrics, the client credit cap (`agency_clients.monthly_credit_cap`), the super-admin
//!   override (`admin_overrides`) — are bridged, so the two screens read and write ONE value.
//! - [`HostBilling`]: the agency's tier from `plans.is_agency_plan` (000128 draft rows) and its
//!   credit balance from `tenant_plans.credit_balance`.
//! - [`OutboxMailer`]: TEST MODE. Every client email is captured in `portal_mail_outbox` (000131)
//!   and nothing is sent — no real mail leaves this box until David turns a real mailer on.
//! - [`mount`]: merges the crate router when `RESPONDR_VOICE_TEXT` and the crate switch
//!   `agency_portal` are both on (the crate's own two-switch rule).
//! - [`spawn_agency_charger`]: the credit charging job — 1,100 credits once per new client and
//!   750 credits per active client per month off the AGENCY's balance (credits only, no card, no
//!   processor object), plus the $10/mo extra-domain add-on written as a DRAFT invoice line in
//!   `agency_addon_charges`.
//!
//! OFF unless both switches are on, exactly like the rest of the voice + texting crate.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Datelike, Utc};
use serde::de::DeserializeOwned;
use serde::Serialize;
use sqlx::{PgPool, Row};

use respondr_voice_text::campaigns::CampaignServices;
use respondr_voice_text::portal::routes::AgencyMember;
use respondr_voice_text::portal::store::PortalStore;
use respondr_voice_text::portal::{
    AgencyBilling, AgencyPlan, AuditEntry, ClientCap, CreditBalance, CreditPack, DohDns,
    DomainStatus, LimitOverride, NotifySettings, PortalConfig, PortalDomain, PortalEmail,
    PortalMailer, PortalServices, PortalSettings, PortalToken, PortalUser, TeamMember, TokenKind,
    METRICS,
};
use respondr_voice_text::{Error, Feature};

use crate::config::Claims;
use crate::state::AppState;

type R<T> = std::result::Result<T, Error>;

fn se(err: sqlx::Error) -> Error {
    Error::Store(err.to_string())
}

fn js<T: Serialize>(v: &T) -> R<String> {
    serde_json::to_string(v).map_err(|e| Error::Store(e.to_string()))
}

fn kind_str(k: TokenKind) -> &'static str {
    match k {
        TokenKind::Link => "link",
        TokenKind::Session => "session",
    }
}

fn is_hex_color(v: &str) -> bool {
    let t = v.trim();
    t.len() == 7 && t.starts_with('#') && t[1..].chars().all(|c| c.is_ascii_hexdigit())
}

fn status_str(d: DomainStatus) -> &'static str {
    match d {
        DomainStatus::Pending => "pending",
        DomainStatus::Verified => "verified",
    }
}

// ── the store ────────────────────────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct PgPortalStore {
    pub pool: PgPool,
}

impl PgPortalStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn rows<T: DeserializeOwned, S: AsRef<str>>(&self, sql: &str, binds: &[S]) -> R<Vec<T>> {
        let mut q = sqlx::query(sql);
        for b in binds {
            q = q.bind(b.as_ref().to_string());
        }
        let rows = q.fetch_all(&self.pool).await.map_err(se)?;
        rows.iter()
            .map(|r| {
                let s: String = r.try_get("data").map_err(se)?;
                serde_json::from_str(&s).map_err(|e| Error::Store(e.to_string()))
            })
            .collect()
    }

    async fn exec<S: AsRef<str>>(&self, sql: &str, binds: &[S]) -> R<()> {
        let mut q = sqlx::query(sql);
        for b in binds {
            q = q.bind(b.as_ref().to_string());
        }
        q.execute(&self.pool).await.map_err(se)?;
        Ok(())
    }

    /// The agency's display name: the crate's `respondr_agencies` row, else the host workspace.
    async fn agency_name(&self, agency_id: &str) -> R<String> {
        let a: Option<String> =
            sqlx::query_scalar("SELECT name FROM respondr_agencies WHERE id = $1")
                .bind(agency_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(se)?;
        if let Some(n) = a {
            if !n.trim().is_empty() {
                return Ok(n);
            }
        }
        let n: Option<String> =
            sqlx::query_scalar("SELECT name FROM tenants WHERE id = $1::text::uuid")
                .bind(agency_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(se)?;
        Ok(n.unwrap_or_else(|| "Agency".to_string()))
    }

    /// The overlapping columns the host Agency settings tab (000128) owns.
    async fn host_settings(
        &self,
        agency_id: &str,
    ) -> R<
        Option<(
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Vec<String>,
        )>,
    > {
        let r = sqlx::query(
            "SELECT logo_url, primary_color, accent_color, support_email, report_fields::text AS rf \
               FROM agency_settings WHERE tenant_id = $1::text::uuid",
        )
        .bind(agency_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(se)?;
        let Some(r) = r else { return Ok(None) };
        let rf: Vec<String> = r
            .try_get::<String, _>("rf")
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Ok(Some((
            r.try_get::<Option<String>, _>("logo_url").ok().flatten(),
            r.try_get::<Option<String>, _>("primary_color")
                .ok()
                .flatten(),
            r.try_get::<Option<String>, _>("accent_color")
                .ok()
                .flatten(),
            r.try_get::<Option<String>, _>("support_email")
                .ok()
                .flatten(),
            rf,
        )))
    }

    fn default_settings(&self, agency_id: &str, display_name: String) -> PortalSettings {
        PortalSettings {
            agency_id: agency_id.to_string(),
            display_name,
            logo_url: None,
            favicon_url: None,
            primary_color: "#1f4fd1".into(),
            accent_color: "#0f8a7a".into(),
            background_color: "#f6f7f9".into(),
            support_email: None,
            support_phone: None,
            email_from_name: None,
            login_message: None,
            visible_metrics: METRICS
                .iter()
                .filter(|(k, _)| *k != "opted_out")
                .map(|(k, _)| (*k).to_string())
                .collect(),
            monthly_report_day: 1,
            notify: NotifySettings::default(),
            updated_at: Utc::now(),
            powered_by: true,
        }
    }
}

#[async_trait]
impl PortalStore for PgPortalStore {
    async fn get_settings(&self, a: &str) -> R<Option<PortalSettings>> {
        let mut s: Option<PortalSettings> = self
            .rows(
                "SELECT data::text AS data FROM respondr_portal_settings WHERE agency_id = $1",
                &[a],
            )
            .await?
            .pop();
        // The host's own Agency settings tab writes the same values into `agency_settings`
        // (000128): overlay them so a change made on either screen shows on the other.
        if let Some((logo, primary, accent, support, rf)) = self.host_settings(a).await? {
            let mut out = match s.take() {
                Some(x) => x,
                None => self.default_settings(a, self.agency_name(a).await?),
            };
            if logo.is_some() {
                out.logo_url = logo;
            }
            if let Some(p) = primary.filter(|p| is_hex_color(p)) {
                out.primary_color = p;
            }
            if let Some(p) = accent.filter(|p| is_hex_color(p)) {
                out.accent_color = p;
            }
            if support.is_some() {
                out.support_email = support;
            }
            if !rf.is_empty() {
                // The host Agency settings tab (000128) names its metrics with its own wording;
                // the portal's metric keys are the crate's. Translate so the agency's choice
                // carries across: replies -> replied, bookings -> booked, message_answers ->
                // campaigns (which messages get answers = results by campaign).
                let alias = |k: &str| -> String {
                    match k {
                        "replies" => "replied".to_string(),
                        "bookings" => "booked".to_string(),
                        "message_answers" => "campaigns".to_string(),
                        other => other.to_string(),
                    }
                };
                let known: Vec<String> = METRICS.iter().map(|(k, _)| (*k).to_string()).collect();
                let mut picked: Vec<String> = Vec::new();
                for k in rf {
                    let k = alias(&k);
                    if known.contains(&k) && !picked.contains(&k) {
                        picked.push(k);
                    }
                }
                if !picked.is_empty() {
                    out.visible_metrics = picked;
                }
            }
            s = Some(out);
        }
        Ok(s)
    }

    async fn save_settings(&self, s: &PortalSettings) -> R<()> {
        self.exec(
            "INSERT INTO respondr_portal_settings (agency_id, data) VALUES ($1, $2::jsonb) \
             ON CONFLICT (agency_id) DO UPDATE SET data = excluded.data",
            &[s.agency_id.clone(), js(s)?],
        )
        .await?;
        // Mirror the columns the host Agency settings tab reads.
        let rf =
            serde_json::to_string(&s.visible_metrics).map_err(|e| Error::Store(e.to_string()))?;
        self.exec(
            "INSERT INTO agency_settings \
                 (tenant_id, logo_url, primary_color, accent_color, support_email, report_fields, updated_at) \
             VALUES ($1::text::uuid, NULLIF($2, ''), $3, $4, NULLIF($5, ''), $6::jsonb, NOW()) \
             ON CONFLICT (tenant_id) DO UPDATE SET logo_url = excluded.logo_url, \
                 primary_color = excluded.primary_color, accent_color = excluded.accent_color, \
                 support_email = excluded.support_email, report_fields = excluded.report_fields, \
                 updated_at = NOW()",
            &[
                s.agency_id.clone(),
                s.logo_url.clone().unwrap_or_default(),
                s.primary_color.clone(),
                s.accent_color.clone(),
                s.support_email.clone().unwrap_or_default(),
                rf,
            ],
        )
        .await
    }

    async fn domains_for(&self, a: &str) -> R<Vec<PortalDomain>> {
        self.rows(
            "SELECT data::text AS data FROM respondr_portal_domains WHERE agency_id = $1 ORDER BY host",
            &[a],
        )
        .await
    }

    async fn domain_by_host(&self, h: &str) -> R<Option<PortalDomain>> {
        Ok(self
            .rows(
                "SELECT data::text AS data FROM respondr_portal_domains WHERE host = $1",
                &[h],
            )
            .await?
            .pop())
    }

    async fn save_domain(&self, d: &PortalDomain) -> R<()> {
        self.exec(
            "INSERT INTO respondr_portal_domains (host, agency_id, data) VALUES ($1, $2, $3::jsonb) \
             ON CONFLICT (host) DO UPDATE SET data = excluded.data",
            &[d.host.clone(), d.agency_id.clone(), js(d)?],
        )
        .await?;
        // Mirror the primary domain onto the host Agency settings tab's own column.
        self.exec(
            "INSERT INTO agency_settings (tenant_id, custom_domain, custom_domain_status, updated_at) \
             VALUES ($1::text::uuid, $2, $3, NOW()) \
             ON CONFLICT (tenant_id) DO UPDATE SET custom_domain = excluded.custom_domain, \
                 custom_domain_status = excluded.custom_domain_status, updated_at = NOW()",
            &[d.agency_id.clone(), d.host.clone(), status_str(d.status).to_string()],
        )
        .await
    }

    async fn delete_domain(&self, h: &str) -> R<()> {
        let agency: Option<String> = sqlx::query_scalar(
            "DELETE FROM respondr_portal_domains WHERE host = $1 RETURNING agency_id",
        )
        .bind(h)
        .fetch_optional(&self.pool)
        .await
        .map_err(se)?;
        if let Some(a) = agency {
            self.exec(
                "UPDATE agency_settings SET custom_domain = NULL, custom_domain_status = 'draft', \
                        updated_at = NOW() \
                  WHERE tenant_id = $1::text::uuid AND lower(custom_domain) = lower($2)",
                &[a.as_str(), h],
            )
            .await?;
        }
        Ok(())
    }

    async fn users_for(&self, a: &str) -> R<Vec<PortalUser>> {
        self.rows(
            "SELECT data::text AS data FROM respondr_portal_users WHERE agency_id = $1 ORDER BY email",
            &[a],
        )
        .await
    }

    async fn report_users(&self) -> R<Vec<PortalUser>> {
        Ok(self
            .rows::<PortalUser, &str>(
                "SELECT data::text AS data FROM respondr_portal_users ORDER BY id",
                &[],
            )
            .await?
            .into_iter()
            .filter(|u| u.monthly_report && !u.disabled)
            .collect())
    }

    async fn get_user(&self, id: &str) -> R<Option<PortalUser>> {
        Ok(self
            .rows(
                "SELECT data::text AS data FROM respondr_portal_users WHERE id = $1",
                &[id],
            )
            .await?
            .pop())
    }

    async fn user_by_email(&self, a: &str, em: &str) -> R<Option<PortalUser>> {
        Ok(self
            .rows(
                "SELECT data::text AS data FROM respondr_portal_users WHERE agency_id = $1 AND lower(email) = lower($2)",
                &[a, em],
            )
            .await?
            .pop())
    }

    async fn save_user(&self, u: &PortalUser) -> R<()> {
        self.exec(
            "INSERT INTO respondr_portal_users (id, agency_id, email, data) VALUES ($1, $2, $3, $4::jsonb) \
             ON CONFLICT (id) DO UPDATE SET email = excluded.email, data = excluded.data",
            &[u.id.clone(), u.agency_id.clone(), u.email.clone(), js(u)?],
        )
        .await
    }

    async fn delete_user(&self, id: &str) -> R<()> {
        self.exec("DELETE FROM respondr_portal_users WHERE id = $1", &[id])
            .await
    }

    async fn save_token(&self, t: &PortalToken) -> R<()> {
        self.exec(
            "INSERT INTO respondr_portal_tokens (hash, user_id, kind, created_at, expires_at, data) \
             VALUES ($1, $2, $3, $4, $5, $6::jsonb) \
             ON CONFLICT (hash) DO UPDATE SET data = excluded.data",
            &[
                t.hash.clone(),
                t.user_id.clone(),
                kind_str(t.kind).to_string(),
                t.created_at.to_rfc3339(),
                t.expires_at.to_rfc3339(),
                js(t)?,
            ],
        )
        .await
    }

    async fn get_token(&self, h: &str) -> R<Option<PortalToken>> {
        Ok(self
            .rows(
                "SELECT data::text AS data FROM respondr_portal_tokens WHERE hash = $1",
                &[h],
            )
            .await?
            .pop())
    }

    async fn take_token(&self, h: &str, k: TokenKind) -> R<Option<PortalToken>> {
        let r = sqlx::query(
            "DELETE FROM respondr_portal_tokens WHERE hash = $1 AND kind = $2 \
             RETURNING data::text AS data",
        )
        .bind(h)
        .bind(kind_str(k))
        .fetch_optional(&self.pool)
        .await
        .map_err(se)?;
        r.map(|r| {
            let s: String = r.try_get("data").map_err(se)?;
            serde_json::from_str(&s).map_err(|e| Error::Store(e.to_string()))
        })
        .transpose()
    }

    async fn delete_token(&self, h: &str) -> R<()> {
        self.exec("DELETE FROM respondr_portal_tokens WHERE hash = $1", &[h])
            .await
    }

    async fn delete_tokens_for(&self, u: &str) -> R<()> {
        self.exec(
            "DELETE FROM respondr_portal_tokens WHERE user_id = $1",
            &[u],
        )
        .await
    }

    async fn links_since(&self, u: &str, since: DateTime<Utc>) -> R<usize> {
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM respondr_portal_tokens \
              WHERE user_id = $1 AND kind = 'link' AND created_at >= $2",
        )
        .bind(u)
        .bind(since.to_rfc3339())
        .fetch_one(&self.pool)
        .await
        .map_err(se)?;
        Ok(n as usize)
    }

    async fn get_override(&self, a: &str) -> R<Option<LimitOverride>> {
        let own: Option<LimitOverride> = self
            .rows(
                "SELECT data::text AS data FROM respondr_agency_overrides WHERE agency_id = $1",
                &[a],
            )
            .await?
            .pop();
        if own.is_some() {
            return Ok(own);
        }
        // The super-admin override built for the admin console (000128 `admin_overrides`) is the
        // same decision; bridge a complete row so the portal's limits agree with the console's.
        let r = sqlx::query(
            "SELECT client_cap, max_domains, reason, set_by_email, created_at \
               FROM admin_overrides \
              WHERE tenant_id = $1::text::uuid AND is_active \
                AND client_cap IS NOT NULL AND max_domains IS NOT NULL \
              ORDER BY created_at DESC LIMIT 1",
        )
        .bind(a)
        .fetch_optional(&self.pool)
        .await
        .map_err(se)?;
        Ok(r.map(|r| LimitOverride {
            agency_id: a.to_string(),
            max_clients: r
                .try_get::<Option<i32>, _>("client_cap")
                .ok()
                .flatten()
                .unwrap_or(0)
                .max(0) as u32,
            max_domains: r
                .try_get::<Option<i32>, _>("max_domains")
                .ok()
                .flatten()
                .unwrap_or(0)
                .max(0) as u32,
            reason: r.try_get::<String, _>("reason").unwrap_or_default(),
            set_by: r
                .try_get::<Option<String>, _>("set_by_email")
                .ok()
                .flatten()
                .unwrap_or_else(|| "platform admin".to_string()),
            at: r
                .try_get::<DateTime<Utc>, _>("created_at")
                .unwrap_or_else(|_| Utc::now()),
            hide_powered_by: false,
        }))
    }

    async fn save_override(&self, o: &LimitOverride) -> R<()> {
        self.exec(
            "INSERT INTO respondr_agency_overrides (agency_id, data) VALUES ($1, $2::jsonb) \
             ON CONFLICT (agency_id) DO UPDATE SET data = excluded.data",
            &[o.agency_id.clone(), js(o)?],
        )
        .await
    }

    async fn members_for(&self, a: &str) -> R<Vec<TeamMember>> {
        self.rows(
            "SELECT data::text AS data FROM respondr_agency_members WHERE agency_id = $1 ORDER BY email",
            &[a],
        )
        .await
    }

    async fn get_member(&self, a: &str, em: &str) -> R<Option<TeamMember>> {
        Ok(self
            .rows(
                "SELECT data::text AS data FROM respondr_agency_members \
                  WHERE agency_id = $1 AND lower(email) = lower($2)",
                &[a, em],
            )
            .await?
            .pop())
    }

    async fn save_member(&self, m: &TeamMember) -> R<()> {
        self.exec(
            "INSERT INTO respondr_agency_members (agency_id, email, data) VALUES ($1, $2, $3::jsonb) \
             ON CONFLICT (agency_id, email) DO UPDATE SET data = excluded.data",
            &[m.agency_id.clone(), m.email.clone(), js(m)?],
        )
        .await
    }

    async fn delete_member(&self, a: &str, em: &str) -> R<()> {
        self.exec(
            "DELETE FROM respondr_agency_members WHERE agency_id = $1 AND lower(email) = lower($2)",
            &[a, em],
        )
        .await
    }

    async fn add_audit(&self, x: &AuditEntry) -> R<()> {
        self.exec(
            "INSERT INTO respondr_agency_audit (id, agency_id, at, data) VALUES ($1, $2, $3, $4::jsonb)",
            &[x.id.clone(), x.agency_id.clone(), x.at.to_rfc3339(), js(x)?],
        )
        .await
    }

    async fn audit(&self, a: &str, limit: usize) -> R<Vec<AuditEntry>> {
        self.rows(
            "SELECT data::text AS data FROM respondr_agency_audit WHERE agency_id = $1 \
             ORDER BY at DESC LIMIT $2::int",
            &[a.to_string(), limit.to_string()],
        )
        .await
    }

    async fn get_cap(&self, tenant_id: &str) -> R<Option<ClientCap>> {
        // The client's monthly credit cap is the host's own column (000128).
        let r = sqlx::query(
            "SELECT tenant_id::text AS agency_id, monthly_credit_cap FROM agency_clients \
              WHERE id = $1::text::uuid AND monthly_credit_cap IS NOT NULL",
        )
        .bind(tenant_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(se)?;
        Ok(r.map(|r| ClientCap {
            tenant_id: tenant_id.to_string(),
            agency_id: r.get::<String, _>("agency_id"),
            monthly_credits: r
                .try_get::<Option<i32>, _>("monthly_credit_cap")
                .ok()
                .flatten()
                .unwrap_or(0)
                .max(0) as u32,
        }))
    }

    async fn save_cap(&self, c: &ClientCap) -> R<()> {
        let done = sqlx::query(
            "UPDATE agency_clients SET monthly_credit_cap = $2::int, updated_at = NOW() \
              WHERE id = $1::text::uuid",
        )
        .bind(&c.tenant_id)
        .bind(c.monthly_credits as i32)
        .execute(&self.pool)
        .await
        .map_err(se)?;
        if done.rows_affected() == 0 {
            return Err(Error::NotFound(format!("client {}", c.tenant_id)));
        }
        Ok(())
    }

    async fn delete_cap(&self, tenant_id: &str) -> R<()> {
        self.exec(
            "UPDATE agency_clients SET monthly_credit_cap = NULL, updated_at = NOW() \
              WHERE id = $1::text::uuid",
            &[tenant_id],
        )
        .await
    }
}

// ── billing: the plan and the credit balance ──────────────────────────────────────────────────

pub struct HostBilling {
    pub pool: PgPool,
}

#[async_trait]
impl AgencyBilling for HostBilling {
    async fn plan(&self, agency_id: &str) -> R<Option<AgencyPlan>> {
        let r = sqlx::query(
            "SELECT p.slug, p.name, p.max_client_accounts, p.max_domains \
               FROM tenant_plans tp JOIN plans p ON p.id = tp.plan_id \
              WHERE tp.tenant_id = $1::text::uuid AND tp.status = 'active' \
                AND p.is_agency_plan \
              LIMIT 1",
        )
        .bind(agency_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(se)?;
        let Some(r) = r else { return Ok(None) };
        // Extra-domain add-ons bought for the current period raise the allowance ($10/mo each).
        let extra: i32 = sqlx::query_scalar(
            "SELECT COALESCE(quantity, 0) FROM agency_addon_charges \
              WHERE tenant_id = $1::text::uuid AND addon_slug = 'agency-extra-domain' \
              ORDER BY period DESC LIMIT 1",
        )
        .bind(agency_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(se)?
        .unwrap_or(0);
        let max_clients = r
            .try_get::<Option<i32>, _>("max_client_accounts")
            .ok()
            .flatten()
            .unwrap_or(0)
            .max(0);
        let max_domains = r
            .try_get::<Option<i32>, _>("max_domains")
            .ok()
            .flatten()
            .unwrap_or(0)
            .max(0)
            + extra.max(0);
        Ok(Some(AgencyPlan {
            tier: r.try_get::<String, _>("slug").unwrap_or_default(),
            name: r.try_get::<String, _>("name").unwrap_or_default(),
            max_clients: max_clients as u32,
            max_domains: max_domains as u32,
        }))
    }

    async fn balance(&self, agency_id: &str) -> R<Option<CreditBalance>> {
        let bal: Option<i32> = sqlx::query_scalar(
            "SELECT credit_balance FROM tenant_plans \
              WHERE tenant_id = $1::text::uuid AND status = 'active' LIMIT 1",
        )
        .bind(agency_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(se)?;
        let Some(bal) = bal else { return Ok(None) };
        let included: i32 = sqlx::query_scalar(
            "SELECT COALESCE(NULLIF(p.features->>'included_credits', '')::int, 0) \
               FROM tenant_plans tp JOIN plans p ON p.id = tp.plan_id \
              WHERE tp.tenant_id = $1::text::uuid AND tp.status = 'active' LIMIT 1",
        )
        .bind(agency_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(se)?
        .unwrap_or(0);
        let used: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(credits), 0)::bigint FROM credit_usage_events \
              WHERE tenant_id = $1::text::uuid \
                AND day >= date_trunc('month', now() AT TIME ZONE 'UTC')::date",
        )
        .bind(agency_id)
        .fetch_one(&self.pool)
        .await
        .map_err(se)?;
        let pricing = crate::credit_pricing::load(&self.pool)
            .await
            .map_err(|e| Error::Store(e.to_string()))?;
        let packs: Vec<CreditPack> = pricing
            .packs
            .iter()
            .map(|p| CreditPack {
                name: p.label.clone(),
                credits: p.credits.max(0) as u32,
                price_label: dollars(p.price_cents),
            })
            .collect();
        Ok(Some(CreditBalance {
            balance: i64::from(bal),
            included_monthly: included.max(0) as u32,
            used_this_month: used.max(0) as u32,
            packs,
            buy_url: None,
        }))
    }
}

fn dollars(cents: i64) -> String {
    if cents % 100 == 0 {
        format!("${}", cents / 100)
    } else {
        format!("${:.2}", cents as f64 / 100.0)
    }
}

// ── mail: TEST MODE capture (no real mail) ────────────────────────────────────────────────────

pub struct OutboxMailer {
    pub pool: PgPool,
}

#[async_trait]
impl PortalMailer for OutboxMailer {
    async fn send(&self, m: PortalEmail) -> R<()> {
        let agency: Option<String> = sqlx::query_scalar(
            "SELECT agency_id FROM respondr_portal_users WHERE lower(email) = lower($1) LIMIT 1",
        )
        .bind(&m.to)
        .fetch_optional(&self.pool)
        .await
        .map_err(se)?;
        let attachments: String = m
            .attachments
            .iter()
            .map(|(n, t, b)| format!("{n}|{t}|{}", b.len()))
            .collect::<Vec<_>>()
            .join("; ");
        sqlx::query(
            "INSERT INTO portal_mail_outbox \
                 (agency_id, to_email, from_name, reply_to, subject, body, attachments, kind, status, test_mode) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, 'client_email', 'captured', true)",
        )
        .bind(agency.unwrap_or_default())
        .bind(&m.to)
        .bind(&m.from_name)
        .bind(&m.reply_to)
        .bind(&m.subject)
        .bind(&m.text)
        .bind(attachments)
        .execute(&self.pool)
        .await
        .map_err(se)?;
        tracing::info!(to = %m.to, "agency client email captured in portal_mail_outbox (TEST MODE — nothing sent)");
        Ok(())
    }
}

// ── mount ─────────────────────────────────────────────────────────────────────────────────────

// ── the monthly report worker ────────────────────────────────────────────────────────────────

static PORTAL: std::sync::OnceLock<Option<PortalServices>> = std::sync::OnceLock::new();

/// The mounted portal services (None while the switches are off).
pub fn current() -> Option<PortalServices> {
    PORTAL.get().cloned().flatten()
}

/// Daily-cadence worker for the monthly client reports: `reports::send_monthly` sends last
/// month's branded PDF + CSV to every client login that asked for one, on the agency's report
/// day, once per month. TEST MODE: the emails land in `portal_mail_outbox`, nothing is sent.
pub fn spawn_monthly_reports() {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(6 * 3600));
        loop {
            tick.tick().await;
            let Some(ps) = current() else { continue };
            match respondr_voice_text::portal::reports::send_monthly(&ps).await {
                Ok(0) => {}
                Ok(n) => {
                    tracing::info!(reports = n, "agency monthly reports captured (TEST MODE)")
                }
                Err(e) => tracing::warn!(error = %e, "agency monthly report run failed"),
            }
        }
    });
}

/// Merge the agency portal router. No-op unless the campaigns services are wired AND the crate
/// switch `agency_portal` is on.
pub fn mount(
    router: axum::Router,
    state: AppState,
    cs: &Option<CampaignServices>,
    pool: PgPool,
) -> axum::Router {
    let Some(cs) = cs else { return router };
    if !cs.svc.switches.is_on(Feature::AgencyPortal) {
        return router;
    }
    let ps = PortalServices {
        cs: cs.clone(),
        store: Arc::new(PgPortalStore::new(pool.clone())),
        billing: Arc::new(HostBilling { pool: pool.clone() }),
        dns: Arc::new(DohDns::default()),
        mailer: Arc::new(OutboxMailer { pool }),
        cfg: PortalConfig::from_env(),
    };
    let portal = respondr_voice_text::portal::routes::router(ps.clone())
        .layer(axum::middleware::from_fn_with_state(state, portal_auth));
    let _ = PORTAL.set(Some(ps));
    router.merge(portal)
}

/// Signed-in agency staff reach `/respondr/agency/<aid>/...` with the app session: the email is
/// handed to the crate as [`AgencyMember`] and the crate resolves the role from the team list (the
/// agency's owner email is always an owner). A platform admin is swapped onto the crate's admin
/// key instead, exactly as the campaigns door does.
async fn portal_auth(
    axum::extract::State(state): axum::extract::State<AppState>,
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::header::{HeaderValue, AUTHORIZATION};

    let path = req.uri().path().to_string();
    if path.starts_with("/respondr/agency/") || path.starts_with("/respondr/admin/") {
        let claims: Option<Claims> = req
            .headers()
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .and_then(|t| crate::auth::models::validate_token(t, &state.config.jwt_secret).ok());
        match claims {
            Some(c) if crate::auth::middleware::is_platform_admin(&c.role) => {
                if let Ok(key) = std::env::var("RESPONDR_ADMIN_KEY") {
                    if let Ok(v) = HeaderValue::from_str(&format!("Bearer {key}")) {
                        req.headers_mut().insert(AUTHORIZATION, v);
                    }
                }
            }
            Some(c) => {
                // The app JWT is not the crate's admin key: drop it and name the person.
                req.headers_mut().remove(AUTHORIZATION);
                req.extensions_mut().insert(AgencyMember(c.email.clone()));
            }
            None => {
                // No app session: leave the header alone so the crate's own admin-key check
                // decides (a platform operator's key is not an app JWT).
            }
        }
    }
    next.run(req).await
}

// ── the credit charging job ───────────────────────────────────────────────────────────────────

/// 750 credits per active client per month (the client's number and texting campaign).
pub const LINE_FEE_CREDITS: i32 = 750;
/// 1,100 credits once per new client (texting brand registration + first campaign review).
pub const SETUP_CREDITS: i32 = 1_100;
/// $10/mo per extra domain.
pub const EXTRA_DOMAIN_CENTS: i32 = 1_000;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ChargeRun {
    pub setup_charged: u32,
    pub line_charged: u32,
    pub skipped: u32,
}

/// Charge every active agency client: the one-time setup fee and this month's line fee, off the
/// AGENCY's credit balance (`tenant_plans.credit_balance`). Credits only — no card, no processor
/// object. A balance that cannot cover a fee skips it (the marker stays NULL, retried next tick)
/// and records ONE `insufficient_credits` event for the day. Idempotent: the marker columns on
/// `agency_clients` (000128) plus the `charged` reference guard.
pub async fn run_credit_charges(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<ChargeRun, sqlx::Error> {
    let period = format!("{:04}-{:02}", now.year(), now.month());
    let day = now.date_naive();
    let rows = sqlx::query(
        "SELECT id, tenant_id, business, setup_credits_charged_at, line_fee_period \
           FROM agency_clients \
          WHERE status = 'active' AND workspace_tenant_id IS NOT NULL",
    )
    .fetch_all(pool)
    .await?;
    let mut out = ChargeRun::default();
    for r in rows {
        let cid: uuid::Uuid = r.get("id");
        let agency: uuid::Uuid = r.get("tenant_id");
        let business: String = r.try_get("business").unwrap_or_default();
        let setup_at: Option<DateTime<Utc>> = r.try_get("setup_credits_charged_at").ok().flatten();
        let line_period: Option<String> = r.try_get("line_fee_period").ok().flatten();

        if setup_at.is_none() {
            let reference = format!("agency_client_setup:{cid}");
            match charge(
                pool,
                agency,
                &business,
                &reference,
                "agency_client_setup",
                SETUP_CREDITS,
                day,
            )
            .await?
            {
                Outcome::Charged => {
                    sqlx::query("UPDATE agency_clients SET setup_credits_charged_at = NOW(), updated_at = NOW() WHERE id = $1")
                        .bind(cid)
                        .execute(pool)
                        .await?;
                    out.setup_charged += 1;
                }
                Outcome::Skipped => out.skipped += 1,
                Outcome::AlreadyDone => {}
            }
        }
        if line_period.as_deref() != Some(period.as_str()) {
            let reference = format!("agency_client_line_fee:{cid}:{period}");
            let action = format!("agency_client_line_fee:{period}");
            match charge(
                pool,
                agency,
                &business,
                &reference,
                &action,
                LINE_FEE_CREDITS,
                day,
            )
            .await?
            {
                Outcome::Charged => {
                    sqlx::query("UPDATE agency_clients SET line_fee_period = $2, updated_at = NOW() WHERE id = $1")
                        .bind(cid)
                        .bind(&period)
                        .execute(pool)
                        .await?;
                    out.line_charged += 1;
                }
                Outcome::Skipped => out.skipped += 1,
                Outcome::AlreadyDone => {}
            }
        }
    }
    Ok(out)
}

enum Outcome {
    Charged,
    Skipped,
    AlreadyDone,
}

async fn charge(
    pool: &PgPool,
    agency: uuid::Uuid,
    business: &str,
    reference: &str,
    action: &str,
    credits: i32,
    day: chrono::NaiveDate,
) -> Result<Outcome, sqlx::Error> {
    let done: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM credit_usage_events \
          WHERE tenant_id = $1 AND reference = $2 AND outcome = 'charged')",
    )
    .bind(agency)
    .bind(reference)
    .fetch_one(pool)
    .await?;
    if done {
        return Ok(Outcome::AlreadyDone);
    }
    let mut tx = pool.begin().await?;
    let balance_after: Option<i32> = sqlx::query_scalar(
        "UPDATE tenant_plans \
            SET credit_balance = credit_balance - $1, lifetime_credits = lifetime_credits + $1, \
                updated_at = NOW() \
          WHERE tenant_id = $2 AND status = 'active' AND credit_balance >= $1 \
         RETURNING credit_balance",
    )
    .bind(credits)
    .bind(agency)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(balance_after) = balance_after else {
        // Not enough credits: one skip record for the day, nothing charged, marker left NULL.
        let noted: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM credit_usage_events \
              WHERE tenant_id = $1 AND reference = $2 AND day = $3)",
        )
        .bind(agency)
        .bind(reference)
        .bind(day)
        .fetch_one(&mut *tx)
        .await?;
        if !noted {
            sqlx::query(
                "INSERT INTO credit_usage_events \
                     (tenant_id, action, units, credits, billable, outcome, simulated, day, reference) \
                 VALUES ($1, $2, 1, 0, false, 'insufficient_credits', false, $3, $4)",
            )
            .bind(agency)
            .bind(action)
            .bind(day)
            .bind(reference)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        return Ok(Outcome::Skipped);
    };
    sqlx::query(
        "INSERT INTO credit_transactions \
             (tenant_id, amount, balance_after, action, reference_type, reference_id, description) \
         VALUES ($1, $2, $3, 'credit_usage', 'agency_charge', $4, $5)",
    )
    .bind(agency)
    .bind(-credits)
    .bind(balance_after)
    .bind(action)
    .bind(format!("{action} for {business}: {credits} credits"))
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO credit_usage_events \
             (tenant_id, action, units, credits, billable, outcome, simulated, day, reference) \
         VALUES ($1, $2, 1, $3, true, 'charged', false, $4, $5)",
    )
    .bind(agency)
    .bind(action)
    .bind(credits)
    .bind(day)
    .bind(reference)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Outcome::Charged)
}

/// The $10/mo extra-domain add-on as a DRAFT invoice line in the app's own billing layer.
/// For every agency on an Agency plan: count the domains it has against the plan's included
/// allowance; each extra domain is one line (`agency-extra-domain`, 1000 cents, `draft`) for this
/// period. No processor object, no card (David, note 181). A period that is no longer over its
/// allowance drops the draft line.
pub async fn run_extra_domain_charges(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<u32, sqlx::Error> {
    let period = format!("{:04}-{:02}", now.year(), now.month());
    let price: i32 = sqlx::query_scalar(
        "SELECT COALESCE(price_monthly_cents, $1) FROM plan_addons \
          WHERE slug = 'agency-extra-domain' LIMIT 1",
    )
    .bind(EXTRA_DOMAIN_CENTS)
    .fetch_optional(pool)
    .await?
    .unwrap_or(EXTRA_DOMAIN_CENTS);
    let rows = sqlx::query(
        "SELECT tp.tenant_id, COALESCE(p.max_domains, 0)::bigint AS included, \
                (SELECT COUNT(*) FROM respondr_portal_domains d \
                  WHERE d.agency_id = tp.tenant_id::text)::bigint AS have \
           FROM tenant_plans tp JOIN plans p ON p.id = tp.plan_id \
          WHERE tp.status = 'active' AND p.is_agency_plan",
    )
    .fetch_all(pool)
    .await?;
    let mut lines = 0u32;
    for r in rows {
        let tid: uuid::Uuid = r.get("tenant_id");
        let included: i64 = r.try_get("included").unwrap_or(0);
        let have: i64 = r.try_get("have").unwrap_or(0);
        let extra = (have - included).max(0) as i32;
        if extra > 0 {
            sqlx::query(
                "INSERT INTO agency_addon_charges \
                     (tenant_id, addon_slug, quantity, price_cents, period, status) \
                 VALUES ($1, 'agency-extra-domain', $2, $3, $4, 'draft') \
                 ON CONFLICT (tenant_id, addon_slug, period) DO UPDATE \
                     SET quantity = excluded.quantity, price_cents = excluded.price_cents, \
                         updated_at = NOW()",
            )
            .bind(tid)
            .bind(extra)
            .bind(price)
            .bind(&period)
            .execute(pool)
            .await?;
            lines += 1;
        } else {
            sqlx::query(
                "DELETE FROM agency_addon_charges \
                  WHERE tenant_id = $1 AND addon_slug = 'agency-extra-domain' \
                    AND period = $2 AND status = 'draft'",
            )
            .bind(tid)
            .bind(&period)
            .execute(pool)
            .await?;
        }
    }
    Ok(lines)
}

/// Boot-time worker: charges on the first tick after boot, then every 6 hours. A janitor must
/// never take the app down, so every failure is a log line.
pub fn spawn_agency_charger(pool: PgPool) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(6 * 3600));
        loop {
            tick.tick().await;
            let now = Utc::now();
            match run_credit_charges(&pool, now).await {
                Ok(r) if r != ChargeRun::default() => {
                    tracing::info!(
                        setup = r.setup_charged,
                        line = r.line_charged,
                        skipped = r.skipped,
                        "agency client credits charged"
                    );
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "agency client credit charging failed"),
            }
            match run_extra_domain_charges(&pool, now).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(lines = n, "agency extra-domain draft charges written"),
                Err(e) => tracing::warn!(error = %e, "agency extra-domain draft charges failed"),
            }
        }
    });
}
