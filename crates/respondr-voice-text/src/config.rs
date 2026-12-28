//! Feature switches and settings. Every capability compiled into this crate is **on by default**
//! — app-wide and for every client account — so a new feature needs no switch flipped to ship on
//! (David's standing rule, Duet 01MAY9P0W58AXFS99VSQD0MX43). Turning one off is explicit: the
//! whole app by naming it with a leading `-` in `RESPONDR_FEATURES` or `RESPONDR_FEATURE_<NAME>=0`
//! (or not mounting the crate at all: `RESPONDR_VOICE_TEXT`), one client account by a
//! `respondr_tenant_features` row with `enabled = 0`.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
// The analytics dashboards have no switch (David, Dec 28: "it's supposed to start on when people
// log in, that's not even an option to cut it off" and "All analytic dashboard should be like
// that"). They are always on and are the first screen after sign-in.
pub enum Feature {
    VoiceReceptionist,
    OutboundCaller,
    CallRecording,
    VoicemailDrop,
    ThreadBooking,
    TwoMinuteAlarm,
    LeadFinder,
    HubLink,
    TendlcIntake,
    TendlcGate,
    QuietHours,
    ConsentRecords,
    KillSwitch,
    PauseByText,
    LeakCheck,
    /// Campaign template library, downloads and the visual builder's save/validate API.
    CampaignTemplates,
    /// Runs campaign flows: answering calls with a call menu, flow texts, YES/NO replies.
    CampaignFlows,
    /// Picks which campaign runs on a number by schedule, with a manual toggle.
    CampaignSwitching,
    /// Split tests between campaigns (or inside a flow) on the same number.
    SplitTesting,
    /// Agency client portal: analytics-only client logins on the agency's own domain, with
    /// downloads and monthly reports. Agencies on the Agency plan only.
    AgencyPortal,
}

impl Feature {
    pub const ALL: [Feature; 20] = [
        Feature::VoiceReceptionist,
        Feature::OutboundCaller,
        Feature::CallRecording,
        Feature::VoicemailDrop,
        Feature::ThreadBooking,
        Feature::TwoMinuteAlarm,
        Feature::LeadFinder,
        Feature::HubLink,
        Feature::TendlcIntake,
        Feature::TendlcGate,
        Feature::QuietHours,
        Feature::ConsentRecords,
        Feature::KillSwitch,
        Feature::PauseByText,
        Feature::LeakCheck,
        Feature::CampaignTemplates,
        Feature::CampaignFlows,
        Feature::CampaignSwitching,
        Feature::SplitTesting,
        Feature::AgencyPortal,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Feature::VoiceReceptionist => "voice_receptionist",
            Feature::OutboundCaller => "outbound_caller",
            Feature::CallRecording => "call_recording",
            Feature::VoicemailDrop => "voicemail_drop",
            Feature::ThreadBooking => "thread_booking",
            Feature::TwoMinuteAlarm => "two_minute_alarm",
            Feature::LeadFinder => "lead_finder",
            Feature::HubLink => "hub_link",
            Feature::TendlcIntake => "tendlc_intake",
            Feature::TendlcGate => "tendlc_gate",
            Feature::QuietHours => "quiet_hours",
            Feature::ConsentRecords => "consent_records",
            Feature::KillSwitch => "kill_switch",
            Feature::PauseByText => "pause_by_text",
            Feature::LeakCheck => "leak_check",
            Feature::CampaignTemplates => "campaign_templates",
            Feature::CampaignFlows => "campaign_flows",
            Feature::CampaignSwitching => "campaign_switching",
            Feature::SplitTesting => "split_testing",
            Feature::AgencyPortal => "agency_portal",
        }
    }

    pub fn parse(s: &str) -> Option<Feature> {
        Feature::ALL
            .iter()
            .copied()
            .find(|f| f.as_str() == s.trim())
    }
}

