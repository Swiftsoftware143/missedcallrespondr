//! Agency plan tests, offline (mock DNS and mail, 555-01xx numbers only).

use super::*;
use crate::campaigns::usage::NoMeter;
use crate::campaigns::{kinds, Event};
use crate::services::Services;
use crate::testkit::*;
use crate::types::Agency;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use std::collections::HashMap;
use std::sync::Mutex;
use tower::ServiceExt;

#[derive(Default)]
struct Dns {
    txt: Mutex<HashMap<String, Vec<String>>>,
    cname: Mutex<HashMap<String, String>>,
}
#[async_trait]
impl DnsLookup for Dns {
    async fn txt(&self, n: &str) -> Result<Vec<String>> {
        Ok(self.txt.lock().unwrap().get(n).cloned().unwrap_or_default())
    }
    async fn cname(&self, n: &str) -> Result<Option<String>> {
        Ok(self.cname.lock().unwrap().get(n).cloned())
    }
}

#[derive(Default)]
struct Mail(Mutex<Vec<PortalEmail>>);
#[async_trait]
impl PortalMailer for Mail {
    async fn send(&self, e: PortalEmail) -> Result<()> {
        self.0.lock().unwrap().push(e);
        Ok(())
    }
}

struct Billing(Mutex<Option<AgencyPlan>>);
#[async_trait]
impl AgencyBilling for Billing {
    async fn plan(&self, _: &str) -> Result<Option<AgencyPlan>> {
        Ok(self.0.lock().unwrap().clone())
    }
    async fn balance(&self, _: &str) -> Result<Option<CreditBalance>> {
        Ok(Some(CreditBalance {
            balance: 1200,
            included_monthly: 2500,
            used_this_month: 300,
            packs: vec![CreditPack {
                name: "Small".into(),
                credits: 500,
                price_label: "$10".into(),
            }],
            buy_url: Some("https://billing.example.com/packs".into()),
        }))
    }
}

struct P {
    k: Kit,
    ps: PortalServices,
    dns: Arc<Dns>,
    mail: Arc<Mail>,
    billing: Arc<Billing>,
    aid: String,
    owner: Actor,
}

const OWNER_EMAIL: &str = "owner@bayagency.example.com";
const HOST: &str = "reports.bayagency.example.com";

/// Creates an agency and its portal brand straight through the store (the white_label feature
/// module was removed on David's 3:05 PM call; the portal keeps only the agency/brand data row).
async fn create_agency(
    svc: &Services,
    name: &str,
    owner_email: &str,
    brand: Brand,
) -> Result<Agency> {
    let a = Agency {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.into(),
        owner_email: owner_email.into(),
    };
    svc.store.save_agency(&a).await?;
    svc.store
        .save_brand(&Brand {
            owner_id: a.id.clone(),
            ..brand
        })
        .await?;
    Ok(a)
}

async fn setup() -> P {
    let k = kit().await;
    let cstore: Arc<dyn crate::campaigns::store::CampaignStore> =
        Arc::new(crate::campaigns::store::MemoryCampaignStore::new());
    let cs = CampaignServices::new(k.svc.clone(), cstore, Arc::new(NoMeter));
    let pstore: Arc<dyn store::PortalStore> = match std::env::var("RESPONDR_TEST_STORE").as_deref()
    {
        #[cfg(feature = "sqlite-store")]
        Ok("sqlite") => {
            let s = crate::store::sqlite::SqliteStore::memory().await.unwrap();
            Arc::new(store::sqlite::SqlitePortalStore::new(s.pool))
        }
        _ => Arc::new(store::MemoryPortalStore::new()),
    };
    let dns = Arc::new(Dns::default());
    let mail = Arc::new(Mail::default());
    let billing = Arc::new(Billing(Mutex::new(Some(agency_tiers()[0].clone()))));
    let a = create_agency(
        &k.svc,
        "Bay Growth Co",
        OWNER_EMAIL,
        Brand {
            display_name: "Bay Growth Co".into(),
            hide_product_name: true,
            ..Brand::default()
        },
    )
    .await
    .unwrap();
    let ps = PortalServices {
        cs,
        store: pstore,
        billing: billing.clone(),
        dns: dns.clone(),
        mailer: mail.clone(),
        cfg: PortalConfig {
            cname_target: "dash.neutralhost.example.net".into(),
            reserved: vec!["missedcallrespondr.com".into()],
            ..PortalConfig::default()
        },
    };
    let owner = ps.actor(&a.id, OWNER_EMAIL).await.unwrap().unwrap();
    P {
        k,
        ps,
        dns,
        mail,
        billing,
        aid: a.id,
        owner,
    }
}

