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
