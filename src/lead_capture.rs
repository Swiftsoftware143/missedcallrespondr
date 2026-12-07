//! The fleet lead-capture input contract, v1 — ONE implementation for this app.
//!
//! WHY (David 2026-12-07): lead capture is a CONSTANT, not a per-app decision. Every surface that
//! takes a name, an email, a phone or a business name must accept the same shapes, refuse the same
//! shapes, and use the same sentences, so a business that captures a lead in one SwiftSoftware app
//! gets the same answers in every other one. The authority is `/opt/swift/docs/lead-capture-contract.md`
//! (ARCHITECTURE.md 3.5, commit b866da7); the reference implementation is IncentiveSwift's quiz gate
//! (`src/quiz_fields.rs` @ that commit). This module is that contract, spelled for this app.
//!
//! THREE THINGS LIVE HERE, and nowhere else:
//!   1. the five PORTFOLIO FIELDS and the labels that map to them by themselves ([`STANDARD`],
//!      [`classify`]) — so an "Email address" box is never hand-wired twice;
//!   2. the RULES + NORMALISATION ([`email`], [`phone`], [`name`], [`business`]) with the exact
//!      sentences a person sees;
//!   3. the CAPTURE MAPPER ([`apply`]) — five standard fields land in their columns, everything else
//!      is preserved under its own label in `custom_fields`, never silently dropped.
//!
//! WHAT IT DOES NOT DO: it never touches a database and never decides a status code. Callers map a
//! refusal onto their own boundary — a REST handler answers 422 with the sentence
//! (`AppError::Unprocessable`), the MCP door answers `ToolError::Invalid` with the same sentence.
//! That split is deliberate: the rule must be identical whether a console form, a raw API client or
//! an agent wrote the row, and only the caller knows how its transport says "your value is wrong".
//!
//! NORMALISATION ORDER (contract §2): trim -> collapse repeated whitespace -> strip control
//! characters. Email is lower-cased for storage and comparison. Phone keeps a leading `+` and the
//! digits, dropping the formatting characters. A valid stored value is never overwritten by an
//! empty one — that last rule lives at the call site (an absent field must leave the row alone).

use serde_json::{Map, Value};

/// Sentence a person sees for an address that is not `local@domain.tld`. Verbatim from the contract.
pub const EMAIL_SENTENCE: &str = "Please enter an email address like name@example.com.";

/// Sentence a person sees for a phone box that holds anything but a number. Verbatim from the
/// contract — ONE sentence for both refusals (a letter and fewer than seven digits), because the
/// person's mistake is the same one: what they typed is not a phone number.
pub const PHONE_SENTENCE: &str =
    "Please enter a phone number — a phone number can only contain digits.";

/// Sentence for an empty or over-long name. Verbatim from the contract.
pub const NAME_SENTENCE: &str = "Please enter your name.";

/// Sentence for a business name that is too long. Verbatim from the contract.
pub const BUSINESS_SENTENCE: &str = "Please shorten the business name.";

/// Contract bound on a first/last name (characters, not bytes — PostgreSQL counts characters too).
pub const MAX_NAME_CHARS: usize = 100;

/// Contract bound on a business name.
pub const MAX_BUSINESS_CHARS: usize = 200;

/// A phone number needs at least this many digits to be a phone number at all.
pub const MIN_PHONE_DIGITS: usize = 7;

/// `leads.phone` / `contacts.phone` are `VARCHAR(32)`; the normalised form must fit the column, or
/// the driver answers a 500 for a number the contract says is fine.
const MAX_PHONE_STORED: usize = 32;

/// RFC 5321 forward-path limit — every real mailbox fits.
const MAX_EMAIL_CHARS: usize = 254;

/// The five standard fields and the labels a human would actually type (contract §1). Matching is
/// case- and punctuation-insensitive, so "Phone Number*", "phone_number" and "Phone" all land on
/// `phone`.
pub const STANDARD: &[(&str, &[&str])] = &[
    (
        "first_name",
        &["first name", "firstname", "given name", "fname", "name"],
    ),
    (
        "last_name",
        &["last name", "lastname", "surname", "family name", "lname"],
    ),
    (
        "email",
        &[
            "email",
            "e-mail",
            "your email",
            "email address",
            "work email",
            "mail",
        ],
    ),
    (
        "phone",
        &[
            "phone",
            "phone number",
            "mobile",
            "cell",
            "cell phone",
            "cellphone",
            "telephone",
            "tel",
        ],
    ),
    (
        "business_name",
        &[
            "company",
            "company name",
            "business",
            "business name",
            "organisation",
            "organization",
            "employer",
        ],
    ),
];

