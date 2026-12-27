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
    validation::{check_deliverable_email, check_opt_len, max},
};

#[derive(Deserialize)]
pub struct ListQuery {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    pub search: Option<String>,
    pub status: Option<String>,
    /// Lead Bank provenance filters (kanban t_79a51143): the campaign the lead came from and the
    /// way it arrived, combinable (e.g. campaign + channel + tags).
    pub campaign_id: Option<Uuid>,
    pub arrival_channel: Option<String>,
    /// Comma-separated tags; every named tag must be on the lead (reads the account's tags store).
    pub tags: Option<String>,
}

pub async fn list(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Vec<Lead>>, AppError> {
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);
    let pat: Option<String> = q.search.as_ref().map(|s| format!("%{}%", s));
    let campaign = q.campaign_id;
    let channel: Option<String> = q
        .arrival_channel
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let tags: Option<Vec<String>> = q
        .tags
        .as_deref()
        .map(|s| {
            s.split(',')
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());
    // ONE query with optional predicates so every combination (campaign, arrival channel, tags,
    // status, text search) composes; NULL binds mean "this filter is not in use".
    let items = sqlx::query_as::<_, Lead>(
        "SELECT * FROM leads
          WHERE tenant_id = $1
            AND ($2::uuid IS NULL OR campaign_id = $2)
            AND ($3::text IS NULL OR arrival_channel = $3)
            AND ($4::text[] IS NULL OR COALESCE(tags, '{}'::text[]) @> $4)
            AND ($5::text IS NULL OR status = $5)
            AND ($6::text IS NULL OR name ILIKE $6 OR phone ILIKE $6 OR email ILIKE $6)
          ORDER BY created_at DESC LIMIT $7 OFFSET $8",
    )
    .bind(claims.aid)
    .bind(campaign)
    .bind(&channel)
    .bind(&tags)
    .bind(&q.status)
    .bind(&pat)
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(items))
}

