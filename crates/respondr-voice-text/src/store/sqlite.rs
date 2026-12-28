//! SQLite implementation of [`Store`] (sqlx). Run [`SqliteStore::migrate`] once at startup, or
//! apply `migrations/sqlite/*.sql` with the app's own migration runner.

use super::Store;
use crate::config::Feature;
use crate::types::*;
use crate::{Error, Result};
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use sqlx::sqlite::{SqlitePool, SqliteRow};
use sqlx::Row;

pub struct SqliteStore {
    pub pool: SqlitePool,
}

fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Micros, true)
}
fn pt(s: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| Error::Store(e.to_string()))
}
fn opt_pt(s: Option<String>) -> Result<Option<DateTime<Utc>>> {
    s.map(|s| pt(&s)).transpose()
}
fn e(err: sqlx::Error) -> Error {
    Error::Store(err.to_string())
}
fn js<T: serde::Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|e| Error::Store(e.to_string()))
}
fn pj<T: serde::de::DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_str(s).map_err(|e| Error::Store(e.to_string()))
}
fn status_str(s: ConsentStatus) -> &'static str {
    match s {
        ConsentStatus::Granted => "granted",
        ConsentStatus::Revoked => "revoked",
    }
}
fn s(r: &SqliteRow, col: &str) -> String {
    r.get::<String, _>(col)
}

impl SqliteStore {
    pub async fn connect(url: &str) -> Result<Self> {
        let pool = SqlitePool::connect(url).await.map_err(e)?;
        Ok(Self { pool })
    }
    /// A private in-memory database (tests, local runs), already migrated.
    pub async fn memory() -> Result<Self> {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .map_err(e)?;
        let st = Self { pool };
        st.migrate().await?;
        Ok(st)
    }
    pub async fn migrate(&self) -> Result<()> {
        sqlx::migrate!("./migrations/sqlite")
            .run(&self.pool)
            .await
            .map_err(|x| Error::Store(x.to_string()))
    }

    fn tenant(r: &SqliteRow) -> Result<Tenant> {
        Ok(Tenant {
            id: r.get("id"),
            business_name: r.get("business_name"),
            timezone: r.get("timezone"),
            sending_number: r.get("sending_number"),
            call_connection_id: r.get("call_connection_id"),
            messaging_profile_id: r.get("messaging_profile_id"),
            owner_phone: r.get("owner_phone"),
            va_phone: r.get("va_phone"),
            agency_id: r.get("agency_id"),
            knowledge: pj(&s(r, "knowledge"))?,
        })
    }
    fn consent(r: &SqliteRow) -> Result<ConsentRecord> {
        Ok(ConsentRecord {
            id: r.get("id"),
            tenant_id: r.get("tenant_id"),
            phone: r.get("phone"),
            channel: Channel::parse(&s(r, "channel"))
                .ok_or_else(|| Error::Store("bad channel".into()))?,
            status: if s(r, "status") == "granted" {
                ConsentStatus::Granted
            } else {
                ConsentStatus::Revoked
            },
            source: r.get("source"),
            evidence: r.get("evidence"),
            captured_at: pt(&s(r, "captured_at"))?,
        })
    }
    fn missed(r: &SqliteRow) -> Result<MissedCall> {
        Ok(MissedCall {
            id: r.get("id"),
            tenant_id: r.get("tenant_id"),
            caller: r.get("caller"),
            at: pt(&s(r, "at"))?,
            texted_at: opt_pt(r.get("texted_at"))?,
            alarmed_at: opt_pt(r.get("alarmed_at"))?,
        })
    }
    fn job(r: &SqliteRow) -> Result<DeferredJob> {
        Ok(DeferredJob {
            id: r.get("id"),
            tenant_id: r.get("tenant_id"),
            phone: r.get("phone"),
            job: r.get("job"),
            payload: pj(&s(r, "payload"))?,
            run_at: pt(&s(r, "run_at"))?,
            attempts: r.get::<i64, _>("attempts") as u32,
            done: r.get::<i64, _>("done") != 0,
        })
    }
    fn leak(r: &SqliteRow) -> Result<LeakCheck> {
        Ok(LeakCheck {
            id: r.get("id"),
            tenant_id: r.get("tenant_id"),
            phone: r.get("phone"),
            business_name: r.get("business_name"),
            business_phone: r.get("business_phone"),
            step: r.get("step"),
            created_at: pt(&s(r, "created_at"))?,
        })
    }
}

