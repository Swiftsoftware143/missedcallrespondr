//! HTTP for the Agency plan. Mount with `.merge(respondr_voice_text::portal::routes::router(ps))`.
//!
//! - `/respondr/agency/{agency_id}/...`: the "Agency settings" tab. The host's login middleware
//!   puts [`AgencyMember`] (the signed-in person's email) in the request extensions; their role
//!   comes from the agency's team list (the agency's owner email is always an owner). The admin
//!   key also works. `GET .../status` answers even off the plan, so the screen can hide the tab;
//!   everything else answers 403 for agencies not on the Agency plan.
//! - `PUT /respondr/admin/agencies/{agency_id}/limits`: admin only, raises an agency's limits.
//! - `/portal...`: the client portal, on the agency's verified domain. Any other host gets a
//!   plain 404. Nothing here names the product.
//! - `GET /portal-tls/allowed?domain=`: for the TLS proxy's on-demand check.

use super::reports::{self, ClientDashboard};
use super::*;
use axum::extract::{Form, Path, Query, State};
use axum::http::{header, Extensions, HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono_tz::Tz;
use serde_json::{json, Value};

/// The signed-in agency person's email, from the host's login middleware.
#[derive(Debug, Clone)]
pub struct AgencyMember(pub String);

pub const COOKIE: &str = "portal_session";
const APP_JS: &str = include_str!("../../ui/portal-app.js");

pub fn router(ps: PortalServices) -> Router {
    Router::new()
        .route("/respondr/agency/:aid/status", get(status))
        .route(
            "/respondr/agency/:aid/settings",
            get(get_settings).put(put_settings),
        )
        .route("/respondr/agency/:aid/metrics", get(metrics))
        .route(
            "/respondr/agency/:aid/domains",
            get(domains).post(add_domain),
        )
        .route(
            "/respondr/agency/:aid/domains/:host/check",
            post(check_domain),
        )
        .route(
            "/respondr/agency/:aid/domains/:host",
            axum::routing::delete(remove_domain),
        )
        .route(
            "/respondr/agency/:aid/clients",
            get(clients).post(add_client),
        )
        .route(
            "/respondr/agency/:aid/clients/:tid",
            axum::routing::delete(remove_client),
        )
        .route(
            "/respondr/agency/:aid/clients/:tid/pause",
            put(pause_client),
        )
        .route("/respondr/agency/:aid/clients/:tid/cap", put(set_cap))
        .route(
            "/respondr/agency/:aid/clients/:tid/report",
            get(client_report),
        )
        .route("/respondr/agency/:aid/logins", get(logins).post(add_login))
        .route(
            "/respondr/agency/:aid/logins/:uid",
            put(update_login).delete(remove_login),
        )
        .route("/respondr/agency/:aid/team", get(team))
        .route(
            "/respondr/agency/:aid/team/:email",
            put(save_member).delete(remove_member),
        )
        .route("/respondr/agency/:aid/activity", get(activity))
        .route("/respondr/agency/:aid/credits", get(credits))
        .route("/respondr/admin/agencies/:aid/limits", put(set_limits))
        .route("/portal-tls/allowed", get(tls_allowed))
        .route("/portal", get(portal_home))
        .route("/portal/login", post(portal_login))
        .route("/portal/auth", get(portal_auth))
        .route("/portal/logout", post(portal_logout))
        .route("/portal/app.js", get(portal_js))
        .route("/portal/api/dashboard", get(portal_dashboard))
        .route("/portal/download.csv", get(portal_csv))
        .route("/portal/download.pdf", get(portal_pdf))
        .with_state(ps)
}

// ---- errors and auth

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
        let msg = match &e {
            Error::NotAllowed(m) | Error::Invalid(m) => m.clone(),
            other => other.to_string(),
        };
        ApiError(code, json!({"error": msg}))
    }
}
fn ok(v: impl Serialize) -> ApiResult {
    Ok(Json(v).into_response())
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
fn is_admin(ps: &PortalServices, h: &HeaderMap) -> bool {
    let given = h
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    ps.cs
        .svc
        .admin_key
        .as_ref()
        .map(|k| ct_eq(given.as_bytes(), k.as_bytes()))
        .unwrap_or(false)
}
async fn actor(
    ps: &PortalServices,
    h: &HeaderMap,
    ext: &Extensions,
    aid: &str,
) -> std::result::Result<Actor, ApiError> {
    if !ps.cs.svc.switches.is_on(Feature::AgencyPortal) {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            json!({"error": "not found"}),
        ));
    }
    if is_admin(ps, h) {
        return Ok(Actor::admin());
    }
    let Some(AgencyMember(email)) = ext.get::<AgencyMember>() else {
        return Err(ApiError(
            StatusCode::UNAUTHORIZED,
            json!({"error": "sign in first"}),
        ));
    };
    ps.actor(aid, email).await?.ok_or_else(|| {
        ApiError(
            StatusCode::FORBIDDEN,
            json!({"error": "you aren't on this agency's team"}),
        )
    })
}