pub async fn create(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(req): Json<CreateLeadRequest>,
) -> Result<Json<Lead>, AppError> {
    check_opt_len("source", req.source.as_deref(), max::LEADS_SOURCE)?;
    check_opt_len("status", req.status.as_deref(), max::LEADS_STATUS)?;
    // Arbitrary form answers (object or absent; anything else is refused in words). These ride
    // through to CoreSwift as `fields` (kanban t_19e2157f).
    let raw_fields =
        crate::handlers::coreswift_external::capture_fields(req.custom_fields.as_ref())
            .map_err(AppError::BadRequest)?;
    // FLEET LEAD-CAPTURE CONTRACT (ARCHITECTURE.md 3.5, David 2026-12-07): the five standard fields
    // map themselves out of the answers, an unknown label is preserved under its own label, and every
    // value is judged HERE — the browser's help is a hint, this is the rule. One sentence per field.
    let draft = crate::lead_capture::apply(&raw_fields).map_err(AppError::Unprocessable)?;
    // An explicit field wins over a mapped label; an empty box is not a value, so it never erases the
    // answer the capture did carry (contract §2: a valid stored value is never overwritten by empty).
    let name = if req.name.trim().is_empty() {
        draft.full_name().unwrap_or_default()
    } else {
        crate::lead_capture::name(&req.name).map_err(AppError::Unprocessable)?
    };
    if name.trim().is_empty() {
        return Err(AppError::Unprocessable(
            crate::lead_capture::NAME_SENTENCE.to_string(),
        ));
    }
    let phone = match req.phone.as_deref().map(str::trim) {
        Some(v) if !v.is_empty() => {
            Some(crate::lead_capture::phone(v).map_err(AppError::Unprocessable)?)
        }
        _ => draft.phone.clone(),
    };
    let email = match req.email.as_deref().map(str::trim) {
        Some(v) if !v.is_empty() => {
            Some(crate::lead_capture::email(v).map_err(AppError::Unprocessable)?)
        }
        _ => draft.email.clone(),
    };
    // `leads.email` is a real send target downstream (export, campaign, the WorkflowSwift hand-off):
    // an address that could never be delivered is a guaranteed bounce against the sending domain.
    check_deliverable_email(email.as_deref())?;
    // `leads` has no business-name column: a mapped one is kept under its canonical label so the
    // capture is preserved rather than dropped.
    let mut custom_fields = draft.custom;
    if let Some(business_name) = draft.business_name {
        custom_fields.insert(
            "business_name".to_string(),
            serde_json::Value::String(business_name),
        );
    }
    crate::features::enforce_feature_limit(&state.pool, claims.aid, "max_leads", "Leads").await?;
    let id = Uuid::new_v4();
    let now = chrono::Utc::now();
    sqlx::query(
        "INSERT INTO leads (id, tenant_id, name, phone, email, source, status, notes, tags, call_id, custom_fields, created_at, updated_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
    )
    .bind(id)
    .bind(claims.aid)
    .bind(&name)
    .bind(&phone)
    .bind(&email)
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

    // OUTBOUND DELIVERY (ARCHITECTURE.md §2-§5, card t_797826c8): queue `lead.captured` for every
    // webhook target this workspace subscribed to. ONE indexed INSERT happens in the request path;
    // the outbound socket is opened by the 30 s worker, never here — a slow destination must never
    // stall a capture. A target that is off, has no URL, or does not subscribe to this event gets
    // no row (the queue's own WHERE clause), and a replayed request cannot double-queue because
    // (`event_id`, `target_id`) is unique.
    {
        let tags: Vec<String> = item.tags.clone().unwrap_or_default();
        crate::delivery::queue::lead_captured(
            &state.pool,
            crate::delivery::queue::LeadEvent {
                tenant_id: claims.aid,
                lead_id: item.id,
                name: &item.name,
                phone: item.phone.as_deref(),
                email: item.email.as_deref(),
                source: &item.source,
                status: &item.status,
                tags: &tags,
                fields: &custom_fields,
                call_id: item.call_id,
            },
        )
        .await;
    }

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
    check_opt_len("source", req.source.as_deref(), max::LEADS_SOURCE)?;
    check_opt_len("status", req.status.as_deref(), max::LEADS_STATUS)?;
    let existing =
        sqlx::query_as::<_, Lead>("SELECT * FROM leads WHERE id = $1 AND tenant_id = $2")
            .bind(id)
            .bind(claims.aid)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::NotFound("Lead not found".into()))?;
    // FLEET LEAD-CAPTURE CONTRACT (ARCHITECTURE.md 3.5): only the values the REQUEST carries are
    // judged — re-judging the stored row would block an unrelated edit on a lead captured before the
    // rule — and an empty box is "leave it alone", never an overwrite (contract §2). Unknown labels
    // in `custom_fields` merge with the answers already stored, so nothing is dropped.
    let name = match req.name.as_deref().map(str::trim) {
        Some(v) if !v.is_empty() => {
            Some(crate::lead_capture::name(v).map_err(AppError::Unprocessable)?)
        }
        _ => None,
    };
    let phone = match req.phone.as_deref().map(str::trim) {
        Some(v) if !v.is_empty() => {
            Some(crate::lead_capture::phone(v).map_err(AppError::Unprocessable)?)
        }
        _ => None,
    };
    let email = match req.email.as_deref().map(str::trim) {
        Some(v) if !v.is_empty() => {
            Some(crate::lead_capture::email(v).map_err(AppError::Unprocessable)?)
        }
        _ => None,
    };
    check_deliverable_email(email.as_deref())?;
    let mapped = match req.custom_fields.as_ref() {
        None => crate::lead_capture::Draft::default(),
        Some(v) => {
            let raw = crate::handlers::coreswift_external::capture_fields(Some(v))
                .map_err(AppError::BadRequest)?;
            crate::lead_capture::apply(&raw).map_err(AppError::Unprocessable)?
        }
    };
    let name = name.or_else(|| mapped.full_name());
    let phone = phone.or_else(|| mapped.phone.clone());
    let email = email.or_else(|| mapped.email.clone());
    let mut merged = match existing.custom_fields.clone() {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    merged.extend(mapped.custom);
    if let Some(business_name) = mapped.business_name {
        merged.insert(
            "business_name".to_string(),
            serde_json::Value::String(business_name),
        );
    }
    let custom_fields_value = serde_json::Value::Object(merged);
    let now = chrono::Utc::now();
    sqlx::query(
        "UPDATE leads SET name=$1, phone=$2, email=$3, source=$4, status=$5, notes=$6, tags=$7, call_id=$8, custom_fields=$9, updated_at=$10 WHERE id=$11",
    )
    .bind(name.as_ref().unwrap_or(&existing.name))
    .bind(phone.as_ref().or(existing.phone.as_ref()))
    .bind(email.as_ref().or(existing.email.as_ref()))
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
