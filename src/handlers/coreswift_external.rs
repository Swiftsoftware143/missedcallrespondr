//! CoreSwift external push — per-user (personal API key) delivery of captured leads
//! from MissedCall Respondr into CoreSwift CRM.
//!
//! Replaces the old hardcoded `coreswift_push.rs` anti-pattern (hardcoded tenant UUID
//! plus global X-Internal-Key). Uses the per-account personal API key (stored in
//! `provider_keys` with provider="coreswift") and pushes to CoreSwift's
//! `/api/external/contacts` endpoint. This is the same Zapier-style deep-layer
//! integration that IncentiveSwift uses, so the pattern is identical across all
//! top-of-funnel tools.
//!
//! Per-campaign wiring:
//!   - A campaign can be connected to one CoreSwift list (stored in `campaigns.metadata`
//!     under `metadata.coreswift.list_id`).
//!   - A campaign can be linked to one MissedCall tag (`metadata.coreswift.tag_id`), so
//!     leads carrying that tag flow into the campaign's list.
//!   - When a lead is captured (or a lead's tags change) it is pushed to CoreSwift with
//!     its tags plus the connected list_id. Tag names propagate to the CoreSwift contact
//!     so everything stays neatly organized.
//!
use crate::state::AppState;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// Canonical capture-app slug this app reports to the hub (drives CoreSwift's
/// "leads by capture app" rollup; the hub normalizes aliases to this same value).
pub const SOURCE_APP: &str = "missedcallrespondr";

/// Base-URL resolution step 2 (fleet standard): the `coreswift` row in
/// `integration_provider_presets`. Step 1 is `provider_keys.base_url` (tenant override),
/// step 3 the `CORESWIFT_URL` env / constant default. Never hardcode-only.
async fn preset_base_url(db: &PgPool) -> Option<String> {
    sqlx::query_scalar::<_, String>(
        "SELECT base_url FROM integration_provider_presets
         WHERE key = 'coreswift' AND is_active = true AND base_url <> ''",
    )
    .fetch_optional(db)
    .await
    .ok()
    .flatten()
    .map(|u| u.trim_end_matches('/').to_string())
}

/// The base URL a tenant's CoreSwift connection resolves to, without needing a key. Used by the
/// status endpoint and the switch writer so they show where a not-yet-connected card will push.
pub async fn resolved_base_url(db: &PgPool, tenant_override: Option<String>) -> String {
    tenant_override
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or(preset_base_url(db).await)
        .map(|s| s.trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            std::env::var("CORESWIFT_URL")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "http://localhost:8084".to_string())
        })
}

/// A resolved, usable CoreSwift connection (base URL + tenant BYOK key).
#[derive(Clone, Debug)]
pub struct CoreSwiftConn {
    pub base_url: String,
    pub api_key: String,
}

/// Resolve a tenant's CoreSwift connection from BYOK storage on a bare pool (the shape the retry
/// worker and the MCP door use — they hold a `PgPool`, not `AppState`). `Ok(None)` means
/// "not connected" (no key stored, or an empty key) — a normal state, not an error.
pub async fn resolve_conn(db: &PgPool, tenant_id: Uuid) -> Result<Option<CoreSwiftConn>, String> {
    let row = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT COALESCE(api_key, ''), base_url FROM provider_keys
         WHERE tenant_id = $1 AND provider = 'coreswift' AND is_active = true",
    )
    .bind(tenant_id)
    .fetch_optional(db)
    .await
    .map_err(|e| format!("DB error resolving CoreSwift key: {e}"))?;

    let Some((api_key, base_url)) = row else {
        return Ok(None);
    };
    // Stored as ciphertext at rest: unwind it before the value is used as a credential.
    let api_key = crate::security::provider_key_crypto::decrypt_from_storage(db, api_key.trim())
        .await
        .map_err(|e| format!("CoreSwift key decrypt failed: {e}"))?
        .trim()
        .to_string();
    if api_key.is_empty() {
        return Ok(None);
    }
    let base_url = resolved_base_url(db, base_url).await;
    Ok(Some(CoreSwiftConn { base_url, api_key }))
}

/// Resolve the account's CoreSwift connection (personal API key + base URL) from
/// `provider_keys` (provider="coreswift"). Returns None if not connected.
pub async fn get_coreswift_connection(
    state: &AppState,
    account_id: &Uuid,
) -> Option<(String, String)> {
    // ONE resolver, one answer: the same lookup the pool-based sync path uses, so the switch writer,
    // the status endpoint and the push can never disagree about whether a key exists.
    resolve_conn(&state.pool, *account_id)
        .await
        .ok()
        .flatten()
        .map(|c| (c.api_key, c.base_url))
}

/// Live probe used by the Integration Center "Test connection" button: an authed
/// `GET /api/external/lists` against the hub. Returns (status_code, body_snippet).
pub async fn hub_probe(state: &AppState, account_id: &Uuid) -> Result<(u16, String), String> {
    let (api_key, base_url) = get_coreswift_connection(state, account_id)
        .await
        .ok_or_else(|| "Not connected: store a CoreSwift key first".to_string())?;

    let resp = reqwest::Client::new()
        .get(format!("{base_url}/api/external/lists"))
        .bearer_auth(&api_key)
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| format!("CoreSwift unreachable at {base_url}: {e}"))?;

    let code = resp.status().as_u16();
    let body: String = resp
        .text()
        .await
        .unwrap_or_default()
        .chars()
        .take(300)
        .collect();

    Ok((code, body))
}

/// Is this account connected to CoreSwift?
pub async fn is_connected(state: &AppState, account_id: &Uuid) -> bool {
    get_coreswift_connection(state, account_id).await.is_some()
}

