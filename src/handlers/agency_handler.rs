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
        "monthly_credit_cap": row.try_get::<Option<i32>, _>("monthly_credit_cap").unwrap_or(None),
        "daily_credit_ceiling": row.try_get::<Option<i32>, _>("daily_credit_ceiling").unwrap_or(None),
        "setup_credits_charged_at": row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("setup_credits_charged_at").unwrap_or(None),
        "line_fee_period": row.try_get::<Option<String>, _>("line_fee_period").unwrap_or(None),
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
        c.monthly_credit_cap, c.daily_credit_ceiling, c.setup_credits_charged_at, c.line_fee_period, \
        EXISTS (SELECT 1 FROM users u \
                 WHERE u.tenant_id = c.tenant_id \
                   AND u.role = 'client_analytics' \
                   AND lower(u.email) = lower(COALESCE(c.access_email, ''))) AS login_created \
   FROM agency_clients c WHERE c.tenant_id = $1 ORDER BY lower(c.business)";

const CLIENT_SELECT_BY_ID: &str =
    "SELECT c.id, c.business, c.website, c.contact_name, c.phone, c.email, \
        c.access_email, c.status, c.notes, c.workspace_tenant_id, c.created_at, c.updated_at, \
        c.monthly_credit_cap, c.daily_credit_ceiling, c.setup_credits_charged_at, c.line_fee_period, \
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
    let limits = crate::agency_plans::effective_limits(&state.pool, claims.aid).await?;
    let active_count = crate::agency_plans::client_count(&state.pool, claims.aid).await?;
    let at_cap = limits
        .max_client_accounts
        .map(|cap| active_count >= cap)
        .unwrap_or(false);
    let cap_offer = if at_cap {
        crate::agency_plans::cap_offer(&state.pool, claims.aid).await?
    } else {
        Value::Null
    };
    Ok(Json(json!({
        "success": true,
        "clients": clients,
        "count": clients.len(),
        "limits": limits_json(&limits, active_count),
        "cap_offer": cap_offer,
    })))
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
    // Agency plan client cap (kanban t_c311b10d): at the cap a NEW client account is refused with
    // "402 Payment Required" and the console renders the in-app upgrade offer from `/agency/limits`.
    // A super-admin override (admin_overrides) lifts the cap for one workspace; there is no
    // extra-client charge and no overage account.
    let lim = crate::agency_plans::effective_limits(&state.pool, claims.aid).await?;
    if let Some(cap) = lim.max_client_accounts {
        let count = crate::agency_plans::client_count(&state.pool, claims.aid).await?;
        if count >= cap {
            let offer = crate::agency_plans::cap_offer(&state.pool, claims.aid).await?;
            let msg = offer
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Client limit reached.")
                .to_string();
            return Err(AppError::UpgradeRequired(msg));
        }
    }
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
        .route(
            "/clients/:id/credit-cap",
            axum::routing::put(put_client_credit_cap),
        )
        // Agency plan limits + the client-cap offer (kanban t_c311b10d, migration 000128).
        .route("/limits", GET(get_limits))
        // The Agency settings tab: logo, colours, own domain, report choices.
        .route("/settings", GET(get_settings).put(put_settings))
        // The agency credit balance, plan grant, packs, per-client usage and change history.
        .route("/credits", GET(get_credits))
        .route("/client/analytics", GET(client_analytics))
        // The agency's own domains (kanban t_f35a94f4): list them with their DNS state and the
        // $10/mo extra-domain add-on recorded as a DRAFT invoice line (no processor object).
        .route("/domains", GET(list_domains))
        .route(
            "/domains/extra-domain",
            axum::routing::post(buy_extra_domain),
        )
}

// ── Domains + the extra-domain add-on (kanban t_f35a94f4, Duet 01MAWPQ4 note 175) ──────────────

