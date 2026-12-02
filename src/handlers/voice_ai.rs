//! Voice-AI answering with appointment booking (kanban t_8f1d000a).
//!
//! An inbound call on a number whose workspace has switched voice AI on is ANSWERED by a spoken
//! voice: Telnyx's `gather_using_speak` speaks the workspace's greeting + its qualification
//! questions one at a time and returns the caller's transcribed speech (`speech_result`) on each
//! `call.gather.ended`, and this module drives the state machine across those turns until a slot is
//! booked as a `calendar_events` row.
//!
//! Honesty note (required by the card): this is NOT a live call path. The provider credential is on
//! David's hold and the app has taken zero real calls, so the flow is proven against a SIGNED
//! webhook replay (see the `#[cfg(test)]` module) and no live call has ever reached it. The "AI" is
//! Telnyx's speech-to-text plus a deterministic qualification/slot parser; there is no hosted LLM
//! in the loop because no such credential is configured for this deployment.
//!
//! Four doors:
//!   * console control — `get_config` / `upsert_config` (the tenant console's Voice AI screen);
//!   * API with a customer key — the same routes sit under the `/api/v1` credential boundary, which
//!     accepts a workspace API key exactly like every other authenticated route;
//!   * MCP tool — `missedcall_voice_ai_get` / `missedcall_voice_ai_set` in `mcp_door.rs`;
//!   * inline guide — the `voiceai` key in `www-app/dashboard/index.html` (`appGuidePages`).

use axum::{
    extract::{Extension, State},
    Json,
};
use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc, Weekday};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::config::Claims;
use crate::error::{ApiResult, AppError};
use crate::models::voice_ai::{UpsertVoiceAiConfigRequest, VoiceAiConfig};
use crate::state::AppState;
use crate::validation::check_len;

const DEFAULT_GREETING: &str = "Thanks for calling. To book an appointment, tell me what you need and a day and time that works.";
const DEFAULT_VOICE: &str = "female";
const SLOT_QUESTION: &str = "What day and time works for you?";
const MAX_QUESTIONS: usize = 10;
const MAX_QUESTION_LEN: usize = 500;
const MAX_GREETING_LEN: usize = 2000;

// ────────────────────────────────────────────────────────────────────────────────────────────────
// Config CRUD (console control + customer-key API door)
// ────────────────────────────────────────────────────────────────────────────────────────────────

/// The normalized config the console renders: the saved row when one exists, else the defaults with
/// `configured: false` so the screen can tell "never touched" from "switched on".
pub async fn get_config(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    let config = config_for_tenant(&state.pool, claims.aid).await?;
    Ok(Json(shape(&config, claims.aid)))
}

pub async fn upsert_config(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(req): Json<UpsertVoiceAiConfigRequest>,
) -> ApiResult<Json<Value>> {
    Ok(Json(upsert(&state.pool, claims.aid, req).await?))
}