/// Fetch the campaign's connected CoreSwift list id from `metadata.coreswift.list_id`.
#[allow(dead_code)] // consumed by per-campaign list wiring (Increment B)
pub async fn get_campaign_coreswift_list(state: &AppState, campaign_id: &Uuid) -> Option<String> {
    let meta: Option<Value> = sqlx::query_scalar::<_, Option<Value>>(
        "SELECT metadata FROM campaigns WHERE id = $1 AND metadata IS NOT NULL",
    )
    .bind(campaign_id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten()?;

    meta.as_ref()
        .and_then(|m| m.get("coreswift"))
        .and_then(|c| c.get("list_id"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

/// Fetch the campaign's linked tag id from `metadata.coreswift.tag_id`.
#[allow(dead_code)] // consumed by per-campaign list wiring (Increment B)
pub async fn get_campaign_tag_id(state: &AppState, campaign_id: &Uuid) -> Option<String> {
    let meta: Option<Value> = sqlx::query_scalar::<_, Option<Value>>(
        "SELECT metadata FROM campaigns WHERE id = $1 AND metadata IS NOT NULL",
    )
    .bind(campaign_id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten()?;

    meta.as_ref()
        .and_then(|m| m.get("coreswift"))
        .and_then(|c| c.get("tag_id"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

/// Push a captured lead into CoreSwift via `/api/external/contacts`.
///
/// Args:
///   - contact/lead identity + contact info (name/company/email/phone)
///   - tags (MissedCall tag names, propagated to the CoreSwift contact)
///   - list_id (optional — the CoreSwift list this should land in)
///   - source (optional string like "missed-call" / "follow-up" / "manual")
///
/// Returns the provider's own reason on failure (`Err`) and `()` on success. Never panics.
/// Callers that must not block on a CRM outage use the bool wrapper
/// [`push_lead_to_coreswift`] below; the operator-facing "Push now" button uses THIS form so the
/// reason reaches the screen behind a 424.
#[allow(clippy::too_many_arguments)]
pub async fn push_lead_to_coreswift_detailed(
    state: &AppState,
    account_id: &Uuid,
    name: &str,
    company: Option<&str>,
    email: Option<&str>,
    phone: Option<&str>,
    tags: &[String],
    list_id: Option<&str>,
    source: Option<&str>,
    notes: Option<&str>,
    fields: &Map<String, Value>,
) -> Result<(), String> {
    // Harness residue never reaches the hub (see the `test-mail-hygiene` skill): a probe, canary or
    // test-run address is not a person, and the contact it creates in the operator's CRM outlives
    // the probe row that produced it. Measured 2026-10-20 in this fleet: a reserved address pushed
    // through this path answered `pushed: true` and POSTed to `/api/external/contacts` — exactly the
    // residue FunnelSwift and ADASwift already refuse. The predicate is the app's own reserved-domain
    // rule (the same one the mail seam uses), so a routable-but-typo'd address is still pushed.
    if let Some(addr) = email.map(str::trim).filter(|a| !a.is_empty()) {
        if crate::security::email_addr::is_reserved_address(addr) {
            tracing::info!(
                "CoreSwift push skipped: {addr} is a reserved test address (harness residue stays out of the hub)"
            );
            return Err(format!(
                "{addr} is a reserved test address, so no CRM contact was created"
            ));
        }
    }

    let Some((api_key, base_url)) = get_coreswift_connection(state, account_id).await else {
        // Not connected to CoreSwift — nothing to do (this is the no-CRM user case).
        return Err("CoreSwift is not connected — save your csk_ key first".to_string());
    };

    let mut body = Map::new();
    // Split name into first/last at first space for CoreSwift's fields.
    let name = name.trim();
    if !name.is_empty() {
        let mut parts = name.splitn(2, ' ');
        let first = parts.next().unwrap_or("").to_string();
        let last = parts.next().unwrap_or("").to_string();
        body.insert("first_name".into(), json!(first));
        if !last.is_empty() {
            body.insert("last_name".into(), json!(last));
        }
    }
    if let Some(e) = email.filter(|e| !e.trim().is_empty()) {
        body.insert("email".into(), json!(e.trim()));
    }
    if let Some(p) = phone.filter(|p| !p.trim().is_empty()) {
        body.insert("phone".into(), json!(p.trim()));
    }
    if let Some(c) = company.filter(|c| !c.trim().is_empty()) {
        body.insert("company".into(), json!(c.trim()));
    }
    body.insert("source".into(), json!(source.unwrap_or(SOURCE_APP)));
    body.insert("source_app".into(), json!(SOURCE_APP));
    if let Some(lid) = list_id.filter(|l| !l.trim().is_empty()) {
        body.insert("list_id".into(), json!(lid.trim()));
    }
    if !tags.is_empty() {
        body.insert("tags".into(), json!(tags));
    }
    if let Some(n) = notes.filter(|n| !n.trim().is_empty()) {
        body.insert("notes".into(), json!(n.trim()));
    }
    if !fields.is_empty() {
        body.insert("fields".into(), Value::Object(fields.clone()));
    }

    // The workspace's OWN sync settings apply to a manual push exactly as they do to an automatic
    // capture (kanban t_25b9a7b8): it is the same workspace and the same lead, so the field mapping
    // — and the list/tags the workspace chose — must not be a property of one door only. A list the
    // caller named still wins (apply_sync_settings only fills a gap).
    let settings = load_sync_settings(&state.pool, *account_id).await;
    let mut body_value = Value::Object(body);
    apply_sync_settings(&mut body_value, &settings);
    let Value::Object(body) = body_value else {
        return Err("coreswift push: built a non-object body — refusing to send it".to_string());
    };

    let url = format!("{base_url}/api/external/contacts");

    let client = reqwest::Client::new();

    match client
        .post(&url)
        .bearer_auth(&api_key)
        .json(&Value::Object(body))
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
    {
        Ok(resp) => {
            let status = resp.status();
            if status.is_success() {
                tracing::info!(
                    "coreswift external push OK: lead {name} (list={})",
                    list_id.unwrap_or("-")
                );
                Ok(())
            } else {
                let b: String = resp.text().await.unwrap_or_default();
                let snippet: String = b.chars().take(300).collect();
                tracing::warn!(
                    "coreswift external push returned {status} for lead {name}: {snippet}"
                );
                Err(format!("CoreSwift returned {status}: {snippet}"))
            }
        }
        Err(e) => {
            tracing::warn!("coreswift external push failed for lead {name}: {e}");
            Err(format!("CoreSwift unreachable at {base_url}: {e}"))
        }
    }
}

/// The bool face of [`push_lead_to_coreswift_detailed`], for the AUTOMATIC capture paths
/// (call / contact / lead / SMS): a CoreSwift outage must never block the entry save, so they log
/// and carry on. The operator-facing manual push uses the detailed form.
#[allow(clippy::too_many_arguments)]
pub async fn push_lead_to_coreswift(
    state: &AppState,
    account_id: &Uuid,
    name: &str,
    company: Option<&str>,
    email: Option<&str>,
    phone: Option<&str>,
    tags: &[String],
    list_id: Option<&str>,
    source: Option<&str>,
    notes: Option<&str>,
) -> bool {
    push_lead_to_coreswift_detailed(
        state,
        account_id,
        name,
        company,
        email,
        phone,
        tags,
        list_id,
        source,
        notes,
        &serde_json::Map::new(),
    )
    .await
    .is_ok()
}

// ───────────────────── per-workspace sync switch (kanban t_4b20c221) ─────────────────────
//
// Port of FunnelSwift's `coreswift.rs` switch / payload / push / retry semantics, extended to BOTH
// person tables (`leads` AND `contacts`). The workspace's `tenant_settings` row key `coreswift_sync`
// is the switch:
//
//     {"enabled": true, "list_id": "<hub list uuid>", "tags": ["tag", "..."]}
//
// ABSENT MEANS OFF: a capture is the customer's data, so the default is the quiet one. There is no
// migration backfill — live `provider_keys` holds no `coreswift` row, so nothing was opted in.

/// The `tenant_settings` key holding a workspace's automatic-sync switch.
pub const SYNC_SETTINGS_KEY: &str = "coreswift_sync";
/// A workspace may map a handful of tags, not a taxonomy: the hub's tag name is varchar(100).
pub const SYNC_MAX_TAGS: usize = 25;
pub const SYNC_MAX_TAG_CHARS: usize = 100;
/// A workspace maps a handful of fields, not a schema (ported from FunnelSwift `coreswift.rs`).
pub const SYNC_MAX_MAPPINGS: usize = 30;
pub const SYNC_MAX_FIELD_CHARS: usize = 80;

/// Fleet harness domains the app's shared `email_addr::is_reserved_address` deliberately does NOT
/// flag (a real account may live on `swiftsoftware.dev`), but that must never enter the hub as a
/// captured contact. `local.coreswift` is the stub-hub loopback host.
const RESERVED_TEST_DOMAINS: &[&str] = &["swiftsoftware.dev", "local.coreswift"];

/// True when `email` sits on a reserved/harness domain. Combines the app's shared reserved-address
/// predicate (RFC 2606/6761 doc domains and special-use TLDs) with the fleet's own harness hosts.
pub fn is_reserved_test_email(email: &str) -> bool {
    let trimmed = email.trim();
    if crate::security::email_addr::is_reserved_address(trimmed) {
        return true;
    }
    let lowered = trimmed.to_ascii_lowercase();
    let Some((_, domain)) = lowered.rsplit_once('@') else {
        return false;
    };
    RESERVED_TEST_DOMAINS
        .iter()
        .any(|reserved| domain == *reserved || domain.ends_with(&format!(".{reserved}")))
}

/// One Zapier-shaped rule: take this value from the captured person, land it on that CoreSwift field.
/// Ported verbatim from FunnelSwift (`src/coreswift.rs`), so both apps speak one mapping language.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FieldMapping {
    /// Where the value comes from: `name`, `full_name`, `email`, `phone`, `company`, or
    /// `field:<custom field name>` (this app's per-workspace contact custom fields).
    pub from: String,
    /// Where it lands: `first_name`/`last_name`/`email`/`phone`/`company` (contact columns) or any
    /// other name (a CoreSwift custom field, which the hub auto-creates on first push).
    pub to: String,
}

/// A workspace's automatic sync configuration.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SyncSettings {
    pub enabled: bool,
    /// Hub list every synced capture joins.
    pub list_id: Option<String>,
    /// Extra tags applied to every synced capture, on top of the capture's own tags.
    pub tags: Vec<String>,
    /// Field-by-field mapping applied on every push, in order. Empty = the built-in mapping.
    pub mapping: Vec<FieldMapping>,
}

/// Read a stored `coreswift_sync` document. `enabled` accepts either the object form or a bare
/// boolean, so a hand-written row still reads.
pub fn sync_settings_from_value(v: &Value) -> SyncSettings {
    let enabled = v
        .get("enabled")
        .and_then(|e| e.as_bool())
        .or_else(|| v.as_bool())
        .unwrap_or(false);
    let list_id = v
        .get("list_id")
        .and_then(|l| l.as_str())
        .map(str::trim)
        .filter(|l| !l.is_empty())
        // A list id the hub cannot parse is not a list: it is dropped here rather than sent as a
        // body field, where CoreSwift would ignore it and the capture would silently miss the list.
        .filter(|l| Uuid::parse_str(l).is_ok())
        .map(str::to_string);
    let mut tags: Vec<String> = Vec::new();
    if let Some(arr) = v.get("tags").and_then(|t| t.as_array()) {
        for tag in arr {
            let Some(tag) = tag.as_str().map(str::trim).filter(|t| !t.is_empty()) else {
                continue;
            };
            let tag = tag.chars().take(SYNC_MAX_TAG_CHARS).collect::<String>();
            if !tags.contains(&tag) {
                tags.push(tag);
            }
            if tags.len() >= SYNC_MAX_TAGS {
                break;
            }
        }
    }
    // Zapier-shaped field mapping (ported from FunnelSwift, kanban t_25b9a7b8: "they should have
    // zapier like mapping"). Accepts [{"from":"field:company_size","to":"Employee Count"}, ...]. A
    // rule missing either side, or naming a source we cannot read, is dropped here rather than
    // shipped — a half-rule would push a CoreSwift field with no value and read to the operator as
    // "the mapping does nothing".
    let mut mapping: Vec<FieldMapping> = Vec::new();
    if let Some(arr) = v.get("mapping").and_then(|m| m.as_array()) {
        for rule in arr {
            let from = rule
                .get("from")
                .and_then(|s| s.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(SYNC_MAX_FIELD_CHARS).collect::<String>());
            let to = rule
                .get("to")
                .and_then(|s| s.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(SYNC_MAX_FIELD_CHARS).collect::<String>());
            let (Some(from), Some(to)) = (from, to) else {
                continue;
            };
            let known = matches!(
                from.as_str(),
                "name" | "full_name" | "email" | "phone" | "company"
            ) || from.starts_with("field:");
            if !known {
                continue;
            }
            if mapping.iter().any(|m| m.from == from && m.to == to) {
                continue;
            }
            mapping.push(FieldMapping { from, to });
            if mapping.len() >= SYNC_MAX_MAPPINGS {
                break;
            }
        }
    }
    SyncSettings {
        enabled,
        list_id,
        tags,
        mapping,
    }
}

/// Load a workspace's sync switch. A read error is treated as OFF and logged: an unreadable switch
/// must never ship a workspace's captures somewhere the workspace did not ask for.
pub async fn load_sync_settings(db: &PgPool, tenant_id: Uuid) -> SyncSettings {
    let stored: Result<Option<Value>, sqlx::Error> =
        sqlx::query_scalar("SELECT value FROM tenant_settings WHERE tenant_id = $1 AND key = $2")
            .bind(tenant_id)
            .bind(SYNC_SETTINGS_KEY)
            .fetch_optional(db)
            .await;
    match stored {
        Ok(Some(v)) => sync_settings_from_value(&v),
        Ok(None) => SyncSettings::default(),
        Err(e) => {
            tracing::warn!(%tenant_id, "coreswift sync setting unreadable, treating as off: {e}");
            SyncSettings::default()
        }
    }
}

/// Fold the workspace's list + extra tags into a hub contact body. A list the CALLER named wins.
fn apply_sync_settings(body: &mut Value, settings: &SyncSettings) {
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    if !obj.contains_key("list_id") {
        if let Some(list_id) = settings.list_id.as_deref() {
            obj.insert("list_id".to_string(), json!(list_id));
        }
    }
    if !settings.tags.is_empty() {
        let mut merged: Vec<Value> = obj
            .get("tags")
            .and_then(|t| t.as_array())
            .cloned()
            .unwrap_or_default();
        for tag in &settings.tags {
            if !merged.iter().any(|t| t.as_str() == Some(tag.as_str())) {
                merged.push(json!(tag));
            }
        }
        obj.insert("tags".to_string(), Value::Array(merged));
    }
    apply_mapping(obj, settings);
}

/// Fold the workspace's Zapier-shaped field mapping into the body (ported from FunnelSwift).
///
/// Destinations that are contact columns are written top-level; anything else becomes a CoreSwift
/// custom field, which the hub provisions on first sight (that is what makes a captured custom field
/// answer become a column instead of dying in a notes blob). A rule never overwrites a value the
/// capture itself supplied — it fills gaps, so a mapping cannot silently replace a customer's email.
fn apply_mapping(obj: &mut serde_json::Map<String, Value>, settings: &SyncSettings) {
    if settings.mapping.is_empty() {
        return;
    }
    let mut fields = obj
        .get("fields")
        .and_then(|f| f.as_object())
        .cloned()
        .unwrap_or_default();
    for rule in &settings.mapping {
        let value: Option<String> = match rule.from.as_str() {
            "name" | "full_name" => {
                let first = obj.get("first_name").and_then(|v| v.as_str()).unwrap_or("");
                let last = obj.get("last_name").and_then(|v| v.as_str()).unwrap_or("");
                let joined = format!("{} {}", first, last).trim().to_string();
                if joined.is_empty() {
                    fields
                        .get("name")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                } else {
                    Some(joined)
                }
            }
            "email" => obj
                .get("email")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            "phone" => obj
                .get("phone")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            "company" => obj
                .get("company")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            src if src.starts_with("field:") => {
                let key = &src["field:".len()..];
                fields.get(key).and_then(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    Value::Null => None,
                    other => Some(other.to_string().trim_matches('"').to_string()),
                })
            }
            _ => None,
        };
        let Some(value) = value.filter(|v| !v.trim().is_empty()) else {
            continue;
        };
        match rule.to.as_str() {
            "first_name" | "last_name" | "email" | "phone" | "company" => {
                let occupied = obj
                    .get(rule.to.as_str())
                    .map(|v| {
                        !v.is_null() && v.as_str().map(|s| !s.trim().is_empty()).unwrap_or(true)
                    })
                    .unwrap_or(false);
                if !occupied {
                    obj.insert(rule.to.clone(), Value::String(value));
                }
            }
            _ => {
                fields.insert(rule.to.clone(), Value::String(value));
            }
        }
    }
    if !fields.is_empty() {
        obj.insert("fields".to_string(), Value::Object(fields));
    }
}

/// Normalize a `custom_fields` capture into a key/value map. Absent or `null` yields an empty map; a
/// JSON object yields its entries; anything else is refused with a sentence the caller can read. This
/// is the ONE shape every person-capture door validates with, so a non-object answer is a 400 in
/// words everywhere rather than a silent drop.
pub fn capture_fields(v: Option<&Value>) -> Result<serde_json::Map<String, Value>, String> {
    match v {
        None | Some(Value::Null) => Ok(serde_json::Map::new()),
        Some(Value::Object(obj)) => Ok(obj.clone()),
        Some(_) => Err("`custom_fields` must be a JSON object of key/value answers".to_string()),
    }
}

/// Persist one capture's arbitrary answers on a contact: each answer lands in BOTH the contact's own
/// `custom_fields` jsonb (the raw value, type preserved) AND the per-workspace custom-field store
/// (`contact_custom_fields` definition + `contact_field_values` value), so a captured answer appears
/// in the console grid AND in the mapping editor's `field:` dropdown. A definition is auto-created
/// when absent; `null` answers are skipped; non-string scalars are rendered as text.
pub async fn persist_contact_capture_fields(
    pool: &PgPool,
    tenant_id: Uuid,
    contact_id: Uuid,
    map: &serde_json::Map<String, Value>,
) -> Result<(), sqlx::Error> {
    if map.is_empty() {
        return Ok(());
    }
    // Fold the raw answers into the contact's jsonb (merge, never overwrite — a later capture of a
    // different key must not drop the earlier one).
    sqlx::query(
        "UPDATE contacts SET custom_fields = custom_fields || $2, updated_at = now() WHERE id = $1",
    )
    .bind(contact_id)
    .bind(Value::Object(map.clone()))
    .execute(pool)
    .await?;

    for (key, value) in map {
        if value.is_null() {
            continue;
        }
        let field_name = key.trim().to_string();
        if field_name.is_empty() {
            continue;
        }
        // Value rendering: a JSON string as-is; number/bool to_string(); object/array as JSON text.
        let rendered = match value {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Array(_) | Value::Object(_) => value.to_string(),
            Value::Null => continue,
        };
        // Ensure the per-tenant definition exists (case-insensitive match on the name, as the
        // console's field store treats it), creating it as a plain non-required text field in
        // display order 0.
        let field_id: Uuid = match sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM contact_custom_fields \
             WHERE tenant_id = $1 AND lower(field_name) = lower($2)",
        )
        .bind(tenant_id)
        .bind(&field_name)
        .fetch_optional(pool)
        .await?
        {
            Some(id) => id,
            None => {
                let id = Uuid::new_v4();
                sqlx::query(
                    "INSERT INTO contact_custom_fields \
                     (id, tenant_id, field_name, field_type, is_required, field_order, created_at) \
                     VALUES ($1, $2, $3, 'text', false, 0, now())",
                )
                .bind(id)
                .bind(tenant_id)
                .bind(&field_name)
                .execute(pool)
                .await?;
                id
            }
        };
        sqlx::query(
            "INSERT INTO contact_field_values (contact_id, field_id, value, updated_at) \
             VALUES ($1, $2, $3, now()) \
             ON CONFLICT (contact_id, field_id) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
        )
        .bind(contact_id)
        .bind(field_id)
        .bind(&rendered)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// The workspace's custom-field VALUES for one contact, in the hub's `fields` shape.
///
/// WHY: the mapping's `field:<key>` sources have to come from somewhere. In FunnelSwift they are a
/// public form's answers; in this app they are the per-workspace contact custom fields an operator
/// fills in (`contact_custom_fields` + `contact_field_values`), so the same Zapier mapping works
/// without inventing a second store. Only NON-EMPTY values ride along — an unanswered field must not
/// overwrite anything downstream. A read error returns nothing (the capture still pushes).
///
/// A contact's own raw capture answers (`contacts.custom_fields` jsonb, kanban t_19e2157f) are folded
/// in FIRST so a one-shot capture is not lost even where no definition exists; the per-field store
/// wins on a name clash, so a defined field is the answer of record.
pub async fn contact_extra_fields(
    db: &PgPool,
    tenant_id: Uuid,
    contact_id: Uuid,
) -> serde_json::Map<String, Value> {
    let mut out = serde_json::Map::new();

    // 1. The contact row's own raw capture answers (`custom_fields` jsonb).
    let raw: Result<Option<Value>, sqlx::Error> =
        sqlx::query_scalar("SELECT custom_fields FROM contacts WHERE id = $1")
            .bind(contact_id)
            .fetch_optional(db)
            .await;
    match raw {
        Ok(Some(Value::Object(obj))) => {
            for (name, value) in obj {
                let name = name.trim();
                if name.is_empty() || value.is_null() {
                    continue;
                }
                out.insert(name.to_string(), value);
            }
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(
            %contact_id,
            "coreswift push: contact custom_fields jsonb unreadable, pushing without it: {e}"
        ),
    }

    // 2. The per-workspace field VALUES (win over the raw jsonb on a name clash).
    let rows: Result<Vec<(String, String)>, sqlx::Error> = sqlx::query_as(
        "SELECT ccf.field_name, cfv.value FROM contact_field_values cfv \
         JOIN contact_custom_fields ccf ON ccf.id = cfv.field_id \
         WHERE cfv.contact_id = $1 AND ccf.tenant_id = $2 \
         ORDER BY ccf.field_order ASC, ccf.field_name ASC",
    )
    .bind(contact_id)
    .bind(tenant_id)
    .fetch_all(db)
    .await;
    match rows {
        Ok(rows) => {
            for (name, value) in rows {
                let name = name.trim();
                let value = value.trim();
                if name.is_empty() || value.is_empty() {
                    continue;
                }
                out.insert(name.to_string(), json!(value));
            }
        }
        Err(e) => tracing::warn!(
            %contact_id,
            "coreswift push: contact custom fields unreadable, pushing without them: {e}"
        ),
    }
    out
}

/// A captured person, in hub terms.
#[derive(Clone, Debug, Default)]
pub struct LeadPayload {
    pub email: Option<String>,
    pub phone: Option<String>,
    /// Full name — split into first/last when those are not given.
    pub name: Option<String>,
    pub company: Option<String>,
    /// The capture's own tags (idempotent; auto-created hub-side).
    pub tags: Vec<String>,
    /// Where the person came from inside this app (e.g. "contact_creation", "mcp", "call").
    pub source: Option<String>,
    /// Hub list to put this person in. `None` falls back to the workspace's configured list.
    pub list_id: Option<String>,
    /// Extra key/values — the hub auto-provisions them as per-tenant custom fields.
    pub fields: serde_json::Map<String, Value>,
}

impl LeadPayload {
    fn has_identity(&self) -> bool {
        fn nonempty(v: &Option<String>) -> bool {
            v.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false)
        }
        nonempty(&self.email) || nonempty(&self.phone) || nonempty(&self.name)
    }
}

fn split_name(full: &str) -> (String, String) {
    let mut parts = full.split_whitespace();
    let first = parts.next().unwrap_or("Lead").to_string();
    let last = parts.collect::<Vec<_>>().join(" ");
    (first, last)
}

/// Build the hub contact body (`POST /api/external/contacts`).
fn lead_body(lead: &LeadPayload) -> Value {
    let (first, last) = match lead
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(full) => split_name(full),
        None => ("Lead".to_string(), String::new()),
    };
    let mut body = serde_json::Map::new();
    body.insert("first_name".into(), json!(first));
    body.insert("last_name".into(), json!(last));

    let mut put = |k: &str, v: &Option<String>| {
        if let Some(val) = v.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            body.insert(k.to_string(), json!(val));
        }
    };
    put("email", &lead.email);
    put("phone", &lead.phone);
    put("company", &lead.company);

    let mut tags: Vec<String> = vec![
        "missedcallrespondr-lead".to_string(),
        "source:missedcallrespondr".to_string(),
    ];
    if let Some(src) = lead
        .source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        tags.push(format!("missedcallrespondr:{src}"));
    }
    tags.extend(lead.tags.iter().cloned());
    // `dedup()` only collapses CONSECUTIVE repeats — copy trimmed, non-empty, first-seen-wins so the
    // capture's own tags ride through verbatim, never renamed, never duplicated.
    let mut unique: Vec<String> = Vec::new();
    for tag in tags {
        let tag = tag.trim().to_string();
        if !tag.is_empty() && !unique.contains(&tag) {
            unique.push(tag);
        }
    }
    body.insert("tags".into(), json!(unique));
    body.insert("source_app".into(), json!("missedcallrespondr"));
    // `list_id` is a RESERVED top-level key on `POST /api/external/contacts`; `fields` is the
    // mapping of custom data points. Both were wrong in FunnelSwift for months (list smuggled into
    // `custom_fields`), so the list is top level here, from the caller or the workspace switch.
    if let Some(list_id) = lead
        .list_id
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty())
    {
        body.insert("list_id".into(), json!(list_id));
    }
    if !lead.fields.is_empty() {
        body.insert("fields".into(), Value::Object(lead.fields.clone()));
    }
    Value::Object(body)
}

/// The hub body for a person worth pushing — `None` when there is nothing to identify them, or the
/// address is harness residue that must never enter the hub.
fn pushable_body(lead: &LeadPayload) -> Option<Value> {
    if !lead.has_identity() {
        tracing::debug!("[coreswift] capture push skipped: no email/phone/name to identify it");
        return None;
    }
    if let Some(email) = lead.email.as_deref() {
        if is_reserved_test_email(email) {
            tracing::info!(
                "[coreswift] capture push skipped: {email} is a reserved test address (harness residue stays out of the hub)"
            );
            return None;
        }
    }
    Some(lead_body(lead))
}

/// POST an already-built hub contact body. The connection is resolved HERE, per attempt, so a
/// retried row honours a rotated key or a corrected base URL instead of the one it was queued with.
///
/// `Ok(false)` = the tenant has no usable CoreSwift credential (nothing to post to).
pub async fn push_body_to_coreswift(
    db: &PgPool,
    tenant_id: Uuid,
    body: &Value,
) -> Result<bool, String> {
    let Some(conn) = resolve_conn(db, tenant_id).await? else {
        tracing::debug!(
            "[coreswift] capture push skipped: CoreSwift not connected for tenant {tenant_id}"
        );
        return Ok(false);
    };

    let resp = reqwest::Client::new()
        .post(format!("{}/api/external/contacts", conn.base_url))
        .bearer_auth(&conn.api_key)
        .json(body)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| format!("CoreSwift contact push failed: {e}"))?;

    let status = resp.status();
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("CoreSwift contact push returned {status}: {text}"));
    }
    tracing::info!(
        "[coreswift] capture pushed to hub {} (tenant {tenant_id})",
        conn.base_url
    );
    Ok(true)
}

