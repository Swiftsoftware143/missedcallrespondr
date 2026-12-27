//! Optional Axum routes. Mount with `.merge(respondr_voice_text::routes::router(svc))`.
//!
//! - `POST /respondr/telnyx/webhook`: only if you point a new Telnyx Call Control app or
//!   messaging profile here. Most hosts instead call [`crate::events`] from their own webhook.
//!   Refuses everything unless `TELNYX_PUBLIC_KEY` is set, and checks every signature.
//! - `/respondr/admin/...`: admin JSON routes, `Authorization: Bearer $RESPONDR_ADMIN_KEY`
//!   (24+ characters; unset means every admin call is refused). Each answers 404 while its
//!   feature is switched off app-wide. Put these behind the host's own admin login too.

use crate::config::Feature;
use crate::features::*;
use crate::gate::Sent;
use crate::services::Services;
use crate::types::*;
use crate::Error;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn router(svc: Services) -> Router {
    Router::new()
        .route("/respondr/telnyx/webhook", post(webhook))
        .route("/respondr/admin/tenants/:id/features", get(get_features))
        .route(
            "/respondr/admin/tenants/:id/features/:feature",
            put(set_feature),
        )
        .route("/respondr/admin/tenants/:id/kill-switch", put(kill))
        .route("/respondr/admin/tenants/:id/consent", post(add_consent))
        .route("/respondr/admin/tenants/:id/consent.csv", get(consent_csv))
        .route("/respondr/admin/tenants/:id/tendlc", put(tendlc_intake))
        .route(
            "/respondr/admin/tenants/:id/tendlc/status",
            put(tendlc_status),
        )
        .route("/respondr/admin/tenants/:id/brand", put(brand))
        .route("/respondr/admin/agencies", post(agency))
        .route("/respondr/admin/agencies/:id/clients", get(agency_clients))
        .route(
            "/respondr/admin/agencies/:id/clients/:tenant",
            put(agency_assign),
        )
        .route(
            "/respondr/admin/tenants/:id/hub-link",
            put(hub_link_put).delete(hub_link_delete),
        )
        .route("/respondr/admin/tenants/:id/callback", post(callback))
        .route("/respondr/admin/tenants/:id/voicemail-drop", post(vm_drop))
        .route("/respondr/admin/tenants/:id/leads", get(leads))
        .with_state(svc)
}

struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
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
        };
        ApiError(code, e.to_string())
    }
}

type ApiResult = Result<Response, ApiError>;

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn admin(svc: &Services, h: &HeaderMap, f: Option<Feature>) -> Result<(), ApiError> {
    let Some(key) = &svc.admin_key else {
        return Err(ApiError(
            StatusCode::UNAUTHORIZED,
            "admin key not configured".into(),
        ));
    };
    let given = h
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !ct_eq(given.as_bytes(), key.as_bytes()) {
        return Err(ApiError(StatusCode::UNAUTHORIZED, "unauthorized".into()));
    }
    if let Some(f) = f {
        if !svc.switches.is_on(f) {
            return Err(ApiError(
                StatusCode::NOT_FOUND,
                format!("feature {} is off", f.as_str()),
            ));
        }
    }
    Ok(())
}

fn ok(v: impl serde::Serialize) -> ApiResult {
    Ok(Json(v).into_response())
}

async fn webhook(State(svc): State<Services>, h: HeaderMap, body: Bytes) -> StatusCode {
    let Some(pk) = &svc.telnyx_public_key else {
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
    if !crate::telnyx::verify_webhook(pk, ts, &body, sig, svc.clock.now().timestamp()) {
        return StatusCode::UNAUTHORIZED;
    }
    let Ok(v) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    let event = v["data"]["event_type"].as_str().unwrap_or("").to_string();
    let p = v["data"]["payload"].clone();
    // Answer Telnyx quickly; do the work after.
    tokio::spawn(async move {
        let r = if event == "message.received" {
            let to = p["to"][0]["phone_number"]
                .as_str()
                .unwrap_or("")
                .to_string();
            crate::events::on_inbound_sms(
                &svc,
                &to,
                p["from"]["phone_number"].as_str().unwrap_or(""),
                p["text"].as_str().unwrap_or(""),
            )
            .await
            .map(|_| ())
        } else {
            crate::events::on_call_event(&svc, &event, &p)
                .await
                .map(|_| ())
        };
        if let Err(e) = r {
            tracing::warn!(error = %e, event = %event, "respondr webhook failed");
        }
    });
    StatusCode::OK
}

async fn get_features(
    State(svc): State<Services>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    admin(&svc, &h, None)?;
    let mut out = serde_json::Map::new();
    for f in Feature::ALL {
        out.insert(f.as_str().into(), json!({"app": svc.switches.is_on(f), "client": svc.store.tenant_feature(&id, f).await?}));
    }
    ok(out)
}

#[derive(Deserialize)]
struct OnOff {
    on: bool,
}

async fn set_feature(
    State(svc): State<Services>,
    h: HeaderMap,
    Path((id, feature)): Path<(String, String)>,
    Json(b): Json<OnOff>,
) -> ApiResult {
    admin(&svc, &h, None)?;
    let f = Feature::parse(&feature)
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "unknown feature".into()))?;
    svc.tenant(&id).await?;
    svc.store.set_tenant_feature(&id, f, b.on).await?;
    ok(json!({"feature": f.as_str(), "client": b.on, "app": svc.switches.is_on(f)}))
}