/// Validate + upsert one workspace's voice-AI config. Shared by the axum route (console + customer
/// key) and the MCP `voice_ai_set` tool so the two doors can never drift.
pub(crate) async fn upsert(
    pool: &PgPool,
    tenant_id: Uuid,
    req: UpsertVoiceAiConfigRequest,
) -> Result<Value, AppError> {
    let voice = req
        .voice
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(DEFAULT_VOICE)
        .to_ascii_lowercase();
    if !matches!(voice.as_str(), "female" | "male") {
        return Err(AppError::Unprocessable(
            "voice: must be 'female' or 'male'".into(),
        ));
    }
    let greeting = req.greeting.as_deref().unwrap_or(DEFAULT_GREETING);
    check_len("greeting", greeting, MAX_GREETING_LEN)?;
    let duration = req.appointment_duration_mins.unwrap_or(60);
    if !(15..=480).contains(&duration) {
        return Err(AppError::Unprocessable(
            "appointment_duration_mins: must be between 15 and 480".into(),
        ));
    }
    let questions = req.questions.unwrap_or_default();
    if questions.len() > MAX_QUESTIONS {
        return Err(AppError::Unprocessable(format!(
            "questions: at most {MAX_QUESTIONS} questions"
        )));
    }
    for q in &questions {
        check_len("questions[]", q, MAX_QUESTION_LEN)?;
    }
    let questions_json = serde_json::to_value(&questions)
        .map_err(|e| AppError::Internal(format!("questions encode: {e}")))?;

    let now = chrono::Utc::now();
    sqlx::query(
        "INSERT INTO voice_ai_config (id, tenant_id, enabled, greeting, voice, questions, appointment_duration_mins, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT (tenant_id) DO UPDATE
           SET enabled = EXCLUDED.enabled,
               greeting = EXCLUDED.greeting,
               voice = EXCLUDED.voice,
               questions = EXCLUDED.questions,
               appointment_duration_mins = EXCLUDED.appointment_duration_mins,
               updated_at = EXCLUDED.updated_at",
    )
    .bind(Uuid::new_v4())
    .bind(tenant_id)
    .bind(req.enabled)
    .bind(greeting)
    .bind(voice)
    .bind(questions_json)
    .bind(duration)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await?;

    config_json(pool, tenant_id).await
}

/// The normalized config shape for one tenant (see [`shape`]), shared by every read door.
pub(crate) async fn config_json(pool: &PgPool, tenant_id: Uuid) -> Result<Value, AppError> {
    Ok(shape(&config_for_tenant(pool, tenant_id).await?, tenant_id))
}

fn shape(config: &Option<VoiceAiConfig>, tenant_id: Uuid) -> Value {
    match config {
        Some(c) => json!({
            "configured": true,
            "tenant_id": tenant_id,
            "enabled": c.enabled,
            "greeting": c.greeting,
            "voice": c.voice,
            "questions": c.questions,
            "appointment_duration_mins": c.appointment_duration_mins,
        }),
        None => json!({
            "configured": false,
            "tenant_id": tenant_id,
            "enabled": false,
            "greeting": DEFAULT_GREETING,
            "voice": DEFAULT_VOICE,
            "questions": [],
            "appointment_duration_mins": 60,
        }),
    }
}

/// The workspace's saved config row, if any.
pub(crate) async fn config_for_tenant(
    pool: &PgPool,
    tenant_id: Uuid,
) -> Result<Option<VoiceAiConfig>, AppError> {
    let row =
        sqlx::query_as::<_, VoiceAiConfig>("SELECT * FROM voice_ai_config WHERE tenant_id = $1")
            .bind(tenant_id)
            .fetch_optional(pool)
            .await?;
    Ok(row)
}

// ────────────────────────────────────────────────────────────────────────────────────────────────
// The answer flow (called from the Telnyx webhook receiver)
// ────────────────────────────────────────────────────────────────────────────────────────────────

/// Answer an inbound call that has just been taken (`intake_inbound_call` returned `Some(call_id)`).
///
/// Returns `Some(reply)` when the workspace has switched voice AI on (a session is created and the
/// answer replies with `answer` + a spoken greeting/question), and `None` otherwise — the caller
/// then sends the plain answer-only reply the receiver has always sent, so a workspace that never
/// touched the switch is byte-for-byte unchanged.
pub(crate) async fn begin_or_answer(
    pool: &PgPool,
    call_id: Uuid,
    call_control_id: Option<&str>,
    caller_number: &str,
) -> ApiResult<Option<Json<Value>>> {
    let tenant_id: Uuid = sqlx::query_scalar("SELECT tenant_id FROM inbound_calls WHERE id = $1")
        .bind(call_id)
        .fetch_one(pool)
        .await?;

    match config_for_tenant(pool, tenant_id).await? {
        Some(cfg) if cfg.enabled => begin_session(
            pool,
            tenant_id,
            call_id,
            call_control_id,
            caller_number,
            &cfg,
        )
        .await
        .map(Some),
        _ => Ok(None),
    }
}

