//! The Agency tab — SwiftImpact Solutions' OWN client roster (Muse bus 9563/9566/9567/9571,
//! kanban t_6238b191).
//!
//! WHAT THIS IS. The ONE account flagged `tenants.is_agency` (SwiftImpact Solutions) keeps its own
//! client list in `agency_clients` (migration 000122). A client here is NOT a tenant: it is a record
//! the agency fills in — business, website, contact, phone, email, access_email — plus the optional
//! link to that client's own MissedCall workspace.
//!
//! WHAT THIS IS NOT. The platform admin console has NO client list and NO admin API for these rows
//! (Muse bus 9566/9567: "SwiftSoftware admin no access clients"). A platform admin sees portfolio +
//! regular accounts; SwiftImpact's clients are reachable ONLY by impersonating the SwiftImpact
//! account, and then only through the routes below — every one of which is scoped to `claims.aid`
//! AND refused unless that workspace carries `is_agency`.
//!
//! THE CLIENT LOGIN IS ANALYTICS-ONLY (bus 9571). `access_email` is the address the client's own
//! login is minted for: a `users` row with role `client_analytics` in the agency's workspace. It can
//! open ITS OWN analytics dashboard and nothing else — `auth::middleware` allows that one path (plus
//! `/auth/me` and sign-out) and refuses every other route with 403, before any handler runs. No
//! agency tab, no sibling clients, no settings/billing/plan/admin/portfolio screen, no mutation.
//! Analytics is available to EVERY client — there is no paid gate and no per-client toggle.
//!
//! Routes (declared here and nested by `routes.rs` at `/api/v1/agency`, the pattern
//! `sms_credits_handler` uses — the census in `auth::route_policy.rs` pins the `.route(` literals of
//! `routes.rs` only):
//!
//!   GET    /api/v1/agency/clients            — the agency's own client roster
//!   POST   /api/v1/agency/clients            — add a client (mints its analytics login when access_email is set)
//!   PUT    /api/v1/agency/clients/:id        — edit a client (re-mints the login when access_email changes)
//!   DELETE /api/v1/agency/clients/:id        — remove a client and revoke its analytics login
//!   GET    /api/v1/agency/client/analytics   — the CLIENT login's own analytics dashboard (analytics role only)

use axum::extract::{Extension, Path, State};
use axum::routing::get as GET;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::config::Claims;
use crate::error::AppError;
use crate::state::AppState;

/// The role of a client analytics login (bus 9571). One role, one path.
pub const CLIENT_ANALYTICS_ROLE: &str = "client_analytics";

/// The plain refusal for any account that is not the agency account.
pub const AGENCY_ONLY_SENTENCE: &str =
    "The Agency tab belongs to the SwiftImpact Solutions account.";

/// The plain refusal for a client analytics login asking for anything but its own dashboard.
pub const CLIENT_ANALYTICS_ONLY_SENTENCE: &str =
    "This login is a client analytics login — it can open your own analytics dashboard and nothing else.";

async fn is_agency(state: &AppState, tenant_id: Uuid) -> Result<bool, AppError> {
    let v: Option<bool> = sqlx::query_scalar("SELECT is_agency FROM tenants WHERE id = $1")
        .bind(tenant_id)
        .fetch_optional(&state.pool)
        .await?;
    Ok(v.unwrap_or(false))
}

/// Refuse every non-agency workspace BEFORE anything is read or written.
async fn require_agency(state: &AppState, claims: &Claims) -> Result<(), AppError> {
    if !is_agency(state, claims.aid).await? {
        return Err(AppError::Forbidden(AGENCY_ONLY_SENTENCE.to_string()));
    }
    Ok(())
}

