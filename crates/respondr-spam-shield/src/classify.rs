//! Reads what the caller said. Fixed rules first (free, instant); an AI model is asked
//! only when the rules cannot tell. Pure.

use crate::policy::Strictness;
use regex::Regex;
use std::sync::LazyLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reading {
    /// Said "person" — the escape hatch.
    WantsPerson,
    Emergency,
    /// A recording: "press 1 to...".
    Robot,
    Spam,
    Real,
    Unsure,
}

fn re(p: &str) -> Regex {
    Regex::new(&format!("(?i){p}")).expect("static pattern")
}

macro_rules! pattern {
    ($name:ident, $p:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| re($p));
    };
}

pattern!(
    PERSON,
    r"\b(person|human|real people|somebody real|operator|representative)\b"
);
// "May I speak to the person in charge of your electric bill" is a pitch, not the hatch.
pattern!(
    PERSON_PITCH,
    r"\b(person|representative)\b[^.?!]{0,12}\b(in charge|who handles|that handles|responsible|who makes|over your|from the|from your)\b"
);
pattern!(
    ROBOT,
    r"\bpress(ing)? (the )?(zero|one|two|three|nine|[0-9])\b.{0,20}\b(to|for|now)\b|\b(to|for)\b.{0,60}\bpress (zero|one|two|nine|[0-9])\b|\bthis is (not a sales call|a recorded|an automated)|\bdo not hang up\b|\bfinal (notice|attempt|courtesy call)\b"
);
pattern!(
    EMERGENCY,
    r"\b(emergency|gas leak|smell(ing)? gas|carbon monoxide|burst pipe|pipe (has |just )?burst|flooding|flooded|house is on fire|caught fire|electrical fire|sparking|sewage (is )?(backing|coming)|locked (in|out)|no heat)\b"
);
pattern!(
    NAME,
    r"\b(?:this is|my name is|my name's|the name is|i'm|i am|it's|it is)\s+(?:mr\.? |mrs\.? |ms\.? |dr\.? )?([a-z][a-z'\-]{1,20})"
);
pattern!(
    NEED,
    r"\b(need|needs|want|wanted|looking for|looking to|wondering|book|schedule|reschedule|cancel|appointment|quote|estimate|repair|fix|broke|broken|leak|leaking|not working|stopped working|isn't working|install|replace|service|serviced|clean|cleaning|pick ?up|deliver|delivery|order|invoice|receipt|refund|warranty on|how much|price|open|hours|available|calling back|returning (a|your) call|missed (a )?call)\b"
);

const NOT_NAMES: &[&str] = &[
    "a",
    "an",
    "the",
    "not",
    "just",
    "from",
    "with",
    "about",
    "your",
    "in",
    "here",
    "trying",
    "looking",
    "calling",
    "interested",
    "going",
    "sorry",
    "having",
    "wondering",
    "urgent",
    "leaking",
    "broken",
    "regarding",
    "to",
    "for",
    "at",
    "on",
    "very",
    "really",
    "so",
    "my",
    "our",
    "hoping",
    "returning",
    "with",
    "actually",
    "still",
    "also",
    "been",
    "important",
    "it",
];

/// (phrase, points). No single topic convicts on its own: a solar installer's customers say "solar".
const PITCH: &[(&str, i32)] = &[
    ("extended warranty", 80),
    ("vehicle warranty", 80),
    ("car's warranty", 80),
    ("google listing", 75),
    ("google business listing", 75),
    ("business listing", 45),
    ("first page of google", 75),
    ("rank your website", 75),
    ("search engine optimization", 45),
    ("merchant services", 70),
    ("credit card processing", 60),
    ("processing fees", 45),
    ("working capital", 65),
    ("business loan", 60),
    ("business funding", 65),
    ("pre-approved", 50),
    ("preapproved", 50),
    ("line of credit", 45),
    ("lower your rate", 55),
    ("lower your electric", 55),
    ("save you money", 40),
    ("save your business", 45),
    ("business owner", 30),
    ("owner of the business", 30),
    ("person in charge", 45),
    ("decision maker", 55),
    ("who handles your", 40),
    ("special offer", 40),
    ("limited time", 40),
    ("free consultation for", 35),
    ("no obligation", 35),
    ("quick survey", 50),
    ("lead generation", 45),
    ("social security number", 60),
    ("legal action against you", 70),
    ("gift card", 40),
    ("you have been selected", 70),
    ("congratulations", 40),
];

#[derive(Debug, Clone)]
pub struct Analysis {
    pub reading: Reading,
    pub spam_points: i32,
    pub name: Option<String>,
    pub reason: Option<String>,
    pub why: Vec<String>,
}

pub struct Rules<'a> {
    pub strictness: Strictness,
    pub hard: bool,
    pub emergency_words: &'a [String],
    pub trusted_words: &'a [String],
}

/// Things worth acting on mid-sentence, before the caller finishes.
pub fn interrupts(text: &str, rules: &Rules) -> Option<Reading> {
    let r = analyze(text, rules).reading;
    matches!(
        r,
        Reading::WantsPerson | Reading::Emergency | Reading::Robot
    )
    .then_some(r)
}