#[derive(Deserialize, Default)]
struct RangeQ {
    days: Option<i64>,
    from: Option<String>,
    to: Option<String>,
}

impl RangeQ {
    /// Whole days in the client's time zone. `to` is inclusive.
    fn get(&self, tenant: &Tenant, now: DateTime<Utc>) -> Result<(DateTime<Utc>, DateTime<Utc>)> {
        let tz: Tz = tenant
            .timezone
            .parse()
            .unwrap_or(chrono_tz::America::New_York);
        let at = |d: NaiveDate| {
            tz.from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap())
                .earliest()
                .map(|x| x.with_timezone(&Utc))
                .ok_or_else(|| Error::Invalid("bad date".into()))
        };
        match (&self.from, &self.to) {
            (Some(f), Some(t)) => {
                let f = NaiveDate::parse_from_str(f, "%Y-%m-%d")
                    .map_err(|_| Error::Invalid("dates look like 2026-12-01".into()))?;
                let t = NaiveDate::parse_from_str(t, "%Y-%m-%d")
                    .map_err(|_| Error::Invalid("dates look like 2026-12-01".into()))?;
                Ok((at(f)?, at(t.succ_opt().unwrap_or(t))?))
            }
            _ => {
                let days = self.days.unwrap_or(30).clamp(1, reports::MAX_DAYS);
                let today = now.with_timezone(&tz).date_naive();
                Ok((
                    at(today - Duration::days(days - 1))?,
                    at(today.succ_opt().unwrap_or(today))?,
                ))
            }
        }
    }
}

// ---- Agency settings tab

async fn status(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(aid): Path<String>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    ok(ps.status(&aid, Some(&a)).await?)
}

async fn get_settings(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(aid): Path<String>,
) -> ApiResult {
    actor(&ps, &h, &ext, &aid).await?;
    ps.require_plan(&aid).await?;
    let s = ps.settings(&aid).await?;
    let warnings = color_warnings(&s);
    ok(json!({"settings": s, "warnings": warnings}))
}

async fn put_settings(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(aid): Path<String>,
    Json(mut s): Json<PortalSettings>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    s.agency_id = aid;
    let (s, warnings) = ps.save_settings(&a, s).await?;
    ok(json!({"settings": s, "warnings": warnings}))
}

async fn metrics(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(aid): Path<String>,
) -> ApiResult {
    actor(&ps, &h, &ext, &aid).await?;
    ok(METRICS
        .iter()
        .map(|(k, l)| json!({"key": k, "label": l}))
        .collect::<Vec<_>>())
}

async fn domains(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(aid): Path<String>,
) -> ApiResult {
    actor(&ps, &h, &ext, &aid).await?;
    ps.require_plan(&aid).await?;
    let list: Vec<Value> = ps
        .store
        .domains_for(&aid)
        .await?
        .into_iter()
        .map(|d| json!({"domain": d, "records": ps.records(&d)}))
        .collect();
    ok(list)
}