fn client_json(row: &sqlx::postgres::PgRow) -> Result<Value, AppError> {
    use sqlx::Row;
    Ok(json!({
        "id": row.try_get::<Uuid, _>("id")?.to_string(),
        "business": row.try_get::<String, _>("business").unwrap_or_default(),
        "website": row.try_get::<Option<String>, _>("website").unwrap_or(None),
        "contact": row.try_get::<Option<String>, _>("contact_name").unwrap_or(None),
        "phone": row.try_get::<Option<String>, _>("phone").unwrap_or(None),
        "email": row.try_get::<Option<String>, _>("email").unwrap_or(None),
        "access_email": row.try_get::<Option<String>, _>("access_email").unwrap_or(None),
        "status": row.try_get::<String, _>("status").unwrap_or_else(|_| "active".to_string()),
        "notes": row.try_get::<Option<String>, _>("notes").unwrap_or(None),
        "workspace_tenant_id": row
            .try_get::<Option<Uuid>, _>("workspace_tenant_id")
            .unwrap_or(None)
            .map(|u| u.to_string()),
        "login_created": row.try_get::<bool, _>("login_created").unwrap_or(false),
        "created_at": row.try_get::<chrono::DateTime<chrono::Utc>, _>("created_at").ok(),
        "updated_at": row.try_get::<chrono::DateTime<chrono::Utc>, _>("updated_at").ok(),
    }))
}

const CLIENT_SELECT_BY_TENANT: &str =
    "SELECT c.id, c.business, c.website, c.contact_name, c.phone, c.email, \
        c.access_email, c.status, c.notes, c.workspace_tenant_id, c.created_at, c.updated_at, \
        EXISTS (SELECT 1 FROM users u \
                 WHERE u.tenant_id = c.tenant_id \
                   AND u.role = 'client_analytics' \
                   AND lower(u.email) = lower(COALESCE(c.access_email, ''))) AS login_created \
   FROM agency_clients c WHERE c.tenant_id = $1 ORDER BY lower(c.business)";

const CLIENT_SELECT_BY_ID: &str =
    "SELECT c.id, c.business, c.website, c.contact_name, c.phone, c.email, \
        c.access_email, c.status, c.notes, c.workspace_tenant_id, c.created_at, c.updated_at, \
        EXISTS (SELECT 1 FROM users u \
                 WHERE u.tenant_id = c.tenant_id \
                   AND u.role = 'client_analytics' \
                   AND lower(u.email) = lower(COALESCE(c.access_email, ''))) AS login_created \
   FROM agency_clients c WHERE c.id = $1 AND c.tenant_id = $2";

