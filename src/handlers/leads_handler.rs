use axum::{
    extract::{Extension, Path, Query, State},
    Json,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::{
    config::Claims,
    error::AppError,
    models::lead::{CreateLeadRequest, Lead, UpdateLeadRequest},
    state::AppState,
    validation::{check_deliverable_email, check_len, check_opt_len, max},
};

#[derive(Deserialize)]
pub struct ListQuery {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    pub search: Option<String>,
    pub status: Option<String>,
}

pub async fn list(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Vec<Lead>>, AppError> {
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);
    let items = if let (Some(status), Some(search)) = (&q.status, &q.search) {
        let pat = format!("%{}%", search);
        sqlx::query_as::<_, Lead>(
            "SELECT * FROM leads WHERE tenant_id = $1 AND status = $2 AND (name ILIKE $3 OR phone ILIKE $3 OR email ILIKE $3) ORDER BY created_at DESC LIMIT $4 OFFSET $5",
        )
        .bind(claims.aid)
        .bind(status)
        .bind(&pat)
        .bind(limit)
        .bind(offset)
        .fetch_all(&state.pool)
        .await?
    } else if let Some(status) = &q.status {
        sqlx::query_as::<_, Lead>(
            "SELECT * FROM leads WHERE tenant_id = $1 AND status = $2 ORDER BY created_at DESC LIMIT $3 OFFSET $4",
        )
        .bind(claims.aid)
        .bind(status)
        .bind(limit)
        .bind(offset)
        .fetch_all(&state.pool)
        .await?
    } else if let Some(search) = &q.search {
        let pat = format!("%{}%", search);
        sqlx::query_as::<_, Lead>(
            "SELECT * FROM leads WHERE tenant_id = $1 AND (name ILIKE $2 OR phone ILIKE $2 OR email ILIKE $2) ORDER BY created_at DESC LIMIT $3 OFFSET $4",
        )
        .bind(claims.aid)
        .bind(&pat)
        .bind(limit)
        .bind(offset)
        .fetch_all(&state.pool)
        .await?
    } else {
        sqlx::query_as::<_, Lead>(
            "SELECT * FROM leads WHERE tenant_id = $1 ORDER BY created_at DESC LIMIT $2 OFFSET $3",
        )
        .bind(claims.aid)
        .bind(limit)
        .bind(offset)
        .fetch_all(&state.pool)
        .await?
    };
    Ok(Json(items))
}

pub async fn create(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(req): Json<CreateLeadRequest>,
) -> Result<Json<Lead>, AppError> {
    check_len("name", &req.name, max::LEADS_NAME)?;
    check_opt_len("phone", req.phone.as_deref(), max::LEADS_PHONE)?;
    check_opt_len("email", req.email.as_deref(), max::LEADS_EMAIL)?;
    check_opt_len("source", req.source.as_deref(), max::LEADS_SOURCE)?;
    check_opt_len("status", req.status.as_deref(), max::LEADS_STATUS)?;
    // `leads.email` is a real send target downstream (export, campaign, the WorkflowSwift hand-off):
    // a stored `not-an-email` is a guaranteed bounce against the sending domain. Empty stays legal.
    check_deliverable_email(req.email.as_deref())?;
    // Arbitrary form answers (object or absent; anything else is refused in words). These ride
    // through to CoreSwift as `fields` (kanban t_19e2157f).
    let custom_fields =
        crate::handlers::coreswift_external::capture_fields(req.custom_fields.as_ref())
            .map_err(AppError::BadRequest)?;
    crate::features::enforce_feature_limit(&state.pool, claims.aid, "max_leads", "Leads").await?;
    let id = Uuid::new_v4();
    let now = chrono::Utc::now();
    sqlx::query(
        "INSERT INTO leads (id, tenant_id, name, phone, email, source, status, notes, tags, call_id, custom_fields, created_at, updated_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
    )
    .bind(id)
    .bind(claims.aid)
    .bind(&req.name)
    .bind(&req.phone)
    .bind(&req.email)
    .bind(req.source.as_deref().unwrap_or("call"))
    .bind(req.status.as_deref().unwrap_or("new"))
    .bind(&req.notes)
    .bind(&req.tags)
    .bind(req.call_id)
    .bind(serde_json::Value::Object(custom_fields.clone()))
    .bind(now)
    .bind(now)
    .execute(&state.pool)
    .await?;
    let item = sqlx::query_as::<_, Lead>("SELECT * FROM leads WHERE id = $1")
        .bind(id)
        .fetch_one(&state.pool)
        .await?;

    // CoreSwift lead-sync (kanban t_4b20c221): the per-workspace switch owns CoreSwift delivery for
    // every captured lead. Fire-and-forget, never in the request path, and OFF (or absent) means the
    // capture stays local — nothing is written and nothing is pushed.
    crate::handlers::coreswift_external::spawn_lead_push(
        state.pool.clone(),
        claims.aid,
        Some(item.id),
        crate::handlers::coreswift_external::LeadPayload {
            name: Some(item.name.clone()),
            email: item.email.clone(),
            phone: item.phone.clone(),
            company: None,
            tags: item.tags.clone().unwrap_or_default(),
            source: Some(item.source.clone()),
            list_id: None,
            fields: custom_fields,
        },
    );

    // Campaign-list routing (best-effort, never blocks the save): a lead carrying a tag that matches
    // a campaign's linked tag is added to that campaign's own LOCAL list. CoreSwift delivery is no
    // longer done here per campaign — the workspace-level switch above is the single CoreSwift path,
    // so a campaign-matched lead is not double-pushed.
    {
        let aid = claims.aid;
        let lead_id = item.id;
        let tags = item.tags.clone().unwrap_or_default();
        let st = state.clone();

        // Resolve campaigns linked to any tag this lead carries.
        let matched: Vec<(Uuid, String)> = {
            let mut camps = Vec::new();
            for tag in &tags {
                match crate::handlers::lists_handler::campaigns_for_tag(&st, &aid, tag).await {
                    Ok(c) => camps.extend(c),
                    Err(e) => tracing::error!(
                        "leads.create: campaigns_for_tag query failed for tenant {aid} tag {tag}: {e}"
                    ),
                }
            }
            camps
        };

        tokio::spawn(async move {
            for (campaign_id, campaign_name) in matched {
                if let Some(list_id) = crate::handlers::lists_handler::ensure_campaign_list(
                    &st,
                    &aid,
                    &campaign_id,
                    &campaign_name,
                )
                .await
                {
                    crate::handlers::lists_handler::add_lead_to_list(&st, &list_id, &lead_id).await;
                }
            }
        });
    }

    Ok(Json(item))
}

pub async fn get(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Lead>, AppError> {
    let item = sqlx::query_as::<_, Lead>("SELECT * FROM leads WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(claims.aid)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound("Lead not found".into()))?;
    Ok(Json(item))
}

pub async fn update(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateLeadRequest>,
) -> Result<Json<Lead>, AppError> {
    check_opt_len("name", req.name.as_deref(), max::LEADS_NAME)?;
    check_opt_len("phone", req.phone.as_deref(), max::LEADS_PHONE)?;
    check_opt_len("email", req.email.as_deref(), max::LEADS_EMAIL)?;
    check_opt_len("source", req.source.as_deref(), max::LEADS_SOURCE)?;
    check_opt_len("status", req.status.as_deref(), max::LEADS_STATUS)?;
    let existing =
        sqlx::query_as::<_, Lead>("SELECT * FROM leads WHERE id = $1 AND tenant_id = $2")
            .bind(id)
            .bind(claims.aid)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::NotFound("Lead not found".into()))?;
    // Only the address the REQUEST carries is judged (fleet reference: FunnelSwift
    // lead_handler.rs:592). Re-checking the row's existing value would block an unrelated edit on a
    // lead captured before this guard — and the UPDATE keeps that value either way, untouched.
    check_deliverable_email(req.email.as_deref())?;
    // Arbitrary form answers (object or absent; anything else is refused in words).
    let custom_fields = match req.custom_fields.as_ref() {
        None => None,
        Some(v) => Some(
            crate::handlers::coreswift_external::capture_fields(Some(v))
                .map_err(AppError::BadRequest)?,
        ),
    };
    let custom_fields_value = match custom_fields {
        Some(map) => serde_json::Value::Object(map),
        None => existing.custom_fields.clone(),
    };
    let now = chrono::Utc::now();
    sqlx::query(
        "UPDATE leads SET name=$1, phone=$2, email=$3, source=$4, status=$5, notes=$6, tags=$7, call_id=$8, custom_fields=$9, updated_at=$10 WHERE id=$11",
    )
    .bind(req.name.as_ref().unwrap_or(&existing.name))
    .bind(req.phone.as_ref().or(existing.phone.as_ref()))
    .bind(req.email.as_ref().or(existing.email.as_ref()))
    .bind(req.source.as_ref().unwrap_or(&existing.source))
    .bind(req.status.as_ref().unwrap_or(&existing.status))
    .bind(req.notes.as_ref().or(existing.notes.as_ref()))
    .bind(req.tags.as_ref().or(existing.tags.as_ref()))
    .bind(req.call_id.or(existing.call_id))
    .bind(custom_fields_value)
    .bind(now)
    .bind(id)
    .execute(&state.pool)
    .await?;
    let item = sqlx::query_as::<_, Lead>("SELECT * FROM leads WHERE id = $1")
        .bind(id)
        .fetch_one(&state.pool)
        .await?;
    Ok(Json(item))
}

pub async fn delete(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let result = sqlx::query("DELETE FROM leads WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(claims.aid)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::NotFound("Lead not found".into()));
    }
    Ok(Json(serde_json::json!({"deleted": true, "id": id})))
}
