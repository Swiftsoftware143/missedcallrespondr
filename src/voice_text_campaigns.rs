//! Campaigns wiring for the voice + texting crate (kanban t_5f549b34, Duet 01MAWMN84NYC11HTCRQSFQN8E1).
//!
//! The crate's campaign half (`respondr_voice_text::campaigns`) ships its own store trait and its
//! own tables (`migrations/000127_respondr_campaigns.sql`) and takes two host pieces:
//!
//!   * [`PgCampaignStore`] — the `CampaignStore` over the app's Postgres pool (the crate only ships
//!     a SQLite and a memory store).
//!   * [`SmsWalletMeter`] — the `UsageMeter` over the app's `sms_wallet`
//!     (`tenant_plans.credit_balance` + `credit_transactions`).
//!
//! [`AppCoreSwift`] is the `CoreSwiftApi` the crate calls: it uses THIS app's live booking contract
//! (`src/booking.rs`: `GET /api/public/booking/c/{slug}/availability`, `POST /api/external/bookings`)
//! instead of the crate's guessed `/api/v1/{tenant}/calendar/slots` defaults.
//!
//! Everything is ON by default: the app mounts the wiring (`RESPONDR_VOICE_TEXT` +
//! `RESPONDR_VOICE_TEXT_CAMPAIGNS`) and every crate switch (the four campaign slugs + analytics)
//! defaults on, app-wide and per tenant. An operator turns one off with `-slug` in
//! `RESPONDR_FEATURES` or `RESPONDR_FEATURE_<NAME>=0`; a client with an `enabled = 0` row.
//! Switching a slug off removes nothing from the router — the handler answers FeatureOff.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use respondr_voice_text::campaigns::routes::AppTenant;
use respondr_voice_text::campaigns::store::CampaignStore;
use respondr_voice_text::campaigns::usage::{Action, PlanStatus, UsageMeter};
use respondr_voice_text::campaigns::{
    self, Assignment, Campaign, CampaignServices, Delivery, DropStatus, Event, NumberPlan, Run,
    RunStatus, SplitTest, Template, TemplateDrop,
};
use respondr_voice_text::coreswift::{Booking, CoreSwiftApi, Slot};
use respondr_voice_text::types::QualifiedLead;
use respondr_voice_text::Error;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::config::Claims;
use crate::state::AppState;

/// App-wide switch for the campaign wiring (on top of `RESPONDR_VOICE_TEXT`). Unset = off.
pub const ENV_ENABLE: &str = "RESPONDR_VOICE_TEXT_CAMPAIGNS";

pub fn enabled() -> bool {
    matches!(
        std::env::var(ENV_ENABLE).as_deref().map(str::trim),
        Ok("1") | Ok("true") | Ok("on")
    )
}

static CAMPAIGNS: OnceLock<Option<CampaignServices>> = OnceLock::new();

pub fn install(cs: Option<CampaignServices>) {
    let _ = CAMPAIGNS.set(cs);
}

pub fn current() -> Option<CampaignServices> {
    CAMPAIGNS.get().cloned().flatten()
}

// ── Postgres campaign store ─────────────────────────────────────────────────────────────────────

pub struct PgCampaignStore {
    pub pool: PgPool,
}

fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Micros, true)
}

fn e(err: sqlx::Error) -> Error {
    Error::Store(err.to_string())
}

fn js<T: serde::Serialize>(v: &T) -> Result<String, Error> {
    serde_json::to_string(v).map_err(|e| Error::Store(e.to_string()))
}

fn pj<T: serde::de::DeserializeOwned>(s: &str) -> Result<T, Error> {
    serde_json::from_str(s).map_err(|e| Error::Store(e.to_string()))
}

fn status(r: &Run) -> &'static str {
    if r.status == RunStatus::Active {
        "active"
    } else {
        "done"
    }
}

fn due_at(r: &Run) -> Option<String> {
    r.waiting
        .as_ref()
        .filter(|w| w.kind != campaigns::WaitKind::Call)
        .and_then(|w| w.until)
        .map(ts)
}

fn pg_drop(r: &sqlx::postgres::PgRow) -> Result<TemplateDrop, Error> {
    let status = match r.get::<String, _>("status").as_str() {
        "released" => DropStatus::Released,
        "cancelled" => DropStatus::Cancelled,
        _ => DropStatus::Queued,
    };
    Ok(TemplateDrop {
        id: r.get("id"),
        name: r.get("name"),
        release_month: r.get("release_month"),
        release_date: r.get("release_date"),
        plan_slugs: r.get("plan_slugs"),
        template_ids: r.get("template_ids"),
        note: r.get("note"),
        status,
        released_at: r.get("released_at"),
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
    })
}

