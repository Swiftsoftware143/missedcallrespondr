//! Agency plan: Agency settings and the client portal (switch `agency_portal`, off by default).
//!
//! An agency on the **Agency plan** gets an "Agency settings" tab: its own brand (name, logo,
//! favicon, colors), its own domain or subdomain for client dashboards, its clients (add, pause,
//! remove, a monthly credit cap per client, usage per client), analytics-only client logins,
//! team members with roles, report settings, alerts, its credit balance and an activity log.
//!
//! Clients sign in on the agency's domain (for example `reports.youragency.com`), see only their
//! own dashboard, and download it as PDF or CSV for any date range; a monthly report can go to
//! them by email. Nothing a client can see (pages, files, emails, cookie names) mentions the
//! product underneath.
//!
//! Host pieces, all behind traits so tests run offline:
//! - [`AgencyBilling`]: the agency's tier (client and domain limits) and its credit balance.
//! - [`DnsLookup`]: TXT and CNAME lookups ([`DohDns`] with `http-clients`).
//! - [`PortalMailer`]: sign-in links, invites and monthly reports (CoreSwift email).
//! - HTTPS: an on-demand TLS proxy (Caddy, say) whose `ask` check calls
//!   `GET /portal-tls/allowed?domain=...`; it says yes only for verified domains of agencies on the plan.
//!
//! Clients sign in with an emailed one-time link (no passwords stored). Links last 15 minutes and
//! work once; sessions last 30 days in an HttpOnly, Secure cookie scoped to `/portal`.

mod page;
pub mod reports;
pub mod routes;
pub mod store;

use crate::campaigns::usage::{Action, PlanStatus, UsageMeter};
use crate::campaigns::CampaignServices;
use crate::types::{Brand, Tenant};
use crate::{Error, Feature, Result};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

// ---------------------------------------------------------------------------------------------
// Plan, limits and billing (host side)

/// The agency's tier on the Agency plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgencyPlan {
    /// e.g. "agency-1".
    pub tier: String,
    pub name: String,
    pub max_clients: u32,
    pub max_domains: u32,
}

/// The Agency plan tiers David approved on Dec 27 (work-log entry 01MAWPQ4P1JKJ61N5W3M5JR0VY:
/// up to 25 / 50 / 100 clients and 1 / 3 / 10 own domains). Prices, included credits and the
/// per-client fees live in Respondr billing, not here. The host's [`AgencyBilling`] decides the
/// real limits; these are for tests and a first seed.
pub fn agency_tiers() -> Vec<AgencyPlan> {
    vec![
        AgencyPlan {
            tier: "agency-1".into(),
            name: "Agency 1".into(),
            max_clients: 25,
            max_domains: 1,
        },
        AgencyPlan {
            tier: "agency-2".into(),
            name: "Agency 2".into(),
            max_clients: 50,
            max_domains: 3,
        },
        AgencyPlan {
            tier: "agency-3".into(),
            name: "Agency 3".into(),
            max_clients: 100,
            max_domains: 10,
        },
    ]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreditPack {
    pub name: String,
    pub credits: u32,
    /// As the host shows it, e.g. "$25".
    pub price_label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreditBalance {
    pub balance: i64,
    pub included_monthly: u32,
    pub used_this_month: u32,
    pub packs: Vec<CreditPack>,
    /// The host's own billing page for buying packs. Buying happens there, never here.
    pub buy_url: Option<String>,
}

#[async_trait]
pub trait AgencyBilling: Send + Sync {
    /// `None` = not on the Agency plan.
    async fn plan(&self, agency_id: &str) -> Result<Option<AgencyPlan>>;
    async fn balance(&self, _agency_id: &str) -> Result<Option<CreditBalance>> {
        Ok(None)
    }
}

/// Every agency on one tier (tests, or a host with one comped agency).
pub struct FixedBilling(pub Option<AgencyPlan>);
#[async_trait]
impl AgencyBilling for FixedBilling {
    async fn plan(&self, _: &str) -> Result<Option<AgencyPlan>> {
        Ok(self.0.clone())
    }
}

/// Admin-only raise of an agency's limits (for example SwiftImpact). Logged in the activity log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LimitOverride {
    pub agency_id: String,
    pub max_clients: u32,
    pub max_domains: u32,
    pub reason: String,
    pub set_by: String,
    pub at: DateTime<Utc>,
    /// Admin only: drop the "Powered by" line for this agency (e.g. SwiftImpact itself).
    #[serde(default)]
    pub hide_powered_by: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    pub tier: String,
    pub tier_name: String,
    pub max_clients: u32,
    pub max_domains: u32,
    pub overridden: bool,
}

// ---------------------------------------------------------------------------------------------
// DNS and email (host side)

#[async_trait]
pub trait DnsLookup: Send + Sync {
    async fn txt(&self, name: &str) -> Result<Vec<String>>;
    async fn cname(&self, name: &str) -> Result<Option<String>>;
}

/// One email. `attachments` are (file name, MIME type, bytes).
#[derive(Debug, Clone, PartialEq)]
pub struct PortalEmail {
    pub to: String,
    pub from_name: String,
    pub reply_to: Option<String>,
    pub subject: String,
    pub text: String,
    pub attachments: Vec<(String, String, Vec<u8>)>,
}

#[async_trait]
pub trait PortalMailer: Send + Sync {
    async fn send(&self, email: PortalEmail) -> Result<()>;
}

/// DNS over HTTPS (Cloudflare's resolver). Needs the `http-clients` feature.
#[cfg(feature = "http-clients")]
pub struct DohDns {
    pub http: reqwest::Client,
    pub endpoint: String,
}

#[cfg(feature = "http-clients")]
impl Default for DohDns {
    fn default() -> Self {
        Self {
            http: reqwest::Client::new(),
            endpoint: "https://cloudflare-dns.com/dns-query".into(),
        }
    }
}

#[cfg(feature = "http-clients")]
impl DohDns {
    async fn answers(&self, name: &str, ty: &str) -> Result<Vec<String>> {
        let v: serde_json::Value = self
            .http
            .get(&self.endpoint)
            .query(&[("name", name), ("type", ty)])
            .header("accept", "application/dns-json")
            .send()
            .await
            .map_err(|e| Error::Upstream(e.to_string()))?
            .json()
            .await
            .map_err(|e| Error::Upstream(e.to_string()))?;
        Ok(v["Answer"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| {
                        x["data"]
                            .as_str()
                            .map(|s| s.trim_matches('"').trim_end_matches('.').to_string())
                    })
                    .collect()
            })
            .unwrap_or_default())
    }
}