#[derive(Deserialize)]
struct HostBody {
    host: String,
}
async fn add_domain(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(aid): Path<String>,
    Json(b): Json<HostBody>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    let (d, records) = ps.add_domain(&a, &aid, &b.host).await?;
    ok(json!({"domain": d, "records": records}))
}
async fn check_domain(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((aid, host)): Path<(String, String)>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    let d = ps.check_domain(&a, &aid, &host).await?;
    let records = ps.records(&d);
    ok(json!({"domain": d, "records": records}))
}
async fn remove_domain(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((aid, host)): Path<(String, String)>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    ps.remove_domain(&a, &aid, &host).await?;
    ok(json!({"ok": true}))
}

async fn clients(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(aid): Path<String>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    ok(ps.clients(&a, &aid).await?)
}
#[derive(Deserialize)]
struct TenantBody {
    tenant_id: String,
}
async fn add_client(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(aid): Path<String>,
    Json(b): Json<TenantBody>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    let t = ps.add_client(&a, &aid, &b.tenant_id).await?;
    ok(json!({"tenant_id": t.id, "business_name": t.business_name}))
}
async fn remove_client(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((aid, tid)): Path<(String, String)>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    ps.remove_client(&a, &aid, &tid).await?;
    ok(json!({"ok": true}))
}
#[derive(Deserialize)]
struct PauseBody {
    paused: bool,
}
async fn pause_client(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((aid, tid)): Path<(String, String)>,
    Json(b): Json<PauseBody>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    ps.pause_client(&a, &aid, &tid, b.paused).await?;
    ok(json!({"ok": true, "paused": b.paused}))
}
#[derive(Deserialize)]
struct CapBody {
    monthly_credits: Option<u32>,
}
async fn set_cap(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((aid, tid)): Path<(String, String)>,
    Json(b): Json<CapBody>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    ps.set_cap(&a, &aid, &tid, b.monthly_credits).await?;
    ok(json!({"ok": true, "monthly_credits": b.monthly_credits}))
}

#[derive(Deserialize)]
struct ReportQ {
    format: Option<String>,
    #[serde(flatten)]
    range: RangeQ,
}
/// The agency downloads a client's report exactly as the client would get it.
async fn client_report(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((aid, tid)): Path<(String, String)>,
    Query(q): Query<ReportQ>,
) -> ApiResult {
    actor(&ps, &h, &ext, &aid).await?;
    ps.require_plan(&aid).await?;
    let t = ps.cs.svc.tenant(&tid).await?;
    if t.agency_id.as_deref() != Some(aid.as_str()) {
        return Err(Error::NotFound("client".into()).into());
    }
    let s = ps.settings(&aid).await?;
    let (from, to) = q.range.get(&t, ps.now())?;
    let d = reports::client_dashboard(&ps.cs, &s, &t, from, to).await?;
    Ok(download(&s, &t, &d, q.format.as_deref() == Some("csv")))
}

async fn logins(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(aid): Path<String>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    ok(ps.logins(&a, &aid).await?)
}
#[derive(Deserialize)]
struct LoginBody {
    tenant_id: String,
    email: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    monthly_report: bool,
}
async fn add_login(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(aid): Path<String>,
    Json(b): Json<LoginBody>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    ok(ps
        .add_user(&a, &aid, &b.tenant_id, &b.email, &b.name, b.monthly_report)
        .await?)
}
#[derive(Deserialize)]
struct LoginPatch {
    monthly_report: Option<bool>,
    disabled: Option<bool>,
}
async fn update_login(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((aid, uid)): Path<(String, String)>,
    Json(b): Json<LoginPatch>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    ok(ps
        .update_user(&a, &aid, &uid, b.monthly_report, b.disabled)
        .await?)
}
async fn remove_login(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((aid, uid)): Path<(String, String)>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    ps.remove_user(&a, &aid, &uid).await?;
    ok(json!({"ok": true}))
}

