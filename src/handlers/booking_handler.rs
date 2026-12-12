//! Booking settings + conversation audit — kanban t_1c2d2314.
//!
//! Three doors, all authenticated and scoped to the caller's workspace:
//!
//! * `GET  /api/v1/booking/calendars` — the CoreSwift calendar catalogue, proxied through this
//!   workspace's own key so the console's picker is a DROPDOWN of real calendars (id, name, slug,
//!   timezone, duration, booking URL, and whether it mirrors an external calendar). It is never a
//!   free-text slug field.
//! * `GET/PUT /api/v1/booking/workspace` — the workspace default calendar the wizard writes. A PUT
//!   naming a calendar that is not in the live catalogue is REFUSED in words; an empty value clears
//!   it, which puts the workspace back in link-only mode.
//! * `GET/PUT /api/v1/booking/campaigns/:id` — the per-campaign calendar (a business has several
//!   services, each with its own calendar — David 2026-12-09), validated against the same catalogue.
//! * `GET  /api/v1/booking/conversations` — the audit trail: what day was asked for, which slots were
//!   offered, and the CoreSwift booking id once CoreSwift recorded one.
//!
//! The stored values are COPIED FROM THE CATALOGUE, never from the request body. That is what makes
//! "the picker can never be a free-text slug" true at the writer, not just at the screen.

use axum::{
    extract::{Extension, Path, State},
    routing::get as GET,
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::booking::SETTING_KEY;
use crate::{config::Claims, error::AppError, state::AppState};

/// One calendar as CoreSwift's `/api/external/calendars` publishes it.
#[derive(Debug, Clone)]
pub struct Cal {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub timezone: String,
    pub duration_min: Option<i64>,
    pub external_calendar_connected: bool,
    pub booking_url: Option<String>,
}

#[derive(Debug, Default)]
pub struct Catalogue {
    pub connected: bool,
    pub error: Option<String>,
    pub workspace: Option<String>,
    pub calendars: Vec<Cal>,
}

/// Ask CoreSwift for this workspace's calendars. A refusal is REPORTED, never guessed around: an
/// unreachable catalogue leaves the picker empty and says why.
pub async fn catalogue(pool: &PgPool, tenant_id: Uuid) -> Catalogue {
    let Ok(Some(conn)) = crate::handlers::coreswift_external::resolve_conn(pool, tenant_id).await
    else {
        return Catalogue {
            connected: false,
            error: Some("CoreSwift is not connected for this workspace".to_string()),
            workspace: None,
            calendars: Vec::new(),
        };
    };
    let resp = reqwest::Client::new()
        .get(format!("{}/api/external/calendars", conn.base_url))
        .bearer_auth(&conn.api_key)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await;
    let parsed: Value = match resp {
        Ok(r) if r.status().is_success() => r.json::<Value>().await.unwrap_or_else(|_| json!({})),
        Ok(r) => {
            return Catalogue {
                connected: true,
                error: Some(format!("CoreSwift calendars returned {}", r.status())),
                workspace: None,
                calendars: Vec::new(),
            }
        }
        Err(e) => {
            return Catalogue {
                connected: true,
                error: Some(format!("CoreSwift unreachable: {e}")),
                workspace: None,
                calendars: Vec::new(),
            }
        }
    };
    let workspace = parsed
        .get("workspace")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let raw = parsed
        .get("calendars")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut calendars: Vec<Cal> = Vec::new();
    for item in raw {
        let Some(id) = item.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(slug) = item.get("slug").and_then(|v| v.as_str()) else {
            continue;
        };
        if id.trim().is_empty() || slug.trim().is_empty() {
            continue;
        }
        calendars.push(Cal {
            id: id.trim().to_string(),
            name: item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("(unnamed calendar)")
                .to_string(),
            slug: slug.trim().to_string(),
            timezone: item
                .get("timezone")
                .and_then(|v| v.as_str())
                .unwrap_or("America/New_York")
                .to_string(),
            duration_min: item.get("duration_min").and_then(|v| v.as_i64()),
            external_calendar_connected: item
                .get("external_calendar_connected")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            booking_url: item
                .get("booking_url")
                .and_then(|v| v.as_str())
                .map(str::to_string),
        });
    }
    Catalogue {
        connected: true,
        error: None,
        workspace,
        calendars,
    }
}

fn catalogue_json(cat: &Catalogue) -> Value {
    json!({
        "connected": cat.connected,
        "error": cat.error,
        "workspace": cat.workspace,
        "calendars": cat.calendars.iter().map(|c| json!({
            "id": c.id,
            "name": c.name,
            "slug": c.slug,
            "timezone": c.timezone,
            "duration_min": c.duration_min,
            "external_calendar_connected": c.external_calendar_connected,
            "booking_url": c.booking_url,
        })).collect::<Vec<_>>(),
        // The upgrade path the card asks the settings screen to show (item 5): with no calendar
        // chosen a conversation is a link, with one it is real times.
        "upgrade_hint": "Connect CoreSwift and choose a calendar to offer real times instead of a link.",
    })
}

#[derive(Debug, Deserialize, Default)]
pub struct CalendarInput {
    #[serde(default)]
    pub calendar_id: Option<String>,
    /// `""` (or absent with `clear`) returns the scope to link-only mode.
    #[serde(default)]
    pub clear: Option<bool>,
}

/// The catalogue entry a request names, by id. `None` = not one of this workspace's calendars.
fn pick<'a>(cat: &'a Catalogue, id: &str) -> Option<&'a Cal> {
    cat.calendars.iter().find(|c| c.id == id.trim())
}

