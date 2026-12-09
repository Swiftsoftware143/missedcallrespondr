use axum::{
    extract::{Extension, Path, Query, State},
    http::{header, HeaderValue},
    response::IntoResponse,
    Json,
};
use std::collections::HashMap;
use uuid::Uuid;

use crate::{
    config::Claims,
    error::AppError,
    features,
    models::contact::{Contact, CreateContactRequest, UpdateContactRequest},
    state::AppState,
    validation::{check_deliverable_email, check_len},
};

// ---- contact field limits ------------------------------------------------------------------------
// Nothing in this path bounded a contact's strings before: `contacts.*` are `text`, the dashboard
// prints `name` verbatim in its "Recent activity" feed, and a 250-character name was accepted live
// (measured 2026-10-24: POST /api/v1/contacts answered 200 and stored it). One such row turned the
// operator's activity list into a single 250-character run of letters. The cap belongs at the WRITE,
// through the shared length check every other handler uses, so a refusal names the field and the
// limit; the dashboard clips as well, because rows written before this validation still exist.
// Name, phone, email and company bounds are NOT here any more: the fleet lead-capture contract
// (`crate::lead_capture`, ARCHITECTURE.md 3.5, David 2026-12-07) owns those shapes and the sentences
// a person sees, so a contact is judged by exactly the rule a lead, a quiz answer or an MCP capture
// is judged by. What remains below is what the contract does not cover.
const MAX_CONTACT_NOTES: usize = 2000;
const MAX_CONTACT_TAGS: usize = 20;
const MAX_CONTACT_TAG: usize = 40;

/// Validate the fields a request actually carries — `None` means "not sent" (an update that leaves
/// a value alone), so a row written before these limits cannot block an unrelated edit.
fn validate_contact(
    name: Option<&str>,
    phone: Option<&str>,
    email: Option<&str>,
    company: Option<&str>,
    notes: Option<&str>,
    tags: Option<&Vec<String>>,
) -> Result<(), AppError> {
    if let Some(name) = name {
        if crate::lead_capture::clean(name).is_empty() {
            return Err(AppError::Unprocessable(
                crate::lead_capture::NAME_SENTENCE.to_string(),
            ));
        }
        // Fleet contract §2 (1–100 characters, control characters stripped) — stricter than the
        // column, and the same sentence every other app shows.
        crate::lead_capture::name(name).map_err(AppError::Unprocessable)?;
    }
    if let Some(phone) = phone {
        let cleaned = crate::lead_capture::clean(phone);
        // An empty box is "no phone / clear it", not a mistyped number; a filled one must be a number.
        if !cleaned.is_empty() {
            crate::lead_capture::phone(&cleaned).map_err(AppError::Unprocessable)?;
        }
    }
    if let Some(email) = email {
        let email = email.trim();
        if !email.is_empty() {
            // ONE rule for the whole app: the contract's shape first (it owns the sentence a person
            // sees), then the deliverability guard that protects the sending domain.
            crate::lead_capture::email(email).map_err(AppError::Unprocessable)?;
            check_deliverable_email(Some(email))?;
        }
    }
    if let Some(company) = company {
        // A business name is optional and bounded at 200 characters by the contract.
        crate::lead_capture::business(company).map_err(AppError::Unprocessable)?;
    }
    if let Some(notes) = notes {
        check_len("notes", notes, MAX_CONTACT_NOTES)?;
    }
    if let Some(tags) = tags {
        if tags.len() > MAX_CONTACT_TAGS {
            return Err(AppError::BadRequest(format!(
                "a contact carries at most {MAX_CONTACT_TAGS} tags, this one names {}",
                tags.len()
            )));
        }
        for tag in tags {
            check_len("a tag", tag, MAX_CONTACT_TAG)?;
        }
    }
    Ok(())
}

pub async fn list_contacts(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<Vec<Contact>>, AppError> {
    let items = sqlx::query_as::<_, Contact>(
        "SELECT * FROM contacts WHERE tenant_id = $1 ORDER BY name ASC",
    )
    .bind(claims.aid)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(items))
}