#[cfg(feature = "http-clients")]
#[async_trait]
impl DnsLookup for DohDns {
    async fn txt(&self, name: &str) -> Result<Vec<String>> {
        self.answers(name, "TXT").await
    }
    async fn cname(&self, name: &str) -> Result<Option<String>> {
        Ok(self.answers(name, "CNAME").await?.into_iter().next())
    }
}

// ---------------------------------------------------------------------------------------------
// Settings and records

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortalConfig {
    /// Where agencies point their CNAME. Use a neutral domain you own (not the product's name),
    /// since anyone can look the record up. `RESPONDR_PORTAL_CNAME_TARGET`.
    pub cname_target: String,
    /// Domains no agency may claim, e.g. your own product domains. `RESPONDR_PORTAL_RESERVED_DOMAINS`.
    pub reserved: Vec<String>,
    pub link_minutes: i64,
    pub session_days: i64,
    /// Sign-in links one person can ask for in an hour.
    pub links_per_hour: usize,
}

impl Default for PortalConfig {
    fn default() -> Self {
        Self {
            cname_target: String::new(),
            reserved: vec![],
            link_minutes: 15,
            session_days: 30,
            links_per_hour: 5,
        }
    }
}

impl PortalConfig {
    pub fn from_env() -> Self {
        let mut c = Self::default();
        if let Ok(v) = std::env::var("RESPONDR_PORTAL_CNAME_TARGET") {
            c.cname_target = v.trim().trim_end_matches('.').to_lowercase();
        }
        if let Ok(v) = std::env::var("RESPONDR_PORTAL_RESERVED_DOMAINS") {
            c.reserved = v
                .split(',')
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
        }
        c
    }
}

/// Every metric a client can be shown. The agency picks which ones in report settings.
pub const METRICS: [(&str, &str); 15] = [
    ("missed_calls", "Missed calls"),
    ("calls_answered", "Calls answered by the call menu"),
    ("voicemails", "Voicemails"),
    ("texts_sent", "Texts sent"),
    ("texts_received", "Texts received"),
    ("people", "People reached"),
    ("replied", "People who replied"),
    ("yes", "Replied YES"),
    ("booked", "Appointments booked"),
    ("callbacks", "Callbacks asked for"),
    ("transferred", "Calls transferred"),
    ("opted_out", "Opted out"),
    ("by_day", "Day-by-day chart and table"),
    ("campaigns", "Results by campaign"),
    ("heatmap", "Missed calls by day and hour"),
];

fn all_metrics() -> Vec<String> {
    METRICS
        .iter()
        .filter(|(k, _)| *k != "opted_out")
        .map(|(k, _)| k.to_string())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NotifySettings {
    /// Email for agency alerts (a client near its credit cap, a domain that stopped pointing here).
    #[serde(default)]
    pub alert_email: Option<String>,
    /// Alert when a client has used this share of its monthly credit cap (0 = off).
    pub cap_alert_percent: u32,
    /// Email the agency when a monthly report goes out to a client.
    pub report_copy: bool,
}

impl Default for NotifySettings {
    fn default() -> Self {
        Self {
            alert_email: None,
            cap_alert_percent: 80,
            report_copy: false,
        }
    }
}

/// The agency's look and settings. Starts from its white-label brand.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortalSettings {
    pub agency_id: String,
    pub display_name: String,
    #[serde(default)]
    pub logo_url: Option<String>,
    #[serde(default)]
    pub favicon_url: Option<String>,
    /// `#rrggbb`. Headers, buttons, chart lines.
    pub primary_color: String,
    /// `#rrggbb`. The second chart series and highlights.
    pub accent_color: String,
    /// `#rrggbb`. Page background behind the cards.
    #[serde(default = "default_bg")]
    pub background_color: String,
    /// Shown to clients on the login page, dashboard and emails.
    #[serde(default)]
    pub support_email: Option<String>,
    #[serde(default)]
    pub support_phone: Option<String>,
    /// Sender name on client emails (defaults to the display name).
    #[serde(default)]
    pub email_from_name: Option<String>,
    /// A line under the title on the login page.
    #[serde(default)]
    pub login_message: Option<String>,
    #[serde(default = "all_metrics")]
    pub visible_metrics: Vec<String>,
    pub monthly_report_day: u32,
    #[serde(default)]
    pub notify: NotifySettings,
    pub updated_at: DateTime<Utc>,
    /// Whether client-facing pages and emails show [`POWERED_BY`]. Set from the admin override
    /// every time settings load; an agency can't change it (never read from input).
    #[serde(skip_deserializing, default = "yes")]
    pub powered_by: bool,
}

fn yes() -> bool {
    true
}

fn default_bg() -> String {
    "#f6f7f9".into()
}

impl PortalSettings {
    pub fn from_name(&self) -> String {
        self.email_from_name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.display_name.clone())
    }
    pub fn shows(&self, metric: &str) -> bool {
        self.visible_metrics.iter().any(|m| m == metric)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainStatus {
    Pending,
    Verified,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortalDomain {
    pub host: String,
    pub agency_id: String,
    pub token: String,
    pub status: DomainStatus,
    /// The CNAME pointed here at the last check (HTTPS needs it).
    pub points_here: bool,
    #[serde(default)]
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub verified_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub checked_at: Option<DateTime<Utc>>,
}

/// A DNS record the agency adds, in words their settings page can show.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DnsRecord {
    pub record_type: String,
    pub name: String,
    pub value: String,
    pub why: String,
}

/// An analytics-only login for one client of one agency.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortalUser {
    pub id: String,
    pub agency_id: String,
    pub tenant_id: String,
    pub email: String,
    pub name: String,
    pub monthly_report: bool,
    pub disabled: bool,
    pub created_at: DateTime<Utc>,
    /// "2026-12" once that month's report went out.
    #[serde(default)]
    pub last_report: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenKind {
    Link,
    Session,
}

/// Only the SHA-256 of a token is stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortalToken {
    pub hash: String,
    pub user_id: String,
    pub kind: TokenKind,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    ReadOnly,
    Manager,
    Owner,
}

/// Someone on the agency's team. The agency's owner email is always an owner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TeamMember {
    pub agency_id: String,
    pub email: String,
    pub name: String,
    pub role: Role,
    pub added_by: String,
    pub added_at: DateTime<Utc>,
}

/// Who is making a change. Hosts build it from their own login with [`PortalServices::actor`].
#[derive(Debug, Clone, PartialEq)]
pub struct Actor {
    pub email: String,
    pub role: Role,
    pub admin: bool,
}