/// The standard field this label maps to, if the app recognises it (contract §1).
///
/// Order is deliberate: an explicit `map_to` always wins, then the field's own key, then its visible
/// label. A label the app does not know is a CUSTOM field — it is stored under its own label and
/// never guessed into a column.
pub fn classify(
    map_to: Option<&str>,
    key: Option<&str>,
    label: Option<&str>,
) -> Option<&'static str> {
    if let Some(explicit) = map_to {
        // An explicit target that is not a standard column is a custom mapping: the caller stores
        // it, but nothing here claims it.
        return lookup(&normalise_label(explicit));
    }
    if let Some(found) = key.and_then(|k| lookup(&normalise_label(k))) {
        return Some(found);
    }
    label.and_then(|l| lookup(&normalise_label(l)))
}

fn lookup(norm: &str) -> Option<&'static str> {
    if norm.is_empty() {
        return None;
    }
    for (column, aliases) in STANDARD {
        if *column == norm
            || aliases.iter().any(|a| normalise_label(a) == norm)
            || normalise_label(column.replace('_', " ").as_str()) == norm
        {
            return Some(column);
        }
    }
    None
}

/// Lowercase, punctuation to spaces, single-spaced — the shape every comparison uses.
fn normalise_label(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = true;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            for c in ch.to_lowercase() {
                out.push(c);
            }
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim_end().to_string()
}

/// The kind of check a standard field gets.
fn kind_for(column: Option<&str>) -> &'static str {
    match column {
        Some("email") => "email",
        Some("phone") => "phone",
        Some("business_name") => "business",
        Some("first_name") | Some("last_name") => "name",
        _ => "text",
    }
}

