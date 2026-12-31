//! Storage for campaigns. Kept apart from [`crate::store::Store`] so hosts that already wired the
//! 16 modules don't change. [`MemoryCampaignStore`] is for tests; `SqliteCampaignStore`
//! (feature `sqlite-store`) uses `migrations/sqlite/20261227000002_respondr_campaigns.sql`.
//! Postgres hosts implement [`CampaignStore`] over `migrations/postgres/20261227000002_*`.

use super::*;
use crate::Result;
use async_trait::async_trait;
use std::sync::Mutex;

#[async_trait]
pub trait CampaignStore: Send + Sync {
    // Custom templates and edits of built-in ones (built-ins themselves live in code)
    async fn custom_templates(&self) -> Result<Vec<Template>>;
    async fn save_template(&self, t: &Template) -> Result<()>;
    async fn delete_template(&self, id: &str) -> Result<()>;
    // Admin assignments ("drops") of templates to client accounts
    async fn assign(&self, a: &Assignment) -> Result<()>;
    async fn unassign(&self, template_id: &str, tenant_id: &str) -> Result<()>;
    async fn assignments(
        &self,
        template_id: Option<&str>,
        tenant_id: Option<&str>,
    ) -> Result<Vec<Assignment>>;
    // Monthly template drops
    async fn template_drops(&self) -> Result<Vec<TemplateDrop>>;
    async fn save_template_drop(&self, d: &TemplateDrop) -> Result<()>;
    async fn delete_template_drop(&self, id: &str) -> Result<()>;
    /// Every client account with the plan slug it is on (the host's default when none).
    async fn tenant_plan_slugs(&self) -> Result<Vec<(String, String)>>;
    /// Record a delivery once per (drop, template, tenant). `true` when the row was new.
    async fn deliver(&self, d: &Delivery) -> Result<bool>;
    /// Deliveries, for one client account or (None) all of them.
    async fn deliveries(&self, tenant_id: Option<&str>) -> Result<Vec<Delivery>>;
    // Campaigns
    async fn save_campaign(&self, c: &Campaign) -> Result<()>;
    async fn get_campaign(&self, id: &str) -> Result<Option<Campaign>>;
    async fn campaigns_for(&self, tenant_id: &str) -> Result<Vec<Campaign>>;
    // Number plans
    async fn get_plan(&self, tenant_id: &str, number: &str) -> Result<Option<NumberPlan>>;
    async fn save_plan(&self, p: &NumberPlan) -> Result<()>;
    // Split tests
    async fn save_split(&self, s: &SplitTest) -> Result<()>;
    async fn get_split(&self, id: &str) -> Result<Option<SplitTest>>;
    async fn splits_for(&self, tenant_id: &str) -> Result<Vec<SplitTest>>;
    // Runs
    async fn save_run(&self, r: &Run) -> Result<()>;
    async fn get_run(&self, id: &str) -> Result<Option<Run>>;
    /// The newest active run for this person.
    async fn active_run(&self, tenant_id: &str, phone: &str) -> Result<Option<Run>>;
    async fn run_by_call(&self, call_control_id: &str) -> Result<Option<Run>>;
    /// Active runs whose reply wait or timer is over.
    async fn due_runs(&self, now: DateTime<Utc>, limit: usize) -> Result<Vec<Run>>;
    /// The newest run for this person since a time (for crediting a booking).
    async fn latest_run(
        &self,
        tenant_id: &str,
        phone: &str,
        since: DateTime<Utc>,
    ) -> Result<Option<Run>>;
    // Closed leads (stop campaign texts; not an opt-out)
    async fn close_lead(&self, tenant_id: &str, phone: &str, at: DateTime<Utc>) -> Result<()>;
    async fn is_closed(&self, tenant_id: &str, phone: &str) -> Result<bool>;
    async fn reopen_lead(&self, tenant_id: &str, phone: &str) -> Result<()>;
    // Events
    async fn add_event(&self, e: &Event) -> Result<()>;
    /// Events in a time range, for one client or (None) all of them.
    async fn events(
        &self,
        tenant_id: Option<&str>,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<Event>>;
}

#[derive(Default)]
struct Mem {
    templates: Vec<Template>,
    assignments: Vec<Assignment>,
    drops: Vec<TemplateDrop>,
    deliveries: Vec<Delivery>,
    tenant_plans: Vec<(String, String)>,
    campaigns: Vec<Campaign>,
    plans: Vec<NumberPlan>,
    splits: Vec<SplitTest>,
    runs: Vec<Run>,
    closed: Vec<(String, String, DateTime<Utc>)>,
    events: Vec<Event>,
}

#[derive(Default)]
pub struct MemoryCampaignStore(Mutex<Mem>);

impl MemoryCampaignStore {
    pub fn new() -> Self {
        Self::default()
    }
    /// A store whose client accounts sit on the given plans (account id, plan slug).
    pub fn with_tenant_plans(plans: &[(&str, &str)]) -> Self {
        let s = Self::default();
        s.0.lock().unwrap().tenant_plans = plans
            .iter()
            .map(|(t, p)| (t.to_string(), p.to_string()))
            .collect();
        s
    }
}

fn upsert<T: Clone>(v: &mut Vec<T>, item: &T, same: impl Fn(&T) -> bool) {
    if let Some(x) = v.iter_mut().find(|x| same(x)) {
        *x = item.clone();
    } else {
        v.push(item.clone());
    }
}

pub(crate) fn is_due(r: &Run, now: DateTime<Utc>) -> bool {
    r.status == RunStatus::Active
        && r.waiting
            .as_ref()
            .map(|w| w.kind != WaitKind::Call && w.until.map(|u| u <= now).unwrap_or(false))
            .unwrap_or(false)
}

#[async_trait]
impl CampaignStore for MemoryCampaignStore {
    async fn custom_templates(&self) -> Result<Vec<Template>> {
        Ok(self.0.lock().unwrap().templates.clone())
    }
    async fn save_template(&self, t: &Template) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().templates, t, |x| x.id == t.id);
        Ok(())
    }
    async fn delete_template(&self, id: &str) -> Result<()> {
        let mut g = self.0.lock().unwrap();
        g.templates.retain(|t| t.id != id);
        g.assignments.retain(|a| a.template_id != id);
        Ok(())
    }
    async fn assign(&self, a: &Assignment) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().assignments, a, |x| {
            x.template_id == a.template_id && x.tenant_id == a.tenant_id
        });
        Ok(())
    }
    async fn unassign(&self, t: &str, tenant: &str) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .assignments
            .retain(|a| !(a.template_id == t && a.tenant_id == tenant));
        Ok(())
    }
    async fn assignments(&self, t: Option<&str>, tenant: Option<&str>) -> Result<Vec<Assignment>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .assignments
            .iter()
            .filter(|a| {
                t.map(|t| a.template_id == t).unwrap_or(true)
                    && tenant.map(|x| a.tenant_id == x).unwrap_or(true)
            })
            .cloned()
            .collect())
    }
    async fn template_drops(&self) -> Result<Vec<TemplateDrop>> {
        Ok(self.0.lock().unwrap().drops.clone())
    }
    async fn save_template_drop(&self, d: &TemplateDrop) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().drops, d, |x| x.id == d.id);
        Ok(())
    }
    async fn delete_template_drop(&self, id: &str) -> Result<()> {
        let mut g = self.0.lock().unwrap();
        g.drops.retain(|d| d.id != id);
        g.deliveries.retain(|x| x.drop_id != id);
        Ok(())
    }
    async fn tenant_plan_slugs(&self) -> Result<Vec<(String, String)>> {
        Ok(self.0.lock().unwrap().tenant_plans.clone())
    }
    async fn deliver(&self, d: &Delivery) -> Result<bool> {
        let mut g = self.0.lock().unwrap();
        if g.deliveries.iter().any(|x| {
            x.drop_id == d.drop_id && x.template_id == d.template_id && x.tenant_id == d.tenant_id
        }) {
            return Ok(false);
        }
        g.deliveries.push(d.clone());
        Ok(true)
    }
    async fn deliveries(&self, tenant_id: Option<&str>) -> Result<Vec<Delivery>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .deliveries
            .iter()
            .filter(|x| tenant_id.map(|t| x.tenant_id == t).unwrap_or(true))
            .cloned()
            .collect())
    }
    async fn save_campaign(&self, c: &Campaign) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().campaigns, c, |x| x.id == c.id);
        Ok(())
    }
    async fn get_campaign(&self, id: &str) -> Result<Option<Campaign>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .campaigns
            .iter()
            .find(|c| c.id == id)
            .cloned())
    }
    async fn campaigns_for(&self, tenant: &str) -> Result<Vec<Campaign>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .campaigns
            .iter()
            .filter(|c| c.tenant_id == tenant)
            .cloned()
            .collect())
    }
    async fn get_plan(&self, tenant: &str, number: &str) -> Result<Option<NumberPlan>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .plans
            .iter()
            .find(|p| p.tenant_id == tenant && p.number == number)
            .cloned())
    }
    async fn save_plan(&self, p: &NumberPlan) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().plans, p, |x| {
            x.tenant_id == p.tenant_id && x.number == p.number
        });
        Ok(())
    }
    async fn save_split(&self, s: &SplitTest) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().splits, s, |x| x.id == s.id);
        Ok(())
    }
    async fn get_split(&self, id: &str) -> Result<Option<SplitTest>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .splits
            .iter()
            .find(|s| s.id == id)
            .cloned())
    }
    async fn splits_for(&self, tenant: &str) -> Result<Vec<SplitTest>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .splits
            .iter()
            .filter(|s| s.tenant_id == tenant)
            .cloned()
            .collect())
    }
    async fn save_run(&self, r: &Run) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().runs, r, |x| x.id == r.id);
        Ok(())
    }
    async fn get_run(&self, id: &str) -> Result<Option<Run>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .runs
            .iter()
            .find(|r| r.id == id)
            .cloned())
    }
    async fn active_run(&self, tenant: &str, phone: &str) -> Result<Option<Run>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .runs
            .iter()
            .filter(|r| r.tenant_id == tenant && r.phone == phone && r.status == RunStatus::Active)
            .max_by_key(|r| r.started_at)
            .cloned())
    }
    async fn run_by_call(&self, cc: &str) -> Result<Option<Run>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .runs
            .iter()
            .find(|r| r.call_control_id.as_deref() == Some(cc))
            .cloned())
    }
    async fn due_runs(&self, now: DateTime<Utc>, limit: usize) -> Result<Vec<Run>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .runs
            .iter()
            .filter(|r| is_due(r, now))
            .take(limit)
            .cloned()
            .collect())
    }
    async fn latest_run(
        &self,
        tenant: &str,
        phone: &str,
        since: DateTime<Utc>,
    ) -> Result<Option<Run>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .runs
            .iter()
            .filter(|r| r.tenant_id == tenant && r.phone == phone && r.started_at >= since)
            .max_by_key(|r| r.started_at)
            .cloned())
    }
    async fn close_lead(&self, tenant: &str, phone: &str, at: DateTime<Utc>) -> Result<()> {
        upsert(
            &mut self.0.lock().unwrap().closed,
            &(tenant.to_string(), phone.to_string(), at),
            |x| x.0 == tenant && x.1 == phone,
        );
        Ok(())
    }
    async fn is_closed(&self, tenant: &str, phone: &str) -> Result<bool> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .closed
            .iter()
            .any(|x| x.0 == tenant && x.1 == phone))
    }
    async fn reopen_lead(&self, tenant: &str, phone: &str) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .closed
            .retain(|x| !(x.0 == tenant && x.1 == phone));
        Ok(())
    }
    async fn add_event(&self, e: &Event) -> Result<()> {
        self.0.lock().unwrap().events.push(e.clone());
        Ok(())
    }
    async fn events(
        &self,
        tenant: Option<&str>,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<Event>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .events
            .iter()
            .filter(|e| {
                tenant.map(|t| e.tenant_id == t).unwrap_or(true) && e.at >= from && e.at < to
            })
            .cloned()
            .collect())
    }
}

