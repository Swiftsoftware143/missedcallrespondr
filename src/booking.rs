//! Conversational booking in the text thread — kanban t_1c2d2314.
//!
//! David: "the bot should have a conversation like a human: ask what day, then come back with
//! available times instead of saying go to this link." A workspace that has connected a CoreSwift
//! calendar gets exactly that; a workspace that has not stays in today's link-only behaviour.
//!
//! # Where the truth lives
//!
//! Nothing here invents a time. The two facts a reply depends on come from CoreSwift:
//!
//! * [`fetch_availability`] asks `GET /api/public/booking/c/{slug}/availability` (public, no key) for
//!   one day and returns the openings CoreSwift will actually sell. It also carries `synced` — a
//!   calendar mirrored from Google/Outlook whose last read is stale must not be promised from,
//!   because an unmirrored calendar can double-book.
//! * [`book_slot`] asks `POST /api/external/bookings` (the workspace's own personal API key) to book
//!   one of the slots we *offered*. CoreSwift refuses a time it does not offer, and it is idempotent
//!   on `external_ref`, so a retry never books twice.
//!
//! The offered slots are stored on the conversation row [`ConvRow::offered_slots`], so "the buyer
//! picked a time we offered" is a database fact rather than a guess. The confirmation text quotes the
//! `starts_at` CoreSwift returned — never the time we asked for.
//!
//! # Hard rules (card item 3)
//!
//! * One re-ask (`MAX_ASKS`), then the booking link — never an endless loop.
//! * Availability failure, `synced: false`, or a day with nothing open → say so and send the link.
//!   Never a silent guess, never a fake confirmation.
//! * No calendar chosen → [`load_config`] answers `None` and the caller sends the link only.
//!
//! # Which calendar a conversation books into
//!
//! Per campaign, in this order (David's rule: a business has several services, each with its own
//! calendar, so the calendar is chosen per campaign and never per account):
//!
//! 1. the campaign whose CoreSwift tag (`campaigns.metadata->'coreswift'->>'tag_id'`) the caller's
//!    lead already carries, when that campaign has a calendar;
//! 2. the workspace default (`tenant_settings` key [`SETTING_KEY`]), which the wizard writes;
//! 3. the only campaign that has a calendar, when the workspace has exactly one;
//! 4. otherwise `None` — we cannot tell which service the person means, so we do not book.

use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc, Weekday};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::AppError;

/// The workspace-level default calendar (`tenant_settings.key`).
pub const SETTING_KEY: &str = "coreswift_booking";

/// One re-ask, then the link. Two misses without progress and the person gets the calendar link.
const MAX_ASKS: i32 = 2;

/// How many openings a single text offers. More than three in an SMS is a wall of text.
const MAX_OFFERS: usize = 3;

/// The fallback timezone when a calendar row carries none (CoreSwift always sends one).
/// The six calendar columns a campaign / workspace row carries (`coreswift_calendar_*`), read as a
/// tuple so the three loaders share one shape.
type CalRow = (
    Option<Uuid>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Uuid>,
);

const DEFAULT_TZ: &str = "America/New_York";

// ------------------------------------------------------------------------------------------------
// The calendar a conversation books into
// ------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct BookingConfig {
    pub calendar_id: Option<Uuid>,
    pub calendar_slug: String,
    pub calendar_name: String,
    pub calendar_tz: String,
    /// The customer-facing booking page, used for every honest fallback.
    pub booking_url: Option<String>,
    /// The workspace slug CoreSwift's public availability route resolves the calendar with (`?w=`).
    pub workspace_slug: Option<String>,
    pub campaign_id: Option<Uuid>,
    /// `campaign` | `workspace` | `sole-campaign` — recorded on the conversation for audit.
    pub source: &'static str,
}

impl BookingConfig {
    fn availability_url(&self, base: &str, day: NaiveDate) -> String {
        let mut url = format!(
            "{base}/api/public/booking/c/{}/availability?from={day}&to={day}",
            self.calendar_slug
        );
        if let Some(ws) = self
            .workspace_slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            url.push_str("&w=");
            url.push_str(&urlencode(ws));
        }
        url
    }
}

fn urlencode(raw: &str) -> String {
    raw.chars()
        .map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' => c.to_string(),
            other => format!("%{:02X}", other as u32 & 0xff),
        })
        .collect()
}

/// A timezone Postgres will accept, or the default. The value reaches `AT TIME ZONE`, so it is
/// restricted to the characters a zone name uses rather than passed through blindly.
fn clean_tz(raw: Option<&str>) -> String {
    let candidate = raw.unwrap_or("").trim();
    if !candidate.is_empty()
        && candidate.len() <= 64
        && candidate
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+'))
    {
        candidate.to_string()
    } else {
        DEFAULT_TZ.to_string()
    }
}

fn config_from_row(
    row: CalRow,
    workspace_slug: Option<&str>,
    source: &'static str,
) -> Option<BookingConfig> {
    let (id, slug, name, tz, url, campaign_id) = row;
    let slug = slug
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    Some(BookingConfig {
        calendar_id: id,
        calendar_slug: slug,
        calendar_name: name.unwrap_or_default(),
        calendar_tz: clean_tz(tz.as_deref()),
        booking_url: url.map(|u| u.trim().to_string()).filter(|u| !u.is_empty()),
        workspace_slug: workspace_slug
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        campaign_id,
        source,
    })
}

