//! The onboarding questionnaire — questions the ADMIN owns as data, answers that drive the
//! account (card t_62537e2a).
//!
//! Nothing about the questionnaire is hard-coded. The rows live in
//! `onboarding_forms` / `onboarding_form_versions` / `onboarding_questions`, the admin console
//! edits them (`www-admin/modules/onboarding.js`), the customer wizard renders the PUBLISHED
//! version (`www-app/dashboard/modules/onboarding.js`), and the answers are stored per workspace
//! and per form version so editing the form never rewrites history.
//!
//! # The four doors this module serves
//!
//! * **Admin REST** (owner console, `/api/v1/onboarding/*`): GET the form with its draft and
//!   published versions, POST/PATCH/DELETE a question, POST a reorder, POST a publish.
//! * **Customer REST**: GET `/wizard` (published questions + this workspace's answers),
//!   POST `/answers` (validate + store; `complete: true` marks the version finished).
//! * **MCP**: the six tools registered in `src/mcp_door.rs` call the `mcp_*` functions here, so a
//!   machine and the console take exactly the same path and the same validations.
//! * **Merge tokens**: [`merge_tokens_json`] turns the stored answers into
//!   `{{business.name}}`, `{{business.phone}}`, `{{business.hours}}`, `{{business.booking_link}}`
//!   (plus the owner alert number, the SMS attestation and the preferred-days fallback). The
//!   message renderer consumes the same map, so a text written as
//!   "Hi, this is {{business.name}} — we missed you. Book at {{business.booking_link}}" fills in
//!   from what the wizard collected.
//!
//! # Publishing
//!
//! A version is a row. Editing questions happens on a DRAFT version; [`publish`] flips the draft
//! to `published` and archives the previous published row in one transaction. A workspace that
//! answered version 2 keeps answering version 2's question set — its answers carry the version id.
//! A workspace with no published version of its own reads the platform default (tenant_id IS NULL)
//! seeded by migration 000087, so a brand-new account has a wizard before any admin touches it.
//!
//! # Required means the minimum to go live
//!
//! Only VISIBLE questions are required-checked: a required question whose `show_if` condition is
//! not met is skipped, and optional answers never block completion. The seeded default marks the
//! card's five minimum questions required and leaves the booking link (and its conditional
//! preferred-days fallback) optional.

use axum::extract::{Extension, Path, State};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::config::Claims;
use crate::error::AppError;
use crate::state::AppState;

type ApiResult<T> = Result<T, AppError>;

/// The question types the console offers and the API accepts.
pub const QUESTION_TYPES: [&str; 10] = [
    "text",
    "textarea",
    "url",
    "phone",
    "email",
    "number",
    "select",
    "multiselect",
    "toggle",
    "hours",
];

/// The conditional operators. `show_if` is `{question_key, operator, value}`.
pub const CONDITIONAL_OPERATORS: [&str; 7] = [
    "is_empty",
    "is_not_empty",
    "equals",
    "not_equals",
    "contains",
    "is_true",
    "is_false",
];

/// What `{{business.booking_link}}` renders as when the workspace gave no booking link: the
/// templates then ask for preferred days instead of dropping a broken link.
pub const NO_BOOKING_LINK_SENTENCE: &str =
    "reply with the days that suit you and we will confirm a time";

/// The question shape both doors read and write.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Question {
    pub id: Uuid,
    pub key: String,
    pub label: String,
    pub help_text: Option<String>,
    #[sqlx(rename = "type")]
    pub qtype: String,
    pub options: Value,
    pub required: bool,
    pub position: i32,
    pub validation: Option<Value>,
    pub conditional: Option<Value>,
    pub maps_to: Option<String>,
    pub is_active: bool,
}

impl Question {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "key": self.key,
            "label": self.label,
            "help_text": self.help_text,
            "type": self.qtype,
            "options": self.options,
            "required": self.required,
            "position": self.position,
            "validation": self.validation,
            "conditional": self.conditional,
            "maps_to": self.maps_to,
            "is_active": self.is_active,
        })
    }
}

/// A version row with the fields the doors report.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Version {
    pub id: Uuid,
    pub version: i32,
    pub status: String,
}

impl Version {
    fn to_json(&self) -> Value {
        json!({ "form_version_id": self.id, "version": self.version, "status": self.status })
    }
}

// ---------------------------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------------------------

/// Mounted by `src/routes.rs` under `/api/v1/onboarding`, inside the protected router (the app's
/// `auth_middleware` has already turned the bearer into `Claims` and scoped the DB to `claims.aid`).
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/form", get(get_form))
        .route("/wizard", get(get_wizard))
        .route("/answers", get(get_answers).post(post_answers))
        .route("/questions", post(create_question))
        .route("/questions/reorder", post(reorder_questions))
        .route(
            "/questions/:id",
            patch(update_question).delete(delete_question),
        )
        .route("/publish", post(publish_form))
}

/// May this session edit the questionnaire? The account owner (the role signup mints), a tenant
/// company admin, or a platform operator. A plain member may read the wizard and answer it.
pub fn may_manage(claims: &Claims) -> bool {
    crate::auth::middleware::is_platform_admin(&claims.role)
        || matches!(claims.role.as_str(), "account_owner" | "company_admin")
}

fn require_manage(claims: &Claims) -> Result<(), AppError> {
    if may_manage(claims) {
        Ok(())
    } else {
        Err(AppError::Forbidden(
            "Only the workspace owner or a company admin can edit the onboarding questions.".into(),
        ))
    }
}

// ---------------------------------------------------------------------------------------------
// Form / version resolution
// ---------------------------------------------------------------------------------------------

/// The workspace's own form id, if it has one.
async fn workspace_form_id(pool: &PgPool, tenant: Uuid) -> Result<Option<Uuid>, AppError> {
    let id: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM onboarding_forms WHERE tenant_id = $1 LIMIT 1")
            .bind(tenant)
            .fetch_optional(pool)
            .await?;
    Ok(id)
}

/// The platform-default form id (tenant_id IS NULL).
async fn default_form_id(pool: &PgPool) -> Result<Option<Uuid>, AppError> {
    let id: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM onboarding_forms WHERE tenant_id IS NULL LIMIT 1")
            .fetch_optional(pool)
            .await?;
    Ok(id)
}

/// The workspace's form, created on first use from the platform default's questions.
///
/// A new workspace form starts with a DRAFT version (not published): the customer keeps reading
/// the platform default until the admin presses publish, so an empty workspace can never leave a
/// customer staring at a blank wizard.
async fn ensure_workspace_form(pool: &PgPool, tenant: Uuid) -> Result<Uuid, AppError> {
    if let Some(id) = workspace_form_id(pool, tenant).await? {
        return Ok(id);
    }
    let id = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO onboarding_forms (id, tenant_id, name) VALUES ($1, $2, 'Business onboarding') \
         ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(tenant)
    .execute(pool)
    .await;
    match inserted {
        Ok(r) if r.rows_affected() == 1 => Ok(id),
        // A racing first request won; its row is the form.
        Ok(_) => workspace_form_id(pool, tenant)
            .await?
            .ok_or_else(|| AppError::Internal("onboarding form insert did not settle".into())),
        Err(e) => Err(AppError::from(e)),
    }
}