impl PgCampaignStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn rows<T: serde::de::DeserializeOwned>(
        &self,
        sql: &'static str,
        binds: &[String],
    ) -> Result<Vec<T>, Error> {
        let mut q = sqlx::query(sql);
        for b in binds {
            q = q.bind(b.clone());
        }
        q.fetch_all(&self.pool)
            .await
            .map_err(e)?
            .iter()
            .map(|r| pj(&r.get::<String, _>("data")))
            .collect()
    }

    async fn exec(&self, sql: &'static str, binds: &[String]) -> Result<(), Error> {
        let mut q = sqlx::query(sql);
        for b in binds {
            q = q.bind(b.clone());
        }
        q.execute(&self.pool).await.map_err(e)?;
        Ok(())
    }
}

#[async_trait]
impl CampaignStore for PgCampaignStore {
    async fn custom_templates(&self) -> Result<Vec<Template>, Error> {
        self.rows(
            "SELECT data::text AS data FROM respondr_campaign_templates ORDER BY id",
            &[],
        )
        .await
    }
    async fn save_template(&self, t: &Template) -> Result<(), Error> {
        self.exec(
            "INSERT INTO respondr_campaign_templates (id, data) VALUES ($1, $2::jsonb)
             ON CONFLICT (id) DO UPDATE SET data = EXCLUDED.data",
            &[t.id.clone(), js(t)?],
        )
        .await
    }
    async fn delete_template(&self, id: &str) -> Result<(), Error> {
        self.exec(
            "DELETE FROM respondr_template_assignments WHERE template_id = $1",
            &[id.into()],
        )
        .await?;
        self.exec(
            "DELETE FROM respondr_campaign_templates WHERE id = $1",
            &[id.into()],
        )
        .await
    }
    async fn assign(&self, a: &Assignment) -> Result<(), Error> {
        self.exec(
            "INSERT INTO respondr_template_assignments (template_id, tenant_id, data)
             VALUES ($1, $2, $3::jsonb)
             ON CONFLICT (template_id, tenant_id) DO UPDATE SET data = EXCLUDED.data",
            &[a.template_id.clone(), a.tenant_id.clone(), js(a)?],
        )
        .await
    }
    async fn unassign(&self, template_id: &str, tenant_id: &str) -> Result<(), Error> {
        self.exec(
            "DELETE FROM respondr_template_assignments WHERE template_id = $1 AND tenant_id = $2",
            &[template_id.into(), tenant_id.into()],
        )
        .await
    }
    async fn assignments(
        &self,
        template_id: Option<&str>,
        tenant_id: Option<&str>,
    ) -> Result<Vec<Assignment>, Error> {
        self.rows(
            "SELECT data::text AS data FROM respondr_template_assignments
              WHERE ($1 = '' OR template_id = $1) AND ($2 = '' OR tenant_id = $2)
              ORDER BY template_id, tenant_id",
            &[
                template_id.unwrap_or("").into(),
                tenant_id.unwrap_or("").into(),
            ],
        )
        .await
    }
    async fn template_drops(&self) -> Result<Vec<TemplateDrop>, Error> {
        let rows = sqlx::query(
            "SELECT id, name, release_month, release_date, plan_slugs, template_ids, note, status,
                    released_at, created_at, updated_at
               FROM respondr_template_drops ORDER BY release_date, created_at",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(e)?;
        rows.iter().map(pg_drop).collect()
    }
    async fn save_template_drop(&self, d: &TemplateDrop) -> Result<(), Error> {
        let status = match d.status {
            DropStatus::Queued => "queued",
            DropStatus::Released => "released",
            DropStatus::Cancelled => "cancelled",
        };
        sqlx::query(
            "INSERT INTO respondr_template_drops
                (id, name, release_month, release_date, plan_slugs, template_ids, note, status,
                 released_at, created_at, updated_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
             ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name,
                release_month = EXCLUDED.release_month, release_date = EXCLUDED.release_date,
                plan_slugs = EXCLUDED.plan_slugs, template_ids = EXCLUDED.template_ids,
                note = EXCLUDED.note, status = EXCLUDED.status,
                released_at = EXCLUDED.released_at, updated_at = EXCLUDED.updated_at",
        )
        .bind(&d.id)
        .bind(&d.name)
        .bind(&d.release_month)
        .bind(d.release_date)
        .bind(&d.plan_slugs)
        .bind(&d.template_ids)
        .bind(&d.note)
        .bind(status)
        .bind(d.released_at)
        .bind(d.created_at)
        .bind(d.updated_at)
        .execute(&self.pool)
        .await
        .map_err(e)?;
        Ok(())
    }
    async fn delete_template_drop(&self, id: &str) -> Result<(), Error> {
        self.exec(
            "DELETE FROM respondr_template_drops WHERE id = $1",
            &[id.into()],
        )
        .await
    }
    async fn tenant_plan_slugs(&self) -> Result<Vec<(String, String)>, Error> {
        // The same active-plan join `features::active_plan_slug` reads; a tenant with no active
        // tenant_plans row sits on the default plan (`free`) exactly as the feature gates treat it.
        let rows = sqlx::query(
            "SELECT t.id::text AS tenant_id,
                    COALESCE((SELECT p.slug FROM tenant_plans tp JOIN plans p ON p.id = tp.plan_id
                               WHERE tp.tenant_id = t.id AND tp.status = 'active'
                               ORDER BY tp.created_at DESC LIMIT 1), 'free') AS plan_slug
               FROM tenants t ORDER BY t.id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(e)?;
        Ok(rows
            .iter()
            .map(|r| {
                (
                    r.get::<String, _>("tenant_id"),
                    r.get::<String, _>("plan_slug"),
                )
            })
            .collect())
    }
    async fn deliver(&self, d: &Delivery) -> Result<bool, Error> {
        let r = sqlx::query(
            "INSERT INTO respondr_template_deliveries
                (drop_id, template_id, tenant_id, plan_slug, created_at, seen_at)
             VALUES ($1,$2,$3,$4,$5,$6)
             ON CONFLICT (drop_id, template_id, tenant_id) DO NOTHING",
        )
        .bind(&d.drop_id)
        .bind(&d.template_id)
        .bind(&d.tenant_id)
        .bind(&d.plan_slug)
        .bind(d.delivered_at)
        .bind(d.seen_at)
        .execute(&self.pool)
        .await
        .map_err(e)?;
        Ok(r.rows_affected() > 0)
    }
    async fn deliveries(&self, tenant_id: Option<&str>) -> Result<Vec<Delivery>, Error> {
        let rows = sqlx::query(
            "SELECT drop_id, template_id, tenant_id, plan_slug, created_at, seen_at
               FROM respondr_template_deliveries
              WHERE ($1 = '' OR tenant_id = $1) ORDER BY created_at DESC",
        )
        .bind(tenant_id.unwrap_or(""))
        .fetch_all(&self.pool)
        .await
        .map_err(e)?;
        Ok(rows
            .iter()
            .map(|r| Delivery {
                drop_id: r.get("drop_id"),
                template_id: r.get("template_id"),
                tenant_id: r.get("tenant_id"),
                plan_slug: r.get("plan_slug"),
                delivered_at: r.get("created_at"),
                seen_at: r.get::<Option<DateTime<Utc>>, _>("seen_at"),
            })
            .collect())
    }
    async fn save_campaign(&self, c: &Campaign) -> Result<(), Error> {
        self.exec(
            "INSERT INTO respondr_campaigns (id, tenant_id, data) VALUES ($1, $2, $3::jsonb)
             ON CONFLICT (id) DO UPDATE SET data = EXCLUDED.data",
            &[c.id.clone(), c.tenant_id.clone(), js(c)?],
        )
        .await
    }
    async fn get_campaign(&self, id: &str) -> Result<Option<Campaign>, Error> {
        Ok(self
            .rows(
                "SELECT data::text AS data FROM respondr_campaigns WHERE id = $1",
                &[id.into()],
            )
            .await?
            .pop())
    }
    async fn campaigns_for(&self, tenant_id: &str) -> Result<Vec<Campaign>, Error> {
        self.rows(
            "SELECT data::text AS data FROM respondr_campaigns WHERE tenant_id = $1 ORDER BY id",
            &[tenant_id.into()],
        )
        .await
    }
    async fn get_plan(&self, tenant_id: &str, number: &str) -> Result<Option<NumberPlan>, Error> {
        Ok(self
            .rows(
                "SELECT data::text AS data FROM respondr_number_plans
                  WHERE tenant_id = $1 AND number = $2",
                &[tenant_id.into(), number.into()],
            )
            .await?
            .pop())
    }
    async fn save_plan(&self, p: &NumberPlan) -> Result<(), Error> {
        self.exec(
            "INSERT INTO respondr_number_plans (tenant_id, number, data) VALUES ($1, $2, $3::jsonb)
             ON CONFLICT (tenant_id, number) DO UPDATE SET data = EXCLUDED.data",
            &[p.tenant_id.clone(), p.number.clone(), js(p)?],
        )
        .await
    }
    async fn save_split(&self, s: &SplitTest) -> Result<(), Error> {
        self.exec(
            "INSERT INTO respondr_split_tests (id, tenant_id, data) VALUES ($1, $2, $3::jsonb)
             ON CONFLICT (id) DO UPDATE SET data = EXCLUDED.data",
            &[s.id.clone(), s.tenant_id.clone(), js(s)?],
        )
        .await
    }
    async fn get_split(&self, id: &str) -> Result<Option<SplitTest>, Error> {
        Ok(self
            .rows(
                "SELECT data::text AS data FROM respondr_split_tests WHERE id = $1",
                &[id.into()],
            )
            .await?
            .pop())
    }
    async fn splits_for(&self, tenant_id: &str) -> Result<Vec<SplitTest>, Error> {
        self.rows(
            "SELECT data::text AS data FROM respondr_split_tests WHERE tenant_id = $1 ORDER BY id",
            &[tenant_id.into()],
        )
        .await
    }
    async fn save_run(&self, r: &Run) -> Result<(), Error> {
        let mut q = sqlx::query(
            "INSERT INTO respondr_campaign_runs
                 (id, tenant_id, phone, call_control_id, status, due_at, started_at, data)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8::jsonb)
             ON CONFLICT (id) DO UPDATE SET
                 call_control_id = EXCLUDED.call_control_id,
                 status = EXCLUDED.status,
                 due_at = EXCLUDED.due_at,
                 data = EXCLUDED.data",
        );
        q = q
            .bind(&r.id)
            .bind(&r.tenant_id)
            .bind(&r.phone)
            .bind(&r.call_control_id)
            .bind(status(r))
            .bind(due_at(r))
            .bind(ts(r.started_at))
            .bind(js(r)?);
        q.execute(&self.pool).await.map_err(e)?;
        Ok(())
    }
    async fn get_run(&self, id: &str) -> Result<Option<Run>, Error> {
        Ok(self
            .rows(
                "SELECT data::text AS data FROM respondr_campaign_runs WHERE id = $1",
                &[id.into()],
            )
            .await?
            .pop())
    }
    async fn active_run(&self, tenant_id: &str, phone: &str) -> Result<Option<Run>, Error> {
        Ok(self
            .rows(
                "SELECT data::text AS data FROM respondr_campaign_runs
                  WHERE tenant_id = $1 AND phone = $2 AND status = 'active'
                  ORDER BY started_at DESC LIMIT 1",
                &[tenant_id.into(), phone.into()],
            )
            .await?
            .pop())
    }
    async fn run_by_call(&self, call_control_id: &str) -> Result<Option<Run>, Error> {
        Ok(self
            .rows(
                "SELECT data::text AS data FROM respondr_campaign_runs
                  WHERE call_control_id = $1 LIMIT 1",
                &[call_control_id.into()],
            )
            .await?
            .pop())
    }
    async fn due_runs(&self, now: DateTime<Utc>, limit: usize) -> Result<Vec<Run>, Error> {
        self.rows(
            "SELECT data::text AS data FROM respondr_campaign_runs
              WHERE status = 'active' AND due_at IS NOT NULL AND due_at <= $1
              ORDER BY due_at LIMIT CAST($2 AS BIGINT)",
            &[ts(now), limit.min(500).to_string()],
        )
        .await
    }
    async fn latest_run(
        &self,
        tenant_id: &str,
        phone: &str,
        since: DateTime<Utc>,
    ) -> Result<Option<Run>, Error> {
        Ok(self
            .rows(
                "SELECT data::text AS data FROM respondr_campaign_runs
                  WHERE tenant_id = $1 AND phone = $2 AND started_at >= $3
                  ORDER BY started_at DESC LIMIT 1",
                &[tenant_id.into(), phone.into(), ts(since)],
            )
            .await?
            .pop())
    }
    async fn close_lead(
        &self,
        tenant_id: &str,
        phone: &str,
        at: DateTime<Utc>,
    ) -> Result<(), Error> {
        self.exec(
            "INSERT INTO respondr_closed_leads (tenant_id, phone, closed_at) VALUES ($1, $2, $3)
             ON CONFLICT (tenant_id, phone) DO UPDATE SET closed_at = EXCLUDED.closed_at",
            &[tenant_id.into(), phone.into(), ts(at)],
        )
        .await
    }
    async fn is_closed(&self, tenant_id: &str, phone: &str) -> Result<bool, Error> {
        let r = sqlx::query(
            "SELECT 1 AS x FROM respondr_closed_leads WHERE tenant_id = $1 AND phone = $2",
        )
        .bind(tenant_id)
        .bind(phone)
        .fetch_optional(&self.pool)
        .await
        .map_err(e)?;
        Ok(r.is_some())
    }
    async fn reopen_lead(&self, tenant_id: &str, phone: &str) -> Result<(), Error> {
        self.exec(
            "DELETE FROM respondr_closed_leads WHERE tenant_id = $1 AND phone = $2",
            &[tenant_id.into(), phone.into()],
        )
        .await
    }
    async fn add_event(&self, ev: &Event) -> Result<(), Error> {
        let q = sqlx::query(
            "INSERT INTO respondr_campaign_events (id, tenant_id, campaign_id, kind, at, data)
             VALUES ($1, $2, $3, $4, $5, $6::jsonb)",
        )
        .bind(&ev.id)
        .bind(&ev.tenant_id)
        .bind(&ev.campaign_id)
        .bind(&ev.kind)
        .bind(ts(ev.at))
        .bind(js(ev)?);
        q.execute(&self.pool).await.map_err(e)?;
        Ok(())
    }
    async fn events(
        &self,
        tenant_id: Option<&str>,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<Event>, Error> {
        self.rows(
            "SELECT data::text AS data FROM respondr_campaign_events
              WHERE ($1 = '' OR tenant_id = $1) AND at >= $2 AND at < $3
              ORDER BY at",
            &[tenant_id.unwrap_or("").into(), ts(from), ts(to)],
        )
        .await
    }
}

// ── the credit meter over the app's sms_wallet ──────────────────────────────────────────────────

pub struct SmsWalletMeter {
    pub pool: PgPool,
}

async fn wallet_balance(pool: &PgPool, tenant_id: Uuid) -> Result<i64, Error> {
    let v: Option<i64> = sqlx::query_scalar(
        "SELECT COALESCE(credit_balance, 0)::bigint FROM tenant_plans
          WHERE tenant_id = $1 AND status = 'active' LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await
    .map_err(e)?;
    Ok(v.unwrap_or(0))
}

#[async_trait]
impl UsageMeter for SmsWalletMeter {
    async fn can_spend(
        &self,
        tenant_id: &str,
        action: Action,
        credits: u32,
    ) -> Result<bool, Error> {
        let tid = match Uuid::parse_str(tenant_id) {
            Ok(v) => v,
            Err(_) => return Ok(false),
        };
        // A workspace sending on its own Telnyx key is not metered by the wallet.
        if crate::sms_wallet::sms_mode(&self.pool, tid)
            .await
            .map(|m| m == crate::sms_wallet::PayMode::OwnKey)
            .unwrap_or(false)
        {
            return Ok(crate::sms_wallet::has_own_key(&self.pool, tid)
                .await
                .unwrap_or(false));
        }
        let balance = wallet_balance(&self.pool, tid).await?;
        let need = credits as i64;
        // A text is checked by the wallet's own gate (it carries the plan's text-back buffer);
        // everything else needs the credits in hand.
        if action == Action::SmsSent
            && !crate::sms_wallet::can_text(&self.pool, tid)
                .await
                .unwrap_or(false)
        {
            return Ok(false);
        }
        Ok(balance >= need)
    }

    async fn charge(
        &self,
        tenant_id: &str,
        action: Action,
        units: u32,
        credits: u32,
    ) -> Result<(), Error> {
        if credits == 0 {
            return Ok(());
        }
        let tid = match Uuid::parse_str(tenant_id) {
            Ok(v) => v,
            Err(_) => return Ok(()),
        };
        if crate::sms_wallet::sms_mode(&self.pool, tid)
            .await
            .map(|m| m == crate::sms_wallet::PayMode::OwnKey)
            .unwrap_or(false)
        {
            return Ok(());
        }
        let balance_after: Option<i32> = sqlx::query_scalar(
            "UPDATE tenant_plans
                SET credit_balance = credit_balance - $1,
                    lifetime_credits = lifetime_credits + $1,
                    updated_at = NOW()
              WHERE tenant_id = $2
                AND status = 'active'
                AND credit_balance >= $1
             RETURNING credit_balance",
        )
        .bind(credits as i32)
        .bind(tid)
        .fetch_optional(&self.pool)
        .await
        .map_err(e)?;
        let Some(balance_after) = balance_after else {
            // Never leave a spend unrecorded silently: the caller only charges what can_spend
            // allowed, so a miss here is a race — the campaign event still carries the credits.
            tracing::warn!(%tid, action = action.as_str(), "campaign credit charge found no balance");
            return Ok(());
        };
        let _ = sqlx::query(
            "INSERT INTO credit_transactions
                 (tenant_id, amount, balance_after, action, reference_type, reference_id, description)
             VALUES ($1, $2, $3, 'credit_usage', 'campaign', $4, $5)",
        )
        .bind(tid)
        .bind(-(credits as i32))
        .bind(balance_after)
        .bind(action.as_str())
        .bind(format!(
            "campaign {} × {} credit(s)",
            action.label(),
            units.max(1)
        ))
        .execute(&self.pool)
        .await;
        Ok(())
    }

    async fn plan_status(&self, tenant_id: &str) -> Result<Option<PlanStatus>, Error> {
        let Ok(tid) = Uuid::parse_str(tenant_id) else {
            return Ok(None);
        };
        // `plans` keeps the monthly grant in its `features` JSON (000121/000126); the balance is
        // `tenant_plans.credit_balance`. The old column names here (`p.included_credits`,
        // `p.credit_balance`) do not exist, so every portal dashboard answered 500 (t_f35a94f4).
        let row: Option<(String, i64, i64)> = sqlx::query_as(
            "SELECT COALESCE(p.name, 'No plan'), \
                    COALESCE(NULLIF(p.features->>'included_credits', '')::bigint, 0), \
                    COALESCE(tp.credit_balance, 0)::bigint \
               FROM tenant_plans tp \
               LEFT JOIN plans p ON p.id = tp.plan_id \
              WHERE tp.tenant_id = $1 AND tp.status = 'active' LIMIT 1",
        )
        .bind(tid)
        .fetch_optional(&self.pool)
        .await
        .map_err(e)?;
        let balance = wallet_balance(&self.pool, tid).await?;
        let (plan_name, included_credits, _) = row.unwrap_or(("No plan".into(), 0, 0));
        let used = (included_credits - balance).max(0) as u32;
        Ok(Some(PlanStatus {
            plan_name,
            included_credits: included_credits.max(0) as u32,
            used_credits: used,
            balance,
        }))
    }
}

// ── CoreSwift over the app's live booking contract ──────────────────────────────────────────────

/// The crate's `CoreSwiftApi` backed by `src/booking.rs` (the live contract):
///   * open times  `GET  /api/public/booking/c/{calendar_slug}/availability?from=&to=[&w=]`
///   * booking     `POST /api/external/bookings` (the workspace's own key)
///   * lead/note   `POST /api/external/contacts` (the app's deep-layer push)
pub struct AppCoreSwift {
    pub pool: PgPool,
    pub days_ahead: i64,
}

impl AppCoreSwift {
    pub fn new(pool: PgPool, days_ahead: i64) -> Self {
        Self {
            pool,
            days_ahead: days_ahead.clamp(1, 31),
        }
    }
}

/// `Wed, Jan 6 at 2:00 PM` in the calendar's own timezone, formatted by Postgres.
async fn slot_labels(pool: &PgPool, tz: &str, ats: &[DateTime<Utc>]) -> Vec<String> {
    if ats.is_empty() {
        return Vec::new();
    }
    sqlx::query_scalar(
        "SELECT to_char(ts AT TIME ZONE $1, 'FMDy, FMMon FMDD at FMHH12:MI AM')
           FROM unnest($2::timestamptz[]) WITH ORDINALITY AS u(ts, ord)
          ORDER BY ord",
    )
    .bind(tz)
    .bind(ats)
    .fetch_all(pool)
    .await
    .unwrap_or_else(|_| {
        ats.iter()
            .map(|s| s.format("%a, %b %d at %H:%M").to_string())
            .collect()
    })
}

async fn calendar_today(pool: &PgPool, tz: &str) -> NaiveDate {
    sqlx::query_scalar("SELECT (now() AT TIME ZONE $1)::date")
        .bind(tz)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|_| Utc::now().date_naive())
}

#[async_trait]
impl CoreSwiftApi for AppCoreSwift {
    async fn open_slots(&self, tenant_id: &str, limit: usize) -> anyhow::Result<Vec<Slot>> {
        let tid: Uuid =
            Uuid::parse_str(tenant_id).map_err(|_| anyhow::anyhow!("tenant id is not a uuid"))?;
        let cfg = crate::booking::load_config(&self.pool, tid, "")
            .await
            .map_err(|e| anyhow::anyhow!("booking config could not be read: {e}"))?
            .ok_or_else(|| {
                anyhow::anyhow!("no CoreSwift calendar is connected for this workspace")
            })?;
        let today = calendar_today(&self.pool, &cfg.calendar_tz).await;
        let mut starts: Vec<DateTime<Utc>> = Vec::new();
        for offset in 0..=self.days_ahead {
            if starts.len() >= limit {
                break;
            }
            let Some(day) = today.checked_add_signed(chrono::Duration::days(offset)) else {
                break;
            };
            let av = crate::booking::fetch_availability(&self.pool, tid, &cfg, day)
                .await
                .map_err(|e| anyhow::anyhow!("CoreSwift calendar: {e}"))?;
            // `synced: false` means CoreSwift cannot verify the owner's calendar: never promise a
            // time on it — the caller falls back to the booking link.
            if !av.synced {
                anyhow::bail!("CoreSwift calendar is not synced; no times are promised");
            }
            for o in av.openings {
                if starts.len() >= limit {
                    break;
                }
                if !starts.contains(&o.starts_at) {
                    starts.push(o.starts_at);
                }
            }
        }
        let labels = slot_labels(&self.pool, &cfg.calendar_tz, &starts).await;
        Ok(starts
            .iter()
            .zip(labels)
            .map(|(s, label)| Slot {
                id: s.to_rfc3339(),
                starts_at: *s,
                label,
            })
            .collect())
    }

    async fn book(
        &self,
        tenant_id: &str,
        slot_id: &str,
        phone: &str,
        name: Option<&str>,
        _note: &str,
    ) -> anyhow::Result<Booking> {
        let tid: Uuid =
            Uuid::parse_str(tenant_id).map_err(|_| anyhow::anyhow!("tenant id is not a uuid"))?;
        let start = DateTime::parse_from_rfc3339(slot_id)
            .map_err(|_| anyhow::anyhow!("slot id is not a start time"))?
            .with_timezone(&Utc);
        let cfg = crate::booking::load_config(&self.pool, tid, phone)
            .await
            .map_err(|e| anyhow::anyhow!("booking config could not be read: {e}"))?
            .ok_or_else(|| {
                anyhow::anyhow!("no CoreSwift calendar is connected for this workspace")
            })?;
        let external_ref = format!("respondr-{}", Uuid::new_v4());
        let booked = crate::booking::book_slot(
            &self.pool,
            tid,
            &cfg,
            &external_ref,
            start,
            name,
            phone,
            Uuid::nil(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("CoreSwift refused the booking: {e}"))?;
        let label = slot_labels(&self.pool, &cfg.calendar_tz, &[start])
            .await
            .pop()
            .unwrap_or_else(|| start.format("%a, %b %d at %H:%M").to_string());
        Ok(Booking {
            id: booked
                .booking_id
                .map(|b| b.to_string())
                .unwrap_or_else(|| external_ref.clone()),
            slot: Slot {
                id: slot_id.to_string(),
                starts_at: booked.starts_at.unwrap_or(start),
                label,
            },
        })
    }

    async fn booking_link(&self, tenant_id: &str, _phone: &str) -> anyhow::Result<Option<String>> {
        let tid: Uuid =
            Uuid::parse_str(tenant_id).map_err(|_| anyhow::anyhow!("tenant id is not a uuid"))?;
        let cfg = crate::booking::load_config(&self.pool, tid, "")
            .await
            .ok()
            .flatten();
        if let Some(url) = cfg.and_then(|c| c.booking_url) {
            return Ok(Some(url));
        }
        Ok(crate::booking::link_only_url(&self.pool, tid).await)
    }

    async fn upsert_lead(&self, lead: &QualifiedLead) -> anyhow::Result<String> {
        let tid: Uuid = Uuid::parse_str(&lead.tenant_id)
            .map_err(|_| anyhow::anyhow!("tenant id is not a uuid"))?;
        let notes = lead
            .answers
            .iter()
            .map(|(q, a)| format!("{q}: {a}"))
            .collect::<Vec<_>>()
            .join("; ");
        let body = serde_json::json!({
            "phone": lead.phone,
            "name": lead.name,
            "source": "missed_call",
            "tags": lead.tags,
            "notes": notes,
        });
        let pushed =
            crate::handlers::coreswift_external::push_body_to_coreswift(&self.pool, tid, &body)
                .await
                .map_err(|e| anyhow::anyhow!("CoreSwift contact push failed: {e}"))?;
        if !pushed {
            anyhow::bail!("CoreSwift is not connected for this workspace");
        }
        Ok(String::new())
    }

    async fn add_note(&self, tenant_id: &str, phone: &str, note: &str) -> anyhow::Result<()> {
        let tid: Uuid =
            Uuid::parse_str(tenant_id).map_err(|_| anyhow::anyhow!("tenant id is not a uuid"))?;
        let body = serde_json::json!({
            "phone": phone,
            "source": "missed_call",
            "notes": note,
        });
        let _ = crate::handlers::coreswift_external::push_body_to_coreswift(&self.pool, tid, &body)
            .await;
        Ok(())
    }

    /// MESSAGE CAP (kanban t_21811405): the crate's Messenger sent a marketing text
    /// (`TextBack` / `Unprompted`) through this workspace's own Telnyx route; report it to the
    /// workspace's CoreSwift connection so the person's cap counts it too. Best-effort — a
    /// failure is logged, never returned to stop the campaign.
    async fn report_marketing_text(
        &self,
        tenant_id: &str,
        phone: &str,
        sent_at: Option<DateTime<Utc>>,
        detail: serde_json::Value,
    ) -> anyhow::Result<()> {
        let tid: Uuid =
            Uuid::parse_str(tenant_id).map_err(|_| anyhow::anyhow!("tenant id is not a uuid"))?;
        let result = crate::db::tenant_scope(
            tid,
            crate::message_cap_report::report_sent_text(&self.pool, tid, phone, sent_at, detail),
        )
        .await;
        if let Err(reason) = result {
            tracing::warn!(
                %tid,
                error = %reason,
                "message-cap report failed; the text was still sent"
            );
        }
        Ok(())
    }
}

// ── build / spawn / mount ───────────────────────────────────────────────────────────────────────

/// Build the campaign services over the wired voice/texting services. `None` while either switch
/// is off. The campaign store is Postgres (the app's pool); the meter is the app's sms_wallet.
pub fn build(service_pool: PgPool) -> Option<CampaignServices> {
    if !enabled() {
        return None;
    }
    let svc = match crate::voice_text::current() {
        Some(s) => s,
        None => {
            tracing::warn!(
                "{ENV_ENABLE}=1 but the voice/texting wiring is off (RESPONDR_VOICE_TEXT) — campaigns NOT mounted"
            );
            return None;
        }
    };
    let store: Arc<dyn CampaignStore> = Arc::new(PgCampaignStore::new(service_pool.clone()));
    let meter: Arc<dyn UsageMeter> = Arc::new(SmsWalletMeter { pool: service_pool });
    let cs = CampaignServices::new(svc, store, meter);
    tracing::info!(
        "campaigns wired: store = respondr_campaign_* (Postgres), meter = sms_wallet; every switch is ON by default (off only where named)"
    );
    Some(cs)
}

/// Spawn the campaign worker (reply timeouts and Wait steps, every 30 s). No-op when off.
pub fn spawn_worker(cs: &Option<CampaignServices>) {
    if let Some(c) = cs {
        campaigns::runner::spawn(c.clone());
        tracing::info!("campaign worker spawned (30 s tick)");
    }
}

/// Merge the campaign router into the app router, behind the session-token middleware that:
///   * `/respondr/app/...` — validates the app's session token and puts [`AppTenant`] (the signed-in
///     account id) in the request extensions (the crate answers 401 without it),
///   * `/respondr/admin/...` — only a platform admin's session gets through, and the crate's own
///     admin bearer (`RESPONDR_ADMIN_KEY`) is added server-side so the key never reaches a browser.
pub fn mount(router: axum::Router, state: AppState, cs: &Option<CampaignServices>) -> axum::Router {
    match cs {
        Some(c) => {
            let campaign_router = campaigns::routes::router(c.clone())
                .layer(axum::middleware::from_fn_with_state(state, campaigns_auth));
            router.merge(campaign_router)
        }
        None => router,
    }
}

async fn campaigns_auth(
    axum::extract::State(state): axum::extract::State<AppState>,
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::header::{HeaderValue, AUTHORIZATION};

    let path = req.uri().path().to_string();
    let token = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_string);

    if path.starts_with("/respondr/admin/") {
        // Platform admins only, and the admin bearer is added here (never shipped to a browser).
        let admin = token
            .as_deref()
            .and_then(|t| crate::auth::models::validate_token(t, &state.config.jwt_secret).ok())
            .map(|c: Claims| crate::auth::middleware::is_platform_admin(&c.role))
            .unwrap_or(false);
        if admin {
            if let Ok(key) = std::env::var("RESPONDR_ADMIN_KEY") {
                if let Ok(v) = HeaderValue::from_str(&format!("Bearer {key}")) {
                    req.headers_mut().insert(AUTHORIZATION, v);
                }
            }
        } else {
            req.headers_mut().remove(AUTHORIZATION);
        }
    } else if path.starts_with("/respondr/app/") {
        if let Some(claims) = token
            .as_deref()
            .and_then(|t| crate::auth::models::validate_token(t, &state.config.jwt_secret).ok())
        {
            req.extensions_mut()
                .insert(AppTenant(claims.aid.to_string()));
        }
    }
    next.run(req).await
}

// ── event hooks (called from the app's webhook + missed-call paths) ─────────────────────────────

/// Tell the campaigns the host's missed-call path ran: records the missed call and, when a
/// campaign is driven by a missed call, sends its first text (`campaign_run = Some` means the
/// campaign sent it — skip the host's own text-back). `None` = campaigns off, send as today.
pub async fn on_missed_call(tenant_id: &str, caller: &str) -> Option<Option<String>> {
    let cs = current()?;
    if !enabled() {
        return None;
    }
    // THE USE GATE (Duet 01MAY9WHXG): no campaign takes a missed call while use is off.
    if !crate::use_gate::enabled() {
        return None;
    }
    match campaigns::events::on_missed_call(&cs, tenant_id, caller).await {
        Ok(out) => Some(out.campaign_run),
        Err(e) => {
            tracing::warn!(error = %e, tenant = %tenant_id, "campaign missed-call hook failed");
            None
        }
    }
}

/// Credit a booking made through the booking link to the person's latest campaign run.
pub async fn record_booking(tenant_id: &str, phone: &str, booking_id: Option<&str>) -> bool {
    let Some(cs) = current() else {
        return false;
    };
    match campaigns::events::record_booking(&cs, tenant_id, phone, booking_id).await {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(error = %e, "campaign booking credit failed");
            false
        }
    }
}
