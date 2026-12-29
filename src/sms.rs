//! SMS compliance — the ONE SMS gateway policy layer for the fleet (card t_6f1e1587).
//!
//! MissedCall Respondr is the only app in the fleet that actually sends a text, so every carrier
//! rule lives here ONCE and every other app calls [`crate::handlers::sms_handler`] instead of a
//! carrier API:
//!
//! | rule | where it is enforced |
//! |---|---|
//! | 10DLC registration gate (SIMULATED until VERIFIED) | [`registration`] + [`send_gate`] |
//! | Opt-in record (`form`/`checkout`/`import`/`manual`/`keyword`) | [`consent`] + the contacts/leads writers |
//! | STOP / UNSUBSCRIBE / CANCEL / QUIT → opt out + halt | [`handle_inbound`] |
//! | START / UNSTOP → opt in | [`handle_inbound`] |
//! | HELP → help reply | [`handle_inbound`] |
//! | first-message footer "Reply STOP to opt out" | [`prepare_body`] (`has_received_first_sms`) |
//! | quiet hours 09:00–20:00 CONTACT-LOCAL → hold, never send | [`quiet_hours_verdict`] |
//! | SHAFT copy filter (sex/hate/alcohol/firearms/tobacco/vape) | [`shaft_violation`] |
//! | no public shorteners (bit.ly/tinyurl/goo.gl …) | [`shortener_in`] |
//! | business name in EVERY body (AT&T) | [`prepare_body`] |
//!
//! THE DESIGN DECISION THAT MATTERS: consent is keyed by (workspace, normalized phone) in
//! `sms_suppression`, NOT by contact row. A person who texts STOP may have no contact row, and a
//! suppression must survive that row being deleted — so the send gate asks the suppression list
//! first and treats the contact row as the PROVENANCE of consent, not as the consent itself.
//!
//! WHAT IS INBOUND-INITIATED AND DELIBERATELY EXEMPT: the missed-call reply (a response rule
//! texting back the person who just rang the business) and the STOP/HELP confirmations. The first is
//! a reply to a call the person placed — the product itself — and the second is a carrier
//! requirement (Verizon: STOP processed within seconds). Everything the FLEET sends through
//! [`send_gate`] must carry a recorded opt-in.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::AppError;
use crate::handlers::message_handler::ProviderOutcome;

// ------------------------------------------------------------------------------------------------
// Policy constants — one place, so the operator can extend a list without hunting through handlers
// ------------------------------------------------------------------------------------------------

/// The quiet-hours window, contact-local. A text composed at 03:00 is HELD until `start`, never
/// silently delivered.
pub const QUIET_START_HOUR: u8 = 9;
pub const QUIET_END_HOUR: u8 = 20;
/// Used when neither the contact nor the workspace names a timezone. Postgres owns the tzdata, so an
/// IANA name (DST included) is exact — no hand-rolled offset table in this crate.
pub const DEFAULT_TIMEZONE: &str = "America/New_York";

/// The line the FIRST text a person ever receives from this workspace carries (CTIA / carrier
/// requirement), appended once and tracked by `contacts.has_received_first_sms`.
pub const STOP_FOOTER: &str = "Reply STOP to opt out";

/// Carrier opt-out keywords, matched as a whole message (a message is "stop" / "STOP ALL", never
/// "please stop by the shop").
pub const STOP_KEYWORDS: [&str; 7] = [
    "stop",
    "stopall",
    "unsubscribe",
    "cancel",
    "quit",
    "end",
    "optout",
];
/// Opt-back-in keywords.
pub const START_KEYWORDS: [&str; 4] = ["start", "unstop", "yes", "resume"];
/// Help keywords — answered, never treated as consent.
pub const HELP_KEYWORDS: [&str; 2] = ["help", "info"];

/// The verbatim sentence a 10DLC privacy policy must carry (CEO checklist, card comment).
pub const PRIVACY_SENTENCE: &str = "No mobile information will be shared with third parties/affiliates for marketing/promotional purposes.";

/// Public URL shorteners. Carriers refuse them in A2P traffic (and AT&T refuses the message), so a
/// body carrying one is refused at save/send time with a sentence naming the link.
pub const PUBLIC_SHORTENERS: [&str; 8] = [
    "bit.ly",
    "tinyurl.com",
    "goo.gl",
    "t.co",
    "ow.ly",
    "is.gd",
    "buff.ly",
    "rebrand.ly",
];

/// Social/aggregator hosts that are NOT acceptable as the business website on a 10DLC registration.
pub const NON_WEBSITE_HOSTS: [&str; 6] = [
    "facebook.com",
    "instagram.com",
    "linktr.ee",
    "twitter.com",
    "x.com",
    "tiktok.com",
];

/// SHAFT — the six categories carriers screen for. Each entry is (category, terms); a term matches a
/// whole token (or a phrase) in the lower-cased body. Deliberately a copy SCREEN, not a profanity
/// filter: it refuses promotional copy that would get the brand rejected, and it is one list so the
/// operator can extend it.
pub const SHAFT_TERMS: [(&str, &[&str]); 6] = [
    (
        "sex",
        &[
            "sex",
            "porn",
            "pornography",
            "nude",
            "nudes",
            "escort",
            "onlyfans",
            "xxx",
            "erotic",
            "hookup",
            "strip club",
        ],
    ),
    (
        "hate",
        &[
            "nazi",
            "supremacist",
            "white power",
            "ethnic cleansing",
            "kkk",
        ],
    ),
    (
        "alcohol",
        &[
            "alcohol",
            "beer",
            "wine",
            "vodka",
            "whiskey",
            "whisky",
            "liquor",
            "cocktail",
            "brewery",
            "happy hour",
        ],
    ),
    (
        "firearms",
        &[
            "firearm",
            "firearms",
            "gun",
            "guns",
            "rifle",
            "pistol",
            "shotgun",
            "ammo",
            "ammunition",
        ],
    ),
    (
        "tobacco",
        &[
            "tobacco",
            "cigarette",
            "cigarettes",
            "cigar",
            "cigars",
            "nicotine",
            "juul",
        ],
    ),
    (
        "vape",
        &[
            "vape",
            "vapes",
            "vaping",
            "e-cigarette",
            "ecigarette",
            "e-cig",
        ],
    ),
];

// ------------------------------------------------------------------------------------------------
// Pure policy functions (the unit tests at the bottom cover each one)
// ------------------------------------------------------------------------------------------------

/// The ONE phone normalization: the last 10 digits when the input carries at least 10, else every
/// digit. `(813) 555-0101`, `+1 813 555 0101` and `18135550101` are therefore one identity, which is
/// what makes a STOP cancel the row a sequence parked under a differently-formatted number.
pub fn normalize_phone(raw: &str) -> String {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() > 10 {
        digits[digits.len() - 10..].to_string()
    } else {
        digits
    }
}

/// What an inbound body MEANS. Only a whole-message keyword is a keyword: the carriers act on exact
/// matches, and treating "please stop by tomorrow" as an opt-out would silently cut off a customer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keyword {
    Stop,
    Start,
    Help,
}

/// Classify an inbound text. Case- and punctuation-insensitive; at most two tokens, so
/// "STOP ALL" is accepted and a sentence containing "stop" is not.
pub fn classify(text: &str) -> Option<Keyword> {
    let cleaned: Vec<String> = text
        .to_lowercase()
        .split_whitespace()
        .map(|t| {
            t.trim_matches(|c: char| !c.is_alphanumeric() && c != '-')
                .to_string()
        })
        .filter(|t| !t.is_empty())
        .collect();
    if cleaned.is_empty() || cleaned.len() > 2 {
        return None;
    }
    let first = cleaned[0].replace('-', "");
    if STOP_KEYWORDS.contains(&first.as_str()) {
        return Some(Keyword::Stop);
    }
    if START_KEYWORDS.contains(&first.as_str()) {
        return Some(Keyword::Start);
    }
    if HELP_KEYWORDS.contains(&first.as_str()) {
        return Some(Keyword::Help);
    }
    None
}

/// The SHAFT category a body falls into, if any. Tokens are compared whole (and phrases as
/// substrings), so "begun" is not a firearm and "hate to bother you" is not hate speech.
pub fn shaft_violation(body: &str) -> Option<&'static str> {
    let lower = body.to_lowercase();
    let tokens: Vec<String> = lower
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|t| !t.is_empty())
        .map(|t| t.to_string())
        .collect();
    for (category, terms) in SHAFT_TERMS {
        for term in terms {
            if term.contains(' ') {
                if lower.contains(term) {
                    return Some(category);
                }
            } else if tokens.iter().any(|t| t == term) {
                return Some(category);
            }
        }
    }
    None
}

/// The refusal sentence for SHAFT copy — plain words, no codes.
pub fn shaft_refusal(category: &str) -> String {
    format!(
        "This message was not saved: SMS copy may not promote sex, hate, alcohol, firearms, tobacco or \
         vaping (the SHAFT categories carriers screen for), and this one reads as {}. Rewrite it \
         without that content and save again.",
        category
    )
}