/// App-wide switches. EVERY feature is on by default — a new `Feature` variant compiles in
/// switched on, with no env edit (David: "whenever I want something add it to the code … because
/// I want them now"). Overrides, both optional:
/// - `RESPONDR_FEATURES` — comma list; a bare slug turns that feature ON, a slug with a leading
///   `-` or `!` turns it OFF (`-kill_switch`).
/// - `RESPONDR_FEATURE_<NAME>=0|false|off` turns one feature off; `=1|true|on` turns it on.
/// Turning the whole crate off is the mount switch (`RESPONDR_VOICE_TEXT`), not this list.
#[derive(Debug, Clone, Default)]
pub struct Switches {
    on: HashSet<Feature>,
}

impl Switches {
    pub fn none() -> Self {
        Self::default()
    }
    pub fn with(mut self, f: Feature) -> Self {
        self.on.insert(f);
        self
    }
    pub fn all() -> Self {
        Self {
            on: Feature::ALL.into_iter().collect(),
        }
    }
    pub fn is_on(&self, f: Feature) -> bool {
        self.on.contains(&f)
    }
    pub fn from_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        // Default ON: every feature in this build is on unless it is named off below.
        let mut s = Self::all();
        if let Some(list) = get("RESPONDR_FEATURES") {
            for raw in list.split(',') {
                let name = raw.trim();
                let (off, slug) = match name.strip_prefix('-').or_else(|| name.strip_prefix('!')) {
                    Some(rest) => (true, rest.trim()),
                    None => (false, name),
                };
                if let Some(f) = Feature::parse(slug) {
                    if off {
                        s.on.remove(&f);
                    } else {
                        s.on.insert(f);
                    }
                }
            }
        }
        for f in Feature::ALL {
            let key = format!("RESPONDR_FEATURE_{}", f.as_str().to_uppercase());
            match get(&key).as_deref().map(str::trim) {
                Some("1") | Some("true") | Some("on") => {
                    s.on.insert(f);
                }
                Some("0") | Some("false") | Some("off") => {
                    s.on.remove(&f);
                }
                _ => {}
            }
        }
        s
    }
}

/// Settings that are not secrets. Secrets (API keys) come from env in `services::Services::from_env`
/// and are never written in code.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Earliest local hour (lead's time) for an unprompted text or call.
    pub quiet_start_hour: u32,
    /// Hour at which unprompted texts and calls stop (exclusive), lead's time.
    pub quiet_end_hour: u32,
    /// Most unprompted texts to one person in a rolling 24 hours, per client account.
    pub max_unprompted_texts_per_day: u32,
    /// Most unprompted calls (callbacks, voicemail drops) to one person in a rolling 24 hours.
    pub max_unprompted_calls_per_day: u32,
    /// Whether the missed-call text-back needs a consent record first. Off matches how Respondr
    /// texts back today (the caller reached out first). Ask a lawyer before relying on that.
    pub text_back_requires_consent: bool,
    /// Seconds after a missed call before the outbound callback dials (target: under 2 minutes).
    pub callback_delay_secs: i64,
    /// Seconds a missed call can go without a text before the VA is paged.
    pub alarm_after_secs: i64,
    /// Urgency score (0 to 100) at which a call counts as a hot lead.
    pub hot_lead_threshold: u8,
    /// Most back-and-forth turns the receptionist takes before it takes a message.
    pub receptionist_max_turns: u32,
    /// Years a consent record must be kept. Records are never deleted by this crate.
    pub consent_retention_years: u32,
    /// Sender for staff alerts (VA pages), so a client's kill switch doesn't silence the alarm.
    pub alert_from_number: Option<String>,
    /// VA phone for the two-minute alarm when the client has none of its own.
    pub default_va_phone: Option<String>,
    /// Soonest a booking can start, in minutes from now (on top of CoreSwift's own buffers).
    pub booking_min_notice_mins: i64,
    /// Furthest out a booking can be offered, in days.
    pub booking_days_ahead: i64,
    /// THE USE GATE (Duet 01MAY9WHXG, David 2026-12-28: "the features need to be turned on but the
    /// use of them don't have to be turned on until I'm ready ... no texts or calls go out").
    /// Availability and use are two separate switches: every feature stays visible and settable
    /// (the `Switches` + `respondr_tenant_features` row above), and this one decides whether any of
    /// them may actually RUN — send a text, place a call, answer an inbound call, run a campaign,
    /// act on a Telnyx event. OFF by default: nothing runs or sends until `RESPONDR_USE_ENABLED=1`.
    pub use_enabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            quiet_start_hour: 8,
            quiet_end_hour: 21,
            max_unprompted_texts_per_day: 3,
            max_unprompted_calls_per_day: 3,
            text_back_requires_consent: false,
            callback_delay_secs: 60,
            alarm_after_secs: 120,
            hot_lead_threshold: 70,
            receptionist_max_turns: 8,
            consent_retention_years: 4,
            alert_from_number: None,
            default_va_phone: None,
            booking_min_notice_mins: 60,
            booking_days_ahead: 14,
            use_enabled: false,
        }
    }
}