/// GET /api/v1/agency/clients — the agency's own roster.
pub async fn list_clients(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> Result<Json<Value>, AppError> {
    require_agency(&state, &claims).await?;
    let rows = sqlx::query(CLIENT_SELECT_BY_TENANT)
        .bind(claims.aid)
        .fetch_all(&state.pool)
        .await?;
    let mut clients = Vec::with_capacity(rows.len());
    for r in &rows {
        clients.push(client_json(r)?);
    }
    Ok(Json(
        json!({ "success": true, "clients": clients, "count": clients.len() }),
    ))
}

#[derive(Debug, Deserialize)]
pub struct ClientInput {
    pub business: Option<String>,
    pub website: Option<String>,
    pub contact: Option<String>,
    pub contact_name: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub access_email: Option<String>,
    pub status: Option<String>,
    pub notes: Option<String>,
    pub workspace_tenant_id: Option<String>,
}

/// Trim and bound one optional text field; an empty string is stored as NULL.
fn opt_text(v: Option<&str>, field: &str, max_chars: usize) -> Result<Option<String>, AppError> {
    let Some(raw) = v else { return Ok(None) };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    crate::validation::check_len(field, trimmed, max_chars)?;
    Ok(Some(trimmed.to_string()))
}

/// The agency may only link a workspace that is demonstrably THIS client's own: a workspace whose
/// owner user's address is the client's access_email or email. Anything else is refused — an agency
/// must never be able to point a client record at somebody else's workspace and read its numbers.
async fn verify_workspace_for_client(
    state: &AppState,
    ws: Uuid,
    access_email: Option<&str>,
    email: Option<&str>,
) -> Result<(), AppError> {
    let mut addrs: Vec<String> = Vec::new();
    if let Some(a) = access_email {
        addrs.push(a.to_lowercase());
    }
    if let Some(a) = email {
        addrs.push(a.to_lowercase());
    }
    if addrs.is_empty() {
        return Err(AppError::BadRequest(
            "Add the client's email or access email before linking a workspace.".to_string(),
        ));
    }
    let matched: Option<Uuid> = sqlx::query_scalar(
        "SELECT t.id FROM tenants t \
           JOIN users u ON u.tenant_id = t.id \
          WHERE t.id = $1 \
            AND u.role IN ('account_owner', 'admin') \
            AND lower(u.email) = ANY($2) \
          LIMIT 1",
    )
    .bind(ws)
    .bind(&addrs)
    .fetch_optional(&state.pool)
    .await?;
    if matched.is_none() {
        return Err(AppError::BadRequest(
            "That workspace is not this client's workspace — link a workspace whose owner signs in with the client's email or access email."
                .to_string(),
        ));
    }
    Ok(())
}

/// Mint the client's ANALYTICS-ONLY login (bus 9571) for `access_email`: a `users` row with role
/// `client_analytics` in the AGENCY's workspace + a single-use set-password link (never a password).
/// Returns the claim link when the mail could not leave, so the agency can hand it over.
struct MintedLogin {
    claim_link: Option<String>,
    emailed: bool,
    detail: String,
}

async fn mint_client_login(
    state: &AppState,
    agency_tenant: Uuid,
    business: &str,
    access_email: &str,
) -> Result<MintedLogin, AppError> {
    let email =
        crate::security::email_addr::normalize(access_email).map_err(AppError::BadRequest)?;
    if crate::auth::signup::email_taken(&state.pool, &email).await? {
        return Err(AppError::Conflict(
            "That address already has a login on this installation — use a different access email for the client's analytics login."
                .to_string(),
        ));
    }
    let password_hash = crate::handlers::checkout_handler::hash_password(
        &crate::auth::account_claim::unknown_password(),
    )
    .map_err(|e| AppError::Internal(format!("could not hash the client login: {e}")))?;
    let user_id = Uuid::new_v4();
    let now = chrono::Utc::now();

    sqlx::query(
        "INSERT INTO users (id, email, password_hash, name, tenant_id, role, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(user_id)
    .bind(&email)
    .bind(&password_hash)
    .bind(business)
    .bind(agency_tenant)
    .bind(CLIENT_ANALYTICS_ROLE)
    .bind(now)
    .bind(now)
    .execute(&state.pool)
    .await
    .map_err(|e| {
        if crate::auth::signup::is_duplicate_email(&e) {
            return crate::auth::signup::duplicate_account();
        }
        AppError::from(e)
    })?;

    let reserved = crate::security::probe_addr::harness_domain(&email);
    let claim =
        crate::auth::account_claim::issue(&state.pool, agency_tenant, user_id, &email, business)
            .await
            .map_err(|e| {
                AppError::Internal(format!(
                    "could not mint the client's set-password link: {e}"
                ))
            })?;
    let emailed = claim.emailed && reserved.is_none();
    if !emailed {
        let _ = sqlx::query("UPDATE users SET password_undelivered = TRUE WHERE id = $1")
            .bind(user_id)
            .execute(&state.pool)
            .await;
    }
    let link = crate::auth::account_claim::claim_link(&claim.token);
    let detail = if emailed {
        "The client's analytics login was created and a single-use link to set their password is on its way to that address."
            .to_string()
    } else if reserved.is_some() {
        format!(
            "The client's analytics login was created, but '{}' is a reserved test address, so no email could be sent — give them the set-password link shown here.",
            reserved.unwrap_or_default()
        )
    } else if let Some(reason) = claim.withheld_reason.as_deref() {
        format!(
            "The client's analytics login was created, but the mail was withheld — {reason}. Give them the set-password link shown here."
        )
    } else {
        "The client's analytics login was created, but the email carrying the set-password link did not leave. Give them the link shown here."
            .to_string()
    };
    Ok(MintedLogin {
        claim_link: if emailed { None } else { Some(link) },
        emailed,
        detail,
    })
}

/// POST /api/v1/agency/clients — add one client record; mints its analytics login when
/// `access_email` is given.
pub async fn create_client(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(body): Json<ClientInput>,
) -> Result<Json<Value>, AppError> {
    require_agency(&state, &claims).await?;
    let business = body
        .business
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::BadRequest("business is required".to_string()))?
        .to_string();
    crate::validation::check_len("business", &business, 255)?;

    let website = opt_text(body.website.as_deref(), "website", 320)?;
    let contact = opt_text(
        body.contact.as_deref().or(body.contact_name.as_deref()),
        "contact",
        255,
    )?;
    let phone = opt_text(body.phone.as_deref(), "phone", 32)?;
    let email = match opt_text(body.email.as_deref(), "email", 320)? {
        Some(v) => Some(crate::security::email_addr::normalize(&v).map_err(AppError::BadRequest)?),
        None => None,
    };
    let access_email = match opt_text(body.access_email.as_deref(), "access_email", 320)? {
        Some(v) => Some(crate::security::email_addr::normalize(&v).map_err(AppError::BadRequest)?),
        None => None,
    };
    let status = body
        .status
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "active".to_string());
    if !["active", "paused", "archived"].contains(&status.as_str()) {
        return Err(AppError::BadRequest(
            "status must be active, paused or archived".to_string(),
        ));
    }
    let notes = opt_text(body.notes.as_deref(), "notes", 2000)?;

    let mut workspace_tenant_id: Option<Uuid> = None;
    if let Some(ws_raw) = body.workspace_tenant_id.as_deref().map(str::trim) {
        if !ws_raw.is_empty() {
            let ws = Uuid::parse_str(ws_raw).map_err(|_| {
                AppError::BadRequest("workspace_tenant_id is not a valid id".to_string())
            })?;
            verify_workspace_for_client(&state, ws, access_email.as_deref(), email.as_deref())
                .await?;
            workspace_tenant_id = Some(ws);
        }
    }

    let id = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO agency_clients \
             (id, tenant_id, business, website, contact_name, phone, email, access_email, \
              status, notes, workspace_tenant_id, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(id)
    .bind(claims.aid)
    .bind(&business)
    .bind(&website)
    .bind(&contact)
    .bind(&phone)
    .bind(&email)
    .bind(&access_email)
    .bind(&status)
    .bind(&notes)
    .bind(workspace_tenant_id)
    .bind(claims.sub)
    .execute(&state.pool)
    .await;
    if let Err(e) = inserted {
        if let Some(db_err) = e.as_database_error() {
            if db_err.code().as_deref() == Some("23505") {
                return Err(AppError::Conflict(
                    "Another client in this roster already uses that access email.".to_string(),
                ));
            }
        }
        return Err(AppError::from(e));
    }

    // The client's analytics-only login (bus 9571) — only when the agency gave an access email.
    let mut login = Value::Null;
    if let Some(addr) = access_email.as_deref() {
        let minted = mint_client_login(&state, claims.aid, &business, addr).await?;
        login = json!({
            "created": true,
            "emailed": minted.emailed,
            "detail": minted.detail,
            "claim_link": if minted.emailed { Value::Null } else { json!(minted.claim_link) },
        });
    }

    let row = sqlx::query(CLIENT_SELECT_BY_ID)
        .bind(id)
        .bind(claims.aid)
        .fetch_one(&state.pool)
        .await?;

    // CoreSwift (Muse bus 9574): find-or-create this client's company + contact in the agency's OWN
    // CoreSwift account. Never fails the save — the outcome (including why nothing was sent) rides
    // back to the console.
    let core_sync = sync_client_to_coreswift(
        &state,
        claims.aid,
        CoreSyncInput {
            business: &business,
            website: website.as_deref(),
            contact: contact.as_deref(),
            phone: phone.as_deref(),
            email: email.as_deref(),
        },
    )
    .await;

    Ok(Json(json!({
        "success": true,
        "client": client_json(&row)?,
        "login": login,
        "core_sync": core_sync,
    })))
}

/// PUT /api/v1/agency/clients/:id — edit the record. A CHANGED access_email revokes the old client
/// login and mints a new one for the new address.
pub async fn update_client(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path(id_str): Path<String>,
    Json(body): Json<ClientInput>,
) -> Result<Json<Value>, AppError> {
    require_agency(&state, &claims).await?;
    let id = Uuid::parse_str(&id_str)
        .map_err(|_| AppError::BadRequest("Invalid client id".to_string()))?;

    use sqlx::Row;
    let existing = sqlx::query(
        "SELECT business, website, contact_name, phone, email, access_email, status, notes, workspace_tenant_id \
           FROM agency_clients WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(claims.aid)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::NotFound("That client is not in your roster.".to_string()))?;

    let old_business: String = existing.try_get("business")?;
    let old_website: Option<String> = existing.try_get("website")?;
    let old_contact: Option<String> = existing.try_get("contact_name")?;
    let old_phone: Option<String> = existing.try_get("phone")?;
    let old_email: Option<String> = existing.try_get("email")?;
    let old_access_email: Option<String> = existing.try_get("access_email")?;
    let old_status: String = existing.try_get("status")?;
    let old_notes: Option<String> = existing.try_get("notes")?;
    let old_workspace: Option<Uuid> = existing.try_get("workspace_tenant_id")?;

    // Absent key = leave the value as it is; explicit null/empty = clear it.
    let business = match body.business.as_deref() {
        Some(b) if !b.trim().is_empty() => {
            crate::validation::check_len("business", b.trim(), 255)?;
            b.trim().to_string()
        }
        _ => old_business.clone(),
    };
    let website = match body.website.as_deref() {
        Some(v) => opt_text(Some(v), "website", 320)?,
        None => old_website,
    };
    let contact = match body.contact.as_deref().or(body.contact_name.as_deref()) {
        Some(v) => opt_text(Some(v), "contact", 255)?,
        None => old_contact,
    };
    let phone = match body.phone.as_deref() {
        Some(v) => opt_text(Some(v), "phone", 32)?,
        None => old_phone,
    };
    let email = match body.email.as_deref() {
        Some(v) => match opt_text(Some(v), "email", 320)? {
            Some(e) => {
                Some(crate::security::email_addr::normalize(&e).map_err(AppError::BadRequest)?)
            }
            None => None,
        },
        None => old_email,
    };
    let access_email = match body.access_email.as_deref() {
        Some(v) => match opt_text(Some(v), "access_email", 320)? {
            Some(e) => {
                Some(crate::security::email_addr::normalize(&e).map_err(AppError::BadRequest)?)
            }
            None => None,
        },
        None => old_access_email.clone(),
    };
    let status = match body.status.as_deref().map(|s| s.trim().to_lowercase()) {
        Some(s) if !s.is_empty() => {
            if !["active", "paused", "archived"].contains(&s.as_str()) {
                return Err(AppError::BadRequest(
                    "status must be active, paused or archived".to_string(),
                ));
            }
            s
        }
        _ => old_status.clone(),
    };
    let notes = match body.notes.as_deref() {
        Some(v) => opt_text(Some(v), "notes", 2000)?,
        None => old_notes,
    };

    let mut workspace_tenant_id = old_workspace;
    if let Some(ws_raw) = body.workspace_tenant_id.as_deref().map(str::trim) {
        if ws_raw.is_empty() {
            workspace_tenant_id = None;
        } else {
            let ws = Uuid::parse_str(ws_raw).map_err(|_| {
                AppError::BadRequest("workspace_tenant_id is not a valid id".to_string())
            })?;
            verify_workspace_for_client(&state, ws, access_email.as_deref(), email.as_deref())
                .await?;
            workspace_tenant_id = Some(ws);
        }
    }

    sqlx::query(
        "UPDATE agency_clients \
            SET business = $1, website = $2, contact_name = $3, phone = $4, email = $5, \
                access_email = $6, status = $7, notes = $8, workspace_tenant_id = $9, \
                updated_at = NOW() \
          WHERE id = $10 AND tenant_id = $11",
    )
    .bind(&business)
    .bind(&website)
    .bind(&contact)
    .bind(&phone)
    .bind(&email)
    .bind(&access_email)
    .bind(&status)
    .bind(&notes)
    .bind(workspace_tenant_id)
    .bind(id)
    .bind(claims.aid)
    .execute(&state.pool)
    .await
    .map_err(|e| {
        if let Some(db_err) = e.as_database_error() {
            if db_err.code().as_deref() == Some("23505") {
                return AppError::Conflict(
                    "Another client in this roster already uses that access email.".to_string(),
                );
            }
        }
        AppError::from(e)
    })?;

    // access_email changed: the old client login is revoked, a new one minted for the new address.
    let mut login = Value::Null;
    let changed = old_access_email.as_deref().map(str::to_lowercase)
        != access_email.as_deref().map(str::to_lowercase);
    if changed {
        if let Some(old_addr) = old_access_email.as_deref() {
            sqlx::query(
                "DELETE FROM users WHERE tenant_id = $1 AND role = $2 AND lower(email) = lower($3)",
            )
            .bind(claims.aid)
            .bind(CLIENT_ANALYTICS_ROLE)
            .bind(old_addr)
            .execute(&state.pool)
            .await?;
        }
        if let Some(new_addr) = access_email.as_deref() {
            let minted = mint_client_login(&state, claims.aid, &business, new_addr).await?;
            login = json!({
                "created": true,
                "emailed": minted.emailed,
                "detail": minted.detail,
                "claim_link": if minted.emailed { Value::Null } else { json!(minted.claim_link) },
            });
        } else {
            login = json!({ "created": false, "revoked": true });
        }
    }

    let row = sqlx::query(CLIENT_SELECT_BY_ID)
        .bind(id)
        .bind(claims.aid)
        .fetch_one(&state.pool)
        .await?;

    // CoreSwift (Muse bus 9574): find-or-create this client's company + contact in the agency's OWN
    // CoreSwift account. Never fails the save — the outcome (including why nothing was sent) rides
    // back to the console.
    let core_sync = sync_client_to_coreswift(
        &state,
        claims.aid,
        CoreSyncInput {
            business: &business,
            website: website.as_deref(),
            contact: contact.as_deref(),
            phone: phone.as_deref(),
            email: email.as_deref(),
        },
    )
    .await;

    Ok(Json(json!({
        "success": true,
        "client": client_json(&row)?,
        "login": login,
        "core_sync": core_sync,
    })))
}

/// DELETE /api/v1/agency/clients/:id — remove the client and revoke its analytics login.
pub async fn delete_client(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path(id_str): Path<String>,
) -> Result<Json<Value>, AppError> {
    require_agency(&state, &claims).await?;
    let id = Uuid::parse_str(&id_str)
        .map_err(|_| AppError::BadRequest("Invalid client id".to_string()))?;

    let access_email: Option<Option<String>> = sqlx::query_scalar(
        "SELECT access_email FROM agency_clients WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(claims.aid)
    .fetch_optional(&state.pool)
    .await?;
    let Some(access_email) = access_email else {
        return Err(AppError::NotFound(
            "That client is not in your roster.".to_string(),
        ));
    };

    if let Some(addr) = access_email.as_deref() {
        sqlx::query(
            "DELETE FROM users WHERE tenant_id = $1 AND role = $2 AND lower(email) = lower($3)",
        )
        .bind(claims.aid)
        .bind(CLIENT_ANALYTICS_ROLE)
        .bind(addr)
        .execute(&state.pool)
        .await?;
    }

    sqlx::query("DELETE FROM agency_clients WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(claims.aid)
        .execute(&state.pool)
        .await?;

    Ok(Json(json!({ "success": true, "deleted": id_str })))
}

/// GET /api/v1/agency/client/analytics — THE CLIENT'S OWN DASHBOARD (bus 9571).
///
/// Reachable ONLY by a `client_analytics` login (the middleware refuses every other path for that
/// role, and this handler refuses every other role). The record is resolved from the signed-in
/// login's OWN address inside its own agency workspace, so a client can never read a sibling's
/// numbers. Analytics is available to EVERY client — there is no plan gate here.
///
/// The numbers come from the client's OWN MissedCall workspace when the agency linked one
/// (`workspace_tenant_id`), and only that workspace's rows are read. With no workspace linked the
/// dashboard still opens and says so, with zeros — never another client's data.
pub async fn client_analytics(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> Result<Json<Value>, AppError> {
    if claims.role != CLIENT_ANALYTICS_ROLE {
        return Err(AppError::Forbidden(
            CLIENT_ANALYTICS_ONLY_SENTENCE.to_string(),
        ));
    }

    use sqlx::Row;
    let row = sqlx::query(
        "SELECT id, business, website, contact_name, phone, email, status, workspace_tenant_id, created_at \
           FROM agency_clients \
          WHERE tenant_id = $1 AND lower(access_email) = lower($2) AND status <> 'archived' \
          LIMIT 1",
    )
    .bind(claims.aid)
    .bind(&claims.email)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| {
        AppError::Forbidden(
            "This login is not connected to an agency client record. Please ask your agency to re-send your access."
                .to_string(),
        )
    })?;

    let client_id: Uuid = row.try_get("id")?;
    let business: String = row.try_get("business")?;
    let website: Option<String> = row.try_get("website")?;
    let contact_name: Option<String> = row.try_get("contact_name")?;
    let phone: Option<String> = row.try_get("phone")?;
    let email: Option<String> = row.try_get("email")?;
    let status: String = row.try_get("status")?;
    let workspace: Option<Uuid> = row.try_get("workspace_tenant_id")?;
    let created_at: chrono::DateTime<chrono::Utc> = row.try_get("created_at")?;

    let now = chrono::Utc::now();
    // First day of the current month (UTC) — built from the date string so no chrono trait is
    // needed for the arithmetic.
    let month_start: chrono::DateTime<chrono::Utc> = {
        let first = now.format("%Y-%m-01T00:00:00Z").to_string();
        chrono::DateTime::parse_from_rfc3339(&first)
            .map(|d| d.with_timezone(&chrono::Utc))
            .unwrap_or(now)
    };
    let period = crate::sms_wallet::period_of(now);

    let mut analytics = json!({
        "period": period,
        "calls": 0,
        "texts_sent": 0,
        "leads": 0,
        "response_rate_percent": 0,
        "data_source": "none",
        "note": "No MissedCall workspace is connected to this client yet — the numbers appear as soon as your agency links one.",
    });

    if let Some(ws) = workspace {
        // The client's OWN workspace only: read it in the service scope (the request itself runs in
        // the agency's scope) with the workspace id taken from the client record and its OWNER
        // verified to be this client's address — never from the request.
        let owner_ok: Option<Uuid> = sqlx::query_scalar(
            "SELECT t.id FROM tenants t JOIN users u ON u.tenant_id = t.id \
              WHERE t.id = $1 AND u.role IN ('account_owner', 'admin') \
                AND lower(u.email) = lower($2) LIMIT 1",
        )
        .bind(ws)
        .bind(&claims.email)
        .fetch_optional(&state.pool)
        .await?;

        if owner_ok.is_some() {
            let counts = crate::db::service_scope(async {
                let calls: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM inbound_calls WHERE tenant_id = $1 AND created_at >= $2",
                )
                .bind(ws)
                .bind(month_start)
                .fetch_one(&state.pool)
                .await
                .unwrap_or(0);
                let texts: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM messages WHERE tenant_id = $1 AND direction = 'outbound' AND created_at >= $2",
                )
                .bind(ws)
                .bind(month_start)
                .fetch_one(&state.pool)
                .await
                .unwrap_or(0);
                let leads: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM leads WHERE tenant_id = $1 AND created_at >= $2",
                )
                .bind(ws)
                .bind(month_start)
                .fetch_one(&state.pool)
                .await
                .unwrap_or(0);
                (calls, texts, leads)
            })
            .await;
            let (calls, texts, leads) = counts;
            let rate = if calls > 0 {
                (texts.min(calls) * 100) / calls
            } else {
                0
            };
            analytics = json!({
                "period": period,
                "calls": calls,
                "texts_sent": texts,
                "leads": leads,
                "response_rate_percent": rate,
                "data_source": "workspace",
                "note": "Your own MissedCall workspace, this calendar month (UTC).",
            });
        }
    }

    Ok(Json(json!({
        "success": true,
        "client": {
            "id": client_id.to_string(),
            "business": business,
            "website": website,
            "contact": contact_name,
            "phone": phone,
            "email": email,
            "status": status,
            "client_since": created_at,
        },
        "analytics": analytics,
        "role": CLIENT_ANALYTICS_ROLE,
    })))
}

/// The agency client fields that map to a CoreSwift company + contact (Muse bus 9574).
pub struct CoreSyncInput<'a> {
    pub business: &'a str,
    pub website: Option<&'a str>,
    pub contact: Option<&'a str>,
    pub phone: Option<&'a str>,
    pub email: Option<&'a str>,
}