/// The published version of one form.
async fn published_version(pool: &PgPool, form_id: Uuid) -> Result<Option<Version>, AppError> {
    let row = sqlx::query_as::<_, Version>(
        "SELECT id, version, status FROM onboarding_form_versions \
         WHERE form_id = $1 AND status = 'published' LIMIT 1",
    )
    .bind(form_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// The version a CUSTOMER answers: the workspace's published version, else the platform default's.
/// `None` only if neither exists (a broken install — the migration seeds the default).
async fn live_version(
    pool: &PgPool,
    tenant: Uuid,
) -> Result<Option<(Version, &'static str)>, AppError> {
    if let Some(form_id) = workspace_form_id(pool, tenant).await? {
        if let Some(v) = published_version(pool, form_id).await? {
            return Ok(Some((v, "workspace")));
        }
    }
    if let Some(form_id) = default_form_id(pool).await? {
        if let Some(v) = published_version(pool, form_id).await? {
            return Ok(Some((v, "platform_default")));
        }
    }
    Ok(None)
}

/// The questions of one version, ordered the way the admin arranged them.
async fn questions_for(pool: &PgPool, version_id: Uuid) -> Result<Vec<Question>, AppError> {
    let rows = sqlx::query_as::<_, Question>(
        "SELECT id, key, label, help_text, type, options, required, position, validation, \
                conditional, maps_to, is_active \
         FROM onboarding_questions WHERE form_version_id = $1 \
         ORDER BY position ASC, created_at ASC",
    )
    .bind(version_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// The editable draft for this workspace: created (and seeded from the current published version,
/// else from the platform default) when none exists. Returns the form id and the draft version.
async fn ensure_draft(pool: &PgPool, tenant: Uuid) -> Result<(Uuid, Version), AppError> {
    let form_id = ensure_workspace_form(pool, tenant).await?;
    if let Some(draft) = sqlx::query_as::<_, Version>(
        "SELECT id, version, status FROM onboarding_form_versions \
         WHERE form_id = $1 AND status = 'draft' LIMIT 1",
    )
    .bind(form_id)
    .fetch_optional(pool)
    .await?
    {
        return Ok((form_id, draft));
    }

    // Seed the new draft from the newest published version of this form, else from the platform
    // default's published version (so the admin starts from the questions a customer already has,
    // not from an empty page).
    let source: Option<Uuid> = match published_version(pool, form_id).await? {
        Some(v) => Some(v.id),
        None => match default_form_id(pool).await? {
            Some(default_form) => published_version(pool, default_form).await?.map(|v| v.id),
            None => None,
        },
    };

    let next_number: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(version), 0) + 1 FROM onboarding_form_versions WHERE form_id = $1",
    )
    .bind(form_id)
    .fetch_one(pool)
    .await?;

    let draft = Version {
        id: Uuid::new_v4(),
        version: next_number,
        status: "draft".into(),
    };
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO onboarding_form_versions (id, form_id, tenant_id, version, status) \
         VALUES ($1, $2, $3, $4, 'draft')",
    )
    .bind(draft.id)
    .bind(form_id)
    .bind(tenant)
    .bind(draft.version)
    .execute(&mut *tx)
    .await?;
    if let Some(source) = source {
        sqlx::query(
            "INSERT INTO onboarding_questions \
                (id, form_version_id, tenant_id, key, label, help_text, type, options, required, \
                 position, validation, conditional, maps_to, is_active) \
             SELECT gen_random_uuid(), $1, $2, key, label, help_text, type, options, required, \
                    position, validation, conditional, maps_to, is_active \
             FROM onboarding_questions WHERE form_version_id = $3",
        )
        .bind(draft.id)
        .bind(tenant)
        .bind(source)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok((form_id, draft))
}

/// Load one question and prove it belongs to this workspace's DRAFT. A foreign id answers
/// `not_found` — never `forbidden` (the fleet rule: an id outside the scope is not ours to name).
async fn draft_question(
    pool: &PgPool,
    tenant: Uuid,
    id: Uuid,
) -> Result<(Uuid, Version, Question), AppError> {
    let (form_id, draft) = ensure_draft(pool, tenant).await?;
    let q = sqlx::query_as::<_, Question>(
        "SELECT id, key, label, help_text, type, options, required, position, validation, \
                conditional, maps_to, is_active \
         FROM onboarding_questions WHERE id = $1 AND form_version_id = $2",
    )
    .bind(id)
    .bind(draft.id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AppError::NotFound("question not found".into()))?;
    Ok((form_id, draft, q))
}

// ---------------------------------------------------------------------------------------------
// Question definition validation (one implementation, both doors)
// ---------------------------------------------------------------------------------------------

fn clean_key(raw: &str) -> Result<String, AppError> {
    let key = raw.trim().to_ascii_lowercase();
    if key.len() < 2 || key.len() > 48 {
        return Err(AppError::Unprocessable(
            "key: use 2 to 48 characters".into(),
        ));
    }
    if !key
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Err(AppError::Unprocessable(
            "key: use lowercase letters, digits and underscores only (it becomes a merge token and an API field)"
                .into(),
        ));
    }
    Ok(key)
}

fn clean_label(raw: &str) -> Result<String, AppError> {
    let label = raw.trim();
    if label.len() < 2 || label.len() > 200 {
        return Err(AppError::Unprocessable(
            "label: use 2 to 200 characters".into(),
        ));
    }
    Ok(label.to_string())
}

fn clean_type(raw: &str) -> Result<String, AppError> {
    let t = raw.trim().to_ascii_lowercase();
    if !QUESTION_TYPES.contains(&t.as_str()) {
        return Err(AppError::Unprocessable(format!(
            "type: use one of {}",
            QUESTION_TYPES.join(", ")
        )));
    }
    Ok(t)
}

/// `options` is a JSON array of strings; a select/multiselect needs at least two.
fn clean_options(raw: Option<&Value>, qtype: &str) -> Result<Value, AppError> {
    let arr = match raw {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let s = item
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        AppError::Unprocessable(
                            "options: every option must be a non-empty string".into(),
                        )
                    })?;
                if out.iter().any(|existing: &String| existing == s) {
                    return Err(AppError::Unprocessable(format!(
                        "options: {s:?} is listed twice"
                    )));
                }
                out.push(s.to_string());
            }
            out
        }
        Some(_) => {
            return Err(AppError::Unprocessable(
                "options: must be an array of strings".into(),
            ))
        }
    };
    if matches!(qtype, "select" | "multiselect") && arr.len() < 2 {
        return Err(AppError::Unprocessable(
            "options: a select question needs at least two choices".into(),
        ));
    }
    Ok(Value::Array(arr.into_iter().map(Value::String).collect()))
}

fn clean_maps_to(raw: Option<&str>) -> Result<Option<String>, AppError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(token) => {
            let rest = token.strip_prefix("business.").ok_or_else(|| {
                AppError::Unprocessable(
                    "maps_to: use a business.* merge token, for example business.name".into(),
                )
            })?;
            if rest.is_empty()
                || !rest
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            {
                return Err(AppError::Unprocessable(
                    "maps_to: use a business.* merge token, for example business.booking_link"
                        .into(),
                ));
            }
            Ok(Some(format!("business.{rest}")))
        }
    }
}

/// `validation` is `{regex?, format?, min?, max?, message?}`. A regex is compiled here so an admin
/// cannot ship a pattern that would blow up at send time.
fn clean_validation(raw: Option<&Value>) -> Result<Option<Value>, AppError> {
    let Some(v) = raw else { return Ok(None) };
    if v.is_null() {
        return Ok(None);
    }
    let obj = v
        .as_object()
        .ok_or_else(|| AppError::Unprocessable("validation: must be an object".into()))?;
    let mut out = Map::new();
    if let Some(regex) = obj.get("regex").and_then(Value::as_str).map(str::trim) {
        if !regex.is_empty() {
            regex::Regex::new(regex)
                .map_err(|e| AppError::Unprocessable(format!("validation.regex: {e}")))?;
            out.insert("regex".into(), Value::String(regex.to_string()));
        }
    }
    if let Some(format) = obj.get("format").and_then(Value::as_str).map(str::trim) {
        if !format.is_empty() {
            out.insert("format".into(), Value::String(format.to_ascii_lowercase()));
        }
    }
    for bound in ["min", "max"] {
        if let Some(n) = obj.get(bound).and_then(Value::as_i64) {
            if n < 0 {
                return Err(AppError::Unprocessable(format!(
                    "validation.{bound}: cannot be negative"
                )));
            }
            out.insert(bound.into(), json!(n));
        }
    }
    if let Some(message) = obj.get("message").and_then(Value::as_str).map(str::trim) {
        if !message.is_empty() {
            out.insert(
                "message".into(),
                Value::String(message.chars().take(200).collect()),
            );
        }
    }
    if out.is_empty() {
        Ok(None)
    } else {
        Ok(Some(Value::Object(out)))
    }
}

