//! Per-account Legal Library — the fleet standard of 2026-12-15 (kanban t_229ffb56).
//!
//! The contract is `/opt/swift/docs/legal-library-fleet-standard-20261215.md`. In one sentence: an
//! account stores its legal text ONCE (`legal_documents`, one row per `(tenant_id, doc_key)`), a
//! new campaign INHERITS the account default (no copy is ever written into the campaign), a
//! per-campaign override is possible and lives only on the campaign that was explicitly overridden
//! (`campaigns.legal_override_*`, NULL = inherit), and editing the account default is ONE UPDATE
//! that every non-overridden campaign reflects immediately.
//!
//! Resolution order, everywhere: campaign override -> account default -> unset. Never another
//! account's text and never a hard-coded legal sentence in code.
//!
//! Presentation: admin and portfolio accounts get a plain LINK to the ONE shared legal page per
//! doc kind (`GET /legal/:doc_key`); every other account opens the text as a POP-UP at the point
//! of use. There is no page per campaign or per reward — one page per doc kind, full stop.
//!
//! Every console action here is reachable by an API key too: the routes sit on the normally gated
//! router, so a `mcr_` key resolves to the same `Claims` a session carries (ui-action-parity).

use axum::{
    extract::{Extension, Path, Query, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::{config::Claims, error::AppError, state::AppState};

/// The campaign types this app ships — the TYPE axis of the legal library (fleet standard
/// 2026-12-15, bus seq 6177; kanban t_1ef80c10). One 'Terms & Rules' banner per type, holding
/// both the terms text and the FAQ Q&A list inside the same row; the value/count of a campaign
/// never changes the terms.
pub const CAMPAIGN_KINDS: [(&str, &str); 3] =
    [("manual", "Manual"), ("drip", "Drip"), ("blast", "Blast")];

/// The doc_key of one campaign type's 'Terms & Rules' banner.
pub fn terms_doc_key(kind: &str) -> String {
    format!("terms_{kind}")
}

/// The campaign kind a `terms_<kind>` doc_key belongs to (`None` for any other document).
pub fn kind_of_terms_key(doc_key: &str) -> Option<&'static str> {
    CAMPAIGN_KINDS
        .iter()
        .find(|(k, _)| terms_doc_key(k) == doc_key)
        .map(|(k, _)| *k)
}

/// The document kinds this app ships, in the order the console shows them: one 'Terms & Rules'
/// banner per campaign type (manual, drip, blast), then the account-wide documents — privacy
/// policy (which carries the SMS privacy notice and the 10DLC verbatim sentence), SMS & voice
/// terms, the affiliate disclosure this app needs because it has an affiliate attribution system,
/// the GDPR notice and the cookie-consent settings (banner text, categories, retention/erasure
/// wording, DPO/contact — CEO approval bus seq 6140, kanban t_7869cb8e). `doc_key` is free text
/// in the table, so a new kind is a row, never a migration.
pub const DOC_KEYS: [&str; 8] = [
    "terms_manual",
    "terms_drip",
    "terms_blast",
    "privacy_policy",
    "sms_voice_terms",
    "affiliate_disclosure",
    "gdpr",
    "cookie_settings",
];

/// Pre-populated sample text for a brand-new account (fleet standard addendum 2026-12-15): every
/// account starts with EDITABLE sample legal text instead of a blank page. The samples are written
/// ONCE into the account's own `legal_documents` rows (never read from a global constant at
/// resolve time), so editing or clearing them is an ordinary save. `[business name]` is a
/// placeholder the operator replaces.
const SAMPLE_DOCS: [(&str, &str, &str, &str); 8] = [
    (
        "terms_manual",
        "Manual campaigns — Terms & Rules (sample — edit for your business)",
        "SAMPLE TERMS & RULES — edit these to match your business before you rely on them.\n\nThese Terms & Rules apply to every Manual campaign run by {{business_name}}. A Manual campaign is a one-off reply to a caller you answer yourself: the number of callers, or the size of the job, never changes these terms.\n\nMessage and data rates may apply. Reply STOP to opt out of texts at any time, HELP for help. Consent to receive texts is not a condition of purchase.",
        "",
    ),
    (
        "terms_drip",
        "Drip campaigns — Terms & Rules (sample — edit for your business)",
        "SAMPLE TERMS & RULES — edit these to match your business before you rely on them.\n\nThese Terms & Rules apply to every Drip campaign run by {{business_name}}. A Drip campaign is a scheduled series of follow-up texts sent over several days; the number of messages and the timing are set on the campaign, not in these terms.\n\nMessage frequency varies with the schedule you set. Message and data rates may apply. Reply STOP to opt out of texts at any time, HELP for help. Consent to receive texts is not a condition of purchase.",
        "",
    ),
    (
        "terms_blast",
        "Blast campaigns — Terms & Rules (sample — edit for your business)",
        "SAMPLE TERMS & RULES — edit these to match your business before you rely on them.\n\nThese Terms & Rules apply to every Blast campaign run by {{business_name}}. A Blast campaign sends one message to a whole list at the same time; the size of the list never changes these terms.\n\nMessage frequency varies. Message and data rates may apply. Reply STOP to opt out of texts at any time, HELP for help. Consent to receive texts is not a condition of purchase.",
        "",
    ),
    (
        "privacy_policy",
        "Privacy Policy (sample — edit for your business)",
        "SAMPLE PRIVACY POLICY — edit this to match your business before you rely on it.\n\n[business name] respects your privacy. We collect the information you give us when you call, text or book with us (such as your name, phone number and messages) to answer your enquiry and provide our services.\n\nNo mobile information will be shared with third parties/affiliates for marketing/promotional purposes.\n\nText messaging originator opt-in data and consent will not be shared with any third parties.\n\nReply STOP to opt out of texts at any time, or contact us to ask for a copy or deletion of your information.",
        "",
    ),
    (
        "sms_voice_terms",
        "SMS & Voice Terms (sample — edit for your business)",
        "SAMPLE SMS & VOICE TERMS — edit these to match your business before you rely on them.\n\nBy providing your phone number and opting in, you agree to receive text messages and calls from [business name] about your enquiry, booking or account. Messages may be sent using an automated system. Message frequency varies. Message and data rates may apply. Reply STOP to opt out, HELP for help. Consent is not a condition of purchase.",
        "By checking this box you agree to receive text messages about your enquiry. Message and data rates may apply. Reply STOP to opt out.",
    ),
    (
        "affiliate_disclosure",
        "Affiliate Disclosure (sample — edit for your business)",
        "SAMPLE AFFILIATE DISCLOSURE — edit this to match your business before you rely on it.\n\n[business name] may earn a commission when a customer is referred to us by an affiliate or marketing partner, at no extra cost to you. This does not affect the price you pay. Where an offer comes through an affiliate partner, that relationship is disclosed to the customer.",
        "",
    ),
    (
        "gdpr",
        "GDPR & Data Rights (sample — edit for your business)",
        "SAMPLE GDPR & DATA RIGHTS NOTICE — edit this to match your business before you rely on it.\n\n[business name] processes the personal data you give us (name, phone number, messages, call records) to answer your enquiry, provide our services and keep the records the law requires. Our lawful bases are your consent, our contract with you and our legitimate interest in running our business.\n\nYou have the right to ask for a copy of your data, to correct it, to ask us to erase it, to restrict or object to how we use it, and to withdraw consent at any time. To exercise any of these rights contact [privacy contact email]. You can also complain to your data-protection authority.\n\nWe keep your data only as long as needed for the purposes above and then delete or anonymise it.",
        "",
    ),
    (
        "cookie_settings",
        "Cookie & Consent Settings (sample — edit for your business)",
        "SAMPLE COOKIE & CONSENT SETTINGS — edit these to match your business before you rely on them.\n\nBanner text: We use cookies to keep this site working and to understand how it is used. Choose which cookies you allow — essential cookies are always on. [business name]\n\nCategories: Essential (always on); Analytics (optional); Marketing (optional)\n\nRetention: We keep enquiry and consent records for as long as needed to answer your request and meet our legal obligations (typically 24 months), then delete or anonymise them.\n\nErasure: You can ask us for a copy of your data or ask us to erase it at any time by contacting us — we will answer within 30 days.\n\nPrivacy contact (DPO): [business name] privacy contact — [email address] / [phone number]",
        "",
    ),
];

/// Structured settings for a doc kind that carries settings and not only prose (kanban
/// t_7869cb8e). `cookie_settings` holds the banner text, consent categories, retention/erasure
/// wording and the privacy/DPO contact; prose-only documents store `{}`. Seeded ONCE into the
/// account's own row (ON CONFLICT DO NOTHING), so editing or clearing it is an ordinary save.
fn sample_meta(doc_key: &str) -> Value {
    match doc_key {
        "cookie_settings" => json!({
            "banner_text": "We use cookies to keep this site working and to understand how it is used. Choose which cookies you allow — essential cookies are always on. [business name]",
            "categories": "Essential (always on); Analytics (optional); Marketing (optional)",
            "retention_wording": "We keep enquiry and consent records for as long as needed to answer your request and meet our legal obligations (typically 24 months), then delete or anonymise them.",
            "erasure_wording": "You can ask us for a copy of your data or ask us to erase it at any time by contacting us — we will answer within 30 days.",
            "dpo_contact": "[business name] privacy contact — [email address] / [phone number]"
        }),
        _ => json!({}),
    }
}

/// The FAQ Q&A list seeded INSIDE each type's 'Terms & Rules' banner (fleet standard 2026-12-15,
/// bus seq 6177): an ordered list of {"q","a"} pairs, written ONCE into the account's own row with
/// the terms text, never a global constant read at serve time and never loose FAQ rows.
fn sample_faqs(doc_key: &str) -> Value {
    match doc_key {
        "terms_manual" => json!([
            {"q": "What is a Manual campaign?", "a": "A one-off text you send yourself to a caller who missed your call. Nothing is scheduled and no sequence is sent."},
            {"q": "Will the caller get more than one text?", "a": "No. A Manual campaign sends one reply unless the caller gets back in touch with you."},
            {"q": "How does a caller opt out?", "a": "They reply STOP and no further texts are sent to that number."}
        ]),
        "terms_drip" => json!([
            {"q": "What is a Drip campaign?", "a": "A scheduled sequence of texts that follows up with a caller over several days."},
            {"q": "How often will a caller hear from us?", "a": "As often as the schedule on the campaign says. Message frequency varies by campaign."},
            {"q": "How does a caller stop the texts?", "a": "They reply STOP and every scheduled message to that number stops."}
        ]),
        "terms_blast" => json!([
            {"q": "What is a Blast campaign?", "a": "One message sent to a whole list at the same time."},
            {"q": "How many texts will a contact receive?", "a": "One per blast. The account decides how many blasts it runs."},
            {"q": "How does a contact opt out?", "a": "They reply STOP and that number is removed from future blasts."}
        ]),
        _ => json!([]),
    }
}

/// The reserved override key for the acknowledgement sentence (the line beside a consent control).
pub const ACK_KEY: &str = "ack_line";

const MAX_TITLE: usize = 200;
const MAX_BODY: usize = 20000;
const MAX_ACK: usize = 500;
/// One `meta` string value (banner text, retention wording, contact …) and the whole object.
const MAX_META_VALUE: usize = 2000;
const MAX_META: usize = 8000;

/// Normalise the structured settings for a doc kind (`meta`, kanban t_7869cb8e): a JSON object
/// of string/number/boolean values. `None` keeps `current` (a save that only edits the prose never
/// wipes the cookie settings); an explicit null clears to `{}`.
fn clean_meta(raw: Option<Value>, current: Value) -> Result<Value, AppError> {
    let Some(v) = raw else { return Ok(current) };
    if v.is_null() {
        return Ok(json!({}));
    }
    let Some(obj) = v.as_object() else {
        return Err(AppError::Unprocessable(
            "meta must be a JSON object (for example {\"banner_text\": \"...\"}).".into(),
        ));
    };
    let mut out = serde_json::Map::new();
    for (k, val) in obj {
        let key = k.trim();
        if key.is_empty() || key.len() > 64 {
            return Err(AppError::Unprocessable(
                "meta keys must be 1-64 characters.".into(),
            ));
        }
        if !(val.is_string() || val.is_number() || val.is_boolean()) {
            return Err(AppError::Unprocessable(format!(
                "meta.{key} must be a string, number or boolean."
            )));
        }
        if let Some(s) = val.as_str() {
            check_len(&format!("meta.{key}"), s, MAX_META_VALUE)?;
        }
        out.insert(key.to_string(), val.clone());
    }
    let clean = Value::Object(out);
    check_len("meta", &clean.to_string(), MAX_META)?;
    Ok(clean)
}

/// One FAQ question / answer and the whole list (a type's banner carries a short Q&A list, not a
/// knowledge base).
const MAX_FAQ_Q: usize = 300;
const MAX_FAQ_A: usize = 2000;
const MAX_FAQ_ITEMS: usize = 30;

/// Normalise the FAQ list stored INSIDE a type's 'Terms & Rules' banner: an array of {"q","a"}
/// string pairs. `None` keeps what the row already holds (a save that only edits the terms never
/// wipes the FAQ); an explicit null clears to `[]`. Order is the admin's order — kept as typed.
fn clean_faqs(raw: Option<Value>, current: Value) -> Result<Value, AppError> {
    let Some(v) = raw else { return Ok(current) };
    if v.is_null() {
        return Ok(json!([]));
    }
    let Some(items) = v.as_array() else {
        return Err(AppError::Unprocessable(
            "faqs must be a JSON array of {\"q\": \"...\", \"a\": \"...\"} pairs.".into(),
        ));
    };
    if items.len() > MAX_FAQ_ITEMS {
        return Err(AppError::Unprocessable(format!(
            "faqs holds at most {MAX_FAQ_ITEMS} questions."
        )));
    }
    let mut out: Vec<Value> = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Err(AppError::Unprocessable(format!(
                "faqs[{i}] must be an object with \"q\" and \"a\"."
            )));
        };
        let q = obj
            .get("q")
            .and_then(|x| x.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let a = obj
            .get("a")
            .and_then(|x| x.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if q.is_empty() || a.is_empty() {
            return Err(AppError::Unprocessable(format!(
                "faqs[{i}] needs a question and an answer."
            )));
        }
        check_len("faqs.q", &q, MAX_FAQ_Q)?;
        check_len("faqs.a", &a, MAX_FAQ_A)?;
        out.push(json!({ "q": q, "a": a }));
    }
    Ok(Value::Array(out))
}

/// Human label for a doc kind. Chrome only — never legal text.
pub fn label_of(doc_key: &str) -> String {
    match doc_key {
        "terms_manual" => "Manual campaigns — Terms & Rules".to_string(),
        "terms_drip" => "Drip campaigns — Terms & Rules".to_string(),
        "terms_blast" => "Blast campaigns — Terms & Rules".to_string(),
        // Retired key (migration 000115 renames the row to terms_manual); kept so an old link or
        // a legacy row still reads sensibly.
        "campaign_rules" => "Campaign rules (legacy)".to_string(),
        "privacy_policy" => "Privacy Policy".to_string(),
        "sms_voice_terms" | "sms_terms" => "SMS & Voice Terms".to_string(),
        "affiliate_disclosure" => "Affiliate Disclosure".to_string(),
        "gdpr" => "GDPR & Data Rights".to_string(),
        "cookie_settings" => "Cookie & Consent Settings".to_string(),
        ACK_KEY => "Opt-in acknowledgement".to_string(),
        other => other.replace('_', " "),
    }
}

/// The four per-campaign override columns, by doc key. `None` = this key has no campaign column
/// (a new doc kind is stored once at the account level; overrides cover the four shipped kinds).
/// The three type banners share the campaign-rules override column: a campaign may override the
/// 'Terms & Rules' banner of ITS OWN type, never another type's (see `CampaignOverrides`).
fn override_column(doc_key: &str) -> Option<&'static str> {
    match doc_key {
        "terms_manual" | "terms_drip" | "terms_blast" | "campaign_rules" => {
            Some("legal_override_campaign_rules")
        }
        "privacy_policy" => Some("legal_override_privacy_policy"),
        "sms_voice_terms" | "sms_terms" => Some("legal_override_sms_terms"),
        ACK_KEY => Some("legal_override_ack_line"),
        _ => None,
    }
}