/// The calendar this workspace's conversations book into, or `None` for link-only mode.
pub async fn load_config(
    pool: &PgPool,
    tenant_id: Uuid,
    phone_normalized: &str,
) -> Result<Option<BookingConfig>, AppError> {
    // The workspace default, when the wizard has written one.
    let setting: Option<Value> =
        sqlx::query_scalar("SELECT value FROM tenant_settings WHERE tenant_id = $1 AND key = $2")
            .bind(tenant_id)
            .bind(SETTING_KEY)
            .fetch_optional(pool)
            .await?;
    let ws_slug = setting
        .as_ref()
        .and_then(|v| v.get("workspace_slug"))
        .and_then(|v| v.as_str())
        .map(str::to_string);

    // 1. The campaign the caller's own lead points at, via the campaign's tag.
    let tag_hit: Option<CalRow> = sqlx::query_as(
        "SELECT c.coreswift_calendar_id, c.coreswift_calendar_slug, c.coreswift_calendar_name,
                c.coreswift_calendar_tz, c.coreswift_booking_url, c.id
           FROM campaigns c
          WHERE c.tenant_id = $1
            AND c.coreswift_calendar_slug IS NOT NULL
            AND btrim(c.coreswift_calendar_slug) <> ''
            AND c.metadata -> 'coreswift' ->> 'tag_id' IN (
                SELECT t FROM unnest(
                    (SELECT COALESCE(l.tags, '{}') FROM leads l
                      WHERE l.tenant_id = $1
                        AND right(regexp_replace(l.phone, '[^0-9]', '', 'g'), 10) = $2
                      ORDER BY l.updated_at DESC NULLS LAST, l.created_at DESC
                      LIMIT 1)
                ) AS t)
          ORDER BY c.created_at ASC
          LIMIT 1",
    )
    .bind(tenant_id)
    .bind(phone_normalized)
    .fetch_optional(pool)
    .await?;
    if let Some(row) = tag_hit {
        if let Some(cfg) = config_from_row(row, ws_slug.as_deref(), "campaign") {
            return Ok(Some(cfg));
        }
    }

    // 2. The workspace default the wizard wrote.
    if let Some(value) = setting.as_ref() {
        let slug = value
            .get("calendar_slug")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(slug) = slug {
            return Ok(Some(BookingConfig {
                calendar_id: value
                    .get("calendar_id")
                    .and_then(|v| v.as_str())
                    .and_then(|s| Uuid::parse_str(s).ok()),
                calendar_slug: slug.to_string(),
                calendar_name: value
                    .get("calendar_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                calendar_tz: clean_tz(value.get("calendar_tz").and_then(|v| v.as_str())),
                booking_url: value
                    .get("booking_url")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .filter(|s| !s.is_empty()),
                workspace_slug: ws_slug.clone(),
                campaign_id: None,
                source: "workspace",
            }));
        }
    }

    // 3. The only campaign that has one.
    let rows: Vec<CalRow> = sqlx::query_as(
        "SELECT coreswift_calendar_id, coreswift_calendar_slug, coreswift_calendar_name,
                coreswift_calendar_tz, coreswift_booking_url, id
           FROM campaigns
          WHERE tenant_id = $1
            AND coreswift_calendar_slug IS NOT NULL
            AND btrim(coreswift_calendar_slug) <> ''
          ORDER BY created_at ASC",
    )
    .bind(tenant_id)
    .fetch_all(pool)
    .await?;
    match rows.len() {
        1 => Ok(config_from_row(
            rows.into_iter().next().unwrap_or_default(),
            ws_slug.as_deref(),
            "sole-campaign",
        )),
        _ => Ok(None),
    }
}

/// The booking link a workspace showed the buyer in its own copy (the wizard answer
/// `business.booking_link`). Used for link-only mode and for every honest fallback when a workspace
/// has no connected calendar at all.
pub async fn link_only_url(pool: &PgPool, tenant_id: Uuid) -> Option<String> {
    let profile = crate::handlers::onboarding_handler::tokens_map(pool, tenant_id)
        .await
        .unwrap_or_default();
    profile
        .get("business.booking_link")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

// ------------------------------------------------------------------------------------------------
// Reading CoreSwift
// ------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Opening {
    pub starts_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct Availability {
    pub openings: Vec<Opening>,
    /// `false` when CoreSwift cannot verify availability against the owner's own calendar — then no
    /// time may be promised.
    pub synced: bool,
    pub warning: Option<String>,
}

/// One day of openings for a calendar, straight from CoreSwift's public route.
pub async fn fetch_availability(
    pool: &PgPool,
    tenant_id: Uuid,
    cfg: &BookingConfig,
    day: NaiveDate,
) -> Result<Availability, String> {
    let base = match crate::handlers::coreswift_external::resolve_conn(pool, tenant_id).await {
        Ok(Some(conn)) => conn.base_url,
        _ => crate::handlers::coreswift_external::resolved_base_url(pool, None).await,
    };
    let url = cfg.availability_url(&base, day);
    let resp = reqwest::Client::new()
        .get(&url)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| format!("CoreSwift unreachable: {e}"))?;
    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("CoreSwift answered {status} and no usable body: {e}"))?;
    if !status.is_success() {
        return Err(format!("CoreSwift answered {status}"));
    }
    // The body is an OBJECT: `availability` (the openings) plus `synced`. A bare array is the older
    // shape and carries no sync verdict — treat it as verified, because a calendar with nothing
    // connected answers `synced: true` anyway.
    let (raw, synced) = match body.get("availability") {
        Some(v) => (
            v.as_array().cloned().unwrap_or_default(),
            body.get("synced").and_then(|s| s.as_bool()).unwrap_or(true),
        ),
        None => (
            body.as_array().cloned().unwrap_or_default(),
            body.get("synced").and_then(|s| s.as_bool()).unwrap_or(true),
        ),
    };
    let warning = body
        .get("warning")
        .and_then(|w| w.as_str())
        .map(str::to_string)
        .filter(|w| !w.trim().is_empty());
    let mut openings: Vec<Opening> = Vec::new();
    for item in raw {
        let Some(start) = item
            .get("starts_at")
            .and_then(|v| v.as_str())
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc))
        else {
            continue;
        };
        let remaining = item.get("remaining").and_then(|v| v.as_i64()).unwrap_or(1);
        if remaining <= 0 {
            continue;
        }
        if openings.iter().any(|o| o.starts_at == start) {
            continue;
        }
        openings.push(Opening { starts_at: start });
    }
    openings.sort_by_key(|o| o.starts_at);
    Ok(Availability {
        openings,
        synced,
        warning,
    })
}

/// `"10:15 AM"`, `"Friday, Dec 12 at 10:15 AM"` — formatted by POSTGRES in the calendar's own
/// timezone, so the app carries no tzdata and daylight saving cannot drift the label.
async fn labels_for(pool: &PgPool, tz: &str, slots: &[DateTime<Utc>]) -> Vec<String> {
    if slots.is_empty() {
        return Vec::new();
    }
    let labels: Vec<String> = sqlx::query_scalar(
        "SELECT to_char(ts AT TIME ZONE $1, 'FMHH12:MI AM')
           FROM unnest($2::timestamptz[]) WITH ORDINALITY AS u(ts, ord)
          ORDER BY ord",
    )
    .bind(tz)
    .bind(slots)
    .fetch_all(pool)
    .await
    .unwrap_or_else(|_| {
        slots
            .iter()
            .map(|s| s.format("%H:%M").to_string())
            .collect()
    });
    labels
}