fn validate<'a>(cat: &'a Catalogue, input: &CalendarInput) -> Result<Option<&'a Cal>, AppError> {
    let clear = input.clear.unwrap_or(false)
        || input
            .calendar_id
            .as_deref()
            .map(|s| s.trim().is_empty())
            .unwrap_or(true);
    if clear {
        return Ok(None);
    }
    let id = input.calendar_id.as_deref().unwrap_or("").trim();
    if !cat.connected {
        return Err(AppError::BadRequest(
            cat.error
                .clone()
                .unwrap_or_else(|| "CoreSwift is not connected".to_string()),
        ));
    }
    if cat.error.is_some() || cat.calendars.is_empty() {
        return Err(AppError::BadRequest(format!(
            "CoreSwift's calendar list is unavailable ({}), so no calendar can be validated. Try again when it answers.",
            cat.error
                .clone()
                .unwrap_or_else(|| "no calendars published".to_string())
        )));
    }
    pick(cat, id).map(Some).ok_or_else(|| {
        AppError::BadRequest(
            "That calendar is not one of this workspace's CoreSwift calendars — pick one from the list."
                .to_string(),
        )
    })
}

/// `GET /api/v1/booking/calendars`
pub async fn list_calendars(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let cat = catalogue(&state.pool, claims.aid).await;
    Ok(Json(catalogue_json(&cat)))
}

/// `GET /api/v1/booking/workspace`
pub async fn get_workspace(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let stored: Option<Value> =
        sqlx::query_scalar("SELECT value FROM tenant_settings WHERE tenant_id = $1 AND key = $2")
            .bind(claims.aid)
            .bind(SETTING_KEY)
            .fetch_optional(&state.pool)
            .await?;
    let cat = catalogue(&state.pool, claims.aid).await;
    Ok(Json(json!({
        "calendar": stored.unwrap_or(Value::Null),
        "catalogue": catalogue_json(&cat),
    })))
}

/// `PUT /api/v1/booking/workspace` — set (or clear) the workspace default calendar.
pub async fn put_workspace(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(input): Json<CalendarInput>,
) -> Result<Json<Value>, AppError> {
    let cat = catalogue(&state.pool, claims.aid).await;
    let chosen = validate(&cat, &input)?;
    let value = store_workspace_default(&state.pool, claims.aid, &cat, chosen).await?;
    Ok(Json(
        json!({ "calendar": value, "catalogue": catalogue_json(&cat) }),
    ))
}

/// The ONE writer of the workspace default calendar — the console's PUT and the MCP write tool both
/// come through here, so a machine cannot store a value the picker would refuse, and the two doors
/// cannot drift apart. The stored value is COPIED FROM THE CATALOGUE (`chosen`), never from a
/// request body; `None` clears the row and puts the workspace back in link-only mode.
async fn store_workspace_default(
    pool: &PgPool,
    tenant: Uuid,
    cat: &Catalogue,
    chosen: Option<&Cal>,
) -> Result<Value, AppError> {
    let value = match chosen {
        Some(cal) => json!({
            "calendar_id": cal.id,
            "calendar_slug": cal.slug,
            "calendar_name": cal.name,
            "calendar_tz": cal.timezone,
            "workspace_slug": cat.workspace,
            "booking_url": cal.booking_url,
        }),
        None => Value::Null,
    };
    if value.is_null() {
        sqlx::query("DELETE FROM tenant_settings WHERE tenant_id = $1 AND key = $2")
            .bind(tenant)
            .bind(SETTING_KEY)
            .execute(pool)
            .await?;
    } else {
        sqlx::query(
            "INSERT INTO tenant_settings (tenant_id, key, value) VALUES ($1,$2,$3)
             ON CONFLICT (tenant_id, key) DO UPDATE SET value = EXCLUDED.value",
        )
        .bind(tenant)
        .bind(SETTING_KEY)
        .bind(&value)
        .execute(pool)
        .await?;
    }
    crate::activity::log(
        pool,
        tenant,
        None,
        "booking.calendar_set",
        "workspace",
        None,
        json!({ "scope": "workspace", "calendar": value }),
    )
    .await;
    Ok(value)
}

