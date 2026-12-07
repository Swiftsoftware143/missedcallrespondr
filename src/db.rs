use sqlx::PgPool;

/// Runs the migrations ONCE, through the ledgered `sqlx::migrate!` path (ARCHITECTURE.md rule 14).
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
