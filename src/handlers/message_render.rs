//! Caller-name and business personalisation for the text a response rule sends (GAP-MCR-6).
//!
//! A response rule's message used to go out exactly as typed. An operator writing
//! "Hi, sorry we missed you — <business> will call you back" had to hard-code their own name, and
//! could not greet the caller at all, because the only caller data the app holds is a number.
//!
//! Substitution happens HERE, at send time, over the text that is about to leave:
//!
//! | placeholder | value |
//! |---|---|
//! | `{{Caller Name}}` | the caller's name from the provider's caller ID (Twilio's `CallerName`), else the tenant's own `contacts` row for the caller's number, else `there` |
//! | `{{Business Name}}` | the tenant's `tenants.name` |
//! | `{{Business Number}}` | the number the caller dialed (the tenant's own line) |
//!
//! Matching is case- and separator-insensitive (`{{caller name}}`, `{{CallerName}}`,
//! `{{caller_name}}` are the same token) and the single-brace form `{Caller Name}` is accepted
//! too, the same two spellings [`crate::email::render_template`] has always accepted. Anything
//! else inside braces is left EXACTLY as typed: a placeholder this module does not know is not a
//! reason to mangle an operator's message, and a message with no placeholders is returned
//! byte-identical.
//!
//! The caller-name fallback is the word `there`, not an empty string: "Hi , sorry we missed you"
//! is a broken-looking text, and `there` is what a person would write when they do not know the
//! name. Provider labels that are not names (`anonymous`, `unknown`, `restricted`, …) are treated
//! as no name at all, and a value that is only digits/formatting is refused the same way.
//!
//! This is NOT "rules following a template": the Templates screen remains a saved-text store and
//! nothing here reads it.

use sqlx::PgPool;
use uuid::Uuid;

/// The three placeholders, spelled the way the guide shows them.
pub const PLACEHOLDER_NAMES: [&str; 3] = ["Caller Name", "Business Name", "Business Number"];

/// What the renderer substitutes — each value is `Option` so a surface that cannot know one
/// (the preview box has no dialled number) leaves that placeholder untouched instead of inventing
/// a value.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct RuleVars {
    pub caller_name: Option<String>,
    pub business_name: Option<String>,
    pub business_number: Option<String>,
    /// The workspace's onboarding answers as merge tokens (`business.name`, `business.phone`,
    /// `business.hours`, `business.booking_link`, …). Card t_62537e2a: answers drive the account,
    /// so a text can say "Book at {{business.booking_link}}" and fill in from the wizard. Missing
    /// keys leave the placeholder exactly as typed.
    pub business_profile: std::collections::HashMap<String, String>,
    /// The legal merge tokens (`terms`, `legal`) resolved LIVE from the account's 'Terms & Rules'
    /// banner for the campaign type in scope — a message stores the TOKEN `{{terms}}` / `{{legal}}`,
    /// never a pasted copy (fleet standard 2026-12-15, bus seq 6177). Empty = no text yet, so the
    /// token stays visible as typed.
    pub legal: std::collections::HashMap<String, String>,
}

/// What the caller-name placeholder becomes when no name is known.
const UNKNOWN_CALLER: &str = "there";

/// Provider labels that occupy the caller-ID name field but are not a person's name.
const NON_NAMES: [&str; 7] = [
    "anonymous",
    "unknown",
    "unavailable",
    "restricted",
    "private",
    "wireless caller",
    "toll free caller",
];

/// Trim, collapse whitespace, refuse a non-name, and bound the length so a hostile caller-ID
/// string cannot blow up an SMS segment count.
pub fn clean_caller_name(raw: &str) -> Option<String> {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if NON_NAMES.contains(&lower.as_str()) {
        return None;
    }
    // A value made only of digits and phone punctuation is a number, not a name.
    if trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || "+-(). ".contains(c))
    {
        return None;
    }
    Some(trimmed.chars().take(80).collect())
}