/// `GET /api/v1/contacts/export` — the tenant's whole contact list as a CSV download.
///
/// The Contacts screen shipped with no export while Calls had one (measured 2026-10-31): a
/// customer could take their call log out of the app but not the contacts those calls became —
/// the list a business actually moves into another tool. Same row discipline as
/// `call_log_handler::export_call_logs` (one header row, every caller-supplied string through a
/// quoting cell), but the response is `text/csv` with a dated `Content-Disposition`, so a browser
/// SAVES `contacts-YYYY-MM-DD.csv` instead of rendering a `text/plain` blob inline.
pub async fn export_contacts(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<impl IntoResponse, AppError> {
    let items = sqlx::query_as::<_, Contact>(
        "SELECT * FROM contacts WHERE tenant_id = $1 ORDER BY name ASC",
    )
    .bind(claims.aid)
    .fetch_all(&state.pool)
    .await?;

    let mut csv = String::from("Name,Phone,Email,Company,Tags,Created\n");
    for c in items {
        let tags = c.tags.as_ref().map(|t| t.join("; ")).unwrap_or_default();
        csv.push_str(&format!(
            "{},{},{},{},{},{}\n",
            csv_cell(&c.name),
            csv_cell(&c.phone),
            csv_cell(c.email.as_deref().unwrap_or("")),
            csv_cell(c.company.as_deref().unwrap_or("")),
            csv_cell(&tags),
            c.created_at.format("%Y-%m-%d %H:%M"),
        ));
    }

    let filename = format!("contacts-{}.csv", chrono::Utc::now().format("%Y-%m-%d"));
    let disposition = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
        .unwrap_or_else(|_| HeaderValue::from_static("attachment; filename=\"contacts.csv\""));
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/csv; charset=utf-8"),
            ),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        csv,
    ))
}

/// A CSV cell carrying customer-supplied text: a name, company or tag can contain a comma, a
/// quote or a newline, and an unquoted one would shift every later column of that row.
fn csv_cell(v: &str) -> String {
    if v.contains(',') || v.contains('"') || v.contains('\n') || v.contains('\r') {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v.to_string()
    }
}