/// A public shortener in the body, if any (host match, so `bit.ly/x` and `https://bit.ly/x` both hit).
pub fn shortener_in(body: &str) -> Option<&'static str> {
    let lower = body.to_lowercase();
    PUBLIC_SHORTENERS
        .iter()
        .find(|host| lower.contains(**host))
        .copied()
}

/// The refusal sentence for a shortener.
pub fn shortener_refusal(host: &str) -> String {
    format!(
        "This message was not saved: carriers refuse public URL shorteners in A2P traffic, and this \
         one contains {}. Use the full link instead (for example https://yourbusiness.com/offer).",
        host
    )
}

/// Does the body already identify the business (AT&T's requirement, checked case-insensitively)?
///
/// The name a person reads in the text is the brand — "Acme Plumbing" — while the registered
/// legal name often carries a corporate suffix ("Acme Plumbing LLC"). A body that names the brand
/// identifies the sender, so a trailing legal suffix on the name is not required in the body.
pub fn has_business_name(body: &str, business_name: &str) -> bool {
    let lower_body = body.to_lowercase();
    let name = business_name.trim().to_lowercase();
    if name.is_empty() {
        return false;
    }
    if lower_body.contains(&name) {
        return true;
    }
    let brand = name.trim_end_matches('.');
    let stripped = [
        " llc",
        " l.l.c",
        " inc",
        " incorporated",
        " corp",
        " co",
        " ltd",
        " lp",
        " pllc",
    ]
    .iter()
    .find_map(|suffix| brand.strip_suffix(suffix))
    .unwrap_or(brand)
    .trim();
    stripped.len() >= 4 && lower_body.contains(stripped)
}

/// Does the body already carry the STOP line (any of the usual spellings)?
pub fn has_stop_footer(body: &str) -> bool {
    let lower = body.to_lowercase();
    lower.contains("reply stop") || lower.contains("text stop") || lower.contains("stop to opt out")
}

/// Is this LOCAL HOUR inside the quiet window (i.e. must a send be HELD)? `start` inclusive, `end`
/// exclusive, and a window that wraps midnight (`start > end`) is handled.
pub fn in_quiet_hours(hour: u8, start: u8, end: u8) -> bool {
    if start == end {
        return false;
    }
    if start < end {
        hour < start || hour >= end
    } else {
        hour < start && hour >= end
    }
}

/// A timezone string safe to hand to Postgres. Anything that is not `[A-Za-z0-9_+\-/]` is refused
/// here (a timezone cannot be an injection vector, and a typo should fall back rather than 500).
pub fn clean_timezone(tz: Option<&str>) -> String {
    let raw = tz.unwrap_or("").trim();
    if raw.is_empty()
        || raw.len() > 64
        || !raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-' | '/'))
    {
        DEFAULT_TIMEZONE.to_string()
    } else {
        raw.to_string()
    }
}

// ------------------------------------------------------------------------------------------------
// DB-backed reads
// ------------------------------------------------------------------------------------------------

/// The business name a text must identify (AT&T). `tenants.name`, trimmed.
pub async fn business_name(pool: &PgPool, tenant_id: Uuid) -> Result<String, AppError> {
    let name: Option<String> = sqlx::query_scalar("SELECT name FROM tenants WHERE id = $1")
        .bind(tenant_id)
        .fetch_optional(pool)
        .await?;
    Ok(name.unwrap_or_default().trim().to_string())
}

/// One workspace's 10DLC registration, or the SIMULATED default when it has no row yet.
#[derive(Debug, Clone)]
pub struct Registration {
    pub brand_status: String,
    pub legal_business_name: Option<String>,
    pub brand_score: Option<i32>,
    pub daily_cap: Option<i32>,
    pub rejection_reason: Option<String>,
    pub submitted_at: Option<DateTime<Utc>>,
    pub provider: Option<String>,
}

impl Registration {
    pub fn simulated() -> Self {
        Self {
            brand_status: "UNVERIFIED".to_string(),
            legal_business_name: None,
            brand_score: None,
            daily_cap: None,
            rejection_reason: None,
            submitted_at: None,
            provider: None,
        }
    }

    /// Only VERIFIED may transmit. Everything else is SIMULATED — a refusal with a sentence, never a
    /// silent attempt.
    pub fn may_send(&self) -> bool {
        self.brand_status == "VERIFIED"
    }
}

#[allow(clippy::type_complexity)]
pub async fn registration(pool: &PgPool, tenant_id: Uuid) -> Result<Registration, AppError> {
    let row: Option<(
        String,
        Option<String>,
        Option<i32>,
        Option<i32>,
        Option<String>,
        Option<DateTime<Utc>>,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT brand_status, legal_business_name, brand_score, daily_cap, rejection_reason,
                submitted_at, provider
           FROM sms_10dlc_registration WHERE tenant_id = $1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?;
    Ok(match row {
        Some((brand_status, legal, score, cap, reason, submitted, provider)) => Registration {
            brand_status,
            legal_business_name: legal,
            brand_score: score,
            daily_cap: cap,
            rejection_reason: reason,
            submitted_at: submitted,
            provider,
        },
        None => Registration::simulated(),
    })
}

/// The plain refusal a workspace in SIMULATED mode gets. Names the status, says nothing was sent,
/// and tells the operator where to fix it.
pub fn simulated_refusal(status: &str) -> String {
    format!(
        "SMS is in simulated mode: this workspace's 10DLC brand registration is {} and no text may be \
         sent until it is VERIFIED. Nothing was sent. Complete the registration in the console \
         (Settings → SMS Compliance) and send again once the carrier reports VERIFIED.",
        status
    )
}

/// A contact row as the compliance layer needs it (never `SELECT *`, so an unrelated column change
/// cannot break this path).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ContactRow {
    pub id: Uuid,
    pub sms_opt_in: bool,
    pub has_received_first_sms: bool,
    pub timezone: Option<String>,
}

/// The consent verdict the send gate acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Consent {
    /// A recorded, live opt-in.
    OptedIn,
    /// The person replied STOP (or was suppressed by an operator): never text again until START.
    OptedOut,
    /// A contact row exists but carries no opt-in.
    NotOptedIn,
    /// Nothing on record for this number — the fleet API refuses; the missed-call reply (which is
    /// inbound-initiated) is the one path that may still text.
    NoRecord,
}

/// Ask the suppression list FIRST (it survives contact deletion), then the contact row.
pub async fn consent(
    pool: &PgPool,
    tenant_id: Uuid,
    phone_normalized: &str,
    contact_id: Option<Uuid>,
) -> Result<(Consent, Option<ContactRow>), AppError> {
    let suppressed: bool = sqlx::query_scalar(
        "SELECT COALESCE((SELECT opted_out FROM sms_suppression
                           WHERE tenant_id = $1 AND phone_normalized = $2), false)",
    )
    .bind(tenant_id)
    .bind(phone_normalized)
    .fetch_one(pool)
    .await?;
    if suppressed {
        return Ok((Consent::OptedOut, None));
    }

    let contact: Option<ContactRow> = if let Some(id) = contact_id {
        sqlx::query_as::<_, ContactRow>(
            "SELECT id, sms_opt_in, has_received_first_sms, timezone FROM contacts
              WHERE id = $1 AND tenant_id = $2",
        )
        .bind(id)
        .bind(tenant_id)
        .fetch_optional(pool)
        .await?
    } else {
        sqlx::query_as::<_, ContactRow>(
            "SELECT id, sms_opt_in, has_received_first_sms, timezone FROM contacts
              WHERE tenant_id = $1
                AND length(regexp_replace(phone, '[^0-9]', '', 'g')) >= 10
                AND right(regexp_replace(phone, '[^0-9]', '', 'g'), 10) = $2
              ORDER BY created_at LIMIT 1",
        )
        .bind(tenant_id)
        .bind(phone_normalized)
        .fetch_optional(pool)
        .await?
    };

    let verdict = match &contact {
        Some(c) if c.sms_opt_in => Consent::OptedIn,
        Some(_) => Consent::NotOptedIn,
        None => Consent::NoRecord,
    };
    Ok((verdict, contact))
}

/// The contact-local hour right now. Postgres owns the tzdata, so `America/New_York` is exact across
/// DST without a dependency in this crate. A timezone the server does not know falls back to
/// [`DEFAULT_TIMEZONE`] rather than failing a send.
pub async fn local_hour(pool: &PgPool, tz: Option<&str>) -> Result<(u8, String), AppError> {
    let wanted = clean_timezone(tz);
    let row: (String, i32) = sqlx::query_as(
        "SELECT tz.name, EXTRACT(HOUR FROM (now() AT TIME ZONE tz.name))::int
           FROM (SELECT CASE WHEN EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $1)
                             THEN $1 ELSE $2 END AS name) tz",
    )
    .bind(&wanted)
    .bind(DEFAULT_TIMEZONE)
    .fetch_one(pool)
    .await?;
    Ok((row.1 as u8, row.0))
}