#[cfg(feature = "sqlite-store")]
pub mod sqlite {
    //! SQLite [`CampaignStore`]. Records are kept as JSON next to the columns used for lookups.
    use super::*;
    use crate::Error;
    use chrono::SecondsFormat;
    use sqlx::sqlite::SqlitePool;
    use sqlx::Row;

    pub struct SqliteCampaignStore {
        pub pool: SqlitePool,
    }

    fn ts(t: DateTime<Utc>) -> String {
        t.to_rfc3339_opts(SecondsFormat::Micros, true)
    }
    fn e(err: sqlx::Error) -> Error {
        Error::Store(err.to_string())
    }
    fn js<T: Serialize>(v: &T) -> Result<String> {
        serde_json::to_string(v).map_err(|e| Error::Store(e.to_string()))
    }
    fn pj<T: serde::de::DeserializeOwned>(s: &str) -> Result<T> {
        serde_json::from_str(s).map_err(|e| Error::Store(e.to_string()))
    }

    impl SqliteCampaignStore {
        /// Uses the same pool as [`crate::store::sqlite::SqliteStore`]; run its `migrate` first,
        /// which applies every file in `migrations/sqlite`, this one included.
        pub fn new(pool: SqlitePool) -> Self {
            Self { pool }
        }
        async fn rows<T: serde::de::DeserializeOwned>(
            &self,
            sql: &'static str,
            binds: &[String],
        ) -> Result<Vec<T>> {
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
        async fn exec(&self, sql: &'static str, binds: &[String]) -> Result<()> {
            let mut q = sqlx::query(sql);
            for b in binds {
                q = q.bind(b.clone());
            }
            q.execute(&self.pool).await.map_err(e)?;
            Ok(())
        }
    }