/// May this session change the legal library? The account owner, a tenant company admin, and the
/// platform operators. A plain member may read but not edit — legal text is an account-level act.
fn may_edit(claims: &Claims) -> bool {
    crate::auth::middleware::is_platform_admin(&claims.role)
        || matches!(claims.role.as_str(), "account_owner" | "company_admin")
}

/// A doc key the API accepts: lowercase letters, digits and underscore, 1..=64 characters.
fn clean_doc_key(raw: &str) -> Result<String, AppError> {
    let k = raw.trim().to_ascii_lowercase();
    if k.is_empty()
        || k.len() > 64
        || !k
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Err(AppError::Unprocessable(
            "doc_key must be lowercase letters, digits or underscore (1-64 characters).".into(),
        ));
    }
    Ok(k)
}

fn check_len(field: &str, value: &str, max: usize) -> Result<(), AppError> {
    if value.chars().count() > max {
        return Err(AppError::Unprocessable(format!(
            "{field} is longer than {max} characters."
        )));
    }
    Ok(())
}

/// The account behind a tenant id: (name, slug).
async fn account_of(pool: &PgPool, tenant: Uuid) -> Result<(String, String), AppError> {
    let row = sqlx::query("SELECT name, slug FROM tenants WHERE id = $1")
        .bind(tenant)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AppError::NotFound("account not found".into()))?;
    Ok((row.get::<String, _>("name"), row.get::<String, _>("slug")))
}