impl P {
    async fn verified_domain(&self) {
        let (d, _) = self
            .ps
            .add_domain(&self.owner, &self.aid, HOST)
            .await
            .unwrap();
        self.dns
            .txt
            .lock()
            .unwrap()
            .insert(verify_name(HOST), vec![d.token.clone()]);
        self.dns
            .cname
            .lock()
            .unwrap()
            .insert(HOST.into(), "dash.neutralhost.example.net".into());
        let d = self
            .ps
            .check_domain(&self.owner, &self.aid, HOST)
            .await
            .unwrap();
        assert_eq!(d.status, DomainStatus::Verified);
        assert!(d.points_here);
    }
    async fn client_with_login(&self) -> PortalUser {
        self.ps
            .add_client(&self.owner, &self.aid, "t1")
            .await
            .unwrap();
        self.ps
            .add_user(
                &self.owner,
                &self.aid,
                "t1",
                "Jane@AcmePlumbing.example.com",
                "Jane",
                true,
            )
            .await
            .unwrap()
    }
    async fn event(&self, kind: &str, credits: u32, ago: Duration) {
        let e = Event {
            id: uuid::Uuid::new_v4().to_string(),
            tenant_id: "t1".into(),
            campaign_id: None,
            run_id: None,
            phone: CALLER.into(),
            kind: kind.into(),
            detail: None,
            split_test_id: None,
            arm: None,
            schedule_slot: None,
            credits,
            units: 1,
            at: self.ps.now() - ago,
        };
        self.ps.cs.store.add_event(&e).await.unwrap();
    }
    fn last_mail(&self) -> PortalEmail {
        self.mail.0.lock().unwrap().last().cloned().unwrap()
    }
    fn link_from_mail(&self) -> String {
        let m = self.last_mail();
        let i = m.text.find("/portal/auth?t=").unwrap();
        m.text[i + 15..]
            .split_whitespace()
            .next()
            .unwrap()
            .to_string()
    }
}

/// Semi white label (David, Dec 27): the product name may appear only in the "Powered by" line.
fn no_product_name(s: &str) {
    let l = s.replace(POWERED_BY, "").to_lowercase();
    assert!(
        !l.contains("respondr")
            && !l.contains("missedcall")
            && !l.contains("missed call responder"),
        "product name outside the powered-by line: {s}"
    );
}

#[tokio::test]
async fn off_the_plan_nothing_opens() {
    let p = setup().await;
    *p.billing.0.lock().unwrap() = None;
    let st = p.ps.status(&p.aid, Some(&p.owner)).await.unwrap();
    assert!(!st.on_agency_plan && !st.can_add_domain && !st.can_add_client);
    let e = p.ps.add_domain(&p.owner, &p.aid, HOST).await.unwrap_err();
    assert!(matches!(e, Error::NotAllowed(m) if m.contains("Agency plan")));
    assert!(p
        .ps
        .save_settings(&p.owner, p.ps.settings(&p.aid).await.unwrap())
        .await
        .is_err());
}

#[tokio::test]
async fn domain_verifies_by_txt_and_serves_only_then() {
    let p = setup().await;
    let (d, recs) =
        p.ps.add_domain(&p.owner, &p.aid, "https://Reports.BayAgency.example.com/")
            .await
            .unwrap();
    assert_eq!(d.host, HOST);
    assert_eq!(recs[0].name, format!("_portal-verify.{HOST}"));
    assert_eq!(recs[1].value, "dash.neutralhost.example.net");
    for r in &recs {
        no_product_name(&format!("{} {} {}", r.name, r.value, r.why));
    }
    assert_eq!(
        p.ps.agency_for_host(HOST).await.unwrap(),
        None,
        "pending domains serve nothing"
    );
    let d = p.ps.check_domain(&p.owner, &p.aid, HOST).await.unwrap();
    assert_eq!(d.status, DomainStatus::Pending);
    assert!(d.last_error.unwrap().contains("isn't there yet"));
    p.verified_domain().await;
    assert_eq!(
        p.ps.agency_for_host(&format!("{HOST}:443"))
            .await
            .unwrap()
            .as_deref(),
        Some(p.aid.as_str())
    );
    // Plan lapses: the domain stops serving (and HTTPS stops being issued).
    *p.billing.0.lock().unwrap() = None;
    assert_eq!(p.ps.agency_for_host(HOST).await.unwrap(), None);
}

