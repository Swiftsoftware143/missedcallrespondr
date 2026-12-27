//! Phone number helpers (E.164, North American default).

/// Normalizes to E.164. Ten digits are taken as US/Canada (+1). Returns `None` when it can't.
pub fn normalize(raw: &str) -> Option<String> {
    let plus = raw.trim_start().starts_with('+');
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    match (plus, digits.len()) {
        (_, 10) => Some(format!("+1{digits}")),
        (false, 11) if digits.starts_with('1') => Some(format!("+{digits}")),
        (true, 8..=15) => Some(format!("+{digits}")),
        _ => None,
    }
}

/// US state for a +1 number's area code, for the few states with their own texting/calling rules.
/// Only the area codes we need are listed; unknown codes return `None` (federal rules apply).
pub fn us_state_for(e164: &str) -> Option<&'static str> {
    let ac = e164.strip_prefix("+1")?.get(0..3)?;
    const FL: &[&str] = &[
        "239", "305", "321", "324", "352", "386", "407", "448", "561", "645", "656", "689", "727",
        "728", "754", "772", "786", "813", "850", "863", "904", "941", "954",
    ];
    if FL.contains(&ac) {
        return Some("FL");
    }
    None
}

/// Default time zone for a +1 number when the lead's own zone is unknown. Falls back to `None`.
pub fn tz_for(e164: &str) -> Option<chrono_tz::Tz> {
    let ac = e164.strip_prefix("+1")?.get(0..3)?;
    // Florida panhandle west of the Apalachicola is Central; 850 spans both, so treat 850 as Central
    // (the later of the two, which is the safer side for quiet hours that end at night).
    match ac {
        "850" => Some(chrono_tz::America::Chicago),
        _ if us_state_for(e164) == Some("FL") => Some(chrono_tz::America::New_York),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalizes() {
        assert_eq!(normalize("(813) 555-0100").as_deref(), Some("+18135550100"));
        assert_eq!(normalize("1-813-555-0100").as_deref(), Some("+18135550100"));
        assert_eq!(
            normalize("+44 20 7946 0958").as_deref(),
            Some("+442079460958")
        );
        assert_eq!(normalize("555"), None);
    }
    #[test]
    fn florida() {
        assert_eq!(us_state_for("+18135550100"), Some("FL"));
        assert_eq!(us_state_for("+12125550100"), None);
        assert_eq!(tz_for("+18505550100"), Some(chrono_tz::America::Chicago));
    }
}