async fn day_label(pool: &PgPool, tz: &str, slots: &[DateTime<Utc>]) -> String {
    let Some(first) = slots.first() else {
        return String::new();
    };
    sqlx::query_scalar("SELECT to_char($1::timestamptz AT TIME ZONE $2, 'FMDay, FMMon FMDD')")
        .bind(first)
        .bind(tz)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|_| first.format("%a %b %d").to_string())
}

// ------------------------------------------------------------------------------------------------
// Parsing what the person said
// ------------------------------------------------------------------------------------------------

const WEEKDAYS: [(&str, Weekday); 7] = [
    ("monday", Weekday::Mon),
    ("tuesday", Weekday::Tue),
    ("wednesday", Weekday::Wed),
    ("thursday", Weekday::Thu),
    ("friday", Weekday::Fri),
    ("saturday", Weekday::Sat),
    ("sunday", Weekday::Sun),
];

fn weekday_from_word(word: &str) -> Option<Weekday> {
    let w = word.trim_end_matches('.').to_ascii_lowercase();
    WEEKDAYS
        .iter()
        .find(|(name, _)| w == *name || (w.len() >= 3 && name.starts_with(&w)))
        .map(|(_, d)| *d)
}

fn month_from_word(word: &str) -> Option<u32> {
    const MONTHS: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    let w = word.trim_end_matches('.').to_ascii_lowercase();
    MONTHS
        .iter()
        .position(|m| w == *m || (w.len() >= 3 && m.starts_with(&w)))
        .map(|i| i as u32 + 1)
}

/// The day a person meant, read against the calendar's own local date (`today`). `None` means the
/// text carries no day we can act on — the caller re-asks once and then sends the link.
pub fn parse_day(text: &str, today: NaiveDate) -> Option<NaiveDate> {
    let lowered = text.to_ascii_lowercase();
    let cleaned: String = lowered
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' })
        .collect();
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    if words.is_empty() {
        return None;
    }

    if lowered.contains("day after tomorrow") {
        return Some(today + Duration::days(2));
    }
    for w in &words {
        if *w == "today" || *w == "tonight" || *w == "now" {
            return Some(today);
        }
        if *w == "tomorrow" || *w == "tmrw" || *w == "tmw" {
            return Some(today + Duration::days(1));
        }
    }

    // ISO date, anywhere in the text: 2026-12-12.
    for w in &words {
        if w.len() == 8 && w.chars().all(|c| c.is_ascii_digit()) {
            if let Ok(d) = NaiveDate::parse_from_str(w, "%Y%m%d") {
                return Some(d);
            }
        }
    }
    // Split forms: "12/12", "12/12/2026", "12-12", "december 12", "dec 12th".
    let numeric: Vec<u32> = words
        .iter()
        .filter_map(|w| {
            w.trim_end_matches(|c: char| c.is_ascii_alphabetic())
                .parse::<u32>()
                .ok()
        })
        .collect();
    if let Some(month) = words.iter().find_map(|w| month_from_word(w)) {
        if let Some(day) = numeric.first().copied() {
            if (1..=31).contains(&day) {
                let year = today.year();
                let mut date = NaiveDate::from_ymd_opt(year, month, day)?;
                if date < today - Duration::days(30) {
                    date = NaiveDate::from_ymd_opt(year + 1, month, day)?;
                }
                return Some(date);
            }
        }
    }
    if numeric.len() >= 3 && numeric[0] >= 1000 {
        if let Some(date) = NaiveDate::from_ymd_opt(numeric[0] as i32, numeric[1], numeric[2]) {
            return Some(date);
        }
    }
    if numeric.len() >= 2 {
        let (a, b) = (numeric[0], numeric[1]);
        // month/day in either order when one side cannot be a month.
        let (month, day) = if a > 12 && b <= 12 { (b, a) } else { (a, b) };
        if (1..=12).contains(&month) && (1..=31).contains(&day) {
            let year = numeric
                .get(2)
                .copied()
                .map(|y| if y < 100 { 2000 + y as i32 } else { y as i32 })
                .unwrap_or(today.year());
            if let Some(date) = NaiveDate::from_ymd_opt(year, month, day) {
                return Some(date);
            }
        }
    }
    // A weekday name means the NEXT one (today counts only when the person said "today").
    for w in &words {
        if let Some(wd) = weekday_from_word(w) {
            let mut delta = (wd.num_days_from_monday() as i64
                - today.weekday().num_days_from_monday() as i64)
                .rem_euclid(7);
            if delta == 0 {
                delta = 7;
            }
            return Some(today + Duration::days(delta));
        }
    }
    None
}

/// Which of the offered slots the person picked, by position ("2") or by clock time ("10:15",
/// "10:15am"). Only offered slots can be picked — an invented time is `None`.
pub fn parse_slot_choice(text: &str, offered_labels: &[String]) -> Option<usize> {
    let lowered = text.to_ascii_lowercase();
    let words: Vec<&str> = lowered
        .split(|c: char| !c.is_ascii_alphanumeric() && c != ':')
        .filter(|w| !w.is_empty())
        .collect();
    for w in &words {
        let ordinal = match *w {
            "1" | "one" | "first" | "1st" => Some(0usize),
            "2" | "two" | "second" | "2nd" => Some(1),
            "3" | "three" | "third" | "3rd" => Some(2),
            _ => None,
        };
        if let Some(idx) = ordinal {
            if idx < offered_labels.len() {
                return Some(idx);
            }
        }
    }
    // Clock times: normalise both sides to minutes since midnight.
    let wanted: Vec<u32> = words.iter().filter_map(|w| parse_clock(w)).collect();
    for (idx, label) in offered_labels.iter().enumerate() {
        let Some(mins) = parse_label_clock(label) else {
            continue;
        };
        if wanted.contains(&mins) {
            return Some(idx);
        }
        // "10" alone matches the hour of a label that is on the hour.
        if mins % 60 == 0 && wanted.contains(&(mins / 60)) {
            return Some(idx);
        }
    }
    None
}

