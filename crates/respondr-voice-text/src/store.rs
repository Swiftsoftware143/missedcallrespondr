//! Storage. [`MemoryStore`] is for tests; `SqliteStore` (feature `sqlite-store`) runs the
//! migrations in `migrations/sqlite`. Postgres hosts can implement [`Store`] over the
//! `migrations/postgres` tables.

use crate::config::Feature;
use crate::types::*;
use crate::Result;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use std::sync::Mutex;

#[cfg(feature = "postgres-store")]
pub mod postgres;
#[cfg(feature = "sqlite-store")]
pub mod sqlite;

#[async_trait]
pub trait Store: Send + Sync {
    // Client accounts
    async fn get_tenant(&self, id: &str) -> Result<Option<Tenant>>;
    async fn tenant_by_number(&self, e164: &str) -> Result<Option<Tenant>>;
    async fn save_tenant(&self, t: &Tenant) -> Result<()>;
    async fn tenants_for_agency(&self, agency_id: &str) -> Result<Vec<Tenant>>;

    // Per-client feature switches (missing row = off)
    async fn tenant_feature(&self, tenant_id: &str, f: Feature) -> Result<bool>;
    async fn set_tenant_feature(&self, tenant_id: &str, f: Feature, on: bool) -> Result<()>;

    // Consent (append only) and opt-outs
    async fn add_consent(&self, r: &ConsentRecord) -> Result<()>;
    async fn latest_consent(
        &self,
        tenant_id: &str,
        phone: &str,
        ch: Channel,
    ) -> Result<Option<ConsentRecord>>;
    async fn consents_for_tenant(&self, tenant_id: &str) -> Result<Vec<ConsentRecord>>;
    async fn suppress(
        &self,
        tenant_id: &str,
        phone: &str,
        ch: Channel,
        reason: &str,
        at: DateTime<Utc>,
    ) -> Result<()>;
    async fn unsuppress(&self, tenant_id: &str, phone: &str, ch: Channel) -> Result<()>;
    async fn is_suppressed(&self, tenant_id: &str, phone: &str, ch: Channel) -> Result<bool>;

    // Outbound log (limits and reports)
    async fn log_outbound(&self, l: &OutboundLog) -> Result<()>;
    async fn count_unprompted(
        &self,
        tenant_id: &str,
        phone: &str,
        ch: Channel,
        since: DateTime<Utc>,
    ) -> Result<u32>;

    // 10DLC and kill switch
    async fn get_registration(&self, tenant_id: &str) -> Result<Option<TendlcRegistration>>;
    async fn save_registration(&self, r: &TendlcRegistration) -> Result<()>;
    async fn get_kill(&self, tenant_id: &str) -> Result<Option<KillSwitch>>;
    async fn set_kill(&self, k: &KillSwitch) -> Result<()>;

    // Missed calls (two-minute alarm)
    async fn add_missed_call(&self, m: &MissedCall) -> Result<()>;
    async fn mark_texted(&self, tenant_id: &str, caller: &str, at: DateTime<Utc>) -> Result<()>;
    async fn due_alarms(&self, cutoff: DateTime<Utc>) -> Result<Vec<MissedCall>>;
    async fn mark_alarmed(&self, id: &str, at: DateTime<Utc>) -> Result<()>;

    // Calls
    async fn save_call(&self, c: &CallRecord) -> Result<()>;
    async fn call_by_control_id(&self, call_control_id: &str) -> Result<Option<CallRecord>>;

    // Deferred jobs (quiet hours, scheduled callbacks)
    async fn add_job(&self, j: &DeferredJob) -> Result<()>;
    async fn due_jobs(&self, now: DateTime<Utc>, limit: usize) -> Result<Vec<DeferredJob>>;
    async fn finish_job(&self, id: &str) -> Result<()>;
    async fn reschedule_job(&self, id: &str, run_at: DateTime<Utc>) -> Result<()>;

    // Text thread state
    async fn get_thread(&self, tenant_id: &str, phone: &str) -> Result<Option<ThreadState>>;
    async fn set_thread(&self, s: &ThreadState) -> Result<()>;
    async fn clear_thread(&self, tenant_id: &str, phone: &str) -> Result<()>;