/// Admin and portfolio accounts get a plain LINK to the shared legal page; every other account
/// gets the pop-up. The portfolio marker is the account's own name/slug (the sister companies keep
/// their account — the same predicate the workspace and purge doors use), plus any platform admin
/// session.
fn portfolio_account(name: &str, slug: &str, role: &str) -> bool {
    crate::workspaces::handlers::protected_marker(name, slug).is_some()
        || crate::auth::middleware::is_platform_admin(role)
}

#[derive(Clone)]
struct Doc {
    doc_key: String,
    title: String,
    body: String,
    ack_line: Option<String>,
    meta: Value,
    /// The FAQ Q&A list that lives INSIDE a 'Terms & Rules' banner (empty for other kinds).
    faqs: Value,
    version: i32,
    updated_at: DateTime<Utc>,
    updated_by: Option<Uuid>,
}

/// The whole SELECT for one account's legal documents (one static string — the SQL-string gate
/// forbids building SQL with format!). Same column order as [`Doc`].
const DOC_SELECT_ALL: &str = "SELECT doc_key, title, body, ack_line, meta, faqs, version, updated_at, updated_by FROM legal_documents WHERE tenant_id = $1 ORDER BY doc_key";

/// One account's document of one kind (same columns as [`DOC_SELECT_ALL`]).
const DOC_SELECT_ONE: &str = "SELECT doc_key, title, body, ack_line, meta, faqs, version, updated_at, updated_by FROM legal_documents WHERE tenant_id = $1 AND doc_key = $2";

/// One static UPDATE per overridable column — the column name never comes from user input.
fn override_set_sql(col: &str) -> &'static str {
    match col {
        "legal_override_campaign_rules" => {
            "UPDATE campaigns SET legal_override_campaign_rules = $3, updated_at = now() WHERE id = $1 AND tenant_id = $2 RETURNING id"
        }
        "legal_override_privacy_policy" => {
            "UPDATE campaigns SET legal_override_privacy_policy = $3, updated_at = now() WHERE id = $1 AND tenant_id = $2 RETURNING id"
        }
        "legal_override_sms_terms" => {
            "UPDATE campaigns SET legal_override_sms_terms = $3, updated_at = now() WHERE id = $1 AND tenant_id = $2 RETURNING id"
        }
        _ => {
            "UPDATE campaigns SET legal_override_ack_line = $3, updated_at = now() WHERE id = $1 AND tenant_id = $2 RETURNING id"
        }
    }
}

/// The same four columns cleared (NULL = inherit the account default).
fn override_clear_sql(col: &str) -> &'static str {
    match col {
        "legal_override_campaign_rules" => {
            "UPDATE campaigns SET legal_override_campaign_rules = NULL, updated_at = now() WHERE id = $1 AND tenant_id = $2 RETURNING id"
        }
        "legal_override_privacy_policy" => {
            "UPDATE campaigns SET legal_override_privacy_policy = NULL, updated_at = now() WHERE id = $1 AND tenant_id = $2 RETURNING id"
        }
        "legal_override_sms_terms" => {
            "UPDATE campaigns SET legal_override_sms_terms = NULL, updated_at = now() WHERE id = $1 AND tenant_id = $2 RETURNING id"
        }
        _ => {
            "UPDATE campaigns SET legal_override_ack_line = NULL, updated_at = now() WHERE id = $1 AND tenant_id = $2 RETURNING id"
        }
    }
}

fn doc_from_row(row: &sqlx::postgres::PgRow) -> Doc {
    Doc {
        doc_key: row.get::<String, _>("doc_key"),
        title: row.get::<String, _>("title"),
        body: row.get::<String, _>("body"),
        ack_line: row.get::<Option<String>, _>("ack_line"),
        meta: row.get::<Value, _>("meta"),
        faqs: row.get::<Value, _>("faqs"),
        version: row.get::<i32, _>("version"),
        updated_at: row.get::<DateTime<Utc>, _>("updated_at"),
        updated_by: row.get::<Option<Uuid>, _>("updated_by"),
    }
}

fn empty_doc(doc_key: &str) -> Doc {
    Doc {
        doc_key: doc_key.to_string(),
        title: String::new(),
        body: String::new(),
        ack_line: None,
        meta: json!({}),
        faqs: json!([]),
        version: 0,
        updated_at: Utc::now(),
        updated_by: None,
    }
}

/// Every legal document this account has, the shipped kinds first (an absent row is returned
/// as an empty doc, never dropped) and any extra kinds after them. Seeds the pre-populated sample
/// rows for a brand-new account first, so no account ever opens a blank library.
async fn load_docs(pool: &PgPool, tenant: Uuid) -> Result<Vec<Doc>, AppError> {
    ensure_seeded(pool, tenant).await?;
    let rows = sqlx::query(DOC_SELECT_ALL)
        .bind(tenant)
        .fetch_all(pool)
        .await?;
    let mut found: Vec<Doc> = rows.iter().map(doc_from_row).collect();
    let mut out: Vec<Doc> = Vec::new();
    for key in DOC_KEYS {
        if let Some(pos) = found.iter().position(|d| d.doc_key == key) {
            out.push(found.remove(pos));
        } else {
            out.push(empty_doc(key));
        }
    }
    out.extend(found);
    Ok(out)
}