// ───────────────────────── durable retry (kanban t_4b20c221) ─────────────────────────
//
// The capture itself is never lost, but a hub that is down or refuses must not drop the CRM hand-off.
// A failed push is queued in `coreswift_push_queue` and this worker re-posts it.

/// How often the worker looks for due rows.
const PUSH_SWEEP_INTERVAL_SECS: u64 = 60;
/// Rows claimed per sweep, so one sweep cannot sit in the request path for minutes.
const PUSH_SWEEP_BATCH: usize = 20;
/// First retry waits a minute; each later one doubles, capped at an hour.
const PUSH_BACKOFF_BASE_SECS: i64 = 60;
const PUSH_BACKOFF_MAX_SECS: i64 = 3600;

/// A credential the hub REFUSED is not a hub outage: no number of retries turns a revoked key into
/// an accepted one, and the raw refusal body is not a sentence a workspace owner can act on.
const REJECTED_PLAIN: &str = "CoreSwift refused this workspace's key - reconnect CoreSwift in Settings > Integrations; this lead stays queued and syncs once the new key is accepted";

fn push_backoff_secs(attempt: i32) -> i64 {
    let factor = 1i64 << (attempt.saturating_sub(1).clamp(0, 10) as u32);
    (PUSH_BACKOFF_BASE_SECS * factor).min(PUSH_BACKOFF_MAX_SECS)
}

