//! Campaign -> CoreSwift LIST, and the tag map that carries local tags down to CRM tag names
//! (kanban t_b15aa058, David 2026-12-08: "each campaign should be mapped to CoreSwift list carrying
//! down the tags. So tags map also.")
//!
//! The single contact writer already speaks `list_id` + `tags[]`. What was missing is the CONFIG that
//! says WHICH campaign lands WHERE and WHICH local tag becomes WHICH CRM tag — per workspace, editable
//! on screen, with no deploy. This module owns that config and the resolution used by the capture
//! push:
//!
//!   * `campaigns.crm_list_id` / `crm_enabled` / `source_app` — the destination, per campaign.
//!   * `campaign_tag_map` — `local_tag -> crm_tag`. A local tag with NO row is carried through
//!     UNCHANGED under its own name (never silently dropped) and is listed in `unmapped[]` so the
//!     owner can fix it.
//!   * `crm_push_events` — one row per (lead, campaign, stage). The claim is a single INSERT ... ON
//!     CONFLICT that returns NO row when the event is already `sent`, so a retry or a replayed
//!     capture can never double-apply the push.
//!
//! Four doors, one behaviour: REST (GET/PUT `/api/v1/campaigns/:id/mapping`), the console screen
//! (`www-admin/modules/campaigns.js`), the MCP tools (`missedcall_get_campaign_mapping` /
//! `missedcall_set_campaign_mapping`), and the capture push itself.