impl Actor {
    pub fn admin() -> Self {
        Self {
            email: "platform admin".into(),
            role: Role::Owner,
            admin: true,
        }
    }
    fn at_least(&self, r: Role) -> Result<()> {
        if self.role >= r {
            Ok(())
        } else {
            Err(Error::NotAllowed(format!(
                "this needs the {} role",
                role_name(r)
            )))
        }
    }
}

pub fn role_name(r: Role) -> &'static str {
    match r {
        Role::Owner => "owner",
        Role::Manager => "manager",
        Role::ReadOnly => "read-only",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: String,
    pub agency_id: String,
    pub at: DateTime<Utc>,
    pub actor: String,
    pub action: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientCap {
    pub tenant_id: String,
    pub agency_id: String,
    pub monthly_credits: u32,
}

/// One row of the Clients section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientRow {
    pub tenant_id: String,
    pub business_name: String,
    pub paused: bool,
    pub monthly_cap: Option<u32>,
    pub credits_this_month: u32,
    pub missed_calls_this_month: u32,
    pub texts_sent_this_month: u32,
    pub booked_this_month: u32,
    pub logins: usize,
    pub plan: Option<PlanStatus>,
}

/// What the Agency settings tab needs to decide what to show.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgencyStatus {
    pub on_agency_plan: bool,
    pub limits: Option<Limits>,
    pub clients: usize,
    pub domains: usize,
    pub can_add_client: bool,
    pub can_add_domain: bool,
    /// The signed-in person's role here.
    pub role: Option<Role>,
}

// ---------------------------------------------------------------------------------------------
// Services

#[derive(Clone)]
pub struct PortalServices {
    pub cs: CampaignServices,
    pub store: Arc<dyn store::PortalStore>,
    pub billing: Arc<dyn AgencyBilling>,
    pub dns: Arc<dyn DnsLookup>,
    pub mailer: Arc<dyn PortalMailer>,
    pub cfg: PortalConfig,
}

/// David's choice on Dec 27 ("Yes there should be a powered by"): semi white label. Client
/// pages, sign-in and report emails and the PDF carry the agency's brand plus this one line.
/// Agencies can't remove it; only the platform admin's override can (`hide_powered_by`).
pub const POWERED_BY: &str = "Powered by MissedCall Respondr";

/// Only Agency plan accounts reach any of this.
pub const NOT_ON_PLAN: &str =
    "custom domains, Agency settings and the client portal are part of the Agency plan";

impl PortalServices {
    pub fn now(&self) -> DateTime<Utc> {
        self.cs.svc.clock.now()
    }

    async fn audit(
        &self,
        agency_id: &str,
        actor: &Actor,
        action: &str,
        detail: String,
    ) -> Result<()> {
        self.store
            .add_audit(&AuditEntry {
                id: uuid::Uuid::new_v4().to_string(),
                agency_id: agency_id.into(),
                at: self.now(),
                actor: actor.email.clone(),
                action: action.into(),
                detail: detail.chars().take(500).collect(),
            })
            .await
    }

    /// The agency's limits: an admin override if one is set, else its tier. `None` = not on the plan.
    pub async fn limits(&self, agency_id: &str) -> Result<Option<Limits>> {
        let Some(p) = self.billing.plan(agency_id).await? else {
            return Ok(None);
        };
        Ok(Some(match self.store.get_override(agency_id).await? {
            Some(o) => Limits {
                tier: p.tier,
                tier_name: p.name,
                max_clients: o.max_clients,
                max_domains: o.max_domains,
                overridden: true,
            },
            None => Limits {
                tier: p.tier,
                tier_name: p.name,
                max_clients: p.max_clients,
                max_domains: p.max_domains,
                overridden: false,
            },
        }))
    }

    /// Switch on and the agency on the plan, or an error that says which.
    pub async fn require_plan(&self, agency_id: &str) -> Result<Limits> {
        if !self.cs.svc.switches.is_on(Feature::AgencyPortal) {
            return Err(Error::FeatureOff(Feature::AgencyPortal.as_str()));
        }
        self.cs
            .svc
            .store
            .get_agency(agency_id)
            .await?
            .ok_or_else(|| Error::NotFound(format!("agency {agency_id}")))?;
        self.limits(agency_id)
            .await?
            .ok_or_else(|| Error::NotAllowed(NOT_ON_PLAN.into()))
    }

    /// The signed-in person's role, from the host's login. `None` = not on this agency's team.
    pub async fn actor(&self, agency_id: &str, email: &str) -> Result<Option<Actor>> {
        let email = email.trim().to_lowercase();
        if let Some(a) = self.cs.svc.store.get_agency(agency_id).await? {
            if a.owner_email.eq_ignore_ascii_case(&email) {
                return Ok(Some(Actor {
                    email,
                    role: Role::Owner,
                    admin: false,
                }));
            }
        }
        Ok(self
            .store
            .get_member(agency_id, &email)
            .await?
            .map(|m| Actor {
                email,
                role: m.role,
                admin: false,
            }))
    }

    pub async fn status(&self, agency_id: &str, actor: Option<&Actor>) -> Result<AgencyStatus> {
        let limits = if self.cs.svc.switches.is_on(Feature::AgencyPortal) {
            self.limits(agency_id).await?
        } else {
            None
        };
        let clients = self.cs.svc.store.tenants_for_agency(agency_id).await?.len();
        let domains = self.store.domains_for(agency_id).await?.len();
        Ok(AgencyStatus {
            on_agency_plan: limits.is_some(),
            can_add_client: limits
                .as_ref()
                .map(|l| (clients as u32) < l.max_clients)
                .unwrap_or(false),
            can_add_domain: limits
                .as_ref()
                .map(|l| (domains as u32) < l.max_domains)
                .unwrap_or(false),
            limits,
            clients,
            domains,
            role: actor.map(|a| a.role),
        })
    }

    /// Admin only: raise (or lower) an agency's limits past its tier.
    pub async fn set_override(
        &self,
        actor: &Actor,
        agency_id: &str,
        max_clients: u32,
        max_domains: u32,
        hide_powered_by: bool,
        reason: &str,
    ) -> Result<LimitOverride> {
        if !actor.admin {
            return Err(Error::NotAllowed(
                "only the platform admin can change agency limits".into(),
            ));
        }
        if reason.trim().is_empty() {
            return Err(Error::Invalid("say why the limits change".into()));
        }
        let o = LimitOverride {
            agency_id: agency_id.into(),
            max_clients,
            max_domains,
            reason: reason.trim().chars().take(200).collect(),
            set_by: actor.email.clone(),
            at: self.now(),
            hide_powered_by,
        };
        self.store.save_override(&o).await?;
        self.audit(
            agency_id,
            actor,
            "limits_override",
            format!(
                "{max_clients} clients, {max_domains} domains{}: {}",
                if hide_powered_by {
                    ", powered-by line hidden"
                } else {
                    ""
                },
                o.reason
            ),
        )
        .await?;
        Ok(o)
    }

