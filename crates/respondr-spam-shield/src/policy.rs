//! The decision made BEFORE the call is answered. Pure: signals in, decision out.

use crate::phone;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Strictness {
    Gentle,
    #[default]
    Standard,
    Strict,
}

impl Strictness {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "gentle" => Self::Gentle,
            "standard" => Self::Standard,
            "strict" => Self::Strict,
            _ => return None,
        })
    }
    fn hard_screen_at(self) -> i32 {
        match self {
            Self::Gentle => 55,
            Self::Standard => 35,
            Self::Strict => 20,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreDecision {
    /// Known number: today's behaviour, no screening, no delay.
    RingThrough,
    Screen,
    /// Needs a name AND a reason before the owner's phone rings.
    ScreenHard,
    /// Only for numbers the OWNER confirmed as spam. No score can get here.
    Reject,
}

impl PreDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RingThrough => "ring_through",
            Self::Screen => "screen",
            Self::ScreenHard => "screen_hard",
            Self::Reject => "reject",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Signals {
    pub caller: Option<String>,
    pub business: String,
    /// Telnyx Inbound Call Screening flagged the number (portal setting "Flag Calls").
    pub carrier_flagged: bool,
    /// "A" | "B" | "C", or None when the call arrived unsigned.
    pub attestation: Option<String>,
    pub attestation_valid: Option<bool>,
    pub known: bool,
    pub owner_blocked: Option<OwnerBlock>,
    pub on_known_spam_list: bool,
    pub calls_last_24h: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct OwnerBlock {
    pub strikes: i32,
    pub verified_id: bool,
}

#[derive(Debug, Clone)]
pub struct PreResult {
    pub decision: PreDecision,
    pub risk: i32,
    pub reasons: Vec<String>,
}

pub fn decide(s: &Signals, strictness: Strictness) -> PreResult {
    let done = |decision, risk, why: &str| PreResult {
        decision,
        risk,
        reasons: vec![why.to_string()],
    };
    let verified = s.attestation.as_deref() == Some("A") && s.attestation_valid == Some(true);
    let own_number = s.caller.as_deref() == Some(s.business.as_str());

    // The owner's word beats everything. One "spam" tap on an unverified caller ID is not
    // enough to refuse calls, because spammers borrow real people's numbers.
    if let Some(b) = s.owner_blocked {
        if b.strikes >= 2 || b.verified_id {
            return done(PreDecision::Reject, 100, "owner_confirmed_spam");
        }
    } else if s.known && !own_number {
        return done(PreDecision::RingThrough, 0, "known_number");
    }

    let mut risk = 0;
    let mut reasons = Vec::new();
    let mut add = |points: i32, why: &str| {
        risk += points;
        reasons.push(why.to_string());
    };
    if s.owner_blocked.is_some() {
        add(60, "owner_marked_spam_once");
    }
    if own_number {
        add(60, "caller_id_is_our_own_number");
    }
    if s.carrier_flagged {
        add(45, "carrier_flagged");
    }
    if s.on_known_spam_list {
        add(35, "known_spam_list");
    }
    match &s.caller {
        None => add(20, "caller_id_withheld"),
        Some(n) if !phone::plausible_nanp(n) => add(35, "impossible_number"),
        Some(n) if !own_number && !verified && phone::same_exchange(n, &s.business) => {
            add(30, "looks_like_neighbor_spoofing")
        }
        _ => {}
    }
    match (s.attestation.as_deref(), s.attestation_valid) {
        (Some(_), Some(false)) => add(30, "caller_id_signature_failed"),
        (Some("A"), Some(true)) => add(-15, "caller_id_verified"),
        (Some("C"), _) => add(10, "weak_caller_id_attestation"),
        (None, _) => add(5, "unsigned_call"),
        _ => {}
    }
    // Someone with an urgent problem redials once or twice, so small counts mean nothing.
    if s.calls_last_24h >= 5 {
        add(20, "many_calls_today");
    }
    let risk = risk.clamp(0, 100);
    PreResult {
        decision: if risk >= strictness.hard_screen_at() {
            PreDecision::ScreenHard
        } else {
            PreDecision::Screen
        },
        risk,
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Signals {
        Signals {
            caller: Some("+17278880142".into()),
            business: "+17275550100".into(),
            attestation: Some("B".into()),
            attestation_valid: Some(true),
            ..Default::default()
        }
    }

    #[test]
    fn known_number_rings_through() {
        let s = Signals {
            known: true,
            ..base()
        };
        assert_eq!(
            decide(&s, Strictness::Strict).decision,
            PreDecision::RingThrough
        );
    }

    #[test]
    fn local_stranger_is_not_punished_for_the_area_code() {
        let r = decide(&base(), Strictness::Standard);
        assert_eq!((r.decision, r.risk), (PreDecision::Screen, 0));
    }

    #[test]
    fn spoofed_neighbour_is_screened_hard_but_never_rejected() {
        let s = Signals {
            caller: Some("+17275550177".into()),
            attestation: None,
            attestation_valid: None,
            ..base()
        };
        let r = decide(&s, Strictness::Standard);
        assert_eq!(r.decision, PreDecision::ScreenHard);
        assert!(r
            .reasons
            .contains(&"looks_like_neighbor_spoofing".to_string()));
    }

    #[test]
    fn verified_neighbour_is_fine() {
        let s = Signals {
            caller: Some("+17275550177".into()),
            attestation: Some("A".into()),
            ..base()
        };
        assert_eq!(
            decide(&s, Strictness::Standard).decision,
            PreDecision::Screen
        );
    }

    #[test]
    fn no_automatic_signal_can_reject() {
        let s = Signals {
            carrier_flagged: true,
            on_known_spam_list: true,
            calls_last_24h: 50,
            attestation_valid: Some(false),
            owner_blocked: Some(OwnerBlock {
                strikes: 1,
                verified_id: false,
            }),
            ..base()
        };
        assert_eq!(
            decide(&s, Strictness::Strict).decision,
            PreDecision::ScreenHard
        );
    }

    #[test]
    fn two_owner_strikes_reject_even_a_known_contact() {
        let s = Signals {
            known: true,
            owner_blocked: Some(OwnerBlock {
                strikes: 2,
                verified_id: false,
            }),
            ..base()
        };
        assert_eq!(decide(&s, Strictness::Gentle).decision, PreDecision::Reject);
    }

    #[test]
    fn our_own_number_calling_us_is_screened_even_if_saved_as_a_contact() {
        let s = Signals {
            known: true,
            caller: Some("+17275550100".into()),
            ..base()
        };
        assert_eq!(
            decide(&s, Strictness::Standard).decision,
            PreDecision::ScreenHard
        );
    }
}