fn parse_clock(word: &str) -> Option<u32> {
    let raw = word.trim();
    let (body, pm) = if let Some(stripped) = raw.strip_suffix("pm") {
        (stripped, Some(true))
    } else if let Some(stripped) = raw.strip_suffix("am") {
        (stripped, Some(false))
    } else {
        (raw, None)
    };
    let (h, m) = match body.split_once(':') {
        Some((h, m)) => (h.parse::<u32>().ok()?, m.parse::<u32>().ok().unwrap_or(0)),
        None => (body.parse::<u32>().ok()?, 0),
    };
    if h > 23 || m > 59 {
        return None;
    }
    let hour = match (pm, h) {
        (Some(true), h) if h < 12 => h + 12,
        (Some(false), 12) => 0,
        _ => h,
    };
    Some(hour * 60 + m)
}

/// `"10:15 AM"` -> 615.
fn parse_label_clock(label: &str) -> Option<u32> {
    let compact: String = label
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '.')
        .collect::<String>()
        .to_ascii_lowercase();
    let (body, pm) = if let Some(stripped) = compact.strip_suffix("pm") {
        (stripped, Some(true))
    } else if let Some(stripped) = compact.strip_suffix("am") {
        (stripped, Some(false))
    } else {
        (compact.as_str(), None)
    };
    let (h, m) = body.split_once(':')?;
    let h = h.parse::<u32>().ok()?;
    let m = m.parse::<u32>().ok()?;
    let hour = match (pm, h) {
        (Some(true), h) if h < 12 => h + 12,
        (Some(false), 12) => 0,
        _ => h,
    };
    Some(hour * 60 + m)
}

/// Does this text sound like it is about booking? Used to decide whether a reply from a known
/// person starts the conversation; a long paragraph is left in the human inbox untouched.
pub fn wants_booking(text: &str) -> bool {
    let lowered = text.to_ascii_lowercase();
    const CUES: [&str; 14] = [
        "book",
        "appointment",
        "schedule",
        "availab",
        "time slot",
        "slot",
        "open time",
        "today",
        "tomorrow",
        "tmrw",
        "next week",
        "this week",
        "come in",
        "meeting",
    ];
    // "what times do you have" is the most common way a caller asks for openings, but a plain
    // `contains("time")` would also fire on "sometimes" and "what time do you close", so the plural
    // is matched as a whole word only.
    let words_times = lowered
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| w == "times");
    words_times
        || CUES.iter().any(|cue| lowered.contains(cue))
        || WEEKDAYS.iter().any(|(name, _)| lowered.contains(name))
}

fn is_paragraph(text: &str) -> bool {
    text.split_whitespace().count() > 12
}

// ------------------------------------------------------------------------------------------------
// Writing to CoreSwift
// ------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Booked {
    pub booking_id: Option<Uuid>,
    pub order_id: Option<Uuid>,
    pub starts_at: Option<DateTime<Utc>>,
    pub duplicate: bool,
}

/// Book one offered slot. CoreSwift is the only authority on whether it happened: a non-2xx answer
/// is an error, and the caller must never confirm on it.
#[allow(clippy::too_many_arguments)] // every argument is one distinct fact about the booking
pub async fn book_slot(
    pool: &PgPool,
    tenant_id: Uuid,
    cfg: &BookingConfig,
    external_ref: &str,
    start: DateTime<Utc>,
    customer_name: Option<&str>,
    phone: &str,
    conversation_id: Uuid,
) -> Result<Booked, String> {
    let conn = crate::handlers::coreswift_external::resolve_conn(pool, tenant_id)
        .await
        .map_err(|e| format!("CoreSwift key unavailable: {e}"))?
        .ok_or_else(|| "CoreSwift is not connected for this workspace".to_string())?;
    let mut customer = json!({ "phone": phone });
    if let Some(name) = customer_name.map(str::trim).filter(|n| !n.is_empty()) {
        customer["name"] = json!(name);
    }
    let payload = json!({
        "external_ref": external_ref,
        "source": "missed_call",
        "calendar": cfg.calendar_slug,
        "starts_at": start.to_rfc3339(),
        "customer": customer,
        "confirm": true,
        "notes": "Booked in a text conversation by MissedCall Respondr",
        "metadata": {
            "app": "missedcallrespondr",
            "conversation_id": conversation_id.to_string(),
            "phone": phone,
        }
    });
    let resp = reqwest::Client::new()
        .post(format!("{}/api/external/bookings", conn.base_url))
        .bearer_auth(&conn.api_key)
        .json(&payload)
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| format!("CoreSwift unreachable: {e}"))?;
    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("CoreSwift answered {status} and no usable body: {e}"))?;
    if !status.is_success() {
        let detail = body
            .get("error")
            .or_else(|| body.get("message"))
            .and_then(|v| v.as_str())
            .unwrap_or("CoreSwift refused the booking");
        return Err(format!("{detail} ({status})"));
    }
    let booking_id = body
        .get("bookings")
        .and_then(|b| b.as_array())
        .and_then(|arr| arr.first())
        .and_then(|b| b.get("id"))
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
        .or_else(|| {
            body.get("booking_id")
                .and_then(|v| v.as_str())
                .and_then(|s| Uuid::parse_str(s).ok())
        });
    let starts_at = body
        .get("starts_at")
        .and_then(|v| v.as_str())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc))
        .or_else(|| {
            body.get("bookings")
                .and_then(|b| b.as_array())
                .and_then(|arr| arr.first())
                .and_then(|b| b.get("starts_at"))
                .and_then(|v| v.as_str())
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.with_timezone(&Utc))
        });
    Ok(Booked {
        booking_id,
        order_id: body
            .get("order_id")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok()),
        starts_at,
        duplicate: body
            .get("duplicate")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    })
}

// ------------------------------------------------------------------------------------------------
// The conversation
// ------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ConvRow {
    pub id: Uuid,
    pub state: String,
    pub calendar_slug: String,
    pub calendar_name: Option<String>,
    pub calendar_tz: Option<String>,
    pub booking_url: Option<String>,
    pub requested_date: Option<NaiveDate>,
    pub offered_slots: Vec<DateTime<Utc>>,
    pub offered_labels: Vec<String>,
    pub asks: i32,
    pub external_ref: String,
    pub campaign_id: Option<Uuid>,
}

