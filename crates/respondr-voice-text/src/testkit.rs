//! Mocks for offline tests: no live Telnyx calls, no real numbers (555-01xx test numbers only).

use crate::brain::RuleBrain;
use crate::clock::FixedClock;
use crate::config::{Config, Feature, Switches};
use crate::coreswift::{Booking, CoreSwiftApi, Slot};
use crate::hub::HubClient;
use crate::plans::{PlanAction, RecurringPlans};
use crate::services::{Services, ServicesBuilder};
use crate::store::{MemoryStore, Store};
use crate::telnyx::{DialOptions, LineInfo, TelnyxApi};
use crate::types::*;
use async_trait::async_trait;
use chrono::{DateTime, Duration, TimeZone, Utc};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

pub const CLIENT_NUMBER: &str = "+18135550100";
pub const CALLER: &str = "+18135550123";
pub const OWNER: &str = "+18135550199";
pub const VA: &str = "+18135550188";

#[derive(Default)]
pub struct MockTelnyx {
    pub sms: Mutex<Vec<(String, String, String)>>,
    pub dials: Mutex<Vec<(String, String, DialOptions)>>,
    pub actions: Mutex<Vec<(String, String, Value)>>,
    pub line: Mutex<LineInfo>,
}

impl MockTelnyx {
    pub fn texts_to(&self, to: &str) -> Vec<String> {
        self.sms
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, t, _)| t == to)
            .map(|x| x.2.clone())
            .collect()
    }
    pub fn actions_named(&self, a: &str) -> Vec<(String, Value)> {
        self.actions
            .lock()
            .unwrap()
            .iter()
            .filter(|x| x.1 == a)
            .map(|x| (x.0.clone(), x.2.clone()))
            .collect()
    }
    pub fn spoken(&self) -> Vec<String> {
        self.actions_named("speak")
            .into_iter()
            .map(|(_, b)| b["payload"].as_str().unwrap_or("").to_string())
            .collect()
    }
}

#[async_trait]
impl TelnyxApi for MockTelnyx {
    async fn send_message(
        &self,
        from: &str,
        to: &str,
        text: &str,
        _: Option<&str>,
    ) -> anyhow::Result<String> {
        self.sms
            .lock()
            .unwrap()
            .push((from.into(), to.into(), text.into()));
        Ok(format!("msg-{}", self.sms.lock().unwrap().len()))
    }
    async fn dial(
        &self,
        _c: &str,
        from: &str,
        to: &str,
        opts: &DialOptions,
    ) -> anyhow::Result<String> {
        self.dials
            .lock()
            .unwrap()
            .push((from.into(), to.into(), opts.clone()));
        Ok(format!("call-out-{}", self.dials.lock().unwrap().len()))
    }
    async fn call_action(&self, id: &str, action: &str, body: Value) -> anyhow::Result<()> {
        self.actions
            .lock()
            .unwrap()
            .push((id.into(), action.into(), body));
        Ok(())
    }
    async fn number_lookup(&self, _: &str) -> anyhow::Result<LineInfo> {
        Ok(self.line.lock().unwrap().clone())
    }
}

#[derive(Default)]
pub struct MockCoreSwift {
    pub booked: Mutex<Vec<(String, String)>>,
    pub leads: Mutex<Vec<QualifiedLead>>,
    pub notes: Mutex<Vec<String>>,
    pub base: Mutex<Option<DateTime<Utc>>>,
    /// Slot ids that filled since they were offered.
    pub taken: Mutex<Vec<String>>,
    /// CoreSwift unreachable.
    pub down: Mutex<bool>,
}

#[async_trait]
impl CoreSwiftApi for MockCoreSwift {
    async fn open_slots(&self, _: &str, limit: usize) -> anyhow::Result<Vec<Slot>> {
        if *self.down.lock().unwrap() {
            anyhow::bail!("coreswift unreachable");
        }
        let base = self
            .base
            .lock()
            .unwrap()
            .unwrap_or_else(|| Utc.with_ymd_and_hms(2027, 1, 6, 14, 0, 0).unwrap());
        let taken = self.taken.lock().unwrap().clone();
        Ok((0..limit.min(12))
            .map(|i| Slot {
                id: format!("slot-{}", i + 1),
                starts_at: base + Duration::hours(i as i64 * 2),
                label: format!("Wed {} PM", 2 + i * 2),
            })
            .filter(|s| !taken.contains(&s.id))
            .collect())
    }
    async fn book(
        &self,
        _: &str,
        slot_id: &str,
        phone: &str,
        _: Option<&str>,
        _: &str,
    ) -> anyhow::Result<Booking> {
        if *self.down.lock().unwrap() {
            anyhow::bail!("coreswift unreachable");
        }
        self.booked
            .lock()
            .unwrap()
            .push((slot_id.into(), phone.into()));
        let s = self
            .open_slots("", 12)
            .await?
            .into_iter()
            .find(|s| s.id == slot_id)
            .ok_or_else(|| anyhow::anyhow!("no slot"))?;
        Ok(Booking {
            id: "bk-1".into(),
            slot: s,
        })
    }
    async fn booking_link(&self, _: &str, _: &str) -> anyhow::Result<Option<String>> {
        Ok(Some("https://book.example.com/acme".into()))
    }
    async fn upsert_lead(&self, l: &QualifiedLead) -> anyhow::Result<String> {
        self.leads.lock().unwrap().push(l.clone());
        Ok("cs-1".into())
    }
    async fn add_note(&self, _: &str, _: &str, n: &str) -> anyhow::Result<()> {
        self.notes.lock().unwrap().push(n.into());
        Ok(())
    }
}

