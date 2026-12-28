//! Postgres implementation of [`Store`] (sqlx 0.8). Tables come from
//! `migrations/postgres/20261227000001_respondr_voice_text.sql`; the host app runs its own
//! migration runner (see `migrations/000124_respondr_voice_text.sql`), so this type only binds
//! queries to an existing `PgPool`. Same logic as `sqlite.rs`, Postgres dialect.

use super::Store;
use crate::config::Feature;
use crate::types::*;
use crate::{Error, Result};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::postgres::{PgPool, PgRow};
use sqlx::Row;

/// Postgres store over the `respondr_*` tables.
///
/// The host passes its SERVICE pool (`app.service = on`): every `respondr_*` table carrying a
/// `tenant_id` is under the standard `tenant_isolation` policy, which passes in service scope.
#[derive(Clone)]
pub struct PgStore {
    pub pool: PgPool,
}

impl PgStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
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
    fn s(r: &PgRow, col: &str) -> String {
        r.get::<String, _>(col)
    }
    fn ts(t: DateTime<Utc>) -> String {
        t.to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
    }
    fn pt(s: &str) -> Result<DateTime<Utc>> {
        DateTime::parse_from_rfc3339(s)
            .map(|d| d.with_timezone(&Utc))
            .map_err(|e| Error::Store(e.to_string()))
    }
    fn opt_pt(s: Option<String>) -> Result<Option<DateTime<Utc>>> {
        s.map(|s| Self::pt(&s)).transpose()
    }
    fn i32_of(r: &PgRow, col: &str) -> i32 {
        r.get::<i32, _>(col)
    }
    fn i_opt(r: &PgRow, col: &str) -> Option<String> {
        r.get::<Option<String>, _>(col)
    }
    fn tenant(r: &PgRow) -> Result<Tenant> {
        Ok(Tenant {
            id: r.get::<String, _>("id"),
            business_name: r.get::<String, _>("business_name"),
            timezone: r.get::<String, _>("timezone"),
            sending_number: r.get::<Option<String>, _>("sending_number"),
            call_connection_id: r.get::<Option<String>, _>("call_connection_id"),
            messaging_profile_id: r.get::<Option<String>, _>("messaging_profile_id"),
            owner_phone: r.get::<Option<String>, _>("owner_phone"),
            va_phone: r.get::<Option<String>, _>("va_phone"),
            agency_id: r.get::<Option<String>, _>("agency_id"),
            knowledge: Self::pj(&Self::s(r, "knowledge"))?,
        })
    }
    fn consent(r: &PgRow) -> Result<ConsentRecord> {
        Ok(ConsentRecord {
            id: r.get::<String, _>("id"),
            tenant_id: r.get::<String, _>("tenant_id"),
            phone: r.get::<String, _>("phone"),
            channel: Channel::parse(&Self::s(r, "channel"))
                .ok_or_else(|| Error::Store("bad channel".into()))?,
            status: if Self::s(r, "status") == "granted" {
                ConsentStatus::Granted
            } else {
                ConsentStatus::Revoked
            },
            source: r.get::<String, _>("source"),
            evidence: r.get::<String, _>("evidence"),
            captured_at: Self::pt(&Self::s(r, "captured_at"))?,
        })
    }
    fn missed(r: &PgRow) -> Result<MissedCall> {
        Ok(MissedCall {
            id: r.get::<String, _>("id"),
            tenant_id: r.get::<String, _>("tenant_id"),
            caller: r.get::<String, _>("caller"),
            at: Self::pt(&Self::s(r, "at"))?,
            texted_at: Self::opt_pt(Self::i_opt(r, "texted_at"))?,
            alarmed_at: Self::opt_pt(Self::i_opt(r, "alarmed_at"))?,
        })
    }
    fn job(r: &PgRow) -> Result<DeferredJob> {
        Ok(DeferredJob {
            id: r.get::<String, _>("id"),
            tenant_id: r.get::<String, _>("tenant_id"),
            phone: r.get::<String, _>("phone"),
            job: r.get::<String, _>("job"),
            payload: Self::pj(&Self::s(r, "payload"))?,
            run_at: Self::pt(&Self::s(r, "run_at"))?,
            attempts: Self::i32_of(r, "attempts") as u32,
            done: Self::i32_of(r, "done") != 0,
        })
    }
    fn leak(r: &PgRow) -> Result<LeakCheck> {
        Ok(LeakCheck {
            id: r.get::<String, _>("id"),
            tenant_id: r.get::<String, _>("tenant_id"),
            phone: r.get::<String, _>("phone"),
            business_name: r.get::<Option<String>, _>("business_name"),
            business_phone: r.get::<Option<String>, _>("business_phone"),
            step: r.get::<String, _>("step"),
            created_at: Self::pt(&Self::s(r, "created_at"))?,
        })
    }
}

