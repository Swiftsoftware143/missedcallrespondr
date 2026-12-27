//! Storage for the Agency plan: settings, domains, client logins, team, activity log, caps. [`MemoryPortalStore`] is for tests; `SqlitePortalStore`
//! (feature `sqlite-store`) uses `migrations/sqlite/20261227000003_respondr_portal.sql`.

use super::*;
use std::sync::Mutex;

#[async_trait]
pub trait PortalStore: Send + Sync {
    async fn get_settings(&self, agency_id: &str) -> Result<Option<PortalSettings>>;
    async fn save_settings(&self, s: &PortalSettings) -> Result<()>;
    async fn domains_for(&self, agency_id: &str) -> Result<Vec<PortalDomain>>;
    async fn domain_by_host(&self, host: &str) -> Result<Option<PortalDomain>>;
    async fn save_domain(&self, d: &PortalDomain) -> Result<()>;
    async fn delete_domain(&self, host: &str) -> Result<()>;
    async fn users_for(&self, agency_id: &str) -> Result<Vec<PortalUser>>;
    /// Every login that wants the monthly report (all agencies).
    async fn report_users(&self) -> Result<Vec<PortalUser>>;
    async fn get_user(&self, id: &str) -> Result<Option<PortalUser>>;
    async fn user_by_email(&self, agency_id: &str, email: &str) -> Result<Option<PortalUser>>;
    async fn save_user(&self, u: &PortalUser) -> Result<()>;
    async fn delete_user(&self, id: &str) -> Result<()>;
    async fn save_token(&self, t: &PortalToken) -> Result<()>;
    async fn get_token(&self, hash: &str) -> Result<Option<PortalToken>>;
    /// Removes and returns a token of this kind (a sign-in link works once).
    async fn take_token(&self, hash: &str, kind: TokenKind) -> Result<Option<PortalToken>>;
    async fn delete_token(&self, hash: &str) -> Result<()>;
    async fn delete_tokens_for(&self, user_id: &str) -> Result<()>;
    async fn links_since(&self, user_id: &str, since: DateTime<Utc>) -> Result<usize>;
    async fn get_override(&self, agency_id: &str) -> Result<Option<LimitOverride>>;
    async fn save_override(&self, o: &LimitOverride) -> Result<()>;
    async fn members_for(&self, agency_id: &str) -> Result<Vec<TeamMember>>;
    async fn get_member(&self, agency_id: &str, email: &str) -> Result<Option<TeamMember>>;
    async fn save_member(&self, m: &TeamMember) -> Result<()>;
    async fn delete_member(&self, agency_id: &str, email: &str) -> Result<()>;
    async fn add_audit(&self, a: &AuditEntry) -> Result<()>;
    /// Newest first.
    async fn audit(&self, agency_id: &str, limit: usize) -> Result<Vec<AuditEntry>>;
    async fn get_cap(&self, tenant_id: &str) -> Result<Option<ClientCap>>;
    async fn save_cap(&self, c: &ClientCap) -> Result<()>;
    async fn delete_cap(&self, tenant_id: &str) -> Result<()>;
}

#[derive(Default)]
struct Mem {
    settings: Vec<PortalSettings>,
    domains: Vec<PortalDomain>,
    users: Vec<PortalUser>,
    tokens: Vec<PortalToken>,
    overrides: Vec<LimitOverride>,
    members: Vec<TeamMember>,
    audit: Vec<AuditEntry>,
    caps: Vec<ClientCap>,
}

#[derive(Default)]
pub struct MemoryPortalStore(Mutex<Mem>);

impl MemoryPortalStore {
    pub fn new() -> Self {
        Self::default()
    }
}

fn upsert<T: Clone>(v: &mut Vec<T>, item: &T, same: impl Fn(&T) -> bool) {
    match v.iter_mut().find(|x| same(x)) {
        Some(x) => *x = item.clone(),
        None => v.push(item.clone()),
    }
}