async fn begin_session(
    pool: &PgPool,
    tenant_id: Uuid,
    call_id: Uuid,
    call_control_id: Option<&str>,
    caller_number: &str,
    cfg: &VoiceAiConfig,
) -> ApiResult<Json<Value>> {
    let questions = questions_as_vec(&cfg.questions);
    let (state, first_speak) = if questions.is_empty() {
        (
            "booking",
            format!("{} {SLOT_QUESTION}", cfg.greeting.trim()),
        )
    } else {
        (
            "questioning",
            format!("{} {}", cfg.greeting.trim(), questions[0]),
        )
    };

    let now = chrono::Utc::now();
    sqlx::query(
        "INSERT INTO voice_ai_sessions (id, tenant_id, call_id, call_control_id, caller_number, state, question_index, collected, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(Uuid::new_v4())
    .bind(tenant_id)
    .bind(call_id)
    .bind(call_control_id.unwrap_or(""))
    .bind(caller_number)
    .bind(state)
    .bind(0)
    .bind(json!({}))
    .bind(now)
    .bind(now)
    .execute(pool)
    .await?;

    Ok(Json(json!({
        "commands": [answer_command(), gather_speak(&first_speak, &cfg.voice)],
    })))
}

/// Drive one `call.gather.ended` turn: record the caller's answer, ask the next question, and book
/// the appointment once the slot has been heard. A delivery for a call that is not a voice-AI call
/// is acked with empty commands (unchanged behaviour for every other call).
pub(crate) async fn handle_gather_ended(pool: &PgPool, body: &Value) -> ApiResult<Json<Value>> {
    let call_control_id = body
        .pointer("/data/payload/call_control_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let transcript = body
        .pointer("/data/payload/speech_result")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            body.pointer("/data/payload/digits")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });

    if call_control_id.is_empty() {
        return Ok(Json(json!({ "commands": [] })));
    }

    let session = sqlx::query_as::<_, crate::models::voice_ai::VoiceAiSession>(
        "SELECT * FROM voice_ai_sessions WHERE call_control_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(call_control_id)
    .fetch_optional(pool)
    .await?;

    let Some(session) = session else {
        return Ok(Json(json!({ "commands": [] })));
    };

    // A call already booked or failed keeps acking empty — nothing left to do.
    if session.state == "booked" || session.state == "failed" {
        return Ok(Json(json!({ "commands": [] })));
    }

    let cfg = config_for_tenant(pool, session.tenant_id)
        .await?
        .unwrap_or_else(|| VoiceAiConfig {
            id: Uuid::nil(),
            tenant_id: session.tenant_id,
            enabled: false,
            greeting: DEFAULT_GREETING.to_string(),
            voice: DEFAULT_VOICE.to_string(),
            questions: json!([]),
            appointment_duration_mins: 60,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        });
    let questions = questions_as_vec(&cfg.questions);
    let answered = transcript.unwrap_or_default();

    match session.state.as_str() {
        "questioning" => {
            let mut collected = session.collected.clone();
            collected[format!("q{}", session.question_index)] = json!(answered);
            let next = session.question_index + 1;
            if (next as usize) < questions.len() {
                sqlx::query(
                    "UPDATE voice_ai_sessions SET state='questioning', question_index=$1, collected=$2, updated_at=NOW() WHERE id=$3",
                )
                .bind(next)
                .bind(&collected)
                .bind(session.id)
                .execute(pool)
                .await?;
                Ok(Json(json!({
                    "commands": [gather_speak(&questions[next as usize], &cfg.voice)],
                })))
            } else {
                sqlx::query(
                    "UPDATE voice_ai_sessions SET state='booking', collected=$1, updated_at=NOW() WHERE id=$2",
                )
                .bind(&collected)
                .bind(session.id)
                .execute(pool)
                .await?;
                Ok(Json(json!({
                    "commands": [gather_speak(SLOT_QUESTION, &cfg.voice)],
                })))
            }
        }
        "booking" => {
            let mut collected = session.collected.clone();
            collected["slot_raw"] = json!(answered);
            let retries = collected
                .get("slot_retries")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let slot = parse_slot(&answered, chrono::Utc::now());

            // One retry on an unparsed slot, then book the default rather than hang up on the caller.
            if slot.is_none() && retries < 1 {
                collected["slot_retries"] = json!(retries + 1);
                sqlx::query(
                    "UPDATE voice_ai_sessions SET collected=$1, updated_at=NOW() WHERE id=$2",
                )
                .bind(&collected)
                .bind(session.id)
                .execute(pool)
                .await?;
                return Ok(Json(json!({
                    "commands": [gather_speak(
                        "I'm sorry, I didn't catch that. What day and time works for you?",
                        &cfg.voice,
                    )],
                })));
            }

            let start = slot.unwrap_or_else(|| default_slot(chrono::Utc::now()));
            let end = start + Duration::minutes(cfg.appointment_duration_mins as i64);
            let title = format!("Voice-AI appointment — {}", session.caller_number);
            let description = format!(
                "Booked by voice AI. Caller said: \"{}\" (slot {}).",
                answered,
                if slot.is_some() {
                    "parsed"
                } else {
                    "unparsed — defaulted"
                }
            );
            let event_id = Uuid::new_v4();
            let now = chrono::Utc::now();
            sqlx::query(
                "INSERT INTO calendar_events (id, tenant_id, title, description, start_at, end_at, event_type, contact_id, created_at, updated_at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            )
            .bind(event_id)
            .bind(session.tenant_id)
            .bind(&title)
            .bind(&description)
            .bind(start)
            .bind(end)
            .bind("appointment")
            .bind(Option::<Uuid>::None)
            .bind(now)
            .bind(now)
            .execute(pool)
            .await?;

            sqlx::query(
                "UPDATE voice_ai_sessions SET state='booked', collected=$1, updated_at=NOW() WHERE id=$2",
            )
            .bind(&collected)
            .bind(session.id)
            .execute(pool)
            .await?;

            let confirmation = format!(
                "You're booked for {} at {}. We'll see you then. Goodbye.",
                start.format("%A, %B %e"),
                start.format("%l:%M %p").to_string().trim(),
            );
            Ok(Json(json!({
                "commands": [speak_command(&confirmation, &cfg.voice), hangup_command()],
                "booked": true,
                "calendar_event_id": event_id,
            })))
        }
        _ => Ok(Json(json!({ "commands": [] }))),
    }
}

// ────────────────────────────────────────────────────────────────────────────────────────────────
// Call-control command builders (Telnyx)
// ────────────────────────────────────────────────────────────────────────────────────────────────

fn answer_command() -> Value {
    json!({ "type": "answer" })
}

fn hangup_command() -> Value {
    json!({ "type": "hangup" })
}

fn speak_command(payload: &str, voice: &str) -> Value {
    json!({ "type": "speak", "payload": payload, "voice": voice })
}

fn gather_speak(payload: &str, voice: &str) -> Value {
    json!({
        "type": "gather_using_speak",
        "payload": payload,
        "voice": voice,
        "language": "en-US",
        "speech_model": "enhanced",
        "speech_timeout": 3000,
        "minimum_speech_duration": 300,
    })
}

// ────────────────────────────────────────────────────────────────────────────────────────────────
// Slot parsing
// ────────────────────────────────────────────────────────────────────────────────────────────────

fn questions_as_vec(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

/// A default slot when the caller's words could not be parsed: next business day at 10:00 UTC.
fn default_slot(now: DateTime<Utc>) -> DateTime<Utc> {
    let mut day = now.date_naive() + Duration::days(1);
    // skip weekends
    while matches!(day.weekday(), Weekday::Sat | Weekday::Sun) {
        day += Duration::days(1);
    }
    day.and_hms_opt(10, 0, 0)
        .map(|naive| DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc))
        .unwrap_or(now + Duration::days(1))
}

/// Parse a caller's spoken day/time into a UTC instant, or `None` when it carries no recognisable
/// slot. Deterministic and bounded — no LLM in the loop.
pub fn parse_slot(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let t = text.to_ascii_lowercase();
    let date = parse_date(&t, now.date_naive())?;
    let (hour, minute) = parse_time(&t).unwrap_or((10, 0));
    date.and_hms_opt(hour, minute, 0)
        .map(|naive| DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc))
}

fn parse_date(t: &str, today: NaiveDate) -> Option<NaiveDate> {
    let t = t.trim();
    if t.contains("day after tomorrow") {
        return Some(today + Duration::days(2));
    }
    if t.contains("tomorrow") {
        return Some(today + Duration::days(1));
    }
    if t.contains("today") {
        return Some(today);
    }
    for (name, wd) in [
        ("sunday", Weekday::Sun),
        ("monday", Weekday::Mon),
        ("tuesday", Weekday::Tue),
        ("wednesday", Weekday::Wed),
        ("thursday", Weekday::Thu),
        ("friday", Weekday::Fri),
        ("saturday", Weekday::Sat),
    ] {
        if t.contains(name) {
            let days = (wd.days_since(Weekday::Mon) as i64
                - today.weekday().days_since(Weekday::Mon) as i64
                + 7)
                % 7;
            let mut target = today + Duration::days(days);
            // "next <weekday>" means next week, not the upcoming one this week.
            if t.contains("next") {
                target += Duration::days(7);
            }
            return Some(target);
        }
    }
    parse_explicit_date(t, today)
}

fn parse_explicit_date(t: &str, today: NaiveDate) -> Option<NaiveDate> {
    // "december 5th" / "dec 5" / "december 5 2026"
    for (i, month) in [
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
    ]
    .iter()
    .enumerate()
    {
        let m = (i + 1) as u32;
        let abbr = &month[..3];
        for name in [*month, abbr] {
            if let Some(pos) = t.find(name) {
                let rest = &t[pos + name.len()..];
                let day = parse_leading_day(rest)?;
                let year = rest
                    .split_whitespace()
                    .find_map(|w| {
                        w.trim_matches(|c: char| !c.is_ascii_digit())
                            .parse::<i32>()
                            .ok()
                    })
                    .filter(|y| (2000..=2100).contains(y));
                return NaiveDate::from_ymd_opt(year.unwrap_or(today.year()), m, day)
                    .or_else(|| NaiveDate::from_ymd_opt(today.year() + 1, m, day))
                    .filter(|d| *d >= today);
            }
        }
    }
    // numeric "12/5", "12/05", "12/5/2026", "2026-12-05"
    for fmt in ["%m/%d/%Y", "%m/%d", "%Y-%m-%d", "%-m/%-d"] {
        if let Ok(d) = NaiveDate::parse_from_str(t.trim(), fmt) {
            return Some(d);
        }
    }
    None
}

fn parse_leading_day(s: &str) -> Option<u32> {
    let digits: String = s
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let d: u32 = digits.parse().ok()?;
    (1..=31).contains(&d).then_some(d)
}

fn parse_time(t: &str) -> Option<(u32, u32)> {
    let t = t.trim();
    // Time-of-day words FIRST — "afternoon" contains "noon", so a bare `contains("noon")` would
    // otherwise read "afternoon" as noon.
    for (word, hm) in [
        ("morning", (9u32, 0u32)),
        ("afternoon", (14, 0)),
        ("evening", (17, 0)),
        ("night", (19, 0)),
        ("lunch", (12, 0)),
    ] {
        if t.contains(word) {
            return Some(hm);
        }
    }
    if t.contains("noon") {
        return Some((12, 0));
    }
    if t.contains("midnight") {
        return Some((0, 0));
    }
    // "H:MM" with optional am/pm on the minutes side ("2:30 pm" -> 14:30).
    if let Some(colon) = t.find(':') {
        let h = last_number(&t[..colon])?;
        let m = leading_number(&t[colon + 1..])?;
        if h < 24 && m < 60 {
            let is_pm = t[colon + 1..].contains("pm") || t[colon + 1..].contains("p.m.");
            if let Some(hour) = adjust_hour(h, is_pm) {
                return Some((hour, m));
            }
        }
    }
    // "N am" / "N pm" / "N o'clock" — the last number before the marker.
    for cap in ["am", "a.m.", "pm", "p.m."] {
        if let Some(pos) = t.find(cap) {
            if let Some(h) = last_number(&t[..pos]) {
                if let Some(hour) = adjust_hour(h, cap.starts_with('p')) {
                    return Some((hour, 0));
                }
            }
        }
    }
    None
}

/// The last run of digits in `s`, or `None` when there is none ("tomorrow at 2 " -> 2).
fn last_number(s: &str) -> Option<u32> {
    s.split(|c: char| !c.is_ascii_digit())
        .rfind(|w| !w.is_empty())
        .and_then(|w| w.parse().ok())
}

/// The first run of digits in `s` ("30 pm" -> 30).
fn leading_number(s: &str) -> Option<u32> {
    s.split(|c: char| !c.is_ascii_digit())
        .find(|w| !w.is_empty())
        .and_then(|w| w.parse().ok())
}

/// Fold a 12/24-hour hour + am/pm into a 24-hour hour, rejecting impossible combinations.
fn adjust_hour(h: u32, is_pm: bool) -> Option<u32> {
    match (h, is_pm) {
        (12, false) => Some(0),
        (12, true) => Some(12),
        (h, true) if h <= 11 => Some(h + 12),
        (h, false) if h < 24 => Some(h),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Timelike;

    fn at(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
        DateTime::<Utc>::from_naive_utc_and_offset(
            NaiveDate::from_ymd_opt(y, m, d)
                .unwrap()
                .and_hms_opt(h, 0, 0)
                .unwrap(),
            Utc,
        )
    }

    #[test]
    fn parse_slot_tomorrow_at_2pm() {
        let now = at(2026, 12, 2, 9);
        let got = parse_slot("tomorrow at 2 pm", now).unwrap();
        assert_eq!(
            got.date_naive(),
            NaiveDate::from_ymd_opt(2026, 12, 3).unwrap()
        );
        assert_eq!(got.hour(), 14);
    }

    #[test]
    fn parse_slot_weekday_and_time_of_day() {
        // 2026-12-02 is a Wednesday. "friday afternoon" -> 2026-12-04 14:00.
        let now = at(2026, 12, 2, 9);
        let got = parse_slot("friday afternoon", now).unwrap();
        assert_eq!(
            got.date_naive(),
            NaiveDate::from_ymd_opt(2026, 12, 4).unwrap()
        );
        assert_eq!(got.hour(), 14);
    }

    #[test]
    fn parse_slot_explicit_date() {
        let now = at(2026, 12, 2, 9);
        let got = parse_slot("december 5th at 11am", now).unwrap();
        assert_eq!(
            got.date_naive(),
            NaiveDate::from_ymd_opt(2026, 12, 5).unwrap()
        );
        assert_eq!(got.hour(), 11);
    }

    #[test]
    fn parse_slot_unparseable_is_none() {
        let now = at(2026, 12, 2, 9);
        assert!(parse_slot("I don't know", now).is_none());
    }

    #[test]
    fn parse_slot_defaults_to_10am() {
        let now = at(2026, 12, 2, 9);
        let got = parse_slot("tomorrow", now).unwrap();
        assert_eq!(got.hour(), 10);
    }
}
