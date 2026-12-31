//! PostgreSQL access. Every function opens a transaction and pins the tenant for row-level
//! security. `service()` (cross-tenant) is used in three places only: finding which call a
//! webhook belongs to, sweeping overdue timers, and reading the shared spam-number list.

use crate::machine::{Call, Finish, Step};
use crate::policy::{OwnerBlock, PreResult, Strictness};
use crate::ports::Line;
use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use sqlx::{types::Json, FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;

pub const GLOBAL: &str = "__global__";
type Tx = Transaction<'static, Postgres>;

#[derive(Clone)]
pub struct Store {
    pool: PgPool,
}

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct Settings {
    pub operator_released: bool,
    pub mode: String,
    pub strictness: String,
    pub greeting: Option<String>,
    pub voice: String,
    pub owner_ring_secs: i32,
    pub monthly_minute_cap: i32,
    pub timezone: String,
    pub emergency_words: Vec<String>,
    pub trusted_words: Vec<String>,
    pub transcript_days: i32,
}

impl Default for Settings {
    /// Must match the column defaults: a tenant without a row is OFF.
    fn default() -> Self {
        Self {
            operator_released: false,
            mode: "off".into(),
            strictness: "standard".into(),
            greeting: None,
            voice: "Telnyx.KokoroTTS.af".into(),
            owner_ring_secs: 20,
            monthly_minute_cap: 400,
            timezone: "America/New_York".into(),
            emergency_words: vec![],
            trusted_words: vec![],
            transcript_days: 30,
        }
    }
}

impl Settings {
    pub fn strictness(&self) -> Strictness {
        Strictness::parse(&self.strictness).unwrap_or_default()
    }
}

/// What we already know about a caller, read in one round trip before answering.
#[derive(Debug, Default)]
pub struct CallerHistory {
    pub allowed: bool,
    pub blocked: Option<OwnerBlock>,
    pub on_known_spam_list: bool,
    pub calls_last_24h: i64,
    pub month_seconds: i64,
}

pub struct NewCall<'a> {
    pub id: Uuid,
    pub line: &'a Line,
    pub session: &'a str,
    pub caller_leg: &'a str,
    pub connection_id: &'a str,
    pub caller: Option<&'a str>,
    pub attestation: Option<String>,
    pub pre: &'a PreResult,
    /// `None` when the shield only records the call and lets the host handle it.
    pub machine: Option<&'a Call>,
    pub outcome: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inserted {
    New,
    /// Telnyx resent the webhook. `released`: the first copy gave the call back to the host.
    Duplicate {
        released: bool,
    },
}

/// The telephone side of a call: enough to issue commands.
#[derive(Debug, Clone, FromRow)]
pub struct Legs {
    pub id: Uuid,
    pub tenant_id: String,
    pub caller_leg: String,
    pub connection_id: String,
    pub caller_number: Option<String>,
    pub business_number: String,
    pub business_name: String,
    pub forward_number: String,
}

impl Legs {
    pub fn line(&self) -> Line {
        Line {
            tenant_id: self.tenant_id.clone(),
            business_name: self.business_name.clone(),
            business_number: self.business_number.clone(),
            forward_number: Some(self.forward_number.clone()),
        }
    }
}

pub struct Stepped {
    pub legs: Legs,
    pub call: Call,
    pub step: Step,
}

#[derive(Debug, FromRow)]
pub struct Followup {
    #[sqlx(flatten)]
    pub legs: Legs,
    pub text_back: String,
    pub lead: String,
    pub notify: String,
    pub caller_name: Option<String>,
    pub reason: Option<String>,
    pub emergency: bool,
    pub outcome: Option<String>,
}

#[derive(Debug, FromRow, Serialize)]
pub struct CallRow {
    pub id: Uuid,
    pub started_at: DateTime<Utc>,
    pub caller_number: Option<String>,
    pub caller_name: Option<String>,
    pub reason: Option<String>,
    pub transcript: Option<String>,
    pub decision: String,
    pub outcome: Option<String>,
    pub risk: i32,
    pub emergency: bool,
    pub feedback: Option<String>,
    pub screen_seconds: i32,
    pub reasons: Vec<String>,
}

#[derive(Debug, FromRow, Serialize)]
pub struct NumberRow {
    pub id: Uuid,
    pub number: String,
    pub list: String,
    pub label: Option<String>,
    pub source: String,
    pub strikes: i32,
}

#[derive(Debug, Default, Clone, FromRow, Serialize, PartialEq)]
pub struct Report {
    pub total_calls: i32,
    pub known_passed: i32,
    pub spam_blocked: i32,
    pub real_passed: i32,
    pub missed_recovered: i32,
    pub unclear: i32,
    /// Calls where the owner's tap disagreed with us. Shown to the owner on purpose.
    pub owner_overrides: i32,
    pub screen_seconds: i32,
}

const LEGS: &str = "id, tenant_id, caller_leg, connection_id, caller_number, business_number, \
                    business_name, forward_number";

impl Store {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn tenant(&self, tenant: &str) -> Result<Tx> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "SELECT set_config('app.tenant_id', $1, true), set_config('app.service', 'off', true), \
             set_config('statement_timeout', '3000', true)",
        )
        .bind(tenant)
        .execute(&mut *tx)
        .await?;
        Ok(tx)
    }

    async fn service(&self) -> Result<Tx> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT set_config('app.service', 'on', true), set_config('statement_timeout', '5000', true)")
            .execute(&mut *tx)
            .await?;
        Ok(tx)
    }

    // ---- settings ----------------------------------------------------------

    pub async fn settings(&self, tenant: &str) -> Result<Settings> {
        let mut tx = self.tenant(tenant).await?;
        let s = sqlx::query_as::<_, Settings>(
            "SELECT operator_released, mode, strictness, greeting, voice, owner_ring_secs, \
             monthly_minute_cap, timezone, emergency_words, trusted_words, transcript_days \
             FROM spam_shield_settings WHERE tenant_id = $1",
        )
        .bind(tenant)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(s.unwrap_or_default())
    }

    /// Owner-editable settings only. `operator_released` is deliberately not touched here.
    pub async fn save_settings(&self, tenant: &str, s: &Settings) -> Result<()> {
        let mut tx = self.tenant(tenant).await?;
        sqlx::query(
            "INSERT INTO spam_shield_settings (tenant_id, mode, strictness, greeting, voice, owner_ring_secs, \
               monthly_minute_cap, timezone, emergency_words, trusted_words, transcript_days) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) \
             ON CONFLICT (tenant_id) DO UPDATE SET mode=$2, strictness=$3, greeting=$4, voice=$5, \
               owner_ring_secs=$6, monthly_minute_cap=$7, timezone=$8, emergency_words=$9, \
               trusted_words=$10, transcript_days=$11, updated_at=now()",
        )
        .bind(tenant)
        .bind(&s.mode)
        .bind(&s.strictness)
        .bind(&s.greeting)
        .bind(&s.voice)
        .bind(s.owner_ring_secs)
        .bind(s.monthly_minute_cap)
        .bind(&s.timezone)
        .bind(&s.emergency_words)
        .bind(&s.trusted_words)
        .bind(s.transcript_days)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Operator only: call from the admin console, never from an owner route.
    pub async fn set_operator_release(&self, tenant: &str, released: bool) -> Result<()> {
        let mut tx = self.tenant(tenant).await?;
        sqlx::query(
            "INSERT INTO spam_shield_settings (tenant_id, operator_released) VALUES ($1,$2) \
             ON CONFLICT (tenant_id) DO UPDATE SET operator_released=$2, updated_at=now()",
        )
        .bind(tenant)
        .bind(released)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    // ---- before answering --------------------------------------------------

    pub async fn caller_history(
        &self,
        tenant: &str,
        number: Option<&str>,
        tz: &str,
    ) -> Result<CallerHistory> {
        let mut h = CallerHistory::default();
        let mut tx = self.tenant(tenant).await?;
        if let Some(n) = number {
            let row: Option<(String, i32, bool)> = sqlx::query_as(
                "SELECT list, strikes, verified_id FROM spam_shield_numbers WHERE tenant_id=$1 AND number=$2",
            )
            .bind(tenant)
            .bind(n)
            .fetch_optional(&mut *tx)
            .await?;
            match row {
                Some((l, ..)) if l == "allow" => h.allowed = true,
                Some((l, strikes, verified_id)) if l == "block" => {
                    h.blocked = Some(OwnerBlock {
                        strikes,
                        verified_id,
                    })
                }
                _ => {}
            }
            h.calls_last_24h = sqlx::query_scalar(
                "SELECT count(*) FROM spam_shield_calls WHERE tenant_id=$1 AND caller_number=$2 \
                 AND started_at > now() - interval '24 hours'",
            )
            .bind(tenant)
            .bind(n)
            .fetch_one(&mut *tx)
            .await?;
        }
        h.month_seconds = sqlx::query_scalar(
            "SELECT coalesce(sum(screen_seconds),0)::bigint FROM spam_shield_calls WHERE tenant_id=$1 \
             AND started_at >= date_trunc('month', now() AT TIME ZONE $2) AT TIME ZONE $2",
        )
        .bind(tenant)
        .bind(tz)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;

        if let Some(n) = number {
            let mut tx = self.service().await?;
            h.on_known_spam_list = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM spam_shield_numbers WHERE tenant_id=$1 AND number=$2)",
            )
            .bind(GLOBAL)
            .bind(n)
            .fetch_one(&mut *tx)
            .await?;
            tx.commit().await?;
        }
        Ok(h)
    }

    pub async fn insert_call(&self, c: &NewCall<'_>) -> Result<Inserted> {
        let tenant = &c.line.tenant_id;
        let mut tx = self.tenant(tenant).await?;
        let new = sqlx::query(
            "INSERT INTO spam_shield_calls (id, tenant_id, call_session_id, caller_leg, connection_id, \
               caller_number, business_number, business_name, forward_number, attestation, decision, risk, \
               phase, machine, deadline, outcome, ended_at) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16, \
               CASE WHEN $16::text IS NULL THEN NULL ELSE now() END) \
             ON CONFLICT (tenant_id, call_session_id) DO NOTHING",
        )
        .bind(c.id)
        .bind(tenant)
        .bind(c.session)
        .bind(c.caller_leg)
        .bind(c.connection_id)
        .bind(c.caller)
        .bind(&c.line.business_number)
        .bind(&c.line.business_name)
        .bind(c.line.forward_number.as_deref().unwrap_or_default())
        .bind(&c.attestation)
        .bind(c.pre.decision.as_str())
        .bind(c.pre.risk)
        .bind(if c.machine.is_some() { "answering" } else { "done" })
        .bind(c.machine.map_or(serde_json::json!({}), |m| serde_json::to_value(m).unwrap_or_default()))
        .bind(c.machine.and_then(|m| m.deadline))
        .bind(c.outcome)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            == 1;
        if new {
            decision(
                &mut tx,
                tenant,
                c.id,
                "pre_answer",
                c.pre.decision.as_str(),
                c.pre.risk,
                &c.pre.reasons,
            )
            .await?;
            tx.commit().await?;
            return Ok(Inserted::New);
        }
        let released = sqlx::query_scalar(
            "SELECT coalesce(outcome='shield_unavailable', false) FROM spam_shield_calls \
             WHERE tenant_id=$1 AND call_session_id=$2",
        )
        .bind(tenant)
        .bind(c.session)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Inserted::Duplicate { released })
    }

    /// The host is handling this call after all. Stop owning it.
    pub async fn release(&self, tenant: &str, id: Uuid) -> Result<()> {
        let mut tx = self.tenant(tenant).await?;
        sqlx::query(
            "UPDATE spam_shield_calls SET phase='done', machine='{}', deadline=NULL, \
             outcome='shield_unavailable', ended_at=now() WHERE id=$1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    // ---- during the call ---------------------------------------------------

    /// Whose call is it, and was it handed back to the host?
    pub async fn owner_of(&self, call: Uuid) -> Result<Option<(String, bool)>> {
        let mut tx = self.service().await?;
        let t = sqlx::query_as(
            "SELECT tenant_id, coalesce(outcome='shield_unavailable', false) FROM spam_shield_calls WHERE id=$1",
        )
        .bind(call)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(t)
    }

    /// Did we refuse the call on this leg?
    pub async fn refused(&self, leg: &str) -> Result<bool> {
        let mut tx = self.service().await?;
        let t = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM spam_shield_calls WHERE caller_leg=$1 AND outcome='refused')",
        )
        .bind(leg)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(t)
    }

    /// Load the call under a row lock, run one step, save. `None` = nothing to do
    /// (duplicate webhook, finished or released call, or the closure declined).
    pub async fn step(
        &self,
        tenant: &str,
        id: Uuid,
        event_id: Option<&str>,
        f: impl FnOnce(&mut Call) -> Option<Step> + Send,
    ) -> Result<Option<Stepped>> {
        let mut tx = self.tenant(tenant).await?;
        if let Some(e) = event_id {
            let fresh = sqlx::query(
                "INSERT INTO spam_shield_events (tenant_id, event_id) VALUES ($1,$2) ON CONFLICT DO NOTHING",
            )
            .bind(tenant)
            .bind(e)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if fresh == 0 {
                return Ok(None);
            }
        }
        let live: Option<Json<Call>> = sqlx::query_scalar(
            "SELECT machine FROM spam_shield_calls WHERE id=$1 AND phase <> 'done' FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(Json(mut call)) = live else {
            tx.commit().await?;
            return Ok(None);
        };
        let Some(step) = f(&mut call) else {
            tx.commit().await?;
            return Ok(None);
        };
        let fin = step.finish;
        let mark = |on: fn(&Finish) -> bool| {
            if fin.as_ref().is_some_and(on) {
                "pending"
            } else {
                "none"
            }
        };
        let phase = serde_json::to_value(call.phase)?;
        let legs: Legs = sqlx::query_as(&format!(
            "UPDATE spam_shield_calls SET phase=$2, machine=$3, deadline=$4, outcome=$5, caller_name=$6, \
               reason=$7, transcript=$8, emergency=$9, text_back=$10, lead=$11, notify=$12, \
               ended_at = CASE WHEN $2='done' THEN now() ELSE ended_at END, \
               screen_seconds = CASE WHEN $13::timestamptz IS NULL THEN 0 ELSE \
                 ceil(extract(epoch FROM coalesce($14::timestamptz, now()) - $13::timestamptz))::int END \
             WHERE id=$1 RETURNING {LEGS}"
        ))
        .bind(id)
        .bind(phase.as_str().context("phase")?)
        .bind(Json(&call))
        .bind(call.deadline)
        .bind(call.outcome.map(|o| o.as_str()))
        .bind(&call.name)
        .bind(&call.reason)
        .bind(call.transcript())
        .bind(call.is_emergency())
        .bind(mark(|f| f.text_back))
        .bind(mark(|f| f.lead))
        .bind(mark(|f| f.notify))
        .bind(call.answered_at)
        .bind(call.connected_at)
        .fetch_one(&mut *tx)
        .await?;
        if let Some(outcome) = call.outcome {
            decision(
                &mut tx,
                tenant,
                id,
                "conversation",
                outcome.as_str(),
                0,
                &call.why,
            )
            .await?;
        }
        tx.commit().await?;
        Ok(Some(Stepped { legs, call, step }))
    }

    pub async fn overdue(&self) -> Result<Vec<(Uuid, String)>> {
        let mut tx = self.service().await?;
        let v = sqlx::query_as(
            "SELECT id, tenant_id FROM spam_shield_calls WHERE deadline < now() ORDER BY deadline LIMIT 100",
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(v)
    }

    // ---- after the call ----------------------------------------------------

    /// Take the follow-up work for a call. The lease stops two workers doing it at once.
    pub async fn claim_followup(&self, tenant: &str, id: Uuid) -> Result<Option<Followup>> {
        let mut tx = self.tenant(tenant).await?;
        let f = sqlx::query_as(&format!(
            "UPDATE spam_shield_calls SET followup_tries = followup_tries+1, \
               followup_lease = now() + interval '60 seconds' \
             WHERE id=$1 AND phase='done' AND followup_tries < 4 \
               AND (followup_lease IS NULL OR followup_lease < now()) \
               AND ('pending' IN (text_back,lead,notify) OR 'failed' IN (text_back,lead,notify)) \
             RETURNING {LEGS}, text_back, lead, notify, caller_name, reason, emergency, outcome"
        ))
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(f)
    }

    pub async fn followup_result(
        &self,
        tenant: &str,
        id: Uuid,
        what: &str,
        ok: bool,
    ) -> Result<()> {
        let col = match what {
            "text_back" => "text_back",
            "lead" => "lead",
            _ => "notify",
        };
        let mut tx = self.tenant(tenant).await?;
        sqlx::query(&format!(
            "UPDATE spam_shield_calls SET {col}=$2 WHERE id=$1"
        ))
        .bind(id)
        .bind(if ok { "sent" } else { "failed" })
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn stuck_followups(&self) -> Result<Vec<(Uuid, String)>> {
        let mut tx = self.service().await?;
        let v = sqlx::query_as(
            "SELECT id, tenant_id FROM spam_shield_calls WHERE phase='done' AND followup_tries < 4 \
             AND ended_at > now() - interval '1 hour' AND (followup_lease IS NULL OR followup_lease < now()) \
             AND ('pending' IN (text_back,lead,notify) OR 'failed' IN (text_back,lead,notify)) ORDER BY ended_at LIMIT 50",
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(v)
    }

    /// Forget what callers said once the tenant's retention period is over.
    pub async fn purge(&self) -> Result<()> {
        let mut tx = self.service().await?;
        sqlx::query(
            "UPDATE spam_shield_calls c SET transcript=NULL, machine='{}' \
             WHERE c.phase='done' AND (c.transcript IS NOT NULL OR c.machine <> '{}') AND c.ended_at < now() - \
               make_interval(days => coalesce((SELECT transcript_days FROM spam_shield_settings s \
                                               WHERE s.tenant_id=c.tenant_id), 30))",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM spam_shield_events WHERE created_at < now() - interval '3 days'")
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    // ---- owner screens -----------------------------------------------------

    pub async fn calls(
        &self,
        tenant: &str,
        only: Option<&str>,
        before: Option<DateTime<Utc>>,
    ) -> Result<Vec<CallRow>> {
        let mut tx = self.tenant(tenant).await?;
        let v = sqlx::query_as(
            "SELECT id, started_at, caller_number, caller_name, reason, transcript, decision, outcome, risk, \
               emergency, feedback, screen_seconds, \
               coalesce((SELECT array_agg(r) FROM spam_shield_decisions d, unnest(d.reasons) r \
                         WHERE d.call_id=c.id AND d.tenant_id=$1), '{}') AS reasons \
             FROM spam_shield_calls c WHERE tenant_id=$1 AND ($3::timestamptz IS NULL OR started_at < $3) \
               AND CASE $2::text \
                 WHEN 'spam' THEN outcome IN ('refused','spam_ended','silent_dropped') \
                 WHEN 'real' THEN outcome IN ('connected','message_taken','known_passed') \
                 WHEN 'unsure' THEN outcome IN ('abandoned','silent_texted','failed_over') \
                 ELSE true END \
             ORDER BY started_at DESC LIMIT 50",
        )
        .bind(tenant)
        .bind(only)
        .bind(before)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(v)
    }

    /// The owner tapped "spam" or "real". Returns false when the call is not theirs.
    pub async fn feedback(&self, tenant: &str, id: Uuid, spam: bool) -> Result<bool> {
        let verdict = if spam { "spam" } else { "real" };
        let mut tx = self.tenant(tenant).await?;
        let row: Option<(Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT caller_number, feedback, attestation FROM spam_shield_calls \
             WHERE id=$1 AND tenant_id=$2 FOR UPDATE",
        )
        .bind(id)
        .bind(tenant)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((number, previous, attestation)) = row else {
            return Ok(false);
        };
        if previous.as_deref() == Some(verdict) {
            return Ok(true); // double tap: do not add a second strike
        }
        sqlx::query("UPDATE spam_shield_calls SET feedback=$2, feedback_at=now() WHERE id=$1")
            .bind(id)
            .bind(verdict)
            .execute(&mut *tx)
            .await?;
        if let Some(n) = number {
            if spam {
                sqlx::query(
                    "INSERT INTO spam_shield_numbers (tenant_id, number, list, source, strikes, verified_id) \
                     VALUES ($1,$2,'block','feedback',1,$3) \
                     ON CONFLICT (tenant_id, number) DO UPDATE SET \
                       strikes = CASE WHEN spam_shield_numbers.list='block' THEN spam_shield_numbers.strikes+1 ELSE 1 END, \
                       verified_id = $3 OR (spam_shield_numbers.list='block' AND spam_shield_numbers.verified_id), \
                       list='block', source='feedback', updated_at=now()",
                )
                .bind(tenant)
                .bind(&n)
                .bind(attestation.as_deref() == Some("A+"))
                .execute(&mut *tx)
                .await?;
            } else {
                upsert_number(&mut tx, tenant, &n, "allow", None, "feedback", 0).await?;
            }
        }
        decision(&mut tx, tenant, id, "owner_feedback", verdict, 0, &[]).await?;
        tx.commit().await?;
        Ok(true)
    }

    pub async fn numbers(&self, tenant: &str) -> Result<Vec<NumberRow>> {
        let mut tx = self.tenant(tenant).await?;
        let v = sqlx::query_as(
            "SELECT id, number, list, label, source, strikes FROM spam_shield_numbers \
             WHERE tenant_id=$1 ORDER BY updated_at DESC LIMIT 1000",
        )
        .bind(tenant)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(v)
    }

    /// An owner typing a number into the blocklist means it, so it counts as two strikes.
    pub async fn put_number(
        &self,
        tenant: &str,
        number: &str,
        allow: bool,
        label: Option<&str>,
    ) -> Result<()> {
        let mut tx = self.tenant(tenant).await?;
        let (list, strikes) = if allow { ("allow", 0) } else { ("block", 2) };
        upsert_number(&mut tx, tenant, number, list, label, "owner", strikes).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn delete_number(&self, tenant: &str, id: Uuid) -> Result<bool> {
        let mut tx = self.tenant(tenant).await?;
        let n = sqlx::query("DELETE FROM spam_shield_numbers WHERE id=$1 AND tenant_id=$2")
            .bind(id)
            .bind(tenant)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok(n == 1)
    }

    /// Load a public spam-number list (already normalised to E.164). Risk points only.
    pub async fn import_known_spam(&self, numbers: &[String]) -> Result<u64> {
        let mut tx = self.service().await?;
        let n = sqlx::query(
            "INSERT INTO spam_shield_numbers (tenant_id, number, list, source) \
             SELECT DISTINCT $1, n, 'known_spam', 'import' FROM unnest($2::text[]) n \
             ON CONFLICT (tenant_id, number) DO UPDATE SET updated_at=now()",
        )
        .bind(GLOBAL)
        .bind(numbers)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(n)
    }

    /// Count the month and keep a copy, so the figures outlive the call details.
    pub async fn report(&self, tenant: &str, month: NaiveDate, tz: &str) -> Result<Report> {
        let mut tx = self.tenant(tenant).await?;
        let r: Report = sqlx::query_as(
            "WITH c AS (SELECT *, (outcome IN ('refused','spam_ended','silent_dropped')) AS stopped \
               FROM spam_shield_calls WHERE tenant_id=$1 AND ended_at IS NOT NULL \
                 AND started_at >= $2::date::timestamp AT TIME ZONE $3 \
                 AND started_at < ($2::date + interval '1 month') AT TIME ZONE $3), \
             n AS (SELECT count(*)::int AS total_calls, \
               count(*) FILTER (WHERE outcome='known_passed')::int AS known_passed, \
               count(*) FILTER (WHERE stopped AND feedback IS DISTINCT FROM 'real')::int AS spam_blocked, \
               count(*) FILTER (WHERE outcome='connected' AND feedback IS DISTINCT FROM 'spam')::int AS real_passed, \
               count(*) FILTER (WHERE outcome IN ('message_taken','abandoned','failed_over') AND text_back='sent' \
                                  AND feedback IS DISTINCT FROM 'spam')::int AS missed_recovered, \
               count(*) FILTER (WHERE outcome='silent_texted' OR (outcome IN ('message_taken','abandoned','failed_over') \
                                  AND text_back<>'sent'))::int AS unclear, \
               count(*) FILTER (WHERE (stopped AND feedback='real') \
                                  OR (outcome='connected' AND feedback='spam'))::int AS owner_overrides, \
               coalesce(sum(screen_seconds),0)::int AS screen_seconds FROM c) \
             INSERT INTO spam_shield_monthly AS m (tenant_id, month, total_calls, known_passed, spam_blocked, \
               real_passed, missed_recovered, unclear, owner_overrides, screen_seconds) \
             SELECT $1, $2, n.* FROM n \
             ON CONFLICT (tenant_id, month) DO UPDATE SET total_calls=excluded.total_calls, \
               known_passed=excluded.known_passed, spam_blocked=excluded.spam_blocked, \
               real_passed=excluded.real_passed, missed_recovered=excluded.missed_recovered, \
               unclear=excluded.unclear, owner_overrides=excluded.owner_overrides, \
               screen_seconds=excluded.screen_seconds, updated_at=now() \
             RETURNING total_calls, known_passed, spam_blocked, real_passed, missed_recovered, unclear, \
               owner_overrides, screen_seconds",
        )
        .bind(tenant)
        .bind(month)
        .bind(tz)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(r)
    }

    pub async fn valid_timezone(&self, tz: &str) -> Result<bool> {
        Ok(
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_timezone_names WHERE name=$1)")
                .bind(tz)
                .fetch_one(&self.pool)
                .await?,
        )
    }
}

async fn upsert_number(
    tx: &mut Tx,
    tenant: &str,
    number: &str,
    list: &str,
    label: Option<&str>,
    source: &str,
    strikes: i32,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO spam_shield_numbers (tenant_id, number, list, label, source, strikes) \
         VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (tenant_id, number) DO UPDATE SET list=$3, \
         label=coalesce($4, spam_shield_numbers.label), source=$5, strikes=$6, verified_id=false, updated_at=now()",
    )
    .bind(tenant)
    .bind(number)
    .bind(list)
    .bind(label)
    .bind(source)
    .bind(strikes)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn decision(
    tx: &mut Tx,
    tenant: &str,
    call: Uuid,
    stage: &str,
    what: &str,
    score: i32,
    reasons: &[String],
) -> Result<()> {
    sqlx::query(
        "INSERT INTO spam_shield_decisions (id, tenant_id, call_id, stage, decision, score, reasons) \
         VALUES ($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(Uuid::new_v4())
    .bind(tenant)
    .bind(call)
    .bind(stage)
    .bind(what)
    .bind(score)
    .bind(reasons)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
