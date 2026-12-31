//! Every sentence Spam Shield says or texts. House rule: never promise that all spam is
//! stopped (a test below enforces it).

/// Spoken before any transcription starts. Order matters in all-party-consent states.
pub fn opening(business: &str, custom: Option<&str>) -> String {
    let hello = match custom.map(str::trim) {
        Some(c) if !c.is_empty() => c.to_string(),
        _ => format!("Thanks for calling {business}."),
    };
    format!("{hello} You've reached our automated assistant, and this call may be transcribed.")
}

pub const QUESTION: &str = "Say person at any time to reach us directly. \
    Who am I speaking with, and what do you need help with?";
pub const REPROMPT: &str = "Sorry, I didn't hear anything. \
    Tell me your name and what you need, or say person.";
pub const FOLLOW_UP: &str =
    "Thanks. Could you tell me your name, and a little more about what you need?";
pub const HOLD: &str = "Thanks. One moment while I try to connect you.";
pub const HOLD_URGENT: &str = "Okay, I'm calling the owner right now. \
    If anyone is in danger, hang up and dial 9 1 1.";
pub const TAKE_MESSAGE: &str = "They can't get to the phone right now. \
    Please tell me your name, your number, and how we can help.";
pub const TAKE_MORE: &str = "They can't get to the phone right now, but I'll pass this along. \
    Is there anything else they should know?";
pub const GOODBYE: &str = "Thank you. I'll pass that along. Goodbye.";
pub const NOT_INTERESTED: &str = "Thanks, but we're not interested. \
    Please take this number off your list. Goodbye.";

pub fn whisper(name: Option<&str>, reason: Option<&str>, urgent: bool, unsure: bool) -> String {
    let who = match (name, reason) {
        (Some(n), Some(r)) => format!("It's {n}. They said: {r}."),
        (Some(n), None) => format!("It's {n}."),
        (None, Some(r)) => format!("The caller said: {r}."),
        (None, None) => "The caller asked for a person.".to_string(),
    };
    let lead = if urgent { "Urgent call. " } else { "" };
    let doubt = if unsure {
        " I'm not sure about this one."
    } else {
        ""
    };
    format!("{lead}{who}{doubt} Press 1 to connect, 2 to take a message, or 3 if it's spam.")
}

pub fn owner_note(
    name: Option<&str>,
    number: Option<&str>,
    reason: Option<&str>,
    urgent: bool,
) -> String {
    format!(
        "{}{} ({}): {}",
        if urgent {
            "URGENT call. "
        } else {
            "New message. "
        },
        name.unwrap_or("Caller"),
        number.unwrap_or("number withheld"),
        reason.unwrap_or("no details given"),
    )
}

pub fn report_line(blocked: i32, passed: i32, recovered: i32) -> String {
    let n = |n: i32, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    format!(
        "Screened out {}, passed through {}, recovered {}.",
        n(blocked, "likely spam call", "likely spam calls"),
        n(passed, "real caller", "real callers"),
        n(recovered, "missed call", "missed calls"),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_copy_promises_perfect_blocking() {
        let this = include_str!("copy.rs")
            .split("mod tests")
            .next()
            .unwrap()
            .to_lowercase();
        for banned in [
            "guarantee",
            "100%",
            "all spam calls",
            "never get spam",
            "every spam",
        ] {
            assert!(!this.contains(banned), "banned claim: {banned}");
        }
    }

    #[test]
    fn disclosure_survives_a_custom_greeting() {
        let s = super::opening("Joe's", Some("Howdy from Joe's!"));
        assert!(s.starts_with("Howdy") && s.contains("may be transcribed"));
    }
}