#[tokio::test]
async fn domain_rules() {
    let p = setup().await;
    for bad in [
        "localhost",
        "10.0.0.1",
        "bay agency.com",
        "-x.com",
        "app.missedcallrespondr.com",
        "dash.neutralhost.example.net",
    ] {
        assert!(
            p.ps.add_domain(&p.owner, &p.aid, bad).await.is_err(),
            "{bad}"
        );
    }
    p.ps.add_domain(&p.owner, &p.aid, HOST).await.unwrap();
    // Agency 1 has one domain.
    let e =
        p.ps.add_domain(&p.owner, &p.aid, "dash.bayagency.example.com")
            .await
            .unwrap_err();
    assert!(matches!(e, Error::NotAllowed(m) if m.contains("Upgrade")));
    // Another agency can't take it.
    let b = create_agency(&p.k.svc, "Other", "o@other.example.com", Brand::default())
        .await
        .unwrap();
    let other =
        p.ps.actor(&b.id, "o@other.example.com")
            .await
            .unwrap()
            .unwrap();
    assert!(p.ps.add_domain(&other, &b.id, HOST).await.is_err());
}

#[tokio::test]
async fn client_limit_and_admin_override_are_logged() {
    let p = setup().await;
    let mut t = p.k.tenant.clone();
    for i in 0..25 {
        t.id = format!("c{i}");
        t.business_name = format!("Client {i}");
        t.sending_number = Some(format!("+1813555{:04}", 160 + i));
        p.k.store.save_tenant(&t).await.unwrap();
        p.ps.add_client(&p.owner, &p.aid, &t.id).await.unwrap();
    }
    let e = p.ps.add_client(&p.owner, &p.aid, "t1").await.unwrap_err();
    assert!(
        matches!(&e, Error::NotAllowed(m) if m.contains("25 clients") && m.contains("Upgrade")),
        "{e}"
    );
    assert!(
        p.ps.set_override(&p.owner, &p.aid, 500, 5, false, "comped")
            .await
            .is_err(),
        "agencies can't raise their own limits"
    );
    p.ps.set_override(
        &Actor::admin(),
        &p.aid,
        500,
        5,
        false,
        "SwiftImpact, our own agency",
    )
    .await
    .unwrap();
    p.ps.add_client(&p.owner, &p.aid, "t1").await.unwrap();
    let st = p.ps.status(&p.aid, None).await.unwrap();
    assert!(st.limits.as_ref().unwrap().overridden && st.limits.unwrap().max_clients == 500);
    let log = p.ps.activity(&p.owner, &p.aid, 100).await.unwrap();
    assert!(log.iter().any(|a| a.action == "limits_override"
        && a.detail.contains("SwiftImpact")
        && a.actor == "platform admin"));
    assert_eq!(
        log.iter().filter(|a| a.action == "client_added").count(),
        26
    );
}

#[tokio::test]
async fn team_roles() {
    let p = setup().await;
    p.ps.save_member(
        &p.owner,
        &p.aid,
        "Sam@BayAgency.example.com",
        "Sam",
        Role::Manager,
    )
    .await
    .unwrap();
    p.ps.save_member(
        &p.owner,
        &p.aid,
        "viewer@bayagency.example.com",
        "Vi",
        Role::ReadOnly,
    )
    .await
    .unwrap();
    let mgr =
        p.ps.actor(&p.aid, "sam@bayagency.example.com")
            .await
            .unwrap()
            .unwrap();
    let ro =
        p.ps.actor(&p.aid, "viewer@bayagency.example.com")
            .await
            .unwrap()
            .unwrap();
    assert_eq!(mgr.role, Role::Manager);
    assert!(p
        .ps
        .actor(&p.aid, "stranger@example.com")
        .await
        .unwrap()
        .is_none());
    // Managers change settings and clients; only owners manage the team.
    p.ps.add_client(&mgr, &p.aid, "t1").await.unwrap();
    assert!(matches!(
        p.ps.save_member(&mgr, &p.aid, "x@bayagency.example.com", "X", Role::Owner)
            .await,
        Err(Error::NotAllowed(_))
    ));
    // Read-only sees, never changes.
    assert_eq!(p.ps.clients(&ro, &p.aid).await.unwrap().len(), 1);
    assert!(matches!(
        p.ps.save_settings(&ro, p.ps.settings(&p.aid).await.unwrap())
            .await,
        Err(Error::NotAllowed(_))
    ));
    assert!(matches!(
        p.ps.pause_client(&ro, &p.aid, "t1", true).await,
        Err(Error::NotAllowed(_))
    ));
}