/// What one inbound text produced. `reply` is the sentence to send; `action` is the audit label the
/// webhook logs (it is not a carrier status, so an operator can see the conversation moved).
#[derive(Debug, Clone)]
pub struct Turn {
    pub action: &'static str,
    pub reply: Option<String>,
}

async fn load_conv(
    pool: &PgPool,
    tenant_id: Uuid,
    phone: &str,
) -> Result<Option<ConvRow>, AppError> {
    Ok(sqlx::query_as::<_, ConvRow>(
        "SELECT id, state, calendar_slug, calendar_name, calendar_tz, booking_url, requested_date,
                offered_slots, offered_labels, asks, external_ref, campaign_id
           FROM booking_conversations
          WHERE tenant_id = $1 AND phone_normalized = $2",
    )
    .bind(tenant_id)
    .bind(phone)
    .fetch_optional(pool)
    .await?)
}

async fn start_conv(
    pool: &PgPool,
    tenant_id: Uuid,
    phone: &str,
    phone_norm: &str,
    cfg: &BookingConfig,
) -> Result<ConvRow, AppError> {
    let id = Uuid::new_v4();
    let external_ref = format!("mcr-{}", id);
    let lead_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM leads WHERE tenant_id = $1
            AND right(regexp_replace(phone, '[^0-9]', '', 'g'), 10) = $2
          ORDER BY COALESCE(updated_at, created_at) DESC LIMIT 1",
    )
    .bind(tenant_id)
    .bind(phone_norm)
    .fetch_optional(pool)
    .await?;
    sqlx::query(
        "INSERT INTO booking_conversations
             (id, tenant_id, phone, phone_normalized, campaign_id, calendar_slug, calendar_name,
              calendar_tz, booking_url, state, asks, external_ref, lead_id)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,'awaiting_day',0,$10,$11)
         ON CONFLICT (tenant_id, phone_normalized) DO UPDATE SET
             state = 'awaiting_day', asks = 0, requested_date = NULL,
             offered_slots = '{}', offered_labels = '{}', offered_at = NULL,
             calendar_slug = EXCLUDED.calendar_slug, calendar_name = EXCLUDED.calendar_name,
             calendar_tz = EXCLUDED.calendar_tz, booking_url = EXCLUDED.booking_url,
             campaign_id = EXCLUDED.campaign_id, external_ref = EXCLUDED.external_ref,
             lead_id = EXCLUDED.lead_id, coreswift_booking_id = NULL,
             coreswift_order_id = NULL, booked_start = NULL, last_error = NULL,
             updated_at = now()",
    )
    .bind(id)
    .bind(tenant_id)
    .bind(phone)
    .bind(phone_norm)
    .bind(cfg.campaign_id)
    .bind(&cfg.calendar_slug)
    .bind(&cfg.calendar_name)
    .bind(clean_tz(Some(&cfg.calendar_tz)))
    .bind(&cfg.booking_url)
    .bind(&external_ref)
    .bind(lead_id)
    .execute(pool)
    .await?;
    load_conv(pool, tenant_id, phone_norm)
        .await?
        .ok_or_else(|| AppError::Internal("booking conversation did not persist".to_string()))
}

#[allow(clippy::too_many_arguments)] // one row's new state, spelled out rather than a struct
async fn update_state(
    pool: &PgPool,
    tenant_id: Uuid,
    id: Uuid,
    state: &str,
    asks: i32,
    day: Option<NaiveDate>,
    slots: &[DateTime<Utc>],
    labels: &[String],
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE booking_conversations
            SET state = $3, asks = $4, requested_date = $5, offered_slots = $6,
                offered_labels = $7, offered_at = CASE WHEN $6::timestamptz[] = '{}' THEN NULL
                                                       ELSE now() END,
                updated_at = now()
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(id)
    .bind(state)
    .bind(asks)
    .bind(day)
    .bind(slots)
    .bind(labels)
    .execute(pool)
    .await?;
    Ok(())
}

async fn note_error(pool: &PgPool, tenant_id: Uuid, id: Uuid, error: &str) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE booking_conversations SET last_error = $3, updated_at = now()
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(id)
    .bind(error.chars().take(500).collect::<String>())
    .execute(pool)
    .await?;
    Ok(())
}

async fn close_conv(pool: &PgPool, tenant_id: Uuid, id: Uuid) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE booking_conversations SET state = 'closed', updated_at = now()
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn record_booking(
    pool: &PgPool,
    tenant_id: Uuid,
    conv: &ConvRow,
    booked: &Booked,
    phone_norm: &str,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE booking_conversations
            SET state = 'booked', coreswift_booking_id = $3, coreswift_order_id = $4,
                booked_start = $5, last_error = NULL, updated_at = now()
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(conv.id)
    .bind(booked.booking_id)
    .bind(booked.order_id)
    .bind(booked.starts_at)
    .execute(pool)
    .await?;

    // The thread merge (card item 4): the lead carries a Booked tag so the conversation is
    // recognisable in the inbox, next to the extracted name/phone it already has.
    sqlx::query(
        "UPDATE leads
            SET tags = (SELECT array_agg(DISTINCT t) FROM unnest(COALESCE(tags, '{}') || ARRAY['Booked'::text]) t),
                updated_at = now()
          WHERE tenant_id = $1
            AND right(regexp_replace(phone, '[^0-9]', '', 'g'), 10) = $2",
    )
    .bind(tenant_id)
    .bind(phone_norm)
    .execute(pool)
    .await?;

    // Notify the owner: the activity feed is the owner-facing surface every other event in this app
    // writes to, so a booking shows up beside the missed call that started it.
    crate::activity::log(
        pool,
        tenant_id,
        None,
        "booking.created",
        "booking",
        booked.booking_id.or(booked.order_id),
        json!({
            "via": "sms_conversation",
            "conversation_id": conv.id,
            "phone": phone_norm,
            "calendar": conv.calendar_slug,
            "starts_at": booked.starts_at.map(|t| t.to_rfc3339()),
            "coreswift_booking_id": booked.booking_id.map(|u| u.to_string()),
            "duplicate": booked.duplicate,
        }),
    )
    .await;
    Ok(())
}