async fn team(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(aid): Path<String>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    let owner = ps
        .cs
        .svc
        .store
        .get_agency(&aid)
        .await?
        .map(|x| x.owner_email);
    ok(json!({"owner": owner, "members": ps.team(&a, &aid).await?}))
}
#[derive(Deserialize)]
struct MemberBody {
    #[serde(default)]
    name: String,
    role: Role,
}
async fn save_member(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((aid, email)): Path<(String, String)>,
    Json(b): Json<MemberBody>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    ok(ps.save_member(&a, &aid, &email, &b.name, b.role).await?)
}
async fn remove_member(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path((aid, email)): Path<(String, String)>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    ps.remove_member(&a, &aid, &email).await?;
    ok(json!({"ok": true}))
}

#[derive(Deserialize)]
struct LimitQ {
    limit: Option<usize>,
}
async fn activity(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(aid): Path<String>,
    Query(q): Query<LimitQ>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    ok(ps.activity(&a, &aid, q.limit.unwrap_or(100)).await?)
}
async fn credits(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    ext: Extensions,
    Path(aid): Path<String>,
) -> ApiResult {
    let a = actor(&ps, &h, &ext, &aid).await?;
    ok(ps.credits(&a, &aid).await?)
}

#[derive(Deserialize)]
struct LimitsBody {
    max_clients: u32,
    max_domains: u32,
    #[serde(default)]
    hide_powered_by: bool,
    reason: String,
}
async fn set_limits(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    Path(aid): Path<String>,
    Json(b): Json<LimitsBody>,
) -> ApiResult {
    if !is_admin(&ps, &h) {
        return Err(ApiError(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
        ));
    }
    ok(ps
        .set_override(
            &Actor::admin(),
            &aid,
            b.max_clients,
            b.max_domains,
            b.hide_powered_by,
            &b.reason,
        )
        .await?)
}

// ---- TLS check

#[derive(Deserialize)]
struct DomainQ {
    domain: String,
}
async fn tls_allowed(State(ps): State<PortalServices>, Query(q): Query<DomainQ>) -> StatusCode {
    match ps.agency_for_host(&q.domain).await {
        Ok(Some(_)) => StatusCode::OK,
        _ => StatusCode::NOT_FOUND,
    }
}

// ---- client portal

fn host_of(h: &HeaderMap) -> String {
    h.get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase()
}
fn cookie(h: &HeaderMap) -> Option<String> {
    h.get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|p| p.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE)
        .map(|(_, v)| v.to_string())
}
fn html(body: String) -> Response {
    let mut r = Html(body).into_response();
    let hs = r.headers_mut();
    hs.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'self'; img-src 'self' https: data:; style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"));
    hs.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    hs.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    hs.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}
fn not_found() -> Response {
    (StatusCode::NOT_FOUND, Html(page::not_found())).into_response()
}

/// The agency behind this request's Host, or a plain 404.
async fn agency(
    ps: &PortalServices,
    h: &HeaderMap,
) -> std::result::Result<(String, String, PortalSettings), Response> {
    let host = host_of(h);
    match ps.agency_for_host(&host).await {
        Ok(Some(aid)) => match ps.settings(&aid).await {
            Ok(s) => Ok((aid, host.split(':').next().unwrap_or("").to_string(), s)),
            Err(_) => Err(not_found()),
        },
        _ => Err(not_found()),
    }
}

async fn signed_in(ps: &PortalServices, aid: &str, h: &HeaderMap) -> Option<(PortalUser, Tenant)> {
    let c = cookie(h)?;
    ps.session_user(aid, &c).await.ok().flatten()
}

async fn portal_home(State(ps): State<PortalServices>, h: HeaderMap) -> Response {
    let (aid, _, s) = match agency(&ps, &h).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    match signed_in(&ps, &aid, &h).await {
        Some((u, t)) => html(page::dashboard(
            &s,
            &t.business_name,
            if u.name.is_empty() { &u.email } else { &u.name },
        )),
        None => html(page::login(&s, None)),
    }
}