#[derive(Deserialize)]
struct KillBody {
    on: bool,
    reason: String,
    set_by: String,
}

async fn kill(
    State(svc): State<Services>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<KillBody>,
) -> ApiResult {
    admin(&svc, &h, Some(Feature::KillSwitch))?;
    ok(kill_switch::set(&svc, &id, b.on, &b.reason, &b.set_by).await?)
}

#[derive(Deserialize)]
struct ConsentBody {
    phone: String,
    channel: Channel,
    status: ConsentStatus,
    source: String,
    evidence: String,
}

async fn add_consent(
    State(svc): State<Services>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<ConsentBody>,
) -> ApiResult {
    admin(&svc, &h, Some(Feature::ConsentRecords))?;
    svc.tenant(&id).await?;
    let phone = crate::phone::normalize(&b.phone)
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "bad phone".into()))?;
    if b.status == ConsentStatus::Granted && b.evidence.trim().len() < 10 {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "evidence must hold the words they agreed to".into(),
        ));
    }
    if b.status == ConsentStatus::Revoked {
        svc.store
            .suppress(&id, &phone, b.channel, &b.source, svc.clock.now())
            .await?;
    }
    ok(consent::record(
        &svc,
        &id,
        &phone,
        b.channel,
        b.status,
        &b.source,
        &b.evidence,
    )
    .await?)
}

async fn consent_csv(
    State(svc): State<Services>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    admin(&svc, &h, Some(Feature::ConsentRecords))?;
    let csv = consent::export_csv(&svc, &id).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"consent-records.csv\"",
            ),
        ],
        csv,
    )
        .into_response())
}

async fn tendlc_intake(
    State(svc): State<Services>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<TendlcIntake>,
) -> ApiResult {
    admin(&svc, &h, Some(Feature::TendlcIntake))?;
    let (r, problems) = tendlc::save_intake(&svc, &id, b).await?;
    ok(json!({"status": r.status, "problems": problems}))
}

#[derive(Deserialize)]
struct StatusBody {
    status: TendlcStatus,
    campaign_id: Option<String>,
}

async fn tendlc_status(
    State(svc): State<Services>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<StatusBody>,
) -> ApiResult {
    admin(&svc, &h, None)?;
    if !(svc.switches.is_on(Feature::TendlcGate) || svc.switches.is_on(Feature::TendlcIntake)) {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "10DLC features are off".into(),
        ));
    }
    let r = tendlc::set_status(&svc, &id, b.status, b.campaign_id).await?;
    ok(json!({"status": r.status, "campaign_id": r.campaign_id}))
}

async fn brand(
    State(svc): State<Services>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<Brand>,
) -> ApiResult {
    admin(&svc, &h, Some(Feature::WhiteLabel))?;
    svc.tenant(&id).await?;
    ok(white_label::save_brand(&svc, Brand { owner_id: id, ..b }).await?)
}

#[derive(Deserialize)]
struct AgencyBody {
    name: String,
    owner_email: String,
    brand: Brand,
}

async fn agency(State(svc): State<Services>, h: HeaderMap, Json(b): Json<AgencyBody>) -> ApiResult {
    admin(&svc, &h, Some(Feature::WhiteLabel))?;
    ok(white_label::create_agency(&svc, &b.name, &b.owner_email, b.brand).await?)
}

async fn agency_clients(
    State(svc): State<Services>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    admin(&svc, &h, Some(Feature::WhiteLabel))?;
    let list: Vec<Value> = white_label::clients(&svc, &id)
        .await?
        .into_iter()
        .map(|t| json!({"id": t.id, "business_name": t.business_name}))
        .collect();
    ok(list)
}

async fn agency_assign(
    State(svc): State<Services>,
    h: HeaderMap,
    Path((id, tenant)): Path<(String, String)>,
) -> ApiResult {
    admin(&svc, &h, Some(Feature::WhiteLabel))?;
    let t = white_label::assign_client(&svc, &id, &tenant).await?;
    ok(json!({"id": t.id, "agency_id": t.agency_id}))
}

#[derive(Deserialize)]
struct HubBody {
    hub_base_url: String,
    deployment_key: String,
    shared_secret: String,
}

