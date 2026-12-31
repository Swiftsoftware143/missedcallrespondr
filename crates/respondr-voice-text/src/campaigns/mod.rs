//! # Campaigns: template library, visual flows, switching by schedule, split tests, analytics
//!
//! | Part | Module | Switch |
//! |---|---|---|
//! | Flow graph (what the builder draws) and its checks | [`flow`] | `campaign_templates` |
//! | Template library (built-in templates and scripts, admin assign, plan unlocks) | [`library`] | `campaign_templates` |
//! | Downloads as Word (.docx), plain text and JSON | [`export`] | `campaign_templates` |
//! | Runs a flow: answers calls, call menus, voicemail, texts, YES/NO replies | [`runner`] | `campaign_flows` |
//! | Which campaign runs on a number: schedule, manual toggle | [`schedule`] | `campaign_switching` |
//! | Split tests between campaigns, results and winner | [`split`] | `split_testing` |
//! | Usage and credits per action | [`usage`] | (always on with flows) |
//! | Analytics dashboard data | [`analytics`] | always on, no switch (the first screen after sign-in) |
//! | HTTP API for the admin and app screens | [`routes`] | per route |
//! | Entry points for Respondr's call/text/missed-call paths | [`events`] | `campaign_flows` |
//!
//! Everything here is added next to the 16 modules, not inside them. It has its own store trait
//! ([`store::CampaignStore`]), its own tables (`migrations/*/20261227000002_*`) and its own
//! services struct ([`CampaignServices`]) that wraps the existing [`crate::Services`], so hosts
//! that already wired the 16 modules change nothing there.
//!
//! Every text a flow sends goes through [`crate::gate::Messenger`], so the kill switch, STOP,
//! consent, 10DLC, quiet hours and the daily limit apply to campaigns exactly as to everything else.

pub mod analytics;
pub mod digest;
pub mod drops;
pub mod events;
pub mod export;
pub mod flow;
pub mod library;
pub mod routes;
pub mod runner;
pub mod schedule;
pub mod split;
pub mod store;
pub mod usage;

#[cfg(test)]
mod tests;

use crate::Services;
use chrono::{DateTime, NaiveDate, Utc};
use flow::{Flow, TimeWindow, Trigger};
use serde::{Deserialize, Serialize};
pub(crate) use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// The existing services plus the campaign store and the credit meter.
#[derive(Clone)]
pub struct CampaignServices {
    pub svc: Services,
    pub store: Arc<dyn store::CampaignStore>,
    pub meter: Arc<dyn usage::UsageMeter>,
    pub costs: usage::CreditCosts,
}

impl CampaignServices {
    pub fn new(
        svc: Services,
        store: Arc<dyn store::CampaignStore>,
        meter: Arc<dyn usage::UsageMeter>,
    ) -> Self {
        Self {
            svc,
            store,
            meter,
            costs: usage::CreditCosts::default(),
        }
    }
    pub async fn on(&self, f: crate::Feature, tenant_id: &str) -> crate::Result<bool> {
        self.svc.on(f, tenant_id).await
    }
}

// ---------------------------------------------------------------------------------------------
// Templates

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Temperature {
    Cold,
    Warm,
    Hot,
}

/// The same labels Agent Hub templates carry, so both libraries filter the same way.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Labels {
    /// Marketing strategy label, e.g. "Speed to Lead", "Give Give Ask", "Jab Jab Hook".
    pub strategy: String,
    /// Who the template is for: a cold, warm or hot lead.
    pub temperature: Temperature,
    /// Business types it suits (shown as "Good for").
    pub good_for: Vec<String>,
    /// Where SwiftSoftware's own businesses use it (shown as "We use it for").
    #[serde(default)]
    pub we_use_it_for: Vec<String>,
}

