//! One module per item on the parked MissedCall Respondr list.
//!
//! | Item | Module | Switch |
//! |---|---|---|
//! | Voice Receptionist | [`receptionist`] | `voice_receptionist` |
//! | Outbound Caller | [`outbound_caller`] | `outbound_caller` |
//! | Call recording and urgency scoring | [`recording`] | `call_recording` |
//! | Voicemail drops | [`voicemail_drop`] | `voicemail_drop` |
//! | Book inside the text thread | [`thread_booking`] | `thread_booking` |
//! | Respondr white label | [`white_label`] | `white_label` |
//! | Two-minute alarm | [`alarm`] | `two_minute_alarm` |
//! | Text-back that finds leads | [`lead_finder`] | `lead_finder` |
//! | Link an existing Respondr account | [`hub_link`] | `hub_link` |
//! | Texting registration in the intake | [`tendlc`] | `tendlc_intake` |
//! | 10DLC send gate | [`crate::gate`] + [`tendlc`] | `tendlc_gate` |
//! | Quiet hours and text limits | [`crate::gate`] | `quiet_hours` |
//! | Consent records | [`consent`] | `consent_records` |
//! | Per-client kill switch | [`kill_switch`] | `kill_switch` |
//! | Pause or cancel by text reply | [`pause_by_text`] | `pause_by_text` |
//! | Leak Check text intake | [`leak_check`] | `leak_check` |
//!
//! The compliance rules in [`crate::gate`] always apply to everything these modules send. The
//! five compliance switches (`tendlc_gate`, `quiet_hours`, `consent_records`, `kill_switch`, and
//! `tendlc_intake` for the form) decide two other things: whether their admin routes answer, and
//! whether [`crate::gate::legacy_guard`] applies them to Respondr's existing text-back.

pub mod alarm;
pub mod consent;
pub mod hub_link;
pub mod kill_switch;
pub mod lead_finder;
pub mod leak_check;
pub mod outbound_caller;
pub mod pause_by_text;
pub mod receptionist;
pub mod recording;
pub mod tendlc;
pub mod thread_booking;
pub mod voicemail_drop;
pub mod white_label;

/// Lowercased reply with punctuation trimmed, for keyword matching.
pub fn keyword(text: &str) -> String {
    text.trim()
        .to_lowercase()
        .trim_matches(|c: char| !c.is_alphanumeric() && c != ' ')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