    // ---- branding and settings

    pub async fn settings(&self, agency_id: &str) -> Result<PortalSettings> {
        let mut s = self.settings_raw(agency_id).await?;
        s.powered_by = !self
            .store
            .get_override(agency_id)
            .await?
            .is_some_and(|o| o.hide_powered_by);
        Ok(s)
    }

    async fn settings_raw(&self, agency_id: &str) -> Result<PortalSettings> {
        if let Some(s) = self.store.get_settings(agency_id).await? {
            return Ok(s);
        }
        let agency = self
            .cs
            .svc
            .store
            .get_agency(agency_id)
            .await?
            .ok_or_else(|| Error::NotFound(format!("agency {agency_id}")))?;
        let brand: Brand = self
            .cs
            .svc
            .store
            .get_brand(agency_id)
            .await?
            .unwrap_or_default();
        Ok(PortalSettings {
            agency_id: agency_id.into(),
            display_name: if brand.display_name.trim().is_empty() {
                agency.name
            } else {
                brand.display_name
            },
            logo_url: brand.logo_url,
            favicon_url: None,
            primary_color: "#1f4fd1".into(),
            accent_color: "#0f8a7a".into(),
            background_color: default_bg(),
            support_email: Some(agency.owner_email),
            support_phone: brand.support_phone,
            email_from_name: None,
            login_message: None,
            visible_metrics: all_metrics(),
            monthly_report_day: 1,
            notify: NotifySettings::default(),
            updated_at: self.now(),
            powered_by: true,
        })
    }

    /// Saves the look and settings. Returns readability warnings (never blocks on them).
    pub async fn save_settings(
        &self,
        actor: &Actor,
        mut s: PortalSettings,
    ) -> Result<(PortalSettings, Vec<String>)> {
        self.require_plan(&s.agency_id).await?;
        actor.at_least(Role::Manager)?;
        s.display_name = s.display_name.trim().to_string();
        if s.display_name.is_empty() || s.display_name.chars().count() > 60 {
            return Err(Error::Invalid(
                "the agency name needs 1 to 60 characters".into(),
            ));
        }
        for c in [&s.primary_color, &s.accent_color, &s.background_color] {
            if !is_hex_color(c) {
                return Err(Error::Invalid("colors are written like #1f4fd1".into()));
            }
        }
        for u in [&s.logo_url, &s.favicon_url].into_iter().flatten() {
            if !safe_https(u) {
                return Err(Error::Invalid(
                    "logo and icon links must start with https://".into(),
                ));
            }
        }
        for e in [&s.support_email, &s.notify.alert_email]
            .into_iter()
            .flatten()
        {
            if !looks_like_email(e) {
                return Err(Error::Invalid(format!("{e} doesn't look like an email")));
            }
        }
        if let Some(m) = &s.login_message {
            if m.chars().count() > 200 {
                return Err(Error::Invalid(
                    "keep the login message under 200 characters".into(),
                ));
            }
        }
        if let Some(n) = &s.email_from_name {
            if n.chars().count() > 60 {
                return Err(Error::Invalid(
                    "keep the sender name under 60 characters".into(),
                ));
            }
        }
        if !(1..=28).contains(&s.monthly_report_day) {
            return Err(Error::Invalid("the report day is 1 to 28".into()));
        }
        if s.notify.cap_alert_percent > 100 {
            return Err(Error::Invalid(
                "the cap alert is a percent from 0 to 100".into(),
            ));
        }
        s.visible_metrics
            .retain(|m| METRICS.iter().any(|(k, _)| k == m));
        s.visible_metrics.dedup();
        if s.visible_metrics.is_empty() {
            return Err(Error::Invalid(
                "pick at least one number for clients to see; the dashboard is always on".into(),
            ));
        }
        s.updated_at = self.now();
        let warnings = color_warnings(&s);
        self.store.save_settings(&s).await?;
        s.powered_by = !self
            .store
            .get_override(&s.agency_id)
            .await?
            .is_some_and(|o| o.hide_powered_by);
        self.audit(
            &s.agency_id,
            actor,
            "settings_saved",
            format!(
                "name {}, colors {} {} {}",
                s.display_name, s.primary_color, s.accent_color, s.background_color
            ),
        )
        .await?;
        Ok((s, warnings))
    }

    // ---- domains

    /// Starts a domain or subdomain. Returns the DNS records to add.
    pub async fn add_domain(
        &self,
        actor: &Actor,
        agency_id: &str,
        host: &str,
    ) -> Result<(PortalDomain, Vec<DnsRecord>)> {
        let limits = self.require_plan(agency_id).await?;
        actor.at_least(Role::Manager)?;
        let host = normalize_host(host)?;
        if self
            .cfg
            .reserved
            .iter()
            .any(|r| host == *r || host.ends_with(&format!(".{r}")))
            || (!self.cfg.cname_target.is_empty()
                && (host == self.cfg.cname_target
                    || host.ends_with(&format!(".{}", self.cfg.cname_target))))
        {
            return Err(Error::Invalid("that domain can't be used".into()));
        }
        if let Some(d) = self.store.domain_by_host(&host).await? {
            if d.agency_id == agency_id {
                let recs = self.records(&d);
                return Ok((d, recs));
            }
            return Err(Error::Invalid("that domain is already in use".into()));
        }
        if self.store.domains_for(agency_id).await?.len() as u32 >= limits.max_domains {
            return Err(Error::NotAllowed(format!(
                "{} includes {} domain{}. Upgrade to add more.",
                limits.tier_name,
                limits.max_domains,
                if limits.max_domains == 1 { "" } else { "s" }
            )));
        }
        let d = PortalDomain {
            host: host.clone(),
            agency_id: agency_id.into(),
            token: random_token(18),
            status: DomainStatus::Pending,
            points_here: false,
            last_error: None,
            created_at: self.now(),
            verified_at: None,
            checked_at: None,
        };
        self.store.save_domain(&d).await?;
        self.audit(agency_id, actor, "domain_added", host).await?;
        let recs = self.records(&d);
        Ok((d, recs))
    }