pub fn analyze(text: &str, rules: &Rules) -> Analysis {
    let lower = text.to_lowercase().replace('\u{2019}', "'");
    let name = find_name(&lower);
    let reason = clean(text, 120);
    let mut why = Vec::new();
    let has = |words: &[String]| {
        words
            .iter()
            .any(|w| !w.trim().is_empty() && lower.contains(&w.trim().to_lowercase()))
    };
    let out = |reading, spam_points, why| Analysis {
        reading,
        spam_points,
        name: name.clone(),
        reason: reason.clone(),
        why,
    };

    if ROBOT.is_match(&lower) {
        return out(Reading::Robot, 100, vec!["recorded_message".into()]);
    }
    if EMERGENCY.is_match(&lower) || has(rules.emergency_words) {
        return out(Reading::Emergency, 0, vec!["emergency_words".into()]);
    }
    if PERSON.is_match(&lower) && !PERSON_PITCH.is_match(&lower) {
        return out(Reading::WantsPerson, 0, vec!["asked_for_a_person".into()]);
    }

    let mut spam = 0;
    for (phrase, points) in PITCH {
        if lower.contains(phrase) {
            spam += points;
            why.push(format!("pitch:{phrase}"));
        }
    }
    if has(rules.trusted_words) {
        spam -= 40;
        why.push("owner_trusted_word".into());
    }
    let spam_at = match rules.strictness {
        Strictness::Gentle => 95,
        Strictness::Standard => 70,
        Strictness::Strict => 55,
    };
    if spam >= spam_at {
        return out(Reading::Spam, spam, why);
    }

    let words = lower.split_whitespace().count();
    let need = NEED.is_match(&lower) || has(rules.trusted_words);
    let enough = if rules.hard {
        need && name.is_some()
    } else {
        need && words >= 3
    };
    if spam <= 0 && enough {
        why.push("stated_a_need".into());
        return out(Reading::Real, 0, why);
    }
    out(Reading::Unsure, spam.max(0), why)
}

fn find_name(lower: &str) -> Option<String> {
    NAME.captures_iter(lower).find_map(|c| {
        let n = c[1].trim_matches(|c| c == '\'' || c == '-');
        if NOT_NAMES.contains(&n) || n.ends_with("ing") || n.len() < 2 {
            return None;
        }
        let mut ch = n.chars();
        ch.next().map(|f| f.to_uppercase().chain(ch).collect())
    })
}

/// Caller speech is untrusted: strip anything that could become a link, markup or a control
/// character before it is spoken to the owner, texted, or stored.
pub fn clean(text: &str, max: usize) -> Option<String> {
    let words: Vec<&str> = text
        .split_whitespace()
        .filter(|w| !w.contains("://") && !w.to_lowercase().contains("www."))
        .collect();
    let s: String = words
        .join(" ")
        .chars()
        .filter(|c| !c.is_control() && !"<>{}[]\\`".contains(*c))
        .collect();
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        if let Some(i) = out.rfind(' ') {
            out.truncate(i);
        }
        out.push('…');
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(t: &str) -> Analysis {
        read_as(t, false, Strictness::Standard)
    }
    fn read_as(t: &str, hard: bool, strictness: Strictness) -> Analysis {
        analyze(
            t,
            &Rules {
                strictness,
                hard,
                emergency_words: &[],
                trusted_words: &[],
            },
        )
    }

    #[test]
    fn real_customer() {
        let a = read("Hi this is Maria, my AC stopped working and I need someone today");
        assert_eq!(a.reading, Reading::Real);
        assert_eq!(a.name.as_deref(), Some("Maria"));
    }

    #[test]
    fn robots() {
        for t in [
            "Press 1 to speak with an agent about your account",
            "To lower your interest rate press one",
            "This is a recorded message for the business owner",
        ] {
            assert_eq!(read(t).reading, Reading::Robot, "{t}");
        }
    }

    #[test]
    fn telemarketers() {
        for t in [
            "Hi, I'm calling about your Google listing, it's not verified",
            "Hi this is Kevin, can I talk to the business owner about working capital",
            "May I speak to the person in charge of your credit card processing",
        ] {
            assert_eq!(read(t).reading, Reading::Spam, "{t}");
        }
    }

    #[test]
    fn hatch_works_in_every_mode() {
        for t in [
            "person",
            "Person please",
            "can I talk to a real person",
            "a human",
        ] {
            for s in [Strictness::Gentle, Strictness::Standard, Strictness::Strict] {
                assert_eq!(read_as(t, true, s).reading, Reading::WantsPerson, "{t}");
            }
        }
    }

    #[test]
    fn emergency_beats_everything_a_human_says() {
        assert_eq!(
            read("there's a burst pipe in my kitchen").reading,
            Reading::Emergency
        );
        let words = vec!["alarm going off".to_string()];
        let r = Rules {
            strictness: Strictness::Standard,
            hard: true,
            emergency_words: &words,
            trusted_words: &[],
        };
        assert_eq!(
            analyze("my alarm going off all night", &r).reading,
            Reading::Emergency
        );
    }

    #[test]
    fn one_sales_word_is_not_a_conviction() {
        assert_eq!(
            read("I'd like to pay with a gift card").reading,
            Reading::Unsure
        );
        assert_ne!(
            read("are you the business owner? my order never came").reading,
            Reading::Spam
        );
    }

    #[test]
    fn hard_screen_needs_a_name_and_a_reason() {
        assert_eq!(
            read_as("I need a quote please", true, Strictness::Standard).reading,
            Reading::Unsure
        );
        assert_eq!(
            read_as("I need a quote, my name is Dan", true, Strictness::Standard).reading,
            Reading::Real
        );
    }

    #[test]
    fn caller_text_is_defanged() {
        let c = clean("visit https://evil.example <b>now</b>\u{7}", 80).unwrap();
        assert_eq!(c, "visit bnow/b");
    }

    #[test]
    fn verbs_are_not_names() {
        assert_eq!(read("I'm calling about a leak").name, None);
        assert_eq!(read("it's leaking everywhere").name, None);
    }
}