/// `conditional` is `{question_key, operator, value?}` — the `show_if` of a question.
fn clean_conditional(raw: Option<&Value>) -> Result<Option<Value>, AppError> {
    let Some(v) = raw else { return Ok(None) };
    if v.is_null() {
        return Ok(None);
    }
    let obj = v
        .as_object()
        .ok_or_else(|| AppError::Unprocessable("conditional: must be an object".into()))?;
    let question_key = obj
        .get("question_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::Unprocessable(
                "conditional.question_key: name the question this depends on".into(),
            )
        })?;
    let operator = obj
        .get("operator")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "is_not_empty".into());
    if !CONDITIONAL_OPERATORS.contains(&operator.as_str()) {
        return Err(AppError::Unprocessable(format!(
            "conditional.operator: use one of {}",
            CONDITIONAL_OPERATORS.join(", ")
        )));
    }
    let mut out = Map::new();
    out.insert(
        "question_key".into(),
        Value::String(question_key.to_ascii_lowercase()),
    );
    out.insert("operator".into(), Value::String(operator.clone()));
    if matches!(operator.as_str(), "equals" | "not_equals" | "contains") {
        let value = obj.get("value").cloned().unwrap_or(Value::Null);
        out.insert("value".into(), value);
    }
    Ok(Some(Value::Object(out)))
}

// ---------------------------------------------------------------------------------------------
// Answer validation
// ---------------------------------------------------------------------------------------------

/// Is this answer "no answer at all"? A blank string, an empty array, a null, or a JSON string of
/// whitespace all count — otherwise a required text field would pass with a single space.
fn is_empty_value(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    }
}

fn bound(validation: Option<&Value>, name: &str) -> Option<i64> {
    validation.and_then(|v| v.get(name)).and_then(Value::as_i64)
}

fn digits_of(raw: &str) -> String {
    raw.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// Validate one answer against its question definition. `Ok(())` or the sentence the wizard (and
/// the MCP caller) shows, prefixed with the key so a machine can attribute it.
pub fn validate_value(q: &Question, value: &Value) -> Result<(), String> {
    let validation = q.validation.as_ref();
    let sentence = |msg: String| -> String { format!("{}: {}", q.key, msg) };
    let custom = |default: &str| -> String {
        validation
            .and_then(|v| v.get("message"))
            .and_then(Value::as_str)
            .unwrap_or(default)
            .to_string()
    };

    // Type-specific checks.
    let text: String = match q.qtype.as_str() {
        "toggle" => {
            let on = value.as_bool().unwrap_or(false);
            // A `false` toggle is a real answer (the attestation was refused), so it is returned
            // as an error here only when the admin made the question required; the caller decides
            // that by calling this only for visible questions.
            if !on && q.required {
                return Err(sentence(custom(&format!("{} must be confirmed", q.label))));
            }
            return Ok(());
        }
        "number" => {
            let n = match value {
                Value::Number(n) => n.as_f64(),
                Value::String(s) => s.trim().parse::<f64>().ok(),
                _ => None,
            };
            let n = n.ok_or_else(|| sentence(custom("enter a number")))?;
            if let Some(min) = bound(validation, "min") {
                if n < min as f64 {
                    return Err(sentence(custom(&format!("must be at least {min}"))));
                }
            }
            if let Some(max) = bound(validation, "max") {
                if n > max as f64 {
                    return Err(sentence(custom(&format!("must be at most {max}"))));
                }
            }
            return Ok(());
        }
        "select" => {
            let s = value
                .as_str()
                .map(str::trim)
                .ok_or_else(|| sentence(custom("choose one of the options")))?;
            let ok = q
                .options
                .as_array()
                .map(|opts| opts.iter().any(|o| o.as_str() == Some(s)))
                .unwrap_or(false);
            if !ok {
                return Err(sentence(custom("choose one of the options")));
            }
            return Ok(());
        }
        "multiselect" => {
            let items = value
                .as_array()
                .ok_or_else(|| sentence(custom("choose from the options")))?;
            let opts = q.options.as_array().cloned().unwrap_or_default();
            for item in items {
                let s = item
                    .as_str()
                    .ok_or_else(|| sentence(custom("choose from the options")))?;
                if !opts.iter().any(|o| o.as_str() == Some(s)) {
                    return Err(sentence(custom("choose from the options")));
                }
            }
            return Ok(());
        }
        "phone" => {
            let raw = match value {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => return Err(sentence(custom("enter a phone number"))),
            };
            let digits = digits_of(&raw);
            let min = bound(validation, "min").unwrap_or(7);
            let max = bound(validation, "max").unwrap_or(15);
            if (digits.len() as i64) < min || (digits.len() as i64) > max {
                return Err(sentence(custom(
                    "enter a full phone number, including the area code",
                )));
            }
            digits
        }
        "url" => {
            let s = value
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| sentence(custom("enter a full web address")))?;
            let parsed = url::Url::parse(s).map_err(|_| {
                sentence(custom(
                    "enter a full web address starting with http:// or https://",
                ))
            })?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(sentence(custom(
                    "enter a full web address starting with http:// or https://",
                )));
            }
            s.to_string()
        }
        "email" => {
            let s = value
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| sentence(custom("enter an email address")))?;
            let at = s.find('@');
            let valid =
                matches!(at, Some(i) if i > 0 && s[i + 1..].contains('.') && !s.ends_with('.'));
            if !valid {
                return Err(sentence(custom("enter a valid email address")));
            }
            s.to_string()
        }
        // text / textarea / hours
        _ => value
            .as_str()
            .ok_or_else(|| sentence(custom("enter text")))?
            .trim()
            .to_string(),
    };

    // Length bounds + the admin's own regex, for the string-shaped types.
    let len = text.chars().count() as i64;
    if let Some(min) = bound(validation, "min") {
        if len < min {
            return Err(sentence(custom(&format!(
                "must be at least {min} characters"
            ))));
        }
    }
    if let Some(max) = bound(validation, "max") {
        if len > max {
            return Err(sentence(custom(&format!(
                "must be at most {max} characters"
            ))));
        }
    }
    if let Some(pattern) = validation
        .and_then(|v| v.get("regex"))
        .and_then(Value::as_str)
    {
        if let Ok(re) = regex::Regex::new(pattern) {
            if !re.is_match(&text) {
                return Err(sentence(custom("does not match the required format")));
            }
        }
    }
    Ok(())
}

/// Is this question visible, given the answers so far? No `conditional` = always visible.
pub fn is_visible(q: &Question, answers: &Map<String, Value>) -> bool {
    let Some(cond) = q.conditional.as_ref().filter(|c| !c.is_null()) else {
        return true;
    };
    let Some(key) = cond.get("question_key").and_then(Value::as_str) else {
        return true;
    };
    let op = cond
        .get("operator")
        .and_then(Value::as_str)
        .unwrap_or("is_not_empty");
    let current = answers.get(key).cloned().unwrap_or(Value::Null);
    let expected = cond.get("value").cloned().unwrap_or(Value::Null);
    match op {
        "is_empty" => is_empty_value(&current),
        "is_not_empty" => !is_empty_value(&current),
        "equals" => current == expected,
        "not_equals" => current != expected,
        "contains" => match (&current, &expected) {
            (Value::Array(items), _) => items.contains(&expected),
            (Value::String(s), Value::String(needle)) => s.contains(needle),
            _ => false,
        },
        "is_true" => current.as_bool() == Some(true),
        "is_false" => current.as_bool() != Some(true),
        _ => true,
    }
}

// ---------------------------------------------------------------------------------------------
// Answers + merge tokens
// ---------------------------------------------------------------------------------------------

/// Stored answers for a tenant, most recently updated first.
async fn stored_answers(
    pool: &PgPool,
    tenant: Uuid,
    version_id: Option<Uuid>,
) -> Result<Vec<(Uuid, String, Option<String>, Value)>, AppError> {
    let rows = match version_id {
        Some(v) => {
            sqlx::query(
                "SELECT form_version_id, question_key, maps_to, value FROM onboarding_answers \
                 WHERE tenant_id = $1 AND form_version_id = $2 ORDER BY updated_at DESC",
            )
            .bind(tenant)
            .bind(v)
            .fetch_all(pool)
            .await?
        }
        None => {
            sqlx::query(
                "SELECT form_version_id, question_key, maps_to, value FROM onboarding_answers \
                 WHERE tenant_id = $1 ORDER BY updated_at DESC",
            )
            .bind(tenant)
            .fetch_all(pool)
            .await?
        }
    };
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push((
            r.try_get("form_version_id")?,
            r.try_get("question_key")?,
            r.try_get("maps_to").ok().flatten(),
            r.try_get::<Option<Value>, _>("value")?
                .unwrap_or(Value::Null),
        ));
    }
    Ok(out)
}