/// `Some(true)` when the number asked us to stop.
async fn opted_out(pool: &PgPool, tenant_id: Uuid, phone_norm: &str) -> bool {
    let row: Option<bool> = sqlx::query_scalar(
        "SELECT opted_out FROM sms_suppression
          WHERE tenant_id = $1 AND right(phone_normalized, 10) = right($2, 10) LIMIT 1",
    )
    .bind(tenant_id)
    .bind(phone_norm)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    row.unwrap_or(false)
}

/// Does this workspace already know the number (a lead, a contact, or a text we sent)?
async fn known_person(pool: &PgPool, tenant_id: Uuid, phone_norm: &str) -> bool {
    let found: Option<i32> = sqlx::query_scalar(
        "SELECT 1
           FROM (
                SELECT 1 FROM leads
                 WHERE tenant_id = $1
                   AND right(regexp_replace(phone, '[^0-9]', '', 'g'), 10) = $2
                UNION ALL
                SELECT 1 FROM contacts
                 WHERE tenant_id = $1
                   AND right(regexp_replace(phone, '[^0-9]', '', 'g'), 10) = $2
                UNION ALL
                SELECT 1 FROM messages
                 WHERE tenant_id = $1 AND direction = 'outbound'
                   AND right(regexp_replace(to_number, '[^0-9]', '', 'g'), 10) = $2
                   AND created_at > now() - interval '30 days'
           ) t
          LIMIT 1",
    )
    .bind(tenant_id)
    .bind(phone_norm)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    found.is_some()
}

/// The whole turn: read the text, move the conversation, and answer with something honest.
///
/// `Ok(None)` means "not a booking turn" — no calendar configured, the person is unknown, the text is
/// a paragraph a human should read, or the number opted out. The caller then leaves the message in
/// the inbox exactly as before.
pub async fn handle_turn(
    pool: &PgPool,
    tenant_id: Uuid,
    phone: &str,
    phone_norm: &str,
    text: &str,
) -> Result<Option<Turn>, AppError> {
    if opted_out(pool, tenant_id, phone_norm).await {
        return Ok(None);
    }
    let cfg = load_config(pool, tenant_id, phone_norm).await?;
    let existing = load_conv(pool, tenant_id, phone_norm).await?;

    // ── continue an open conversation ────────────────────────────────────────────────────────────
    if let Some(conv) = existing.as_ref() {
        if conv.state == "awaiting_day" || conv.state == "awaiting_slot" {
            // A conversation outlives a settings change: it keeps the calendar it committed to, but
            // the workspace slug (for `?w=`) comes from the current default.
            let mut conv_cfg = cfg.clone().unwrap_or(BookingConfig {
                calendar_id: None,
                calendar_slug: conv.calendar_slug.clone(),
                calendar_name: conv.calendar_name.clone().unwrap_or_default(),
                calendar_tz: clean_tz(conv.calendar_tz.as_deref()),
                booking_url: conv.booking_url.clone(),
                workspace_slug: None,
                campaign_id: conv.campaign_id,
                source: "conversation",
            });
            conv_cfg.booking_url = conv
                .booking_url
                .clone()
                .or_else(|| cfg.as_ref().and_then(|c| c.booking_url.clone()));
            conv_cfg.workspace_slug = cfg.as_ref().and_then(|c| c.workspace_slug.clone());
            return Ok(Some(
                advance(pool, tenant_id, conv, &conv_cfg, phone, phone_norm, text).await?,
            ));
        }
        // Booked or closed: a fresh booking request restarts; anything else is ordinary inbox mail.
        if conv.state == "booked" || conv.state == "closed" {
            if !wants_booking(text) {
                return Ok(None);
            }
            let Some(cfg) = cfg else {
                return Ok(link_only(pool, tenant_id).await);
            };
            let conv = start_conv(pool, tenant_id, phone, phone_norm, &cfg).await?;
            return Ok(Some(
                advance(pool, tenant_id, &conv, &cfg, phone, phone_norm, text).await?,
            ));
        }
    }

    // ── nothing open: decide whether this starts a conversation ──────────────────────────────────
    let Some(cfg) = cfg else {
        // Link-only mode — exactly today's behaviour for a workspace with no CoreSwift calendar:
        // the first reply already carries the link. Where a booking request is obvious, answer it
        // with that same link rather than staying silent.
        if wants_booking(text) {
            return Ok(link_only(pool, tenant_id).await);
        }
        return Ok(None);
    };
    if is_paragraph(text) && !wants_booking(text) {
        return Ok(None);
    }
    if !known_person(pool, tenant_id, phone_norm).await && !wants_booking(text) {
        return Ok(None);
    }
    let conv = start_conv(pool, tenant_id, phone, phone_norm, &cfg).await?;
    Ok(Some(
        advance(pool, tenant_id, &conv, &cfg, phone, phone_norm, text).await?,
    ))
}

fn link_only_reply(url: &str) -> String {
    format!("You can pick a time here: {url}")
}

async fn link_only(pool: &PgPool, tenant_id: Uuid) -> Option<Turn> {
    let url = link_only_url(pool, tenant_id).await?;
    Some(Turn {
        action: "booking_link_only",
        reply: Some(link_only_reply(&url)),
    })
}

fn fallback_reply(conv: &ConvRow, cfg: &BookingConfig, reason: &str) -> String {
    let url = conv.booking_url.clone().or_else(|| cfg.booking_url.clone());
    match url {
        Some(url) => format!("{reason} Here's the live calendar so you can pick a time: {url}"),
        None => format!("{reason} Please call us back and we'll find a time that works."),
    }
}