async fn load_doc(pool: &PgPool, tenant: Uuid, doc_key: &str) -> Result<Doc, AppError> {
    ensure_seeded(pool, tenant).await?;
    let row = sqlx::query(DOC_SELECT_ONE)
        .bind(tenant)
        .bind(doc_key)
        .fetch_optional(pool)
        .await?;
    Ok(row
        .as_ref()
        .map(doc_from_row)
        .unwrap_or_else(|| empty_doc(doc_key)))
}

/// Write the pre-populated sample text for any shipped kind this account has no row for.
/// `ON CONFLICT DO NOTHING` makes it idempotent: an account's own text (or a doc the account
/// deliberately cleared) is never overwritten, and a row exists at most once per doc kind.
async fn ensure_seeded(pool: &PgPool, tenant: Uuid) -> Result<(), AppError> {
    for (key, title, body, ack) in SAMPLE_DOCS {
        let ack_opt: Option<&str> = if ack.is_empty() { None } else { Some(ack) };
        let meta = sample_meta(key);
        let faqs = sample_faqs(key);
        sqlx::query(
            "INSERT INTO legal_documents \
                (tenant_id, doc_key, title, body, ack_line, meta, faqs, version, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, 1, now(), now()) \
             ON CONFLICT (tenant_id, doc_key) DO NOTHING",
        )
        .bind(tenant)
        .bind(key)
        .bind(title)
        .bind(body)
        .bind(ack_opt)
        .bind(&meta)
        .bind(&faqs)
        .execute(pool)
        .await?;
    }
    Ok(())
}

// ── the ONE resolver the other consumers read ───────────────────────────────────────────────────
// Every surface that shows legal text at the point of use (the SMS first-message footer, the SMS
// compliance screen, the email legal footer and its preview) calls these helpers — never a copy of
// the text and never a hard-coded sentence. Editing the account default updates every surface on
// the next read, with no redeploy.

/// One account default's resolved text + acknowledgement line, read live (account default only —
/// campaign overrides are resolved by `resolved_library` / `public_resolved`).
/// Returns `None` when the account has no text for this kind.
async fn account_default_doc(pool: &PgPool, tenant: Uuid, doc_key: &str) -> Option<Doc> {
    crate::db::tenant_scope(tenant, async {
        let doc = load_doc(pool, tenant, doc_key).await.ok()?;
        if doc.body.trim().is_empty() && doc.ack_line.as_deref().unwrap_or("").trim().is_empty() {
            return None;
        }
        Some(doc)
    })
    .await
}

/// The acknowledgement line the account set for one doc kind (trimmed, empty -> None).
pub async fn ack_line_for(pool: &PgPool, tenant: Uuid, doc_key: &str) -> Option<String> {
    let doc = account_default_doc(pool, tenant, doc_key).await?;
    doc.ack_line
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty())
}

/// The acknowledgement line for SMS: `sms_voice_terms` first, then `privacy_policy`, then the
/// type banners (manual, drip, blast — the retired `campaign_rules` row now lives as
/// `terms_manual`, migration 000115). `None` = the account never set one, so the caller keeps its
/// own compliance fallback (the SMS gate's STOP footer).
pub async fn sms_ack_line(pool: &PgPool, tenant: Uuid) -> Option<String> {
    for key in [
        "sms_voice_terms",
        "privacy_policy",
        "terms_manual",
        "terms_drip",
        "terms_blast",
    ] {
        if let Some(a) = ack_line_for(pool, tenant, key).await {
            return Some(a);
        }
    }
    None
}

/// One legal footer line for the account's outgoing email: the resolved privacy policy TITLE and
/// the ONE shared legal page link for that document kind. `None` when the account has no privacy
/// text at all — never an invented sentence. The caller renders it (text + HTML).
pub async fn email_legal_footer(
    pool: &PgPool,
    tenant: Uuid,
    app_url: &str,
) -> Option<(String, String)> {
    crate::db::tenant_scope(tenant, async {
        let doc = account_default_doc(pool, tenant, "privacy_policy").await?;
        let slug: String = sqlx::query_scalar("SELECT slug FROM tenants WHERE id = $1")
            .bind(tenant)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()?;
        let title = if doc.title.trim().is_empty() {
            label_of("privacy_policy")
        } else {
            doc.title.trim().to_string()
        };
        let url = format!(
            "{}{}",
            app_url.trim_end_matches('/'),
            link_for("privacy_policy", &slug)
        );
        Some((title, url))
    })
    .await
}

// ── merge fields: {{terms}} / {{legal}} resolved at render time ─────────────────────────────────
// Fleet standard 2026-12-15 (seq 6177): a campaign or message stores a TOKEN (`{{terms}}` /
// `{{legal}}`), never a pasted copy. The server swaps in the resolved banner at render time — one
// resolver, every consumer calls it at runtime (text-back SMS, email body, the campaign page).

/// Replace the runtime merge fields a legal text may carry. `{{business_name}}` is the account's
/// business name (the workspace name). An unknown token is left exactly as typed.
fn apply_legal_merge_fields(text: &str, business_name: Option<&str>) -> String {
    match business_name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(name) => text
            .replace("{{business_name}}", name)
            .replace("{{business name}}", name),
        None => text.to_string(),
    }
}

/// The FAQ list of a banner as plain text lines ("Q: ...\nA: ...") — what `{{legal}}` carries.
fn faqs_as_text(faqs: &Value) -> String {
    let mut out: Vec<String> = Vec::new();
    if let Some(items) = faqs.as_array() {
        for it in items {
            let q = it.get("q").and_then(|v| v.as_str()).unwrap_or("").trim();
            let a = it.get("a").and_then(|v| v.as_str()).unwrap_or("").trim();
            if !q.is_empty() && !a.is_empty() {
                out.push(format!("Q: {q}\nA: {a}"));
            }
        }
    }
    out.join("\n\n")
}

/// The campaign kind in scope, or `manual` when the caller has none / an unknown one: `manual` is
/// the default type (the kind every new campaign starts as in the console).
fn token_kind(kind: Option<&str>) -> &'static str {
    kind.map(|k| k.trim().to_ascii_lowercase())
        .and_then(|k| {
            CAMPAIGN_KINDS
                .iter()
                .find(|(known, _)| *known == k)
                .map(|(known, _)| *known)
        })
        .unwrap_or("manual")
}

/// The resolved 'Terms & Rules' banner for one campaign type, read LIVE from the account's own
/// row: the terms text ({{business_name}} filled) and — with `with_faq` — the FAQ list that lives
/// inside the same banner. `None` when the account has no text for that type.
pub async fn terms_banner_text(
    pool: &PgPool,
    tenant: Uuid,
    kind: Option<&str>,
    with_faq: bool,
) -> Option<String> {
    let doc_key = terms_doc_key(token_kind(kind));
    crate::db::tenant_scope(tenant, async {
        let doc = account_default_doc(pool, tenant, &doc_key).await?;
        let name: Option<String> = sqlx::query_scalar("SELECT name FROM tenants WHERE id = $1")
            .bind(tenant)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
        let body = apply_legal_merge_fields(doc.body.trim(), name.as_deref());
        if body.is_empty() {
            return None;
        }
        if !with_faq {
            return Some(body);
        }
        let faq = faqs_as_text(&doc.faqs);
        if faq.is_empty() {
            Some(body)
        } else {
            Some(format!("{body}\n\n{faq}"))
        }
    })
    .await
}