#[async_trait]
impl PortalStore for MemoryPortalStore {
    async fn get_settings(&self, a: &str) -> Result<Option<PortalSettings>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .settings
            .iter()
            .find(|s| s.agency_id == a)
            .cloned())
    }
    async fn save_settings(&self, s: &PortalSettings) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().settings, s, |x| {
            x.agency_id == s.agency_id
        });
        Ok(())
    }
    async fn domains_for(&self, a: &str) -> Result<Vec<PortalDomain>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .domains
            .iter()
            .filter(|d| d.agency_id == a)
            .cloned()
            .collect())
    }
    async fn domain_by_host(&self, h: &str) -> Result<Option<PortalDomain>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .domains
            .iter()
            .find(|d| d.host == h)
            .cloned())
    }
    async fn save_domain(&self, d: &PortalDomain) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().domains, d, |x| x.host == d.host);
        Ok(())
    }
    async fn delete_domain(&self, h: &str) -> Result<()> {
        self.0.lock().unwrap().domains.retain(|d| d.host != h);
        Ok(())
    }
    async fn users_for(&self, a: &str) -> Result<Vec<PortalUser>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .users
            .iter()
            .filter(|u| u.agency_id == a)
            .cloned()
            .collect())
    }
    async fn report_users(&self) -> Result<Vec<PortalUser>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .users
            .iter()
            .filter(|u| u.monthly_report && !u.disabled)
            .cloned()
            .collect())
    }
    async fn get_user(&self, id: &str) -> Result<Option<PortalUser>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .users
            .iter()
            .find(|u| u.id == id)
            .cloned())
    }
    async fn user_by_email(&self, a: &str, e: &str) -> Result<Option<PortalUser>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .users
            .iter()
            .find(|u| u.agency_id == a && u.email == e)
            .cloned())
    }
    async fn save_user(&self, u: &PortalUser) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().users, u, |x| x.id == u.id);
        Ok(())
    }
    async fn delete_user(&self, id: &str) -> Result<()> {
        self.0.lock().unwrap().users.retain(|u| u.id != id);
        Ok(())
    }
    async fn save_token(&self, t: &PortalToken) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().tokens, t, |x| x.hash == t.hash);
        Ok(())
    }
    async fn get_token(&self, h: &str) -> Result<Option<PortalToken>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .tokens
            .iter()
            .find(|t| t.hash == h)
            .cloned())
    }
    async fn take_token(&self, h: &str, kind: TokenKind) -> Result<Option<PortalToken>> {
        let mut m = self.0.lock().unwrap();
        let i = m.tokens.iter().position(|t| t.hash == h && t.kind == kind);
        Ok(i.map(|i| m.tokens.remove(i)))
    }
    async fn delete_token(&self, h: &str) -> Result<()> {
        self.0.lock().unwrap().tokens.retain(|t| t.hash != h);
        Ok(())
    }
    async fn delete_tokens_for(&self, u: &str) -> Result<()> {
        self.0.lock().unwrap().tokens.retain(|t| t.user_id != u);
        Ok(())
    }
    async fn links_since(&self, u: &str, since: DateTime<Utc>) -> Result<usize> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .tokens
            .iter()
            .filter(|t| t.user_id == u && t.kind == TokenKind::Link && t.created_at >= since)
            .count())
    }
    async fn get_override(&self, a: &str) -> Result<Option<LimitOverride>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .overrides
            .iter()
            .find(|o| o.agency_id == a)
            .cloned())
    }
    async fn save_override(&self, o: &LimitOverride) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().overrides, o, |x| {
            x.agency_id == o.agency_id
        });
        Ok(())
    }
    async fn members_for(&self, a: &str) -> Result<Vec<TeamMember>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .members
            .iter()
            .filter(|m| m.agency_id == a)
            .cloned()
            .collect())
    }
    async fn get_member(&self, a: &str, e: &str) -> Result<Option<TeamMember>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .members
            .iter()
            .find(|m| m.agency_id == a && m.email == e)
            .cloned())
    }
    async fn save_member(&self, m: &TeamMember) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().members, m, |x| {
            x.agency_id == m.agency_id && x.email == m.email
        });
        Ok(())
    }
    async fn delete_member(&self, a: &str, e: &str) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .members
            .retain(|m| !(m.agency_id == a && m.email == e));
        Ok(())
    }
    async fn add_audit(&self, a: &AuditEntry) -> Result<()> {
        self.0.lock().unwrap().audit.push(a.clone());
        Ok(())
    }
    async fn audit(&self, a: &str, limit: usize) -> Result<Vec<AuditEntry>> {
        let mut v: Vec<AuditEntry> = self
            .0
            .lock()
            .unwrap()
            .audit
            .iter()
            .filter(|x| x.agency_id == a)
            .cloned()
            .collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.at));
        v.truncate(limit);
        Ok(v)
    }
    async fn get_cap(&self, t: &str) -> Result<Option<ClientCap>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .caps
            .iter()
            .find(|c| c.tenant_id == t)
            .cloned())
    }
    async fn save_cap(&self, c: &ClientCap) -> Result<()> {
        upsert(&mut self.0.lock().unwrap().caps, c, |x| {
            x.tenant_id == c.tenant_id
        });
        Ok(())
    }
    async fn delete_cap(&self, t: &str) -> Result<()> {
        self.0.lock().unwrap().caps.retain(|c| c.tenant_id != t);
        Ok(())
    }
}