    pub fn records(&self, d: &PortalDomain) -> Vec<DnsRecord> {
        let mut v = vec![DnsRecord {
            record_type: "TXT".into(),
            name: verify_name(&d.host),
            value: d.token.clone(),
            why: "Proves the domain is yours.".into(),
        }];
        if !self.cfg.cname_target.is_empty() {
            v.push(DnsRecord {
                record_type: "CNAME".into(),
                name: d.host.clone(),
                value: self.cfg.cname_target.clone(),
                why: "Sends visitors to your client dashboards. A root domain (no subdomain) needs an ALIAS or ANAME record instead, if your DNS provider has one.".into(),
            });
        }
        v
    }

    /// Looks the records up. Verified once the TXT record matches; HTTPS starts once the domain also points here.
    pub async fn check_domain(
        &self,
        actor: &Actor,
        agency_id: &str,
        host: &str,
    ) -> Result<PortalDomain> {
        self.require_plan(agency_id).await?;
        actor.at_least(Role::Manager)?;
        let host = normalize_host(host)?;
        let mut d = self
            .store
            .domain_by_host(&host)
            .await?
            .filter(|d| d.agency_id == agency_id)
            .ok_or_else(|| Error::NotFound(format!("domain {host}")))?;
        let now = self.now();
        let was = d.status;
        d.checked_at = Some(now);
        match self.dns.txt(&verify_name(&d.host)).await {
            Ok(values) if values.iter().any(|v| v.trim() == d.token) => {
                if d.status != DomainStatus::Verified {
                    d.verified_at = Some(now);
                }
                d.status = DomainStatus::Verified;
                d.last_error = None;
            }
            Ok(_) => {
                d.last_error = Some(format!(
                    "the TXT record at {} isn't there yet. DNS changes can take up to an hour.",
                    verify_name(&d.host)
                ))
            }
            Err(e) => d.last_error = Some(format!("couldn't look the domain up: {e}")),
        }
        d.points_here = self.cfg.cname_target.is_empty()
            || matches!(self.dns.cname(&d.host).await, Ok(Some(t)) if t.trim_end_matches('.').eq_ignore_ascii_case(&self.cfg.cname_target));
        self.store.save_domain(&d).await?;
        if was != d.status {
            self.audit(agency_id, actor, "domain_verified", d.host.clone())
                .await?;
        }
        Ok(d)
    }

    pub async fn remove_domain(&self, actor: &Actor, agency_id: &str, host: &str) -> Result<()> {
        actor.at_least(Role::Manager)?;
        let host = normalize_host(host)?;
        match self.store.domain_by_host(&host).await? {
            Some(d) if d.agency_id == agency_id => {
                self.store.delete_domain(&host).await?;
                self.audit(agency_id, actor, "domain_removed", host).await
            }
            _ => Err(Error::NotFound(format!("domain {host}"))),
        }
    }

    /// The agency a request's Host belongs to, when the domain is verified and the agency is on the plan.
    pub async fn agency_for_host(&self, host: &str) -> Result<Option<String>> {
        if !self.cs.svc.switches.is_on(Feature::AgencyPortal) {
            return Ok(None);
        }
        let Ok(host) = normalize_host(host.split(':').next().unwrap_or("")) else {
            return Ok(None);
        };
        let Some(d) = self.store.domain_by_host(&host).await? else {
            return Ok(None);
        };
        if d.status != DomainStatus::Verified || self.billing.plan(&d.agency_id).await?.is_none() {
            return Ok(None);
        }
        Ok(Some(d.agency_id))
    }

    // ---- clients