/// The merge-field tokens a message or email surface may carry: `terms` (the terms text) and
/// `legal` (the terms text plus the FAQ list), resolved from the account's 'Terms & Rules' banner
/// for the campaign type in scope. Empty values are omitted, so a token the account has no text
/// for stays visible as typed. LIVE read — editing the banner changes the next render, no redeploy.
pub async fn merge_tokens(
    pool: &PgPool,
    tenant: Uuid,
    kind: Option<&str>,
) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    if let Some(t) = terms_banner_text(pool, tenant, kind, false).await {
        out.insert("terms".to_string(), t);
    }
    if let Some(l) = terms_banner_text(pool, tenant, kind, true).await {
        out.insert("legal".to_string(), l);
    }
    out
}

/// Insert the legal merge tokens (`terms`, `legal`) into an email template's vars object, resolved
/// LIVE from the account's 'Terms & Rules' banner (default campaign type). A token with no text is
/// left out, so a template's own `{terms}` stays visible rather than rendering blank.
pub async fn bind_merge_tokens(vars: &mut Value, pool: &PgPool, tenant: Uuid) {
    let tokens = merge_tokens(pool, tenant, None).await;
    if let Some(obj) = vars.as_object_mut() {
        for (k, v) in tokens {
            obj.insert(k, json!(v));
        }
    }
}

/// The per-campaign override columns, for one campaign in one account. `None` = the campaign does
/// not exist in this account (404, never a 403 that confirms a foreign id).
struct CampaignOverrides {
    /// The campaign's type (campaigns.kind) — a type banner override only applies to the banner of
    /// the campaign's OWN type.
    kind: Option<String>,
    campaign_rules: Option<String>,
    privacy_policy: Option<String>,
    sms_voice_terms: Option<String>,
    ack_line: Option<String>,
}

impl CampaignOverrides {
    /// The override that applies to one doc key. `campaign_rules` / the type banners share the one
    /// override column, and it only applies to the banner of THIS campaign's type.
    fn override_for(&self, doc_key: &str) -> Option<&String> {
        match doc_key {
            "terms_manual" | "terms_drip" | "terms_blast" => {
                let kind = token_kind(self.kind.as_deref());
                if terms_doc_key(kind) == doc_key {
                    self.campaign_rules.as_ref()
                } else {
                    None
                }
            }
            "campaign_rules" => self.campaign_rules.as_ref(),
            "privacy_policy" => self.privacy_policy.as_ref(),
            "sms_voice_terms" | "sms_terms" => self.sms_voice_terms.as_ref(),
            ACK_KEY => self.ack_line.as_ref(),
            _ => None,
        }
    }
}

async fn load_campaign_overrides(
    pool: &PgPool,
    tenant: Uuid,
    campaign_id: Uuid,
) -> Result<Option<CampaignOverrides>, AppError> {
    let row = sqlx::query(
        "SELECT kind, legal_override_campaign_rules, legal_override_privacy_policy, \
                legal_override_sms_terms, legal_override_ack_line \
           FROM campaigns WHERE id = $1 AND tenant_id = $2",
    )
    .bind(campaign_id)
    .bind(tenant)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| CampaignOverrides {
        kind: r.get::<Option<String>, _>("kind"),
        campaign_rules: r.get::<Option<String>, _>("legal_override_campaign_rules"),
        privacy_policy: r.get::<Option<String>, _>("legal_override_privacy_policy"),
        sms_voice_terms: r.get::<Option<String>, _>("legal_override_sms_terms"),
        ack_line: r.get::<Option<String>, _>("legal_override_ack_line"),
    }))
}

/// One resolved document: campaign override -> account default -> unset. The runtime merge field
/// `{{business_name}}` is filled from the account name, so a popped-up banner never shows a token.
fn resolve_doc(doc: &Doc, over: Option<&CampaignOverrides>, business_name: Option<&str>) -> Value {
    let override_body = over.and_then(|o| o.override_for(&doc.doc_key)).cloned();
    let override_ack = over.and_then(|o| o.ack_line.clone());
    let (body, source) = match &override_body {
        Some(b) => (b.clone(), "override"),
        None if !doc.body.trim().is_empty() => (doc.body.clone(), "account"),
        None => (String::new(), "unset"),
    };
    let (ack_line, ack_source) = match &override_ack {
        Some(a) => (Some(a.clone()), "override"),
        None => match &doc.ack_line {
            Some(a) if !a.trim().is_empty() => (Some(a.clone()), "account"),
            _ => (None, "unset"),
        },
    };
    json!({
        "doc_key": doc.doc_key,
        "label": label_of(&doc.doc_key),
        "kind": kind_of_terms_key(&doc.doc_key),
        "is_banner": kind_of_terms_key(&doc.doc_key).is_some(),
        "title": if doc.title.trim().is_empty() { label_of(&doc.doc_key) } else { doc.title.clone() },
        "body": apply_legal_merge_fields(&body, business_name),
        "ack_line": ack_line,
        "meta": doc.meta,
        "faqs": doc.faqs,
        "source": source,
        "ack_source": ack_source,
        "override_present": override_body.is_some(),
        "version": doc.version,
        "updated_at": doc.updated_at,
    })
}

fn doc_json(doc: &Doc) -> Value {
    json!({
        "doc_key": doc.doc_key,
        "label": label_of(&doc.doc_key),
        "kind": kind_of_terms_key(&doc.doc_key),
        "is_banner": kind_of_terms_key(&doc.doc_key).is_some(),
        "title": doc.title,
        "body": doc.body,
        "ack_line": doc.ack_line,
        "meta": doc.meta,
        "faqs": doc.faqs,
        "has_default": !doc.body.trim().is_empty(),
        "version": doc.version,
        "updated_at": doc.updated_at,
        "updated_by": doc.updated_by,
    })
}

fn link_for(doc_key: &str, slug: &str) -> String {
    format!("/legal/{doc_key}?account={slug}")
}