#[cfg(feature = "sqlite-store")]
pub mod sqlite {
    use super::*;
    use chrono::SecondsFormat;
    use sqlx::sqlite::SqlitePool;
    use sqlx::Row;

    pub struct SqlitePortalStore {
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
    fn kind(k: TokenKind) -> &'static str {
        match k {
            TokenKind::Link => "link",
            TokenKind::Session => "session",
        }
    }

    impl SqlitePortalStore {
        /// Same pool as the main store; its `migrate` applies this file too.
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
                .map(|r| {
                    serde_json::from_str(&r.get::<String, _>("data"))
                        .map_err(|x| Error::Store(x.to_string()))
                })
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

    #[async_trait]
    impl PortalStore for SqlitePortalStore {
        async fn get_settings(&self, a: &str) -> Result<Option<PortalSettings>> {
            Ok(self
                .rows(
                    "SELECT data FROM respondr_portal_settings WHERE agency_id = ?",
                    &[a.into()],
                )
                .await?
                .pop())
        }
        async fn save_settings(&self, s: &PortalSettings) -> Result<()> {
            self.exec("INSERT INTO respondr_portal_settings (agency_id, data) VALUES (?, ?) ON CONFLICT(agency_id) DO UPDATE SET data = excluded.data", &[s.agency_id.clone(), js(s)?]).await
        }
        async fn domains_for(&self, a: &str) -> Result<Vec<PortalDomain>> {
            self.rows(
                "SELECT data FROM respondr_portal_domains WHERE agency_id = ? ORDER BY host",
                &[a.into()],
            )
            .await
        }
        async fn domain_by_host(&self, h: &str) -> Result<Option<PortalDomain>> {
            Ok(self
                .rows(
                    "SELECT data FROM respondr_portal_domains WHERE host = ?",
                    &[h.into()],
                )
                .await?
                .pop())
        }
        async fn save_domain(&self, d: &PortalDomain) -> Result<()> {
            self.exec("INSERT INTO respondr_portal_domains (host, agency_id, data) VALUES (?, ?, ?) ON CONFLICT(host) DO UPDATE SET data = excluded.data", &[d.host.clone(), d.agency_id.clone(), js(d)?]).await
        }
        async fn delete_domain(&self, h: &str) -> Result<()> {
            self.exec(
                "DELETE FROM respondr_portal_domains WHERE host = ?",
                &[h.into()],
            )
            .await
        }
        async fn users_for(&self, a: &str) -> Result<Vec<PortalUser>> {
            self.rows(
                "SELECT data FROM respondr_portal_users WHERE agency_id = ? ORDER BY email",
                &[a.into()],
            )
            .await
        }
        async fn report_users(&self) -> Result<Vec<PortalUser>> {
            Ok(self
                .rows::<PortalUser>("SELECT data FROM respondr_portal_users ORDER BY id", &[])
                .await?
                .into_iter()
                .filter(|u| u.monthly_report && !u.disabled)
                .collect())
        }
        async fn get_user(&self, id: &str) -> Result<Option<PortalUser>> {
            Ok(self
                .rows(
                    "SELECT data FROM respondr_portal_users WHERE id = ?",
                    &[id.into()],
                )
                .await?
                .pop())
        }
        async fn user_by_email(&self, a: &str, em: &str) -> Result<Option<PortalUser>> {
            Ok(self
                .rows(
                    "SELECT data FROM respondr_portal_users WHERE agency_id = ? AND email = ?",
                    &[a.into(), em.into()],
                )
                .await?
                .pop())
        }
        async fn save_user(&self, u: &PortalUser) -> Result<()> {
            self.exec(
                "INSERT INTO respondr_portal_users (id, agency_id, email, data) VALUES (?, ?, ?, ?) ON CONFLICT(id) DO UPDATE SET email = excluded.email, data = excluded.data",
                &[u.id.clone(), u.agency_id.clone(), u.email.clone(), js(u)?],
            )
            .await
        }
        async fn delete_user(&self, id: &str) -> Result<()> {
            self.exec(
                "DELETE FROM respondr_portal_users WHERE id = ?",
                &[id.into()],
            )
            .await
        }
        async fn save_token(&self, t: &PortalToken) -> Result<()> {
            self.exec(
                "INSERT INTO respondr_portal_tokens (hash, user_id, kind, created_at, expires_at, data) VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT(hash) DO UPDATE SET data = excluded.data",
                &[t.hash.clone(), t.user_id.clone(), kind(t.kind).into(), ts(t.created_at), ts(t.expires_at), js(t)?],
            )
            .await
        }
        async fn get_token(&self, h: &str) -> Result<Option<PortalToken>> {
            Ok(self
                .rows(
                    "SELECT data FROM respondr_portal_tokens WHERE hash = ?",
                    &[h.into()],
                )
                .await?
                .pop())
        }
        async fn take_token(&self, h: &str, k: TokenKind) -> Result<Option<PortalToken>> {
            let r = sqlx::query(
                "DELETE FROM respondr_portal_tokens WHERE hash = ? AND kind = ? RETURNING data",
            )
            .bind(h)
            .bind(kind(k))
            .fetch_optional(&self.pool)
            .await
            .map_err(e)?;
            r.map(|r| {
                serde_json::from_str(&r.get::<String, _>("data"))
                    .map_err(|x| Error::Store(x.to_string()))
            })
            .transpose()
        }
        async fn delete_token(&self, h: &str) -> Result<()> {
            self.exec(
                "DELETE FROM respondr_portal_tokens WHERE hash = ?",
                &[h.into()],
            )
            .await
        }
        async fn delete_tokens_for(&self, u: &str) -> Result<()> {
            self.exec(
                "DELETE FROM respondr_portal_tokens WHERE user_id = ?",
                &[u.into()],
            )
            .await
        }
        async fn links_since(&self, u: &str, since: DateTime<Utc>) -> Result<usize> {
            let r = sqlx::query("SELECT COUNT(*) AS n FROM respondr_portal_tokens WHERE user_id = ? AND kind = 'link' AND created_at >= ?").bind(u).bind(ts(since)).fetch_one(&self.pool).await.map_err(e)?;
            Ok(r.get::<i64, _>("n") as usize)
        }
        async fn get_override(&self, a: &str) -> Result<Option<LimitOverride>> {
            Ok(self
                .rows(
                    "SELECT data FROM respondr_agency_overrides WHERE agency_id = ?",
                    &[a.into()],
                )
                .await?
                .pop())
        }
        async fn save_override(&self, o: &LimitOverride) -> Result<()> {
            self.exec("INSERT INTO respondr_agency_overrides (agency_id, data) VALUES (?, ?) ON CONFLICT(agency_id) DO UPDATE SET data = excluded.data", &[o.agency_id.clone(), js(o)?]).await
        }
        async fn members_for(&self, a: &str) -> Result<Vec<TeamMember>> {
            self.rows(
                "SELECT data FROM respondr_agency_members WHERE agency_id = ? ORDER BY email",
                &[a.into()],
            )
            .await
        }
        async fn get_member(&self, a: &str, em: &str) -> Result<Option<TeamMember>> {
            Ok(self
                .rows(
                    "SELECT data FROM respondr_agency_members WHERE agency_id = ? AND email = ?",
                    &[a.into(), em.into()],
                )
                .await?
                .pop())
        }
        async fn save_member(&self, m: &TeamMember) -> Result<()> {
            self.exec("INSERT INTO respondr_agency_members (agency_id, email, data) VALUES (?, ?, ?) ON CONFLICT(agency_id, email) DO UPDATE SET data = excluded.data", &[m.agency_id.clone(), m.email.clone(), js(m)?]).await
        }
        async fn delete_member(&self, a: &str, em: &str) -> Result<()> {
            self.exec(
                "DELETE FROM respondr_agency_members WHERE agency_id = ? AND email = ?",
                &[a.into(), em.into()],
            )
            .await
        }
        async fn add_audit(&self, x: &AuditEntry) -> Result<()> {
            self.exec(
                "INSERT INTO respondr_agency_audit (id, agency_id, at, data) VALUES (?, ?, ?, ?)",
                &[x.id.clone(), x.agency_id.clone(), ts(x.at), js(x)?],
            )
            .await
        }
        async fn audit(&self, a: &str, limit: usize) -> Result<Vec<AuditEntry>> {
            self.rows("SELECT data FROM respondr_agency_audit WHERE agency_id = ? ORDER BY at DESC LIMIT CAST(? AS INTEGER)", &[a.into(), limit.to_string()]).await
        }
        async fn get_cap(&self, t: &str) -> Result<Option<ClientCap>> {
            Ok(self
                .rows(
                    "SELECT data FROM respondr_client_caps WHERE tenant_id = ?",
                    &[t.into()],
                )
                .await?
                .pop())
        }
        async fn save_cap(&self, c: &ClientCap) -> Result<()> {
            self.exec("INSERT INTO respondr_client_caps (tenant_id, agency_id, data) VALUES (?, ?, ?) ON CONFLICT(tenant_id) DO UPDATE SET agency_id = excluded.agency_id, data = excluded.data", &[c.tenant_id.clone(), c.agency_id.clone(), js(c)?]).await
        }
        async fn delete_cap(&self, t: &str) -> Result<()> {
            self.exec(
                "DELETE FROM respondr_client_caps WHERE tenant_id = ?",
                &[t.into()],
            )
            .await
        }
    }
}
