//! Credits per action. Calls and texts cost real money (Telnyx), so every campaign step that
//! uses them is checked against the client's balance first and recorded after.
//!
//! The numbers in [`CreditCosts::default`] are David's decision of Dec 27 (work-log entry
//! 01MAWK3RV1C9TRCAYGA2WM1G1T): Respondr keeps its current credit (1 credit = 1 text = $0.02)
//! and the approved plan's figures are halved and rounded up. The host can still replace them
//! (`CampaignServices::costs`), and the host's [`UsageMeter`] applies the caps.

use crate::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    SmsSent,
    SmsReceived,
    MmsSent,
    /// A plain call minute (call menu, voicemail, transfer leg).
    CallMinute,
    ReceptionistMinute,
    RecordingMinute,
    Transfer,
    CallbackAttempt,
    VoicemailDrop,
    LeadLookup,
}

impl Action {
    pub const ALL: [Action; 10] = [
        Action::SmsSent,
        Action::SmsReceived,
        Action::MmsSent,
        Action::CallMinute,
        Action::ReceptionistMinute,
        Action::RecordingMinute,
        Action::Transfer,
        Action::CallbackAttempt,
        Action::VoicemailDrop,
        Action::LeadLookup,
    ];
    pub fn as_str(self) -> &'static str {
        match self {
            Action::SmsSent => "sms_sent",
            Action::SmsReceived => "sms_received",
            Action::MmsSent => "mms_sent",
            Action::CallMinute => "call_minute",
            Action::ReceptionistMinute => "receptionist_minute",
            Action::RecordingMinute => "recording_minute",
            Action::Transfer => "transfer",
            Action::CallbackAttempt => "callback_attempt",
            Action::VoicemailDrop => "voicemail_drop",
            Action::LeadLookup => "lead_lookup",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Action::SmsSent => "Texts sent",
            Action::SmsReceived => "Texts received",
            Action::MmsSent => "Picture texts",
            Action::CallMinute => "Call minutes",
            Action::ReceptionistMinute => "Receptionist minutes",
            Action::RecordingMinute => "Recording minutes",
            Action::Transfer => "Transfers",
            Action::CallbackAttempt => "Callbacks",
            Action::VoicemailDrop => "Voicemail drops",
            Action::LeadLookup => "Caller lookups",
        }
    }
}

/// Credits per unit (per segment for texts, per started minute for calls).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreditCosts {
    pub sms_sent: u32,
    pub sms_received: u32,
    pub mms_sent: u32,
    pub call_minute: u32,
    pub receptionist_minute: u32,
    pub recording_minute: u32,
    pub transfer: u32,
    pub callback_attempt: u32,
    pub voicemail_drop: u32,
    pub lead_lookup: u32,
}

impl Default for CreditCosts {
    /// Entry 01MAWK3RV1C9TRCAYGA2WM1G1T (1 credit = 1 text at $0.02).
    fn default() -> Self {
        Self {
            sms_sent: 1,
            sms_received: 1,
            mms_sent: 3,
            call_minute: 1,
            receptionist_minute: 8,
            recording_minute: 1,
            transfer: 10,
            callback_attempt: 2,
            voicemail_drop: 2,
            lead_lookup: 1,
        }
    }
}

impl CreditCosts {
    pub fn per_unit(&self, a: Action) -> u32 {
        match a {
            Action::SmsSent => self.sms_sent,
            Action::SmsReceived => self.sms_received,
            Action::MmsSent => self.mms_sent,
            Action::CallMinute => self.call_minute,
            Action::ReceptionistMinute => self.receptionist_minute,
            Action::RecordingMinute => self.recording_minute,
            Action::Transfer => self.transfer,
            Action::CallbackAttempt => self.callback_attempt,
            Action::VoicemailDrop => self.voicemail_drop,
            Action::LeadLookup => self.lead_lookup,
        }
    }
    pub fn cost(&self, a: Action, units: u32) -> u32 {
        self.per_unit(a).saturating_mul(units.max(1))
    }
}