/// Prefill for a LIVE version: the answers stored against this version, plus — for every question
/// the version still carries that has no answer of its own — the tenant's most recently updated
/// answer to the same `question_key` on ANY version (card t_18ff0fe3).
///
/// Publishing archives the live version and promotes the draft, so a republish changes the version
/// id and a version-scoped read would blank a wizard the customer had already answered. Only the
/// READ falls back; writes stay version-scoped (`post_answers` binds `version.id`), so history is
/// never rewritten. The fallback is limited to the keys `questions` carries: a question the new
/// version dropped retires its answer instead of resurrecting it as an invisible prefill.
async fn prefill_answers(
    pool: &PgPool,
    tenant: Uuid,
    version_id: Uuid,
    questions: &[Question],
) -> Result<Vec<(Uuid, String, Option<String>, Value)>, AppError> {
    let mut out = stored_answers(pool, tenant, Some(version_id)).await?;
    let have: std::collections::HashSet<&str> = out.iter().map(|(_, k, _, _)| k.as_str()).collect();
    let missing: Vec<String> = questions
        .iter()
        .filter(|q| !have.contains(q.key.as_str()))
        .map(|q| q.key.clone())
        .collect();
    if missing.is_empty() {
        return Ok(out);
    }
    let rows = sqlx::query(
        "SELECT DISTINCT ON (question_key) form_version_id, question_key, maps_to, value \
         FROM onboarding_answers WHERE tenant_id = $1 AND question_key = ANY($2) \
         ORDER BY question_key ASC, updated_at DESC",
    )
    .bind(tenant)
    .bind(&missing)
    .fetch_all(pool)
    .await?;
    for r in rows {
        out.push((
            r.try_get("form_version_id")?,
            r.try_get("question_key")?,
            r.try_get("maps_to").ok().flatten(),
            r.try_get::<Option<Value>, _>("value")?
                .unwrap_or(Value::Null),
        ));
    }
    Ok(out)
}

/// The merge-token map (`business.name` -> value). Prefers answers of the CURRENT published
/// version; falls back to the most recently updated earlier answers so a form change never blanks
/// a live profile. `business.booking_link` degrades to the preferred-days sentence when empty.
pub async fn tokens_map(
    pool: &PgPool,
    tenant: Uuid,
) -> Result<std::collections::HashMap<String, String>, sqlx::Error> {
    let mut tokens: std::collections::HashMap<String, String> = std::collections::HashMap::new();

    // The tenant's own name is the LAST-RESORT business name (the message renderer has always
    // resolved it that way). It is held aside and only used when no ANSWER fills business.name —
    // seeding it into the map first would let `or_insert` below keep the workspace name and the
    // owner's own "Business name" answer would never reach {{business.name}}.
    let tenant_name: Option<String> =
        sqlx::query_scalar::<_, String>("SELECT name FROM tenants WHERE id = $1")
            .bind(tenant)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty());

    let current: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM onboarding_form_versions WHERE id = ( \
             SELECT v.id FROM onboarding_form_versions v \
             JOIN onboarding_forms f ON f.id = v.form_id \
             WHERE v.status = 'published' AND (f.tenant_id = $1 OR f.tenant_id IS NULL) \
             ORDER BY (f.tenant_id IS NULL) ASC LIMIT 1)",
    )
    .bind(tenant)
    .fetch_optional(pool)
    .await?;

    let rows = match current {
        Some(v) => {
            sqlx::query(
                "SELECT form_version_id, question_key, maps_to, value FROM onboarding_answers \
                 WHERE tenant_id = $1 AND form_version_id = $2 ORDER BY updated_at DESC",
            )
            .bind(tenant)
            .bind(v)
            .fetch_all(pool)
            .await?
        }
        None => Vec::new(),
    };

    // Most recent first: insert only when absent, so the newest answer wins and older versions only
    // fill gaps.
    let fallback_rows: Vec<sqlx::postgres::PgRow> = if rows.is_empty() {
        sqlx::query(
            "SELECT form_version_id, question_key, maps_to, value FROM onboarding_answers \
             WHERE tenant_id = $1 ORDER BY updated_at DESC",
        )
        .bind(tenant)
        .fetch_all(pool)
        .await?
    } else {
        Vec::new()
    };

    for r in rows.iter().chain(fallback_rows.iter()) {
        let key: String = r.try_get("question_key")?;
        let value: Value = r
            .try_get::<Option<Value>, _>("value")?
            .unwrap_or(Value::Null);
        let maps_to: Option<String> = r.try_get("maps_to").ok().flatten();
        if is_empty_value(&value) {
            continue;
        }
        let text = match &value {
            Value::String(s) => s.trim().to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            other => other.to_string(),
        };
        for token in [
            maps_to
                .as_deref()
                .map(str::to_string)
                .unwrap_or_else(|| format!("business.{key}")),
            format!("business.{key}"),
        ] {
            tokens.entry(token).or_insert_with(|| text.clone());
        }
    }

    // The workspace name only fills the gap an answer left behind.
    if !tokens.contains_key("business.name") {
        if let Some(name) = tenant_name {
            tokens.insert("business.name".into(), name);
        }
    }

    // The conditional example from the card: with no booking link, templates ask for preferred
    // days instead of dropping a broken link.
    if tokens
        .get("business.booking_link")
        .map(|v| v.trim().is_empty())
        .unwrap_or(true)
    {
        let sentence = match tokens.get("business.preferred_days") {
            Some(days) if !days.trim().is_empty() => format!(
                "reply with the days that suit you (your preferred days: {days}) and we will confirm a time"
            ),
            _ => NO_BOOKING_LINK_SENTENCE.to_string(),
        };
        tokens.insert("business.booking_link".into(), sentence);
    }

    Ok(tokens)
}

/// The token map as JSON for the API/MCP answers (one object, stable key order irrelevant).
pub async fn merge_tokens_json(pool: &PgPool, tenant: Uuid) -> Result<Value, AppError> {
    let map = tokens_map(pool, tenant).await?;
    Ok(json!(map))
}

// ---------------------------------------------------------------------------------------------
// REST: admin (owner console)
// ---------------------------------------------------------------------------------------------