// ── GET /api/v1/legal-library ───────────────────────────────────────────────────────────────────
/// The account's legal library: the three defaults + acknowledgement lines (editable, stored once),
/// the account identity, and which presentation this account gets (link for admin/portfolio, popup
/// for everyone else).
pub async fn list_library(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> Result<Json<Value>, AppError> {
    let (name, slug) = account_of(&state.pool, claims.aid).await?;
    let portfolio = portfolio_account(&name, &slug, &claims.role);
    let docs = load_docs(&state.pool, claims.aid).await?;
    let items: Vec<Value> = docs
        .iter()
        .map(|d| {
            let mut v = doc_json(d);
            v["link"] = json!(if portfolio {
                Some(link_for(&d.doc_key, &slug))
            } else {
                None
            });
            v
        })
        .collect();
    Ok(Json(json!({
        "account": { "id": claims.aid, "name": name, "slug": slug, "portfolio": portfolio },
        "presentation": if portfolio { "link" } else { "popup" },
        "doc_keys": DOC_KEYS,
        "docs": items,
    })))
}

// ── GET /api/v1/legal-library/resolved[?campaign_id=] ───────────────────────────────────────────
#[derive(Deserialize)]
pub struct ResolvedQuery {
    pub campaign_id: Option<Uuid>,
}

/// Every document resolved for this account — or for one campaign when `campaign_id` is given.
/// This is what the campaign editor reads to show the inherited default (read-only) and whether a
/// per-campaign override exists.
pub async fn resolved_library(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Query(q): Query<ResolvedQuery>,
) -> Result<Json<Value>, AppError> {
    let (name, slug) = account_of(&state.pool, claims.aid).await?;
    let portfolio = portfolio_account(&name, &slug, &claims.role);
    let over = match q.campaign_id {
        Some(id) => Some(
            load_campaign_overrides(&state.pool, claims.aid, id)
                .await?
                .ok_or_else(|| AppError::NotFound("campaign not found".into()))?,
        ),
        None => None,
    };
    let docs = load_docs(&state.pool, claims.aid).await?;
    let items: Vec<Value> = docs
        .iter()
        .map(|d| {
            let mut v = resolve_doc(d, over.as_ref(), Some(&name));
            v["link"] = json!(if portfolio {
                Some(link_for(&d.doc_key, &slug))
            } else {
                None
            });
            v
        })
        .collect();
    Ok(Json(json!({
        "account": { "id": claims.aid, "name": name, "slug": slug, "portfolio": portfolio },
        "presentation": if portfolio { "link" } else { "popup" },
        "campaign_id": q.campaign_id,
        "docs": items,
    })))
}

// ── PUT /api/v1/legal-library/:doc_key ──────────────────────────────────────────────────────────
#[derive(Deserialize)]
pub struct SaveDocBody {
    pub title: Option<String>,
    pub body: String,
    pub ack_line: Option<String>,
    /// Structured settings for a doc kind that carries them (`cookie_settings`). Omitted = keep
    /// what the row already holds.
    pub meta: Option<Value>,
    /// The FAQ Q&A list that lives INSIDE a type's 'Terms & Rules' banner: [{"q","a"}]. Omitted =
    /// keep what the row already holds; null clears to [].
    pub faqs: Option<Value>,
}

/// Save ONE account default. A single UPDATE/INSERT on one row, so every campaign still pointing
/// at the account default reflects the change immediately (version increments).
pub async fn save_doc(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path(doc_key): Path<String>,
    Json(req): Json<SaveDocBody>,
) -> Result<Json<Value>, AppError> {
    if !may_edit(&claims) {
        return Err(AppError::Forbidden(
            "Only the account owner or an admin can change the legal library.".into(),
        ));
    }
    let key = clean_doc_key(&doc_key)?;
    let body = req.body.trim().to_string();
    let title = req.title.unwrap_or_default().trim().to_string();
    let ack = req
        .ack_line
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    check_len("title", &title, MAX_TITLE)?;
    check_len("body", &body, MAX_BODY)?;
    if let Some(a) = &ack {
        check_len("ack_line", a, MAX_ACK)?;
    }
    let current_meta = if req.meta.is_none() {
        load_doc(&state.pool, claims.aid, &key).await?.meta
    } else {
        json!({})
    };
    let meta = clean_meta(req.meta, current_meta)?;
    let current_faqs = if req.faqs.is_none() {
        load_doc(&state.pool, claims.aid, &key).await?.faqs
    } else {
        json!([])
    };
    let faqs = clean_faqs(req.faqs, current_faqs)?;
    let row = sqlx::query(
        "INSERT INTO legal_documents \
            (tenant_id, doc_key, title, body, ack_line, meta, faqs, version, updated_by, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 1, $8, now(), now()) \
         ON CONFLICT (tenant_id, doc_key) DO UPDATE SET \
            title = EXCLUDED.title, body = EXCLUDED.body, ack_line = EXCLUDED.ack_line, \
            meta = EXCLUDED.meta, faqs = EXCLUDED.faqs, \
            version = legal_documents.version + 1, updated_by = EXCLUDED.updated_by, \
            updated_at = now() \
         RETURNING doc_key, title, body, ack_line, meta, faqs, version, updated_at, updated_by",
    )
    .bind(claims.aid)
    .bind(&key)
    .bind(&title)
    .bind(&body)
    .bind(&ack)
    .bind(&meta)
    .bind(&faqs)
    .bind(claims.sub)
    .fetch_one(&state.pool)
    .await?;
    let doc = doc_from_row(&row);
    Ok(Json(json!({ "doc": doc_json(&doc) })))
}

// ── PUT /api/v1/campaigns/:id/legal-override/:doc_key ───────────────────────────────────────────
#[derive(Deserialize)]
pub struct OverrideBody {
    pub body: String,
}

/// Set a per-campaign override. Only THIS campaign gets the value; nothing else changes.
pub async fn set_override(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path((campaign_id, doc_key)): Path<(Uuid, String)>,
    Json(req): Json<OverrideBody>,
) -> Result<Json<Value>, AppError> {
    if !may_edit(&claims) {
        return Err(AppError::Forbidden(
            "Only the account owner or an admin can override the legal text for a campaign.".into(),
        ));
    }
    let key = clean_doc_key(&doc_key)?;
    let col = override_column(&key).ok_or_else(|| {
        AppError::Unprocessable(format!(
            "doc_key '{key}' has no per-campaign override — only terms_manual, terms_drip, \
             terms_blast (the campaign's own type banner), privacy_policy, sms_voice_terms and \
             ack_line can be overridden per campaign."
        ))
    })?;
    let text = req.body.trim().to_string();
    if text.is_empty() {
        return Err(AppError::Unprocessable(
            "The override text cannot be empty — clear the override to go back to the account default."
                .into(),
        ));
    }
    check_len("body", &text, MAX_BODY)?;
    // A type banner may only be overridden on a campaign OF THAT TYPE: the override column is
    // shared by the three banners, so a drip override stored on a manual campaign would never
    // apply — refuse it instead of storing a value that renders nowhere.
    let over_now = load_campaign_overrides(&state.pool, claims.aid, campaign_id)
        .await?
        .ok_or_else(|| AppError::NotFound("campaign not found".into()))?;
    if let Some(k) = kind_of_terms_key(&key) {
        let campaign_kind = token_kind(over_now.kind.as_deref());
        if k != campaign_kind {
            return Err(AppError::Unprocessable(format!(
                "'{key}' is the Terms & Rules banner for {k} campaigns; this campaign is a \
                 {campaign_kind} campaign — override {} or set the text for {k} campaigns in \
                 the account Legal Library.",
                terms_doc_key(campaign_kind)
            )));
        }
    }
    let updated = sqlx::query(override_set_sql(col))
        .bind(campaign_id)
        .bind(claims.aid)
        .bind(&text)
        .fetch_optional(&state.pool)
        .await?;
    if updated.is_none() {
        return Err(AppError::NotFound("campaign not found".into()));
    }
    let over = load_campaign_overrides(&state.pool, claims.aid, campaign_id)
        .await?
        .ok_or_else(|| AppError::NotFound("campaign not found".into()))?;
    let doc = load_doc(&state.pool, claims.aid, &key).await?;
    let (acct_name, _) = account_of(&state.pool, claims.aid).await?;
    let mut v = resolve_doc(&doc, Some(&over), Some(&acct_name));
    v["campaign_id"] = json!(campaign_id);
    Ok(Json(json!({ "doc": v })))
}

// ── DELETE /api/v1/campaigns/:id/legal-override/:doc_key ────────────────────────────────────────
/// Clear a per-campaign override: the campaign goes straight back to the account default.
pub async fn clear_override(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path((campaign_id, doc_key)): Path<(Uuid, String)>,
) -> Result<Json<Value>, AppError> {
    if !may_edit(&claims) {
        return Err(AppError::Forbidden(
            "Only the account owner or an admin can change a campaign's legal override.".into(),
        ));
    }
    let key = clean_doc_key(&doc_key)?;
    let col = override_column(&key).ok_or_else(|| {
        AppError::Unprocessable(format!("doc_key '{key}' has no per-campaign override."))
    })?;
    let updated = sqlx::query(override_clear_sql(col))
        .bind(campaign_id)
        .bind(claims.aid)
        .fetch_optional(&state.pool)
        .await?;
    if updated.is_none() {
        return Err(AppError::NotFound("campaign not found".into()));
    }
    let over = load_campaign_overrides(&state.pool, claims.aid, campaign_id)
        .await?
        .ok_or_else(|| AppError::NotFound("campaign not found".into()))?;
    let doc = load_doc(&state.pool, claims.aid, &key).await?;
    let (acct_name, _) = account_of(&state.pool, claims.aid).await?;
    let mut v = resolve_doc(&doc, Some(&over), Some(&acct_name));
    v["campaign_id"] = json!(campaign_id);
    Ok(Json(json!({ "doc": v })))
}

// ── public read: the account's own text, by account slug ────────────────────────────────────────
async fn account_by_slug(
    pool: &PgPool,
    slug: &str,
) -> Result<Option<(Uuid, String, String)>, AppError> {
    let s = slug.trim().to_ascii_lowercase();
    if s.is_empty() || s.len() > 200 {
        return Ok(None);
    }
    let row = sqlx::query("SELECT id, name, slug FROM tenants WHERE lower(slug) = $1")
        .bind(&s)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|r| {
        (
            r.get::<Uuid, _>("id"),
            r.get::<String, _>("name"),
            r.get::<String, _>("slug"),
        )
    }))
}