    /// Start of this month in the client's time zone.
    fn month_start(&self, tenant: &Tenant) -> DateTime<Utc> {
        let tz: chrono_tz::Tz = tenant
            .timezone
            .parse()
            .unwrap_or(chrono_tz::America::New_York);
        let today = self.now().with_timezone(&tz).date_naive();
        let first = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap();
        tz.from_local_datetime(&first.and_hms_opt(0, 0, 0).unwrap())
            .earliest()
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|| self.now())
    }

    /// Credits a client used this month, from the campaign events.
    pub async fn credits_this_month(&self, tenant: &Tenant) -> Result<u32> {
        Ok(self
            .cs
            .store
            .events(
                Some(&tenant.id),
                self.month_start(tenant),
                self.now() + Duration::seconds(1),
            )
            .await?
            .iter()
            .map(|e| e.credits)
            .sum())
    }

    pub async fn clients(&self, actor: &Actor, agency_id: &str) -> Result<Vec<ClientRow>> {
        self.require_plan(agency_id).await?;
        actor.at_least(Role::ReadOnly)?;
        let users = self.store.users_for(agency_id).await?;
        let mut out = vec![];
        for t in self.cs.svc.store.tenants_for_agency(agency_id).await? {
            let ev = self
                .cs
                .store
                .events(
                    Some(&t.id),
                    self.month_start(&t),
                    self.now() + Duration::seconds(1),
                )
                .await?;
            let count = |k: &str| ev.iter().filter(|e| e.kind == k).count() as u32;
            out.push(ClientRow {
                tenant_id: t.id.clone(),
                business_name: t.business_name.clone(),
                paused: crate::features::kill_switch::is_on(&self.cs.svc, &t.id).await?,
                monthly_cap: self.store.get_cap(&t.id).await?.map(|c| c.monthly_credits),
                credits_this_month: ev.iter().map(|e| e.credits).sum(),
                missed_calls_this_month: count(crate::campaigns::kinds::MISSED_CALL),
                texts_sent_this_month: count(crate::campaigns::kinds::SMS_SENT),
                booked_this_month: count(crate::campaigns::kinds::BOOKED),
                logins: users.iter().filter(|u| u.tenant_id == t.id).count(),
                plan: self.cs.meter.plan_status(&t.id).await?,
            });
        }
        out.sort_by(|a, b| a.business_name.cmp(&b.business_name));
        Ok(out)
    }

    /// Puts an existing account under the agency, within the tier's client limit.
    pub async fn add_client(
        &self,
        actor: &Actor,
        agency_id: &str,
        tenant_id: &str,
    ) -> Result<Tenant> {
        let limits = self.require_plan(agency_id).await?;
        actor.at_least(Role::Manager)?;
        let mut t = self.cs.svc.tenant(tenant_id).await?;
        if t.agency_id.as_deref() == Some(agency_id) {
            return Ok(t);
        }
        if t.agency_id.is_some() {
            return Err(Error::Invalid(
                "that account belongs to another agency".into(),
            ));
        }
        let n = self.cs.svc.store.tenants_for_agency(agency_id).await?.len() as u32;
        if n >= limits.max_clients {
            return Err(Error::NotAllowed(format!(
                "{} includes up to {} clients. Upgrade to add more.",
                limits.tier_name, limits.max_clients
            )));
        }
        t.agency_id = Some(agency_id.into());
        self.cs.svc.store.save_tenant(&t).await?;
        self.audit(agency_id, actor, "client_added", t.business_name.clone())
            .await?;
        Ok(t)
    }

    /// Takes a client out of the agency. Its logins stop working; its account and data stay.
    pub async fn remove_client(
        &self,
        actor: &Actor,
        agency_id: &str,
        tenant_id: &str,
    ) -> Result<()> {
        actor.at_least(Role::Manager)?;
        let mut t = self.cs.svc.tenant(tenant_id).await?;
        if t.agency_id.as_deref() != Some(agency_id) {
            return Err(Error::NotFound("client".into()));
        }
        t.agency_id = None;
        self.cs.svc.store.save_tenant(&t).await?;
        for mut u in self
            .store
            .users_for(agency_id)
            .await?
            .into_iter()
            .filter(|u| u.tenant_id == tenant_id)
        {
            u.disabled = true;
            self.store.save_user(&u).await?;
            self.store.delete_tokens_for(&u.id).await?;
        }
        self.store.delete_cap(tenant_id).await?;
        self.audit(agency_id, actor, "client_removed", t.business_name)
            .await
    }

    /// Pauses (or resumes) every text and call for a client, through its kill switch.
    pub async fn pause_client(
        &self,
        actor: &Actor,
        agency_id: &str,
        tenant_id: &str,
        paused: bool,
    ) -> Result<()> {
        self.require_plan(agency_id).await?;
        actor.at_least(Role::Manager)?;
        let t = self.cs.svc.tenant(tenant_id).await?;
        if t.agency_id.as_deref() != Some(agency_id) {
            return Err(Error::NotFound("client".into()));
        }
        if !self.cs.on(Feature::KillSwitch, tenant_id).await? {
            return Err(Error::FeatureOff(Feature::KillSwitch.as_str()));
        }
        crate::features::kill_switch::set(
            &self.cs.svc,
            tenant_id,
            paused,
            if paused {
                "paused by agency"
            } else {
                "resumed by agency"
            },
            &actor.email,
        )
        .await?;
        self.audit(
            agency_id,
            actor,
            if paused {
                "client_paused"
            } else {
                "client_resumed"
            },
            t.business_name,
        )
        .await
    }

    /// Sets or clears a client's monthly credit cap.
    pub async fn set_cap(
        &self,
        actor: &Actor,
        agency_id: &str,
        tenant_id: &str,
        monthly_credits: Option<u32>,
    ) -> Result<()> {
        self.require_plan(agency_id).await?;
        actor.at_least(Role::Manager)?;
        let t = self.cs.svc.tenant(tenant_id).await?;
        if t.agency_id.as_deref() != Some(agency_id) {
            return Err(Error::NotFound("client".into()));
        }
        match monthly_credits {
            Some(c) => {
                self.store
                    .save_cap(&ClientCap {
                        tenant_id: tenant_id.into(),
                        agency_id: agency_id.into(),
                        monthly_credits: c,
                    })
                    .await?
            }
            None => self.store.delete_cap(tenant_id).await?,
        }
        self.audit(
            agency_id,
            actor,
            "client_cap",
            format!(
                "{}: {}",
                t.business_name,
                monthly_credits
                    .map(|c| format!("{c} credits a month"))
                    .unwrap_or_else(|| "no cap".into())
            ),
        )
        .await
    }

    // ---- team

    pub async fn team(&self, actor: &Actor, agency_id: &str) -> Result<Vec<TeamMember>> {
        self.require_plan(agency_id).await?;
        actor.at_least(Role::ReadOnly)?;
        self.store.members_for(agency_id).await
    }

    pub async fn save_member(
        &self,
        actor: &Actor,
        agency_id: &str,
        email: &str,
        name: &str,
        role: Role,
    ) -> Result<TeamMember> {
        self.require_plan(agency_id).await?;
        actor.at_least(Role::Owner)?;
        let email = email.trim().to_lowercase();
        if !looks_like_email(&email) {
            return Err(Error::Invalid("that email doesn't look right".into()));
        }
        let m = TeamMember {
            agency_id: agency_id.into(),
            email: email.clone(),
            name: name.trim().chars().take(80).collect(),
            role,
            added_by: actor.email.clone(),
            added_at: self.now(),
        };
        self.store.save_member(&m).await?;
        self.audit(
            agency_id,
            actor,
            "team_member_saved",
            format!("{email} as {}", role_name(role)),
        )
        .await?;
        Ok(m)
    }

    pub async fn remove_member(&self, actor: &Actor, agency_id: &str, email: &str) -> Result<()> {
        actor.at_least(Role::Owner)?;
        let email = email.trim().to_lowercase();
        self.store.delete_member(agency_id, &email).await?;
        self.audit(agency_id, actor, "team_member_removed", email)
            .await
    }

    pub async fn activity(
        &self,
        actor: &Actor,
        agency_id: &str,
        limit: usize,
    ) -> Result<Vec<AuditEntry>> {
        actor.at_least(Role::ReadOnly)?;
        self.store.audit(agency_id, limit.min(500)).await
    }

    pub async fn credits(&self, actor: &Actor, agency_id: &str) -> Result<Option<CreditBalance>> {
        self.require_plan(agency_id).await?;
        actor.at_least(Role::ReadOnly)?;
        self.billing.balance(agency_id).await
    }

    // ---- client logins

    pub async fn logins(&self, actor: &Actor, agency_id: &str) -> Result<Vec<PortalUser>> {
        self.require_plan(agency_id).await?;
        actor.at_least(Role::ReadOnly)?;
        self.store.users_for(agency_id).await
    }

    /// Adds an analytics-only login and, when the agency has a verified domain, emails an invite.
    pub async fn add_user(
        &self,
        actor: &Actor,
        agency_id: &str,
        tenant_id: &str,
        email: &str,
        name: &str,
        monthly_report: bool,
    ) -> Result<PortalUser> {
        self.require_plan(agency_id).await?;
        actor.at_least(Role::Manager)?;
        let t = self.cs.svc.tenant(tenant_id).await?;
        if t.agency_id.as_deref() != Some(agency_id) {
            return Err(Error::Invalid(
                "that account isn't one of this agency's clients".into(),
            ));
        }
        let email = email.trim().to_lowercase();
        if !looks_like_email(&email) {
            return Err(Error::Invalid("that email doesn't look right".into()));
        }
        if self.store.user_by_email(agency_id, &email).await?.is_some() {
            return Err(Error::Invalid("that email already has a login".into()));
        }
        let u = PortalUser {
            id: uuid::Uuid::new_v4().to_string(),
            agency_id: agency_id.into(),
            tenant_id: tenant_id.into(),
            email: email.clone(),
            name: name.trim().chars().take(80).collect(),
            monthly_report,
            disabled: false,
            created_at: self.now(),
            last_report: None,
        };
        self.store.save_user(&u).await?;
        self.audit(
            agency_id,
            actor,
            "client_login_added",
            format!("{email} for {}", t.business_name),
        )
        .await?;
        if let Some(host) = self.primary_host(agency_id).await? {
            let s = self.settings(agency_id).await?;
            let text = format!(
                "Hi {},\n\n{} has set up a dashboard where you can see your calls, texts and bookings at any time:\n\nhttps://{host}/portal\n\nSign in with this email address ({email}). We'll email you a one-time link each time; there's no password to remember.{}\n\n{}",
                if u.name.is_empty() { "there" } else { &u.name },
                s.display_name,
                support_line(&s),
                s.display_name
            ) + &powered_line(&s);
            if let Err(e) = self
                .mailer
                .send(PortalEmail {
                    to: email,
                    from_name: s.from_name(),
                    reply_to: s.support_email.clone(),
                    subject: format!("Your {} dashboard", s.display_name),
                    text,
                    attachments: vec![],
                })
                .await
            {
                tracing::warn!(error = %e, "invite not sent");
            }
        }
        Ok(u)
    }

    pub async fn update_user(
        &self,
        actor: &Actor,
        agency_id: &str,
        user_id: &str,
        monthly_report: Option<bool>,
        disabled: Option<bool>,
    ) -> Result<PortalUser> {
        self.require_plan(agency_id).await?;
        actor.at_least(Role::Manager)?;
        let mut u = self
            .store
            .get_user(user_id)
            .await?
            .filter(|u| u.agency_id == agency_id)
            .ok_or_else(|| Error::NotFound("login".into()))?;
        if let Some(m) = monthly_report {
            u.monthly_report = m;
        }
        if let Some(d) = disabled {
            u.disabled = d;
            if d {
                self.store.delete_tokens_for(&u.id).await?;
            }
        }
        self.store.save_user(&u).await?;
        self.audit(agency_id, actor, "client_login_changed", u.email.clone())
            .await?;
        Ok(u)
    }

    pub async fn remove_user(&self, actor: &Actor, agency_id: &str, user_id: &str) -> Result<()> {
        actor.at_least(Role::Manager)?;
        let u = self
            .store
            .get_user(user_id)
            .await?
            .filter(|u| u.agency_id == agency_id)
            .ok_or_else(|| Error::NotFound("login".into()))?;
        self.store.delete_tokens_for(&u.id).await?;
        self.store.delete_user(&u.id).await?;
        self.audit(agency_id, actor, "client_login_removed", u.email)
            .await
    }

    /// The first verified domain, for links in emails.
    pub async fn primary_host(&self, agency_id: &str) -> Result<Option<String>> {
        Ok(self
            .store
            .domains_for(agency_id)
            .await?
            .into_iter()
            .filter(|d| d.status == DomainStatus::Verified)
            .min_by_key(|d| d.verified_at)
            .map(|d| d.host))
    }

    /// Emails a sign-in link when the email has a login here. Says nothing about whether it did,
    /// so nobody can test which emails have logins.
    pub async fn request_link(&self, agency_id: &str, host: &str, email: &str) -> Result<()> {
        let email = email.trim().to_lowercase();
        let Some(u) = self.store.user_by_email(agency_id, &email).await? else {
            return Ok(());
        };
        if u.disabled || !self.client_still_under(&u).await? {
            return Ok(());
        }
        let now = self.now();
        if self
            .store
            .links_since(&u.id, now - Duration::hours(1))
            .await?
            >= self.cfg.links_per_hour
        {
            return Ok(());
        }
        let raw = random_token(32);
        self.store
            .save_token(&PortalToken {
                hash: hash(&raw),
                user_id: u.id.clone(),
                kind: TokenKind::Link,
                created_at: now,
                expires_at: now + Duration::minutes(self.cfg.link_minutes),
            })
            .await?;
        let s = self.settings(agency_id).await?;
        let text = format!(
            "Hi {},\n\nUse this link to sign in to your {} dashboard. It works once and expires in {} minutes:\n\nhttps://{host}/portal/auth?t={raw}\n\nIf you didn't ask for it, you can ignore this email.{}\n\n{}",
            if u.name.is_empty() { "there" } else { &u.name },
            s.display_name,
            self.cfg.link_minutes,
            support_line(&s),
            s.display_name
        ) + &powered_line(&s);
        self.mailer
            .send(PortalEmail {
                to: u.email.clone(),
                from_name: s.from_name(),
                reply_to: s.support_email.clone(),
                subject: format!("Your sign-in link for {}", s.display_name),
                text,
                attachments: vec![],
            })
            .await
    }

    /// Trades a one-time link for a session. Returns the raw session token for the cookie.
    pub async fn redeem_link(
        &self,
        agency_id: &str,
        raw: &str,
    ) -> Result<Option<(String, PortalUser)>> {
        let now = self.now();
        let Some(t) = self.store.take_token(&hash(raw), TokenKind::Link).await? else {
            return Ok(None);
        };
        if t.expires_at <= now {
            return Ok(None);
        }
        let Some(u) = self.store.get_user(&t.user_id).await? else {
            return Ok(None);
        };
        if u.agency_id != agency_id || u.disabled || !self.client_still_under(&u).await? {
            return Ok(None);
        }
        let session = random_token(32);
        self.store
            .save_token(&PortalToken {
                hash: hash(&session),
                user_id: u.id.clone(),
                kind: TokenKind::Session,
                created_at: now,
                expires_at: now + Duration::days(self.cfg.session_days),
            })
            .await?;
        Ok(Some((session, u)))
    }

    /// The signed-in client for a session cookie on this agency's domain.
    pub async fn session_user(
        &self,
        agency_id: &str,
        raw: &str,
    ) -> Result<Option<(PortalUser, Tenant)>> {
        let Some(t) = self.store.get_token(&hash(raw)).await? else {
            return Ok(None);
        };
        if t.kind != TokenKind::Session || t.expires_at <= self.now() {
            return Ok(None);
        }
        let Some(u) = self.store.get_user(&t.user_id).await? else {
            return Ok(None);
        };
        if u.agency_id != agency_id || u.disabled {
            return Ok(None);
        }
        let Some(tenant) = self.cs.svc.store.get_tenant(&u.tenant_id).await? else {
            return Ok(None);
        };
        if tenant.agency_id.as_deref() != Some(agency_id) {
            return Ok(None);
        }
        Ok(Some((u, tenant)))
    }

    pub async fn sign_out(&self, raw: &str) -> Result<()> {
        self.store.delete_token(&hash(raw)).await
    }

    async fn client_still_under(&self, u: &PortalUser) -> Result<bool> {
        Ok(self
            .cs
            .svc
            .store
            .get_tenant(&u.tenant_id)
            .await?
            .map(|t| t.agency_id.as_deref() == Some(u.agency_id.as_str()))
            .unwrap_or(false))
    }
}