    fn status(r: &Run) -> &'static str {
        if r.status == RunStatus::Active {
            "active"
        } else {
            "done"
        }
    }
    fn ots(s: &str) -> Option<DateTime<Utc>> {
        DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|d| d.with_timezone(&Utc))
    }
    fn must_ts(s: &str) -> Result<DateTime<Utc>> {
        ots(s).ok_or_else(|| Error::Store(format!("bad timestamp {s}")))
    }
    fn drop_status(d: &TemplateDrop) -> &'static str {
        match d.status {
            DropStatus::Queued => "queued",
            DropStatus::Released => "released",
            DropStatus::Cancelled => "cancelled",
        }
    }
    fn parse_drop_status(s: &str) -> DropStatus {
        match s {
            "released" => DropStatus::Released,
            "cancelled" => DropStatus::Cancelled,
            _ => DropStatus::Queued,
        }
    }
    fn sqlite_drop(r: &sqlx::sqlite::SqliteRow) -> Result<TemplateDrop> {
        let released: Option<String> = r.get("released_at");
        Ok(TemplateDrop {
            id: r.get("id"),
            name: r.get("name"),
            release_month: r.get("release_month"),
            release_date: NaiveDate::parse_from_str(&r.get::<String, _>("release_date"), "%Y-%m-%d")
                .map_err(|e| Error::Store(e.to_string()))?,
            plan_slugs: pj(&r.get::<String, _>("plan_slugs"))?,
            template_ids: pj(&r.get::<String, _>("template_ids"))?,
            note: r.get("note"),
            status: parse_drop_status(&r.get::<String, _>("status")),
            released_at: released.as_deref().and_then(ots),
            created_at: must_ts(&r.get::<String, _>("created_at"))?,
            updated_at: must_ts(&r.get::<String, _>("updated_at"))?,
        })
    }
    fn due_at(r: &Run) -> Option<String> {
        r.waiting
            .as_ref()
            .filter(|w| w.kind != WaitKind::Call)
            .and_then(|w| w.until)
            .map(ts)
    }

    #[async_trait]
    impl CampaignStore for SqliteCampaignStore {
        async fn custom_templates(&self) -> Result<Vec<Template>> {
            self.rows(
                "SELECT data FROM respondr_campaign_templates ORDER BY id",
                &[],
            )
            .await
        }
        async fn save_template(&self, t: &Template) -> Result<()> {
            self.exec("INSERT INTO respondr_campaign_templates (id, data) VALUES (?, ?) ON CONFLICT(id) DO UPDATE SET data = excluded.data", &[t.id.clone(), js(t)?]).await
        }
        async fn delete_template(&self, id: &str) -> Result<()> {
            self.exec(
                "DELETE FROM respondr_template_assignments WHERE template_id = ?",
                &[id.into()],
            )
            .await?;
            self.exec(
                "DELETE FROM respondr_campaign_templates WHERE id = ?",
                &[id.into()],
            )
            .await
        }
        async fn assign(&self, a: &Assignment) -> Result<()> {
            self.exec(
                "INSERT INTO respondr_template_assignments (template_id, tenant_id, data) VALUES (?, ?, ?) ON CONFLICT(template_id, tenant_id) DO UPDATE SET data = excluded.data",
                &[a.template_id.clone(), a.tenant_id.clone(), js(a)?],
            )
            .await
        }
        async fn unassign(&self, t: &str, tenant: &str) -> Result<()> {
            self.exec(
                "DELETE FROM respondr_template_assignments WHERE template_id = ? AND tenant_id = ?",
                &[t.into(), tenant.into()],
            )
            .await
        }
        async fn assignments(
            &self,
            t: Option<&str>,
            tenant: Option<&str>,
        ) -> Result<Vec<Assignment>> {
            self.rows(
                "SELECT data FROM respondr_template_assignments WHERE (? = '' OR template_id = ?) AND (? = '' OR tenant_id = ?)",
                &[t.unwrap_or("").into(), t.unwrap_or("").into(), tenant.unwrap_or("").into(), tenant.unwrap_or("").into()],
            )
            .await
        }
        async fn template_drops(&self) -> Result<Vec<TemplateDrop>> {
            let rs = sqlx::query(
                "SELECT id, name, release_month, release_date, plan_slugs, template_ids, note, status, released_at, created_at, updated_at FROM respondr_template_drops ORDER BY release_date, created_at",
            )
            .fetch_all(&self.pool)
            .await
            .map_err(e)?;
            let mut out = vec![];
            for r in &rs {
                out.push(sqlite_drop(r)?);
            }
            Ok(out)
        }
        async fn save_template_drop(&self, d: &TemplateDrop) -> Result<()> {
            let q = sqlx::query(
                "INSERT INTO respondr_template_drops (id, name, release_month, release_date, plan_slugs, template_ids, note, status, released_at, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, release_month = excluded.release_month, release_date = excluded.release_date, plan_slugs = excluded.plan_slugs, template_ids = excluded.template_ids, note = excluded.note, status = excluded.status, released_at = excluded.released_at, updated_at = excluded.updated_at",
            )
            .bind(&d.id)
            .bind(&d.name)
            .bind(&d.release_month)
            .bind(d.release_date.to_string())
            .bind(js(&d.plan_slugs)?)
            .bind(js(&d.template_ids)?)
            .bind(&d.note)
            .bind(drop_status(d))
            .bind(d.released_at.map(ts))
            .bind(ts(d.created_at))
            .bind(ts(d.updated_at));
            q.execute(&self.pool).await.map_err(e)?;
            Ok(())
        }
        async fn delete_template_drop(&self, id: &str) -> Result<()> {
            self.exec(
                "DELETE FROM respondr_template_deliveries WHERE drop_id = ?",
                &[id.into()],
            )
            .await?;
            self.exec(
                "DELETE FROM respondr_template_drops WHERE id = ?",
                &[id.into()],
            )
            .await
        }
        async fn tenant_plan_slugs(&self) -> Result<Vec<(String, String)>> {
            // The sqlite store is crate-local tests only; the host store reads tenant_plans.
            Ok(vec![])
        }
        async fn deliver(&self, d: &Delivery) -> Result<bool> {
            let r = sqlx::query(
                "INSERT INTO respondr_template_deliveries (drop_id, template_id, tenant_id, plan_slug, created_at, seen_at) VALUES (?, ?, ?, ?, ?, ?)
                 ON CONFLICT(drop_id, template_id, tenant_id) DO NOTHING",
            )
            .bind(&d.drop_id)
            .bind(&d.template_id)
            .bind(&d.tenant_id)
            .bind(&d.plan_slug)
            .bind(ts(d.delivered_at))
            .bind(d.seen_at.map(ts))
            .execute(&self.pool)
            .await
            .map_err(e)?;
            Ok(r.rows_affected() > 0)
        }
        async fn deliveries(&self, tenant_id: Option<&str>) -> Result<Vec<Delivery>> {
            let rs = sqlx::query(
                "SELECT drop_id, template_id, tenant_id, plan_slug, created_at, seen_at FROM respondr_template_deliveries WHERE (? = '' OR tenant_id = ?) ORDER BY created_at DESC",
            )
            .bind(tenant_id.unwrap_or(""))
            .bind(tenant_id.unwrap_or(""))
            .fetch_all(&self.pool)
            .await
            .map_err(e)?;
            let mut out = vec![];
            for r in &rs {
                let seen: Option<String> = r.get("seen_at");
                out.push(Delivery {
                    drop_id: r.get("drop_id"),
                    template_id: r.get("template_id"),
                    tenant_id: r.get("tenant_id"),
                    plan_slug: r.get("plan_slug"),
                    delivered_at: must_ts(&r.get::<String, _>("created_at"))?,
                    seen_at: seen.as_deref().and_then(ots),
                });
            }
            Ok(out)
        }
        async fn save_campaign(&self, c: &Campaign) -> Result<()> {
            self.exec("INSERT INTO respondr_campaigns (id, tenant_id, data) VALUES (?, ?, ?) ON CONFLICT(id) DO UPDATE SET data = excluded.data", &[c.id.clone(), c.tenant_id.clone(), js(c)?]).await
        }
        async fn get_campaign(&self, id: &str) -> Result<Option<Campaign>> {
            Ok(self
                .rows(
                    "SELECT data FROM respondr_campaigns WHERE id = ?",
                    &[id.into()],
                )
                .await?
                .pop())
        }
        async fn campaigns_for(&self, tenant: &str) -> Result<Vec<Campaign>> {
            self.rows(
                "SELECT data FROM respondr_campaigns WHERE tenant_id = ? ORDER BY id",
                &[tenant.into()],
            )
            .await
        }
        async fn get_plan(&self, tenant: &str, number: &str) -> Result<Option<NumberPlan>> {
            Ok(self
                .rows(
                    "SELECT data FROM respondr_number_plans WHERE tenant_id = ? AND number = ?",
                    &[tenant.into(), number.into()],
                )
                .await?
                .pop())
        }
        async fn save_plan(&self, p: &NumberPlan) -> Result<()> {
            self.exec(
                "INSERT INTO respondr_number_plans (tenant_id, number, data) VALUES (?, ?, ?) ON CONFLICT(tenant_id, number) DO UPDATE SET data = excluded.data",
                &[p.tenant_id.clone(), p.number.clone(), js(p)?],
            )
            .await
        }
        async fn save_split(&self, s: &SplitTest) -> Result<()> {
            self.exec("INSERT INTO respondr_split_tests (id, tenant_id, data) VALUES (?, ?, ?) ON CONFLICT(id) DO UPDATE SET data = excluded.data", &[s.id.clone(), s.tenant_id.clone(), js(s)?]).await
        }
        async fn get_split(&self, id: &str) -> Result<Option<SplitTest>> {
            Ok(self
                .rows(
                    "SELECT data FROM respondr_split_tests WHERE id = ?",
                    &[id.into()],
                )
                .await?
                .pop())
        }
        async fn splits_for(&self, tenant: &str) -> Result<Vec<SplitTest>> {
            self.rows(
                "SELECT data FROM respondr_split_tests WHERE tenant_id = ? ORDER BY id",
                &[tenant.into()],
            )
            .await
        }
        async fn save_run(&self, r: &Run) -> Result<()> {
            let mut q = sqlx::query(
                "INSERT INTO respondr_campaign_runs (id, tenant_id, phone, call_control_id, status, due_at, started_at, data) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(id) DO UPDATE SET call_control_id = excluded.call_control_id, status = excluded.status, due_at = excluded.due_at, data = excluded.data",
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
        async fn get_run(&self, id: &str) -> Result<Option<Run>> {
            Ok(self
                .rows(
                    "SELECT data FROM respondr_campaign_runs WHERE id = ?",
                    &[id.into()],
                )
                .await?
                .pop())
        }
        async fn active_run(&self, tenant: &str, phone: &str) -> Result<Option<Run>> {
            Ok(self.rows("SELECT data FROM respondr_campaign_runs WHERE tenant_id = ? AND phone = ? AND status = 'active' ORDER BY started_at DESC LIMIT 1", &[tenant.into(), phone.into()]).await?.pop())
        }
        async fn run_by_call(&self, cc: &str) -> Result<Option<Run>> {
            Ok(self
                .rows(
                    "SELECT data FROM respondr_campaign_runs WHERE call_control_id = ? LIMIT 1",
                    &[cc.into()],
                )
                .await?
                .pop())
        }
        async fn due_runs(&self, now: DateTime<Utc>, limit: usize) -> Result<Vec<Run>> {
            self.rows("SELECT data FROM respondr_campaign_runs WHERE status = 'active' AND due_at IS NOT NULL AND due_at <= ? ORDER BY due_at LIMIT CAST(? AS INTEGER)", &[ts(now), limit.min(500).to_string()]).await
        }
        async fn latest_run(
            &self,
            tenant: &str,
            phone: &str,
            since: DateTime<Utc>,
        ) -> Result<Option<Run>> {
            Ok(self.rows("SELECT data FROM respondr_campaign_runs WHERE tenant_id = ? AND phone = ? AND started_at >= ? ORDER BY started_at DESC LIMIT 1", &[tenant.into(), phone.into(), ts(since)]).await?.pop())
        }
        async fn close_lead(&self, tenant: &str, phone: &str, at: DateTime<Utc>) -> Result<()> {
            self.exec("INSERT INTO respondr_closed_leads (tenant_id, phone, closed_at) VALUES (?, ?, ?) ON CONFLICT(tenant_id, phone) DO UPDATE SET closed_at = excluded.closed_at", &[tenant.into(), phone.into(), ts(at)]).await
        }
        async fn is_closed(&self, tenant: &str, phone: &str) -> Result<bool> {
            let r = sqlx::query(
                "SELECT 1 AS x FROM respondr_closed_leads WHERE tenant_id = ? AND phone = ?",
            )
            .bind(tenant)
            .bind(phone)
            .fetch_optional(&self.pool)
            .await
            .map_err(e)?;
            Ok(r.is_some())
        }
        async fn reopen_lead(&self, tenant: &str, phone: &str) -> Result<()> {
            self.exec(
                "DELETE FROM respondr_closed_leads WHERE tenant_id = ? AND phone = ?",
                &[tenant.into(), phone.into()],
            )
            .await
        }
        async fn add_event(&self, ev: &Event) -> Result<()> {
            let q = sqlx::query("INSERT INTO respondr_campaign_events (id, tenant_id, campaign_id, kind, at, data) VALUES (?, ?, ?, ?, ?, ?)")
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
            tenant: Option<&str>,
            from: DateTime<Utc>,
            to: DateTime<Utc>,
        ) -> Result<Vec<Event>> {
            self.rows(
                "SELECT data FROM respondr_campaign_events WHERE (? = '' OR tenant_id = ?) AND at >= ? AND at < ? ORDER BY at",
                &[tenant.unwrap_or("").into(), tenant.unwrap_or("").into(), ts(from), ts(to)],
            )
            .await
        }
    }
}