pub async fn create_contact(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(req): Json<CreateContactRequest>,
) -> Result<Json<Contact>, AppError> {
    // Arbitrary form answers (object or absent; anything else is refused in words).
    let raw_fields =
        crate::handlers::coreswift_external::capture_fields(req.custom_fields.as_ref())
            .map_err(AppError::BadRequest)?;
    // FLEET LEAD-CAPTURE CONTRACT (ARCHITECTURE.md 3.5, David 2026-12-07): the five standard fields
    // map themselves out of the answers — no human configuration — and an answer the app does not
    // recognise is preserved under its own label. An explicit field always wins over a mapped label.
    let draft = crate::lead_capture::apply(&raw_fields).map_err(AppError::Unprocessable)?;
    let name = if req.name.trim().is_empty() {
        draft.full_name().unwrap_or_default()
    } else {
        req.name.clone()
    };
    let phone = if req.phone.trim().is_empty() {
        draft.phone.clone().unwrap_or_default()
    } else {
        req.phone.clone()
    };
    let email = match req.email.as_deref().map(str::trim) {
        Some(v) if !v.is_empty() => Some(v.to_string()),
        _ => draft.email.clone(),
    };
    let company = match req.company.as_deref().map(str::trim) {
        Some(v) if !v.is_empty() => Some(v.to_string()),
        _ => draft.business_name.clone(),
    };
    // Normalise BEFORE storage (contract §2: email lower-cased, phone keeps `+` and digits, name and
    // business name trimmed/collapsed), so what is stored is what the rule accepted.
    let name = crate::lead_capture::name(&name).map_err(AppError::Unprocessable)?;
    let phone = if phone.trim().is_empty() {
        String::new()
    } else {
        crate::lead_capture::phone(&phone).map_err(AppError::Unprocessable)?
    };
    let email = match email.as_deref() {
        Some(v) if !v.trim().is_empty() => {
            Some(crate::lead_capture::email(v).map_err(AppError::Unprocessable)?)
        }
        _ => None,
    };
    let company = match company.as_deref() {
        Some(v) if !v.trim().is_empty() => {
            Some(crate::lead_capture::business(v).map_err(AppError::Unprocessable)?)
        }
        _ => None,
    };
    validate_contact(
        Some(&name),
        Some(&phone),
        email.as_deref(),
        company.as_deref(),
        req.notes.as_deref(),
        req.tags.as_ref(),
    )?;
    // Everything the app did not recognise stays, under its own label.
    let custom_fields = draft.custom;

    features::enforce_feature_limit(&state.pool, claims.aid, "max_contacts", "Contacts").await?;

    // Check for duplicate email within tenant
    if let Some(ref email) = email {
        if !email.trim().is_empty() {
            let existing: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM contacts WHERE email = $1 AND tenant_id = $2)",
            )
            .bind(email)
            .bind(claims.aid)
            .fetch_one(&state.pool)
            .await
            .unwrap_or(false);

            if existing {
                return Err(AppError::BadRequest(format!(
                    "A contact with email '{}' already exists",
                    email
                )));
            }
        }
    }

    let id = Uuid::new_v4();
    let now = chrono::Utc::now().naive_utc();

    // SMS consent captured at the door that collected it (card t_6f1e1587). A consent with no
    // recorded source is refused — that is the record a carrier asks for.
    crate::models::contact::validate_consent(req.sms_opt_in, req.sms_opt_in_source.as_deref())
        .map_err(AppError::Unprocessable)?;
    let sms_opt_in = req.sms_opt_in.unwrap_or(false);
    let sms_opt_in_at = if sms_opt_in {
        Some(chrono::Utc::now())
    } else {
        None
    };

    sqlx::query(
        "INSERT INTO contacts (id, name, phone, email, company, notes, tags, tenant_id, custom_fields, created_at, updated_at, sms_opt_in, sms_opt_in_at, sms_opt_in_source) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
    )
    .bind(id)
    .bind(&name)
    .bind(&phone)
    .bind(&email)
    .bind(&company)
    .bind(&req.notes)
    .bind(&req.tags)
    .bind(claims.aid)
    .bind(serde_json::Value::Object(custom_fields.clone()))
    .bind(now)
    .bind(now)
    .bind(sms_opt_in)
    .bind(sms_opt_in_at)
    .bind(&req.sms_opt_in_source)
    .execute(&state.pool)
    .await?;

    let item = sqlx::query_as::<_, Contact>("SELECT * FROM contacts WHERE id = $1")
        .bind(id)
        .fetch_one(&state.pool)
        .await?;

    // Persist the one-shot answers into the field store BEFORE the push (kanban t_19e2157f), so the
    // capture's `field:` answers ride along on the very push that delivers the contact.
    crate::handlers::coreswift_external::persist_contact_capture_fields(
        &state.pool,
        claims.aid,
        id,
        &custom_fields,
    )
    .await?;

    // Activity feed (best-effort): a captured contact shows on the customer's dashboard.
    crate::activity::contact_created(
        &state.pool,
        claims.aid,
        Some(claims.sub),
        id,
        &item.name,
        Some(item.phone.as_str()),
    )
    .await;

    // Best-effort pushes (never block on failure)
    let state_clone = state.clone();
    let item_clone = item.clone();
    tokio::spawn(async move {
        super::workflowswift_push::push_contact_to_workflowswift(&state_clone, &item_clone).await;
        // CoreSwift lead-sync (kanban t_4b20c221): the per-workspace switch owns CoreSwift delivery.
        // OFF (or absent) means the capture stays local; ON pushes with the workspace's list + tags.
        // The contact's own custom-field answers ride along as `fields`, which is what a
        // `field:<name>` mapping rule reads (kanban t_25b9a7b8).
        let extra_fields = super::coreswift_external::contact_extra_fields(
            &state_clone.pool,
            item_clone.tenant_id,
            item_clone.id,
        )
        .await;
        super::coreswift_external::spawn_lead_push(
            state_clone.pool.clone(),
            item_clone.tenant_id,
            Some(item_clone.id),
            super::coreswift_external::LeadPayload {
                name: Some(item_clone.name.clone()),
                email: item_clone.email.clone(),
                phone: Some(item_clone.phone.clone()),
                company: item_clone.company.clone(),
                tags: item_clone.tags.clone().unwrap_or_default(),
                source: Some("contact_creation".to_string()),
                list_id: None,
                fields: extra_fields,
            },
        );
    });

    Ok(Json(item))
}