/// SMS segments: 160 plain characters (153 each when split), or 70 (67) with an emoji or other
/// character outside the GSM 7-bit set.
pub fn segments(text: &str) -> u32 {
    const GSM: &str = "@£$¥èéùìòÇ\nØø\rÅåΔ_ΦΓΛΩΠΨΣΘΞÆæßÉ !\"#¤%&'()*+,-./0123456789:;<=>?¡ABCDEFGHIJKLMNOPQRSTUVWXYZÄÖÑÜ§¿abcdefghijklmnopqrstuvwxyzäöñüà";
    const EXT: &str = "^{}\\[~]|€";
    let plain = text.chars().all(|c| GSM.contains(c) || EXT.contains(c));
    let len: u32 = if plain {
        text.chars()
            .map(|c| if EXT.contains(c) { 2 } else { 1 })
            .sum()
    } else {
        text.encode_utf16().count() as u32
    };
    let (single, multi) = if plain { (160, 153) } else { (70, 67) };
    if len <= single {
        1
    } else {
        len.div_ceil(multi)
    }
}

/// Started minutes, the way Telnyx bills (60-second steps).
pub fn started_minutes(secs: i64) -> u32 {
    if secs <= 0 {
        0
    } else {
        ((secs + 59) / 60) as u32
    }
}

/// The host's credit wallet. Respondr already has one (`sms_wallet`); implement this over it.
/// If the host's [`crate::telnyx::TelnyxApi`] already charges the wallet on every send, make
/// `charge` skip `Action::SmsSent` so a text isn't charged twice.
#[async_trait]
pub trait UsageMeter: Send + Sync {
    /// May the client spend this much on this action now? The host applies its own rules here:
    /// balance, the 100-credit text-back buffer, the daily ceiling, free-tier limits, BYOK.
    async fn can_spend(&self, tenant_id: &str, action: Action, credits: u32) -> Result<bool>;
    /// Records the spend. `credits` is 0 for actions the client's plan doesn't bill (BYOK).
    async fn charge(&self, tenant_id: &str, action: Action, units: u32, credits: u32)
        -> Result<()>;
    /// Credits in the client's plan this month and used so far, for the dashboard.
    async fn plan_status(&self, _tenant_id: &str) -> Result<Option<PlanStatus>> {
        Ok(None)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanStatus {
    pub plan_name: String,
    pub included_credits: u32,
    pub used_credits: u32,
    pub balance: i64,
}

/// No wallet: everything allowed, nothing charged. For tests and for hosts that meter elsewhere.
pub struct NoMeter;

#[async_trait]
impl UsageMeter for NoMeter {
    async fn can_spend(&self, _: &str, _: Action, _: u32) -> Result<bool> {
        Ok(true)
    }
    async fn charge(&self, _: &str, _: Action, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
pub mod mock {
    use super::*;
    use std::sync::Mutex;

    /// A wallet with a balance, for tests.
    pub struct TestMeter {
        pub balance: Mutex<i64>,
        pub charges: Mutex<Vec<(Action, u32, u32)>>,
    }
    impl TestMeter {
        pub fn with(balance: i64) -> Self {
            Self {
                balance: Mutex::new(balance),
                charges: Mutex::new(vec![]),
            }
        }
    }
    #[async_trait]
    impl UsageMeter for TestMeter {
        async fn can_spend(&self, _: &str, _: Action, credits: u32) -> Result<bool> {
            Ok(*self.balance.lock().unwrap() >= credits as i64)
        }
        async fn charge(&self, _: &str, a: Action, units: u32, credits: u32) -> Result<()> {
            *self.balance.lock().unwrap() -= credits as i64;
            self.charges.lock().unwrap().push((a, units, credits));
            Ok(())
        }
        async fn plan_status(&self, _: &str) -> Result<Option<PlanStatus>> {
            let used: u32 = self.charges.lock().unwrap().iter().map(|c| c.2).sum();
            Ok(Some(PlanStatus {
                plan_name: "Starter".into(),
                included_credits: 3000,
                used_credits: used,
                balance: *self.balance.lock().unwrap(),
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_counts() {
        assert_eq!(segments("Hi"), 1);
        assert_eq!(segments(&"a".repeat(160)), 1);
        assert_eq!(segments(&"a".repeat(161)), 2);
        assert_eq!(segments("Thanks 🙂"), 1);
        assert_eq!(segments(&format!("{}🙂", "a".repeat(69))), 2);
        assert_eq!(started_minutes(61), 2);
        assert_eq!(started_minutes(0), 0);
    }
}