/// `GET /api/v1/agency/domains` — the agency's domains as the portal store holds them
/// (`respondr_portal_domains`, 000129) plus the extra-domain draft charges for this period.
pub async fn list_domains(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> Result<Json<Value>, AppError> {
    require_agency(&state, &claims).await?;
    let lim = crate::agency_plans::effective_limits(&state.pool, claims.aid).await?;
    let rows = sqlx::query(
        "SELECT host, data FROM respondr_portal_domains WHERE agency_id = $1 ORDER BY host",
    )
    .bind(claims.aid.to_string())
    .fetch_all(&state.pool)
    .await?;
    let domains: Vec<Value> = rows
        .iter()
        .map(|r| {
            let d: Value = r.try_get::<Value, _>("data").unwrap_or_else(|_| json!({}));
            json!({
                "host": r.try_get::<String, _>("host").unwrap_or_default(),
                "status": d.get("status").cloned().unwrap_or(Value::Null),
                "points_here": d.get("points_here").cloned().unwrap_or(json!(false)),
                "checked_at": d.get("checked_at").cloned().unwrap_or(Value::Null),
                "verified_at": d.get("verified_at").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    let period = current_period(&state.pool).await?;
    let charges = sqlx::query(
        "SELECT period, addon_slug, quantity, price_cents, status \
           FROM agency_addon_charges WHERE tenant_id = $1 ORDER BY period DESC LIMIT 12",
    )
    .bind(claims.aid)
    .fetch_all(&state.pool)
    .await?;
    use sqlx::Row;
    let extra_charges: Vec<Value> = charges
        .iter()
        .map(|r| {
            json!({
                "period": r.try_get::<String, _>("period").unwrap_or_default(),
                "addon_slug": r.try_get::<String, _>("addon_slug").unwrap_or_default(),
                "quantity": r.try_get::<i32, _>("quantity").unwrap_or(0),
                "price_cents": r.try_get::<i32, _>("price_cents").unwrap_or(0),
                "status": r.try_get::<String, _>("status").unwrap_or_default(),
            })
        })
        .collect();
    let included = lim.max_domains.unwrap_or(0);
    let extra_now = charges
        .iter()
        .find(|r| r.try_get::<String, _>("period").ok().as_deref() == Some(period.as_str()))
        .and_then(|r| r.try_get::<i32, _>("quantity").ok())
        .unwrap_or(0);
    Ok(Json(json!({
        "success": true,
        "period": period,
        "domains": domains,
        "included_domains": included,
        "extra_domains_this_period": extra_now,
        "allowed_domains": included + i64::from(extra_now),
        "extra_domain_addon": {
            "price_cents_per_month": 1000,
            "status": "draft",
            "processor_object": Value::Null,
            "note": "Draft invoice line only — no processor object, no card charge.",
        },
        "extra_domain_charges": extra_charges,
    })))
}

/// `POST /api/v1/agency/domains/extra-domain` — record ONE more extra domain for this month:
/// a DRAFT invoice line ($10/mo) in the app's own billing layer. No processor object, no card.
/// The agency's allowed domain count rises by one (see `HostBilling::plan` in agency_portal.rs).
pub async fn buy_extra_domain(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> Result<Json<Value>, AppError> {
    require_agency(&state, &claims).await?;
    let period = current_period(&state.pool).await?;
    let price: i32 = sqlx::query_scalar(
        "SELECT COALESCE(price_monthly_cents, 1000) FROM plan_addons \
          WHERE slug = 'agency-extra-domain' LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await?
    .unwrap_or(1000);
    let row = sqlx::query(
        "INSERT INTO agency_addon_charges (tenant_id, addon_slug, quantity, price_cents, period, status) \
         VALUES ($1, 'agency-extra-domain', 1, $2, $3, 'draft') \
         ON CONFLICT (tenant_id, addon_slug, period) DO UPDATE \
             SET quantity = agency_addon_charges.quantity + 1, price_cents = excluded.price_cents, \
                 updated_at = NOW() \
         RETURNING quantity, price_cents, period, status",
    )
    .bind(claims.aid)
    .bind(price)
    .bind(&period)
    .fetch_one(&state.pool)
    .await?;
    use sqlx::Row;
    let quantity: i32 = row.try_get("quantity").unwrap_or(1);
    crate::db::service_scope(crate::agency_plans::write_audit(
        &state.pool,
        Some(claims.aid),
        Some(claims.sub),
        Some(&claims.email),
        Some(&claims.role),
        "agency_extra_domain_added",
        "tenant",
        Some(&claims.aid.to_string()),
        None,
        Some(&json!({"quantity": quantity, "price_cents": price, "period": period, "status": "draft"})),
        Some("extra-domain add-on draft line"),
    ))
    .await
    .ok();
    Ok(Json(json!({
        "success": true,
        "addon_slug": "agency-extra-domain",
        "quantity": quantity,
        "price_cents": price,
        "period": period,
        "status": "draft",
    })))
}

async fn current_period(pool: &sqlx::PgPool) -> Result<String, AppError> {
    Ok(sqlx::query_scalar(
        "SELECT to_char(date_trunc('month', now() AT TIME ZONE 'UTC'), 'YYYY-MM')",
    )
    .fetch_one(pool)
    .await?)
}

// ── Agency plan limits, settings tab, credit cap and credits (kanban t_c311b10d, migration 000128) ──

/// The plan-limit block the console prints ("24 of 25 client accounts").
fn limits_json(l: &crate::agency_plans::AgencyLimits, active_clients: i64) -> Value {
    json!({
        "plan_slug": l.plan_slug,
        "plan_name": l.plan_name,
        "is_agency_plan": l.is_agency_plan,
        "max_client_accounts": l.max_client_accounts,
        "clients_used": active_clients,
        "max_domains": l.max_domains,
        "included_credits": l.included_credits,
        "client_line_fee_credits": l.line_fee_credits,
        "client_setup_credits": l.setup_credits,
        "client_daily_credit_ceiling": l.daily_client_ceiling,
        "override_active": l.override_active,
        "override_reason": l.override_reason,
    })
}

/// `GET /api/v1/agency/limits` — the effective Agency limits for this workspace plus the cap offer
/// when the client cap is reached.
pub async fn get_limits(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> Result<Json<Value>, AppError> {
    require_agency(&state, &claims).await?;
    let lim = crate::agency_plans::effective_limits(&state.pool, claims.aid).await?;
    let used = crate::agency_plans::client_count(&state.pool, claims.aid).await?;
    let at_cap = lim.max_client_accounts.map(|c| used >= c).unwrap_or(false);
    let offer = if at_cap {
        crate::agency_plans::cap_offer(&state.pool, claims.aid).await?
    } else {
        Value::Null
    };
    Ok(Json(json!({
        "success": true,
        "limits": limits_json(&lim, used),
        "at_cap": at_cap,
        "cap_offer": offer,
    })))
}

/// `GET /api/v1/agency/settings` — the Agency settings tab (logo, colours, own domain, support
/// email, which numbers clients see in reports).
pub async fn get_settings(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> Result<Json<Value>, AppError> {
    require_agency(&state, &claims).await?;
    let row = sqlx::query(
        "SELECT logo_url, primary_color, accent_color, custom_domain, custom_domain_status, \
                support_email, report_fields, report_schedule, updated_at \
           FROM agency_settings WHERE tenant_id = $1",
    )
    .bind(claims.aid)
    .fetch_optional(&state.pool)
    .await?;
    use sqlx::Row;
    let settings = match row {
        Some(r) => json!({
            "logo_url": r.try_get::<Option<String>, _>("logo_url").ok().flatten(),
            "primary_color": r.try_get::<Option<String>, _>("primary_color").ok().flatten(),
            "accent_color": r.try_get::<Option<String>, _>("accent_color").ok().flatten(),
            "custom_domain": r.try_get::<Option<String>, _>("custom_domain").ok().flatten(),
            "custom_domain_status": r.try_get::<String, _>("custom_domain_status").unwrap_or_else(|_| "draft".to_string()),
            "support_email": r.try_get::<Option<String>, _>("support_email").ok().flatten(),
            "report_fields": r.try_get::<Value, _>("report_fields").unwrap_or(json!([])),
            "report_schedule": r.try_get::<String, _>("report_schedule").unwrap_or_else(|_| "monthly".to_string()),
            "updated_at": r.try_get::<chrono::DateTime<chrono::Utc>, _>("updated_at").ok(),
        }),
        None => json!({
            "logo_url": Value::Null,
            "primary_color": Value::Null,
            "accent_color": Value::Null,
            "custom_domain": Value::Null,
            "custom_domain_status": "draft",
            "support_email": Value::Null,
            "report_fields": ["missed_calls", "replies", "bookings", "message_answers"],
            "report_schedule": "monthly",
            "updated_at": Value::Null,
        }),
    };
    let lim = crate::agency_plans::effective_limits(&state.pool, claims.aid).await?;
    Ok(Json(json!({
        "success": true,
        "settings": settings,
        "limits": {"max_domains": lim.max_domains, "plan_name": lim.plan_name},
    })))
}

#[derive(Debug, Deserialize)]
pub struct AgencySettingsInput {
    pub logo_url: Option<String>,
    pub primary_color: Option<String>,
    pub accent_color: Option<String>,
    pub custom_domain: Option<String>,
    pub support_email: Option<String>,
    pub report_fields: Option<Value>,
    pub report_schedule: Option<String>,
}

/// A colour must be a plain `#rrggbb` hex so the live preview and the served portal agree.
fn clean_color(v: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(raw) = v else { return Ok(None) };
    let t = raw.trim();
    if t.is_empty() {
        return Ok(None);
    }
    let ok = t.len() == 7 && t.starts_with('#') && t[1..].chars().all(|c| c.is_ascii_hexdigit());
    if !ok {
        return Err(AppError::BadRequest(
            "Colour must be a hex value like #2563eb.".to_string(),
        ));
    }
    Ok(Some(t.to_lowercase()))
}

/// A custom domain is a bare host name (no scheme, no path).
fn clean_host(v: Option<&str>, field: &str) -> Result<Option<String>, AppError> {
    let Some(raw) = v else { return Ok(None) };
    let t = raw.trim().trim_end_matches('/').to_lowercase();
    if t.is_empty() {
        return Ok(None);
    }
    if t.contains("://") || t.contains('/') || t.contains(' ') || !t.contains('.') {
        return Err(AppError::BadRequest(format!(
            "{field} must be a bare host name like portal.youragency.com"
        )));
    }
    crate::validation::check_len(field, &t, 253)?;
    Ok(Some(t))
}

/// `PUT /api/v1/agency/settings` — save the Agency settings tab. The own-domain field is gated by
/// the plan's `max_domains` (Agency 1 = 1, Agency 2 = 3, Agency 3 = 10; an override may lift it).
pub async fn put_settings(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(body): Json<AgencySettingsInput>,
) -> Result<Json<Value>, AppError> {
    require_agency(&state, &claims).await?;
    let lim = crate::agency_plans::effective_limits(&state.pool, claims.aid).await?;
    let primary = clean_color(body.primary_color.as_deref())?;
    let accent = clean_color(body.accent_color.as_deref())?;
    let domain = clean_host(body.custom_domain.as_deref(), "custom_domain")?;
    if domain.is_some() && lim.max_domains.unwrap_or(0) <= 0 {
        return Err(AppError::UpgradeRequired(
            "Your plan does not include an own domain. The extra domain add-on is $10 a month on Agency plans."
                .to_string(),
        ));
    }
    let support_email = match body.support_email.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => {
            Some(crate::security::email_addr::normalize(s).map_err(AppError::BadRequest)?)
        }
        _ => None,
    };
    let logo_url = match body.logo_url.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => {
            if !(s.starts_with("https://") || s.starts_with("http://")) {
                return Err(AppError::BadRequest(
                    "The logo address must be a full https:// link.".to_string(),
                ));
            }
            crate::validation::check_len("logo_url", s, 500)?;
            Some(s.to_string())
        }
        _ => None,
    };
    let schedule = match body.report_schedule.as_deref().map(str::trim) {
        Some(s) if ["monthly", "off"].contains(&s) => s.to_string(),
        Some(s) if !s.is_empty() => {
            return Err(AppError::BadRequest(
                "report_schedule must be monthly or off".to_string(),
            ))
        }
        _ => "monthly".to_string(),
    };
    let report_fields = body.report_fields.clone();

    sqlx::query(
        "INSERT INTO agency_settings \
             (tenant_id, logo_url, primary_color, accent_color, custom_domain, \
              custom_domain_status, support_email, report_fields, report_schedule) \
         VALUES ($1,$2,$3,$4,$5, \
                 CASE WHEN $5 IS NULL THEN 'draft' ELSE 'pending' END, $6, \
                 COALESCE($7, '[\"missed_calls\",\"replies\",\"bookings\",\"message_answers\"]'::jsonb), $8) \
         ON CONFLICT (tenant_id) DO UPDATE SET \
             logo_url = EXCLUDED.logo_url, \
             primary_color = EXCLUDED.primary_color, \
             accent_color = EXCLUDED.accent_color, \
             custom_domain = EXCLUDED.custom_domain, \
             custom_domain_status = CASE WHEN EXCLUDED.custom_domain IS NULL THEN 'draft' \
                                         WHEN agency_settings.custom_domain IS NOT DISTINCT FROM EXCLUDED.custom_domain \
                                             THEN agency_settings.custom_domain_status \
                                         ELSE 'pending' END, \
             support_email = EXCLUDED.support_email, \
             report_fields = EXCLUDED.report_fields, \
             report_schedule = EXCLUDED.report_schedule, \
             updated_at = now()",
    )
    .bind(claims.aid)
    .bind(&logo_url)
    .bind(&primary)
    .bind(&accent)
    .bind(&domain)
    .bind(&support_email)
    .bind(&report_fields)
    .bind(&schedule)
    .execute(&state.pool)
    .await?;

    get_settings(State(state), Extension(claims)).await
}

#[derive(Debug, Deserialize)]
pub struct ClientCreditCapInput {
    /// NULL / omitted clears the per-client monthly cap.
    pub monthly_credit_cap: Option<i32>,
    pub daily_credit_ceiling: Option<i32>,
}

/// `PUT /api/v1/agency/clients/:id/credit-cap` — the agency's own monthly credit cap for one client
/// (and its daily ceiling, 750 by default).
pub async fn put_client_credit_cap(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Path(id_str): Path<String>,
    Json(body): Json<ClientCreditCapInput>,
) -> Result<Json<Value>, AppError> {
    require_agency(&state, &claims).await?;
    let id = Uuid::parse_str(id_str.trim())
        .map_err(|_| AppError::BadRequest("client id is not a uuid".to_string()))?;
    if let Some(c) = body.monthly_credit_cap {
        if c < 0 {
            return Err(AppError::BadRequest(
                "monthly_credit_cap must be zero or more".to_string(),
            ));
        }
    }
    if let Some(c) = body.daily_credit_ceiling {
        if c < 0 {
            return Err(AppError::BadRequest(
                "daily_credit_ceiling must be zero or more".to_string(),
            ));
        }
    }
    let updated = sqlx::query(
        "UPDATE agency_clients SET monthly_credit_cap = $1, daily_credit_ceiling = $2, \
                updated_at = now() \
          WHERE id = $3 AND tenant_id = $4",
    )
    .bind(body.monthly_credit_cap)
    .bind(body.daily_credit_ceiling)
    .bind(id)
    .bind(claims.aid)
    .execute(&state.pool)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(AppError::NotFound("Client not found".to_string()));
    }
    let row = sqlx::query(CLIENT_SELECT_BY_ID)
        .bind(id)
        .bind(claims.aid)
        .fetch_one(&state.pool)
        .await?;
    Ok(Json(json!({"success": true, "client": client_json(&row)?})))
}

/// `GET /api/v1/agency/credits` — the agency's ONE credit balance (fed by the plan's included
/// credits, which reset each month, and by the regular packs, which roll over), the per-client
/// usage for this month, and the recent change history.
pub async fn get_credits(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> Result<Json<Value>, AppError> {
    require_agency(&state, &claims).await?;
    let lim = crate::agency_plans::effective_limits(&state.pool, claims.aid).await?;
    let balance: i64 = sqlx::query_scalar(
        "SELECT COALESCE(credit_balance, 0)::bigint FROM tenant_plans \
          WHERE tenant_id = $1 AND status = 'active' LIMIT 1",
    )
    .bind(claims.aid)
    .fetch_optional(&state.pool)
    .await?
    .unwrap_or(0);

    let pricing = crate::credit_pricing::load(&state.pool).await?;
    let packs: Vec<Value> = pricing
        .packs
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "label": p.label,
                "credits": p.credits,
                "price_cents": p.price_cents,
                "rolls_over": true,
            })
        })
        .collect();

    let period: String = sqlx::query_scalar(
        "SELECT to_char(date_trunc('month', now() AT TIME ZONE 'UTC'), 'YYYY-MM')",
    )
    .fetch_one(&state.pool)
    .await?;

    let used_this_period: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(credits), 0)::bigint FROM credit_usage_events \
          WHERE tenant_id = $1 AND day >= date_trunc('month', now() AT TIME ZONE 'UTC')::date",
    )
    .bind(claims.aid)
    .fetch_one(&state.pool)
    .await?;

    let usage_rows = sqlx::query(
        "SELECT agency_client_id, COALESCE(SUM(credits), 0)::bigint AS credits \
           FROM credit_usage_events \
          WHERE tenant_id = $1 AND agency_client_id IS NOT NULL \
            AND day >= date_trunc('month', now() AT TIME ZONE 'UTC')::date \
          GROUP BY agency_client_id",
    )
    .bind(claims.aid)
    .fetch_all(&state.pool)
    .await?;
    use sqlx::Row;
    let per_client: Vec<(Uuid, i64)> = usage_rows
        .iter()
        .filter_map(|r| {
            Some((
                r.try_get::<Uuid, _>("agency_client_id").ok()?,
                r.try_get::<i64, _>("credits").unwrap_or(0),
            ))
        })
        .collect();

    let client_rows = sqlx::query(
        "SELECT id, business, status, monthly_credit_cap, daily_credit_ceiling, \
                setup_credits_charged_at, line_fee_period \
           FROM agency_clients WHERE tenant_id = $1 AND status <> 'archived' \
          ORDER BY lower(business)",
    )
    .bind(claims.aid)
    .fetch_all(&state.pool)
    .await?;
    let clients: Vec<Value> = client_rows
        .iter()
        .map(|r| {
            let id = r.try_get::<Uuid, _>("id").ok();
            let used = id
                .and_then(|i| per_client.iter().find(|(cid, _)| *cid == i).map(|(_, c)| *c))
                .unwrap_or(0);
            json!({
                "id": id.map(|u| u.to_string()),
                "business": r.try_get::<String, _>("business").unwrap_or_default(),
                "status": r.try_get::<String, _>("status").unwrap_or_else(|_| "active".to_string()),
                "monthly_credit_cap": r.try_get::<Option<i32>, _>("monthly_credit_cap").ok().flatten(),
                "daily_credit_ceiling": r.try_get::<Option<i32>, _>("daily_credit_ceiling").ok().flatten(),
                "credits_used_this_period": used,
                "setup_credits_charged": r.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("setup_credits_charged_at").ok().flatten().is_some(),
                "line_fee_period": r.try_get::<Option<String>, _>("line_fee_period").ok().flatten(),
            })
        })
        .collect();

    let history_rows = sqlx::query(
        "SELECT amount, balance_after, action, description, created_at \
           FROM credit_transactions WHERE tenant_id = $1 \
          ORDER BY created_at DESC LIMIT 50",
    )
    .bind(claims.aid)
    .fetch_all(&state.pool)
    .await?;
    let history: Vec<Value> = history_rows
        .iter()
        .map(|r| {
            json!({
                "amount": r.try_get::<i32, _>("amount").unwrap_or(0),
                "balance_after": r.try_get::<i32, _>("balance_after").unwrap_or(0),
                "action": r.try_get::<String, _>("action").unwrap_or_default(),
                "description": r.try_get::<Option<String>, _>("description").ok().flatten(),
                "created_at": r.try_get::<chrono::DateTime<chrono::Utc>, _>("created_at").ok(),
            })
        })
        .collect();

    Ok(Json(json!({
        "success": true,
        "balance": balance,
        "period": period,
        "plan": {
            "slug": lim.plan_slug,
            "name": lim.plan_name,
            "included_credits": lim.included_credits,
            "client_line_fee_credits": lim.line_fee_credits,
            "client_setup_credits": lim.setup_credits,
            "client_daily_credit_ceiling": lim.daily_client_ceiling,
            "resets": "monthly",
        },
        "packs": packs,
        "packs_roll_over": true,
        "overage_enabled": false,
        "usage_this_period": used_this_period,
        "clients": clients,
        "history": history,
        "override_active": lim.override_active,
    })))
}