#[tokio::test]
async fn branding_checks_and_contrast_warnings() {
    let p = setup().await;
    let mut s = p.ps.settings(&p.aid).await.unwrap();
    assert_eq!(s.display_name, "Bay Growth Co");
    s.primary_color = "#ffe066".into(); // white text on yellow is hard to read
    s.logo_url = Some("https://cdn.example.com/bay.png".into());
    s.favicon_url = Some("https://cdn.example.com/bay.ico".into());
    let (_, w) = p.ps.save_settings(&p.owner, s.clone()).await.unwrap();
    assert!(w.iter().any(|x| x.contains("hard to read")));
    s.primary_color = "blue".into();
    assert!(p.ps.save_settings(&p.owner, s.clone()).await.is_err());
    s.primary_color = "#1f4fd1".into();
    s.logo_url = Some("javascript:alert(1)".into());
    assert!(p.ps.save_settings(&p.owner, s.clone()).await.is_err());
    s.logo_url = Some("https://x.example.com/a.png\" onerror=\"x".into());
    assert!(p.ps.save_settings(&p.owner, s).await.is_err());
    assert!(contrast("#ffffff", "#000000") > 20.0);
}

#[tokio::test]
async fn invite_sign_in_and_sessions() {
    let p = setup().await;
    p.verified_domain().await;
    let u = p.client_with_login().await;
    assert_eq!(u.email, "jane@acmeplumbing.example.com");
    let invite = p.last_mail();
    assert!(invite.text.contains(&format!("https://{HOST}/portal")));
    assert_eq!(invite.from_name, "Bay Growth Co");
    no_product_name(&format!(
        "{} {} {}",
        invite.subject, invite.text, invite.from_name
    ));
    // Unknown emails get the same answer and no mail.
    let n = p.mail.0.lock().unwrap().len();
    p.ps.request_link(&p.aid, HOST, "nobody@example.com")
        .await
        .unwrap();
    assert_eq!(p.mail.0.lock().unwrap().len(), n);
    p.ps.request_link(&p.aid, HOST, "JANE@acmeplumbing.example.com")
        .await
        .unwrap();
    let m = p.last_mail();
    no_product_name(&format!("{} {}", m.subject, m.text));
    let raw = p.link_from_mail();
    let (session, _) = p.ps.redeem_link(&p.aid, &raw).await.unwrap().unwrap();
    assert!(
        p.ps.redeem_link(&p.aid, &raw).await.unwrap().is_none(),
        "links work once"
    );
    let (su, st) = p.ps.session_user(&p.aid, &session).await.unwrap().unwrap();
    assert_eq!((su.id.as_str(), st.id.as_str()), (u.id.as_str(), "t1"));
    // Removing the client ends its sessions.
    p.ps.remove_client(&p.owner, &p.aid, "t1").await.unwrap();
    assert!(p.ps.session_user(&p.aid, &session).await.unwrap().is_none());
}

#[tokio::test]
async fn expired_links_and_rate_limit() {
    let p = setup().await;
    p.verified_domain().await;
    p.client_with_login().await;
    p.ps.request_link(&p.aid, HOST, "jane@acmeplumbing.example.com")
        .await
        .unwrap();
    let raw = p.link_from_mail();
    p.k.clock.advance(Duration::minutes(16));
    assert!(p.ps.redeem_link(&p.aid, &raw).await.unwrap().is_none());
    let before = p.mail.0.lock().unwrap().len();
    for _ in 0..8 {
        p.ps.request_link(&p.aid, HOST, "jane@acmeplumbing.example.com")
            .await
            .unwrap();
    }
    assert_eq!(
        p.mail.0.lock().unwrap().len() - before,
        5,
        "5 links an hour at most"
    );
}