#[async_trait]
impl Store for SqliteStore {
    async fn get_tenant(&self, id: &str) -> Result<Option<Tenant>> {
        sqlx::query("SELECT * FROM respondr_tenants WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(e)?
            .map(|r| Self::tenant(&r))
            .transpose()
    }
    async fn tenant_by_number(&self, n: &str) -> Result<Option<Tenant>> {
        sqlx::query("SELECT * FROM respondr_tenants WHERE sending_number = ?")
            .bind(n)
            .fetch_optional(&self.pool)
            .await
            .map_err(e)?
            .map(|r| Self::tenant(&r))
            .transpose()
    }
    async fn save_tenant(&self, t: &Tenant) -> Result<()> {
        sqlx::query(
            "INSERT INTO respondr_tenants (id, business_name, timezone, sending_number, call_connection_id, messaging_profile_id, owner_phone, va_phone, agency_id, knowledge)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET business_name = excluded.business_name, timezone = excluded.timezone, sending_number = excluded.sending_number,
               call_connection_id = excluded.call_connection_id, messaging_profile_id = excluded.messaging_profile_id, owner_phone = excluded.owner_phone,
               va_phone = excluded.va_phone, agency_id = excluded.agency_id, knowledge = excluded.knowledge",
        )
        .bind(&t.id)
        .bind(&t.business_name)
        .bind(&t.timezone)
        .bind(&t.sending_number)
        .bind(&t.call_connection_id)
        .bind(&t.messaging_profile_id)
        .bind(&t.owner_phone)
        .bind(&t.va_phone)
        .bind(&t.agency_id)
        .bind(js(&t.knowledge)?)
        .execute(&self.pool)
        .await
        .map_err(e)?;
        Ok(())
    }
    async fn tenants_for_agency(&self, a: &str) -> Result<Vec<Tenant>> {
        sqlx::query("SELECT * FROM respondr_tenants WHERE agency_id = ? ORDER BY business_name")
            .bind(a)
            .fetch_all(&self.pool)
            .await
            .map_err(e)?
            .iter()
            .map(Self::tenant)
            .collect()
    }
    async fn tenant_feature(&self, t: &str, f: Feature) -> Result<bool> {
        let v: Option<i64> = sqlx::query_scalar(
            "SELECT enabled FROM respondr_tenant_features WHERE tenant_id = ? AND feature = ?",
        )
        .bind(t)
        .bind(f.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(e)?;
        // Default ON: no row means switched on; only an explicit `enabled = 0` row turns it off.
        Ok(v.unwrap_or(1) != 0)
    }
    async fn set_tenant_feature(&self, t: &str, f: Feature, on: bool) -> Result<()> {
        sqlx::query("INSERT INTO respondr_tenant_features (tenant_id, feature, enabled) VALUES (?, ?, ?) ON CONFLICT(tenant_id, feature) DO UPDATE SET enabled = excluded.enabled")
            .bind(t)
            .bind(f.as_str())
            .bind(on as i64)
            .execute(&self.pool)
            .await
            .map_err(e)?;
        Ok(())
    }
    async fn add_consent(&self, r: &ConsentRecord) -> Result<()> {
        sqlx::query("INSERT INTO respondr_consents (id, tenant_id, phone, channel, status, source, evidence, captured_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&r.id)
            .bind(&r.tenant_id)
            .bind(&r.phone)
            .bind(r.channel.as_str())
            .bind(status_str(r.status))
            .bind(&r.source)
            .bind(&r.evidence)
            .bind(ts(r.captured_at))
            .execute(&self.pool)
            .await
            .map_err(e)?;
        Ok(())
    }
    async fn latest_consent(&self, t: &str, p: &str, ch: Channel) -> Result<Option<ConsentRecord>> {
        sqlx::query("SELECT * FROM respondr_consents WHERE tenant_id = ? AND phone = ? AND channel = ? ORDER BY captured_at DESC, rowid DESC LIMIT 1")
            .bind(t)
            .bind(p)
            .bind(ch.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(e)?
            .map(|r| Self::consent(&r))
            .transpose()
    }
    async fn consents_for_tenant(&self, t: &str) -> Result<Vec<ConsentRecord>> {
        sqlx::query(
            "SELECT * FROM respondr_consents WHERE tenant_id = ? ORDER BY captured_at, rowid",
        )
        .bind(t)
        .fetch_all(&self.pool)
        .await
        .map_err(e)?
        .iter()
        .map(Self::consent)
        .collect()
    }
    async fn suppress(
        &self,
        t: &str,
        p: &str,
        ch: Channel,
        reason: &str,
        at: DateTime<Utc>,
    ) -> Result<()> {
        sqlx::query("INSERT OR IGNORE INTO respondr_suppressions (tenant_id, phone, channel, reason, at) VALUES (?, ?, ?, ?, ?)")
            .bind(t)
            .bind(p)
            .bind(ch.as_str())
            .bind(reason)
            .bind(ts(at))
            .execute(&self.pool)
            .await
            .map_err(e)?;
        Ok(())
    }
    async fn unsuppress(&self, t: &str, p: &str, ch: Channel) -> Result<()> {
        sqlx::query(
            "DELETE FROM respondr_suppressions WHERE tenant_id = ? AND phone = ? AND channel = ?",
        )
        .bind(t)
        .bind(p)
        .bind(ch.as_str())
        .execute(&self.pool)
        .await
        .map_err(e)?;
        Ok(())
    }
    async fn is_suppressed(&self, t: &str, p: &str, ch: Channel) -> Result<bool> {
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM respondr_suppressions WHERE tenant_id = ? AND phone = ? AND channel = ?").bind(t).bind(p).bind(ch.as_str()).fetch_one(&self.pool).await.map_err(e)?;
        Ok(n > 0)
    }
    async fn log_outbound(&self, l: &OutboundLog) -> Result<()> {
        sqlx::query("INSERT INTO respondr_outbound (tenant_id, phone, channel, kind, at, body) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(&l.tenant_id)
            .bind(&l.phone)
            .bind(l.channel.as_str())
            .bind(l.kind.as_str())
            .bind(ts(l.at))
            .bind(&l.body)
            .execute(&self.pool)
            .await
            .map_err(e)?;
        Ok(())
    }
    async fn count_unprompted(
        &self,
        t: &str,
        p: &str,
        ch: Channel,
        since: DateTime<Utc>,
    ) -> Result<u32> {
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM respondr_outbound WHERE tenant_id = ? AND phone = ? AND channel = ? AND kind = 'unprompted' AND at >= ?")
            .bind(t)
            .bind(p)
            .bind(ch.as_str())
            .bind(ts(since))
            .fetch_one(&self.pool)
            .await
            .map_err(e)?;
        Ok(n as u32)
    }
    async fn get_registration(&self, t: &str) -> Result<Option<TendlcRegistration>> {
        let Some(r) = sqlx::query("SELECT * FROM respondr_tendlc WHERE tenant_id = ?")
            .bind(t)
            .fetch_optional(&self.pool)
            .await
            .map_err(e)?
        else {
            return Ok(None);
        };
        Ok(Some(TendlcRegistration {
            tenant_id: r.get("tenant_id"),
            intake: pj(&s(&r, "intake"))?,
            status: TendlcStatus::parse(&s(&r, "status"))
                .ok_or_else(|| Error::Store("bad status".into()))?,
            campaign_id: r.get("campaign_id"),
            updated_at: pt(&s(&r, "updated_at"))?,
        }))
    }
    async fn save_registration(&self, r: &TendlcRegistration) -> Result<()> {
        sqlx::query(
            "INSERT INTO respondr_tendlc (tenant_id, intake, status, campaign_id, updated_at) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(tenant_id) DO UPDATE SET intake = excluded.intake, status = excluded.status, campaign_id = excluded.campaign_id, updated_at = excluded.updated_at",
        )
        .bind(&r.tenant_id)
        .bind(js(&r.intake)?)
        .bind(r.status.as_str())
        .bind(&r.campaign_id)
        .bind(ts(r.updated_at))
        .execute(&self.pool)
        .await
        .map_err(e)?;
        Ok(())
    }
    async fn get_kill(&self, t: &str) -> Result<Option<KillSwitch>> {
        let Some(r) = sqlx::query("SELECT * FROM respondr_kill_switch WHERE tenant_id = ?")
            .bind(t)
            .fetch_optional(&self.pool)
            .await
            .map_err(e)?
        else {
            return Ok(None);
        };
        Ok(Some(KillSwitch {
            tenant_id: r.get("tenant_id"),
            on: r.get::<i64, _>("enabled") != 0,
            reason: r.get("reason"),
            set_by: r.get("set_by"),
            at: pt(&s(&r, "at"))?,
        }))
    }
    async fn set_kill(&self, k: &KillSwitch) -> Result<()> {
        sqlx::query(
            "INSERT INTO respondr_kill_switch (tenant_id, enabled, reason, set_by, at) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(tenant_id) DO UPDATE SET enabled = excluded.enabled, reason = excluded.reason, set_by = excluded.set_by, at = excluded.at",
        )
        .bind(&k.tenant_id)
        .bind(k.on as i64)
        .bind(&k.reason)
        .bind(&k.set_by)
        .bind(ts(k.at))
        .execute(&self.pool)
        .await
        .map_err(e)?;
        Ok(())
    }
    async fn add_missed_call(&self, m: &MissedCall) -> Result<()> {
        sqlx::query("INSERT INTO respondr_missed_calls (id, tenant_id, caller, at, texted_at, alarmed_at) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(&m.id)
            .bind(&m.tenant_id)
            .bind(&m.caller)
            .bind(ts(m.at))
            .bind(m.texted_at.map(ts))
            .bind(m.alarmed_at.map(ts))
            .execute(&self.pool)
            .await
            .map_err(e)?;
        Ok(())
    }
    async fn mark_texted(&self, t: &str, caller: &str, at: DateTime<Utc>) -> Result<()> {
        sqlx::query("UPDATE respondr_missed_calls SET texted_at = ? WHERE tenant_id = ? AND caller = ? AND texted_at IS NULL").bind(ts(at)).bind(t).bind(caller).execute(&self.pool).await.map_err(e)?;
        Ok(())
    }
    async fn due_alarms(&self, cutoff: DateTime<Utc>) -> Result<Vec<MissedCall>> {
        sqlx::query("SELECT * FROM respondr_missed_calls WHERE texted_at IS NULL AND alarmed_at IS NULL AND at <= ? ORDER BY at LIMIT 200")
            .bind(ts(cutoff))
            .fetch_all(&self.pool)
            .await
            .map_err(e)?
            .iter()
            .map(Self::missed)
            .collect()
    }
    async fn mark_alarmed(&self, id: &str, at: DateTime<Utc>) -> Result<()> {
        sqlx::query("UPDATE respondr_missed_calls SET alarmed_at = ? WHERE id = ?")
            .bind(ts(at))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(e)?;
        Ok(())
    }
    async fn save_call(&self, c: &CallRecord) -> Result<()> {
        sqlx::query(
            "INSERT INTO respondr_calls (id, tenant_id, call_control_id, purpose, caller, started_at, record) VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET purpose = excluded.purpose, record = excluded.record",
        )
        .bind(&c.id)
        .bind(&c.tenant_id)
        .bind(&c.call_control_id)
        .bind(&c.purpose)
        .bind(&c.caller)
        .bind(ts(c.started_at))
        .bind(js(c)?)
        .execute(&self.pool)
        .await
        .map_err(e)?;
        Ok(())
    }
    async fn call_by_control_id(&self, id: &str) -> Result<Option<CallRecord>> {
        let v: Option<String> =
            sqlx::query_scalar("SELECT record FROM respondr_calls WHERE call_control_id = ?")
                .bind(id)
                .fetch_optional(&self.pool)
                .await
                .map_err(e)?;
        v.map(|s| pj(&s)).transpose()
    }
    async fn add_job(&self, j: &DeferredJob) -> Result<()> {
        sqlx::query("INSERT INTO respondr_jobs (id, tenant_id, phone, job, payload, run_at, attempts, done) VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&j.id)
            .bind(&j.tenant_id)
            .bind(&j.phone)
            .bind(&j.job)
            .bind(js(&j.payload)?)
            .bind(ts(j.run_at))
            .bind(j.attempts as i64)
            .bind(j.done as i64)
            .execute(&self.pool)
            .await
            .map_err(e)?;
        Ok(())
    }
    async fn due_jobs(&self, now: DateTime<Utc>, limit: usize) -> Result<Vec<DeferredJob>> {
        sqlx::query(
            "SELECT * FROM respondr_jobs WHERE done = 0 AND run_at <= ? ORDER BY run_at LIMIT ?",
        )
        .bind(ts(now))
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(e)?
        .iter()
        .map(Self::job)
        .collect()
    }
    async fn finish_job(&self, id: &str) -> Result<()> {
        sqlx::query("UPDATE respondr_jobs SET done = 1 WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(e)?;
        Ok(())
    }
    async fn reschedule_job(&self, id: &str, run_at: DateTime<Utc>) -> Result<()> {
        sqlx::query("UPDATE respondr_jobs SET run_at = ?, attempts = attempts + 1 WHERE id = ?")
            .bind(ts(run_at))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(e)?;
        Ok(())
    }
    async fn get_thread(&self, t: &str, p: &str) -> Result<Option<ThreadState>> {
        let Some(r) =
            sqlx::query("SELECT * FROM respondr_threads WHERE tenant_id = ? AND phone = ?")
                .bind(t)
                .bind(p)
                .fetch_optional(&self.pool)
                .await
                .map_err(e)?
        else {
            return Ok(None);
        };
        Ok(Some(ThreadState {
            tenant_id: r.get("tenant_id"),
            phone: r.get("phone"),
            kind: r.get("kind"),
            data: pj(&s(&r, "data"))?,
            expires_at: pt(&s(&r, "expires_at"))?,
        }))
    }
    async fn set_thread(&self, st: &ThreadState) -> Result<()> {
        sqlx::query(
            "INSERT INTO respondr_threads (tenant_id, phone, kind, data, expires_at) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(tenant_id, phone) DO UPDATE SET kind = excluded.kind, data = excluded.data, expires_at = excluded.expires_at",
        )
        .bind(&st.tenant_id)
        .bind(&st.phone)
        .bind(&st.kind)
        .bind(js(&st.data)?)
        .bind(ts(st.expires_at))
        .execute(&self.pool)
        .await
        .map_err(e)?;
        Ok(())
    }
    async fn clear_thread(&self, t: &str, p: &str) -> Result<()> {
        sqlx::query("DELETE FROM respondr_threads WHERE tenant_id = ? AND phone = ?")
            .bind(t)
            .bind(p)
            .execute(&self.pool)
            .await
            .map_err(e)?;
        Ok(())
    }
    async fn get_brand(&self, o: &str) -> Result<Option<Brand>> {
        let v: Option<String> =
            sqlx::query_scalar("SELECT record FROM respondr_brands WHERE owner_id = ?")
                .bind(o)
                .fetch_optional(&self.pool)
                .await
                .map_err(e)?;
        v.map(|s| pj(&s)).transpose()
    }
    async fn save_brand(&self, b: &Brand) -> Result<()> {
        sqlx::query("INSERT INTO respondr_brands (owner_id, record) VALUES (?, ?) ON CONFLICT(owner_id) DO UPDATE SET record = excluded.record")
            .bind(&b.owner_id)
            .bind(js(b)?)
            .execute(&self.pool)
            .await
            .map_err(e)?;
        Ok(())
    }
    async fn get_agency(&self, id: &str) -> Result<Option<Agency>> {
        let r = sqlx::query("SELECT * FROM respondr_agencies WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(e)?;
        Ok(r.map(|r| Agency {
            id: r.get("id"),
            name: r.get("name"),
            owner_email: r.get("owner_email"),
        }))
    }
    async fn save_agency(&self, a: &Agency) -> Result<()> {
        sqlx::query("INSERT INTO respondr_agencies (id, name, owner_email) VALUES (?, ?, ?) ON CONFLICT(id) DO UPDATE SET name = excluded.name, owner_email = excluded.owner_email")
            .bind(&a.id)
            .bind(&a.name)
            .bind(&a.owner_email)
            .execute(&self.pool)
            .await
            .map_err(e)?;
        Ok(())
    }
    async fn get_hub_link(&self, t: &str) -> Result<Option<HubLink>> {
        let Some(r) = sqlx::query("SELECT * FROM respondr_hub_links WHERE tenant_id = ?")
            .bind(t)
            .fetch_optional(&self.pool)
            .await
            .map_err(e)?
        else {
            return Ok(None);
        };
        Ok(Some(HubLink {
            tenant_id: r.get("tenant_id"),
            hub_base_url: r.get("hub_base_url"),
            deployment_key: r.get("deployment_key"),
            shared_secret: r.get("shared_secret"),
            mode: r.get("mode"),
            linked_at: pt(&s(&r, "linked_at"))?,
        }))
    }
    async fn save_hub_link(&self, l: &HubLink) -> Result<()> {
        sqlx::query(
            "INSERT INTO respondr_hub_links (tenant_id, hub_base_url, deployment_key, shared_secret, mode, linked_at) VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(tenant_id) DO UPDATE SET hub_base_url = excluded.hub_base_url, deployment_key = excluded.deployment_key,
               shared_secret = excluded.shared_secret, mode = excluded.mode, linked_at = excluded.linked_at",
        )
        .bind(&l.tenant_id)
        .bind(&l.hub_base_url)
        .bind(&l.deployment_key)
        .bind(&l.shared_secret)
        .bind(&l.mode)
        .bind(ts(l.linked_at))
        .execute(&self.pool)
        .await
        .map_err(e)?;
        Ok(())
    }
    async fn delete_hub_link(&self, t: &str) -> Result<()> {
        sqlx::query("DELETE FROM respondr_hub_links WHERE tenant_id = ?")
            .bind(t)
            .execute(&self.pool)
            .await
            .map_err(e)?;
        Ok(())
    }
    async fn save_leak_check(&self, l: &LeakCheck) -> Result<()> {
        sqlx::query(
            "INSERT INTO respondr_leak_checks (id, tenant_id, phone, business_name, business_phone, step, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET business_name = excluded.business_name, business_phone = excluded.business_phone, step = excluded.step",
        )
        .bind(&l.id)
        .bind(&l.tenant_id)
        .bind(&l.phone)
        .bind(&l.business_name)
        .bind(&l.business_phone)
        .bind(&l.step)
        .bind(ts(l.created_at))
        .execute(&self.pool)
        .await
        .map_err(e)?;
        Ok(())
    }
    async fn open_leak_check(&self, t: &str, p: &str) -> Result<Option<LeakCheck>> {
        sqlx::query("SELECT * FROM respondr_leak_checks WHERE tenant_id = ? AND phone = ? AND step <> 'ready' ORDER BY created_at DESC LIMIT 1")
            .bind(t)
            .bind(p)
            .fetch_optional(&self.pool)
            .await
            .map_err(e)?
            .map(|r| Self::leak(&r))
            .transpose()
    }
    async fn save_lead(&self, l: &QualifiedLead) -> Result<()> {
        sqlx::query("INSERT INTO respondr_leads (tenant_id, phone, record) VALUES (?, ?, ?) ON CONFLICT(tenant_id, phone) DO UPDATE SET record = excluded.record")
            .bind(&l.tenant_id)
            .bind(&l.phone)
            .bind(js(l)?)
            .execute(&self.pool)
            .await
            .map_err(e)?;
        Ok(())
    }
    async fn leads_for_tenant(&self, t: &str) -> Result<Vec<QualifiedLead>> {
        let v: Vec<String> =
            sqlx::query_scalar("SELECT record FROM respondr_leads WHERE tenant_id = ?")
                .bind(t)
                .fetch_all(&self.pool)
                .await
                .map_err(e)?;
        v.iter().map(|x| pj(x)).collect()
    }
}