/// When the quiet window next opens, as an absolute instant (for `sms_send_queue.release_at`).
pub async fn next_window_open(
    pool: &PgPool,
    tz: Option<&str>,
    start_hour: u8,
) -> Result<DateTime<Utc>, AppError> {
    let wanted = clean_timezone(tz);
    let at: DateTime<Utc> = sqlx::query_scalar(
        "WITH z AS (
             SELECT CASE WHEN EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $1)
                         THEN $1 ELSE $2 END AS name
         ), local AS (SELECT now() AT TIME ZONE z.name AS ts, z.name FROM z),
         today AS (
             SELECT ts, name, date_trunc('day', ts) + make_interval(hours => $3) AS opens
               FROM local
         )
         SELECT ((opens + CASE WHEN ts < opens THEN interval '0' ELSE interval '1 day' END)
                 AT TIME ZONE name) AS at
           FROM today",
    )
    .bind(&wanted)
    .bind(DEFAULT_TIMEZONE)
    .bind(start_hour as i32)
    .fetch_one(pool)
    .await?;
    Ok(at)
}

/// The workspace's quiet-hours window from `tenant_settings` (key `sms_quiet_hours`):
/// `{"start": 9, "end": 20, "timezone": "America/Chicago"}`. Missing → the policy defaults.
#[derive(Debug, Clone)]
pub struct QuietHours {
    pub start: u8,
    pub end: u8,
    pub timezone: Option<String>,
}

pub async fn quiet_hours(pool: &PgPool, tenant_id: Uuid) -> Result<QuietHours, AppError> {
    let raw: Option<Value> = sqlx::query_scalar(
        "SELECT value FROM tenant_settings WHERE tenant_id = $1 AND key = 'sms_quiet_hours'",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?;
    let mut q = QuietHours {
        start: QUIET_START_HOUR,
        end: QUIET_END_HOUR,
        timezone: None,
    };
    if let Some(Value::Object(map)) = raw {
        if let Some(v) = map.get("start").and_then(|v| v.as_u64()) {
            if v <= 23 {
                q.start = v as u8;
            }
        }
        if let Some(v) = map.get("end").and_then(|v| v.as_u64()) {
            if v <= 24 {
                q.end = (v as u8).min(24);
            }
        }
        if let Some(v) = map.get("timezone").and_then(|v| v.as_str()) {
            if !v.trim().is_empty() {
                q.timezone = Some(v.to_string());
            }
        }
    }
    Ok(q)
}

/// `Some(release_at)` when a send must be HELD right now; `None` when it may go out.
pub async fn quiet_hours_verdict(
    pool: &PgPool,
    tenant_id: Uuid,
    contact_tz: Option<&str>,
) -> Result<Option<DateTime<Utc>>, AppError> {
    let q = quiet_hours(pool, tenant_id).await?;
    let tz = contact_tz
        .filter(|t| !t.trim().is_empty())
        .or(q.timezone.as_deref());
    let (hour, effective_tz) = local_hour(pool, tz).await?;
    if in_quiet_hours(hour, q.start, q.end) {
        return Ok(Some(
            next_window_open(pool, Some(&effective_tz), q.start).await?,
        ));
    }
    Ok(None)
}

// ------------------------------------------------------------------------------------------------
// Body preparation — the copy rules every outgoing text passes
// ------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct PreparedBody {
    pub body: String,
    pub footer_added: bool,
    pub business_name_added: bool,
}

/// The copy screen alone (SHAFT categories + public shorteners) — used at SAVE time by every surface
/// that stores SMS copy, and by [`prepare_body`] before a text leaves.
pub fn screen_copy(raw: &str) -> Result<(), AppError> {
    if let Some(category) = shaft_violation(raw) {
        return Err(AppError::Unprocessable(shaft_refusal(category)));
    }
    if let Some(host) = shortener_in(raw) {
        return Err(AppError::Unprocessable(shortener_refusal(host)));
    }
    Ok(())
}

/// Apply the copy rules to a body that is about to leave:
///
/// * SHAFT — refused (this function returns the refusal, nothing is sent);
/// * public shortener — refused;
/// * business name — APPENDED when the body does not carry it (AT&T requires the message to
///   identify the sender; appending is the behaviour a person expects, refusing would break every
///   template written before this card);
/// * first-message footer — appended only when this contact has never received a text from this
///   workspace (`has_received_first_sms = false`).
pub fn prepare_body(
    raw: &str,
    business_name: &str,
    first_message: bool,
) -> Result<PreparedBody, AppError> {
    prepare_body_with_ack(raw, business_name, first_message, None)
}

/// [`prepare_body`] with the account's resolved acknowledgement line from the Legal Library
/// (`legal_documents.ack_line`, doc key `sms_voice_terms` first; see
/// `handlers::legal_handler::sms_ack_line`). The first message carries the ACCOUNT's own
/// acknowledgement sentence when one is set, instead of the app-wide default footer; an
/// acknowledgement that does not carry the STOP instruction still gets the compliance STOP footer
/// appended so the carrier rule can never be lost to a legal-text edit.
pub fn prepare_body_with_ack(
    raw: &str,
    business_name: &str,
    first_message: bool,
    ack_line: Option<&str>,
) -> Result<PreparedBody, AppError> {
    screen_copy(raw)?;
    let mut body = raw.trim().to_string();
    let mut business_name_added = false;
    if !has_business_name(&body, business_name) {
        if body.is_empty() {
            body = business_name.to_string();
        } else {
            body = format!(
                "{} — {}",
                body.trim_end_matches(|c: char| c == '.' || c.is_whitespace()),
                business_name
            );
        }
        business_name_added = true;
    }
    let mut footer_added = false;
    let footer = ack_line
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(STOP_FOOTER);
    if first_message && !has_stop_footer(&body) && !body.contains(footer) {
        let mut add = footer.to_string();
        if !add.to_uppercase().contains("STOP") {
            add.push(' ');
            add.push_str(STOP_FOOTER);
        }
        body = format!("{} {}", body, add);
        footer_added = true;
    }
    Ok(PreparedBody {
        body,
        footer_added,
        business_name_added,
    })
}

// ------------------------------------------------------------------------------------------------
// Recording what happened
// ------------------------------------------------------------------------------------------------

/// Insert the `messages` row a send produced. One writer, so an inbound record and a fleet send can
/// never disagree about the columns they fill.
#[allow(clippy::too_many_arguments)]
pub async fn record_message(
    pool: &PgPool,
    tenant_id: Uuid,
    from: &str,
    to: &str,
    body: &str,
    status: &str,
    provider_message_id: Option<&str>,
    source_app: Option<&str>,
    template_key: Option<&str>,
    sequence_id: Option<&str>,
    node_id: Option<&str>,
    footer_added: bool,
    business_name_added: bool,
    hold_until: Option<DateTime<Utc>>,
) -> Result<Uuid, AppError> {
    let id = Uuid::new_v4();
    let now = chrono::Utc::now();
    let mark_sent = matches!(status, "queued" | "sent" | "delivered");
    sqlx::query(
        "INSERT INTO messages (id, call_id, direction, from_number, to_number, body, status,
                               sent_at, delivered_at, provider_message_id, tenant_id, created_at,
                               source_app, template_key, sequence_id, node_id, footer_added,
                               business_name_added, hold_until)
         VALUES ($1,NULL,'outbound',$2,$3,$4,$5,$6,NULL,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)",
    )
    .bind(id)
    .bind(from)
    .bind(to)
    .bind(body)
    .bind(status)
    .bind(if mark_sent { Some(now) } else { None })
    .bind(provider_message_id)
    .bind(tenant_id)
    .bind(now)
    .bind(source_app)
    .bind(template_key)
    .bind(sequence_id)
    .bind(node_id)
    .bind(footer_added)
    .bind(business_name_added)
    .bind(hold_until)
    .execute(pool)
    .await?;
    Ok(id)
}