#[tokio::test]
async fn client_sees_only_chosen_metrics_and_downloads() {
    let p = setup().await;
    p.verified_domain().await;
    p.client_with_login().await;
    p.event(kinds::MISSED_CALL, 0, Duration::days(2)).await;
    p.event(kinds::SMS_SENT, 1, Duration::days(2)).await;
    p.event(kinds::BOOKED, 0, Duration::days(1)).await;
    let mut s = p.ps.settings(&p.aid).await.unwrap();
    s.visible_metrics = vec!["missed_calls".into(), "booked".into(), "by_day".into()];
    p.ps.save_settings(&p.owner, s).await.unwrap();
    let s = p.ps.settings(&p.aid).await.unwrap();
    let now = p.ps.now();
    let d = reports::client_dashboard(&p.ps.cs, &s, &p.k.tenant, now - Duration::days(7), now)
        .await
        .unwrap();
    let keys: Vec<&str> = d.metrics.iter().map(|m| m.key.as_str()).collect();
    assert_eq!(keys, vec!["missed_calls", "booked"]);
    assert_eq!(d.metrics[0].value, 1);
    assert!(d.campaigns.is_empty() && d.missed_by_hour.is_empty());
    let json = serde_json::to_string(&d).unwrap();
    assert!(!json.contains("credits"), "clients never see credits");
    let csv = reports::to_csv(&s, &p.k.tenant, &d);
    assert!(
        csv.contains("\"Missed calls\",\"1\"") && !csv.contains("\"Texts sent\",\"1\""),
        "{csv}"
    );
    no_product_name(&csv);
    let pdf = reports::to_pdf(&s, &p.k.tenant, &d);
    assert!(pdf.starts_with(b"%PDF-1.4") && pdf.ends_with(b"%%EOF\n"));
    no_product_name(&String::from_utf8_lossy(&pdf));
    assert!(
        reports::client_dashboard(&p.ps.cs, &s, &p.k.tenant, now - Duration::days(500), now)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn monthly_report_goes_once_on_the_day() {
    let p = setup().await;
    p.verified_domain().await;
    p.client_with_login().await;
    p.event(kinds::MISSED_CALL, 0, Duration::days(10)).await; // Dec 26, last month
                                                              // Jan 5: the report day (1st) has passed and December's report hasn't gone.
    assert_eq!(reports::send_monthly(&p.ps).await.unwrap(), 1);
    let m = p.last_mail();
    assert!(m.subject.contains("December 2026"), "{}", m.subject);
    assert_eq!(m.attachments.len(), 2);
    assert!(m.attachments[0].0.ends_with(".pdf") && m.attachments[1].0.ends_with(".csv"));
    no_product_name(&format!("{} {} {}", m.subject, m.text, m.from_name));
    assert_eq!(
        reports::send_monthly(&p.ps).await.unwrap(),
        0,
        "once a month"
    );
}

#[tokio::test]
async fn credit_cap_stops_spending() {
    let p = setup().await;
    p.ps.add_client(&p.owner, &p.aid, "t1").await.unwrap();
    p.ps.set_cap(&p.owner, &p.aid, "t1", Some(3)).await.unwrap();
    let meter = CappedMeter {
        inner: Arc::new(NoMeter),
        portal: p.ps.store.clone(),
        campaigns: p.ps.cs.store.clone(),
        tenants: p.k.store.clone(),
        clock: p.k.clock.clone(),
    };
    assert!(meter.can_spend("t1", Action::SmsSent, 1).await.unwrap());
    p.event(kinds::SMS_SENT, 3, Duration::hours(1)).await;
    assert!(!meter.can_spend("t1", Action::SmsSent, 1).await.unwrap());
    let rows = p.ps.clients(&p.owner, &p.aid).await.unwrap();
    assert_eq!(
        (rows[0].credits_this_month, rows[0].monthly_cap),
        (3, Some(3))
    );
    p.ps.set_cap(&p.owner, &p.aid, "t1", None).await.unwrap();
    assert!(meter.can_spend("t1", Action::SmsSent, 1).await.unwrap());
}

#[tokio::test]
async fn pause_uses_the_kill_switch() {
    let p = setup().await;
    p.ps.add_client(&p.owner, &p.aid, "t1").await.unwrap();
    p.ps.pause_client(&p.owner, &p.aid, "t1", true)
        .await
        .unwrap();
    assert!(crate::features::kill_switch::is_on(&p.k.svc, "t1")
        .await
        .unwrap());
    assert!(p.ps.clients(&p.owner, &p.aid).await.unwrap()[0].paused);
    p.ps.pause_client(&p.owner, &p.aid, "t1", false)
        .await
        .unwrap();
    assert!(!crate::features::kill_switch::is_on(&p.k.svc, "t1")
        .await
        .unwrap());
}

async fn body(r: axum::response::Response) -> (StatusCode, axum::http::HeaderMap, String) {
    let (parts, b) = r.into_parts();
    (
        parts.status,
        parts.headers,
        String::from_utf8_lossy(
            &http_body_util::BodyExt::collect(b)
                .await
                .unwrap()
                .to_bytes(),
        )
        .to_string(),
    )
}

#[tokio::test]
async fn portal_pages_end_to_end() {
    let p = setup().await;
    p.verified_domain().await;
    p.client_with_login().await;
    let mut s = p.ps.settings(&p.aid).await.unwrap();
    s.logo_url = Some("https://cdn.example.com/bay.png".into());
    s.display_name = "Bay <Growth> Co".into();
    p.ps.save_settings(&p.owner, s).await.unwrap();
    let app = routes::router(p.ps.clone());
    let get = |u: &str, host: &str, cookie: Option<&str>| {
        let mut b = Request::builder().uri(u).header("host", host);
        if let Some(c) = cookie {
            b = b.header("cookie", c);
        }
        b.body(Body::empty()).unwrap()
    };
    // Unknown host: plain 404, no brand.
    let (st, _, html) = body(
        app.clone()
            .oneshot(get("/portal", "evil.example.com", None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(!html.contains("Bay"));
    // Login page in the agency's brand, escaped.
    let (st, h, html) = body(
        app.clone()
            .oneshot(get("/portal", HOST, None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("Bay &lt;Growth&gt; Co") && !html.contains("<Growth>"));
    assert!(html.contains("https://cdn.example.com/bay.png"));
    assert!(h.get("content-security-policy").is_some());
    no_product_name(&html);
    // Ask for a link.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/portal/login")
                .header("host", HOST)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("email=jane%40acmeplumbing.example.com"))
                .unwrap(),
        )
        .await
        .unwrap();
    let (st, _, html) = body(r).await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("Check your email"));
    let raw = p.link_from_mail();
    let (st, h, _) = body(
        app.clone()
            .oneshot(get(&format!("/portal/auth?t={raw}"), HOST, None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let set = h.get("set-cookie").unwrap().to_str().unwrap().to_string();
    assert!(set.contains("HttpOnly") && set.contains("Secure") && set.contains("Path=/portal"));
    no_product_name(&set);
    let cookie = set.split(';').next().unwrap().to_string();
    let (_, _, html) = body(
        app.clone()
            .oneshot(get("/portal", HOST, Some(&cookie)))
            .await
            .unwrap(),
    )
    .await;
    assert!(html.contains("Acme Plumbing") && html.contains("/portal/app.js"));
    let (st, _, js) = body(
        app.clone()
            .oneshot(get("/portal/app.js", HOST, None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    no_product_name(&js);
    let (st, _, json) = body(
        app.clone()
            .oneshot(get("/portal/api/dashboard?days=30", HOST, Some(&cookie)))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(json.contains("\"business_name\":\"Acme Plumbing\""));
    let (st, h, csv) = body(
        app.clone()
            .oneshot(get(
                "/portal/download.csv?from=2026-12-01&to=2026-12-31",
                HOST,
                Some(&cookie),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(h
        .get("content-disposition")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("acme-plumbing-2026-12-01-to-2026-12-31.csv"));
    no_product_name(&csv);
    // The API needs the session.
    let (st, _, _) = body(
        app.clone()
            .oneshot(get("/portal/api/dashboard", HOST, None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    // TLS check.
    let (st, _, _) = body(
        app.clone()
            .oneshot(get(
                &format!("/portal-tls/allowed?domain={HOST}"),
                "x",
                None,
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = body(
        app.clone()
            .oneshot(get(
                "/portal-tls/allowed?domain=evil.example.com",
                "x",
                None,
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn agency_api_auth() {
    let p = setup().await;
    let app = routes::router(p.ps.clone());
    let req = |u: &str, who: Option<&str>| {
        let mut r = Request::builder().uri(u).body(Body::empty()).unwrap();
        if let Some(w) = who {
            r.extensions_mut().insert(routes::AgencyMember(w.into()));
        }
        r
    };
    let u = format!("/respondr/agency/{}/status", p.aid);
    assert_eq!(
        app.clone().oneshot(req(&u, None)).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.clone()
            .oneshot(req(&u, Some("stranger@example.com")))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let (st, _, j) = body(
        app.clone()
            .oneshot(req(&u, Some(OWNER_EMAIL)))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        j.contains("\"on_agency_plan\":true") && j.contains("\"role\":\"owner\""),
        "{j}"
    );
    let (_, _, j) = body(
        app.clone()
            .oneshot(req(
                &format!("/respondr/agency/{}/credits", p.aid),
                Some(OWNER_EMAIL),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert!(j.contains("\"balance\":1200"));
    *p.billing.0.lock().unwrap() = None;
    let (st, _, j) = body(
        app.clone()
            .oneshot(req(
                &format!("/respondr/agency/{}/settings", p.aid),
                Some(OWNER_EMAIL),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(j.contains("Agency plan"));
    let (_, _, j) = body(
        app.clone()
            .oneshot(req(&u, Some(OWNER_EMAIL)))
            .await
            .unwrap(),
    )
    .await;
    assert!(
        j.contains("\"on_agency_plan\":false"),
        "status still answers so the screen can hide the tab"
    );
}

#[tokio::test]
async fn powered_by_line_shows_and_only_the_admin_can_hide_it() {
    let p = setup().await;
    p.verified_domain().await;
    p.client_with_login().await;
    let invite = p.last_mail();
    assert!(invite.text.ends_with(POWERED_BY), "{}", invite.text);
    let s = p.ps.settings(&p.aid).await.unwrap();
    assert!(s.powered_by);
    assert!(
        page::login(&s, None).contains(POWERED_BY)
            && page::dashboard(&s, "Acme", "Jane").contains(POWERED_BY)
    );
    let now = p.ps.now();
    let d = reports::client_dashboard(&p.ps.cs, &s, &p.k.tenant, now - Duration::days(30), now)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&reports::to_pdf(&s, &p.k.tenant, &d)).contains(POWERED_BY));
    // An agency can't switch it off by saving settings.
    let mut body = serde_json::to_value(&s).unwrap();
    body["powered_by"] = serde_json::json!(false);
    let edited: PortalSettings = serde_json::from_value(body).unwrap();
    let (saved, _) = p.ps.save_settings(&p.owner, edited).await.unwrap();
    assert!(saved.powered_by && p.ps.settings(&p.aid).await.unwrap().powered_by);
    // The platform admin's override can, and it's logged.
    assert!(p
        .ps
        .set_override(&p.owner, &p.aid, 25, 1, true, "own agency")
        .await
        .is_err());
    p.ps.set_override(
        &Actor::admin(),
        &p.aid,
        25,
        1,
        true,
        "SwiftImpact, our own agency",
    )
    .await
    .unwrap();
    let s = p.ps.settings(&p.aid).await.unwrap();
    assert!(!s.powered_by && !page::login(&s, None).contains(POWERED_BY));
    p.ps.request_link(&p.aid, HOST, "jane@acmeplumbing.example.com")
        .await
        .unwrap();
    assert!(!p.last_mail().text.contains(POWERED_BY));
    let log = p.ps.activity(&p.owner, &p.aid, 50).await.unwrap();
    assert!(log
        .iter()
        .any(|a| a.action == "limits_override" && a.detail.contains("powered-by line hidden")));
}

#[tokio::test]
async fn client_dashboard_cant_be_emptied() {
    let p = setup().await;
    let mut s = p.ps.settings(&p.aid).await.unwrap();
    s.visible_metrics.clear();
    let e = p.ps.save_settings(&p.owner, s).await.unwrap_err();
    assert!(matches!(e, Error::Invalid(m) if m.contains("always on")));
}