/// One block of wording. A recorded or spoken part is a script for a voice or a recording;
/// a text part is sent as an SMS.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptPart {
    pub key: String,
    pub title: String,
    pub text: String,
    /// Read aloud or recorded (true) or texted (false).
    pub spoken: bool,
    /// Direction for whoever records it, e.g. "friendly, under 20 seconds".
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// Comes with every plan (missed-call text-back, call menu, inbound text).
    Core,
    /// Needs an add-on switched on (Voice receptionist, Smart texting).
    AddOn,
    /// Made by the admin or a client.
    Custom,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Template {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub category: Category,
    /// Which add-on it belongs to, shown in the library ("Voice receptionist", "Smart texting").
    #[serde(default)]
    pub add_on: Option<String>,
    pub trigger: Trigger,
    pub labels: Labels,
    /// Switches that must be on for this client before the template can go live.
    #[serde(default)]
    pub requires: Vec<crate::Feature>,
    pub script: Vec<ScriptPart>,
    /// The prefilled flow for the builder. Script-only templates have none.
    #[serde(default)]
    pub flow: Option<Flow>,
    /// Payment plan slugs that unlock it in the user menu. Empty = every plan.
    #[serde(default)]
    pub plan_slugs: Vec<String>,
    /// Monthly drop date; hidden from users before this day.
    #[serde(default)]
    pub released_on: Option<NaiveDate>,
    pub built_in: bool,
    pub version: u32,
    /// Choices still waiting on David, shown on the template.
    #[serde(default)]
    pub to_confirm: Vec<String>,
    /// Placeholder defaults, e.g. service = "getting your website ADA compliant".
    #[serde(default)]
    pub defaults: HashMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Assignment {
    pub template_id: String,
    pub tenant_id: String,
    pub assigned_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------------------------
// Monthly template drops

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropStatus {
    Queued,
    Released,
    Cancelled,
}

/// Library templates queued for a release month, linked to payment plan slugs (empty = every
/// plan). On the release date each matching account gets one delivery per template.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TemplateDrop {
    pub id: String,
    pub name: String,
    /// 'YYYY-MM' — the month the drop is announced under.
    pub release_month: String,
    pub release_date: NaiveDate,
    /// Payment plan slugs that get this drop. Empty = every plan.
    #[serde(default)]
    pub plan_slugs: Vec<String>,
    /// Library template ids included in the drop.
    #[serde(default)]
    pub template_ids: Vec<String>,
    #[serde(default)]
    pub note: String,
    pub status: DropStatus,
    #[serde(default)]
    pub released_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One template delivered to one client account by a drop. Unique per (drop, template, tenant).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Delivery {
    pub drop_id: String,
    pub template_id: String,
    pub tenant_id: String,
    #[serde(default)]
    pub plan_slug: String,
    pub delivered_at: DateTime<Utc>,
    #[serde(default)]
    pub seen_at: Option<DateTime<Utc>>,
}

// ---------------------------------------------------------------------------------------------
// A client's campaigns

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CampaignStatus {
    Draft,
    Live,
    Paused,
}

/// A client's own copy of a template: its flow (edited in the builder) and filled-in placeholders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Campaign {
    pub id: String,
    pub tenant_id: String,
    pub name: String,
    #[serde(default)]
    pub template_id: Option<String>,
    pub flow: Flow,
    #[serde(default)]
    pub vars: HashMap<String, String>,
    pub status: CampaignStatus,
    pub updated_at: DateTime<Utc>,
}

/// What a number runs: one campaign, or a split test between campaigns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Target {
    Campaign { campaign_id: String },
    Split { test_id: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleSlot {
    pub id: String,
    /// Shown on the week grid, e.g. "Text-back days".
    pub label: String,
    pub window: TimeWindow,
    pub target: Target,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManualOverride {
    pub target: Target,
    /// None = until switched back.
    pub until: Option<DateTime<Utc>>,
    pub set_at: DateTime<Utc>,
}

/// The campaign plan for one phone number. One campaign is active at a time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NumberPlan {
    pub tenant_id: String,
    pub number: String,
    pub slots: Vec<ScheduleSlot>,
    /// Runs when no slot matches.
    pub default_target: Option<Target>,
    pub manual: Option<ManualOverride>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Goal {
    /// Texted back at all.
    Replied,
    /// Replied YES.
    Yes,
    /// Booked a time.
    Booked,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Arm {
    /// "a", "b", ...
    pub key: String,
    pub campaign_id: String,
    pub weight: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitStatus {
    Running,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SplitTest {
    pub id: String,
    pub tenant_id: String,
    pub name: String,
    pub arms: Vec<Arm>,
    pub goal: Goal,
    /// People per arm before a winner can be called.
    pub min_sample: u32,
    pub status: SplitStatus,
    pub started_at: DateTime<Utc>,
    #[serde(default)]
    pub ended_at: Option<DateTime<Utc>>,
}

// ---------------------------------------------------------------------------------------------
// Runs and events

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitKind {
    /// A Telnyx call event (speak/playback ended, gather ended, recording saved).
    Call,
    /// A text back from the lead.
    Reply,
    /// A timer (Wait step).
    Timer,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Waiting {
    pub kind: WaitKind,
    /// For Reply and Timer: when to give up / go on (worker).
    pub until: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Active,
    Done,
}

/// One person going through one campaign.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub tenant_id: String,
    pub campaign_id: String,
    pub phone: String,
    pub trigger: Trigger,
    #[serde(default)]
    pub split_test_id: Option<String>,
    #[serde(default)]
    pub arm: Option<String>,
    #[serde(default)]
    pub schedule_slot: Option<String>,
    /// The step the run is on.
    pub node: String,
    pub waiting: Option<Waiting>,
    #[serde(default)]
    pub call_control_id: Option<String>,
    pub call_live: bool,
    #[serde(default)]
    pub call_answered_at: Option<DateTime<Utc>>,
    pub texts_sent: u32,
    #[serde(default)]
    pub last_inbound_at: Option<DateTime<Utc>>,
    /// Filled placeholders plus what the run learned (voicemail link, menu key pressed).
    #[serde(default)]
    pub vars: HashMap<String, String>,
    pub status: RunStatus,
    pub started_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One thing that happened, for analytics and split-test results.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: String,
    pub tenant_id: String,
    #[serde(default)]
    pub campaign_id: Option<String>,
    #[serde(default)]
    pub run_id: Option<String>,
    pub phone: String,
    /// See [`kinds`].
    pub kind: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub split_test_id: Option<String>,
    #[serde(default)]
    pub arm: Option<String>,
    #[serde(default)]
    pub schedule_slot: Option<String>,
    /// Credits this action used (0 for free actions).
    pub credits: u32,
    /// Units for minutes and segments.
    pub units: u32,
    pub at: DateTime<Utc>,
}

/// Event kinds.
pub mod kinds {
    pub const MISSED_CALL: &str = "missed_call";
    pub const ENTERED: &str = "entered";
    pub const CALL_ANSWERED: &str = "call_answered";
    pub const MENU_KEY: &str = "menu_key";
    pub const MENU_TIMEOUT: &str = "menu_timeout";
    pub const VOICEMAIL: &str = "voicemail";
    pub const SMS_SENT: &str = "sms_sent";
    pub const SMS_HELD: &str = "sms_held";
    pub const SMS_BLOCKED: &str = "sms_blocked";
    pub const SMS_RECEIVED: &str = "sms_received";
    pub const REPLIED: &str = "replied";
    pub const YES: &str = "yes";
    pub const NO: &str = "no";
    pub const NO_MATCH: &str = "no_match";
    pub const NO_REPLY: &str = "no_reply";
    pub const TIMES_OFFERED: &str = "times_offered";
    pub const BOOKED: &str = "booked";
    pub const CALLBACK_OFFERED: &str = "callback_offered";
    pub const OWNER_NOTIFIED: &str = "owner_notified";
    pub const CLOSED: &str = "closed";
    pub const OWNER_SUMMARY: &str = "owner_summary";
    pub const REOPENED: &str = "reopened";
    pub const OPTED_OUT: &str = "opted_out";
    pub const TRANSFERRED: &str = "transferred";
    pub const TO_RECEPTIONIST: &str = "to_receptionist";
    pub const CALL_MINUTES: &str = "call_minutes";
    pub const RECEPTIONIST_MINUTES: &str = "receptionist_minutes";
    pub const FINISHED: &str = "finished";
}

pub(crate) fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Placeholder values for a client: its own info first, then the campaign's, then the template's.
pub fn vars_for(tenant: &crate::types::Tenant, campaign: &Campaign) -> HashMap<String, String> {
    let mut v = HashMap::new();
    v.insert("business".into(), tenant.business_name.clone());
    let k = &tenant.knowledge;
    for (key, field) in [
        ("owner_name", "owner_name"),
        ("service", "main_service"),
        ("hours", "hours_text"),
        ("website", "website"),
    ] {
        if let Some(s) = k[field].as_str() {
            v.insert(key.into(), s.into());
        }
    }
    for (a, b) in &campaign.vars {
        v.insert(a.clone(), b.clone());
    }
    v
}