impl Config {
    pub fn from_env() -> Self {
        let mut c = Config::default();
        let num = |k: &str| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.trim().parse::<i64>().ok())
        };
        if let Some(v) = num("RESPONDR_QUIET_START_HOUR") {
            c.quiet_start_hour = v.clamp(0, 23) as u32;
        }
        if let Some(v) = num("RESPONDR_QUIET_END_HOUR") {
            c.quiet_end_hour = v.clamp(1, 24) as u32;
        }
        if let Some(v) = num("RESPONDR_MAX_TEXTS_PER_DAY") {
            c.max_unprompted_texts_per_day = v.max(0) as u32;
        }
        if let Some(v) = num("RESPONDR_MAX_CALLS_PER_DAY") {
            c.max_unprompted_calls_per_day = v.max(0) as u32;
        }
        if let Some(v) = num("RESPONDR_CALLBACK_DELAY_SECS") {
            c.callback_delay_secs = v.clamp(0, 600);
        }
        if let Some(v) = num("RESPONDR_ALARM_AFTER_SECS") {
            c.alarm_after_secs = v.clamp(30, 3600);
        }
        if let Some(v) = num("RESPONDR_BOOKING_MIN_NOTICE_MINS") {
            c.booking_min_notice_mins = v.clamp(0, 7 * 24 * 60);
        }
        if let Some(v) = num("RESPONDR_BOOKING_DAYS_AHEAD") {
            c.booking_days_ahead = v.clamp(1, 90);
        }
        if let Ok(v) = std::env::var("RESPONDR_TEXT_BACK_REQUIRES_CONSENT") {
            c.text_back_requires_consent = matches!(v.trim(), "1" | "true" | "on");
        }
        // The use gate (see `Config::use_enabled`): unset, "0", "false" or "off" keep it off.
        if let Ok(v) = std::env::var(crate::gate::ENV_USE) {
            c.use_enabled = matches!(v.trim(), "1" | "true" | "on");
        }
        c.alert_from_number = std::env::var("RESPONDR_ALERT_FROM_NUMBER")
            .ok()
            .and_then(|v| crate::phone::normalize(&v));
        c.default_va_phone = std::env::var("RESPONDR_VA_PHONE")
            .ok()
            .and_then(|v| crate::phone::normalize(&v));
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn everything_on_by_default() {
        // David's standing rule: a new feature ships on, no switch to flip.
        let s = Switches::from_lookup(|_| None);
        assert!(Feature::ALL.iter().all(|f| s.is_on(*f)));
    }
    #[test]
    fn env_list_and_single_switches() {
        let s = Switches::from_lookup(|k| match k {
            "RESPONDR_FEATURES" => Some("voice_receptionist, -kill_switch,nonsense".into()),
            "RESPONDR_FEATURE_LEAK_CHECK" => Some("0".into()),
            "RESPONDR_FEATURE_OUTBOUND_CALLER" => Some("1".into()),
            _ => None,
        });
        assert!(s.is_on(Feature::VoiceReceptionist));
        assert!(!s.is_on(Feature::KillSwitch));
        assert!(!s.is_on(Feature::LeakCheck));
        assert!(s.is_on(Feature::OutboundCaller));
        // Unmentioned features stay on: the list is an override, not an allowlist.
        assert!(s.is_on(Feature::CallRecording));
    }
    #[test]
    fn names_round_trip() {
        for f in Feature::ALL {
            assert_eq!(Feature::parse(f.as_str()), Some(f));
        }
    }
}