pub async fn get_contact(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Contact>, AppError> {
    let item =
        sqlx::query_as::<_, Contact>("SELECT * FROM contacts WHERE id = $1 AND tenant_id = $2")
            .bind(id)
            .bind(claims.aid)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::NotFound("Contact not found".into()))?;
    Ok(Json(item))
}

pub async fn update_contact(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateContactRequest>,
) -> Result<Json<Contact>, AppError> {
    validate_contact(
        req.name.as_deref(),
        req.phone.as_deref(),
        req.email.as_deref(),
        req.company.as_deref(),
        req.notes.as_deref(),
        req.tags.as_ref(),
    )?;

    // Fleet contract §2 normalisation, applied to the values this REQUEST carries: an edit stores the
    // normalised form (email lower-cased, phone `+`digits, name/business trimmed). An empty string
    // stays "clear this box" — that is the console's documented way to clear a contact field.
    let name = match req.name.as_deref().map(str::trim) {
        Some(v) if !v.is_empty() => {
            Some(crate::lead_capture::name(v).map_err(AppError::Unprocessable)?)
        }
        _ => req.name.clone(),
    };
    let phone = match req.phone.as_deref().map(str::trim) {
        Some(v) if !v.is_empty() => {
            Some(crate::lead_capture::phone(v).map_err(AppError::Unprocessable)?)
        }
        _ => req.phone.clone(),
    };
    let email = match req.email.as_deref().map(str::trim) {
        Some(v) if !v.is_empty() => {
            Some(crate::lead_capture::email(v).map_err(AppError::Unprocessable)?)
        }
        _ => req.email.clone(),
    };
    let company = match req.company.as_deref().map(str::trim) {
        Some(v) if !v.is_empty() => {
            Some(crate::lead_capture::business(v).map_err(AppError::Unprocessable)?)
        }
        _ => req.company.clone(),
    };

    // Arbitrary form answers (object or absent; anything else is refused in words).
    let custom_fields = match req.custom_fields.as_ref() {
        None => None,
        Some(v) => Some(
            crate::handlers::coreswift_external::capture_fields(Some(v))
                .map_err(AppError::BadRequest)?,
        ),
    };

    let existing =
        sqlx::query_as::<_, Contact>("SELECT * FROM contacts WHERE id = $1 AND tenant_id = $2")
            .bind(id)
            .bind(claims.aid)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::NotFound("Contact not found".into()))?;

    let now = chrono::Utc::now().naive_utc();
    // Consent on an edit (card t_6f1e1587): absent leaves the record alone, present rewrites the
    // consent AND its provenance, so "who says so" never goes stale.
    crate::models::contact::validate_consent(req.sms_opt_in, req.sms_opt_in_source.as_deref())
        .map_err(AppError::Unprocessable)?;
    let sms_opt_in = req.sms_opt_in.unwrap_or(existing.sms_opt_in);
    let sms_opt_in_at = match req.sms_opt_in {
        Some(true) if !existing.sms_opt_in => Some(chrono::Utc::now()),
        Some(false) => None,
        _ => existing.sms_opt_in_at,
    };
    let sms_opt_in_source = match req.sms_opt_in {
        Some(_) => req
            .sms_opt_in_source
            .clone()
            .or(existing.sms_opt_in_source.clone()),
        None => existing.sms_opt_in_source.clone(),
    };
    sqlx::query(
        "UPDATE contacts SET name=$1, phone=$2, email=$3, company=$4, notes=$5, tags=$6, updated_at=$7,
                sms_opt_in=$9, sms_opt_in_at=$10, sms_opt_in_source=$11
          WHERE id=$8",
    )
    .bind(name.unwrap_or(existing.name))
    .bind(phone.unwrap_or(existing.phone))
    .bind(email.or(existing.email))
    .bind(company.or(existing.company))
    .bind(req.notes.or(existing.notes))
    .bind(req.tags.or(existing.tags))
    .bind(now)
    .bind(id)
    .bind(sms_opt_in)
    .bind(sms_opt_in_at)
    .bind(&sms_opt_in_source)
    .execute(&state.pool)
    .await?;

    let item = sqlx::query_as::<_, Contact>("SELECT * FROM contacts WHERE id = $1")
        .bind(id)
        .fetch_one(&state.pool)
        .await?;

    // Persist one-shot answers before the re-push (kanban t_19e2157f), so a `field:` answer supplied
    // on an update rides along on the push that follows.
    if let Some(map) = &custom_fields {
        crate::handlers::coreswift_external::persist_contact_capture_fields(
            &state.pool,
            item.tenant_id,
            item.id,
            map,
        )
        .await?;
    }

    // CoreSwift lead-sync (kanban t_4b20c221): the per-workspace switch owns CoreSwift delivery. A
    // contact whose tags change is re-pushed with the new tags — but only when the switch is ON.
    // OFF (or absent) means nothing is pushed. The custom-field answers ride along (t_25b9a7b8).
    let extra_fields =
        super::coreswift_external::contact_extra_fields(&state.pool, item.tenant_id, item.id).await;
    super::coreswift_external::spawn_lead_push(
        state.pool.clone(),
        item.tenant_id,
        Some(item.id),
        super::coreswift_external::LeadPayload {
            name: Some(item.name.clone()),
            email: item.email.clone(),
            phone: Some(item.phone.clone()),
            company: item.company.clone(),
            tags: item.tags.clone().unwrap_or_default(),
            source: Some("tag_update".to_string()),
            list_id: None,
            fields: extra_fields,
        },
    );

    Ok(Json(item))
}