/// True when the hub answered "your credential is not acceptable" (401/403) rather than failing.
fn credential_rejection(err: &str) -> bool {
    err.contains("returned 401") || err.contains("returned 403")
}

/// The reason a person reads: the plain sentence for a rejected credential, the hub's own text
/// otherwise (a 5xx or a timeout is genuinely a hub problem, and its wording is useful).
fn push_reason(err: &str) -> String {
    if credential_rejection(err) {
        REJECTED_PLAIN.to_string()
    } else {
        err.to_string()
    }
}

/// Backoff for one failed attempt. A rejected credential waits the ceiling instead of the ladder.
fn push_delay_secs(attempt: i32, reason: &str) -> i64 {
    if reason == REJECTED_PLAIN {
        PUSH_BACKOFF_MAX_SECS
    } else {
        push_backoff_secs(attempt)
    }
}

/// Record a push the hub refused, so it is retried instead of dropped. `lead_id` rides along so a
/// successful retry can clear the "failed" mark on the person it belongs to.
async fn enqueue_push(
    db: &PgPool,
    tenant_id: Uuid,
    lead_id: Option<Uuid>,
    body: &Value,
    error: &str,
    delay_secs: i64,
    event_id: Option<Uuid>,
) {
    let reason: String = error.chars().take(500).collect();
    let inserted = sqlx::query(
        "INSERT INTO coreswift_push_queue \
             (tenant_id, payload, last_error, next_retry_at, lead_id, event_id) \
         VALUES ($1, $2, $3, now() + make_interval(secs => $4), $5, $6)",
    )
    .bind(tenant_id)
    .bind(body)
    .bind(&reason)
    .bind(delay_secs as f64)
    .bind(lead_id)
    .bind(event_id)
    .execute(db)
    .await;
    match inserted {
        Ok(_) => tracing::warn!(
            %tenant_id,
            "coreswift push queued for retry after: {reason}"
        ),
        // Not queued is worse than a slow retry: say so loudly, the customer's CRM is short a contact.
        Err(e) => tracing::error!(
            %tenant_id,
            "coreswift push NOT queued ({e}) — the hub refused with: {reason}"
        ),
    }
}

