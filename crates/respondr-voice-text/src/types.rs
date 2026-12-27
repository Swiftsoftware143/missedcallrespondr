//! Shared records. Ids are strings so they fit both UUID and integer keys in the host app.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One client account (a business) in Respondr.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Tenant {
    pub id: String,
    pub business_name: String,
    /// IANA zone, e.g. "America/New_York". Used when the lead's own zone is unknown.
    pub timezone: String,
    /// The client's Respondr number (E.164) that texts and calls go out from.
    pub sending_number: Option<String>,
    /// Telnyx Call Control application (connection) id for this client's calls.
    pub call_connection_id: Option<String>,
    /// Telnyx messaging profile id.
    pub messaging_profile_id: Option<String>,
    /// Where an owner alert or a live transfer goes.
    pub owner_phone: Option<String>,
    /// The VA to page for the two-minute alarm (falls back to `Config::default_va_phone`).
    pub va_phone: Option<String>,
    /// Agency account this client sits under (agency client portal), if any.
    #[serde(default)]
    pub agency_id: Option<String>,
    /// Free-form business info the receptionist answers from (hours, services, area, prices).
    pub knowledge: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Sms,
    /// Calls with an AI or recorded voice: callbacks and voicemail drops.
    Voice,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Sms => "sms",
            Channel::Voice => "voice",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "sms" => Some(Channel::Sms),
            "voice" => Some(Channel::Voice),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentStatus {
    Granted,
    Revoked,
}

/// One consent event. Kept at least `consent_retention_years`; never updated, only appended.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConsentRecord {
    pub id: String,
    pub tenant_id: String,
    pub phone: String,
    pub channel: Channel,
    pub status: ConsentStatus,
    /// Where it came from: "web form", "keyword LEAK", "STOP reply", "verbal on call", "import".
    pub source: String,
    /// The exact words the person agreed to, or the reply they sent.
    pub evidence: String,
    pub captured_at: DateTime<Utc>,
}

/// Why a message or call is going out. Decides which checks apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendKind {
    /// A reply inside a conversation the person is in right now (they just texted or are on the call).
    Reply,
    /// The first text after a missed call.
    TextBack,
    /// Anything the business starts: follow-ups, callbacks, voicemail drops, reminders.
    Unprompted,
    /// A page to staff (the VA or the owner) about the client's own leads.
    StaffAlert,
}

impl SendKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SendKind::Reply => "reply",
            SendKind::TextBack => "text_back",
            SendKind::Unprompted => "unprompted",
            SendKind::StaffAlert => "staff_alert",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "reply" => Some(SendKind::Reply),
            "text_back" => Some(SendKind::TextBack),
            "unprompted" => Some(SendKind::Unprompted),
            "staff_alert" => Some(SendKind::StaffAlert),
            _ => None,
        }
    }
    /// Counted against the daily limit and held for quiet hours.
    pub fn is_unprompted(self) -> bool {
        matches!(self, SendKind::Unprompted)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TendlcStatus {
    Draft,
    Submitted,
    Approved,
    Rejected,
}

impl TendlcStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TendlcStatus::Draft => "draft",
            TendlcStatus::Submitted => "submitted",
            TendlcStatus::Approved => "approved",
            TendlcStatus::Rejected => "rejected",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "draft" => Some(Self::Draft),
            "submitted" => Some(Self::Submitted),
            "approved" => Some(Self::Approved),
            "rejected" => Some(Self::Rejected),
            _ => None,
        }
    }
}