/// One row in `sms_send_queue` — the held / skipped / canceled record.
#[allow(clippy::too_many_arguments)]
pub async fn enqueue(
    pool: &PgPool,
    tenant_id: Uuid,
    to: &str,
    from: Option<&str>,
    body: &str,
    status: &str,
    reason: Option<&str>,
    release_at: Option<DateTime<Utc>>,
    source_app: Option<&str>,
    template_key: Option<&str>,
    sequence_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<Uuid, AppError> {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO sms_send_queue (tenant_id, to_number, phone_normalized, from_number, body,
                                     source_app, template_key, sequence_id, node_id, status,
                                     hold_reason, release_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12) RETURNING id",
    )
    .bind(tenant_id)
    .bind(to)
    .bind(normalize_phone(to))
    .bind(from)
    .bind(body)
    .bind(source_app)
    .bind(template_key)
    .bind(sequence_id)
    .bind(node_id)
    .bind(status)
    .bind(reason)
    .bind(release_at)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

// ------------------------------------------------------------------------------------------------
// The fleet send gate
// ------------------------------------------------------------------------------------------------

/// Everything a caller must supply to send a text through this app.
#[derive(Debug, Clone)]
pub struct SendRequest {
    pub to_number: String,
    pub body: Option<String>,
    pub template_key: Option<String>,
    pub sequence_id: Option<String>,
    pub node_id: Option<String>,
    pub source_app: Option<String>,
    pub from_number: Option<String>,
    pub contact_id: Option<Uuid>,
}

/// What the caller is told: the message id, the status, and the body that actually left.
#[derive(Debug, serde::Serialize)]
pub struct SendResult {
    pub message_id: Option<Uuid>,
    pub queue_id: Option<Uuid>,
    /// `sent` | `queued` | `held` | `skipped`
    pub status: String,
    pub reason: Option<String>,
    pub body: Option<String>,
    pub from_number: Option<String>,
    pub to_number: String,
    pub footer_added: bool,
    pub business_name_added: bool,
    pub hold_until: Option<DateTime<Utc>>,
    pub provider_message_id: Option<String>,
}

/// The number a text leaves from: the caller's choice when it is one of the workspace's active
/// numbers, else the workspace's oldest active carrier number.
pub async fn sender_number(
    pool: &PgPool,
    tenant_id: Uuid,
    wanted: Option<&str>,
) -> Result<Option<String>, AppError> {
    if let Some(w) = wanted.map(str::trim).filter(|w| !w.is_empty()) {
        let found: Option<String> = sqlx::query_scalar(
            "SELECT number FROM phone_numbers
              WHERE tenant_id = $1 AND is_active = true AND provider IN ('telnyx','twilio')
                AND regexp_replace(number, '[^0-9]', '', 'g')
                    = regexp_replace($2, '[^0-9]', '', 'g')
              LIMIT 1",
        )
        .bind(tenant_id)
        .bind(w)
        .fetch_optional(pool)
        .await?;
        return Ok(found);
    }
    let found: Option<String> = sqlx::query_scalar(
        "SELECT number FROM phone_numbers
          WHERE tenant_id = $1 AND is_active = true AND provider IN ('telnyx','twilio')
          ORDER BY created_at LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?;
    Ok(found)
}

/// Resolve a `template_key` (a row id or an exact name) to its body. A key that names nothing is a
/// 404 naming the key, never a silent empty message.
pub async fn resolve_template(
    pool: &PgPool,
    tenant_id: Uuid,
    key: &str,
) -> Result<String, AppError> {
    let by_id: Option<String> = if let Ok(id) = Uuid::parse_str(key) {
        sqlx::query_scalar("SELECT body FROM message_templates WHERE id = $1 AND tenant_id = $2")
            .bind(id)
            .bind(tenant_id)
            .fetch_optional(pool)
            .await?
    } else {
        None
    };
    if let Some(body) = by_id {
        return Ok(body);
    }
    let by_name: Option<String> = sqlx::query_scalar(
        "SELECT body FROM message_templates WHERE name = $1 AND tenant_id = $2 LIMIT 1",
    )
    .bind(key)
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?;
    by_name.ok_or_else(|| {
        AppError::NotFound(format!(
            "template_key \"{}\" names no message template in this workspace",
            key
        ))
    })
}

/// THE GATE. Every rule from the card, in one place, in the order that avoids doing work that will
/// be refused:
///
/// 1. the body is resolved (body or template);
/// 2. 10DLC — not VERIFIED ⇒ refused with a sentence and a `refused` queue row (never attempted);
/// 3. consent — STOP / no opt-in / no record ⇒ `skipped`, the sequence continues;
/// 4. copy — SHAFT and shorteners ⇒ refused (422 with the sentence);
/// 5. quiet hours — held with a `release_at`, not delivered;
/// 6. send, record the `messages` row, mark `has_received_first_sms`.
pub async fn send_gate(
    pool: &PgPool,
    tenant_id: Uuid,
    req: &SendRequest,
) -> Result<SendResult, AppError> {
    let to = req.to_number.trim().to_string();
    if normalize_phone(&to).len() < 10 {
        return Err(AppError::BadRequest(
            "to_number must be a full phone number (at least 10 digits)".to_string(),
        ));
    }
    let normalized = normalize_phone(&to);

    // 1. the body
    let raw_body = match (&req.body, &req.template_key) {
        (Some(b), _) if !b.trim().is_empty() => b.clone(),
        (_, Some(key)) => resolve_template(pool, tenant_id, key).await?,
        _ => {
            return Err(AppError::BadRequest(
                "body is required (or template_key naming a saved message template)".to_string(),
            ))
        }
    };

    let from = sender_number(pool, tenant_id, req.from_number.as_deref()).await?;
    let business = business_name(pool, tenant_id).await?;

    // 2. the 10DLC gate — before consent, before copy: an unregistered workspace has nothing to
    //    send with, and the answer must be a sentence rather than a simulated delivery.
    let reg = registration(pool, tenant_id).await?;
    if !reg.may_send() {
        let sentence = simulated_refusal(&reg.brand_status);
        enqueue(
            pool,
            tenant_id,
            &to,
            from.as_deref(),
            &raw_body,
            "refused",
            Some("10dlc_not_verified"),
            None,
            req.source_app.as_deref(),
            req.template_key.as_deref(),
            req.sequence_id.as_deref(),
            req.node_id.as_deref(),
        )
        .await?;
        return Err(AppError::Conflict(sentence));
    }

    // 3. consent
    let (verdict, contact) = consent(pool, tenant_id, &normalized, req.contact_id).await?;
    let (reason, first_message) = match verdict {
        Consent::OptedOut => ("opted_out", false),
        Consent::NotOptedIn => ("not_opted_in", false),
        Consent::NoRecord => ("no_opt_in_record", false),
        Consent::OptedIn => {
            let first = contact
                .as_ref()
                .map(|c| !c.has_received_first_sms)
                .unwrap_or(true);
            ("", first)
        }
    };
    if !reason.is_empty() {
        let queue_id = enqueue(
            pool,
            tenant_id,
            &to,
            from.as_deref(),
            &raw_body,
            "skipped",
            Some(reason),
            None,
            req.source_app.as_deref(),
            req.template_key.as_deref(),
            req.sequence_id.as_deref(),
            req.node_id.as_deref(),
        )
        .await?;
        return Ok(SendResult {
            message_id: None,
            queue_id: Some(queue_id),
            status: "skipped".to_string(),
            reason: Some(reason.to_string()),
            body: None,
            from_number: from,
            to_number: to,
            footer_added: false,
            business_name_added: false,
            hold_until: None,
            provider_message_id: None,
        });
    }

    // 4. the copy rules — the account's own acknowledgement line (Legal Library) is the footer on
    //    a first message; the resolver reads the account default live, so editing it in the
    //    console changes the next text with no redeploy.
    let ack = crate::handlers::legal_handler::sms_ack_line(pool, tenant_id).await;
    let prepared = match prepare_body_with_ack(&raw_body, &business, first_message, ack.as_deref())
    {
        Ok(p) => p,
        Err(e) => {
            enqueue(
                pool,
                tenant_id,
                &to,
                from.as_deref(),
                &raw_body,
                "refused",
                Some("copy_filter"),
                None,
                req.source_app.as_deref(),
                req.template_key.as_deref(),
                req.sequence_id.as_deref(),
                req.node_id.as_deref(),
            )
            .await?;
            return Err(e);
        }
    };

    // 5. quiet hours, contact-local
    let contact_tz = contact.as_ref().and_then(|c| c.timezone.as_deref());
    let hold_until = quiet_hours_verdict(pool, tenant_id, contact_tz).await?;
    if let Some(release_at) = hold_until {
        let queue_id = enqueue(
            pool,
            tenant_id,
            &to,
            from.as_deref(),
            &prepared.body,
            "held",
            Some("quiet_hours"),
            Some(release_at),
            req.source_app.as_deref(),
            req.template_key.as_deref(),
            req.sequence_id.as_deref(),
            req.node_id.as_deref(),
        )
        .await?;
        return Ok(SendResult {
            message_id: None,
            queue_id: Some(queue_id),
            status: "held".to_string(),
            reason: Some("quiet_hours".to_string()),
            body: Some(prepared.body),
            from_number: from,
            to_number: to,
            footer_added: prepared.footer_added,
            business_name_added: prepared.business_name_added,
            hold_until: Some(release_at),
            provider_message_id: None,
        });
    }

    // 6. transmit
    deliver_now(
        pool,
        tenant_id,
        req,
        &to,
        &normalized,
        from,
        &prepared,
        None,
    )
    .await
}

/// Transmit one prepared body and record it. Shared by the gate and the queue worker, so a held text
/// and an immediate one produce identical rows.
#[allow(clippy::too_many_arguments)]
async fn deliver_now(
    pool: &PgPool,
    tenant_id: Uuid,
    req: &SendRequest,
    to: &str,
    normalized: &str,
    from: Option<String>,
    prepared: &PreparedBody,
    queue_id: Option<Uuid>,
) -> Result<SendResult, AppError> {
    let from = match from {
        Some(f) => f,
        None => {
            // Nothing to send from: name the missing configuration, write no attempt.
            return Err(AppError::ServiceUnavailable(
                "Text delivery is not configured: this workspace holds no active Telnyx or Twilio \
                 number, so there is nothing to send from."
                    .to_string(),
            ));
        }
    };
    let route = crate::handlers::telephony::resolve_sms(pool, tenant_id, &from)
        .await?
        .ok_or_else(|| {
            AppError::ServiceUnavailable(
                "Text delivery is not configured: an administrator must save a Telnyx API key (with \
                 its messaging profile id) or a Twilio Account SID and Auth Token in Admin → Ops \
                 before messages can be sent."
                    .to_string(),
            )
        })?;
    let outcome: ProviderOutcome = crate::handlers::message_handler::deliver_with_route(
        pool,
        tenant_id,
        &route,
        &from,
        to,
        &prepared.body,
        // Queue mail is ordinary mail, not a carrier keyword confirmation: billable.
        false,
    )
    .await?;

    let message_id = record_message(
        pool,
        tenant_id,
        &from,
        to,
        &prepared.body,
        outcome.status,
        outcome.provider_message_id.as_deref(),
        req.source_app.as_deref(),
        req.template_key.as_deref(),
        req.sequence_id.as_deref(),
        req.node_id.as_deref(),
        prepared.footer_added,
        prepared.business_name_added,
        None,
    )
    .await?;

    // MESSAGE CAP (kanban t_21811405): a text MissedCall Respondr itself sent counts toward this
    // person's CoreSwift message cap, so the next automated text to them is held there. Reported
    // best-effort AFTER the send (spawned, 5 s cap, failures logged, never blocks the send).
    // Another app's text through this gateway (`source_app` "coreswift", a sibling) already counts
    // where it was written and is NOT reported here.
    if matches!(outcome.status, "sent" | "queued" | "delivered")
        && crate::message_cap_report::gateway_text_counts(
            req.source_app.as_deref(),
            req.template_key.as_deref(),
        )
    {
        crate::message_cap_report::spawn_report(
            pool.clone(),
            tenant_id,
            normalized.to_string(),
            Some(chrono::Utc::now()),
            serde_json::json!({
                "via": "sms_gateway",
                "message_id": message_id,
                "source_app": req.source_app,
                "template_key": req.template_key,
                "sequence_id": req.sequence_id,
                "node_id": req.node_id,
            }),
        );
    }

    // The first message has now been sent: every later text to this person drops the footer.
    if prepared.footer_added {
        let _ = sqlx::query(
            "UPDATE contacts SET has_received_first_sms = true, updated_at = now()
              WHERE tenant_id = $1
                AND length(regexp_replace(phone, '[^0-9]', '', 'g')) >= 10
                AND right(regexp_replace(phone, '[^0-9]', '', 'g'), 10) = $2",
        )
        .bind(tenant_id)
        .bind(normalized)
        .execute(pool)
        .await;
    }

    if let Some(qid) = queue_id {
        let _ = sqlx::query(
            "UPDATE sms_send_queue SET status = CASE WHEN $2 = 'failed' THEN 'failed' ELSE 'sent' END,
                    message_id = $3, updated_at = now(), last_error = $4
              WHERE id = $1",
        )
        .bind(qid)
        .bind(outcome.status)
        .bind(message_id)
        .bind(outcome.detail.as_deref())
        .execute(pool)
        .await;
    }

    Ok(SendResult {
        message_id: Some(message_id),
        queue_id,
        status: outcome.status.to_string(),
        reason: outcome.detail.clone(),
        body: Some(prepared.body.clone()),
        from_number: Some(from),
        to_number: to.to_string(),
        footer_added: prepared.footer_added,
        business_name_added: prepared.business_name_added,
        hold_until: None,
        provider_message_id: outcome.provider_message_id,
    })
}

// ------------------------------------------------------------------------------------------------
// The queue worker — releases quiet-hours holds
// ------------------------------------------------------------------------------------------------

/// Drain `sms_send_queue` every 30 s: every HELD row whose `release_at` has passed is re-checked (the
/// person may have replied STOP in the meantime — that is the point of holding in a table) and sent.
pub fn spawn_queue_worker(pool: PgPool) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(30));
        loop {
            tick.tick().await;
            let released = crate::db::service_scope(release_due(&pool)).await;
            if let Ok(n) = released {
                if n > 0 {
                    tracing::info!("sms queue: released {} held text(s)", n);
                }
            }
        }
    });
}