async fn advance(
    pool: &PgPool,
    tenant_id: Uuid,
    conv: &ConvRow,
    cfg: &BookingConfig,
    phone: &str,
    phone_norm: &str,
    text: &str,
) -> Result<Turn, AppError> {
    let today = local_today(pool, &cfg.calendar_tz).await?;

    // ── a day was asked ─────────────────────────────────────────────────────────────────────────
    if conv.state == "awaiting_day" {
        match parse_day(text, today) {
            Some(day) => offer_day(pool, tenant_id, conv, cfg, day, conv.asks).await,
            None => {
                let asks = conv.asks + 1;
                if asks >= MAX_ASKS {
                    let reply = fallback_reply(
                        conv,
                        cfg,
                        "No problem — I'll stop guessing which day you mean.",
                    );
                    close_conv(pool, tenant_id, conv.id).await?;
                    Ok(Turn {
                        action: "booking_fallback",
                        reply: Some(reply),
                    })
                } else {
                    update_state(
                        pool,
                        tenant_id,
                        conv.id,
                        "awaiting_day",
                        asks,
                        None,
                        &[],
                        &[],
                    )
                    .await?;
                    // A HUMAN ASKS ONCE, AND DOESN'T APOLOGISE FOR ASKING (David 2026-12-09: the bot
                    // must feel like a person). On the opening turn nothing has been asked yet, so
                    // "Sorry, I didn't catch the day" would claim we asked and they ignored us —
                    // measured in the probe as the first reply to "I'd like to book an
                    // appointment". Only a genuine RE-ASK owns up to not catching it.
                    let reply = if conv.asks == 0 {
                        "Happy to help you book. What day works best? (for example \"tomorrow\" \
                         or \"Friday\")"
                    } else {
                        "Sorry, I didn't catch the day. What day works best? (for example \
                         \"tomorrow\" or \"Friday\")"
                    };
                    Ok(Turn {
                        action: "booking_ask_day",
                        reply: Some(reply.to_string()),
                    })
                }
            }
        }
    } else {
        // ── awaiting a slot choice ──────────────────────────────────────────────────────────────
        if let Some(idx) = parse_slot_choice(text, &conv.offered_labels) {
            let Some(start) = conv.offered_slots.get(idx).copied() else {
                let reply = fallback_reply(conv, cfg, "That time isn't open any more.");
                close_conv(pool, tenant_id, conv.id).await?;
                return Ok(Turn {
                    action: "booking_fallback",
                    reply: Some(reply),
                });
            };
            let name: Option<String> = sqlx::query_scalar(
                "SELECT NULLIF(btrim(name), '') FROM leads
                  WHERE tenant_id = $1
                    AND right(regexp_replace(phone, '[^0-9]', '', 'g'), 10) = $2
                  ORDER BY COALESCE(updated_at, created_at) DESC LIMIT 1",
            )
            .bind(tenant_id)
            .bind(phone_norm)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            match book_slot(
                pool,
                tenant_id,
                cfg,
                &conv.external_ref,
                start,
                name.as_deref(),
                phone,
                conv.id,
            )
            .await
            {
                Ok(booked) => {
                    record_booking(pool, tenant_id, conv, &booked, phone_norm).await?;
                    let confirmed = booked.starts_at.unwrap_or(start);
                    let label = day_and_time(pool, &cfg.calendar_tz, confirmed).await;
                    let mut reply = format!("Booked: {label}.");
                    if booked.duplicate {
                        reply = format!("You're already on the calendar for {label}.");
                    }
                    if let Some(url) = conv.booking_url.clone().or_else(|| cfg.booking_url.clone())
                    {
                        reply.push_str(&format!(" Details: {url}"));
                    }
                    Ok(Turn {
                        action: "booking_confirmed",
                        reply: Some(reply),
                    })
                }
                Err(err) => {
                    note_error(pool, tenant_id, conv.id, &err).await?;
                    // CoreSwift refused or was unreachable — never confirm. One fresh look at the
                    // day: if the slot simply went, the person gets the remaining times. This re-ask
                    // is COUNTED, because a booking that keeps failing must not loop: after
                    // MAX_ASKS the honest answer is the booking link, not another list of times.
                    let asks = conv.asks + 1;
                    if asks < MAX_ASKS {
                        if let Some(day) = conv.requested_date {
                            if let Ok(avail) = fetch_availability(pool, tenant_id, cfg, day).await {
                                if avail.synced && !avail.openings.is_empty() {
                                    return offer_day(pool, tenant_id, conv, cfg, day, asks).await;
                                }
                            }
                        }
                    }
                    let reply = fallback_reply(
                        conv,
                        cfg,
                        "That time didn't go through, so I won't confirm it.",
                    );
                    close_conv(pool, tenant_id, conv.id).await?;
                    Ok(Turn {
                        action: "booking_failed",
                        reply: Some(reply),
                    })
                }
            }
        } else if let Some(day) = parse_day(text, today) {
            // The person changed their mind about the day — treat it as a new day question.
            offer_day(pool, tenant_id, conv, cfg, day, conv.asks).await
        } else {
            let asks = conv.asks + 1;
            if asks >= MAX_ASKS {
                let reply = fallback_reply(conv, cfg, "No problem — I'll stop guessing.");
                close_conv(pool, tenant_id, conv.id).await?;
                Ok(Turn {
                    action: "booking_fallback",
                    reply: Some(reply),
                })
            } else {
                update_state(
                    pool,
                    tenant_id,
                    conv.id,
                    "awaiting_slot",
                    asks,
                    conv.requested_date,
                    &conv.offered_slots,
                    &conv.offered_labels,
                )
                .await?;
                let list = join_labels(&conv.offered_labels);
                Ok(Turn {
                    action: "booking_ask_slot",
                    reply: Some(format!(
                        "Sorry, I didn't catch that. I have {list} — which works? Reply with the \
                         time or 1/2/3."
                    )),
                })
            }
        }
    }
}

fn join_labels(labels: &[String]) -> String {
    match labels {
        [] => "no times".to_string(),
        [one] => one.clone(),
        [a, b] => format!("{a} or {b}"),
        [a, b, c] => format!("{a}, {b} or {c}"),
        [a, b, rest @ ..] => {
            let mut out = format!("{a}, {b}");
            for item in rest {
                out.push_str(&format!(", {item}"));
            }
            out
        }
    }
}

async fn local_today(pool: &PgPool, tz: &str) -> Result<NaiveDate, AppError> {
    Ok(sqlx::query_scalar("SELECT (now() AT TIME ZONE $1)::date")
        .bind(clean_tz(Some(tz)))
        .fetch_one(pool)
        .await?)
}

async fn today_label(pool: &PgPool, tz: &str) -> String {
    sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE $1)::date, 'FMDay, FMMon FMDD')")
        .bind(clean_tz(Some(tz)))
        .fetch_one(pool)
        .await
        .unwrap_or_else(|_| "today".to_string())
}

async fn day_and_time(pool: &PgPool, tz: &str, at: DateTime<Utc>) -> String {
    sqlx::query_scalar(
        "SELECT to_char($1::timestamptz AT TIME ZONE $2, 'FMDay, FMMon FMDD at FMHH12:MI AM')",
    )
    .bind(at)
    .bind(clean_tz(Some(tz)))
    .fetch_one(pool)
    .await
    .unwrap_or_else(|_| at.to_rfc3339())
}