/// The "Powered by" line at the end of a client email, when the agency shows it.
pub(crate) fn powered_line(s: &PortalSettings) -> String {
    if s.powered_by {
        format!("\n\n{POWERED_BY}")
    } else {
        String::new()
    }
}

fn support_line(s: &PortalSettings) -> String {
    match (&s.support_email, &s.support_phone) {
        (Some(e), Some(p)) => format!("\n\nQuestions? Email {e} or call {p}."),
        (Some(e), None) => format!("\n\nQuestions? Email {e}."),
        (None, Some(p)) => format!("\n\nQuestions? Call {p}."),
        (None, None) => String::new(),
    }
}

// ---------------------------------------------------------------------------------------------
// Per-client credit caps

/// Wraps the host's meter and refuses spends past a client's monthly cap. A refused spend is
/// handled like being out of credits: calls ring through, texts don't go out.
pub struct CappedMeter {
    pub inner: Arc<dyn UsageMeter>,
    pub portal: Arc<dyn store::PortalStore>,
    pub campaigns: Arc<dyn crate::campaigns::store::CampaignStore>,
    pub tenants: Arc<dyn crate::store::Store>,
    pub clock: Arc<dyn crate::clock::Clock>,
}

#[async_trait]
impl UsageMeter for CappedMeter {
    async fn can_spend(&self, tenant_id: &str, action: Action, credits: u32) -> Result<bool> {
        if let Some(cap) = self.portal.get_cap(tenant_id).await? {
            if let Some(t) = self.tenants.get_tenant(tenant_id).await? {
                if t.agency_id.as_deref() == Some(cap.agency_id.as_str()) {
                    let tz: chrono_tz::Tz =
                        t.timezone.parse().unwrap_or(chrono_tz::America::New_York);
                    let now = self.clock.now();
                    let today = now.with_timezone(&tz).date_naive();
                    let first = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap();
                    let start = tz
                        .from_local_datetime(&first.and_hms_opt(0, 0, 0).unwrap())
                        .earliest()
                        .map(|d| d.with_timezone(&Utc))
                        .unwrap_or(now);
                    let used: u32 = self
                        .campaigns
                        .events(Some(tenant_id), start, now + Duration::seconds(1))
                        .await?
                        .iter()
                        .map(|e| e.credits)
                        .sum();
                    if used + credits > cap.monthly_credits {
                        return Ok(false);
                    }
                }
            }
        }
        self.inner.can_spend(tenant_id, action, credits).await
    }
    async fn charge(
        &self,
        tenant_id: &str,
        action: Action,
        units: u32,
        credits: u32,
    ) -> Result<()> {
        self.inner.charge(tenant_id, action, units, credits).await
    }
    async fn plan_status(&self, tenant_id: &str) -> Result<Option<PlanStatus>> {
        self.inner.plan_status(tenant_id).await
    }
}

