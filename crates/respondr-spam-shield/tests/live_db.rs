//! Whole-engine tests: real PostgreSQL (with row-level security), fake phone network.
//! Run: SPAM_SHIELD_TEST_DB=postgres://app_mcr@.../scratch cargo test --test live_db -- --ignored
//! The scratch database needs role app_mcr and migration 000133 applied. Never use production.

use async_trait::async_trait;
use axum::{body::Body, http::Request, Extension};
use chrono::Duration as D;
use respondr_spam_shield::{
    api::{self, ShieldUser},
    engine::{Config, Engine, Verdict},
    machine::Timing,
    ports::{CallControl, Host, Lead, Line, Secret},
    store::Store,
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

const OWNER: &str = "+17275559999";

#[derive(Default)]
struct FakeHost {
    off: AtomicBool,
    unwired: AtomicBool,
    contacts_down: AtomicBool,
    texts_fail_once: AtomicBool,
    tenant: String,
    business: String,
    contacts: Vec<String>,
    texts: Mutex<Vec<String>>,
    owner_texts: Mutex<Vec<String>>,
    leads: Mutex<Vec<Lead>>,
}

#[async_trait]
impl Host for FakeHost {
    fn shield_enabled(&self) -> bool {
        !self.off.load(SeqCst)
    }
    fn not_wired(&self) -> Vec<&'static str> {
        if self.unwired.load(SeqCst) {
            vec!["send_text_back"]
        } else {
            vec![]
        }
    }
    async fn line_for(&self, n: &str) -> anyhow::Result<Option<Line>> {
        Ok((n == self.business).then(|| Line {
            tenant_id: self.tenant.clone(),
            business_name: "Gulf Coast Air".into(),
            business_number: n.into(),
            forward_number: Some(OWNER.into()),
        }))
    }
    async fn is_contact(&self, _t: &str, n: &str) -> anyhow::Result<bool> {
        if self.contacts_down.load(SeqCst) {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
        Ok(self.contacts.iter().any(|c| c == n))
    }
    async fn send_text_back(&self, _k: Uuid, _l: &Line, to: &str) -> anyhow::Result<()> {
        if self.texts_fail_once.swap(false, SeqCst) {
            anyhow::bail!("sms provider down");
        }
        self.texts.lock().unwrap().push(to.into());
        Ok(())
    }
    async fn text_owner(&self, _k: Uuid, _l: &Line, body: &str) -> anyhow::Result<()> {
        self.owner_texts.lock().unwrap().push(body.into());
        Ok(())
    }
    async fn save_lead(&self, l: Lead) -> anyhow::Result<()> {
        self.leads.lock().unwrap().push(l);
        Ok(())
    }
    async fn secret(&self, _p: &str) -> anyhow::Result<Secret> {
        Ok(Secret::new("x"))
    }
}

#[derive(Default)]
struct FakePhone {
    log: Mutex<Vec<(String, String, Value)>>,
    broken: Mutex<Vec<&'static str>>,
}

#[async_trait]
impl CallControl for FakePhone {
    async fn command(&self, leg: &str, action: &str, body: Value) -> anyhow::Result<()> {
        self.log
            .lock()
            .unwrap()
            .push((leg.into(), action.into(), body));
        if self.broken.lock().unwrap().contains(&action) {
            anyhow::bail!("telnyx 500");
        }
        Ok(())
    }
    async fn dial(&self, body: Value) -> anyhow::Result<String> {
        self.log
            .lock()
            .unwrap()
            .push(("-".into(), "dial".into(), body));
        Ok("owner-leg".into())
    }
}

struct World {
    engine: Arc<Engine>,
    host: Arc<FakeHost>,
    phone: Arc<FakePhone>,
    tenant: String,
    business: String,
    caller: String,
}

impl World {
    async fn new(tune: impl FnOnce(&mut FakeHost, &str)) -> Self {
        let url = std::env::var("SPAM_SHIELD_TEST_DB").expect("set SPAM_SHIELD_TEST_DB");
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        let n = Uuid::new_v4().as_u128();
        let caller = format!("+1813{:07}", 2_000_000 + n % 7_999_999);
        let mut host = FakeHost {
            tenant: format!("t-{n:x}"),
            business: format!("+1727{:07}", 2_000_000 + (n >> 40) % 7_999_999),
            ..Default::default()
        };
        tune(&mut host, &caller);
        let ms = D::milliseconds;
        let cfg = Config {
            timing: Timing {
                answer: ms(2_000),
                speak_base: ms(5_000),
                speak_per_char: ms(0),
                floor_per_char: ms(0),
                silence: ms(250),
                end_of_turn: ms(100),
                max_turn: ms(500),
                model: ms(300),
                key_press: ms(2_000),
                message_silence: ms(300),
                message_pause: ms(150),
                message_max: ms(1_000),
                hangup_grace: ms(500),
                call_max: ms(60_000),
            },
            ..Default::default()
        };
        let (host, phone) = (Arc::new(host), Arc::new(FakePhone::default()));
        let engine = Engine::new(Store::new(pool), host.clone(), phone.clone(), None, cfg);
        let w = World {
            tenant: host.tenant.clone(),
            business: host.business.clone(),
            engine,
            host,
            phone,
            caller,
        };
        w.engine
            .store
            .set_operator_release(&w.tenant, true)
            .await
            .unwrap();
        w.mode("live").await;
        w
    }
    async fn mode(&self, m: &str) {
        let mut s = self.engine.store.settings(&self.tenant).await.unwrap();
        s.mode = m.into();
        self.engine
            .store
            .save_settings(&self.tenant, &s)
            .await
            .unwrap();
    }
    fn event(&self, kind: &str, extra: Value) -> Value {
        let mut p = json!({ "call_control_id": "caller-leg" });
        p.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        json!({ "data": { "id": Uuid::new_v4(), "event_type": kind, "payload": p } })
    }
    async fn rings_as(&self, session: &str, extra: Value) -> Verdict {
        let mut p = json!({
            "call_control_id": format!("leg-{session}"), "call_session_id": session, "connection_id": "conn",
            "direction": "incoming", "from": self.caller, "to": self.business,
            "shaken_stir_attestation": "B", "shaken_stir_validated": true
        });
        p.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.engine
            .on_webhook(&self.event("call.initiated", p))
            .await
    }
    async fn rings(&self) -> Verdict {
        self.rings_as(&Uuid::new_v4().to_string(), json!({})).await
    }
    fn state(&self, action: &str) -> String {
        let log = self.phone.log.lock().unwrap();
        let (_, _, b) = log
            .iter()
            .rfind(|(_, a, _)| a == action)
            .unwrap_or_else(|| panic!("no {action}"));
        b["client_state"].as_str().unwrap().into()
    }
    async fn caller_event(&self, kind: &str, mut extra: Value) -> Verdict {
        extra["client_state"] = json!(self.state("answer"));
        self.engine.on_webhook(&self.event(kind, extra)).await
    }
    async fn owner_event(&self, kind: &str, mut extra: Value) -> Verdict {
        extra["client_state"] = json!(self.state("dial"));
        extra["call_control_id"] = json!("owner-leg");
        self.engine.on_webhook(&self.event(kind, extra)).await
    }
    fn count(&self, action: &str) -> usize {
        self.phone
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, a, _)| a == action)
            .count()
    }
    async fn until(&self, what: &str, f: impl Fn() -> bool) {
        for _ in 0..300 {
            if f() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "never happened: {what}; log={:?}",
            self.phone.log.lock().unwrap()
        );
    }
    async fn greeted(&self) {
        assert_eq!(self.rings().await, Verdict::Handled);
        self.caller_event("call.answered", json!({})).await;
        self.until("greeting", || self.count("speak") == 1).await;
        self.caller_event("call.speak.ended", json!({})).await;
        self.until("question", || self.count("speak") == 2).await;
        self.caller_event("call.speak.ended", json!({})).await;
    }
    async fn says(&self, t: &str) {
        self.caller_event(
            "call.transcription",
            json!({ "transcription_data": { "transcript": t, "is_final": true } }),
        )
        .await;
    }
    async fn last(&self) -> Value {
        let v = self
            .engine
            .store
            .calls(&self.tenant, None, None)
            .await
            .unwrap();
        serde_json::to_value(&v[0]).unwrap()
    }
    async fn settled(&self) -> Value {
        for _ in 0..300 {
            let v = self.last().await;
            if v["outcome"].is_string() {
                tokio::time::sleep(Duration::from_millis(100)).await;
                return v;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("call never ended");
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn off_in_every_way_means_untouched() {
    let w = World::new(|_, _| {}).await;
    w.mode("off").await;
    assert_eq!(w.rings().await, Verdict::PassThrough);
    w.mode("live").await;
    w.engine
        .store
        .set_operator_release(&w.tenant, false)
        .await
        .unwrap();
    assert_eq!(w.rings().await, Verdict::PassThrough);
    w.engine
        .store
        .set_operator_release(&w.tenant, true)
        .await
        .unwrap();
    w.host.off.store(true, SeqCst);
    assert_eq!(w.rings().await, Verdict::PassThrough);
    w.host.off.store(false, SeqCst);
    w.host.unwired.store(true, SeqCst);
    assert_eq!(w.rings().await, Verdict::PassThrough);
    assert!(
        w.phone.log.lock().unwrap().is_empty(),
        "not one command was sent"
    );
    assert!(w
        .engine
        .store
        .calls(&w.tenant, None, None)
        .await
        .unwrap()
        .is_empty());
    // A tenant nobody configured is off.
    assert_eq!(w.engine.store.settings("nobody").await.unwrap().mode, "off");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn observe_mode_records_but_never_answers() {
    let w = World::new(|_, _| {}).await;
    w.mode("observe").await;
    assert_eq!(w.rings().await, Verdict::PassThrough);
    assert!(w.phone.log.lock().unwrap().is_empty());
    assert_eq!(w.last().await["outcome"], "observed");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn known_customer_rings_straight_through() {
    let w = World::new(|h, c| h.contacts.push(c.into())).await;
    assert_eq!(w.rings().await, Verdict::PassThrough);
    assert!(w.phone.log.lock().unwrap().is_empty());
    assert_eq!(w.last().await["outcome"], "known_passed");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn real_customer_end_to_end() {
    let w = World::new(|_, _| {}).await;
    w.greeted().await;
    w.says("Hi this is Maria, my AC stopped working and I need a repair today")
        .await;
    w.until("dial", || w.count("dial") == 1).await;
    w.owner_event("call.answered", json!({})).await;
    w.until("whisper", || w.count("gather_using_speak") == 1)
        .await;
    w.owner_event("call.gather.ended", json!({ "digits": "1" }))
        .await;
    w.until("bridge", || w.count("bridge") == 1).await;
    w.caller_event("call.bridged", json!({})).await;
    w.caller_event("call.hangup", json!({})).await;
    let c = w.settled().await;
    assert_eq!(
        (c["outcome"].as_str(), c["caller_name"].as_str()),
        (Some("connected"), Some("Maria"))
    );
    assert_eq!(w.host.leads.lock().unwrap().len(), 1);
    assert!(w.host.texts.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn robocall_and_duplicate_webhooks() {
    let w = World::new(|_, _| {}).await;
    let session = Uuid::new_v4().to_string();
    assert_eq!(w.rings_as(&session, json!({})).await, Verdict::Handled);
    assert_eq!(
        w.rings_as(&session, json!({})).await,
        Verdict::Handled,
        "resent webhook"
    );
    assert_eq!(w.count("answer"), 1, "answered once");
    w.caller_event("call.answered", json!({})).await;
    w.until("greeting", || w.count("speak") == 1).await;
    let mut e = w.event("call.speak.ended", json!({}));
    e["data"]["payload"]["client_state"] = json!(w.state("answer"));
    w.engine.on_webhook(&e).await;
    w.engine.on_webhook(&e).await;
    w.until("question", || w.count("speak") == 2).await;
    w.says("press 1 now to claim your prize").await;
    w.until("hangup", || w.count("hangup") == 1).await;
    assert_eq!(w.settled().await["outcome"], "spam_ended");
    assert_eq!(
        w.caller_event("call.hangup", json!({})).await,
        Verdict::Handled,
        "host must not text a robot"
    );
    assert!(w.host.texts.lock().unwrap().is_empty() && w.host.leads.lock().unwrap().is_empty());
    assert_eq!(w.count("dial"), 0);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn missed_owner_becomes_message_text_and_lead_even_if_sms_hiccups() {
    let w = World::new(|h, _| h.texts_fail_once = AtomicBool::new(true)).await;
    w.greeted().await;
    w.says("I need a quote for a new unit").await;
    w.until("dial", || w.count("dial") == 1).await;
    w.owner_event("call.hangup", json!({})).await;
    w.until("message prompt", || w.count("transcription_start") == 2)
        .await;
    w.caller_event("call.speak.ended", json!({})).await;
    w.says("call me after five").await;
    w.until("goodbye", || w.count("speak") == 5).await;
    w.caller_event("call.speak.ended", json!({})).await;
    assert_eq!(w.settled().await["outcome"], "message_taken");
    w.until("lead", || w.host.leads.lock().unwrap().len() == 1)
        .await;
    w.until("owner note", || {
        w.host.owner_texts.lock().unwrap().len() == 1
    })
    .await;
    assert!(w.host.texts.lock().unwrap().is_empty());
    // The lease holds other workers off; once it lapses the sweeper retries only the failed part.
    expire_lease(&w).await;
    tokio::spawn(w.engine.clone().run_background());
    // The sweeper serves every tenant in the scratch database, so look only at this one.
    let texted = || {
        w.host
            .texts
            .lock()
            .unwrap()
            .iter()
            .filter(|t| **t == w.caller)
            .count()
    };
    w.until("retry", || texted() == 1).await;
    let leads = w.host.leads.lock().unwrap();
    let ours = leads.iter().filter(|l| l.tenant_id == w.tenant).count();
    assert_eq!(ours, 1, "no duplicate lead");
}

async fn expire_lease(w: &World) {
    let pool = sqlx::PgPool::connect(&std::env::var("SPAM_SHIELD_TEST_DB").unwrap())
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT set_config('app.tenant_id',$1,true)")
        .bind(&w.tenant)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE spam_shield_calls SET followup_lease=NULL")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn failures_fall_back_to_todays_behaviour() {
    // Cannot answer: the host takes the call as if we did not exist, and keeps it.
    let w = World::new(|_, _| {}).await;
    w.phone.broken.lock().unwrap().push("answer");
    assert_eq!(w.rings().await, Verdict::PassThrough);
    assert_eq!(
        w.caller_event("call.hangup", json!({})).await,
        Verdict::PassThrough
    );
    // Answered, then struck dumb: transfer to the owner.
    w.phone.broken.lock().unwrap().clear();
    w.phone.broken.lock().unwrap().push("speak");
    assert_eq!(w.rings().await, Verdict::Handled);
    w.caller_event("call.answered", json!({})).await;
    w.until("transfer", || w.count("transfer") == 1).await;
    w.caller_event("call.hangup", json!({})).await;
    w.until("text-back", || w.host.texts.lock().unwrap().len() == 1)
        .await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn slow_coreswift_only_means_we_ask_who_is_calling() {
    let w = World::new(|h, _| h.contacts_down = AtomicBool::new(true)).await;
    let t = std::time::Instant::now();
    assert_eq!(w.rings().await, Verdict::Handled);
    assert!(
        t.elapsed() < Duration::from_millis(1_700),
        "Telnyx wants an answer within 2 s"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn emergency_alerts_the_owner_by_text() {
    let w = World::new(|_, _| {}).await;
    w.greeted().await;
    w.says("there is a burst pipe flooding my kitchen").await;
    w.until("dial", || w.count("dial") == 1).await;
    w.until("alert", || w.host.owner_texts.lock().unwrap().len() == 1)
        .await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn spoofed_local_number_is_screened_not_refused() {
    let w = World::new(|_, _| {}).await;
    let neighbour = format!("{}0000", &w.business[..8]);
    let extra = json!({ "from": neighbour, "shaken_stir_attestation": null, "shaken_stir_validated": null });
    assert_eq!(w.rings_as("s1", extra).await, Verdict::Handled);
    let c = w.last().await;
    assert_eq!(c["decision"], "screen_hard");
    assert!(c["reasons"].to_string().contains("neighbor"));
    assert_eq!((w.count("answer"), w.count("reject")), (1, 0));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn it_learns_and_repeat_spammers_are_refused_silently() {
    let w = World::new(|_, _| {}).await;
    let st = &w.engine.store;
    for expected in [Verdict::Handled, Verdict::Handled] {
        assert_eq!(w.rings().await, expected);
        let id: Uuid = w.last().await["id"].as_str().unwrap().parse().unwrap();
        assert!(st.feedback(&w.tenant, id, true).await.unwrap());
        assert!(
            st.feedback(&w.tenant, id, true).await.unwrap(),
            "double tap"
        );
        assert_eq!(st.numbers(&w.tenant).await.unwrap().len(), 1);
    }
    assert_eq!(st.numbers(&w.tenant).await.unwrap()[0].strikes, 2);
    assert_eq!(w.rings_as("third", json!({})).await, Verdict::Handled);
    assert_eq!((w.count("reject"), w.count("answer")), (1, 2));
    let bare = w.event("call.hangup", json!({ "call_control_id": "leg-third" }));
    assert_eq!(
        w.engine.on_webhook(&bare).await,
        Verdict::Handled,
        "host must not text a refused spammer"
    );
    // Changed their mind: allowlisted, rings through.
    let id: Uuid = w.last().await["id"].as_str().unwrap().parse().unwrap();
    st.feedback(&w.tenant, id, false).await.unwrap();
    assert_eq!(w.rings().await, Verdict::PassThrough);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn minute_cap_hands_calls_back() {
    let w = World::new(|_, _| {}).await;
    let mut s = w.engine.store.settings(&w.tenant).await.unwrap();
    s.monthly_minute_cap = 0;
    w.engine.store.save_settings(&w.tenant, &s).await.unwrap();
    assert_eq!(w.rings().await, Verdict::PassThrough);
    assert_eq!(w.last().await["outcome"], "cap_reached");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn api_is_tenant_isolated_and_cannot_self_release() {
    let a = World::new(|_, _| {}).await;
    let b = World::new(|_, _| {}).await;
    a.rings().await;
    let id = a.last().await["id"].as_str().unwrap().to_owned();
    let call = |w: &World, edit: bool, method: &str, path: String, body: Value| {
        let user = ShieldUser {
            tenant_id: w.tenant.clone(),
            can_edit: edit,
        };
        let app = api::router(w.engine.clone()).layer(Extension(user));
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(if body.is_null() {
                String::new()
            } else {
                body.to_string()
            }))
            .unwrap();
        async move {
            let r = app.oneshot(req).await.unwrap();
            let s = r.status().as_u16();
            let b = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
            (
                s,
                serde_json::from_slice::<Value>(&b).unwrap_or(Value::Null),
            )
        }
    };
    let base = "/api/v1/spam-shield";
    let (s, v) = call(&b, true, "GET", format!("{base}/calls"), Value::Null).await;
    assert_eq!(
        (s, v["calls"].as_array().unwrap().len()),
        (200, 0),
        "B sees nothing of A"
    );
    let tap = json!({ "verdict": "spam" });
    let fb = format!("{base}/calls/{id}/feedback");
    assert_eq!(call(&b, true, "POST", fb.clone(), tap.clone()).await.0, 404);
    assert_eq!(
        call(&a, false, "POST", fb.clone(), tap.clone()).await.0,
        403
    );
    assert_eq!(call(&a, true, "POST", fb, tap).await.0, 200);
    let (s, _) = call(
        &a,
        true,
        "PUT",
        format!("{base}/settings"),
        json!({ "operator_released": true }),
    )
    .await;
    assert_eq!(s, 422, "owners cannot set the operator switch");
    a.engine
        .store
        .set_operator_release(&a.tenant, false)
        .await
        .unwrap();
    assert_eq!(
        call(
            &a,
            true,
            "PUT",
            format!("{base}/settings"),
            json!({ "mode": "live" })
        )
        .await
        .0,
        409
    );
    let n = json!({ "number": "(727) 888-0101", "list": "allow", "label": "Supplier" });
    assert_eq!(
        call(&a, true, "POST", format!("{base}/numbers"), n).await.1["number"],
        "+17278880101"
    );
    assert_eq!(
        call(
            &a,
            true,
            "GET",
            format!("{base}/report?month=nope"),
            Value::Null
        )
        .await
        .0,
        400
    );
    let (s, v) = call(&a, true, "GET", format!("{base}/report"), Value::Null).await;
    assert_eq!(s, 200);
    assert!(v["summary"]
        .as_str()
        .unwrap()
        .starts_with("Screened out 0 likely spam calls"));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn monthly_report_counts() {
    let w = World::new(|_, _| {}).await;
    // one robot
    w.greeted().await;
    w.says("press 1 to continue").await;
    w.settled().await;
    // one message with text-back, from someone else
    let mut w2 = w;
    w2.caller = "+18132220000".into();
    w2.phone.log.lock().unwrap().clear();
    w2.greeted().await;
    w2.says("I need to schedule a cleaning").await;
    w2.until("dial", || w2.count("dial") == 1).await;
    w2.caller_event("call.hangup", json!({})).await;
    w2.until("text", || w2.host.texts.lock().unwrap().len() == 1)
        .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let month = {
        use chrono::Datelike;
        let d = chrono::Utc::now() - D::hours(5);
        chrono::NaiveDate::from_ymd_opt(d.year(), d.month(), 1).unwrap()
    };
    let r = w2
        .engine
        .store
        .report(&w2.tenant, month, "America/New_York")
        .await
        .unwrap();
    assert_eq!(
        (
            r.total_calls,
            r.spam_blocked,
            r.missed_recovered,
            r.real_passed
        ),
        (2, 1, 1, 0),
        "{r:?}"
    );
    assert_eq!(
        w2.engine
            .store
            .import_known_spam(&["+18135550000".into(), "+18135550000".into()])
            .await
            .unwrap(),
        1
    );
    assert!(
        w2.engine
            .store
            .caller_history(&w2.tenant, Some("+18135550000"), "UTC")
            .await
            .unwrap()
            .on_known_spam_list
    );
}