#[derive(Deserialize)]
struct EmailForm {
    email: String,
}
async fn portal_login(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    Form(f): Form<EmailForm>,
) -> Response {
    let (aid, host, s) = match agency(&ps, &h).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    if let Err(e) = ps.request_link(&aid, &host, &f.email).await {
        tracing::warn!(error = %e, "sign-in link not sent");
    }
    html(page::link_sent(&s))
}

#[derive(Deserialize)]
struct TokenQ {
    t: String,
}
async fn portal_auth(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    Query(q): Query<TokenQ>,
) -> Response {
    let (aid, _, s) = match agency(&ps, &h).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    match ps.redeem_link(&aid, &q.t).await {
        Ok(Some((session, _))) => {
            let mut r = Redirect::to("/portal").into_response();
            let c = format!(
                "{COOKIE}={session}; Path=/portal; Max-Age={}; HttpOnly; Secure; SameSite=Lax",
                ps.cfg.session_days * 86_400
            );
            if let Ok(v) = HeaderValue::from_str(&c) {
                r.headers_mut().insert(header::SET_COOKIE, v);
            }
            r
        }
        _ => html(page::login(
            &s,
            Some("That sign-in link has expired or was already used. Ask for a new one below."),
        )),
    }
}

async fn portal_logout(State(ps): State<PortalServices>, h: HeaderMap) -> Response {
    if let Some(c) = cookie(&h) {
        let _ = ps.sign_out(&c).await;
    }
    let mut r = Redirect::to("/portal").into_response();
    r.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_static(
            "portal_session=; Path=/portal; Max-Age=0; HttpOnly; Secure; SameSite=Lax",
        ),
    );
    r
}

async fn portal_js(State(ps): State<PortalServices>, h: HeaderMap) -> Response {
    if agency(&ps, &h).await.is_err() {
        return not_found();
    }
    let mut r = APP_JS.into_response();
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/javascript; charset=utf-8"),
    );
    r
}

async fn client_data(
    ps: &PortalServices,
    h: &HeaderMap,
    q: &RangeQ,
) -> std::result::Result<(PortalSettings, Tenant, ClientDashboard), Response> {
    let (aid, _, s) = agency(ps, h).await?;
    let Some((_, t)) = signed_in(ps, &aid, h).await else {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "sign in again"})),
        )
            .into_response());
    };
    let (from, to) = q
        .get(&t, ps.now())
        .map_err(|e| ApiError::from(e).into_response())?;
    let d = reports::client_dashboard(&ps.cs, &s, &t, from, to)
        .await
        .map_err(|e| ApiError::from(e).into_response())?;
    Ok((s, t, d))
}

async fn portal_dashboard(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    Query(q): Query<RangeQ>,
) -> Response {
    match client_data(&ps, &h, &q).await {
        Ok((_, _, d)) => {
            let mut r = Json(d).into_response();
            r.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r
        }
        Err(r) => r,
    }
}

fn download(s: &PortalSettings, t: &Tenant, d: &ClientDashboard, csv: bool) -> Response {
    let stem = reports::file_stem(t, d);
    let (body, ty, ext) = if csv {
        (
            reports::to_csv(s, t, d).into_bytes(),
            "text/csv; charset=utf-8",
            "csv",
        )
    } else {
        (reports::to_pdf(s, t, d), "application/pdf", "pdf")
    };
    let mut r = body.into_response();
    let hs = r.headers_mut();
    hs.insert(header::CONTENT_TYPE, HeaderValue::from_static(ty));
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{stem}.{ext}\"")) {
        hs.insert(header::CONTENT_DISPOSITION, v);
    }
    hs.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

async fn portal_csv(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    Query(q): Query<RangeQ>,
) -> Response {
    match client_data(&ps, &h, &q).await {
        Ok((s, t, d)) => download(&s, &t, &d, true),
        Err(r) => r,
    }
}
async fn portal_pdf(
    State(ps): State<PortalServices>,
    h: HeaderMap,
    Query(q): Query<RangeQ>,
) -> Response {
    match client_data(&ps, &h, &q).await {
        Ok((s, t, d)) => download(&s, &t, &d, false),
        Err(r) => r,
    }
}