/// One tick: claim due rows `FOR UPDATE SKIP LOCKED`, re-check consent, send. Public so the proof
/// script can drive it once instead of waiting for the clock.
#[allow(clippy::type_complexity)]
pub async fn release_due(pool: &PgPool) -> Result<usize, sqlx::Error> {
    // THE USE GATE (Duet 01MAY9WHXG): while sending is switched off a held text stays held — it is
    // not attempted, not failed and not retried every 30 seconds.
    if !crate::use_gate::enabled() {
        return Ok(0);
    }
    let due: Vec<(
        Uuid,
        Uuid,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT id, tenant_id, to_number, body, from_number, template_key, sequence_id, node_id
               FROM sms_send_queue
              WHERE status = 'held' AND release_at IS NOT NULL AND release_at <= now()
              ORDER BY release_at
              LIMIT 20
              FOR UPDATE SKIP LOCKED",
    )
    .fetch_all(pool)
    .await?;

    let mut sent = 0usize;
    for (id, tenant_id, to, body, _from, _template, _sequence, _node) in due {
        let normalized = normalize_phone(&to);
        // A STOP that arrived while the text was parked wins: the row is canceled, not delivered.
        let (verdict, _contact) = match consent(pool, tenant_id, &normalized, None).await {
            Ok(v) => v,
            Err(_) => continue,
        };
        if verdict != Consent::OptedIn {
            sqlx::query(
                "UPDATE sms_send_queue SET status = 'canceled', hold_reason = $2, updated_at = now()
                  WHERE id = $1",
            )
            .bind(id)
            .bind(match verdict {
                Consent::OptedOut => "opted_out",
                Consent::NotOptedIn => "not_opted_in",
                _ => "no_opt_in_record",
            })
            .execute(pool)
            .await?;
            continue;
        }
        let from = match sender_number(pool, tenant_id, None).await {
            Ok(Some(f)) => f,
            _ => continue,
        };
        let business = business_name(pool, tenant_id).await.unwrap_or_default();
        let req = SendRequest {
            to_number: to.clone(),
            body: Some(body.clone()),
            template_key: None,
            sequence_id: None,
            node_id: None,
            source_app: Some("missedcallrespondr".to_string()),
            from_number: Some(from.clone()),
            contact_id: None,
        };
        let prepared = match prepare_body(&body, &business, false) {
            Ok(p) => p,
            Err(_) => continue,
        };
        if deliver_now(
            pool,
            tenant_id,
            &req,
            &to,
            &normalized,
            Some(from),
            &prepared,
            Some(id),
        )
        .await
        .is_ok()
        {
            sent += 1;
        }
    }
    Ok(sent)
}

// ------------------------------------------------------------------------------------------------
// Inbound keywords
// ------------------------------------------------------------------------------------------------

/// What an inbound text did, returned to the receiver so the log line and the provider's ack agree.
#[derive(Debug, Clone, serde::Serialize)]
pub struct InboundOutcome {
    /// `opt_out` | `opt_in` | `help` | `inbox` | `unknown_number`
    pub action: String,
    pub keyword: Option<String>,
    pub tenant_id: Option<Uuid>,
    pub canceled_queue_rows: u64,
    pub confirmation_sent: bool,
    /// The carrier's own refusal text when the confirmation did not go out (NULL when it did, or
    /// when the keyword arm answers with nothing). Quoted by the operator console and the log line.
    pub confirmation_error: Option<String>,
    pub reply: Option<String>,
}

impl InboundOutcome {
    fn ignored() -> Self {
        Self {
            action: "unknown_number".to_string(),
            keyword: None,
            tenant_id: None,
            canceled_queue_rows: 0,
            confirmation_sent: false,
            confirmation_error: None,
            reply: None,
        }
    }
}

/// The workspace that owns the number the text arrived at.
pub async fn tenant_for_number(pool: &PgPool, to_number: &str) -> Result<Option<Uuid>, AppError> {
    let normalized = normalize_phone(to_number);
    let found: Option<Uuid> = sqlx::query_scalar(
        "SELECT tenant_id FROM phone_numbers
          WHERE is_active = true
            AND length(regexp_replace(number, '[^0-9]', '', 'g')) >= 10
            AND right(regexp_replace(number, '[^0-9]', '', 'g'), 10) = $1
          LIMIT 1",
    )
    .bind(&normalized)
    .fetch_optional(pool)
    .await?;
    Ok(found)
}