use axum::{
    extract::{Extension, Path, State},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{config::Claims, error::AppError, state::AppState};

/// How many tag rows one campaign may carry. A map that grows without a ceiling is a screen nobody
/// can read and a push body nobody wants.
const MAX_TAG_ROWS: usize = 200;
/// One tag name, both sides.
const MAX_TAG_CHARS: usize = 60;
/// The `source_app` label is a slug-shaped field, not a paragraph.
const MAX_SOURCE_APP_CHARS: usize = 40;

/// The destination config a capture resolves to (one campaign, its list, its tag map).
#[derive(Clone, Debug, Default)]
pub struct CampaignCrmMap {
    pub campaign_id: Uuid,
    pub campaign_name: String,
    pub list_id: String,
    pub source_app: String,
    /// lower(local_tag) -> crm_tag
    pub tags: Vec<(String, String)>,
}

impl CampaignCrmMap {
    /// Rename the tags this campaign maps; every other tag rides through VERBATIM. That
    /// carry-through is the rule the card names — an unmapped tag is never silently dropped.
    pub fn apply_tags(&self, tags: &[String]) -> Vec<String> {
        tags.iter()
            .map(|tag| {
                self.tags
                    .iter()
                    .find(|(local, _)| local.eq_ignore_ascii_case(tag.trim()))
                    .map(|(_, crm)| crm.clone())
                    .unwrap_or_else(|| tag.clone())
            })
            .collect()
    }
}

/// Find the campaign a capture belongs to (via the tag the campaign is linked to) and load its
/// destination + tag map. `None` = this workspace has no CRM-enabled campaign for these tags, so the
/// caller falls back to the workspace-level sync switch exactly as before.
pub async fn resolve_for_lead(
    pool: &PgPool,
    tenant_id: Uuid,
    tags: &[String],
) -> Option<CampaignCrmMap> {
    if tags.is_empty() {
        return None;
    }
    let row: Option<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT c.id, c.name, c.crm_list_id, c.source_app \
           FROM campaigns c \
          WHERE c.tenant_id = $1 \
            AND c.crm_enabled \
            AND c.crm_list_id IS NOT NULL AND btrim(c.crm_list_id) <> '' \
            AND c.metadata -> 'coreswift' ->> 'tag_id' = ANY($2::text[]) \
          ORDER BY c.created_at ASC \
          LIMIT 1",
    )
    .bind(tenant_id)
    .bind(tags)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let (campaign_id, campaign_name, list_id, source_app) = row?;
    let tags: Vec<(String, String)> = sqlx::query_as(
        "SELECT lower(local_tag), crm_tag FROM campaign_tag_map \
          WHERE tenant_id = $1 AND campaign_id = $2",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    Some(CampaignCrmMap {
        campaign_id,
        campaign_name,
        list_id,
        source_app,
        tags,
    })
}

/// Claim the (lead, campaign, stage) event. `Some(id)` = this caller owns the push; `None` = it was
/// already SENT, so the caller must skip (this is what makes a retry idempotent).
pub async fn claim_event(
    pool: &PgPool,
    tenant_id: Uuid,
    lead_id: Uuid,
    campaign_id: Uuid,
    list_id: &str,
) -> Option<Uuid> {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO crm_push_events (tenant_id, lead_id, campaign_id, stage, state, crm_list_id) \
         VALUES ($1, $2, $3, 'capture', 'pending', $4) \
         ON CONFLICT ON CONSTRAINT crm_push_events_once \
         DO UPDATE SET attempt = crm_push_events.attempt + 1, crm_list_id = EXCLUDED.crm_list_id \
          WHERE crm_push_events.state <> 'sent' \
         RETURNING id",
    )
    .bind(tenant_id)
    .bind(lead_id)
    .bind(campaign_id)
    .bind(list_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

/// Close a claimed event with its outcome. Best effort: the capture must never fail because the
/// ledger write did.
pub async fn finish_event(pool: &PgPool, event_id: Uuid, state: &str, err: Option<&str>) {
    let detail: Option<String> = err.map(|e| e.chars().take(500).collect());
    let _ = sqlx::query(
        "UPDATE crm_push_events \
            SET state = $2, \
                sent_at = CASE WHEN $2 = 'sent' THEN now() ELSE sent_at END, \
                last_error = $3 \
          WHERE id = $1",
    )
    .bind(event_id)
    .bind(state)
    .bind(detail)
    .execute(pool)
    .await;
}

// ───────────────────────────── the mapping document ─────────────────────────────

/// What a PUT may change. Every field is optional so a partial edit is a partial edit.
#[derive(Debug, Default, Deserialize)]
pub struct MappingInput {
    #[serde(default)]
    pub crm_list_id: Option<String>,
    #[serde(default)]
    pub crm_enabled: Option<bool>,
    #[serde(default)]
    pub source_app: Option<String>,
    /// Replacement tag rows. `None` = leave the map untouched (a PUT that only picks a list must not
    /// wipe the mapper); `Some([])` = clear it.
    #[serde(default)]
    pub tags: Option<Vec<TagRow>>,
}

#[derive(Debug, Deserialize)]
pub struct TagRow {
    #[serde(default)]
    pub local_tag: String,
    #[serde(default)]
    pub crm_tag: String,
}

fn clean(value: &str, max: usize) -> String {
    value.trim().chars().take(max).collect::<String>()
}

/// The whole screen document: the campaign's destination, the two-column map, which local tags are
/// still unmapped, the hub's lists (for the picker) and the plan's campaign allowance.
pub async fn load_mapping(
    pool: &PgPool,
    tenant_id: Uuid,
    campaign_id: Uuid,
    hub: &HubLists,
) -> Result<Value, String> {
    let camp: Option<(Uuid, String, Option<String>, bool, String)> = sqlx::query_as(
        "SELECT id, name, crm_list_id, crm_enabled, source_app FROM campaigns \
          WHERE id = $1 AND tenant_id = $2",
    )
    .bind(campaign_id)
    .bind(tenant_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("campaign read failed: {e}"))?;
    let Some((id, name, crm_list_id, crm_enabled, source_app)) = camp else {
        return Err("Campaign not found".to_string());
    };

    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT local_tag, crm_tag FROM campaign_tag_map \
          WHERE tenant_id = $1 AND campaign_id = $2 ORDER BY lower(local_tag)",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("tag map read failed: {e}"))?;

    let local_tags: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM tags WHERE tenant_id = $1 ORDER BY lower(name) LIMIT 500",
    )
    .bind(tenant_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let unmapped: Vec<String> = local_tags
        .iter()
        .filter(|t| !rows.iter().any(|(l, _)| l.eq_ignore_ascii_case(t.trim())))
        .cloned()
        .collect();

    let events: Vec<(String, i64)> = sqlx::query_as(
        "SELECT state, count(*) FROM crm_push_events \
          WHERE tenant_id = $1 AND campaign_id = $2 GROUP BY state",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    Ok(json!({
        "campaign": {
            "id": id,
            "name": name,
            "crm_list_id": crm_list_id,
            "crm_enabled": crm_enabled,
            "source_app": source_app,
        },
        "rows": rows.iter().map(|(l, c)| json!({"local_tag": l, "crm_tag": c})).collect::<Vec<_>>(),
        "local_tags": local_tags,
        "unmapped": unmapped,
        "lists": hub.lists.iter().map(|(id, name)| json!({"id": id, "name": name})).collect::<Vec<_>>(),
        "hub": { "connected": hub.connected, "error": hub.error },
        "events": events.iter().map(|(s, n)| json!({"state": s, "count": n})).collect::<Vec<_>>(),
        "usage": usage_json(pool, tenant_id).await,
    }))
}

/// Apply a partial edit. `hub` is passed in so BOTH doors (REST and MCP) validate a list id the same
/// way: when the hub answers, a list id that is not one of this workspace's lists is refused in words
/// rather than pushed at the hub to be ignored.
pub async fn store_mapping(
    pool: &PgPool,
    tenant_id: Uuid,
    campaign_id: Uuid,
    input: MappingInput,
    hub: &HubLists,
) -> Result<Value, String> {
    let existing: Option<(Option<String>, bool, String)> = sqlx::query_as(
        "SELECT crm_list_id, crm_enabled, source_app FROM campaigns \
          WHERE id = $1 AND tenant_id = $2",
    )
    .bind(campaign_id)
    .bind(tenant_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("campaign read failed: {e}"))?;
    let Some((old_list, old_enabled, old_source)) = existing else {
        return Err("Campaign not found".to_string());
    };

    let list_id: Option<String> = match input.crm_list_id {
        Some(ref raw) => {
            let v = clean(raw, 80);
            if v.is_empty() {
                None
            } else {
                Some(v)
            }
        }
        None => old_list.clone(),
    };
    let enabled = input.crm_enabled.unwrap_or(old_enabled);
    let source_app = match input.source_app {
        Some(ref raw) => {
            let v = clean(raw, MAX_SOURCE_APP_CHARS);
            if v.is_empty() {
                "missedcallrespondr".to_string()
            } else {
                v
            }
        }
        None => old_source,
    };

    if enabled && list_id.is_none() {
        return Err(
            "Pick the CoreSwift list this campaign lands in before turning its CRM push on."
                .to_string(),
        );
    }

    // A list the hub does not recognise is a typo, not a destination. Only checked when the hub
    // answered — an outage must not stop an owner from fixing their tag map.
    if let (Some(chosen), true) = (list_id.as_deref(), hub.connected) {
        if !hub.lists.iter().any(|(id, _)| id == chosen) {
            return Err(format!(
                "CoreSwift has no list '{chosen}' in this workspace — pick one of the lists on this screen."
            ));
        }
    }

    let mut tx = pool
        .begin()
        .await
        .map_err(|e| format!("begin failed: {e}"))?;
    sqlx::query(
        "UPDATE campaigns SET crm_list_id = $3, crm_enabled = $4, source_app = $5, updated_at = now() \
          WHERE id = $1 AND tenant_id = $2",
    )
    .bind(campaign_id)
    .bind(tenant_id)
    .bind(&list_id)
    .bind(enabled)
    .bind(&source_app)
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("campaign update failed: {e}"))?;

    if let Some(rows) = input.tags {
        sqlx::query("DELETE FROM campaign_tag_map WHERE tenant_id = $1 AND campaign_id = $2")
            .bind(tenant_id)
            .bind(campaign_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("tag map clear failed: {e}"))?;
        let mut seen: Vec<String> = Vec::new();
        for row in rows.into_iter().take(MAX_TAG_ROWS) {
            let local = clean(&row.local_tag, MAX_TAG_CHARS);
            let crm = clean(&row.crm_tag, MAX_TAG_CHARS);
            if local.is_empty() || crm.is_empty() {
                continue;
            }
            if seen.iter().any(|s| s.eq_ignore_ascii_case(&local)) {
                continue;
            }
            seen.push(local.clone());
            sqlx::query(
                "INSERT INTO campaign_tag_map (tenant_id, campaign_id, local_tag, crm_tag) \
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(tenant_id)
            .bind(campaign_id)
            .bind(&local)
            .bind(&crm)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("tag map row '{local}' not saved: {e}"))?;
        }
    }
    tx.commit()
        .await
        .map_err(|e| format!("commit failed: {e}"))?;

    load_mapping(pool, tenant_id, campaign_id, hub).await
}

// ───────────────────────────── plan allowance + hub lists ─────────────────────────────

/// The campaign allowance a screen must show as "3 of 5 used".
pub async fn usage_json(pool: &PgPool, tenant_id: Uuid) -> Value {
    let used: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM campaigns WHERE tenant_id = $1 AND status = 'active' AND is_active",
    )
    .bind(tenant_id)
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    let limit = crate::features::limit_for(pool, tenant_id, "max_campaigns")
        .await
        .unwrap_or(None);
    json!({
        "used": used,
        "limit": limit,
        "label": "Campaigns",
        "unlimited": limit.map(|l| l < 0).unwrap_or(true),
    })
}

/// The hub lists this workspace may choose from. Never fatal: an outage leaves the picker empty and
/// says why, and the tag map still saves.
#[derive(Debug, Default)]
pub struct HubLists {
    pub connected: bool,
    pub error: Option<String>,
    pub lists: Vec<(String, String)>,
}

/// Ask the hub for this workspace's lists through the app's own connection (which handles the
/// per-tenant key + base URL). A refusal is reported, never guessed around.
pub async fn hub_lists(state: &AppState, tenant_id: Uuid) -> HubLists {
    hub_lists_for(&state.pool, tenant_id).await
}

/// The pool-only form, so the MCP door (which has no `AppState`) validates a list id exactly as the
/// REST door does.
pub async fn hub_lists_for(pool: &PgPool, tenant_id: Uuid) -> HubLists {
    let Ok(Some(conn)) = crate::handlers::coreswift_external::resolve_conn(pool, tenant_id).await
    else {
        return HubLists {
            connected: false,
            error: Some("CoreSwift is not connected for this workspace".to_string()),
            lists: Vec::new(),
        };
    };
    let (api_key, base_url) = (conn.api_key, conn.base_url);
    let resp = reqwest::Client::new()
        .get(format!("{base_url}/api/external/lists"))
        .bearer_auth(&api_key)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await;
    let parsed: Value = match resp {
        Ok(r) if r.status().is_success() => r.json::<Value>().await.unwrap_or_else(|_| json!({})),
        Ok(r) => {
            return HubLists {
                connected: false,
                error: Some(format!("CoreSwift lists returned {}", r.status())),
                lists: Vec::new(),
            }
        }
        Err(e) => {
            return HubLists {
                connected: false,
                error: Some(format!("CoreSwift unreachable: {e}")),
                lists: Vec::new(),
            }
        }
    };
    let body = match parsed {
        Value::Object(map) => map,
        _ => {
            return HubLists {
                connected: false,
                error: Some("CoreSwift lists answered an unexpected shape".to_string()),
                lists: Vec::new(),
            }
        }
    };
    // Both shapes the hub has answered with in this fleet: `{lists:[...]}` and a bare array under
    // `data`. Read whichever is there; anything else is an empty picker plus the reason.
    let raw = body
        .get("lists")
        .or_else(|| body.get("data"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut lists: Vec<(String, String)> = Vec::new();
    for item in raw {
        let Some(id) = item.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("(unnamed list)")
            .to_string();
        if !id.trim().is_empty() {
            lists.push((id.trim().to_string(), name));
        }
    }
    lists.sort_by_key(|a| a.1.to_lowercase());
    HubLists {
        connected: true,
        error: None,
        lists,
    }
}

// ───────────────────────────── REST doors ─────────────────────────────

/// GET /api/v1/campaigns/:id/mapping
pub async fn get_mapping(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, AppError> {
    let hub = hub_lists(&state, claims.aid).await;
    match load_mapping(&state.pool, claims.aid, id, &hub).await {
        Ok(v) => Ok(Json(v)),
        Err(e) if e == "Campaign not found" => Err(AppError::NotFound(e)),
        Err(e) => Err(AppError::Internal(e)),
    }
}

/// PUT /api/v1/campaigns/:id/mapping
pub async fn put_mapping(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(input): Json<MappingInput>,
) -> Result<Json<Value>, AppError> {
    let hub = hub_lists(&state, claims.aid).await;
    match store_mapping(&state.pool, claims.aid, id, input, &hub).await {
        Ok(v) => Ok(Json(v)),
        Err(e) if e == "Campaign not found" => Err(AppError::NotFound(e)),
        Err(e) => Err(AppError::BadRequest(e)),
    }
}

/// GET /api/v1/campaigns/usage — "3 of 5 campaigns used" for the screen.
pub async fn usage(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(usage_json(&state.pool, claims.aid).await))
}