/// Normalise the text between braces: lowercase, drop everything that is not a letter or digit.
fn key_of(inner: &str) -> String {
    inner
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn value_for(key: &str, vars: &RuleVars) -> Option<String> {
    match key {
        "callername" => Some(
            vars.caller_name
                .as_deref()
                .and_then(clean_caller_name)
                .unwrap_or_else(|| UNKNOWN_CALLER.to_string()),
        ),
        "businessname" => vars.business_name.clone().filter(|v| !v.trim().is_empty()),
        // The legal merge tokens: a message stores `{{terms}}` / `{{legal}}`, never a copy of the
        // text. Resolved live from the account's 'Terms & Rules' banner of the campaign type in
        // scope (manual when none) — see legal_handler::merge_tokens.
        "terms" => vars
            .legal
            .get("terms")
            .cloned()
            .filter(|v| !v.trim().is_empty()),
        "legal" => vars
            .legal
            .get("legal")
            .cloned()
            .filter(|v| !v.trim().is_empty()),
        "businessnumber" => vars
            .business_number
            .clone()
            .filter(|v| !v.trim().is_empty()),
        // The onboarding questionnaire's merge tokens (card t_62537e2a). `{{Business Name}}` keeps
        // its own arm above and is preferred; everything else is read from the workspace's stored
        // answers. `business.phone` is the CUSTOMER's number, while `Business Number` remains the
        // number that was dialled — two different facts, deliberately.
        _ => {
            let token = match key {
                "businessphone" => "business.phone",
                "businesshours" => "business.hours",
                "businessbookinglink" => "business.booking_link",
                "businessdomain" => "business.business_domain",
                "businessowneralertnumber" => "business.owner_alert_number",
                "businesspreferreddays" => "business.preferred_days",
                "businesssmsoptin" => "business.sms_opt_in",
                "businessemail" => "business.email",
                _ => return None,
            };
            vars.business_profile
                .get(token)
                .cloned()
                .filter(|v| !v.trim().is_empty())
        }
    }
}

/// Substitute the placeholders this module knows; leave every other byte alone.
pub fn render_message(template: &str, vars: &RuleVars) -> String {
    let chars: Vec<char> = template.chars().collect();
    let mut out = String::with_capacity(template.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '{' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        // `{{name}}` first; otherwise `{name}`. An unterminated brace is copied through.
        let (inner_start, closing) = if chars.get(i + 1) == Some(&'{') {
            (i + 2, "}}")
        } else {
            (i + 1, "}")
        };
        let rest: String = chars[inner_start..].iter().collect();
        let Some(end) = rest.find(closing) else {
            out.push(chars[i]);
            i += 1;
            continue;
        };
        let inner: String = rest[..end].to_string();
        let consumed = inner_start + inner.chars().count() + closing.chars().count();
        match value_for(&key_of(&inner), vars) {
            Some(value) => out.push_str(&value),
            None => out.extend(&chars[i..consumed]),
        }
        i = consumed;
    }
    out
}

/// Two phone numbers describe the same line when one's digits END WITH the other's (the same rule
/// the trigger matcher uses, so a contact matches a caller the way a "specific numbers" rule does).
fn phones_match(left: &str, right: &str) -> bool {
    let digits = |v: &str| -> String { v.chars().filter(|c| c.is_ascii_digit()).collect() };
    let a = digits(left);
    let b = digits(right);
    a.len() >= 7 && b.len() >= 7 && (a == b || a.ends_with(&b) || b.ends_with(&a))
}

/// Resolve every value the renderer needs for one call, from the tenant's OWN rows.
///
/// `call_id` is the `inbound_calls` row the provider's caller-ID name was stored on at intake;
/// `called` is the number the caller dialed. A lookup failure is returned rather than guessed —
/// the caller decides whether to log it and send with what it has.
pub async fn resolve_vars(
    pool: &PgPool,
    tenant_id: Uuid,
    caller: &str,
    called: Option<&str>,
    call_id: Option<Uuid>,
) -> Result<RuleVars, sqlx::Error> {
    let business_name: Option<String> =
        sqlx::query_scalar("SELECT name FROM tenants WHERE id = $1")
            .bind(tenant_id)
            .fetch_optional(pool)
            .await?;

    // Provider caller ID first (stored at intake), then the tenant's own contact record.
    let mut caller_name = match call_id {
        Some(id) => sqlx::query_scalar::<_, Option<String>>(
            "SELECT caller_name FROM inbound_calls WHERE id = $1 AND tenant_id = $2",
        )
        .bind(id)
        .bind(tenant_id)
        .fetch_optional(pool)
        .await?
        .flatten()
        .and_then(|raw| clean_caller_name(&raw)),
        None => None,
    };

    if caller_name.is_none() {
        let contacts: Vec<(String, String)> = sqlx::query_as(
            "SELECT name, phone FROM contacts WHERE tenant_id = $1 ORDER BY updated_at DESC",
        )
        .bind(tenant_id)
        .fetch_all(pool)
        .await?;
        caller_name = contacts
            .into_iter()
            .find(|(_, phone)| phones_match(phone, caller))
            .map(|(name, _)| name)
            .and_then(|raw| clean_caller_name(&raw));
    }

    // The onboarding questionnaire's answers (card t_62537e2a) become merge tokens for the text
    // that is about to leave. A lookup failure is never fatal: the message sends with whatever the
    // placeholders it CAN fill, exactly as before this door existed.
    let business_profile = crate::handlers::onboarding_handler::tokens_map(pool, tenant_id)
        .await
        .unwrap_or_default();

    // The wizard's answer wins over the workspace label: the customer typed it for exactly this
    // purpose, and `tenants.name` is often "<owner>'s Workspace".
    let business_name = business_profile.get("business.name").cloned().or_else(|| {
        business_name.and_then(|n| {
            let t = n.trim().to_string();
            if t.is_empty() {
                None
            } else {
                Some(t)
            }
        })
    });

    // The legal merge tokens (`{{terms}}` / `{{legal}}`): read LIVE from the account's 'Terms &
    // Rules' banner of the default campaign type (manual). A lookup failure is never fatal — the
    // text sends with the token left visible rather than blocking the reply.
    let legal = crate::handlers::legal_handler::merge_tokens(pool, tenant_id, None).await;

    Ok(RuleVars {
        caller_name,
        business_name,
        business_number: called
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_string),
        business_profile,
        legal,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars() -> RuleVars {
        let mut business_profile = std::collections::HashMap::new();
        business_profile.insert("business.hours".to_string(), "Mon-Fri 9am-5pm".to_string());
        business_profile.insert(
            "business.booking_link".to_string(),
            "https://cal.example/northside".to_string(),
        );
        RuleVars {
            caller_name: Some("Dana Whitfield".into()),
            business_name: Some("Northside Dental".into()),
            business_number: Some("+155****0111".into()),
            business_profile,
            legal: std::collections::HashMap::new(),
        }
    }

    #[test]
    fn legal_tokens_expand_the_resolved_banner() {
        let mut vars = vars();
        vars.legal
            .insert("terms".to_string(), "Manual terms text".to_string());
        vars.legal.insert(
            "legal".to_string(),
            "Manual terms text\n\nQ: Why?\nA: Because".to_string(),
        );
        assert_eq!(
            render_message("Hi {{Caller Name}}. {{terms}}", &vars),
            "Hi Dana Whitfield. Manual terms text"
        );
        assert_eq!(
            render_message("{{legal}}", &vars),
            "Manual terms text\n\nQ: Why?\nA: Because"
        );
        // No resolved text yet: the token stays visible, never silently blank.
        let empty = RuleVars {
            legal: std::collections::HashMap::new(),
            ..vars()
        };
        assert_eq!(render_message("{{terms}}", &empty), "{{terms}}");
    }

    #[test]
    fn onboarding_answers_fill_the_business_tokens() {
        assert_eq!(
            render_message(
                "{{business.name}} is open {{business.hours}}. Book: {{business.booking_link}}",
                &vars()
            ),
            "Northside Dental is open Mon-Fri 9am-5pm. Book: https://cal.example/northside"
        );
    }

    #[test]
    fn every_placeholder_is_filled_in() {
        assert_eq!(
            render_message(
                "Hi {{Caller Name}}, you reached {{Business Name}}. We will call you back on {{Business Number}}.",
                &vars()
            ),
            "Hi Dana Whitfield, you reached Northside Dental. We will call you back on +15550100111."
        );
    }

    #[test]
    fn a_message_without_placeholders_is_unchanged_byte_for_byte() {
        for text in [
            "Sorry we missed you! We'll call you back shortly.",
            "Hi {not a token} — 100% open {today}.",
            "",
        ] {
            assert_eq!(render_message(text, &vars()), text);
        }
    }

    #[test]
    fn spellings_are_tolerated() {
        for token in [
            "{{caller name}}",
            "{{CallerName}}",
            "{{caller_name}}",
            "{Caller Name}",
        ] {
            assert_eq!(
                render_message(&format!("Hi {token}!"), &vars()),
                "Hi Dana Whitfield!"
            );
        }
    }

    #[test]
    fn an_unknown_placeholder_is_left_exactly_as_typed() {
        assert_eq!(
            render_message("Hi {{First Name}} / {{Caller Name}}", &vars()),
            "Hi {{First Name}} / Dana Whitfield"
        );
    }

    #[test]
    fn an_unknown_caller_is_greeted_as_there() {
        let mut v = vars();
        v.caller_name = None;
        assert_eq!(render_message("Hi {{Caller Name}},", &v), "Hi there,");
        v.caller_name = Some("   ".into());
        assert_eq!(render_message("Hi {{Caller Name}},", &v), "Hi there,");
    }

    #[test]
    fn a_value_that_cannot_be_known_leaves_its_placeholder() {
        let v = RuleVars {
            caller_name: Some("Dana".into()),
            business_name: None,
            business_number: None,
            business_profile: std::collections::HashMap::new(),
            legal: std::collections::HashMap::new(),
        };
        assert_eq!(
            render_message("{{Business Name}} / {{Business Number}}", &v),
            "{{Business Name}} / {{Business Number}}"
        );
    }

    #[test]
    fn provider_labels_are_not_names() {
        for raw in [
            "anonymous",
            "Anonymous",
            "UNKNOWN",
            "restricted",
            "wireless caller",
            "+15550100111",
            "(555) 010-0111",
        ] {
            assert_eq!(clean_caller_name(raw), None, "{raw}");
        }
        assert_eq!(
            clean_caller_name("  Marcus   Reed "),
            Some("Marcus Reed".into())
        );
    }

    #[test]
    fn contact_phones_match_on_digits() {
        assert!(phones_match("+1 (555) 010-0111", "5550100111"));
        assert!(phones_match("5550100111", "+15550100111"));
        assert!(!phones_match("5550100111", "5550100112"));
        assert!(!phones_match("0111", "+15550100111"));
    }
}