/// Record what happened to ONE person's sync, on the person row itself. The customer opens the row,
/// not the app log. The id is unique across BOTH person tables, so exactly one of the two UPDATEs
/// below matches; the other is a zero-row statement. Best effort: failing to record an outcome must
/// never fail the capture.
pub async fn record_sync(db: &PgPool, lead_id: Option<Uuid>, status: &str, detail: Option<&str>) {
    let Some(lead_id) = lead_id else {
        return;
    };
    let detail: Option<String> = detail.map(|d| d.chars().take(500).collect());

    let leads = sqlx::query(
        "UPDATE leads SET coreswift_sync_status = $2, coreswift_sync_detail = $3, \
         coreswift_synced_at = CASE WHEN $2 = 'pushed' THEN now() ELSE coreswift_synced_at END \
         WHERE id = $1",
    )
    .bind(lead_id)
    .bind(status)
    .bind(&detail)
    .execute(db)
    .await;
    if let Err(e) = leads {
        tracing::warn!(%lead_id, "leads: coreswift sync outcome not recorded: {e}");
    }

    let contacts = sqlx::query(
        "UPDATE contacts SET coreswift_sync_status = $2, coreswift_sync_detail = $3, \
         coreswift_synced_at = CASE WHEN $2 = 'pushed' THEN now() ELSE coreswift_synced_at END \
         WHERE id = $1",
    )
    .bind(lead_id)
    .bind(status)
    .bind(&detail)
    .execute(db)
    .await;
    if let Err(e) = contacts {
        tracing::warn!(%lead_id, "contacts: coreswift sync outcome not recorded: {e}");
    }
}