#[async_trait]
impl Store for PgStore {
    async fn get_tenant(&self, id: &str) -> Result<Option<Tenant>> {
        sqlx::query("SELECT * FROM respondr_tenants WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(Self::e)?
            .map(|r| Self::tenant(&r))
            .transpose()
    }
    async fn tenant_by_number(&self, n: &str) -> Result<Option<Tenant>> {
        sqlx::query("SELECT * FROM respondr_tenants WHERE sending_number = $1")
            .bind(n)
            .fetch_optional(&self.pool)
            .await
            .map_err(Self::e)?
            .map(|r| Self::tenant(&r))
            .transpose()
    }
    async fn save_tenant(&self, t: &Tenant) -> Result<()> {
        sqlx::query(
            "INSERT INTO respondr_tenants (id, business_name, timezone, sending_number, call_connection_id, messaging_profile_id, owner_phone, va_phone, agency_id, knowledge)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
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
        .bind(Self::js(&t.knowledge)?)
        .execute(&self.pool)
        .await
        .map_err(Self::e)?;
        Ok(())
    }
    async fn tenants_for_agency(&self, a: &str) -> Result<Vec<Tenant>> {
        sqlx::query("SELECT * FROM respondr_tenants WHERE agency_id = $1 ORDER BY business_name")
            .bind(a)
            .fetch_all(&self.pool)
            .await
            .map_err(Self::e)?
            .iter()
            .map(Self::tenant)
            .collect()
    }
    async fn tenant_feature(&self, t: &str, f: Feature) -> Result<bool> {
        let v: Option<i32> = sqlx::query_scalar(
            "SELECT enabled FROM respondr_tenant_features WHERE tenant_id = $1 AND feature = $2",
        )
        .bind(t)
        .bind(f.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(Self::e)?;
        // Default ON: a client account (or a feature added after the account) with no row is
        // switched on; only an explicit `enabled = 0` row turns a capability off for that client
        // (David's standing rule, Duet 01MAY9P0W58AXFS99VSQD0MX43).
        Ok(v.unwrap_or(1) != 0)
    }
    async fn set_tenant_feature(&self, t: &str, f: Feature, on: bool) -> Result<()> {
        sqlx::query("INSERT INTO respondr_tenant_features (tenant_id, feature, enabled) VALUES ($1, $2, $3) ON CONFLICT(tenant_id, feature) DO UPDATE SET enabled = excluded.enabled")
            .bind(t)
            .bind(f.as_str())
            .bind(on as i32)
            .execute(&self.pool)
            .await
            .map_err(Self::e)?;
        Ok(())
    }
    async fn add_consent(&self, r: &ConsentRecord) -> Result<()> {
        sqlx::query("INSERT INTO respondr_consents (id, tenant_id, phone, channel, status, source, evidence, captured_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)")
            .bind(&r.id)
            .bind(&r.tenant_id)
            .bind(&r.phone)
            .bind(r.channel.as_str())
            .bind(Self::status_str(r.status))
            .bind(&r.source)
            .bind(&r.evidence)
            .bind(Self::ts(r.captured_at))
            .execute(&self.pool)
            .await
            .map_err(Self::e)?;
        Ok(())
    }
    async fn latest_consent(&self, t: &str, p: &str, ch: Channel) -> Result<Option<ConsentRecord>> {
        sqlx::query("SELECT * FROM respondr_consents WHERE tenant_id = $1 AND phone = $2 AND channel = $3 ORDER BY captured_at DESC, id DESC LIMIT 1")
            .bind(t)
            .bind(p)
            .bind(ch.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(Self::e)?
            .map(|r| Self::consent(&r))
            .transpose()
    }
    async fn consents_for_tenant(&self, t: &str) -> Result<Vec<ConsentRecord>> {
        sqlx::query("SELECT * FROM respondr_consents WHERE tenant_id = $1 ORDER BY captured_at, id")
            .bind(t)
            .fetch_all(&self.pool)
            .await
            .map_err(Self::e)?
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
        sqlx::query("INSERT INTO respondr_suppressions (tenant_id, phone, channel, reason, at) VALUES ($1, $2, $3, $4, $5)")
            .bind(t)
            .bind(p)
            .bind(ch.as_str())
            .bind(reason)
            .bind(Self::ts(at))
            .execute(&self.pool)
            .await
            .map_err(Self::e)?;
        Ok(())
    }
    async fn unsuppress(&self, t: &str, p: &str, ch: Channel) -> Result<()> {
        sqlx::query("DELETE FROM respondr_suppressions WHERE tenant_id = $1 AND phone = $2 AND channel = $3").bind(t).bind(p).bind(ch.as_str()).execute(&self.pool).await.map_err(Self::e)?;
        Ok(())
    }
    async fn is_suppressed(&self, t: &str, p: &str, ch: Channel) -> Result<bool> {
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM respondr_suppressions WHERE tenant_id = $1 AND phone = $2 AND channel = $3").bind(t).bind(p).bind(ch.as_str()).fetch_one(&self.pool).await.map_err(Self::e)?;
        Ok(n > 0)
    }
    async fn log_outbound(&self, l: &OutboundLog) -> Result<()> {
        sqlx::query("INSERT INTO respondr_outbound (tenant_id, phone, channel, kind, at, body) VALUES ($1, $2, $3, $4, $5, $6)")
            .bind(&l.tenant_id)
            .bind(&l.phone)
            .bind(l.channel.as_str())
            .bind(l.kind.as_str())
            .bind(Self::ts(l.at))
            .bind(&l.body)
            .execute(&self.pool)
            .await
            .map_err(Self::e)?;
        Ok(())
    }
    async fn count_unprompted(
        &self,
        t: &str,
        p: &str,
        ch: Channel,
        since: DateTime<Utc>,
    ) -> Result<u32> {
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM respondr_outbound WHERE tenant_id = $1 AND phone = $2 AND channel = $3 AND kind = 'unprompted' AND at >= $4")
            .bind(t)
            .bind(p)
            .bind(ch.as_str())
            .bind(Self::ts(since))
            .fetch_one(&self.pool)
            .await
            .map_err(Self::e)?;
        Ok(n as u32)
    }
    async fn get_registration(&self, t: &str) -> Result<Option<TendlcRegistration>> {
        let Some(r) = sqlx::query("SELECT * FROM respondr_tendlc WHERE tenant_id = $1")
            .bind(t)
            .fetch_optional(&self.pool)
            .await
            .map_err(Self::e)?
        else {
            return Ok(None);
        };
        Ok(Some(TendlcRegistration {
            tenant_id: r.get("tenant_id"),
            intake: Self::pj(&Self::s(&r, "intake"))?,
            status: TendlcStatus::parse(&Self::s(&r, "status"))
                .ok_or_else(|| Error::Store("bad status".into()))?,
            campaign_id: r.get("campaign_id"),
            updated_at: Self::pt(&Self::s(&r, "updated_at"))?,
        }))
    }
    async fn save_registration(&self, r: &TendlcRegistration) -> Result<()> {
        sqlx::query(
            "INSERT INTO respondr_tendlc (tenant_id, intake, status, campaign_id, updated_at) VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT(tenant_id) DO UPDATE SET intake = excluded.intake, status = excluded.status, campaign_id = excluded.campaign_id, updated_at = excluded.updated_at",
        )
        .bind(&r.tenant_id)
        .bind(Self::js(&r.intake)?)
        .bind(r.status.as_str())
        .bind(&r.campaign_id)
        .bind(Self::ts(r.updated_at))
        .execute(&self.pool)
        .await
        .map_err(Self::e)?;
        Ok(())
    }
    async fn get_kill(&self, t: &str) -> Result<Option<KillSwitch>> {
        let Some(r) = sqlx::query("SELECT * FROM respondr_kill_switch WHERE tenant_id = $1")
            .bind(t)
            .fetch_optional(&self.pool)
            .await
            .map_err(Self::e)?
        else {
            return Ok(None);
        };
        Ok(Some(KillSwitch {
            tenant_id: r.get("tenant_id"),
            on: Self::i32_of(&r, "enabled") != 0,
            reason: r.get("reason"),
            set_by: r.get("set_by"),
            at: Self::pt(&Self::s(&r, "at"))?,
        }))
    }
    async fn set_kill(&self, k: &KillSwitch) -> Result<()> {
        sqlx::query(
            "INSERT INTO respondr_kill_switch (tenant_id, enabled, reason, set_by, at) VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT(tenant_id) DO UPDATE SET enabled = excluded.enabled, reason = excluded.reason, set_by = excluded.set_by, at = excluded.at",
        )
        .bind(&k.tenant_id)
        .bind(k.on as i32)
        .bind(&k.reason)
        .bind(&k.set_by)
        .bind(Self::ts(k.at))
        .execute(&self.pool)
        .await
        .map_err(Self::e)?;
        Ok(())
    }
    async fn add_missed_call(&self, m: &MissedCall) -> Result<()> {
        sqlx::query("INSERT INTO respondr_missed_calls (id, tenant_id, caller, at, texted_at, alarmed_at) VALUES ($1, $2, $3, $4, $5, $6)")
            .bind(&m.id)
            .bind(&m.tenant_id)
            .bind(&m.caller)
            .bind(Self::ts(m.at))
            .bind(m.texted_at.map(Self::ts))
            .bind(m.alarmed_at.map(Self::ts))
            .execute(&self.pool)
            .await
            .map_err(Self::e)?;
        Ok(())
    }
    async fn mark_texted(&self, t: &str, caller: &str, at: DateTime<Utc>) -> Result<()> {
        sqlx::query("UPDATE respondr_missed_calls SET texted_at = $1 WHERE tenant_id = $2 AND caller = $3 AND texted_at IS NULL").bind(Self::ts(at)).bind(t).bind(caller).execute(&self.pool).await.map_err(Self::e)?;
        Ok(())
    }
    async fn due_alarms(&self, cutoff: DateTime<Utc>) -> Result<Vec<MissedCall>> {
        sqlx::query("SELECT * FROM respondr_missed_calls WHERE texted_at IS NULL AND alarmed_at IS NULL AND at <= $1 ORDER BY at LIMIT 200")
            .bind(Self::ts(cutoff))
            .fetch_all(&self.pool)
            .await
            .map_err(Self::e)?
            .iter()
            .map(Self::missed)
            .collect()
    }
    async fn mark_alarmed(&self, id: &str, at: DateTime<Utc>) -> Result<()> {
        sqlx::query("UPDATE respondr_missed_calls SET alarmed_at = $1 WHERE id = $2")
            .bind(Self::ts(at))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(Self::e)?;
        Ok(())
    }
    async fn save_call(&self, c: &CallRecord) -> Result<()> {
        sqlx::query(
            "INSERT INTO respondr_calls (id, tenant_id, call_control_id, purpose, caller, started_at, record) VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT(id) DO UPDATE SET purpose = excluded.purpose, record = excluded.record",
        )
        .bind(&c.id)
        .bind(&c.tenant_id)
        .bind(&c.call_control_id)
        .bind(&c.purpose)
        .bind(&c.caller)
        .bind(Self::ts(c.started_at))
        .bind(Self::js(c)?)
        .execute(&self.pool)
        .await
        .map_err(Self::e)?;
        Ok(())
    }
    async fn call_by_control_id(&self, id: &str) -> Result<Option<CallRecord>> {
        let v: Option<String> =
            sqlx::query_scalar("SELECT record FROM respondr_calls WHERE call_control_id = $1")
                .bind(id)
                .fetch_optional(&self.pool)
                .await
                .map_err(Self::e)?;
        v.map(|s| Self::pj(&s)).transpose()
    }
    async fn add_job(&self, j: &DeferredJob) -> Result<()> {
        sqlx::query("INSERT INTO respondr_jobs (id, tenant_id, phone, job, payload, run_at, attempts, done) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)")
            .bind(&j.id)
            .bind(&j.tenant_id)
            .bind(&j.phone)
            .bind(&j.job)
            .bind(Self::js(&j.payload)?)
            .bind(Self::ts(j.run_at))
            .bind(j.attempts as i32)
            .bind(j.done as i32)
            .execute(&self.pool)
            .await
            .map_err(Self::e)?;
        Ok(())
    }
    async fn due_jobs(&self, now: DateTime<Utc>, limit: usize) -> Result<Vec<DeferredJob>> {
        sqlx::query(
            "SELECT * FROM respondr_jobs WHERE done = 0 AND run_at <= $1 ORDER BY run_at LIMIT $2",
        )
        .bind(Self::ts(now))
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(Self::e)?
        .iter()
        .map(Self::job)
        .collect()
    }
    async fn finish_job(&self, id: &str) -> Result<()> {
        sqlx::query("UPDATE respondr_jobs SET done = 1 WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(Self::e)?;
        Ok(())
    }
    async fn reschedule_job(&self, id: &str, run_at: DateTime<Utc>) -> Result<()> {
        sqlx::query("UPDATE respondr_jobs SET run_at = $1, attempts = attempts + 1 WHERE id = $2")
            .bind(Self::ts(run_at))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(Self::e)?;
        Ok(())
    }
    async fn get_thread(&self, t: &str, p: &str) -> Result<Option<ThreadState>> {
        let Some(r) =
            sqlx::query("SELECT * FROM respondr_threads WHERE tenant_id = $1 AND phone = $2")
                .bind(t)
                .bind(p)
                .fetch_optional(&self.pool)
                .await
                .map_err(Self::e)?
        else {
            return Ok(None);
        };
        Ok(Some(ThreadState {
            tenant_id: r.get("tenant_id"),
            phone: r.get("phone"),
            kind: r.get("kind"),
            data: Self::pj(&Self::s(&r, "data"))?,
            expires_at: Self::pt(&Self::s(&r, "expires_at"))?,
        }))
    }
    async fn set_thread(&self, st: &ThreadState) -> Result<()> {
        sqlx::query(
            "INSERT INTO respondr_threads (tenant_id, phone, kind, data, expires_at) VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT(tenant_id, phone) DO UPDATE SET kind = excluded.kind, data = excluded.data, expires_at = excluded.expires_at",
        )
        .bind(&st.tenant_id)
        .bind(&st.phone)
        .bind(&st.kind)
        .bind(Self::js(&st.data)?)
        .bind(Self::ts(st.expires_at))
        .execute(&self.pool)
        .await
        .map_err(Self::e)?;
        Ok(())
    }
    async fn clear_thread(&self, t: &str, p: &str) -> Result<()> {
        sqlx::query("DELETE FROM respondr_threads WHERE tenant_id = $1 AND phone = $2")
            .bind(t)
            .bind(p)
            .execute(&self.pool)
            .await
            .map_err(Self::e)?;
        Ok(())
    }
    async fn get_brand(&self, o: &str) -> Result<Option<Brand>> {
        let v: Option<String> =
            sqlx::query_scalar("SELECT record FROM respondr_brands WHERE owner_id = $1")
                .bind(o)
                .fetch_optional(&self.pool)
                .await
                .map_err(Self::e)?;
        v.map(|s| Self::pj(&s)).transpose()
    }
    async fn save_brand(&self, b: &Brand) -> Result<()> {
        sqlx::query("INSERT INTO respondr_brands (owner_id, record) VALUES ($1, $2) ON CONFLICT(owner_id) DO UPDATE SET record = excluded.record")
            .bind(&b.owner_id)
            .bind(Self::js(b)?)
            .execute(&self.pool)
            .await
            .map_err(Self::e)?;
        Ok(())
    }
    async fn get_agency(&self, id: &str) -> Result<Option<Agency>> {
        let r = sqlx::query("SELECT * FROM respondr_agencies WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(Self::e)?;
        Ok(r.map(|r| Agency {
            id: r.get("id"),
            name: r.get("name"),
            owner_email: r.get("owner_email"),
        }))
    }
    async fn save_agency(&self, a: &Agency) -> Result<()> {
        sqlx::query("INSERT INTO respondr_agencies (id, name, owner_email) VALUES ($1, $2, $3) ON CONFLICT(id) DO UPDATE SET name = excluded.name, owner_email = excluded.owner_email")
            .bind(&a.id)
            .bind(&a.name)
            .bind(&a.owner_email)
            .execute(&self.pool)
            .await
            .map_err(Self::e)?;
        Ok(())
    }
    async fn get_hub_link(&self, t: &str) -> Result<Option<HubLink>> {
        let Some(r) = sqlx::query("SELECT * FROM respondr_hub_links WHERE tenant_id = $1")
            .bind(t)
            .fetch_optional(&self.pool)
            .await
            .map_err(Self::e)?
        else {
            return Ok(None);
        };
        Ok(Some(HubLink {
            tenant_id: r.get("tenant_id"),
            hub_base_url: r.get("hub_base_url"),
            deployment_key: r.get("deployment_key"),
            shared_secret: r.get("shared_secret"),
            mode: r.get("mode"),
            linked_at: Self::pt(&Self::s(&r, "linked_at"))?,
        }))
    }
    async fn save_hub_link(&self, l: &HubLink) -> Result<()> {
        sqlx::query(
            "INSERT INTO respondr_hub_links (tenant_id, hub_base_url, deployment_key, shared_secret, mode, linked_at) VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT(tenant_id) DO UPDATE SET hub_base_url = excluded.hub_base_url, deployment_key = excluded.deployment_key,
               shared_secret = excluded.shared_secret, mode = excluded.mode, linked_at = excluded.linked_at",
        )
        .bind(&l.tenant_id)
        .bind(&l.hub_base_url)
        .bind(&l.deployment_key)
        .bind(&l.shared_secret)
        .bind(&l.mode)
        .bind(Self::ts(l.linked_at))
        .execute(&self.pool)
        .await
        .map_err(Self::e)?;
        Ok(())
    }
    async fn delete_hub_link(&self, t: &str) -> Result<()> {
        sqlx::query("DELETE FROM respondr_hub_links WHERE tenant_id = $1")
            .bind(t)
            .execute(&self.pool)
            .await
            .map_err(Self::e)?;
        Ok(())
    }
    async fn save_leak_check(&self, l: &LeakCheck) -> Result<()> {
        sqlx::query(
            "INSERT INTO respondr_leak_checks (id, tenant_id, phone, business_name, business_phone, step, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT(id) DO UPDATE SET business_name = excluded.business_name, business_phone = excluded.business_phone, step = excluded.step",
        )
        .bind(&l.id)
        .bind(&l.tenant_id)
        .bind(&l.phone)
        .bind(&l.business_name)
        .bind(&l.business_phone)
        .bind(&l.step)
        .bind(Self::ts(l.created_at))
        .execute(&self.pool)
        .await
        .map_err(Self::e)?;
        Ok(())
    }
    async fn open_leak_check(&self, t: &str, p: &str) -> Result<Option<LeakCheck>> {
        sqlx::query("SELECT * FROM respondr_leak_checks WHERE tenant_id = $1 AND phone = $2 AND step <> 'ready' ORDER BY created_at DESC LIMIT 1")
            .bind(t)
            .bind(p)
            .fetch_optional(&self.pool)
            .await
            .map_err(Self::e)?
            .map(|r| Self::leak(&r))
            .transpose()
    }
    async fn save_lead(&self, l: &QualifiedLead) -> Result<()> {
        sqlx::query("INSERT INTO respondr_leads (tenant_id, phone, record) VALUES ($1, $2, $3) ON CONFLICT(tenant_id, phone) DO UPDATE SET record = excluded.record")
            .bind(&l.tenant_id)
            .bind(&l.phone)
            .bind(Self::js(l)?)
            .execute(&self.pool)
            .await
            .map_err(Self::e)?;

        // ONE LEAD BANK (David 2026-12-27, kanban t_79a51143): the same lead is written to the
        // app's `leads` table WITH its provenance stamped right here, at capture — the campaign it
        // came from (campaign_id + campaign_name snapshot) and the way it arrived
        // (arrival_channel = the module that captured it). Unknown stays NULL, never guessed.
        // The tenant id is the app's uuid (`tenants.id::text = respondr tenant id`); a tenant that
        // does not exist in `tenants` writes nothing. An existing lead for the same phone is left
        // alone (no duplicate row from a second capture).
        let name = l
            .name
            .clone()
            .or_else(|| l.caller_name_lookup.clone())
            .unwrap_or_else(|| l.phone.clone());
        sqlx::query(
            "INSERT INTO leads (id, tenant_id, name, phone, source, status, tags, arrival_channel,
                                arrival_detail, campaign_id, campaign_name, created_at, updated_at)
             SELECT $1, t.id, $2, $3, 'voice_text', 'new', $4, $5, $6,
                    c.id, COALESCE(c.name, $7), now(), now()
               FROM tenants t
               LEFT JOIN campaigns c
                      ON c.id = NULLIF($8, '')::uuid AND c.tenant_id = t.id
              WHERE t.id::text = $9
                AND NOT EXISTS (SELECT 1 FROM leads e WHERE e.tenant_id = t.id AND e.phone = $3)",
        )
        .bind(uuid::Uuid::new_v4())
        .bind(&name)
        .bind(&l.phone)
        .bind(&l.tags)
        .bind(&l.arrived_via)
        .bind("respondr-voice-text:lead_finder")
        .bind(&l.campaign_name)
        .bind(&l.campaign_id)
        .bind(&l.tenant_id)
        .execute(&self.pool)
        .await
        .map_err(Self::e)?;
        Ok(())
    }
    async fn leads_for_tenant(&self, t: &str) -> Result<Vec<QualifiedLead>> {
        let v: Vec<String> =
            sqlx::query_scalar("SELECT record FROM respondr_leads WHERE tenant_id = $1")
                .bind(t)
                .fetch_all(&self.pool)
                .await
                .map_err(Self::e)?;
        v.iter().map(|x| Self::pj(x)).collect()
    }
}
