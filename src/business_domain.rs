//! The BUSINESS DOMAIN (David, 2026-12-14; FunnelSwift tag + onboarding + settings).
//!
//! ONE normaliser for every door that accepts a business's website address:
//!   * the FunnelSwift tag door `POST /api/v1/internal/provision-free-account` (`domain`, optional)
//!   * the customer wizard's `business_domain` question (`POST /api/v1/onboarding/answers`)
//!   * the account settings screen (`PUT /api/v1/settings/business-domain`)
//!
//! A caller may send a bare host (`acme.com`), a full URL (`https://www.acme.com/contact?x=1`),
//! with a path, port or credentials — every form resolves to the ONE canonical hostname stored on
//! `tenants.business_domain`: lowercase, scheme/path/port/userinfo dropped, a leading `www.`
//! stripped when a registrable half remains (`www.com` stays as typed). A value that is not a
//! hostname is refused (`None`) by the caller BEFORE anything is written, so a typo never lands
//! on a workspace as a silent empty string.

/// Canonical hostname for a business domain, or `None` when the input is not a hostname.
///
/// Deliberately the same shape ADASwift's `normalise_site` produces (fleet: one canonical
/// hostname per business across every app), without its snippet-specific extras.
pub fn normalise_domain(input: &str) -> Option<String> {
    let trimmed = input.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return None;
    }
    // Drop the scheme when one is present; a scheme-less value is treated as a host already.
    let after_scheme = match trimmed.split_once("://") {
        Some((_, rest)) => rest.to_string(),
        None => trimmed,
    };
    // A URL's path / query / fragment is not part of the domain.
    let host_part = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_string();
    // Drop any userinfo (`user@host`) and port (`host:8080`).
    let host = host_part
        .rsplit('@')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if host.is_empty() || host.len() > 253 || !host.contains('.') {
        return None;
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    {
        return None;
    }
    if host.starts_with('.') || host.ends_with('.') || host.starts_with('-') || host.ends_with('-')
    {
        return None;
    }
    if host.contains("..") {
        return None;
    }
    // Every label must be well-formed: each one non-empty and not starting/ending with a hyphen.
    if host.split('.').any(|label| {
        label.is_empty() || label.starts_with('-') || label.ends_with('-') || label.len() > 63
    }) {
        return None;
    }
    // A bare word with a dot is not enough: the last label must look like a TLD (`acme.c` is a
    // typo, `acme.com` is not). Two letters or more, or a punycode label (`xn--…`).
    let last_label = host.rsplit('.').next().unwrap_or("");
    let plausible_tld = last_label.len() >= 2 || last_label.starts_with("xn--");
    if !plausible_tld || last_label.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let host = match host.strip_prefix("www.") {
        Some(rest) if rest.contains('.') => rest.to_string(),
        _ => host,
    };
    Some(host)
}

/// Does this tenant already carry a business domain? Used by the provision door to decide
/// whether a second call with a domain should FILL it (empty) or leave the stored one alone.
pub fn is_set(stored: &str) -> bool {
    !stored.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_hosts_and_full_urls_become_one_hostname() {
        assert_eq!(normalise_domain("acme.com").as_deref(), Some("acme.com"));
        assert_eq!(
            normalise_domain("  ACME.COM  ").as_deref(),
            Some("acme.com")
        );
        assert_eq!(
            normalise_domain("https://www.Acme.com/contact?x=1#top").as_deref(),
            Some("acme.com")
        );
        assert_eq!(
            normalise_domain("http://acme.com:8080/").as_deref(),
            Some("acme.com")
        );
        assert_eq!(
            normalise_domain("https://user@www.acme.com").as_deref(),
            Some("acme.com")
        );
        assert_eq!(
            normalise_domain("shop.acme.co.uk").as_deref(),
            Some("shop.acme.co.uk")
        );
    }

    #[test]
    fn a_non_hostname_is_refused_not_stored() {
        for bad in [
            "",
            "   ",
            "acme",
            "not a domain",
            "https://",
            "acme..com",
            "-acme.com",
            "acme-.com",
            "acme.1",
            "www.com",
        ] {
            let got = normalise_domain(bad);
            if bad == "www.com" {
                assert_eq!(got.as_deref(), Some("www.com"), "www.com stays as typed");
            } else {
                assert_eq!(got, None, "{bad:?} must be refused");
            }
        }
    }

    #[test]
    fn is_set_is_trim_based() {
        assert!(!is_set(""));
        assert!(!is_set("   "));
        assert!(is_set("acme.com"));
    }
}