/// Trim -> collapse repeated whitespace -> strip control characters (contract §2).
pub fn clean(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.chars() {
        if ch.is_control() {
            continue;
        }
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

/// Validate an email address and return the value to STORE (trimmed, lower-cased).
///
/// The rule is the contract's, deliberately simple: one `@`, a non-empty local part, a domain with a
/// dot, a TLD of at least two characters, no spaces, at most 254 characters. Catch the common
/// mistake; do not attempt RFC 5322.
pub fn email(raw: &str) -> Result<String, String> {
    let value = clean(raw).to_lowercase();
    if value.is_empty() || value.chars().count() > MAX_EMAIL_CHARS || value.contains(' ') {
        return Err(EMAIL_SENTENCE.to_string());
    }
    let parts: Vec<&str> = value.split('@').collect();
    if parts.len() != 2 {
        return Err(EMAIL_SENTENCE.to_string());
    }
    let (local, domain) = (parts[0], parts[1]);
    if local.is_empty() || domain.is_empty() {
        return Err(EMAIL_SENTENCE.to_string());
    }
    if domain.starts_with('.') || domain.ends_with('.') || domain.split('.').any(|l| l.is_empty()) {
        return Err(EMAIL_SENTENCE.to_string());
    }
    let Some(tld) = domain.rsplit('.').next() else {
        return Err(EMAIL_SENTENCE.to_string());
    };
    if !domain.contains('.') || tld.chars().count() < 2 {
        return Err(EMAIL_SENTENCE.to_string());
    }
    Ok(value)
}

/// Validate a phone number and return the value to STORE: a leading `+` (when given) followed by
/// digits, formatting characters removed (contract §2).
///
/// Accept: digits, with an optional leading `+`; spaces, dashes, dots and brackets allowed as
/// formatting; at least seven digits. Refuse: any letter or other symbol, fewer than seven digits.
pub fn phone(raw: &str) -> Result<String, String> {
    let value = clean(raw);
    if value.is_empty() {
        return Err(PHONE_SENTENCE.to_string());
    }
    let mut normalised = String::with_capacity(value.len());
    let mut digits = 0usize;
    let mut plus_seen = false;
    for (index, ch) in value.chars().enumerate() {
        if ch.is_ascii_digit() {
            normalised.push(ch);
            digits += 1;
            continue;
        }
        if ch == '+' {
            // A `+` is only ever a COUNTRY PREFIX: it must be the first character and appear once.
            if index != 0 || plus_seen {
                return Err(PHONE_SENTENCE.to_string());
            }
            plus_seen = true;
            normalised.push('+');
            continue;
        }
        if matches!(ch, ' ' | '-' | '.' | '(' | ')') {
            continue;
        }
        // Any letter, or any other symbol, is not a phone number.
        return Err(PHONE_SENTENCE.to_string());
    }
    if digits < MIN_PHONE_DIGITS || normalised.chars().count() > MAX_PHONE_STORED {
        return Err(PHONE_SENTENCE.to_string());
    }
    Ok(normalised)
}

/// Validate a first/last name and return the value to STORE (contract §2: 1–100 characters after
/// trimming, Unicode allowed, control characters stripped by [`clean`]).
pub fn name(raw: &str) -> Result<String, String> {
    let value = clean(raw);
    if value.is_empty() || value.chars().count() > MAX_NAME_CHARS {
        return Err(NAME_SENTENCE.to_string());
    }
    Ok(value)
}

/// Validate a business name and return the value to STORE. Optional: an empty answer is legal
/// (a lead may carry only a person and a phone), and only the length is bounded.
pub fn business(raw: &str) -> Result<String, String> {
    let value = clean(raw);
    if value.chars().count() > MAX_BUSINESS_CHARS {
        return Err(BUSINESS_SENTENCE.to_string());
    }
    Ok(value)
}

/// Validate and normalise one captured value by the kind of its standard field.
fn by_kind(kind: &str, raw: &str) -> Result<String, String> {
    match kind {
        "email" => email(raw),
        "phone" => phone(raw),
        "name" => name(raw),
        "business" => business(raw),
        _ => Ok(clean(raw)),
    }
}

/// One capture, sorted into the five standard fields plus whatever is left over.
///
/// `custom` holds every answer the app did not recognise, under its OWN label — the contract's rule
/// that an unmapped custom answer is never dropped. `name()` joins a first/last pair into the single
/// `name` column this app stores people in.
#[derive(Debug, Default, Clone)]
pub struct Draft {
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub business_name: Option<String>,
    pub custom: Map<String, Value>,
}

impl Draft {
    /// The one name this app stores: "Ada Lovelace" from a first/last pair, or whichever half the
    /// form asked for. `None` when the capture carried no name at all.
    pub fn full_name(&self) -> Option<String> {
        match (&self.first_name, &self.last_name) {
            (Some(first), Some(last)) => Some(format!("{first} {last}")),
            (Some(only), None) | (None, Some(only)) => Some(only.clone()),
            (None, None) => None,
        }
    }
}

/// Sort a captured answer map into the five standard fields and the leftovers.
///
/// This is the "auto-map" half of the contract: a submission whose answers are labelled "Email",
/// "Mobile", "Company", "First Name" needs no human configuration, and a submission labelled
/// "What's your goal?" keeps that answer under that exact label in the returned `custom` map.
///
/// A standard field whose value cannot pass its rule refuses the whole capture with the sentence
/// the person sees — the caller turns that into its own 422. `null` (not filled in) and non-scalar
/// values are not judged as a standard field: `null` is skipped, and an object/array is kept as a
/// custom answer rather than being forced through a text rule.
pub fn apply(custom_fields: &Map<String, Value>) -> Result<Draft, String> {
    let mut draft = Draft::default();
    for (label, value) in custom_fields {
        let Some(column) = classify(None, Some(label.as_str()), Some(label.as_str())) else {
            draft.custom.insert(label.clone(), value.clone());
            continue;
        };
        let text = match value {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Null => continue,
            Value::Array(_) | Value::Object(_) => {
                draft.custom.insert(label.clone(), value.clone());
                continue;
            }
        };
        let stored = by_kind(kind_for(Some(column)), &text)?;
        if stored.is_empty() {
            continue;
        }
        match column {
            "first_name" => draft.first_name = Some(stored),
            "last_name" => draft.last_name = Some(stored),
            "email" => draft.email = Some(stored),
            "phone" => draft.phone = Some(stored),
            "business_name" => draft.business_name = Some(stored),
            _ => {
                draft.custom.insert(label.clone(), value.clone());
            }
        }
    }
    Ok(draft)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), Value::String((*v).to_string())))
            .collect()
    }

    #[test]
    fn standard_labels_map_themselves_however_they_are_typed() {
        assert_eq!(classify(None, None, Some("Email Address")), Some("email"));
        assert_eq!(classify(None, None, Some("Work email")), Some("email"));
        assert_eq!(classify(None, Some("phone_number"), None), Some("phone"));
        assert_eq!(classify(None, None, Some("Mobile *")), Some("phone"));
        assert_eq!(classify(None, None, Some("First Name")), Some("first_name"));
        assert_eq!(classify(None, None, Some("Surname")), Some("last_name"));
        assert_eq!(classify(None, None, Some("Company")), Some("business_name"));
    }

    #[test]
    fn a_custom_question_is_not_guessed() {
        assert_eq!(classify(None, None, Some("What's your goal?")), None);
        assert_eq!(classify(None, None, Some("Shirt size")), None);
    }

    #[test]
    fn an_explicit_mapping_wins() {
        assert_eq!(
            classify(
                Some("email"),
                Some("contact_pref"),
                Some("How can we reach you?")
            ),
            Some("email")
        );
        assert_eq!(
            classify(Some("shirt_size"), Some("size"), Some("Size")),
            None
        );
    }

    #[test]
    fn the_email_sentence_is_the_contract_sentence() {
        for bad in [
            "name@example",
            "not-an-email",
            "a@b",
            "a b@example.com",
            "@example.com",
            "name@.com",
            "name@example.c",
            "one@two@example.com",
        ] {
            assert_eq!(email(bad), Err(EMAIL_SENTENCE.to_string()), "{bad}");
        }
        assert_eq!(
            email("  Person@Example.COM ").as_deref(),
            Ok("person@example.com")
        );
        assert!(email("a+b@example.co.uk").is_ok());
    }

    #[test]
    fn the_phone_sentence_is_the_contract_sentence() {
        for bad in [
            "813 555 0197x",
            "call me",
            "12345",
            "++15551234567",
            "55+51234567",
        ] {
            assert_eq!(phone(bad), Err(PHONE_SENTENCE.to_string()), "{bad}");
        }
        assert_eq!(phone("+1 (813) 555-0197").as_deref(), Ok("+18135550197"));
        assert_eq!(phone("813.555.0197").as_deref(), Ok("8135550197"));
        // A letter in the box is the case the contract names first.
        assert_eq!(phone("+1 813 555 O197"), Err(PHONE_SENTENCE.to_string()));
    }

    #[test]
    fn names_are_bounded_and_business_names_are_optional() {
        assert_eq!(name("   "), Err(NAME_SENTENCE.to_string()));
        assert_eq!(name(&"a".repeat(101)), Err(NAME_SENTENCE.to_string()));
        assert_eq!(name("  Ada   Lovelace ").as_deref(), Ok("Ada Lovelace"));
        assert_eq!(business(""), Ok(String::new()));
        assert_eq!(
            business(&"b".repeat(201)),
            Err(BUSINESS_SENTENCE.to_string())
        );
    }

    #[test]
    fn a_custom_answer_is_preserved_under_its_label_and_standard_ones_map() {
        let draft = apply(&map(&[
            ("First Name", "Ada"),
            ("Surname", "Lovelace"),
            ("Work email", "ADA@Example.com"),
            ("Mobile", "+1 (813) 555-0197"),
            ("Company", "Analytical Engines"),
            ("What's your goal?", "more calls"),
        ]))
        .expect("the capture is valid");
        assert_eq!(draft.full_name().as_deref(), Some("Ada Lovelace"));
        assert_eq!(draft.email.as_deref(), Some("ada@example.com"));
        assert_eq!(draft.phone.as_deref(), Some("+18135550197"));
        assert_eq!(draft.business_name.as_deref(), Some("Analytical Engines"));
        assert_eq!(draft.custom.len(), 1);
        assert_eq!(
            draft.custom.get("What's your goal?"),
            Some(&Value::String("more calls".to_string()))
        );
    }

    #[test]
    fn a_bad_standard_answer_refuses_instead_of_being_stored() {
        let err = apply(&map(&[("Phone", "813-555-CALL")])).expect_err("letters are refused");
        assert_eq!(err, PHONE_SENTENCE.to_string());
        let err = apply(&map(&[("Email", "name@example")])).expect_err("no dot is refused");
        assert_eq!(err, EMAIL_SENTENCE.to_string());
    }
}