    // Agency client portal: agencies and their portal brand (semi white label)
    async fn get_brand(&self, owner_id: &str) -> Result<Option<Brand>>;
    async fn save_brand(&self, b: &Brand) -> Result<()>;
    async fn get_agency(&self, id: &str) -> Result<Option<Agency>>;
    async fn save_agency(&self, a: &Agency) -> Result<()>;

    // Agent Hub link
    async fn get_hub_link(&self, tenant_id: &str) -> Result<Option<HubLink>>;
    async fn save_hub_link(&self, l: &HubLink) -> Result<()>;
    async fn delete_hub_link(&self, tenant_id: &str) -> Result<()>;

    // Leak Check and leads
    async fn save_leak_check(&self, l: &LeakCheck) -> Result<()>;
    async fn open_leak_check(&self, tenant_id: &str, phone: &str) -> Result<Option<LeakCheck>>;
    async fn save_lead(&self, l: &QualifiedLead) -> Result<()>;
    async fn leads_for_tenant(&self, tenant_id: &str) -> Result<Vec<QualifiedLead>>;
}

#[derive(Default)]
struct Mem {
    tenants: Vec<Tenant>,
    features: Vec<(String, Feature, bool)>,
    consents: Vec<ConsentRecord>,
    suppressions: Vec<(String, String, Channel, String, DateTime<Utc>)>,
    outbound: Vec<OutboundLog>,
    registrations: Vec<TendlcRegistration>,
    kills: Vec<KillSwitch>,
    missed: Vec<MissedCall>,
    calls: Vec<CallRecord>,
    jobs: Vec<DeferredJob>,
    threads: Vec<ThreadState>,
    brands: Vec<Brand>,
    agencies: Vec<Agency>,
    hub_links: Vec<HubLink>,
    leak_checks: Vec<LeakCheck>,
    leads: Vec<QualifiedLead>,
}

/// In-memory store for tests and local runs.
#[derive(Default)]
pub struct MemoryStore(Mutex<Mem>);

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }
    /// Everything sent so far (tests).
    pub fn outbound(&self) -> Vec<OutboundLog> {
        self.0.lock().unwrap().outbound.clone()
    }
    pub fn jobs(&self) -> Vec<DeferredJob> {
        self.0.lock().unwrap().jobs.clone()
    }
}

fn upsert<T: Clone>(v: &mut Vec<T>, item: &T, same: impl Fn(&T) -> bool) {
    if let Some(x) = v.iter_mut().find(|x| same(x)) {
        *x = item.clone();
    } else {
        v.push(item.clone());
    }
}