/// The host part of a website URL — what `companies.domain` holds.
fn host_of(website: &str) -> Option<String> {
    let trimmed = website.trim();
    let no_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let host = no_scheme.split('/').next().unwrap_or("").trim();
    let host = host.trim_start_matches("www.");
    if host.is_empty() {
        None
    } else {
        Some(host.to_lowercase())
    }
}

/// Push one agency client into the AGENCY's CoreSwift account (Muse bus 9574) — FIND-OR-CREATE,
/// never a blind insert, and `access_email` is never pushed (it is the client's analytics-login
/// address, not a second contact).
///
///   company:  business -> name, website -> website + domain, phone/email -> the company fields.
///             Sent to the hub's external companies door (`POST /api/external/companies`), which is
///             keyed on name/domain and reuses the existing row where the hub offers that door;
///             when the hub does not offer it yet the answer says so instead of inserting a duplicate.
///   contact:  the contact person -> first_name / last_name + email + phone + company name, sent to
///             the hub's CONTACT UPSERT door (`POST /api/external/contacts`), which matches on
///             (tenant_id, lower(email)) — so saving the same client twice leaves ONE contact. With
///             no email there is no upsert key on the hub, so nothing is pushed and the answer says
///             exactly why (never a second contact row).
///
/// Never fails the save: the client record is already written here, and the outcome is reported.
async fn sync_client_to_coreswift(
    state: &AppState,
    agency_tenant: Uuid,
    c: CoreSyncInput<'_>,
) -> Value {
    let conn = match crate::handlers::coreswift_external::resolve_conn(&state.pool, agency_tenant)
        .await
    {
        Ok(Some(conn)) => conn,
        Ok(None) => {
            return json!({
                "configured": false,
                "contact_synced": false,
                "company_synced": false,
                "detail": "No CoreSwift account is connected to this workspace yet — the client is saved here and nothing was sent to a CRM."
            })
        }
        Err(e) => {
            return json!({
                "configured": false,
                "contact_synced": false,
                "company_synced": false,
                "detail": e
            })
        }
    };

    let http = reqwest::Client::new();
    let auth = format!("Bearer {}", conn.api_key);

    // ── company ─────────────────────────────────────────────────────────────────────────────────
    let mut company_synced = false;
    let mut company_note: Option<String> = None;
    let domain = c.website.and_then(host_of);
    let company_body = json!({
        "name": c.business,
        "website": c.website,
        "domain": domain,
        "phone": c.phone,
        "email": c.email,
        "source_app": "missedcallrespondr",
    });
    match http
        .post(format!("{}/api/external/companies", conn.base_url))
        .header("Authorization", &auth)
        .json(&company_body)
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => company_synced = true,
        Ok(r) if r.status() == reqwest::StatusCode::NOT_FOUND || r.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED => {
            company_note = Some(
                "CoreSwift does not offer an external companies door yet — the company was not created there, nothing was duplicated.".to_string(),
            )
        }
        Ok(r) => {
            company_note = Some(format!(
                "CoreSwift answered {} for the company — the company was not synced.",
                r.status().as_u16()
            ))
        }
        Err(e) => company_note = Some(format!("CoreSwift could not be reached: {e}")),
    }

    // ── contact (upsert on email) ───────────────────────────────────────────────────────────────
    let mut contact_synced = false;
    let mut contact_note: Option<String> = None;
    match c.email.map(str::trim).filter(|e| !e.is_empty()) {
        None => {
            contact_note = Some(
                "No email on this client — CoreSwift's contact upsert is keyed on the email, so nothing was pushed rather than risk a duplicate contact.".to_string(),
            )
        }
        Some(addr) => {
            let (first, last) = match c.contact.map(str::trim).filter(|n| !n.is_empty()) {
                Some(name) => match name.split_once(char::is_whitespace) {
                    Some((f, l)) => (f.to_string(), l.trim().to_string()),
                    None => (name.to_string(), String::new()),
                },
                None => (c.business.to_string(), String::new()),
            };
            let contact_body = json!({
                "first_name": first,
                "last_name": last,
                "email": addr,
                "phone": c.phone,
                "company": c.business,
                "source": "missedcallrespondr",
            });
            match http
                .post(format!("{}/api/external/contacts", conn.base_url))
                .header("Authorization", &auth)
                .json(&contact_body)
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => contact_synced = true,
                Ok(r) => {
                    contact_note = Some(format!(
                        "CoreSwift answered {} for the contact — the contact was not synced.",
                        r.status().as_u16()
                    ))
                }
                Err(e) => contact_note = Some(format!("CoreSwift could not be reached: {e}")),
            }
        }
    }

    json!({
        "configured": true,
        "contact_synced": contact_synced,
        "company_synced": company_synced,
        "contact_note": contact_note,
        "company_note": company_note,
    })
}

/// The Agency router, nested by `routes.rs` at `/api/v1/agency`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/clients", GET(list_clients).post(create_client))
        .route(
            "/clients/:id",
            axum::routing::put(update_client).delete(delete_client),
        )
        .route("/client/analytics", GET(client_analytics))
}