/// Fire-and-forget wrapper for the capture doors: the visitor's submission must never fail or slow
/// down because the hub is missing, slow or broken. A real failure is queued AND recorded on the row.
///
/// `lead_id` is the row this capture wrote, so the outcome lands somewhere a person can see it.
/// A workspace whose switch is OFF (or absent — the default) does nothing at all here, not even a
/// settings write.
pub fn spawn_lead_push(db: PgPool, tenant_id: Uuid, lead_id: Option<Uuid>, lead: LeadPayload) {
    // The task-local DB scope does NOT follow a fresh tokio task: without this wrapper every query
    // inside the push runs with no scope at all, and FORCE RLS answers ZERO rows (fail closed) — so
    // the campaign mapping, the workspace switch and the provider key all look absent and the push
    // silently stays local. Every spawned DB worker must declare its scope.
    tokio::spawn(crate::db::tenant_scope(tenant_id, async move {
        let settings = load_sync_settings(&db, tenant_id).await;
        // CAMPAIGN DESTINATION (kanban t_b15aa058): a capture whose tag belongs to a CRM-enabled
        // campaign is routed by that CAMPAIGN — its CoreSwift list + its tag map, both config rows an
        // owner edits on screen. The workspace-level switch below stays the fallback for captures
        // that belong to no campaign, so nothing that worked before changes behaviour.
        let campaign =
            crate::handlers::campaign_mapping::resolve_for_lead(&db, tenant_id, &lead.tags).await;
        if campaign.is_none() && !settings.enabled {
            tracing::debug!(%tenant_id, "coreswift sync off for this workspace; capture stays local");
            return;
        }
        let mut lead = lead;
        if let Some(c) = &campaign {
            // A local tag that IS in the map becomes its CRM name; every other tag rides through
            // UNCHANGED under its own name (never silently dropped).
            lead.tags = c.apply_tags(&lead.tags);
            lead.list_id = Some(c.list_id.clone());
            tracing::info!(
                %tenant_id,
                campaign = %c.campaign_name,
                list = %c.list_id,
                "capture routed by campaign mapping"
            );
        }
        let Some(mut body) = pushable_body(&lead) else {
            record_sync(
                &db,
                lead_id,
                "skipped",
                Some("nothing to identify the capture (or a reserved test address)"),
            )
            .await;
            return;
        };
        if let Some(c) = &campaign {
            if let Value::Object(obj) = &mut body {
                obj.insert("source_app".to_string(), json!(c.source_app));
            }
        }
        apply_sync_settings(&mut body, &settings);

        // IDEMPOTENCY: one event per (contact, campaign, stage). `None` from the claim means the
        // event is already `sent`, so a retry or a replayed capture does NOT push a second time.
        let mut event_id: Option<Uuid> = None;
        if let Some(c) = &campaign {
            if let Some(lid) = lead_id {
                match crate::handlers::campaign_mapping::claim_event(
                    &db,
                    tenant_id,
                    lid,
                    c.campaign_id,
                    &c.list_id,
                )
                .await
                {
                    Some(ev) => event_id = Some(ev),
                    None => {
                        tracing::info!(
                            %tenant_id,
                            lead = %lid,
                            campaign = %c.campaign_name,
                            "this capture was already pushed to this campaign's list; not pushing again"
                        );
                        return;
                    }
                }
            }
        }

        match push_body_to_coreswift(&db, tenant_id, &body).await {
            Ok(true) => {
                if let Some(ev) = event_id {
                    crate::handlers::campaign_mapping::finish_event(&db, ev, "sent", None).await;
                }
                record_sync(&db, lead_id, "pushed", None).await
            }
            Ok(false) => {
                if let Some(ev) = event_id {
                    crate::handlers::campaign_mapping::finish_event(
                        &db,
                        ev,
                        "failed",
                        Some("CoreSwift is not connected for this workspace"),
                    )
                    .await;
                }
                record_sync(
                    &db,
                    lead_id,
                    "skipped",
                    Some("CoreSwift is not connected for this workspace"),
                )
                .await
            }
            Err(e) => {
                let reason = push_reason(&e);
                if reason == REJECTED_PLAIN {
                    tracing::warn!(
                        %tenant_id,
                        "coreswift refused this workspace's key (401/403) - retrying hourly until it is reconnected"
                    );
                }
                enqueue_push(
                    &db,
                    tenant_id,
                    lead_id,
                    &body,
                    &reason,
                    push_delay_secs(1, &reason),
                    event_id,
                )
                .await;
                if let Some(ev) = event_id {
                    crate::handlers::campaign_mapping::finish_event(
                        &db,
                        ev,
                        "failed",
                        Some(&reason),
                    )
                    .await;
                }
                record_sync(&db, lead_id, "failed", Some(&reason)).await;
            }
        }
    }));
}