/// The confirmation bodies. Kept here so the audit row and the reply can never drift.
pub fn stop_confirmation(business: &str) -> String {
    format!(
        "{}: you are unsubscribed and will receive no more texts. Reply START to receive them again.",
        if business.is_empty() { "Opt-out" } else { business }
    )
}

pub fn start_confirmation(business: &str) -> String {
    format!(
        "{}: you are subscribed again and will receive texts. Reply STOP to opt out.",
        if business.is_empty() {
            "Opt-in"
        } else {
            business
        }
    )
}

pub fn help_reply(business: &str) -> String {
    let who = if business.is_empty() {
        "this business".to_string()
    } else {
        business.to_string()
    };
    format!(
        "{}: help — reply STOP to opt out of texts, START to opt back in, or call the business for \
         assistance. Message frequency varies; message and data rates may apply.",
        who
    )
}

/// Handle one inbound text. Runs AFTER the provider's own signature has been verified by the
/// receiver, so nothing here authenticates.
///
/// * STOP family → suppression row, `contacts`/`leads` opt-in false, every parked row for that
///   number canceled, ONE confirmation, audit row.
/// * START family → suppression cleared, opt-in recorded (`keyword`), one confirmation.
/// * HELP → one help reply (never treated as consent).
/// * anything else → recorded as an inbound `messages` row (the human inbox) and nothing else.
pub async fn handle_inbound(
    pool: &PgPool,
    to_number: &str,
    from_number: &str,
    text: &str,
    provider: &str,
    provider_message_id: Option<&str>,
) -> Result<InboundOutcome, AppError> {
    let tenant_id = match tenant_for_number(pool, to_number).await? {
        Some(t) => t,
        None => {
            tracing::warn!(
                to = %to_number,
                "inbound text arrived at a number no active workspace holds; nothing applied"
            );
            return Ok(InboundOutcome::ignored());
        }
    };
    let normalized = normalize_phone(from_number);
    let keyword = classify(text);
    let business = business_name(pool, tenant_id).await.unwrap_or_default();

    match keyword {
        Some(Keyword::Stop) => {
            let already: bool = sqlx::query_scalar(
                "SELECT COALESCE((SELECT opted_out FROM sms_suppression
                                   WHERE tenant_id = $1 AND phone_normalized = $2), false)",
            )
            .bind(tenant_id)
            .bind(&normalized)
            .fetch_one(pool)
            .await?;

            sqlx::query(
                "INSERT INTO sms_suppression (tenant_id, phone_normalized, opted_out, reason,
                                              first_opt_out_at, last_event_at)
                 VALUES ($1,$2,true,'stop_keyword',now(),now())
                 ON CONFLICT (tenant_id, phone_normalized) DO UPDATE
                    SET opted_out = true,
                        reason = 'stop_keyword',
                        first_opt_out_at = CASE WHEN sms_suppression.opted_out
                                                THEN sms_suppression.first_opt_out_at ELSE now() END,
                        last_event_at = now()",
            )
            .bind(tenant_id)
            .bind(&normalized)
            .execute(pool)
            .await?;

            // The opt-in record on every person row for this number: the flip is the proof.
            // Statement text is literal per table — never `format!`-concatenated SQL.
            const STOP_CONTACTS: &str = "UPDATE contacts SET sms_opt_in = false, updated_at = now()
                      WHERE tenant_id = $1
                        AND length(regexp_replace(phone, '[^0-9]', '', 'g')) >= 10
                        AND right(regexp_replace(phone, '[^0-9]', '', 'g'), 10) = $2";
            const STOP_LEADS: &str = "UPDATE leads SET sms_opt_in = false, updated_at = now()
                      WHERE tenant_id = $1
                        AND length(regexp_replace(phone, '[^0-9]', '', 'g')) >= 10
                        AND right(regexp_replace(phone, '[^0-9]', '', 'g'), 10) = $2";
            for statement in [STOP_CONTACTS, STOP_LEADS] {
                sqlx::query(statement)
                    .bind(tenant_id)
                    .bind(&normalized)
                    .execute(pool)
                    .await?;
            }

            // Halt the sequence: every parked step for this number is canceled, not just skipped.
            let canceled = sqlx::query(
                "UPDATE sms_send_queue SET status = 'canceled', hold_reason = 'stop_keyword',
                        updated_at = now()
                  WHERE tenant_id = $1 AND phone_normalized = $2 AND status = 'held'",
            )
            .bind(tenant_id)
            .bind(&normalized)
            .execute(pool)
            .await?
            .rows_affected();

            let body = stop_confirmation(&business);
            let reply = send_reply(pool, tenant_id, to_number, from_number, &body).await;

            let action = if already { "duplicate_stop" } else { "opt_out" };
            record_keyword(
                pool,
                tenant_id,
                &normalized,
                from_number,
                to_number,
                Some("stop"),
                action,
                provider,
                provider_message_id,
                Some(&reply),
                None,
            )
            .await?;

            Ok(InboundOutcome {
                action: action.to_string(),
                keyword: Some("stop".to_string()),
                tenant_id: Some(tenant_id),
                canceled_queue_rows: canceled,
                confirmation_sent: reply.sent,
                confirmation_error: reply.error.clone(),
                reply: Some(reply.body),
            })
        }
        Some(Keyword::Start) => {
            sqlx::query(
                "INSERT INTO sms_suppression (tenant_id, phone_normalized, opted_out, reason,
                                              first_opt_out_at, last_event_at)
                 VALUES ($1,$2,false,'start_keyword',now(),now())
                 ON CONFLICT (tenant_id, phone_normalized) DO UPDATE
                    SET opted_out = false, reason = 'start_keyword', last_event_at = now()",
            )
            .bind(tenant_id)
            .bind(&normalized)
            .execute(pool)
            .await?;
            const START_CONTACTS: &str =
                "UPDATE contacts SET sms_opt_in = true, sms_opt_in_at = now(),
                            sms_opt_in_source = 'keyword', updated_at = now()
                      WHERE tenant_id = $1
                        AND length(regexp_replace(phone, '[^0-9]', '', 'g')) >= 10
                        AND right(regexp_replace(phone, '[^0-9]', '', 'g'), 10) = $2";
            const START_LEADS: &str = "UPDATE leads SET sms_opt_in = true, sms_opt_in_at = now(),
                            sms_opt_in_source = 'keyword', updated_at = now()
                      WHERE tenant_id = $1
                        AND length(regexp_replace(phone, '[^0-9]', '', 'g')) >= 10
                        AND right(regexp_replace(phone, '[^0-9]', '', 'g'), 10) = $2";
            for statement in [START_CONTACTS, START_LEADS] {
                sqlx::query(statement)
                    .bind(tenant_id)
                    .bind(&normalized)
                    .execute(pool)
                    .await?;
            }
            let body = start_confirmation(&business);
            let reply = send_reply(pool, tenant_id, to_number, from_number, &body).await;
            record_keyword(
                pool,
                tenant_id,
                &normalized,
                from_number,
                to_number,
                Some("start"),
                "opt_in",
                provider,
                provider_message_id,
                Some(&reply),
                None,
            )
            .await?;
            Ok(InboundOutcome {
                action: "opt_in".to_string(),
                keyword: Some("start".to_string()),
                tenant_id: Some(tenant_id),
                canceled_queue_rows: 0,
                confirmation_sent: reply.sent,
                confirmation_error: reply.error.clone(),
                reply: Some(reply.body),
            })
        }
        Some(Keyword::Help) => {
            let body = help_reply(&business);
            let reply = send_reply(pool, tenant_id, to_number, from_number, &body).await;
            record_keyword(
                pool,
                tenant_id,
                &normalized,
                from_number,
                to_number,
                Some("help"),
                "help",
                provider,
                provider_message_id,
                Some(&reply),
                None,
            )
            .await?;
            Ok(InboundOutcome {
                action: "help".to_string(),
                keyword: Some("help".to_string()),
                tenant_id: Some(tenant_id),
                canceled_queue_rows: 0,
                confirmation_sent: reply.sent,
                confirmation_error: reply.error.clone(),
                reply: Some(reply.body),
            })
        }
        None => {
            // The human inbox: an ordinary reply from a person, recorded as inbound so it shows in
            // the Messages log and in the conversation view.
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO messages (id, call_id, direction, from_number, to_number, body, status,
                                       sent_at, delivered_at, provider_message_id, tenant_id,
                                       created_at, source_app)
                 VALUES ($1,NULL,'inbound',$2,$3,$4,'logged',NULL,NULL,$5,$6,now(),$7)",
            )
            .bind(id)
            .bind(from_number)
            .bind(to_number)
            .bind(text)
            .bind(provider_message_id)
            .bind(tenant_id)
            .bind(provider)
            .execute(pool)
            .await?;
            record_keyword(
                pool,
                tenant_id,
                &normalized,
                from_number,
                to_number,
                None,
                "inbox",
                provider,
                provider_message_id,
                None,
                None,
            )
            .await?;

            // The booking conversation (kanban t_1c2d2314). A workspace that has connected a
            // CoreSwift calendar answers with REAL times instead of telling the person to open a
            // link; a workspace without one stays in link-only mode. A failure here must never cost
            // the inbound row above, so it is logged and the message stays ordinary inbox mail.
            match crate::booking::handle_turn(pool, tenant_id, from_number, &normalized, text).await
            {
                Ok(Some(turn)) => {
                    if let Some(body) = turn.reply.as_deref() {
                        let reply = send_reply_with(
                            pool,
                            tenant_id,
                            to_number,
                            from_number,
                            body,
                            "booking",
                            "booking_conversation",
                        )
                        .await;
                        return Ok(InboundOutcome {
                            action: turn.action.to_string(),
                            keyword: None,
                            tenant_id: Some(tenant_id),
                            canceled_queue_rows: 0,
                            confirmation_sent: reply.sent,
                            confirmation_error: reply.error.clone(),
                            reply: Some(reply.body),
                        });
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(
                    from = %from_number,
                    error = %e,
                    "booking conversation turn failed; the inbound row is kept"
                ),
            }

            Ok(InboundOutcome {
                action: "inbox".to_string(),
                keyword: None,
                tenant_id: Some(tenant_id),
                canceled_queue_rows: 0,
                confirmation_sent: false,
                confirmation_error: None,
                reply: None,
            })
        }
    }
}