async fn hub_link_put(
    State(svc): State<Services>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<HubBody>,
) -> ApiResult {
    admin(&svc, &h, Some(Feature::HubLink))?;
    let l = hub_link::link(
        &svc,
        &id,
        &b.hub_base_url,
        &b.deployment_key,
        &b.shared_secret,
    )
    .await?;
    ok(
        json!({"tenant_id": l.tenant_id, "hub_base_url": l.hub_base_url, "deployment_key": l.deployment_key, "mode": l.mode}),
    )
}

async fn hub_link_delete(
    State(svc): State<Services>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    admin(&svc, &h, Some(Feature::HubLink))?;
    hub_link::unlink(&svc, &id).await?;
    ok(json!({"unlinked": true}))
}

#[derive(Deserialize)]
struct CallbackBody {
    phone: String,
    reason: String,
}

async fn callback(
    State(svc): State<Services>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<CallbackBody>,
) -> ApiResult {
    admin(&svc, &h, Some(Feature::OutboundCaller))?;
    let j = outbound_caller::schedule(&svc, &id, &b.phone, &b.reason).await?;
    ok(json!({"job_id": j.id, "run_at": j.run_at}))
}

#[derive(Deserialize)]
struct VmBody {
    phone: String,
    audio_url: String,
}

async fn vm_drop(
    State(svc): State<Services>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<VmBody>,
) -> ApiResult {
    admin(&svc, &h, Some(Feature::VoicemailDrop))?;
    let t = svc.tenant(&id).await?;
    match voicemail_drop::drop_voicemail(&svc, &t, &b.phone, &b.audio_url).await? {
        Sent::Sent(id) => ok(json!({"call_control_id": id})),
        Sent::Deferred { job_id, until } => ok(json!({"held_until": until, "job_id": job_id})),
    }
}

async fn leads(State(svc): State<Services>, h: HeaderMap, Path(id): Path<String>) -> ApiResult {
    admin(&svc, &h, Some(Feature::LeadFinder))?;
    ok(svc.store.leads_for_tenant(&id).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn call(
        app: Router,
        method: &str,
        uri: &str,
        key: Option<&str>,
        body: Value,
    ) -> (StatusCode, String) {
        let mut rb = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(k) = key {
            rb = rb.header("authorization", format!("Bearer {k}"));
        }
        let r = app
            .oneshot(rb.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let s = r.status();
        let b = r.into_body().collect().await.unwrap().to_bytes();
        (s, String::from_utf8_lossy(&b).to_string())
    }

    const KEY: &str = "test-admin-key-0123456789abcdef";

    #[tokio::test]
    async fn admin_needs_the_key() {
        let k = kit().await;
        let (s, _) = call(
            router(k.svc.clone()),
            "GET",
            "/respondr/admin/tenants/t1/features",
            None,
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (s, _) = call(
            router(k.svc.clone()),
            "GET",
            "/respondr/admin/tenants/t1/features",
            Some("wrong-key-wrong-key-wrong-key"),
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (s, b) = call(
            router(k.svc.clone()),
            "GET",
            "/respondr/admin/tenants/t1/features",
            Some(KEY),
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert!(b.contains("voice_receptionist"));
    }

    #[tokio::test]
    async fn kill_switch_and_consent_export() {
        let k = kit().await;
        let (s, _) = call(
            router(k.svc.clone()),
            "PUT",
            "/respondr/admin/tenants/t1/kill-switch",
            Some(KEY),
            json!({"on": true, "reason": "test", "set_by": "david"}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert!(kill_switch::is_on(&k.svc, "t1").await.unwrap());
        let (s, _) = call(router(k.svc.clone()), "POST", "/respondr/admin/tenants/t1/consent", Some(KEY), json!({"phone": "813-555-0123", "channel": "sms", "status": "granted", "source": "web form", "evidence": "I agree to texts from Acme Plumbing"})).await;
        assert_eq!(s, StatusCode::OK);
        let (s, b) = call(
            router(k.svc.clone()),
            "GET",
            "/respondr/admin/tenants/t1/consent.csv",
            Some(KEY),
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert!(b.contains("+18135550123"));
    }

    #[tokio::test]
    async fn routes_hidden_when_switched_off() {
        let k = kit_with(crate::Switches::none()).await;
        let (s, _) = call(
            router(k.svc.clone()),
            "PUT",
            "/respondr/admin/tenants/t1/kill-switch",
            Some(KEY),
            json!({"on": true, "reason": "x", "set_by": "y"}),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn webhook_refused_without_key_or_signature() {
        let k = kit().await;
        let (s, _) = call(
            router(k.svc.clone()),
            "POST",
            "/respondr/telnyx/webhook",
            None,
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
        let mut svc = k.svc.clone();
        svc.telnyx_public_key = Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into());
        let (s, _) = call(
            router(svc),
            "POST",
            "/respondr/telnyx/webhook",
            None,
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
}