/// Boot-time worker: retries queued pushes. Started from `main` next to the other background tasks.
pub fn spawn_push_retry_worker(pool: PgPool) {
    tokio::spawn(crate::db::service_scope(async move {
        let mut ticker =
            tokio::time::interval(std::time::Duration::from_secs(PUSH_SWEEP_INTERVAL_SECS));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            match sweep_pushes_once(&pool).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(retried = n, "coreswift push sweep"),
                Err(e) => tracing::warn!(error = %e, "coreswift push sweep failed"),
            }
        }
    }));
}

/// One row claimed off `coreswift_push_queue` by the retry sweep: (id, tenant_id, payload, attempt,
/// max_attempts, lead_id, event_id). Named so the claim's tuple type stays readable (clippy type).
type ClaimedPush = (Uuid, Uuid, Value, i32, i32, Option<Uuid>, Option<Uuid>);

/// Claims and re-sends at most `PUSH_SWEEP_BATCH` due rows. The claim is a `FOR UPDATE SKIP
/// LOCKED` select plus a conditional status update, so two workers never take the same row.
async fn sweep_pushes_once(pool: &PgPool) -> Result<usize, sqlx::Error> {
    let mut handled = 0usize;
    while handled < PUSH_SWEEP_BATCH {
        let mut tx = pool.begin().await?;
        let claimed: Option<ClaimedPush> = sqlx::query_as(
            "SELECT id, tenant_id, payload, attempt, max_attempts, lead_id, event_id \
                   FROM coreswift_push_queue \
                  WHERE status = 'pending' AND attempt < max_attempts \
                    AND (next_retry_at IS NULL OR next_retry_at <= now()) \
                  ORDER BY created_at ASC LIMIT 1 FOR UPDATE SKIP LOCKED",
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some((id, tenant_id, payload, attempt, max_attempts, lead_id, event_id)) = claimed
        else {
            tx.commit().await?;
            break;
        };
        let taken = sqlx::query(
            "UPDATE coreswift_push_queue SET status = 'sending', attempt = attempt + 1 \
             WHERE id = $1 AND status = 'pending'",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        if taken.rows_affected() == 0 {
            continue;
        }

        let attempted = attempt + 1;

        // A QUEUED CAPTURE FOR A WORKSPACE THAT NO LONGER EXISTS HAS NOWHERE TO GO: retire the row
        // ONCE with the true reason, and write nothing back to a person whose row is gone with it.
        let tenant_alive: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM tenants WHERE id = $1)")
                .bind(tenant_id)
                .fetch_one(pool)
                .await?;
        if !tenant_alive {
            sqlx::query(
                "UPDATE coreswift_push_queue SET status = 'cancelled', last_error = $2 \
                 WHERE id = $1",
            )
            .bind(id)
            .bind("the workspace was deleted, so this capture has nowhere to go")
            .execute(pool)
            .await?;
            tracing::info!(
                %tenant_id,
                queue_row = %id,
                "coreswift push cancelled: the workspace no longer exists"
            );
            handled += 1;
            continue;
        }

        let reason: Option<String> = match push_body_to_coreswift(pool, tenant_id, &payload).await {
            Ok(true) => None,
            Ok(false) => Some("CoreSwift is not connected for this tenant".to_string()),
            Err(e) => Some(push_reason(&e)),
        };
        // A rejected credential is not an attempt against the hub's health: it must keep retrying
        // (hourly) after the customer reconnects. Resetting the counter is what stops a revoked key
        // from exhausting max_attempts and parking live contacts for good.
        let rejected = reason.as_deref() == Some(REJECTED_PLAIN);
        if rejected {
            let _ = sqlx::query("UPDATE coreswift_push_queue SET attempt = 0 WHERE id = $1")
                .bind(id)
                .execute(pool)
                .await;
        }

        match reason {
            None => {
                sqlx::query(
                    "UPDATE coreswift_push_queue SET status = 'sent', sent_at = now(), \
                     last_error = NULL WHERE id = $1",
                )
                .bind(id)
                .execute(pool)
                .await?;
                // The row said "failed" when it was queued; this retry is what makes it true.
                record_sync(pool, lead_id, "pushed", None).await;
                // …and the campaign ledger closes with it, so the event the queue row belongs to is
                // the same fact the screen shows (kanban t_b15aa058).
                if let Some(ev) = event_id {
                    crate::handlers::campaign_mapping::finish_event(pool, ev, "sent", None).await;
                }
            }
            Some(reason) => {
                let exhausted = attempted >= max_attempts && !rejected;
                let delay = push_delay_secs(attempted, &reason);
                sqlx::query(
                    "UPDATE coreswift_push_queue \
                     SET status = CASE WHEN $2 THEN 'failed' ELSE 'pending' END, \
                         last_error = $3, next_retry_at = now() + make_interval(secs => $4) \
                     WHERE id = $1",
                )
                .bind(id)
                .bind(exhausted)
                .bind(reason.chars().take(500).collect::<String>())
                .bind(delay as f64)
                .execute(pool)
                .await?;
                record_sync(pool, lead_id, "failed", Some(&reason)).await;
                if exhausted {
                    if let Some(ev) = event_id {
                        crate::handlers::campaign_mapping::finish_event(
                            pool,
                            ev,
                            "failed",
                            Some(&reason),
                        )
                        .await;
                    }
                    tracing::error!(
                        %tenant_id,
                        "coreswift push gave up after {attempted} attempts: {reason}"
                    );
                } else {
                    tracing::warn!(
                        %tenant_id,
                        "coreswift push retry {attempted} failed, next in {delay}s: {reason}"
                    );
                }
            }
        }
        handled += 1;
    }
    Ok(handled)
}