// ---------------------------------------------------------------------------------------------
// Helpers

pub fn verify_name(host: &str) -> String {
    format!("_portal-verify.{host}")
}

/// Lower-case host name, letters, digits and hyphens, at least two labels.
pub fn normalize_host(h: &str) -> Result<String> {
    let h = h.trim().trim_end_matches('.').to_lowercase();
    let h = h
        .strip_prefix("https://")
        .or_else(|| h.strip_prefix("http://"))
        .unwrap_or(&h)
        .trim_end_matches('/')
        .to_string();
    let labels: Vec<&str> = h.split('.').collect();
    let ok = h.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
        && !labels.last().unwrap().chars().all(|c| c.is_ascii_digit());
    if ok {
        Ok(h)
    } else {
        Err(Error::Invalid(
            "enter a domain like reports.youragency.com".into(),
        ))
    }
}

pub fn is_hex_color(c: &str) -> bool {
    c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|x| x.is_ascii_hexdigit())
}

fn safe_https(u: &str) -> bool {
    u.starts_with("https://")
        && u.len() <= 500
        && !u.contains(['"', '<', '>', ' ', '\'', '\\', '(', ')'])
}

fn looks_like_email(e: &str) -> bool {
    let e = e.trim();
    e.len() <= 254
        && !e.contains([' ', '<', '>', '"', ',', '\n', '\r'])
        && e.split_once('@')
            .map(|(a, b)| {
                !a.is_empty() && b.contains('.') && !b.starts_with('.') && !b.ends_with('.')
            })
            .unwrap_or(false)
}

fn luminance(hex: &str) -> f64 {
    let ch = |i: usize| {
        let v = u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or(0) as f64 / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(1) + 0.7152 * ch(3) + 0.0722 * ch(5)
}

/// WCAG contrast ratio between two `#rrggbb` colors (1 to 21).
pub fn contrast(a: &str, b: &str) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    let (hi, lo) = if x > y { (x, y) } else { (y, x) };
    (hi + 0.05) / (lo + 0.05)
}

/// Plain-words warnings when text would be hard to read on the chosen colors.
pub fn color_warnings(s: &PortalSettings) -> Vec<String> {
    let mut w = vec![];
    if contrast("#ffffff", &s.primary_color) < 4.5 {
        w.push(format!("White text on your main color {} is hard to read. A darker main color works better for buttons and headers.", s.primary_color));
    }
    if contrast("#1b1f24", &s.background_color) < 7.0 {
        w.push(format!(
            "Dark text on your background {} is hard to read. A lighter background works better.",
            s.background_color
        ));
    }
    if contrast(&s.primary_color, &s.accent_color) < 1.5 {
        w.push("Your main and second colors are very close, so chart lines will be hard to tell apart.".into());
    }
    w
}

pub fn random_token(bytes: usize) -> String {
    use base64::Engine;
    use ring::rand::{SecureRandom, SystemRandom};
    let mut b = vec![0u8; bytes];
    SystemRandom::new().fill(&mut b).expect("system random");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

pub fn hash(raw: &str) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, raw.as_bytes());
    d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests;