/// Send a carrier confirmation. Deliberately bypasses the 10DLC gate, the quiet window and the
/// one-per-contact footer rule: a STOP must be honoured within seconds (Verizon) and the reply is a
/// direct answer to a message the person just sent — the carrier's own customer-care exemption.
///
/// Returns the audited outcome, not a bare bool: the sentence, whether the carrier took it, and the
/// carrier's own refusal text. `sms_keyword_event` stores all three (migration 000085), so an
/// operator can quote what a person who texted STOP was answered — and can tell "the carrier
/// refused" apart from "we never tried".
pub struct ReplyOutcome {
    pub body: String,
    pub sent: bool,
    pub error: Option<String>,
    pub provider_message_id: Option<String>,
}

async fn send_reply(
    pool: &PgPool,
    tenant_id: Uuid,
    from: &str,
    to: &str,
    body: &str,
) -> ReplyOutcome {
    send_reply_with(
        pool,
        tenant_id,
        from,
        to,
        body,
        "compliance",
        "keyword_confirmation",
    )
    .await
}

/// The same send path, with the audit labels the caller wants. The booking conversation uses it so
/// its replies are distinguishable from carrier confirmations in the Messages log.
pub(crate) async fn send_reply_with(
    pool: &PgPool,
    tenant_id: Uuid,
    from: &str,
    to: &str,
    body: &str,
    source_app: &str,
    template_key: &str,
) -> ReplyOutcome {
    let refused = |error: String| ReplyOutcome {
        body: body.to_string(),
        sent: false,
        error: Some(error),
        provider_message_id: None,
    };
    let route = match crate::handlers::telephony::resolve_sms(pool, tenant_id, from).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            tracing::warn!(
                "keyword confirmation for {} not sent: no carrier credential",
                to
            );
            return refused("no carrier credential is configured for this workspace".to_string());
        }
        Err(e) => {
            tracing::warn!("keyword confirmation for {} not sent: {}", to, e);
            return refused(format!("carrier route unavailable: {e}"));
        }
    };
    let outcome = match crate::handlers::message_handler::deliver_with_route(
        // compliance_reply = true: a carrier keyword confirmation is never billed (text_is_billable).
        pool, tenant_id, &route, from, to, body, true,
    )
    .await
    {
        Ok(o) => o,
        Err(e) => return refused(format!("{e}")),
    };
    let ok = matches!(outcome.status, "queued" | "sent" | "delivered");
    let _ = record_message(
        pool,
        tenant_id,
        from,
        to,
        body,
        outcome.status,
        outcome.provider_message_id.as_deref(),
        Some(source_app),
        Some(template_key),
        None,
        None,
        false,
        false,
        None,
    )
    .await;
    ReplyOutcome {
        body: body.to_string(),
        sent: ok,
        error: if ok { None } else { outcome.detail.clone() },
        provider_message_id: outcome.provider_message_id.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
async fn record_keyword(
    pool: &PgPool,
    tenant_id: Uuid,
    normalized: &str,
    from: &str,
    to: &str,
    keyword: Option<&str>,
    action: &str,
    provider: &str,
    provider_message_id: Option<&str>,
    reply: Option<&ReplyOutcome>,
    note: Option<&str>,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO sms_keyword_event (tenant_id, phone_normalized, from_number, to_number,
                                        keyword, action, provider, provider_message_id,
                                        confirmation_sent, note,
                                        reply_body, reply_sent, reply_error,
                                        reply_provider_message_id)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
    )
    .bind(tenant_id)
    .bind(normalized)
    .bind(from)
    .bind(to)
    .bind(keyword)
    .bind(action)
    .bind(provider)
    .bind(provider_message_id)
    .bind(reply.map(|r| r.sent).unwrap_or(false))
    .bind(note)
    .bind(reply.map(|r| r.body.as_str()))
    .bind(reply.map(|r| r.sent))
    .bind(reply.and_then(|r| r.error.as_deref()))
    .bind(reply.and_then(|r| r.provider_message_id.as_deref()))
    .execute(pool)
    .await?;
    Ok(())
}

// ------------------------------------------------------------------------------------------------
// 10DLC registration validation (the CEO checklist, enforced before submit)
// ------------------------------------------------------------------------------------------------

/// A validated registration submission. Every rule from the checklist is a field here, so the handler
/// only has to persist what this function approved.
#[derive(Debug, Clone)]
pub struct RegistrationInput {
    pub legal_business_name: String,
    pub business_address: String,
    pub ein: String,
    pub website: String,
    pub privacy_policy_url: String,
    pub privacy_policy_has_sentence: bool,
    pub opt_in_proof_url: String,
    pub sample_messages: Vec<String>,
    pub provider: String,
}

/// Validate a submission and return the sentence that blocks it, if any. All checks run so the
/// operator sees every problem at once rather than one per round trip.
pub fn validate_registration(input: &RegistrationInput, business_name: &str) -> Vec<String> {
    let mut problems = Vec::new();

    if input.legal_business_name.trim().len() < 2 {
        problems.push(
            "legal_business_name is required and must match your IRS CP575 / W-9 character for \
             character (LLC vs Inc is a rejection)."
                .to_string(),
        );
    } else if !input
        .legal_business_name
        .trim()
        .eq_ignore_ascii_case(business_name.trim())
    {
        problems.push(format!(
            "legal_business_name \"{}\" does not match the workspace name \"{}\". The carrier \
             compares them character for character; correct whichever is wrong before submitting.",
            input.legal_business_name.trim(),
            business_name.trim()
        ));
    }
    if input.business_address.trim().len() < 8 {
        problems.push(
            "business_address is required: a full street address, city, state and postal code."
                .to_string(),
        );
    }
    let ein_digits: String = input.ein.chars().filter(|c| c.is_ascii_digit()).collect();
    if ein_digits.len() != 9 {
        problems.push(
            "ein must be the 9-digit employer identification number (hyphen optional).".to_string(),
        );
    }

    match url::Url::parse(input.website.trim()) {
        Ok(u) => {
            let host = u.host_str().unwrap_or("").to_lowercase();
            if host.is_empty() || !(host.contains('.') && host.len() >= 4) {
                problems.push(
                    "website must be a real domain, not a bare word or an IP address.".to_string(),
                );
            } else if NON_WEBSITE_HOSTS.iter().any(|h| host.ends_with(h)) {
                problems.push(format!(
                    "website \"{}\" is a social/aggregator host. Carriers require the business's own \
                     domain.",
                    host
                ));
            } else if u.scheme() != "http" && u.scheme() != "https" {
                problems.push("website must start with http:// or https://.".to_string());
            }
        }
        Err(_) => problems
            .push("website must be a full URL, for example https://yourbusiness.com.".to_string()),
    }

    match url::Url::parse(input.privacy_policy_url.trim()) {
        Ok(u) if u.scheme() == "http" || u.scheme() == "https" => {
            if !input.privacy_policy_has_sentence {
                problems.push(format!(
                    "The privacy policy at {} does not contain the required sentence, verbatim: \
                     \"{}\" — paste it in and check again.",
                    input.privacy_policy_url.trim(),
                    PRIVACY_SENTENCE
                ));
            }
        }
        _ => problems
            .push("privacy_policy_url must be a full http(s) URL to the policy page.".to_string()),
    }

    match url::Url::parse(input.opt_in_proof_url.trim()) {
        Ok(u) if u.scheme() == "http" || u.scheme() == "https" => {}
        _ => problems.push(
            "opt_in_proof_url must be the full URL of the page where consent is collected (with the \
             unchecked consent box described)."
                .to_string(),
        ),
    }

    if input.sample_messages.len() < 2 || input.sample_messages.len() > 3 {
        problems.push(
            "sample_messages must carry 2 or 3 examples of the messages this workspace sends."
                .to_string(),
        );
    }
    for (i, sample) in input.sample_messages.iter().enumerate() {
        if !has_business_name(sample, business_name)
            && !has_business_name(sample, &input.legal_business_name)
        {
            problems.push(format!(
                "sample_messages[{}] does not name the business (AT&T requires every body to \
                 identify the sender).",
                i
            ));
        }
        if !has_stop_footer(sample) {
            problems.push(format!(
                "sample_messages[{}] does not carry \"{}\".",
                i, STOP_FOOTER
            ));
        }
        if let Some(host) = shortener_in(sample) {
            problems.push(format!(
                "sample_messages[{}] uses the public shortener {} — carriers refuse it.",
                i, host
            ));
        }
        if let Some(category) = shaft_violation(sample) {
            problems.push(format!(
                "sample_messages[{}] reads as {} content, which carriers will reject.",
                i, category
            ));
        }
    }

    let provider = input.provider.trim().to_lowercase();
    if !matches!(provider.as_str(), "telnyx" | "twilio") {
        problems.push(
            "provider must be \"telnyx\" or \"twilio\" (the BYOK account you register with)."
                .to_string(),
        );
    }

    problems
}

