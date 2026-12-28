//! THE USE GATE (Duet 01MAY9WHXG, David 2026-12-28, correction to 01MAY9P0W58AXFS99VSQD0MX43).
//!
//! David's words: "the features need to be turned on but the use of them don't have to be turned on
//! until I'm ready." Availability and use are two separate switches:
//!
//! * **Available** — `RESPONDR_FEATURES`, `RESPONDR_VOICE_TEXT`, `RESPONDR_VOICE_TEXT_CAMPAIGNS`,
//!   `RESPONDR_VOICE_TEXT_EVENTS` and the per-account `respondr_tenant_features` rows. Screens,
//!   menus, settings, builders and templates are all shown and can be set up (every capability is
//!   on by default, Duet 01MAY9P0W58AXFS99VSQD0MX43).
//! * **Use** — this gate, `RESPONDR_USE_ENABLED`. OFF unless the env says `1` / `true` / `on`.
//!   While it is off NOTHING runs or sends: no campaign starts, no outbound text or call is
//!   dispatched (manual Send Message form, response rules, the SMS queue, keyword confirmations,
//!   the crate's gate, worker and campaign runner), no inbound call or text is auto-answered by the
//!   receptionist or a campaign flow, and a Telnyx event is only recorded by the app's own receiver.
//!   A feature switched on — and an `enabled = 1` account row — is not permission to use it.
//!
//! Turn it on in `/etc/swift/env/missedcall.env` (`RESPONDR_USE_ENABLED=1`) and recreate the
//! container when David says he is ready. The crate reads the same variable into
//! `Config::use_enabled` (`crates/respondr-voice-text/src/gate.rs::ENV_USE`); the host reads it here.
//! Consent, 10DLC and connected-number checks all stay in place behind this gate.

/// The env switch. Unset / `0` / `false` / `off` = use off (the default).
pub const ENV_USE: &str = "RESPONDR_USE_ENABLED";

/// True only when the owner has switched use on (`RESPONDR_USE_ENABLED=1|true|on`).
pub fn enabled() -> bool {
    matches!(
        std::env::var(ENV_USE).as_deref().map(str::trim),
        Ok("1") | Ok("true") | Ok("on")
    )
}

/// The sentence every refused send carries, so the console and the logs say the same thing.
pub const OFF_MESSAGE: &str =
    "Sending and campaigns are switched off until the owner turns them on \
     (RESPONDR_USE_ENABLED). Everything can still be set up.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_when_unset_or_false() {
        // The default is off: a server with no variable set sends nothing.
        let parsed =
            |v: Option<&str>| matches!(v.map(str::trim), Some("1") | Some("true") | Some("on"));
        assert!(!parsed(None));
        assert!(!parsed(Some("0")));
        assert!(!parsed(Some("false")));
        assert!(!parsed(Some("off")));
        assert!(!parsed(Some("")));
        assert!(parsed(Some("1")));
        assert!(parsed(Some("true")));
        assert!(parsed(Some("on")));
    }
}
