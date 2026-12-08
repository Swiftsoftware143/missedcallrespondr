//! Database connections and the tenant scope every query runs under (ARCHITECTURE.md D4 / rule 7).
//!
//! # Why this file owns the pool
//!
//! Defence-in-depth needs the DATABASE to know whose request it is serving. The app connects as
//! `app_mcr` — a role that does NOT own the tables and has NO `BYPASSRLS` (trap #3: an owner
//! connection makes `ROW LEVEL SECURITY` silently inert) — and every tenant table carries
//! `ENABLE` + `FORCE ROW LEVEL SECURITY` with one policy:
//!
//! ```text
//! tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
//!   OR current_setting('app.service', true) = 'on'
//! ```
//!
//! `app.tenant_id` is set on EVERY connection checkout from the scope of the task that is asking
//! (`SCOPE` below), so a query can never run on a connection left holding another request's
//! tenant. Outside a scope the GUC is empty and the policy matches nothing — fail CLOSED, never
//! open. `app.service` is set only for the system contexts below (boot backfills, background
//! workers, the MCP door, the anonymous router) which are cross-tenant by nature.
//!
//! The migration role is separate (see `run_migrations`): DDL needs the owner, and the app role
//! deliberately cannot run it.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

tokio::task_local! {
    /// The database scope of the work running in THIS task.
    ///
    /// `Some(tenant)` — one customer's request: only that tenant's rows are visible.
    /// `None` — the service scope (system work): every row is visible, no tenant is assumed.
    /// No scope at all — fail closed: the policy matches nothing.
    ///
    /// A task-local, not a request extension, because the connection hook has no access to the
    /// request: sqlx calls it at checkout, inside the task that awaits it.
    static SCOPE: Option<Uuid>;
}

/// Run `fut` with the database scope `tenant` (`None` = service scope). See [`SCOPE`].
pub async fn scoped<F: std::future::Future>(tenant: Option<Uuid>, fut: F) -> F::Output {
    SCOPE.scope(tenant, fut).await
}

/// Run `fut` scoped to ONE tenant — the scope of every authenticated request.
pub async fn tenant_scope<F: std::future::Future>(tenant: Uuid, fut: F) -> F::Output {
    SCOPE.scope(Some(tenant), fut).await
}

/// Run `fut` in the SERVICE scope — cross-tenant system work (boot backfills, workers, the
/// anonymous router, the MCP door, platform-admin reads). Never wrap a customer request in this.
pub async fn service_scope<F: std::future::Future>(fut: F) -> F::Output {
    SCOPE.scope(None, fut).await
}

/// Push this task's scope onto one connection, at checkout. One round trip, colocated with the
/// query it protects — and it runs on EVERY checkout, so a pooled connection can never carry a
/// previous request's tenant into this one.
async fn apply_scope(conn: &mut PgConnection, always_service: bool) -> Result<(), sqlx::Error> {
    let (tenant_id, service) = match SCOPE.try_with(|s| *s) {
        Ok(Some(id)) => (id.to_string(), "off"),
        Ok(None) => (String::new(), "on"),
        // No scope at all: not a customer request and not declared system work — show nothing.
        Err(_) => (String::new(), "off"),
    };
    let (tenant_id, service) = if always_service {
        (String::new(), "on")
    } else {
        (tenant_id, service)
    };
    sqlx::query(
        "SELECT set_config('app.tenant_id', $1, false), set_config('app.service', $2, false)",
    )
    .bind(tenant_id)
    .bind(service)
    .execute(conn)
    .await?;
    Ok(())
}

fn connect_options(url: &str) -> PgConnectOptions {
    url.parse::<PgConnectOptions>()
        .unwrap_or_else(|e| panic!("DATABASE_URL is not a valid Postgres URL: {e}"))
}

/// The REQUEST pool: as `app_mcr`, scoped per checkout from [`SCOPE`], fail-closed outside a scope.
pub async fn connect_app(url: &str, max_connections: u32) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(max_connections)
        .min_connections(2)
        .before_acquire(|conn, _meta| {
            Box::pin(async move { apply_scope(conn, false).await.map(|()| true) })
        })
        .connect_with(connect_options(url))
        .await
}

/// The SYSTEM pool: same role, but every connection is always in the service scope. Used by the
/// boot backfills, the background workers and the MCP door — the paths that have no tenant.
pub async fn connect_service(url: &str, max_connections: u32) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(max_connections)
        .min_connections(1)
        .before_acquire(|conn, _meta| {
            Box::pin(async move { apply_scope(conn, true).await.map(|()| true) })
        })
        .connect_with(connect_options(url))
        .await
}

/// Runs the migrations ONCE, through the ledgered `sqlx::migrate!` path (ARCHITECTURE.md rule 14).
///
/// Called on the MIGRATION pool (`MIGRATION_DATABASE_URL`, the owning role): `app_mcr` cannot run
/// DDL, and must not — an app role that owns the tables it queries bypasses RLS (trap #3).
///
/// Before 2026-12-07 (kanban t_bb329b9f) this function replayed all 76 `migrations/*.sql` files on
/// EVERY boot through `raw_sql`. Eight of those files carry `DELETE`/`DROP` and eight run `INSERT`s
/// with no `ON CONFLICT`, so the hazard was one edited seed file away from touching live rows at
/// container start — the exact class of defect rule 14 bans.
///
/// The cutover executed ZERO DDL against production, because the no-op was measured first: replaying
/// all 76 files against a full copy of live left the whole-catalog + row-count fingerprint unchanged
/// (evidence `/opt/swift/audits/t_bb329b9f/out/m2-missedcall/`, 730dee03… before and after). The
/// ledger was then baselined by `scripts/arch/baseline-ledger.py`, which writes the exact
/// `_sqlx_migrations` rows (sha384 per file, the same digest sqlx computes) that a normal apply
/// would have written; on the next boot sqlx validates them and applies nothing.
///
/// A failure here is NOT benign and must never be reported as one. sqlx validates the applied set
/// against the files BEFORE applying anything, so a checksum mismatch, a duplicate version or a
/// missing file means the schema is behind the binary. The process therefore REFUSES to serve
/// (exit 1). There is deliberately no `MIGRATIONS_FATAL` escape hatch: per §5 criterion 3, drift
/// must fail boot.
pub async fn run_migrations(pool: &PgPool) -> Result<(), sqlx::Error> {
    match sqlx::migrate!("./migrations").run(pool).await {
        Ok(()) => {
            tracing::info!("migrations: ledger matches this binary; schema is up to date");
            Ok(())
        }
        Err(e) => {
            let kind = format!("{:?}", e)
                .split('(')
                .next()
                .unwrap_or("MigrateError")
                .trim()
                .to_string();
            tracing::error!(
                error = %e,
                error_kind = %kind,
                "MIGRATION RUN FAILED — no further pending migration was applied, so the schema may be behind this binary"
            );
            tracing::error!(
                "Refusing to serve: fix the migration (never edit an applied file — add a new \
                 higher-numbered version, see migrations/README.md) and redeploy"
            );
            std::process::exit(1);
        }
    }
}
