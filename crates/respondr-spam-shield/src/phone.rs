//! Phone number helpers. Pure.

/// Normalise to E.164. `None` for withheld or malformed caller IDs.
pub fn e164(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if raw.chars().any(|c| c.is_ascii_alphabetic()) {
        return None; // "anonymous", "Restricted", sip:user@host
    }
    match (raw.starts_with('+'), digits.len()) {
        (true, 8..=15) => Some(format!("+{digits}")),
        (false, 10) => Some(format!("+1{digits}")),
        (false, 11) if digits.starts_with('1') => Some(format!("+{digits}")),
        _ => None,
    }
}

/// A North American number that could really exist (area code and exchange both start 2-9).
pub fn plausible_nanp(n: &str) -> bool {
    match n.strip_prefix("+1") {
        Some(d) if d.len() == 10 => {
            let b = d.as_bytes();
            (b'2'..=b'9').contains(&b[0]) && (b'2'..=b'9').contains(&b[3])
        }
        Some(_) => false,
        None => true, // other countries: not judged here
    }
}

/// Neighbour spoofing copies the area code AND the next three digits of the business.
/// The area code alone is NOT suspicious: real local customers share it.
pub fn same_exchange(a: &str, b: &str) -> bool {
    a.starts_with("+1") && a.len() == 12 && b.len() == 12 && a[..8] == b[..8]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises() {
        assert_eq!(e164("(727) 555-0100").as_deref(), Some("+17275550100"));
        assert_eq!(e164("1-727-555-0100").as_deref(), Some("+17275550100"));
        assert_eq!(e164("+447911123456").as_deref(), Some("+447911123456"));
        assert_eq!(e164("anonymous"), None);
        assert_eq!(e164("sip:bot@example.com"), None);
        assert_eq!(e164("411"), None);
    }

    #[test]
    fn neighbour_needs_the_exchange_not_just_the_area_code() {
        assert!(same_exchange("+17275550199", "+17275550100"));
        assert!(!same_exchange("+17278880199", "+17275550100"));
    }

    #[test]
    fn impossible_numbers() {
        assert!(!plausible_nanp("+10275550100"));
        assert!(!plausible_nanp("+17271550100"));
        assert!(plausible_nanp("+17275550100"));
    }
}