async fn get_form(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> ApiResult<Json<Value>> {
    require_manage(&claims)?;
    let tenant = claims.aid;
    let (form_id, draft) = ensure_draft(&state.pool, tenant).await?;
    let published = published_version(&state.pool, form_id).await?;
    let draft_questions = questions_for(&state.pool, draft.id).await?;
    let answer_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM onboarding_answers WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_one(&state.pool)
            .await?;
    let (live, live_source) = match live_version(&state.pool, tenant).await? {
        Some((v, source)) => (Some(v), source),
        None => (None, "none"),
    };
    Ok(Json(json!({
        "form": { "id": form_id, "tenant_id": tenant },
        "draft": {
            "form_version_id": draft.id,
            "version": draft.version,
            "questions": draft_questions.iter().map(Question::to_json).collect::<Vec<_>>(),
        },
        "published": published.as_ref().map(Version::to_json),
        "live": live.as_ref().map(Version::to_json),
        "live_source": live_source,
        "answers_count": answer_count,
    })))
}

async fn create_question(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    require_manage(&claims)?;
    let tenant = claims.aid;
    let (_, draft) = ensure_draft(&state.pool, tenant).await?;

    let key = clean_key(
        body.get("key")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::Unprocessable("key: is required".into()))?,
    )?;
    let label = clean_label(
        body.get("label")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::Unprocessable("label: is required".into()))?,
    )?;
    let qtype = clean_type(body.get("type").and_then(Value::as_str).unwrap_or("text"))?;
    let options = clean_options(body.get("options"), &qtype)?;
    let maps_to = clean_maps_to(body.get("maps_to").and_then(Value::as_str))?;
    let validation = clean_validation(body.get("validation"))?;
    let conditional = clean_conditional(body.get("conditional"))?;
    let required = body
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_active = body
        .get("is_active")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let help_text = body
        .get("help_text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(500).collect::<String>());

    if conditional
        .as_ref()
        .and_then(|c| c.get("question_key"))
        .and_then(Value::as_str)
        .map(|k| k == key)
        .unwrap_or(false)
    {
        return Err(AppError::Unprocessable(
            "conditional.question_key: a question cannot depend on itself".into(),
        ));
    }

    let position: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(position), -1) + 1 FROM onboarding_questions WHERE form_version_id = $1",
    )
    .bind(draft.id)
    .fetch_one(&state.pool)
    .await?;

    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO onboarding_questions \
            (id, form_version_id, tenant_id, key, label, help_text, type, options, required, \
             position, validation, conditional, maps_to, is_active) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
    )
    .bind(id)
    .bind(draft.id)
    .bind(tenant)
    .bind(&key)
    .bind(&label)
    .bind(&help_text)
    .bind(&qtype)
    .bind(&options)
    .bind(required)
    .bind(position)
    .bind(&validation)
    .bind(&conditional)
    .bind(&maps_to)
    .bind(is_active)
    .execute(&state.pool)
    .await
    .map_err(|e| match &e {
        sqlx::Error::Database(db)
            if db.constraint() == Some("onboarding_questions_version_key_key") =>
        {
            AppError::Conflict(format!(
                "key: {:?} is already used by another question",
                key
            ))
        }
        _ => AppError::from(e),
    })?;

    let q = Question {
        id,
        key,
        label,
        help_text,
        qtype,
        options,
        required,
        position,
        validation,
        conditional,
        maps_to,
        is_active,
    };
    Ok(Json(
        json!({ "question": q.to_json(), "form_version_id": draft.id }),
    ))
}

async fn update_question(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path(id): Path<Uuid>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    require_manage(&claims)?;
    let (_, draft, existing) = draft_question(&state.pool, claims.aid, id).await?;

    let key = match body.get("key").and_then(Value::as_str) {
        Some(k) => clean_key(k)?,
        None => existing.key.clone(),
    };
    let label = match body.get("label").and_then(Value::as_str) {
        Some(l) => clean_label(l)?,
        None => existing.label.clone(),
    };
    let qtype = match body.get("type").and_then(Value::as_str) {
        Some(t) => clean_type(t)?,
        None => existing.qtype.clone(),
    };
    let options = if body.get("options").is_some() {
        clean_options(body.get("options"), &qtype)?
    } else {
        clean_options(Some(&existing.options), &qtype)?
    };
    let maps_to = if body.get("maps_to").is_some() {
        clean_maps_to(body.get("maps_to").and_then(Value::as_str))?
    } else {
        existing.maps_to.clone()
    };
    let validation = if body.get("validation").is_some() {
        clean_validation(body.get("validation"))?
    } else {
        existing.validation.clone()
    };
    let conditional = if body.get("conditional").is_some() {
        clean_conditional(body.get("conditional"))?
    } else {
        existing.conditional.clone()
    };
    let required = body
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(existing.required);
    let is_active = body
        .get("is_active")
        .and_then(Value::as_bool)
        .unwrap_or(existing.is_active);
    let help_text = if body.get("help_text").is_some() {
        body.get("help_text")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(500).collect::<String>())
    } else {
        existing.help_text.clone()
    };

    if conditional
        .as_ref()
        .and_then(|c| c.get("question_key"))
        .and_then(Value::as_str)
        .map(|k| k == key)
        .unwrap_or(false)
    {
        return Err(AppError::Unprocessable(
            "conditional.question_key: a question cannot depend on itself".into(),
        ));
    }

    sqlx::query(
        "UPDATE onboarding_questions SET key=$1, label=$2, help_text=$3, type=$4, options=$5, \
            required=$6, validation=$7, conditional=$8, maps_to=$9, is_active=$10, updated_at=now() \
         WHERE id = $11 AND form_version_id = $12",
    )
    .bind(&key)
    .bind(&label)
    .bind(&help_text)
    .bind(&qtype)
    .bind(&options)
    .bind(required)
    .bind(&validation)
    .bind(&conditional)
    .bind(&maps_to)
    .bind(is_active)
    .bind(id)
    .bind(draft.id)
    .execute(&state.pool)
    .await
    .map_err(|e| match &e {
        sqlx::Error::Database(db) if db.constraint() == Some("onboarding_questions_version_key_key") => {
            AppError::Conflict(format!("key: {:?} is already used by another question", key))
        }
        _ => AppError::from(e),
    })?;

    let q = Question {
        id,
        key,
        label,
        help_text,
        qtype,
        options,
        required,
        position: existing.position,
        validation,
        conditional,
        maps_to,
        is_active,
    };
    Ok(Json(
        json!({ "question": q.to_json(), "form_version_id": draft.id }),
    ))
}