// ------------------------------------------------------------------------------------------------
// Tests — the pure rules, so a regression is caught in 2 s rather than at a carrier
// ------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phone_normalization_makes_three_spellings_one_identity() {
        assert_eq!(normalize_phone("+1 (813) 555-0101"), "8135550101");
        assert_eq!(normalize_phone("18135550101"), "8135550101");
        assert_eq!(normalize_phone("813.555.0101"), "8135550101");
        assert_eq!(normalize_phone("5550101"), "5550101");
    }

    #[test]
    fn keywords_match_only_a_whole_message() {
        assert_eq!(classify("STOP"), Some(Keyword::Stop));
        assert_eq!(classify("  stop. "), Some(Keyword::Stop));
        assert_eq!(classify("stop all"), Some(Keyword::Stop));
        assert_eq!(classify("unsubscribe"), Some(Keyword::Stop));
        assert_eq!(classify("CANCEL"), Some(Keyword::Stop));
        assert_eq!(classify("quit"), Some(Keyword::Stop));
        assert_eq!(classify("start"), Some(Keyword::Start));
        assert_eq!(classify("UNSTOP"), Some(Keyword::Start));
        assert_eq!(classify("help"), Some(Keyword::Help));
        // A sentence that merely contains a keyword is NOT an opt-out.
        assert_eq!(classify("please stop by the shop tomorrow"), None);
        assert_eq!(classify("stopping in later"), None);
        assert_eq!(classify("do you have this in blue?"), None);
    }

    #[test]
    fn shaft_catches_the_six_categories_and_not_ordinary_words() {
        assert_eq!(
            shaft_violation("Happy hour cocktails tonight"),
            Some("alcohol")
        );
        assert_eq!(shaft_violation("New vape flavours in stock"), Some("vape"));
        assert_eq!(shaft_violation("Gun safe sale this week"), Some("firearms"));
        assert_eq!(shaft_violation("Cigars and tobacco"), Some("tobacco"));
        assert_eq!(shaft_violation("We have only begun to grow"), None);
        assert_eq!(
            shaft_violation("Sorry to bother you — your quote is ready"),
            None
        );
    }

    #[test]
    fn shorteners_are_found_by_host() {
        assert_eq!(shortener_in("see https://bit.ly/abc"), Some("bit.ly"));
        assert_eq!(shortener_in("tinyurl.com/x"), Some("tinyurl.com"));
        assert_eq!(shortener_in("https://yourbusiness.com/offer"), None);
    }

    #[test]
    fn quiet_window_is_inclusive_start_exclusive_end_and_wraps_midnight() {
        // start/end are the SENDING window (default 9→20 = 9am-8pm local); the answer is true when
        // the hour falls OUTSIDE it, i.e. the text must be held.
        assert!(in_quiet_hours(8, 9, 20));
        assert!(!in_quiet_hours(9, 9, 20));
        assert!(!in_quiet_hours(19, 9, 20));
        assert!(in_quiet_hours(20, 9, 20));
        // A window that wraps midnight (22→6 = 10pm-6am allowed): 23 is inside, midday is outside.
        assert!(!in_quiet_hours(23, 22, 6));
        assert!(in_quiet_hours(12, 22, 6));
        assert!(!in_quiet_hours(3, 0, 0));
    }

    #[test]
    fn a_sender_body_may_name_the_brand_without_the_legal_suffix() {
        // The registered legal name carries "LLC"; the text a person reads carries the brand.
        assert!(has_business_name(
            "Acme Plumbing: your appointment is tomorrow at 9am.",
            "Acme Plumbing LLC"
        ));
        // The full legal name in the body still counts, and an unnamed body is still refused.
        assert!(has_business_name(
            "Acme Plumbing LLC: hi",
            "Acme Plumbing LLC"
        ));
        assert!(!has_business_name(
            "Your appointment is tomorrow",
            "Acme Plumbing LLC"
        ));
        // A suffix strip that would leave almost nothing is never a match.
        assert!(!has_business_name("Appointment at 9am", "The LLC"));
    }

    #[test]
    fn first_message_gets_the_footer_exactly_once() {
        let p = prepare_body("Sorry we missed you — call us back", "Acme Plumbing", true).unwrap();
        assert!(p.footer_added);
        assert!(p.body.ends_with(STOP_FOOTER));
        // Business name appended (AT&T), footer only on the first message.
        assert!(p.business_name_added);
        assert!(has_business_name(&p.body, "Acme Plumbing"));

        let p2 = prepare_body("Sorry we missed you", "Acme Plumbing", false).unwrap();
        assert!(!p2.footer_added);
        assert!(!p2.body.contains(STOP_FOOTER));

        // A body that already carries both is left byte-identical.
        let p3 = prepare_body(
            "Acme Plumbing: get 10% off. Reply STOP to opt out",
            "Acme Plumbing",
            true,
        )
        .unwrap();
        assert!(!p3.footer_added);
        assert!(!p3.business_name_added);
        assert_eq!(p3.body, "Acme Plumbing: get 10% off. Reply STOP to opt out");
    }

    #[test]
    fn copy_rules_refuse_with_a_sentence() {
        let err = prepare_body("Come try our beer flight", "Acme", false).unwrap_err();
        assert!(err.to_string().contains("SHAFT"));
        assert!(err.to_string().contains("alcohol"));

        let err = prepare_body("Deal: https://bit.ly/x", "Acme", false).unwrap_err();
        assert!(err.to_string().contains("shortener"));
    }

    #[test]
    fn timezone_cleaner_refuses_junk() {
        assert_eq!(clean_timezone(Some("America/Chicago")), "America/Chicago");
        assert_eq!(clean_timezone(Some("' OR 1=1 --")), DEFAULT_TIMEZONE);
        assert_eq!(clean_timezone(None), DEFAULT_TIMEZONE);
    }

    #[test]
    fn registration_validation_names_every_problem() {
        let input = RegistrationInput {
            legal_business_name: "Acme Plumbing LLC".to_string(),
            business_address: "1 Main St, Miami, FL 33101".to_string(),
            ein: "12-3456789".to_string(),
            website: "https://www.facebook.com/acme".to_string(),
            privacy_policy_url: "https://acme.com/privacy".to_string(),
            privacy_policy_has_sentence: false,
            opt_in_proof_url: "https://acme.com/quote".to_string(),
            sample_messages: vec!["Come try our beer".to_string()],
            provider: "telnyx".to_string(),
        };
        let problems = validate_registration(&input, "Acme Plumbing LLC");
        assert!(problems.iter().any(|p| p.contains("social/aggregator")));
        assert!(problems.iter().any(|p| p.contains("verbatim")));
        assert!(problems.iter().any(|p| p.contains("2 or 3 examples")));
    }

    #[test]
    fn registration_validation_accepts_a_clean_submission() {
        let input = RegistrationInput {
            legal_business_name: "Acme Plumbing LLC".to_string(),
            business_address: "1 Main St, Miami, FL 33101".to_string(),
            ein: "12-3456789".to_string(),
            website: "https://acmeplumbing.com".to_string(),
            privacy_policy_url: "https://acmeplumbing.com/privacy".to_string(),
            privacy_policy_has_sentence: true,
            opt_in_proof_url: "https://acmeplumbing.com/book".to_string(),
            sample_messages: vec![
                "Acme Plumbing: your appointment is tomorrow at 9am. Reply STOP to opt out.".to_string(),
                "Acme Plumbing: we missed your call — reply here and we will call back. Reply STOP to opt out."
                    .to_string(),
            ],
            provider: "telnyx".to_string(),
        };
        assert_eq!(
            validate_registration(&input, "Acme Plumbing LLC"),
            Vec::<String>::new()
        );
    }
}