/// The 10DLC brand and campaign fields collected during onboarding.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct TendlcIntake {
    pub legal_name: String,
    /// "private_profit", "public_profit", "non_profit", "sole_proprietor", "government".
    pub entity_type: String,
    /// Business tax id. Required by carriers for every entity type except sole proprietor.
    /// Stored only in the client's own registration row; never logged.
    pub tax_id: Option<String>,
    pub website: String,
    pub street: String,
    pub city: String,
    pub state: String,
    pub postal_code: String,
    pub contact_name: String,
    pub contact_email: String,
    pub contact_phone: String,
    pub vertical: String,
    /// Campaign use case, e.g. "CUSTOMER_CARE", "MIXED", "MARKETING".
    pub use_case: String,
    pub description: String,
    /// How people opt in, in words a carrier reviewer can check (form URL, keyword, call script).
    pub opt_in_description: String,
    pub sample_messages: Vec<String>,
    pub help_message: String,
    pub stop_message: String,
    pub expected_monthly_volume: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TendlcRegistration {
    pub tenant_id: String,
    pub intake: TendlcIntake,
    pub status: TendlcStatus,
    pub campaign_id: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KillSwitch {
    pub tenant_id: String,
    pub on: bool,
    pub reason: String,
    pub set_by: String,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MissedCall {
    pub id: String,
    pub tenant_id: String,
    pub caller: String,
    pub at: DateTime<Utc>,
    pub texted_at: Option<DateTime<Utc>>,
    pub alarmed_at: Option<DateTime<Utc>>,
}

/// A call this crate is handling (receptionist, callback or voicemail drop).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CallRecord {
    pub id: String,
    pub tenant_id: String,
    pub call_control_id: String,
    /// "inbound" or "outbound".
    pub direction: String,
    /// "receptionist", "callback", "voicemail_drop".
    pub purpose: String,
    pub caller: String,
    pub state: CallState,
    pub turns: u32,
    pub transcript: Vec<TranscriptLine>,
    pub recording_url: Option<String>,
    pub urgency: Option<u8>,
    pub outcome: Option<String>,
    /// Slots offered out loud, waiting for the caller's pick.
    pub offered_slots: Vec<crate::coreswift::Slot>,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    /// Voicemail drop: the audio to play after the beep.
    pub audio_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallState {
    Ringing,
    Greeting,
    Listening,
    Offering,
    TakingMessage,
    Transferring,
    Dropping,
    Ended,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranscriptLine {
    /// "caller" or "assistant".
    pub who: String,
    pub text: String,
    pub at: DateTime<Utc>,
}

/// A text or call held back by quiet hours, sent by the worker when the window opens.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DeferredJob {
    pub id: String,
    pub tenant_id: String,
    pub phone: String,
    /// "sms", "callback", "voicemail_drop".
    pub job: String,
    pub payload: Value,
    pub run_at: DateTime<Utc>,
    pub attempts: u32,
    pub done: bool,
}

/// Per-person conversation state used by the texting modules (booking offer, qualifying
/// questions, plan-cancel confirmation, Leak Check intake).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ThreadState {
    pub tenant_id: String,
    pub phone: String,
    /// "booking_offer", "qualifying", "confirm_cancel", "leak_check".
    pub kind: String,
    pub data: Value,
    pub expires_at: DateTime<Utc>,
}

/// Link from a Respondr client to a Swift Agent Hub deployment.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HubLink {
    pub tenant_id: String,
    pub hub_base_url: String,
    pub deployment_key: String,
    /// Sent with each hand-off; matches the deployment's `shared_secret` setting in Agent Hub.
    pub shared_secret: String,
    /// "notify": Respondr texts back and tells the hub; "hub_conversation": the hub texts back.
    pub mode: String,
    pub linked_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LeakCheck {
    pub id: String,
    pub tenant_id: String,
    pub phone: String,
    pub business_name: Option<String>,
    pub business_phone: Option<String>,
    /// "asked_name", "asked_phone", "ready".
    pub step: String,
    pub created_at: DateTime<Utc>,
}

/// A lead the text-back qualified.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct QualifiedLead {
    pub tenant_id: String,
    pub phone: String,
    pub name: Option<String>,
    pub caller_name_lookup: Option<String>,
    pub line_type: Option<String>,
    pub answers: Vec<(String, String)>,
    pub score: u8,
    pub tags: Vec<String>,
    /// Provenance (ONE Lead Bank): the campaign this lead came from (`campaigns.id`). `None` = no
    /// campaign attached — never guessed.
    #[serde(default)]
    pub campaign_id: Option<String>,
    /// Snapshot of the campaign name at the moment the lead was captured.
    #[serde(default)]
    pub campaign_name: Option<String>,
    /// The WAY the lead arrived, stamped by the module that captured it:
    /// `voice_receptionist` | `missed_call_textback` | `outbound_caller` | `voicemail_drop` |
    /// `sms_reply` | ...
    #[serde(default)]
    pub arrived_via: Option<String>,
}

/// Brand for an agency's client portal (semi white label: logo, colours, own domain).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Brand {
    /// Agency id the brand belongs to.
    pub owner_id: String,
    pub display_name: String,
    /// Short name at the start of texts, e.g. "Acme Plumbing".
    pub sender_name: String,
    pub support_phone: Option<String>,
    pub support_url: Option<String>,
    pub logo_url: Option<String>,
    /// Custom dashboard domain for the agency.
    pub domain: Option<String>,
    /// Kept for compatibility; the client portal is governed by `agency_portal`, not this flag.
    pub hide_product_name: bool,
}

/// An agency account that can run the client portal.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Agency {
    pub id: String,
    pub name: String,
    pub owner_email: String,
}

/// An outbound message log line (for daily limits and reports).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OutboundLog {
    pub tenant_id: String,
    pub phone: String,
    pub channel: Channel,
    pub kind: SendKind,
    pub at: DateTime<Utc>,
    pub body: String,
}