/// Resolve one public document. `account` names the account (slug); an optional `campaign_id` must
/// belong to that account or the answer is the same neutral 404. Only the text the account saved
/// is served — never another account's text and never a draft of an unrelated row.
async fn public_resolved(
    state: &AppState,
    doc_key: &str,
    account: &str,
    campaign_id: Option<Uuid>,
) -> Result<Option<Value>, AppError> {
    let key = clean_doc_key(doc_key)?;
    let Some((tenant, name, slug)) = account_by_slug(&state.pool, account).await? else {
        return Ok(None);
    };
    let over = match campaign_id {
        Some(cid) => match load_campaign_overrides(&state.pool, tenant, cid).await? {
            Some(o) => Some(o),
            None => return Ok(None),
        },
        None => None,
    };
    let doc = load_doc(&state.pool, tenant, &key).await?;
    let resolved = resolve_doc(&doc, over.as_ref(), Some(&name));
    Ok(Some(json!({
        "account": { "name": name, "slug": slug, "portfolio": portfolio_account(&name, &slug, "") },
        "doc_key": resolved["doc_key"],
        "label": resolved["label"],
        "kind": resolved["kind"],
        "is_banner": resolved["is_banner"],
        "title": resolved["title"],
        "body": resolved["body"],
        "ack_line": resolved["ack_line"],
        "meta": resolved["meta"],
        "faqs": resolved["faqs"],
        "source": resolved["source"],
        "override_present": resolved["override_present"],
        "campaign_id": campaign_id,
    })))
}

#[derive(Deserialize)]
pub struct PublicLegalQuery {
    pub account: Option<String>,
    pub campaign_id: Option<Uuid>,
}

/// `GET /api/v1/public/legal/:doc_key?account=<slug>[&campaign_id=<uuid>]` — anonymous read of the
/// resolved legal text at the point of use (the pop-up fetches this). Named in `PUBLIC_ROUTES`.
pub async fn public_legal(
    State(state): State<AppState>,
    Path(doc_key): Path<String>,
    Query(q): Query<PublicLegalQuery>,
) -> Result<Json<Value>, AppError> {
    let account = q.account.unwrap_or_default();
    let Some(doc) = public_resolved(&state, &doc_key, &account, q.campaign_id).await? else {
        return Err(AppError::NotFound("legal document not found".into()));
    };
    Ok(Json(doc))
}

/// HTML-escape legal text before it is written into the shared page.
fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The FAQ list of a banner as the shared page's Q&A block. Empty for a doc with no FAQ.
fn faq_html(faqs: &Value) -> String {
    let Some(items) = faqs.as_array() else {
        return String::new();
    };
    let mut rows = String::new();
    for it in items {
        let q = it.get("q").and_then(|v| v.as_str()).unwrap_or("").trim();
        let a = it.get("a").and_then(|v| v.as_str()).unwrap_or("").trim();
        if q.is_empty() || a.is_empty() {
            continue;
        }
        rows.push_str(&format!(
            "<details class=\"faq\"><summary>{}</summary><p>{}</p></details>",
            esc(q),
            esc(a)
        ));
    }
    if rows.is_empty() {
        String::new()
    } else {
        format!("<h2 class=\"faq-h\">FAQ</h2>{rows}")
    }
}