#[derive(Default)]
pub struct MockHub {
    pub calls: Mutex<Vec<(String, String, String)>>,
}
#[async_trait]
impl HubClient for MockHub {
    async fn missed_call(
        &self,
        base: &str,
        key: &str,
        _secret: &str,
        from: &str,
        _to: &str,
    ) -> anyhow::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push((base.into(), key.into(), from.into()));
        Ok(())
    }
}

#[derive(Default)]
pub struct MockPlans {
    pub applied: Mutex<Vec<PlanAction>>,
}
#[async_trait]
impl RecurringPlans for MockPlans {
    async fn has_plan(&self, _: &str, phone: &str) -> anyhow::Result<bool> {
        Ok(phone == CALLER)
    }
    async fn apply(&self, _: &str, _: &str, a: PlanAction) -> anyhow::Result<String> {
        self.applied.lock().unwrap().push(a);
        Ok("Next visit: Jan 9".into())
    }
}

pub struct Kit {
    pub svc: Services,
    pub store: Arc<dyn Store>,
    pub telnyx: Arc<MockTelnyx>,
    pub cs: Arc<MockCoreSwift>,
    pub hub: Arc<MockHub>,
    pub plans: Arc<MockPlans>,
    pub clock: Arc<FixedClock>,
    pub tenant: Tenant,
}

pub fn tenant() -> Tenant {
    Tenant {
        id: "t1".into(),
        business_name: "Acme Plumbing".into(),
        timezone: "America/New_York".into(),
        sending_number: Some(CLIENT_NUMBER.into()),
        call_connection_id: Some("conn-1".into()),
        messaging_profile_id: Some("prof-1".into()),
        owner_phone: Some(OWNER.into()),
        va_phone: Some(VA.into()),
        agency_id: None,
        knowledge: json!({"faq": [{"q": "business hours", "a": "We're open 8 to 5, Monday to Friday."}]}),
    }
}

/// Noon Eastern on a Tuesday, all features on, 10DLC approved.
pub async fn kit() -> Kit {
    kit_with(Switches::all()).await
}

pub async fn kit_with(switches: Switches) -> Kit {
    // RESPONDR_TEST_STORE=sqlite runs every test against the SQLite store and its migrations.
    let store: Arc<dyn Store> = match std::env::var("RESPONDR_TEST_STORE").as_deref() {
        #[cfg(feature = "sqlite-store")]
        Ok("sqlite") => Arc::new(crate::store::sqlite::SqliteStore::memory().await.unwrap()),
        _ => Arc::new(MemoryStore::new()),
    };
    let telnyx = Arc::new(MockTelnyx::default());
    *telnyx.line.lock().unwrap() = LineInfo {
        caller_name: Some("JANE DOE".into()),
        line_type: Some("mobile".into()),
        carrier: Some("Test Wireless".into()),
    };
    let cs = Arc::new(MockCoreSwift::default());
    let hub = Arc::new(MockHub::default());
    let plans = Arc::new(MockPlans::default());
    let clock = Arc::new(FixedClock::new(
        chrono_tz::America::New_York
            .with_ymd_and_hms(2027, 1, 5, 12, 0, 0)
            .unwrap()
            .with_timezone(&Utc),
    ));
    let svc = ServicesBuilder {
        store: store.clone(),
        telnyx: telnyx.clone(),
        coreswift: cs.clone(),
        brain: Arc::new(RuleBrain),
        plans: plans.clone(),
        hub: hub.clone(),
        clock: clock.clone(),
        switches,
        cfg: Config {
            alert_from_number: Some("+18135550111".into()),
            // Tests exercise the LIVE behaviour of every capability, so the use gate is on in the
            // test kit; the gate's own tests turn it off (`k.svc.cfg.use_enabled = false`).
            use_enabled: true,
            ..Config::default()
        },
        admin_key: Some("test-admin-key-0123456789abcdef".into()),
        telnyx_public_key: None,
    }
    .build();
    let t = tenant();
    store.save_tenant(&t).await.unwrap();
    for f in Feature::ALL {
        store.set_tenant_feature(&t.id, f, true).await.unwrap();
    }
    store
        .save_registration(&TendlcRegistration {
            tenant_id: t.id.clone(),
            intake: TendlcIntake::default(),
            status: TendlcStatus::Approved,
            campaign_id: Some("C123".into()),
            updated_at: clock.now_utc(),
        })
        .await
        .unwrap();
    Kit {
        svc,
        store,
        telnyx,
        cs,
        hub,
        plans,
        clock,
        tenant: t,
    }
}

trait NowUtc {
    fn now_utc(&self) -> DateTime<Utc>;
}
impl NowUtc for FixedClock {
    fn now_utc(&self) -> DateTime<Utc> {
        use crate::clock::Clock;
        self.now()
    }
}

impl Kit {
    pub async fn grant(&self, phone: &str, ch: Channel, source: &str) {
        use crate::clock::Clock;
        self.store
            .add_consent(&ConsentRecord {
                id: uuid::Uuid::new_v4().to_string(),
                tenant_id: self.tenant.id.clone(),
                phone: phone.into(),
                channel: ch,
                status: ConsentStatus::Granted,
                source: source.into(),
                evidence: "I agree to get texts and calls from Acme Plumbing.".into(),
                captured_at: self.clock.now() - Duration::days(1),
            })
            .await
            .unwrap();
    }
}