async fn delete_question(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    require_manage(&claims)?;
    let (_, draft, _) = draft_question(&state.pool, claims.aid, id).await?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("DELETE FROM onboarding_questions WHERE id = $1 AND form_version_id = $2")
        .bind(id)
        .bind(draft.id)
        .execute(&mut *tx)
        .await?;
    // Close the gap so positions stay 0..n-1 (the wizard and the console both rely on order).
    sqlx::query(
        "UPDATE onboarding_questions SET position = ordered.new_position \
         FROM (SELECT id, ROW_NUMBER() OVER (ORDER BY position, created_at) - 1 AS new_position \
               FROM onboarding_questions WHERE form_version_id = $1) AS ordered \
         WHERE onboarding_questions.id = ordered.id \
           AND onboarding_questions.position <> ordered.new_position",
    )
    .bind(draft.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let questions = questions_for(&state.pool, draft.id).await?;
    Ok(Json(json!({
        "deleted": id,
        "form_version_id": draft.id,
        "questions": questions.iter().map(Question::to_json).collect::<Vec<_>>(),
    })))
}

async fn reorder_questions(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    require_manage(&claims)?;
    let tenant = claims.aid;
    let (_, draft) = ensure_draft(&state.pool, tenant).await?;

    let ids: Vec<Uuid> = body
        .get("order")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            AppError::Unprocessable("order: is required (an array of question ids)".into())
        })?
        .iter()
        .map(|v| {
            v.as_str()
                .and_then(|s| Uuid::parse_str(s.trim()).ok())
                .ok_or_else(|| {
                    AppError::Unprocessable("order: every entry must be a question id".into())
                })
        })
        .collect::<Result<_, _>>()?;

    let existing = questions_for(&state.pool, draft.id).await?;
    if ids.len() != existing.len() {
        return Err(AppError::Unprocessable(format!(
            "order: list every question exactly once ({} questions, {} ids given)",
            existing.len(),
            ids.len()
        )));
    }
    let mut seen = std::collections::HashSet::new();
    for id in &ids {
        if !existing.iter().any(|q| q.id == *id) {
            return Err(AppError::NotFound(
                "order: one of the ids is not a question in this draft".into(),
            ));
        }
        if !seen.insert(*id) {
            return Err(AppError::Unprocessable(
                "order: an id is listed twice".into(),
            ));
        }
    }

    let mut tx = state.pool.begin().await?;
    for (position, id) in ids.iter().enumerate() {
        sqlx::query(
            "UPDATE onboarding_questions SET position = $1, updated_at = now() \
             WHERE id = $2 AND form_version_id = $3",
        )
        .bind(position as i32)
        .bind(id)
        .bind(draft.id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    let questions = questions_for(&state.pool, draft.id).await?;
    Ok(Json(json!({
        "form_version_id": draft.id,
        "questions": questions.iter().map(Question::to_json).collect::<Vec<_>>(),
    })))
}

async fn publish_form(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> ApiResult<Json<Value>> {
    require_manage(&claims)?;
    Ok(Json(publish(&state.pool, claims.aid).await?))
}

// ---------------------------------------------------------------------------------------------
// REST: customer wizard
// ---------------------------------------------------------------------------------------------

async fn get_wizard(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> ApiResult<Json<Value>> {
    let tenant = claims.aid;
    let (version, source) = live_version(&state.pool, tenant)
        .await?
        .ok_or_else(|| AppError::NotFound("no onboarding form is published".into()))?;
    let questions = questions_for(&state.pool, version.id).await?;
    let answers = prefill_answers(&state.pool, tenant, version.id, &questions).await?;
    let mut answer_map = Map::new();
    for (_, key, _, value) in &answers {
        answer_map.insert(key.clone(), value.clone());
    }
    let completed: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT completed_at FROM onboarding_submissions WHERE tenant_id = $1 AND form_version_id = $2",
    )
    .bind(tenant)
    .bind(version.id)
    .fetch_optional(&state.pool)
    .await?
    .flatten();
    Ok(Json(json!({
        "form_version_id": version.id,
        "version": version.version,
        "source": source,
        "questions": questions.iter().filter(|q| q.is_active).map(Question::to_json).collect::<Vec<_>>(),
        "answers": answer_map,
        "completed": completed.is_some(),
        "completed_at": completed,
    })))
}

async fn get_answers(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> ApiResult<Json<Value>> {
    let tenant = claims.aid;
    let live = live_version(&state.pool, tenant).await?;
    let (version, source) = match live {
        Some(v) => v,
        None => {
            return Ok(Json(json!({
                "form_version_id": Value::Null,
                "answers": [],
                "merge_tokens": merge_tokens_json(&state.pool, tenant).await?,
                "completed": false,
            })))
        }
    };
    let questions = questions_for(&state.pool, version.id).await?;
    let answers = prefill_answers(&state.pool, tenant, version.id, &questions).await?;
    let rows: Vec<Value> = answers
        .iter()
        .map(|(_, key, maps_to, value)| json!({ "key": key, "maps_to": maps_to, "value": value }))
        .collect();
    let completed: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT completed_at FROM onboarding_submissions WHERE tenant_id = $1 AND form_version_id = $2",
    )
    .bind(tenant)
    .bind(version.id)
    .fetch_optional(&state.pool)
    .await?
    .flatten();
    let history: Vec<Value> = sqlx::query(
        "SELECT s.form_version_id, v.version, s.completed_at \
         FROM onboarding_submissions s JOIN onboarding_form_versions v ON v.id = s.form_version_id \
         WHERE s.tenant_id = $1 ORDER BY v.version DESC",
    )
    .bind(tenant)
    .fetch_all(&state.pool)
    .await?
    .iter()
    .map(|r| {
        json!({
            "form_version_id": r.get::<Uuid, _>("form_version_id"),
            "version": r.get::<i32, _>("version"),
            "completed_at": r.get::<Option<chrono::DateTime<chrono::Utc>>, _>("completed_at"),
        })
    })
    .collect();
    Ok(Json(json!({
        "form_version_id": version.id,
        "version": version.version,
        "source": source,
        "answers": rows,
        "merge_tokens": merge_tokens_json(&state.pool, tenant).await?,
        "completed": completed.is_some(),
        "completed_at": completed,
        "history": history,
    })))
}

async fn post_answers(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let tenant = claims.aid;
    let complete = body
        .get("complete")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let submitted_raw = body
        .get("answers")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            AppError::Unprocessable("answers: must be an object of key/value answers".into())
        })?;

    let (version, source) = live_version(&state.pool, tenant)
        .await?
        .ok_or_else(|| AppError::NotFound("no onboarding form is published".into()))?;
    let questions = questions_for(&state.pool, version.id).await?;

    // BUSINESS DOMAIN (David, 2026-12-14). The questionnaire's `business_domain` question
    // (maps_to `business.business_domain`) is normalised by the ONE normaliser every door uses
    // (`crate::business_domain::normalise_domain`) so a bare host (`acme.com`) is accepted the
    // same way the FunnelSwift tag door accepts it, and the canonical `https://acme.com` is what
    // the url-typed question validates and stores. The bare hostname is also written to
    // `tenants.business_domain` (with the answer, in the same transaction) so the account settings
    // screen and `/auth/me` see it immediately.
    let mut submitted = submitted_raw.clone();
    let mut wizard_domain: Option<String> = None;
    for q in questions
        .iter()
        .filter(|q| q.maps_to.as_deref() == Some("business.business_domain"))
    {
        let Some(value) = submitted_raw.get(&q.key) else {
            continue;
        };
        let raw = value.as_str().map(str::trim).unwrap_or("");
        if raw.is_empty() {
            continue;
        }
        let host = crate::business_domain::normalise_domain(raw).ok_or_else(|| {
            AppError::Unprocessable(format!(
                "{}: enter a business website address, for example yourbusiness.com",
                q.key
            ))
        })?;
        wizard_domain = Some(host.clone());
        submitted.insert(q.key.clone(), Value::String(format!("https://{host}")));
    }

    let stored = prefill_answers(&state.pool, tenant, version.id, &questions).await?;
    let mut merged = Map::new();
    for (_, key, _, value) in &stored {
        merged.insert(key.clone(), value.clone());
    }
    for (key, value) in &submitted {
        merged.insert(key.clone(), value.clone());
    }

    // Every submitted key must exist in THIS version — a stale wizard open in another tab cannot
    // write a question the published form does not carry.
    for key in submitted.keys() {
        if !questions.iter().any(|q| q.key == *key) {
            return Err(AppError::Unprocessable(format!(
                "answers.{key}: not a question on the current form (version {})",
                version.version
            )));
        }
    }

    // Visible questions only: validate provided values, and require the required ones to be
    // answered when the wizard is being completed.
    for q in questions.iter().filter(|q| q.is_active) {
        if !is_visible(q, &merged) {
            continue;
        }
        let value = merged.get(&q.key).cloned().unwrap_or(Value::Null);
        if is_empty_value(&value) {
            if complete && q.required {
                return Err(AppError::Unprocessable(format!("{}: is required", q.key)));
            }
            continue;
        }
        validate_value(q, &value).map_err(AppError::Unprocessable)?;
    }

    let mut tx = state.pool.begin().await?;
    for q in questions.iter() {
        let Some(value) = merged.get(&q.key) else {
            continue;
        };
        // Only questions the caller actually supplied this time are written; a stored answer the
        // wizard did not resend stays exactly as it was.
        if !submitted.contains_key(&q.key) {
            continue;
        }
        sqlx::query(
            "INSERT INTO onboarding_answers \
                (id, tenant_id, form_version_id, question_id, question_key, maps_to, value) \
             VALUES ($1,$2,$3,$4,$5,$6,$7) \
             ON CONFLICT (tenant_id, form_version_id, question_key) DO UPDATE SET \
                question_id = EXCLUDED.question_id, maps_to = EXCLUDED.maps_to, \
                value = EXCLUDED.value, updated_at = now()",
        )
        .bind(Uuid::new_v4())
        .bind(tenant)
        .bind(version.id)
        .bind(q.id)
        .bind(&q.key)
        .bind(&q.maps_to)
        .bind(value)
        .execute(&mut *tx)
        .await?;
    }

    // The wizard's business domain answer lands on the workspace row in the SAME transaction as
    // the answer itself: the settings screen and `/api/v1/auth/me` read `tenants.business_domain`,
    // not the onboarding answer.
    if let Some(host) = wizard_domain.as_deref() {
        sqlx::query("UPDATE tenants SET business_domain = $1, updated_at = now() WHERE id = $2")
            .bind(host)
            .bind(tenant)
            .execute(&mut *tx)
            .await?;
    }

    // Completion is only ever written when nothing required is missing (checked above).
    if complete {
        sqlx::query(
            "INSERT INTO onboarding_submissions (tenant_id, form_version_id, completed_at, updated_at) \
             VALUES ($1, $2, now(), now()) \
             ON CONFLICT (tenant_id, form_version_id) DO UPDATE SET \
                completed_at = now(), updated_at = now()",
        )
        .bind(tenant)
        .bind(version.id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    let answers = prefill_answers(&state.pool, tenant, version.id, &questions).await?;
    let rows: Vec<Value> = answers
        .iter()
        .map(|(_, key, maps_to, value)| json!({ "key": key, "maps_to": maps_to, "value": value }))
        .collect();
    Ok(Json(json!({
        "form_version_id": version.id,
        "version": version.version,
        "source": source,
        "answers": rows,
        "merge_tokens": merge_tokens_json(&state.pool, tenant).await?,
        "completed": complete,
    })))
}

// ---------------------------------------------------------------------------------------------
// The same operations, callable by the MCP tools (service scope, tenant passed explicitly)
// ---------------------------------------------------------------------------------------------

/// List the draft questions plus the published state — what `missedcall_list_questions` answers.
pub async fn mcp_list_questions(pool: &PgPool, tenant: Uuid) -> Result<Value, AppError> {
    let (form_id, draft) = ensure_draft(pool, tenant).await?;
    let published = published_version(pool, form_id).await?;
    let draft_questions = questions_for(pool, draft.id).await?;
    let (live, live_source) = match live_version(pool, tenant).await? {
        Some((v, source)) => (Some(v), source),
        None => (None, "none"),
    };
    Ok(json!({
        "form_id": form_id,
        "draft": {
            "form_version_id": draft.id,
            "version": draft.version,
            "questions": draft_questions.iter().map(Question::to_json).collect::<Vec<_>>(),
        },
        "published": published.as_ref().map(Version::to_json),
        "live": live.as_ref().map(Version::to_json),
        "live_source": live_source,
    }))
}

/// Create a question on the draft. `args` is the MCP tool's argument object, same field names as
/// the REST body.
pub async fn mcp_create_question(
    pool: &PgPool,
    tenant: Uuid,
    args: &Value,
) -> Result<Value, AppError> {
    let (_, draft) = ensure_draft(pool, tenant).await?;
    let key = clean_key(
        args.get("key")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::Unprocessable("key: is required".into()))?,
    )?;
    let label = clean_label(
        args.get("label")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::Unprocessable("label: is required".into()))?,
    )?;
    let qtype = clean_type(args.get("type").and_then(Value::as_str).unwrap_or("text"))?;
    let options = clean_options(args.get("options"), &qtype)?;
    let maps_to = clean_maps_to(args.get("maps_to").and_then(Value::as_str))?;
    let validation = clean_validation(args.get("validation"))?;
    let conditional = clean_conditional(args.get("conditional"))?;
    let required = args
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_active = args
        .get("is_active")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let help_text = args
        .get("help_text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(500).collect::<String>());
    let position: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(position), -1) + 1 FROM onboarding_questions WHERE form_version_id = $1",
    )
    .bind(draft.id)
    .fetch_one(pool)
    .await?;
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO onboarding_questions \
            (id, form_version_id, tenant_id, key, label, help_text, type, options, required, \
             position, validation, conditional, maps_to, is_active) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
    )
    .bind(id)
    .bind(draft.id)
    .bind(tenant)
    .bind(&key)
    .bind(&label)
    .bind(&help_text)
    .bind(&qtype)
    .bind(&options)
    .bind(required)
    .bind(position)
    .bind(&validation)
    .bind(&conditional)
    .bind(&maps_to)
    .bind(is_active)
    .execute(pool)
    .await
    .map_err(|e| match &e {
        sqlx::Error::Database(db)
            if db.constraint() == Some("onboarding_questions_version_key_key") =>
        {
            AppError::Conflict(format!(
                "key: {:?} is already used by another question",
                key
            ))
        }
        _ => AppError::from(e),
    })?;
    Ok(json!({
        "question": Question {
            id, key, label, help_text, qtype, options, required, position,
            validation, conditional, maps_to, is_active
        }.to_json(),
        "form_version_id": draft.id,
    }))
}