#[async_trait]
impl Store for MemoryStore {
    async fn get_tenant(&self, id: &str) -> Result<Option<Tenant>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .tenants
            .iter()
            .find(|t| t.id == id)
            .cloned())
    }
    async fn tenant_by_number(&self, n: &str) -> Result<Option<Tenant>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .tenants
            .iter()
            .find(|t| t.sending_number.as_deref() == Some(n))
            .cloned())
    }
    async fn save_tenant(&self, t: &Tenant) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().tenants, t, |x| x.id == t.id);
        Ok(())
    }
    async fn tenants_for_agency(&self, a: &str) -> Result<Vec<Tenant>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .tenants
            .iter()
            .filter(|t| t.agency_id.as_deref() == Some(a))
            .cloned()
            .collect())
    }
    async fn tenant_feature(&self, t: &str, f: Feature) -> Result<bool> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .features
            .iter()
            .find(|(id, ff, _)| id == t && *ff == f)
            .map(|x| x.2)
            // Default ON: no row means switched on; only an explicit `false` row turns it off.
            .unwrap_or(true))
    }
    async fn set_tenant_feature(&self, t: &str, f: Feature, on: bool) -> Result<()> {
        upsert(
            &mut self.0.lock().unwrap().features,
            &(t.to_string(), f, on),
            |x| x.0 == t && x.1 == f,
        );
        Ok(())
    }
    async fn add_consent(&self, r: &ConsentRecord) -> Result<()> {
        self.0.lock().unwrap().consents.push(r.clone());
        Ok(())
    }
    async fn latest_consent(&self, t: &str, p: &str, ch: Channel) -> Result<Option<ConsentRecord>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .consents
            .iter()
            .filter(|c| c.tenant_id == t && c.phone == p && c.channel == ch)
            .max_by_key(|c| c.captured_at)
            .cloned())
    }
    async fn consents_for_tenant(&self, t: &str) -> Result<Vec<ConsentRecord>> {
        let mut v: Vec<_> = self
            .0
            .lock()
            .unwrap()
            .consents
            .iter()
            .filter(|c| c.tenant_id == t)
            .cloned()
            .collect();
        v.sort_by_key(|c| c.captured_at);
        Ok(v)
    }
    async fn suppress(
        &self,
        t: &str,
        p: &str,
        ch: Channel,
        reason: &str,
        at: DateTime<Utc>,
    ) -> Result<()> {
        let mut g = self.0.lock().unwrap();
        if !g
            .suppressions
            .iter()
            .any(|s| s.0 == t && s.1 == p && s.2 == ch)
        {
            g.suppressions
                .push((t.into(), p.into(), ch, reason.into(), at));
        }
        Ok(())
    }
    async fn unsuppress(&self, t: &str, p: &str, ch: Channel) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .suppressions
            .retain(|s| !(s.0 == t && s.1 == p && s.2 == ch));
        Ok(())
    }
    async fn is_suppressed(&self, t: &str, p: &str, ch: Channel) -> Result<bool> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .suppressions
            .iter()
            .any(|s| s.0 == t && s.1 == p && s.2 == ch))
    }
    async fn log_outbound(&self, l: &OutboundLog) -> Result<()> {
        self.0.lock().unwrap().outbound.push(l.clone());
        Ok(())
    }
    async fn count_unprompted(
        &self,
        t: &str,
        p: &str,
        ch: Channel,
        since: DateTime<Utc>,
    ) -> Result<u32> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .outbound
            .iter()
            .filter(|o| {
                o.tenant_id == t
                    && o.phone == p
                    && o.channel == ch
                    && o.kind.is_unprompted()
                    && o.at >= since
            })
            .count() as u32)
    }
    async fn get_registration(&self, t: &str) -> Result<Option<TendlcRegistration>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .registrations
            .iter()
            .find(|r| r.tenant_id == t)
            .cloned())
    }
    async fn save_registration(&self, r: &TendlcRegistration) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().registrations, r, |x| {
            x.tenant_id == r.tenant_id
        });
        Ok(())
    }
    async fn get_kill(&self, t: &str) -> Result<Option<KillSwitch>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .kills
            .iter()
            .find(|k| k.tenant_id == t)
            .cloned())
    }
    async fn set_kill(&self, k: &KillSwitch) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().kills, k, |x| {
            x.tenant_id == k.tenant_id
        });
        Ok(())
    }
    async fn add_missed_call(&self, m: &MissedCall) -> Result<()> {
        self.0.lock().unwrap().missed.push(m.clone());
        Ok(())
    }
    async fn mark_texted(&self, t: &str, caller: &str, at: DateTime<Utc>) -> Result<()> {
        for m in self
            .0
            .lock()
            .unwrap()
            .missed
            .iter_mut()
            .filter(|m| m.tenant_id == t && m.caller == caller && m.texted_at.is_none())
        {
            m.texted_at = Some(at);
        }
        Ok(())
    }
    async fn due_alarms(&self, cutoff: DateTime<Utc>) -> Result<Vec<MissedCall>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .missed
            .iter()
            .filter(|m| m.texted_at.is_none() && m.alarmed_at.is_none() && m.at <= cutoff)
            .cloned()
            .collect())
    }
    async fn mark_alarmed(&self, id: &str, at: DateTime<Utc>) -> Result<()> {
        if let Some(m) = self
            .0
            .lock()
            .unwrap()
            .missed
            .iter_mut()
            .find(|m| m.id == id)
        {
            m.alarmed_at = Some(at);
        }
        Ok(())
    }
    async fn save_call(&self, c: &CallRecord) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().calls, c, |x| x.id == c.id);
        Ok(())
    }
    async fn call_by_control_id(&self, id: &str) -> Result<Option<CallRecord>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .calls
            .iter()
            .find(|c| c.call_control_id == id)
            .cloned())
    }
    async fn add_job(&self, j: &DeferredJob) -> Result<()> {
        self.0.lock().unwrap().jobs.push(j.clone());
        Ok(())
    }
    async fn due_jobs(&self, now: DateTime<Utc>, limit: usize) -> Result<Vec<DeferredJob>> {
        let mut v: Vec<_> = self
            .0
            .lock()
            .unwrap()
            .jobs
            .iter()
            .filter(|j| !j.done && j.run_at <= now)
            .cloned()
            .collect();
        v.sort_by_key(|j| j.run_at);
        v.truncate(limit);
        Ok(v)
    }
    async fn finish_job(&self, id: &str) -> Result<()> {
        if let Some(j) = self.0.lock().unwrap().jobs.iter_mut().find(|j| j.id == id) {
            j.done = true;
        }
        Ok(())
    }
    async fn reschedule_job(&self, id: &str, run_at: DateTime<Utc>) -> Result<()> {
        if let Some(j) = self.0.lock().unwrap().jobs.iter_mut().find(|j| j.id == id) {
            j.run_at = run_at;
            j.attempts += 1;
        }
        Ok(())
    }
    async fn get_thread(&self, t: &str, p: &str) -> Result<Option<ThreadState>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .threads
            .iter()
            .find(|s| s.tenant_id == t && s.phone == p)
            .cloned())
    }
    async fn set_thread(&self, s: &ThreadState) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().threads, s, |x| {
            x.tenant_id == s.tenant_id && x.phone == s.phone
        });
        Ok(())
    }
    async fn clear_thread(&self, t: &str, p: &str) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .threads
            .retain(|s| !(s.tenant_id == t && s.phone == p));
        Ok(())
    }
    async fn get_brand(&self, o: &str) -> Result<Option<Brand>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .brands
            .iter()
            .find(|b| b.owner_id == o)
            .cloned())
    }
    async fn save_brand(&self, b: &Brand) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().brands, b, |x| {
            x.owner_id == b.owner_id
        });
        Ok(())
    }
    async fn get_agency(&self, id: &str) -> Result<Option<Agency>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .agencies
            .iter()
            .find(|a| a.id == id)
            .cloned())
    }
    async fn save_agency(&self, a: &Agency) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().agencies, a, |x| x.id == a.id);
        Ok(())
    }
    async fn get_hub_link(&self, t: &str) -> Result<Option<HubLink>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .hub_links
            .iter()
            .find(|l| l.tenant_id == t)
            .cloned())
    }
    async fn save_hub_link(&self, l: &HubLink) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().hub_links, l, |x| {
            x.tenant_id == l.tenant_id
        });
        Ok(())
    }
    async fn delete_hub_link(&self, t: &str) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .hub_links
            .retain(|l| l.tenant_id != t);
        Ok(())
    }
    async fn save_leak_check(&self, l: &LeakCheck) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().leak_checks, l, |x| x.id == l.id);
        Ok(())
    }
    async fn open_leak_check(&self, t: &str, p: &str) -> Result<Option<LeakCheck>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .leak_checks
            .iter()
            .filter(|l| l.tenant_id == t && l.phone == p && l.step != "ready")
            .max_by_key(|l| l.created_at)
            .cloned())
    }
    async fn save_lead(&self, l: &QualifiedLead) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().leads, l, |x| {
            x.tenant_id == l.tenant_id && x.phone == l.phone
        });
        Ok(())
    }
    async fn leads_for_tenant(&self, t: &str) -> Result<Vec<QualifiedLead>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .leads
            .iter()
            .filter(|l| l.tenant_id == t)
            .cloned()
            .collect())
    }
}
