//! HTTP API for the campaign screens. Mount with
//! `.merge(respondr_voice_text::campaigns::routes::router(cs))`.
//!
//! - `/respondr/admin/...`: SwiftSoftware admin menu. `Authorization: Bearer $RESPONDR_ADMIN_KEY`.
//! - `/respondr/app/tenants/{id}/...`: a client's own screens. The host's login middleware must
//!   put [`AppTenant`] (the signed-in client's id) in the request extensions; the route answers
//!   401 unless it matches `{id}` (or the admin key is sent). Without that middleware every app
//!   route is refused, so nothing is open by accident.
//! - `POST /respondr/telnyx/campaign-webhook`: optional, same signature check as the main
//!   webhook, and runs campaigns first. Most hosts call [`super::events`] from their own webhook.
//!
//! Every route answers 404 while its switch is off app-wide, and app routes also check the
//! client's own switch.

use super::flow::{has_errors, validate, Flow, Problem};
use super::*;
use crate::{Error, Feature};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, Extensions, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde_json::json;

/// Put this in the request extensions from the host's own login middleware.
#[derive(Debug, Clone)]
pub struct AppTenant(pub String);

pub fn router(cs: CampaignServices) -> Router {
    Router::new()
        // Admin menu
        .route(
            "/respondr/admin/campaign-templates",
            get(admin_templates).post(admin_save_template),
        )
        .route(
            "/respondr/admin/campaign-templates/:tid",
            delete(admin_delete_template),
        )
        .route(
            "/respondr/admin/campaign-templates/:tid/assign",
            put(admin_assign),
        )
        .route(
            "/respondr/admin/campaign-templates/:tid/assign/:tenant",
            delete(admin_unassign),
        )
        .route(
            "/respondr/admin/campaign-templates/:tid/plans",
            put(admin_set_plans),
        )
        .route(
            "/respondr/admin/template-drops",
            get(admin_drops).post(admin_save_drop),
        )
        .route(
            "/respondr/admin/template-drops/:id",
            delete(admin_delete_drop),
        )
        .route(
            "/respondr/admin/template-drops/:id/release",
            post(admin_release_drop),
        )
        .route(
            "/respondr/admin/campaign-templates/:tid/download",
            get(admin_download),
        )
        .route("/respondr/admin/analytics", get(admin_analytics))
        .route("/respondr/admin/tenants/:id/campaigns/booked", post(booked))
        // A client's screens (also usable with the admin key)
        .route("/respondr/app/tenants/:id/node-types", get(node_types))
        .route("/respondr/app/tenants/:id/library", get(library))
        .route(
            "/respondr/app/tenants/:id/library/:tid/download",
            get(download),
        )
        .route(
            "/respondr/app/tenants/:id/flows/validate",
            post(validate_flow),
        )
        .route(
            "/respondr/app/tenants/:id/campaigns",
            get(list_campaigns).post(from_template),
        )
        .route(
            "/respondr/app/tenants/:id/campaigns/:cid",
            get(get_campaign).put(save_campaign),
        )
        .route(
            "/respondr/app/tenants/:id/campaigns/:cid/status",
            put(set_status),
        )
        .route(
            "/respondr/app/tenants/:id/numbers/:number/plan",
            get(get_plan).put(save_plan),
        )
        .route(
            "/respondr/app/tenants/:id/numbers/:number/toggle",
            put(toggle).delete(untoggle),
        )
        .route(
            "/respondr/app/tenants/:id/split-tests",
            get(list_splits).post(new_split),
        )
        .route(
            "/respondr/app/tenants/:id/split-tests/:sid/stop",
            put(stop_split),
        )
        .route("/respondr/app/tenants/:id/analytics", get(tenant_analytics))
        .route("/respondr/telnyx/campaign-webhook", post(webhook))
        .with_state(cs)
}