/// WHAT A MACHINE READS (the MCP door's read half, card t_fe4d0e10). One call answers the whole
/// booking-settings screen: the stored workspace default, every campaign that carries its own
/// calendar, and the live catalogue those values must be chosen from. The stored default is what
/// the bot acts on; the catalogue says whether a change can be validated right now (`connected`).
pub async fn mcp_get_settings(pool: &PgPool, tenant: Uuid) -> Result<Value, AppError> {
    let stored: Option<Value> =
        sqlx::query_scalar("SELECT value FROM tenant_settings WHERE tenant_id = $1 AND key = $2")
            .bind(tenant)
            .bind(SETTING_KEY)
            .fetch_optional(pool)
            .await?;
    let cat = catalogue(pool, tenant).await;
    type CampaignCalRow = (
        Uuid,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let campaigns: Vec<CampaignCalRow> = sqlx::query_as(
        "SELECT id, name, coreswift_calendar_slug, coreswift_calendar_name,
                coreswift_calendar_tz, coreswift_booking_url
           FROM campaigns
          WHERE tenant_id = $1 AND COALESCE(btrim(coreswift_calendar_slug), '') <> ''
          ORDER BY name ASC, id ASC",
    )
    .bind(tenant)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    Ok(json!({
        "workspace_default": stored.unwrap_or(Value::Null),
        "campaigns": campaigns.into_iter().map(|(id, name, slug, cal_name, tz, url)| json!({
            "campaign_id": id,
            "campaign_name": name,
            "calendar": json!({
                "slug": slug,
                "name": cal_name,
                "timezone": tz,
                "booking_url": url,
            }),
        })).collect::<Vec<_>>(),
        "catalogue": catalogue_json(&cat),
    }))
}

/// WHAT A MACHINE WRITES (card t_fe4d0e10): set — or clear — the workspace default calendar.
/// An empty/absent `calendar_id` clears it (link-only). Anything that is not one of the live
/// catalogue's calendars is REFUSED in the console's own words, because the writer above copies
/// from the catalogue and never from the argument.
pub async fn mcp_set_workspace_calendar(
    pool: &PgPool,
    tenant: Uuid,
    calendar_id: Option<&str>,
) -> Result<Value, AppError> {
    let cat = catalogue(pool, tenant).await;
    let input = CalendarInput {
        calendar_id: calendar_id.map(|s| s.trim().to_string()),
        clear: None,
    };
    let chosen = validate(&cat, &input)?;
    let value = store_workspace_default(pool, tenant, &cat, chosen).await?;
    Ok(json!({
        "workspace_default": value,
        "catalogue": catalogue_json(&cat),
    }))
}

/// The five calendar columns one campaign row carries.
type CampaignCal = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// `GET /api/v1/booking/campaigns/:id`
pub async fn get_campaign(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, AppError> {
    let row: Option<CampaignCal> = sqlx::query_as(
        "SELECT coreswift_calendar_id, coreswift_calendar_slug, coreswift_calendar_name,
                    coreswift_calendar_tz, coreswift_booking_url
               FROM campaigns WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(claims.aid)
    .fetch_optional(&state.pool)
    .await?;
    let Some((cal_id, slug, name, tz, url)) = row else {
        return Err(AppError::NotFound("Campaign not found".to_string()));
    };
    let cat = catalogue(&state.pool, claims.aid).await;
    Ok(Json(json!({
        "campaign_id": id,
        "calendar": slug.map(|slug| json!({
            "calendar_id": cal_id,
            "slug": slug,
            "name": name,
            "timezone": tz,
            "booking_url": url,
        })),
        "catalogue": catalogue_json(&cat),
    })))
}

/// `PUT /api/v1/booking/campaigns/:id` — set (or clear) this campaign's calendar.
pub async fn put_campaign(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(input): Json<CalendarInput>,
) -> Result<Json<Value>, AppError> {
    let exists: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM campaigns WHERE id = $1 AND tenant_id = $2")
            .bind(id)
            .bind(claims.aid)
            .fetch_optional(&state.pool)
            .await?;
    if exists.is_none() {
        return Err(AppError::NotFound("Campaign not found".to_string()));
    }
    let cat = catalogue(&state.pool, claims.aid).await;
    let chosen = validate(&cat, &input)?;
    match chosen {
        Some(cal) => {
            sqlx::query(
                "UPDATE campaigns
                    SET coreswift_calendar_id = $3, coreswift_calendar_slug = $4,
                        coreswift_calendar_name = $5, coreswift_calendar_tz = $6,
                        coreswift_booking_url = $7, updated_at = now()
                  WHERE id = $1 AND tenant_id = $2",
            )
            .bind(id)
            .bind(claims.aid)
            .bind(Uuid::parse_str(&cal.id).ok())
            .bind(&cal.slug)
            .bind(&cal.name)
            .bind(&cal.timezone)
            .bind(&cal.booking_url)
            .execute(&state.pool)
            .await?;
        }
        None => {
            sqlx::query(
                "UPDATE campaigns
                    SET coreswift_calendar_id = NULL, coreswift_calendar_slug = NULL,
                        coreswift_calendar_name = NULL, coreswift_calendar_tz = NULL,
                        coreswift_booking_url = NULL, updated_at = now()
                  WHERE id = $1 AND tenant_id = $2",
            )
            .bind(id)
            .bind(claims.aid)
            .execute(&state.pool)
            .await?;
        }
    }
    crate::activity::log(
        &state.pool,
        claims.aid,
        None,
        "booking.calendar_set",
        "campaign",
        Some(id),
        json!({ "scope": "campaign", "calendar": chosen.map(|c| json!({
            "id": c.id, "slug": c.slug, "name": c.name,
        })) }),
    )
    .await;
    get_campaign(Extension(claims), State(state), Path(id)).await
}

/// `GET /api/v1/booking/conversations` — the audit trail behind "Booked / Scheduled".
pub async fn list_conversations(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(conversations_page(&state.pool, claims.aid, 100).await))
}

/// The booked-conversation audit trail, read by BOTH doors (the console's
/// `GET /api/v1/booking/conversations` and the MCP tool) so a machine reads exactly what the screen
/// reads, phone masking included.
pub async fn conversations_page(pool: &PgPool, tenant: Uuid, limit: i64) -> Value {
    type Row = (
        Uuid,
        String,
        String,
        Option<String>,
        Option<chrono::NaiveDate>,
        Vec<chrono::DateTime<chrono::Utc>>,
        Vec<String>,
        Option<Uuid>,
        Option<Uuid>,
        Option<chrono::DateTime<chrono::Utc>>,
        Option<String>,
        chrono::DateTime<chrono::Utc>,
    );
    let limit = limit.clamp(1, 200);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, phone_normalized, state, calendar_slug, requested_date, offered_slots,
                offered_labels, coreswift_booking_id, coreswift_order_id, booked_start,
                last_error, updated_at
           FROM booking_conversations
          WHERE tenant_id = $1
          ORDER BY updated_at DESC
          LIMIT $2",
    )
    .bind(tenant)
    .bind(limit)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    json!({
        "count": rows.len(),
        "conversations": rows.into_iter().map(|r| json!({
            "id": r.0,
            "phone": mask_phone(&r.1),
            "state": r.2,
            "calendar_slug": r.3,
            "requested_date": r.4,
            "offered": r.6,
            "offered_slots": r.5,
            "coreswift_booking_id": r.7,
            "coreswift_order_id": r.8,
            "booked_start": r.9,
            "last_error": r.10,
            "updated_at": r.11,
        })).collect::<Vec<_>>(),
    })
}

/// The console never needs the full number to recognise a thread.
fn mask_phone(raw: &str) -> String {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 4 {
        return "***".to_string();
    }
    format!("***{}", &digits[digits.len() - 4..])
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/calendars", GET(list_calendars))
        .route("/workspace", GET(get_workspace).put(put_workspace))
        .route("/campaigns/:id", GET(get_campaign).put(put_campaign))
        .route("/conversations", GET(list_conversations))
}