pub async fn mcp_update_question(
    pool: &PgPool,
    tenant: Uuid,
    args: &Value,
) -> Result<Value, AppError> {
    let id = args
        .get("id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
        .ok_or_else(|| AppError::Unprocessable("id: is required (a question id)".into()))?;
    let (_, draft, existing) = draft_question(pool, tenant, id).await?;

    let key = match args.get("key").and_then(Value::as_str) {
        Some(k) => clean_key(k)?,
        None => existing.key.clone(),
    };
    let label = match args.get("label").and_then(Value::as_str) {
        Some(l) => clean_label(l)?,
        None => existing.label.clone(),
    };
    let qtype = match args.get("type").and_then(Value::as_str) {
        Some(t) => clean_type(t)?,
        None => existing.qtype.clone(),
    };
    let options = if args.get("options").is_some() {
        clean_options(args.get("options"), &qtype)?
    } else {
        clean_options(Some(&existing.options), &qtype)?
    };
    let maps_to = if args.get("maps_to").is_some() {
        clean_maps_to(args.get("maps_to").and_then(Value::as_str))?
    } else {
        existing.maps_to.clone()
    };
    let validation = if args.get("validation").is_some() {
        clean_validation(args.get("validation"))?
    } else {
        existing.validation.clone()
    };
    let conditional = if args.get("conditional").is_some() {
        clean_conditional(args.get("conditional"))?
    } else {
        existing.conditional.clone()
    };
    let required = args
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(existing.required);
    let is_active = args
        .get("is_active")
        .and_then(Value::as_bool)
        .unwrap_or(existing.is_active);
    let help_text = if args.get("help_text").is_some() {
        args.get("help_text")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(500).collect::<String>())
    } else {
        existing.help_text.clone()
    };

    sqlx::query(
        "UPDATE onboarding_questions SET key=$1, label=$2, help_text=$3, type=$4, options=$5, \
            required=$6, validation=$7, conditional=$8, maps_to=$9, is_active=$10, updated_at=now() \
         WHERE id = $11 AND form_version_id = $12",
    )
    .bind(&key)
    .bind(&label)
    .bind(&help_text)
    .bind(&qtype)
    .bind(&options)
    .bind(required)
    .bind(&validation)
    .bind(&conditional)
    .bind(&maps_to)
    .bind(is_active)
    .bind(id)
    .bind(draft.id)
    .execute(pool)
    .await
    .map_err(|e| match &e {
        sqlx::Error::Database(db) if db.constraint() == Some("onboarding_questions_version_key_key") => {
            AppError::Conflict(format!("key: {:?} is already used by another question", key))
        }
        _ => AppError::from(e),
    })?;

    Ok(json!({
        "question": Question {
            id, key, label, help_text, qtype, options, required,
            position: existing.position, validation, conditional, maps_to, is_active
        }.to_json(),
        "form_version_id": draft.id,
    }))
}

pub async fn mcp_reorder_questions(
    pool: &PgPool,
    tenant: Uuid,
    args: &Value,
) -> Result<Value, AppError> {
    let (_, draft) = ensure_draft(pool, tenant).await?;
    let ids: Vec<Uuid> = args
        .get("order")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            AppError::Unprocessable("order: is required (an array of question ids)".into())
        })?
        .iter()
        .map(|v| {
            v.as_str()
                .and_then(|s| Uuid::parse_str(s.trim()).ok())
                .ok_or_else(|| {
                    AppError::Unprocessable("order: every entry must be a question id".into())
                })
        })
        .collect::<Result<_, _>>()?;
    let existing = questions_for(pool, draft.id).await?;
    if ids.len() != existing.len() || !ids.iter().all(|id| existing.iter().any(|q| q.id == *id)) {
        return Err(AppError::Unprocessable(
            "order: list every question id in this draft exactly once".into(),
        ));
    }
    let mut tx = pool.begin().await?;
    for (position, id) in ids.iter().enumerate() {
        sqlx::query(
            "UPDATE onboarding_questions SET position = $1, updated_at = now() \
             WHERE id = $2 AND form_version_id = $3",
        )
        .bind(position as i32)
        .bind(id)
        .bind(draft.id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    let questions = questions_for(pool, draft.id).await?;
    Ok(json!({
        "form_version_id": draft.id,
        "questions": questions.iter().map(Question::to_json).collect::<Vec<_>>(),
    }))
}

pub async fn mcp_publish_form(pool: &PgPool, tenant: Uuid) -> Result<Value, AppError> {
    publish(pool, tenant).await
}

pub async fn mcp_get_answers(pool: &PgPool, tenant: Uuid) -> Result<Value, AppError> {
    let live = live_version(pool, tenant).await?;
    let Some((version, source)) = live else {
        return Ok(json!({
            "form_version_id": Value::Null,
            "answers": [],
            "merge_tokens": merge_tokens_json(pool, tenant).await?,
            "completed": false,
        }));
    };
    let questions = questions_for(pool, version.id).await?;
    let answers = prefill_answers(pool, tenant, version.id, &questions).await?;
    let rows: Vec<Value> = answers
        .iter()
        .map(|(_, key, maps_to, value)| json!({ "key": key, "maps_to": maps_to, "value": value }))
        .collect();
    let completed: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT completed_at FROM onboarding_submissions WHERE tenant_id = $1 AND form_version_id = $2",
    )
    .bind(tenant)
    .bind(version.id)
    .fetch_optional(pool)
    .await?
    .flatten();
    Ok(json!({
        "form_version_id": version.id,
        "version": version.version,
        "source": source,
        "answers": rows,
        "merge_tokens": merge_tokens_json(pool, tenant).await?,
        "completed": completed.is_some(),
        "completed_at": completed,
    }))
}