pub async fn delete_contact(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let result = sqlx::query("DELETE FROM contacts WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(claims.aid)
        .execute(&state.pool)
        .await?;

    if result.rows_affected() == 0 {
        return Err(AppError::NotFound("Contact not found".into()));
    }
    Ok(Json(serde_json::json!({"message": "Contact deleted"})))
}

pub async fn search_contacts(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Vec<Contact>>, AppError> {
    let query = params.get("q").map(|s| format!("%{}%", s));
    let phone = params.get("phone");

    let items = if let Some(p) = phone {
        sqlx::query_as::<_, Contact>(
            "SELECT * FROM contacts WHERE tenant_id = $1 AND phone LIKE $2 ORDER BY name ASC",
        )
        .bind(claims.aid)
        .bind(p)
        .fetch_all(&state.pool)
        .await?
    } else if let Some(q) = query {
        sqlx::query_as::<_, Contact>(
            "SELECT * FROM contacts WHERE tenant_id = $1 AND (name ILIKE $2 OR phone ILIKE $2 OR email ILIKE $2) ORDER BY name ASC",
        )
        .bind(claims.aid)
        .bind(&q)
        .fetch_all(&state.pool)
        .await?
    } else {
        sqlx::query_as::<_, Contact>(
            "SELECT * FROM contacts WHERE tenant_id = $1 ORDER BY name ASC",
        )
        .bind(claims.aid)
        .fetch_all(&state.pool)
        .await?
    };

    Ok(Json(items))
}