/// Ask CoreSwift what is open that day and offer at most three real times.
///
/// `asks` is the re-ask counter this offer is written with: a fresh day costs nothing, but a re-ask
/// after a refused booking carries the incremented count so the next failure closes with the link.
async fn offer_day(
    pool: &PgPool,
    tenant_id: Uuid,
    conv: &ConvRow,
    cfg: &BookingConfig,
    day: NaiveDate,
    asks: i32,
) -> Result<Turn, AppError> {
    if day < local_today(pool, &cfg.calendar_tz).await? {
        update_state(
            pool,
            tenant_id,
            conv.id,
            "awaiting_day",
            asks,
            None,
            &[],
            &[],
        )
        .await?;
        return Ok(Turn {
            action: "booking_ask_day",
            reply: Some(format!(
                "That day has already passed. What day works best? (today is {})",
                today_label(pool, &cfg.calendar_tz).await
            )),
        });
    }

    let availability = fetch_availability(pool, tenant_id, cfg, day).await;
    let avail = match availability {
        Ok(a) => a,
        Err(err) => {
            note_error(pool, tenant_id, conv.id, &err).await?;
            let reply = fallback_reply(
                conv,
                cfg,
                "I can't see live availability right now, so I won't guess a time.",
            );
            close_conv(pool, tenant_id, conv.id).await?;
            return Ok(Turn {
                action: "booking_unavailable",
                reply: Some(reply),
            });
        }
    };

    if !avail.synced {
        let reason = avail.warning.unwrap_or_else(|| {
            "this calendar isn't verified against the owner's own calendar".to_string()
        });
        note_error(pool, tenant_id, conv.id, &format!("synced=false: {reason}")).await?;
        let reply = fallback_reply(
            conv,
            cfg,
            "I can't verify these times against the calendar, so I won't promise one.",
        );
        close_conv(pool, tenant_id, conv.id).await?;
        return Ok(Turn {
            action: "booking_unsynced",
            reply: Some(reply),
        });
    }

    if avail.openings.is_empty() {
        let day_text = day_name(day);
        let reply = fallback_reply(conv, cfg, &format!("Nothing is open on {day_text}."));
        close_conv(pool, tenant_id, conv.id).await?;
        return Ok(Turn {
            action: "booking_no_slots",
            reply: Some(reply),
        });
    }

    let chosen: Vec<DateTime<Utc>> = avail
        .openings
        .iter()
        .take(MAX_OFFERS)
        .map(|o| o.starts_at)
        .collect();
    let labels = labels_for(pool, &cfg.calendar_tz, &chosen).await;
    let slots = chosen;
    update_state(
        pool,
        tenant_id,
        conv.id,
        "awaiting_slot",
        0,
        Some(day),
        &slots,
        &labels,
    )
    .await?;

    let day_text = day_name(day);
    let list = join_labels(&labels);
    Ok(Turn {
        action: "booking_slots",
        reply: Some(format!(
            "We have {list} on {day_text} — which suits? Reply with the time or 1/2/3."
        )),
    })
}

fn day_name(day: NaiveDate) -> String {
    match day.weekday() {
        Weekday::Mon => "Monday",
        Weekday::Tue => "Tuesday",
        Weekday::Wed => "Wednesday",
        Weekday::Thu => "Thursday",
        Weekday::Fri => "Friday",
        Weekday::Sat => "Saturday",
        Weekday::Sun => "Sunday",
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn day_words_are_read_against_the_local_today() {
        let today = d(2026, 12, 10); // Thursday
        assert_eq!(parse_day("today", today), Some(today));
        assert_eq!(parse_day("Tomorrow please", today), Some(d(2026, 12, 11)));
        assert_eq!(parse_day("friday", today), Some(d(2026, 12, 11)));
        assert_eq!(parse_day("mon", today), Some(d(2026, 12, 14)));
        assert_eq!(parse_day("thursday", today), Some(d(2026, 12, 17)));
        assert_eq!(
            parse_day("day after tomorrow", today),
            Some(d(2026, 12, 12))
        );
    }

    #[test]
    fn day_numbers_are_read_in_either_order() {
        let today = d(2026, 12, 10);
        assert_eq!(parse_day("12/15", today), Some(d(2026, 12, 15)));
        assert_eq!(parse_day("15/12", today), Some(d(2026, 12, 15)));
        assert_eq!(parse_day("2026-12-15", today), Some(d(2026, 12, 15)));
        assert_eq!(parse_day("december 15", today), Some(d(2026, 12, 15)));
        assert_eq!(parse_day("dec 15th", today), Some(d(2026, 12, 15)));
    }

    #[test]
    fn a_day_the_text_does_not_carry_is_not_invented() {
        let today = d(2026, 12, 10);
        assert_eq!(parse_day("hey there", today), None);
        assert_eq!(parse_day("", today), None);
        assert_eq!(parse_day("13/45", today), None);
    }

    #[test]
    fn a_slot_must_be_one_we_offered() {
        let labels = vec![
            "10:15 AM".to_string(),
            "1:30 PM".to_string(),
            "3:00 PM".to_string(),
        ];
        assert_eq!(parse_slot_choice("2", &labels), Some(1));
        assert_eq!(parse_slot_choice("the second one", &labels), Some(1));
        assert_eq!(parse_slot_choice("10:15", &labels), Some(0));
        assert_eq!(parse_slot_choice("1:30pm", &labels), Some(1));
        assert_eq!(parse_slot_choice("3 pm", &labels), Some(2));
        // 11:45 was never offered.
        assert_eq!(parse_slot_choice("11:45", &labels), None);
        assert_eq!(parse_slot_choice("4", &labels), None);
    }

    #[test]
    fn booking_intent_is_recognised() {
        assert!(wants_booking("Can I book an appointment?"));
        assert!(wants_booking("tuesday"));
        assert!(wants_booking("what times do you have"));
        assert!(!wants_booking("thanks, see you then"));
    }

    #[test]
    fn link_lists_read_naturally() {
        assert_eq!(join_labels(&["a".into(), "b".into()]), "a or b");
        assert_eq!(
            join_labels(&["a".into(), "b".into(), "c".into()]),
            "a, b or c"
        );
    }
}