// ---------------------------------------------------------------------------------------------
// Publish
// ---------------------------------------------------------------------------------------------

/// Publish this workspace's draft. No draft = the published version is already live (idempotent,
/// nothing to do). The previous published row is archived in the same transaction, so there is
/// never a moment with two live versions or none.
pub async fn publish(pool: &PgPool, tenant: Uuid) -> Result<Value, AppError> {
    let form_id = ensure_workspace_form(pool, tenant).await?;
    let draft = sqlx::query_as::<_, Version>(
        "SELECT id, version, status FROM onboarding_form_versions \
         WHERE form_id = $1 AND status = 'draft' LIMIT 1",
    )
    .bind(form_id)
    .fetch_optional(pool)
    .await?;

    let Some(draft) = draft else {
        let live = published_version(pool, form_id).await?.ok_or_else(|| {
            AppError::Conflict(
                "publish: there is no draft and no published version to serve".into(),
            )
        })?;
        return Ok(json!({
            "published": live.to_json(),
            "already_published": true,
            "questions": questions_for(pool, live.id).await?
                .iter().map(Question::to_json).collect::<Vec<_>>(),
        }));
    };

    let questions = questions_for(pool, draft.id).await?;
    if !questions.iter().any(|q| q.is_active) {
        return Err(AppError::Unprocessable(
            "publish: add at least one active question before publishing".into(),
        ));
    }
    // A conditional may only point at another question in the same version — otherwise the wizard
    // would wait for an answer that can never arrive.
    for q in questions.iter() {
        if let Some(dep) = q
            .conditional
            .as_ref()
            .and_then(|c| c.get("question_key"))
            .and_then(Value::as_str)
        {
            if dep != q.key && !questions.iter().any(|other| other.key == dep) {
                return Err(AppError::Unprocessable(format!(
                    "{}: depends on an unknown question {:?}",
                    q.key, dep
                )));
            }
        }
        if let Some(regex) = q
            .validation
            .as_ref()
            .and_then(|v| v.get("regex"))
            .and_then(Value::as_str)
        {
            regex::Regex::new(regex).map_err(|e| {
                AppError::Unprocessable(format!("{}: validation.regex: {e}", q.key))
            })?;
        }
    }

    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE onboarding_form_versions SET status = 'archived' \
         WHERE form_id = $1 AND status = 'published'",
    )
    .bind(form_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE onboarding_form_versions SET status = 'published', published_at = now() \
         WHERE id = $1",
    )
    .bind(draft.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(json!({
        "published": json!({
            "form_version_id": draft.id,
            "version": draft.version,
            "status": "published",
        }),
        "already_published": false,
        "questions": questions.iter().map(Question::to_json).collect::<Vec<_>>(),
    }))
}

// ---------------------------------------------------------------------------------------------
// Tests for the pure rules (conditional visibility, answer validation, key/type cleaning)
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn q(key: &str, qtype: &str, required: bool) -> Question {
        Question {
            id: Uuid::new_v4(),
            key: key.into(),
            label: "A question".into(),
            help_text: None,
            qtype: qtype.into(),
            options: json!([]),
            required,
            position: 0,
            validation: None,
            conditional: None,
            maps_to: None,
            is_active: true,
        }
    }

    #[test]
    fn a_conditional_shows_only_when_its_condition_is_met() {
        let mut question = q("preferred_days", "text", false);
        question.conditional = Some(json!({
            "question_key": "booking_link", "operator": "is_empty"
        }));
        let mut answers = Map::new();
        assert!(is_visible(&question, &answers), "no booking link -> asked");
        answers.insert("booking_link".into(), json!("https://book.example/x"));
        assert!(
            !is_visible(&question, &answers),
            "booking link -> not asked"
        );
        answers.insert("booking_link".into(), json!(""));
        assert!(is_visible(&question, &answers), "blank link -> asked again");
    }

    #[test]
    fn equals_and_contains_conditionals_work() {
        let mut question = q("extra", "text", false);
        question.conditional = Some(json!({
            "question_key": "plan", "operator": "equals", "value": "pro"
        }));
        let mut answers = Map::new();
        answers.insert("plan".into(), json!("free"));
        assert!(!is_visible(&question, &answers));
        answers.insert("plan".into(), json!("pro"));
        assert!(is_visible(&question, &answers));
        question.conditional = Some(json!({
            "question_key": "tags", "operator": "contains", "value": "vip"
        }));
        answers.insert("tags".into(), json!(["vip", "new"]));
        assert!(is_visible(&question, &answers));
    }

    #[test]
    fn a_blank_answer_is_empty_but_false_is_an_answer() {
        assert!(is_empty_value(&json!(null)));
        assert!(is_empty_value(&json!("   ")));
        assert!(is_empty_value(&json!([])));
        assert!(!is_empty_value(&json!(false)));
        assert!(!is_empty_value(&json!(0)));
    }

    #[test]
    fn url_and_phone_answers_are_validated() {
        let url = q("booking_link", "url", false);
        assert!(validate_value(&url, &json!("https://cal.example/x")).is_ok());
        assert!(validate_value(&url, &json!("not a url")).is_err());
        let phone = q("business_phone", "phone", true);
        assert!(validate_value(&phone, &json!("+1 (813) 555-0101")).is_ok());
        assert!(validate_value(&phone, &json!("123")).is_err());
    }

    #[test]
    fn select_and_multiselect_require_known_options() {
        let mut select = q("size", "select", false);
        select.options = json!(["small", "large"]);
        assert!(validate_value(&select, &json!("small")).is_ok());
        assert!(validate_value(&select, &json!("medium")).is_err());
        let mut multi = q("days", "multiselect", false);
        multi.options = json!(["mon", "tue"]);
        assert!(validate_value(&multi, &json!(["mon"])).is_ok());
        assert!(validate_value(&multi, &json!(["wed"])).is_err());
    }

    #[test]
    fn a_required_toggle_must_be_confirmed() {
        let mut t = q("sms_opt_in", "toggle", true);
        assert!(validate_value(&t, &json!(false)).is_err());
        assert!(validate_value(&t, &json!(true)).is_ok());
        t.required = false;
        assert!(validate_value(&t, &json!(false)).is_ok());
    }

    #[test]
    fn keys_and_types_are_cleaned() {
        assert_eq!(clean_key("  Business_Name ").unwrap(), "business_name");
        assert!(clean_key("no spaces allowed").is_err());
        assert!(clean_key("x").is_err());
        assert_eq!(clean_type("PHONE").unwrap(), "phone");
        assert!(clean_type("magic").is_err());
        assert_eq!(
            clean_maps_to(Some(" business.booking_link ")).unwrap(),
            Some("business.booking_link".into())
        );
        assert!(clean_maps_to(Some("phone")).is_err());
    }

    #[test]
    fn an_invalid_regex_is_refused_at_write_time() {
        assert!(clean_validation(Some(&json!({"regex": "^https?://"}))).is_ok());
        assert!(clean_validation(Some(&json!({"regex": "([a-"}))).is_err());
    }
}