struct ApiError(StatusCode, Value);
type ApiResult = std::result::Result<Response, ApiError>;

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}
impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        let code = match &e {
            Error::Blocked(_) => StatusCode::CONFLICT,
            Error::FeatureOff(_) | Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::Upstream(_) => StatusCode::BAD_GATEWAY,
            Error::Store(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Error::NotAllowed(_) => StatusCode::FORBIDDEN,
        };
        ApiError(code, json!({"error": e.to_string()}))
    }
}
fn bad(code: StatusCode, m: &str) -> ApiError {
    ApiError(code, json!({"error": m}))
}
fn ok(v: impl Serialize) -> ApiResult {
    Ok(Json(v).into_response())
}
fn problems(p: Vec<Problem>) -> ApiError {
    ApiError(
        StatusCode::UNPROCESSABLE_ENTITY,
        json!({"error": "the flow has problems", "problems": p}),
    )
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
fn is_admin(cs: &CampaignServices, h: &HeaderMap) -> bool {
    let given = h
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    cs.svc
        .admin_key
        .as_ref()
        .map(|k| ct_eq(given.as_bytes(), k.as_bytes()))
        .unwrap_or(false)
}
fn app_switch(cs: &CampaignServices, f: Feature) -> std::result::Result<(), ApiError> {
    if cs.svc.switches.is_on(f) {
        Ok(())
    } else {
        Err(bad(
            StatusCode::NOT_FOUND,
            &format!("feature {} is off", f.as_str()),
        ))
    }
}
fn admin(cs: &CampaignServices, h: &HeaderMap, f: Feature) -> std::result::Result<(), ApiError> {
    if !is_admin(cs, h) {
        return Err(bad(StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    app_switch(cs, f)
}
/// The signed-in client (or the admin) for `{id}`, with `f` on for that client.
async fn app(
    cs: &CampaignServices,
    h: &HeaderMap,
    ext: &Extensions,
    id: &str,
    f: Feature,
) -> std::result::Result<crate::types::Tenant, ApiError> {
    let allowed = is_admin(cs, h) || ext.get::<AppTenant>().map(|t| t.0 == id).unwrap_or(false);
    if !allowed {
        return Err(bad(StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    app_switch(cs, f)?;
    if !cs.on(f, id).await? {
        return Err(bad(
            StatusCode::NOT_FOUND,
            &format!("{} is off for this account", f.as_str()),
        ));
    }
    Ok(cs.svc.tenant(id).await?)
}

// ---- admin

async fn admin_templates(State(cs): State<CampaignServices>, h: HeaderMap) -> ApiResult {
    admin(&cs, &h, Feature::CampaignTemplates)?;
    let assigned = cs.store.assignments(None, None).await?;
    let out: Vec<Value> = library::all(&cs)
        .await?
        .into_iter()
        .map(|t| {
            let to: Vec<&String> = assigned
                .iter()
                .filter(|a| a.template_id == t.id)
                .map(|a| &a.tenant_id)
                .collect();
            json!({"template": t, "assigned_to": to})
        })
        .collect();
    ok(out)
}

async fn admin_save_template(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    Json(mut t): Json<Template>,
) -> ApiResult {
    admin(&cs, &h, Feature::CampaignTemplates)?;
    if t.id.trim().is_empty()
        || !t
            .id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(bad(
            StatusCode::BAD_REQUEST,
            "id must be lowercase letters, digits and dashes",
        ));
    }
    if let Some(f) = &t.flow {
        let p = validate(f);
        if has_errors(&p) {
            return Err(problems(p));
        }
    }
    t.built_in = false;
    t.category = if t.category == Category::Core && library::builtins().iter().all(|b| b.id != t.id)
    {
        Category::Custom
    } else {
        t.category
    };
    cs.store.save_template(&t).await?;
    ok(t)
}

async fn admin_delete_template(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    Path(tid): Path<String>,
) -> ApiResult {
    admin(&cs, &h, Feature::CampaignTemplates)?;
    if !cs
        .store
        .custom_templates()
        .await?
        .iter()
        .any(|t| t.id == tid)
    {
        return Err(bad(
            StatusCode::NOT_FOUND,
            "only custom templates or edited copies can be removed; built-ins stay",
        ));
    }
    cs.store.delete_template(&tid).await?;
    ok(json!({"removed": tid}))
}

#[derive(Deserialize)]
struct AssignBody {
    tenant_ids: Vec<String>,
}

async fn admin_assign(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    Path(tid): Path<String>,
    Json(b): Json<AssignBody>,
) -> ApiResult {
    admin(&cs, &h, Feature::CampaignTemplates)?;
    library::get(&cs, &tid)
        .await?
        .ok_or_else(|| bad(StatusCode::NOT_FOUND, "no such template"))?;
    for t in &b.tenant_ids {
        cs.svc.tenant(t).await?;
        cs.store
            .assign(&Assignment {
                template_id: tid.clone(),
                tenant_id: t.clone(),
                assigned_at: cs.svc.clock.now(),
            })
            .await?;
    }
    ok(json!({"template": tid, "assigned": b.tenant_ids}))
}

async fn admin_unassign(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    Path((tid, tenant)): Path<(String, String)>,
) -> ApiResult {
    admin(&cs, &h, Feature::CampaignTemplates)?;
    cs.store.unassign(&tid, &tenant).await?;
    ok(json!({"template": tid, "removed_from": tenant}))
}

#[derive(Deserialize)]
struct PlansBody {
    #[serde(default)]
    plan_slugs: Vec<String>,
    #[serde(default)]
    released_on: Option<NaiveDate>,
}

/// Assign a library template to payment plans (empty = every plan) and set/clear its release
/// date. The template itself stays the library copy; clients get their own copy when they use it.
async fn admin_set_plans(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    Path(tid): Path<String>,
    Json(b): Json<PlansBody>,
) -> ApiResult {
    admin(&cs, &h, Feature::CampaignTemplates)?;
    let mut t = library::get(&cs, &tid)
        .await?
        .ok_or_else(|| bad(StatusCode::NOT_FOUND, "no such template"))?;
    t.plan_slugs = drops::normalize_plans(&b.plan_slugs);
    t.released_on = b.released_on;
    t.built_in = false;
    if t.category == Category::Core && library::builtins().iter().all(|x| x.id != t.id) {
        t.category = Category::Custom;
    }
    cs.store.save_template(&t).await?;
    ok(json!({"template": t.id, "plan_slugs": t.plan_slugs, "released_on": t.released_on}))
}

async fn admin_drops(State(cs): State<CampaignServices>, h: HeaderMap) -> ApiResult {
    admin(&cs, &h, Feature::CampaignTemplates)?;
    let drops = cs.store.template_drops().await?;
    let dls = cs.store.deliveries(None).await?;
    let out: Vec<Value> = drops
        .iter()
        .map(|d| {
            let n = dls.iter().filter(|x| x.drop_id == d.id).count();
            json!({"drop": d, "delivered": n})
        })
        .collect();
    ok(out)
}

#[derive(Deserialize)]
struct DropBody {
    id: Option<String>,
    name: String,
    release_month: Option<String>,
    release_date: Option<NaiveDate>,
    #[serde(default)]
    plan_slugs: Vec<String>,
    #[serde(default)]
    template_ids: Vec<String>,
    #[serde(default)]
    note: String,
}

async fn admin_save_drop(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    Json(b): Json<DropBody>,
) -> ApiResult {
    admin(&cs, &h, Feature::CampaignTemplates)?;
    let now = cs.svc.clock.now();
    let name = b.name.trim().to_string();
    if name.is_empty() {
        return Err(bad(StatusCode::BAD_REQUEST, "name is required"));
    }
    let release_date = match (b.release_date, b.release_month.as_deref()) {
        (Some(d), _) => d,
        (None, Some(m)) => NaiveDate::parse_from_str(&format!("{}-01", m.trim()), "%Y-%m-%d")
            .map_err(|_| {
                bad(
                    StatusCode::BAD_REQUEST,
                    "release_month must be YYYY-MM (or give release_date YYYY-MM-DD)",
                )
            })?,
        (None, None) => {
            return Err(bad(
                StatusCode::BAD_REQUEST,
                "release_month or release_date is required",
            ))
        }
    };
    if b.template_ids.is_empty() {
        return Err(bad(StatusCode::BAD_REQUEST, "pick at least one template"));
    }
    let mut template_ids: Vec<String> = vec![];
    for t in &b.template_ids {
        if library::get(&cs, t).await?.is_none() {
            return Err(bad(
                StatusCode::BAD_REQUEST,
                &format!("no such template: {t}"),
            ));
        }
        if !template_ids.contains(t) {
            template_ids.push(t.clone());
        }
    }
    let existing = match &b.id {
        Some(id) => cs
            .store
            .template_drops()
            .await?
            .into_iter()
            .find(|d| &d.id == id),
        None => None,
    };
    let (id, created_at, status, released_at) = match existing {
        Some(d) => (d.id, d.created_at, d.status, d.released_at),
        None => (format!("drop-{}", new_id()), now, DropStatus::Queued, None),
    };
    let d = TemplateDrop {
        id,
        name,
        release_month: release_date.format("%Y-%m").to_string(),
        release_date,
        plan_slugs: drops::normalize_plans(&b.plan_slugs),
        template_ids,
        note: b.note.trim().to_string(),
        status,
        released_at,
        created_at,
        updated_at: now,
    };
    cs.store.save_template_drop(&d).await?;
    ok(json!({"drop": d}))
}

async fn admin_delete_drop(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    admin(&cs, &h, Feature::CampaignTemplates)?;
    cs.store.delete_template_drop(&id).await?;
    ok(json!({"removed": id}))
}

async fn admin_release_drop(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    admin(&cs, &h, Feature::CampaignTemplates)?;
    let (d, n) = drops::release_now(&cs, &id).await?;
    ok(json!({"drop": d, "delivered": n}))
}

#[derive(Deserialize)]
struct Fmt {
    format: Option<String>,
}

fn file(t: &Template, fmt: Option<&str>) -> ApiResult {
    let (body, ctype, ext) = match fmt.unwrap_or("docx") {
        "json" => (export::to_json(t).into_bytes(), "application/json", "json"),
        "txt" | "text" => (
            export::to_text(t).into_bytes(),
            "text/plain; charset=utf-8",
            "txt",
        ),
        "docx" => (
            export::to_docx(t),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "docx",
        ),
        _ => return Err(bad(StatusCode::BAD_REQUEST, "format is docx, txt or json")),
    };
    let name = format!("attachment; filename=\"{}.{ext}\"", t.id);
    Ok((
        [
            (header::CONTENT_TYPE, ctype.to_string()),
            (header::CONTENT_DISPOSITION, name),
        ],
        body,
    )
        .into_response())
}

async fn admin_download(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    Path(tid): Path<String>,
    Query(q): Query<Fmt>,
) -> ApiResult {
    admin(&cs, &h, Feature::CampaignTemplates)?;
    let t = library::get(&cs, &tid)
        .await?
        .ok_or_else(|| bad(StatusCode::NOT_FOUND, "no such template"))?;
    file(&t, q.format.as_deref())
}

#[derive(Deserialize)]
struct Range {
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
    days: Option<i64>,
}
impl Range {
    fn get(&self, now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
        let to = self.to.unwrap_or(now);
        let from = self
            .from
            .unwrap_or_else(|| to - chrono::Duration::days(self.days.unwrap_or(30).clamp(1, 366)));
        (from, to)
    }
}

/// Analytics is always on (no feature switch): only the sign-in check applies.
async fn admin_analytics(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    Query(r): Query<Range>,
) -> ApiResult {
    if !is_admin(&cs, &h) {
        return Err(bad(StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    let (from, to) = r.get(cs.svc.clock.now());
    ok(analytics::dashboard(&cs, None, from, to).await?)
}

#[derive(Deserialize)]
struct BookedBody {
    phone: String,
    booking_id: Option<String>,
}

async fn booked(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<BookedBody>,
) -> ApiResult {
    admin(&cs, &h, Feature::CampaignFlows)?;
    let phone = crate::phone::normalize(&b.phone)
        .ok_or_else(|| bad(StatusCode::BAD_REQUEST, "bad phone number"))?;
    events::record_booking(&cs, &id, &phone, b.booking_id.as_deref()).await?;
    ok(json!({"recorded": true}))
}

// ---- a client's screens

async fn node_types(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(id): Path<String>,
) -> ApiResult {
    let t = app(&cs, &h, &ext, &id, Feature::CampaignTemplates).await?;
    let mut out = vec![];
    for (ty, name, group, voice) in NODE_PALETTE {
        let need = palette_feature(ty);
        let on = match need {
            Some(f) => cs.on(f, &t.id).await?,
            None => true,
        };
        out.push(json!({"type": ty, "name": name, "group": group, "voice": voice, "available": on, "needs": need.map(|f| f.as_str())}));
    }
    ok(json!({"nodes": out, "placeholders": flow::PLACEHOLDERS}))
}

/// What the builder's left-hand palette lists: (type, name, group, needs a live call).
pub const NODE_PALETTE: &[(&str, &str, &str, bool)] = &[
    ("start", "Start", "Flow", false),
    ("play_recording", "Play recording", "Call", true),
    ("menu", "Menu (press a key)", "Call", true),
    ("capture_voicemail", "Take a voicemail", "Call", true),
    ("transfer", "Transfer to owner", "Call", true),
    ("receptionist", "Voice receptionist", "Call", true),
    ("hangup", "Hang up", "Call", true),
    ("send_sms", "Send text", "Text", false),
    ("wait_for_reply", "Wait for YES / NO", "Text", false),
    ("offer_times", "Offer open times", "Booking", false),
    ("send_booking_link", "Send booking link", "Booking", false),
    ("offer_callback", "Ask for a callback", "Team", false),
    ("notify_owner", "Alert the owner", "Team", false),
    ("owner_summary", "Add to daily summary", "Team", false),
    ("close_lead", "Close the lead", "Team", false),
    ("split_test", "Split test", "Routing", false),
    ("schedule", "Day and time", "Routing", false),
    ("wait", "Wait", "Routing", false),
    ("end", "End", "Flow", false),
];

fn palette_feature(ty: &str) -> Option<Feature> {
    match ty {
        "receptionist" => Some(Feature::VoiceReceptionist),
        "offer_times" | "send_booking_link" => Some(Feature::ThreadBooking),
        "split_test" => Some(Feature::SplitTesting),
        "schedule" => Some(Feature::CampaignSwitching),
        _ => None,
    }
}

#[derive(Deserialize)]
struct PlanQ {
    plan: Option<String>,
}

async fn library(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<PlanQ>,
) -> ApiResult {
    app(&cs, &h, &ext, &id, Feature::CampaignTemplates).await?;
    ok(library::for_tenant(&cs, &id, q.plan.as_deref()).await?)
}

async fn download(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((id, tid)): Path<(String, String)>,
    Query(q): Query<Fmt>,
) -> ApiResult {
    app(&cs, &h, &ext, &id, Feature::CampaignTemplates).await?;
    let item = library::for_tenant(&cs, &id, None)
        .await?
        .into_iter()
        .find(|i| i.template.id == tid)
        .ok_or_else(|| bad(StatusCode::NOT_FOUND, "no such template in this library"))?;
    file(&item.template, q.format.as_deref())
}

async fn validate_flow(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(id): Path<String>,
    Json(f): Json<Flow>,
) -> ApiResult {
    app(&cs, &h, &ext, &id, Feature::CampaignTemplates).await?;
    ok(json!({"problems": validate(&f)}))
}

async fn list_campaigns(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(id): Path<String>,
) -> ApiResult {
    app(&cs, &h, &ext, &id, Feature::CampaignTemplates).await?;
    ok(cs.store.campaigns_for(&id).await?)
}

#[derive(Deserialize)]
struct FromTemplate {
    template_id: String,
    name: Option<String>,
}

async fn from_template(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(id): Path<String>,
    Json(b): Json<FromTemplate>,
) -> ApiResult {
    app(&cs, &h, &ext, &id, Feature::CampaignTemplates).await?;
    let item = library::for_tenant(&cs, &id, None)
        .await?
        .into_iter()
        .find(|i| i.template.id == b.template_id);
    if item.is_none() && !is_admin(&cs, &h) {
        return Err(bad(
            StatusCode::NOT_FOUND,
            "that template isn't in this account's library",
        ));
    }
    ok(library::use_template(&cs, &id, &b.template_id, b.name.as_deref()).await?)
}

async fn owned(
    cs: &CampaignServices,
    tenant: &str,
    cid: &str,
) -> std::result::Result<Campaign, ApiError> {
    cs.store
        .get_campaign(cid)
        .await?
        .filter(|c| c.tenant_id == tenant)
        .ok_or_else(|| bad(StatusCode::NOT_FOUND, "no such campaign"))
}

async fn get_campaign(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((id, cid)): Path<(String, String)>,
) -> ApiResult {
    app(&cs, &h, &ext, &id, Feature::CampaignTemplates).await?;
    let c = owned(&cs, &id, &cid).await?;
    let p = validate(&c.flow);
    ok(json!({"campaign": c, "problems": p}))
}

#[derive(Deserialize)]
struct SaveCampaign {
    name: Option<String>,
    flow: Option<Flow>,
    vars: Option<HashMap<String, String>>,
}

async fn save_campaign(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((id, cid)): Path<(String, String)>,
    Json(b): Json<SaveCampaign>,
) -> ApiResult {
    app(&cs, &h, &ext, &id, Feature::CampaignTemplates).await?;
    let mut c = owned(&cs, &id, &cid).await?;
    if let Some(f) = b.flow {
        let p = validate(&f);
        if has_errors(&p) {
            return Err(problems(p));
        }
        if c.status == CampaignStatus::Live && f.trigger != c.flow.trigger {
            return Err(bad(
                StatusCode::CONFLICT,
                "pause the campaign before changing what starts it",
            ));
        }
        c.flow = f;
    }
    if let Some(n) = b.name {
        c.name = n.chars().take(80).collect();
    }
    if let Some(v) = b.vars {
        for (k, val) in &v {
            if !flow::PLACEHOLDERS.contains(&k.as_str()) || val.chars().count() > 200 {
                return Err(bad(
                    StatusCode::BAD_REQUEST,
                    &format!("{k} isn't a placeholder, or its value is over 200 characters"),
                ));
            }
        }
        c.vars = v;
    }
    c.updated_at = cs.svc.clock.now();
    cs.store.save_campaign(&c).await?;
    ok(json!({"campaign": c, "problems": validate(&c.flow)}))
}

#[derive(Deserialize)]
struct StatusBody {
    status: CampaignStatus,
}

async fn set_status(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((id, cid)): Path<(String, String)>,
    Json(b): Json<StatusBody>,
) -> ApiResult {
    app(&cs, &h, &ext, &id, Feature::CampaignTemplates).await?;
    let mut c = owned(&cs, &id, &cid).await?;
    if b.status == CampaignStatus::Live {
        let p = validate(&c.flow);
        if has_errors(&p) {
            return Err(problems(p));
        }
        if !cs.on(Feature::CampaignFlows, &id).await? {
            return Err(bad(
                StatusCode::CONFLICT,
                "campaign flows are off for this account",
            ));
        }
        for n in &c.flow.nodes {
            if let Some(f) = n.kind.needs_feature() {
                if !cs.on(f, &id).await? {
                    return Err(bad(
                        StatusCode::CONFLICT,
                        &format!(
                            "this flow uses {} and {} is off for this account",
                            n.kind.type_name().replace('_', " "),
                            f.as_str()
                        ),
                    ));
                }
            }
        }
    }
    c.status = b.status;
    c.updated_at = cs.svc.clock.now();
    cs.store.save_campaign(&c).await?;
    ok(c)
}

async fn get_plan(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((id, number)): Path<(String, String)>,
) -> ApiResult {
    let t = app(&cs, &h, &ext, &id, Feature::CampaignFlows).await?;
    let number = own_number(&t, &number)?;
    let plan = cs.store.get_plan(&id, &number).await?;
    let active = plan.as_ref().and_then(|p| {
        schedule::resolve(
            p,
            t.timezone.parse().unwrap_or(chrono_tz::America::New_York),
            cs.svc.clock.now(),
        )
    });
    ok(json!({"plan": plan, "active_now": active}))
}

fn own_number(t: &crate::types::Tenant, n: &str) -> std::result::Result<String, ApiError> {
    let n = crate::phone::normalize(n)
        .ok_or_else(|| bad(StatusCode::BAD_REQUEST, "bad phone number"))?;
    if t.sending_number.as_deref() != Some(n.as_str()) {
        return Err(bad(
            StatusCode::NOT_FOUND,
            "that number isn't on this account",
        ));
    }
    Ok(n)
}

#[derive(Deserialize)]
struct PlanBody {
    slots: Vec<ScheduleSlot>,
    default_target: Option<Target>,
}

async fn save_plan(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((id, number)): Path<(String, String)>,
    Json(b): Json<PlanBody>,
) -> ApiResult {
    let t = app(&cs, &h, &ext, &id, Feature::CampaignFlows).await?;
    let number = own_number(&t, &number)?;
    if !b.slots.is_empty() && !cs.on(Feature::CampaignSwitching, &id).await? {
        return Err(bad(
            StatusCode::CONFLICT,
            "switching by schedule is off for this account; set a default campaign only",
        ));
    }
    let old = cs.store.get_plan(&id, &number).await?;
    let plan = NumberPlan {
        tenant_id: id.clone(),
        number,
        slots: b.slots,
        default_target: b.default_target,
        manual: old.and_then(|o| o.manual),
        updated_at: cs.svc.clock.now(),
    };
    let p = schedule::check(&cs, &plan).await?;
    if has_errors(&p) {
        return Err(problems(p));
    }
    cs.store.save_plan(&plan).await?;
    ok(json!({"plan": plan, "problems": p}))
}

#[derive(Deserialize)]
struct ToggleBody {
    target: Target,
    /// Hours the toggle lasts; none = until switched back.
    hours: Option<i64>,
}

async fn toggle(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((id, number)): Path<(String, String)>,
    Json(b): Json<ToggleBody>,
) -> ApiResult {
    let t = app(&cs, &h, &ext, &id, Feature::CampaignSwitching).await?;
    let number = own_number(&t, &number)?;
    let now = cs.svc.clock.now();
    let mut plan = cs
        .store
        .get_plan(&id, &number)
        .await?
        .unwrap_or(NumberPlan {
            tenant_id: id.clone(),
            number,
            slots: vec![],
            default_target: None,
            manual: None,
            updated_at: now,
        });
    plan.manual = Some(ManualOverride {
        target: b.target,
        until: b
            .hours
            .map(|h| now + chrono::Duration::hours(h.clamp(1, 24 * 90))),
        set_at: now,
    });
    let p = schedule::check(&cs, &plan).await?;
    if has_errors(&p) {
        return Err(problems(p));
    }
    plan.updated_at = now;
    cs.store.save_plan(&plan).await?;
    ok(plan)
}

async fn untoggle(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((id, number)): Path<(String, String)>,
) -> ApiResult {
    let t = app(&cs, &h, &ext, &id, Feature::CampaignSwitching).await?;
    let number = own_number(&t, &number)?;
    let mut plan = cs
        .store
        .get_plan(&id, &number)
        .await?
        .ok_or_else(|| bad(StatusCode::NOT_FOUND, "no plan for this number"))?;
    plan.manual = None;
    plan.updated_at = cs.svc.clock.now();
    cs.store.save_plan(&plan).await?;
    ok(plan)
}

async fn list_splits(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(id): Path<String>,
) -> ApiResult {
    app(&cs, &h, &ext, &id, Feature::SplitTesting).await?;
    ok(cs.store.splits_for(&id).await?)
}

#[derive(Deserialize)]
struct NewSplit {
    name: String,
    arms: Vec<Arm>,
    goal: Goal,
    min_sample: Option<u32>,
}

async fn new_split(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(id): Path<String>,
    Json(b): Json<NewSplit>,
) -> ApiResult {
    app(&cs, &h, &ext, &id, Feature::SplitTesting).await?;
    if b.arms.len() < 2 || b.arms.iter().any(|a| a.weight == 0) {
        return Err(bad(
            StatusCode::BAD_REQUEST,
            "a split test needs two or more arms, each with a weight above 0",
        ));
    }
    let mut trigger = None;
    for a in &b.arms {
        let c = owned(&cs, &id, &a.campaign_id).await?;
        if *trigger.get_or_insert(c.flow.trigger) != c.flow.trigger {
            return Err(bad(StatusCode::BAD_REQUEST, "every campaign in a split test must start the same way (all calls, all missed calls or all texts)"));
        }
    }
    let s = SplitTest {
        id: new_id(),
        tenant_id: id,
        name: b.name,
        arms: b.arms,
        goal: b.goal,
        min_sample: b.min_sample.unwrap_or(50).clamp(10, 10_000),
        status: SplitStatus::Running,
        started_at: cs.svc.clock.now(),
        ended_at: None,
    };
    cs.store.save_split(&s).await?;
    ok(s)
}

async fn stop_split(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((id, sid)): Path<(String, String)>,
) -> ApiResult {
    app(&cs, &h, &ext, &id, Feature::SplitTesting).await?;
    let mut s = cs
        .store
        .get_split(&sid)
        .await?
        .filter(|s| s.tenant_id == id)
        .ok_or_else(|| bad(StatusCode::NOT_FOUND, "no such split test"))?;
    s.status = SplitStatus::Stopped;
    s.ended_at = Some(cs.svc.clock.now());
    cs.store.save_split(&s).await?;
    ok(s)
}

async fn tenant_analytics(
    State(cs): State<CampaignServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(id): Path<String>,
    Query(r): Query<Range>,
) -> ApiResult {
    let allowed = is_admin(&cs, &h) || ext.get::<AppTenant>().map(|t| t.0 == id).unwrap_or(false);
    if !allowed {
        return Err(bad(StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    let t = cs.svc.tenant(&id).await?;
    let (from, to) = r.get(cs.svc.clock.now());
    ok(analytics::dashboard(&cs, Some(&t), from, to).await?)
}

async fn webhook(State(cs): State<CampaignServices>, h: HeaderMap, body: Bytes) -> StatusCode {
    let Some(pk) = &cs.svc.telnyx_public_key else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    let sig = h
        .get("telnyx-signature-ed25519")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let ts = h
        .get("telnyx-timestamp")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !crate::telnyx::verify_webhook(pk, ts, &body, sig, cs.svc.clock.now().timestamp()) {
        return StatusCode::UNAUTHORIZED;
    }
    let Ok(v) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    let event = v["data"]["event_type"].as_str().unwrap_or("").to_string();
    let p = v["data"]["payload"].clone();
    tokio::spawn(async move {
        let r = if event == "message.received" {
            let to = p["to"][0]["phone_number"]
                .as_str()
                .unwrap_or("")
                .to_string();
            events::on_inbound_sms(
                &cs,
                &to,
                p["from"]["phone_number"].as_str().unwrap_or(""),
                p["text"].as_str().unwrap_or(""),
            )
            .await
            .map(|_| ())
        } else {
            events::on_call_event(&cs, &event, &p).await.map(|_| ())
        };
        if let Err(e) = r {
            tracing::warn!(error = %e, event = %event, "respondr campaign webhook failed");
        }
    });
    StatusCode::OK
}