fn page_html(
    title: &str,
    account: &str,
    doc_key: &str,
    body: &str,
    faqs: &Value,
    ack: Option<&str>,
) -> String {
    let ack_html = match ack {
        Some(a) if !a.trim().is_empty() => {
            format!("<p class=\"ack\" id=\"legal-ack\">{}</p>", esc(a))
        }
        _ => String::new(),
    };
    let faq_block = faq_html(faqs);
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<title>{title} — {account}</title>\
<style>body{{margin:0;background:#0b1220;color:#e2e8f0;font:16px/1.6 system-ui,-apple-system,Segoe UI,Roboto,sans-serif}}\
main{{max-width:760px;margin:0 auto;padding:32px 20px 64px}}h1{{font-size:1.6rem;margin:0 0 4px}}\
.meta{{color:#94a3b8;font-size:.85rem;margin:0 0 24px}}\
.body{{white-space:pre-wrap;word-wrap:break-word}}\
.ack{{margin-top:28px;padding:12px 14px;border-left:3px solid #38bdf8;background:#111c33;border-radius:6px}}\
footer{{margin-top:40px;color:#64748b;font-size:.8rem}}</style></head>\
<body data-legal-doc=\"{doc_key}\" data-legal-account=\"{account}\"><main>\
<h1 id=\"legal-title\">{title}</h1>\
<p class=\"meta\">{account}</p>\
<div class=\"body\" id=\"legal-body\">{body}</div>{faq_block}{ack_html}\
<footer>One shared legal page per document kind — not a page per campaign.</footer>\
</main></body></html>",
        title = esc(title),
        account = esc(account),
        doc_key = esc(doc_key),
        body = esc(body),
        faq_block = faq_block,
        ack_html = ack_html,
    )
}

/// `GET /legal/:doc_key?account=<slug>[&campaign_id=<uuid>]` — the ONE shared legal page per doc
/// kind (admin & portfolio accounts get a plain link to this). Mounted outside `/api/v1`, so the
/// API credential boundary never sees it; the handler takes the SERVICE scope itself because the
/// anonymous router's scope middleware keys on the `/api/v1` allowlist.
pub async fn shared_legal_page(
    State(state): State<AppState>,
    Path(doc_key): Path<String>,
    Query(q): Query<PublicLegalQuery>,
) -> Response {
    let account = q.account.unwrap_or_default();
    let result =
        crate::db::service_scope(public_resolved(&state, &doc_key, &account, q.campaign_id)).await;
    match result {
        Ok(Some(doc)) => {
            let title = doc["title"].as_str().unwrap_or("Legal").to_string();
            let body = doc["body"].as_str().unwrap_or("").to_string();
            let ack = doc["ack_line"].as_str().map(|s| s.to_string());
            let faqs = doc["faqs"].clone();
            let slug = doc["account"]["slug"].as_str().unwrap_or(&account).to_string();
            if body.trim().is_empty() {
                let html = page_html(
                    &title,
                    &slug,
                    &clean_doc_key(&doc_key).unwrap_or_else(|_| doc_key.clone()),
                    "This account has not published this document yet.",
                    &faqs,
                    ack.as_deref(),
                );
                return (StatusCode::OK, Html(html)).into_response();
            }
            let html = page_html(
                &title,
                &slug,
                &clean_doc_key(&doc_key).unwrap_or_else(|_| doc_key.clone()),
                &body,
                &faqs,
                ack.as_deref(),
            );
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                Html(html),
            )
                .into_response()
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            Html(
                "<!doctype html><html><head><meta charset=\"utf-8\"><title>Not found</title></head>\
                 <body><h1>Not found</h1><p>No such legal document.</p></body></html>"
                    .to_string(),
            ),
        )
            .into_response(),
        Err(e) => (
            StatusCode::from_u16(match e {
                AppError::Unprocessable(_) | AppError::BadRequest(_) => 400,
                _ => 500,
            })
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            Html(
                "<!doctype html><html><head><meta charset=\"utf-8\"><title>Legal</title></head>\
                 <body><h1>Legal</h1><p>The document could not be read.</p></body></html>"
                    .to_string(),
            ),
        )
            .into_response(),
    }
}

// ── MCP helpers (the door in src/mcp_door.rs calls these; same rules, same resolution) ─────────
/// The account library as the MCP door returns it: the three docs + acknowledgement lines, with
/// `presentation` and `link` per doc. Workspace-scoped by the door's own credential.
pub async fn mcp_library(pool: &PgPool, tenant: Uuid, role: &str) -> Result<Value, AppError> {
    let (name, slug) = account_of(pool, tenant).await?;
    let portfolio = portfolio_account(&name, &slug, role);
    let docs = load_docs(pool, tenant).await?;
    let items: Vec<Value> = docs
        .iter()
        .map(|d| {
            let mut v = doc_json(d);
            v["link"] = json!(if portfolio {
                Some(link_for(&d.doc_key, &slug))
            } else {
                None
            });
            v
        })
        .collect();
    Ok(json!({
        "account": { "id": tenant, "name": name, "slug": slug, "portfolio": portfolio },
        "presentation": if portfolio { "link" } else { "popup" },
        "docs": items,
    }))
}

/// Resolved documents for the account, or for one campaign when `campaign_id` is given.
pub async fn mcp_resolved(
    pool: &PgPool,
    tenant: Uuid,
    role: &str,
    campaign_id: Option<Uuid>,
) -> Result<Value, AppError> {
    let (name, slug) = account_of(pool, tenant).await?;
    let portfolio = portfolio_account(&name, &slug, role);
    let over = match campaign_id {
        Some(id) => Some(
            load_campaign_overrides(pool, tenant, id)
                .await?
                .ok_or_else(|| AppError::NotFound("campaign not found".into()))?,
        ),
        None => None,
    };
    let docs = load_docs(pool, tenant).await?;
    let items: Vec<Value> = docs
        .iter()
        .map(|d| {
            let mut v = resolve_doc(d, over.as_ref(), Some(&name));
            v["link"] = json!(if portfolio {
                Some(link_for(&d.doc_key, &slug))
            } else {
                None
            });
            v
        })
        .collect();
    Ok(json!({
        "account": { "id": tenant, "name": name, "slug": slug, "portfolio": portfolio },
        "presentation": if portfolio { "link" } else { "popup" },
        "campaign_id": campaign_id,
        "docs": items,
    }))
}

/// One account-default save, passed as a struct (8 positional arguments tripped clippy's
/// `too_many_arguments`).
pub struct LegalDocInput<'a> {
    pub doc_key: &'a str,
    pub title: Option<&'a str>,
    pub body: &'a str,
    pub ack_line: Option<&'a str>,
    pub meta: Option<&'a Value>,
    /// The FAQ Q&A list of a type's 'Terms & Rules' banner ([{"q","a"}]). Omitted = keep the
    /// stored list; null clears to [].
    pub faqs: Option<&'a Value>,
}

/// Save ONE account default (an upsert on the single `(tenant, doc_key)` row).
pub async fn mcp_set_doc(
    pool: &PgPool,
    tenant: Uuid,
    updated_by: Option<Uuid>,
    input: LegalDocInput<'_>,
) -> Result<Value, AppError> {
    let key = clean_doc_key(input.doc_key)?;
    let text = input.body.trim().to_string();
    let title = input.title.unwrap_or_default().trim().to_string();
    let ack = input
        .ack_line
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    check_len("title", &title, MAX_TITLE)?;
    check_len("body", &text, MAX_BODY)?;
    if let Some(a) = &ack {
        check_len("ack_line", a, MAX_ACK)?;
    }
    let meta_in = input.meta;
    let current_meta = if meta_in.is_none() {
        load_doc(pool, tenant, &key).await?.meta
    } else {
        json!({})
    };
    let meta = clean_meta(meta_in.cloned(), current_meta)?;
    let current_faqs = if input.faqs.is_none() {
        load_doc(pool, tenant, &key).await?.faqs
    } else {
        json!([])
    };
    let faqs = clean_faqs(input.faqs.cloned(), current_faqs)?;
    let row = sqlx::query(
        "INSERT INTO legal_documents \
            (tenant_id, doc_key, title, body, ack_line, meta, faqs, version, updated_by, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 1, $8, now(), now()) \
         ON CONFLICT (tenant_id, doc_key) DO UPDATE SET \
            title = EXCLUDED.title, body = EXCLUDED.body, ack_line = EXCLUDED.ack_line, \
            meta = EXCLUDED.meta, faqs = EXCLUDED.faqs, \
            version = legal_documents.version + 1, updated_by = EXCLUDED.updated_by, \
            updated_at = now() \
         RETURNING doc_key, title, body, ack_line, meta, faqs, version, updated_at, updated_by",
    )
    .bind(tenant)
    .bind(&key)
    .bind(&title)
    .bind(&text)
    .bind(&ack)
    .bind(&meta)
    .bind(&faqs)
    .bind(updated_by)
    .fetch_one(pool)
    .await?;
    Ok(json!({ "doc": doc_json(&doc_from_row(&row)) }))
}

/// Set (`body = Some`) or clear (`body = None`) ONE per-campaign override. Clearing returns the
/// campaign to the account default.
pub async fn mcp_set_override(
    pool: &PgPool,
    tenant: Uuid,
    campaign_id: Uuid,
    doc_key: &str,
    body: Option<&str>,
) -> Result<Value, AppError> {
    let key = clean_doc_key(doc_key)?;
    let col = override_column(&key).ok_or_else(|| {
        AppError::Unprocessable(format!(
            "doc_key '{key}' has no per-campaign override — only terms_manual, terms_drip, \
             terms_blast (the campaign's own type banner), privacy_policy, sms_voice_terms and \
             ack_line can be overridden per campaign."
        ))
    })?;
    let text = body.map(|b| b.trim().to_string()).filter(|b| !b.is_empty());
    if let Some(t) = &text {
        check_len("body", t, MAX_BODY)?;
    }
    // Same type guard as the console route: a type banner is overridable only on a campaign of
    // that type (the override column is shared by the three banners).
    let over_now = load_campaign_overrides(pool, tenant, campaign_id)
        .await?
        .ok_or_else(|| AppError::NotFound("campaign not found".into()))?;
    if text.is_some() {
        if let Some(k) = kind_of_terms_key(&key) {
            let campaign_kind = token_kind(over_now.kind.as_deref());
            if k != campaign_kind {
                return Err(AppError::Unprocessable(format!(
                    "'{key}' is the Terms & Rules banner for {k} campaigns; this campaign is a \
                     {campaign_kind} campaign — override {} or set the text for {k} campaigns \
                     in the account Legal Library.",
                    terms_doc_key(campaign_kind)
                )));
            }
        }
    }
    let updated = sqlx::query(override_set_sql(col))
        .bind(campaign_id)
        .bind(tenant)
        .bind(&text)
        .fetch_optional(pool)
        .await?;
    if updated.is_none() {
        return Err(AppError::NotFound("campaign not found".into()));
    }
    let over = load_campaign_overrides(pool, tenant, campaign_id)
        .await?
        .ok_or_else(|| AppError::NotFound("campaign not found".into()))?;
    let doc = load_doc(pool, tenant, &key).await?;
    let (acct_name, _) = account_of(pool, tenant).await?;
    let mut v = resolve_doc(&doc, Some(&over), Some(&acct_name));
    v["campaign_id"] = json!(campaign_id);
    Ok(json!({ "doc": v }))
}
