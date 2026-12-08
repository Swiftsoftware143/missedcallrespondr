-- 000082 — tenant_id -> tenants(id) FK on email_suppressions (card t_0229c0de deciding t_9d31d72f).
--
-- WHY
--   email_suppressions.tenant_id carried no foreign key to tenants, so 13 suppression rows (all
--   @example.invalid probe/operator fixtures, 2026-11-23..25) survived the retirement of the tenants
--   they named. Outlier fix, not a new convention: 48 of the 52 missedcallrespondr tables with a
--   tenant_id column already have a real FK to tenants(id).
--
-- DISPOSAL OF THE LEGACY ROWS (done before this file ships, card t_0229c0de)
--   The 13 rows were synthetic probe residue, read by no live flow (every path binds tenant_id and
--   RLS FORCE hides a dead tenant's rows). Each was ledgered in `orphaned_rows` and archived as full-row
--   JSON (audits/t_9d31d72f, audits/t_0229c0de/pre-delete.*.json) before deletion — reversible — so
--   nothing below has to tolerate a dangling row on this database.
--
-- THE SHAPE (fleet guard idiom, docs/fleet-migration-guard-convention-2026-09-21.md)
--   ADD CONSTRAINT ... NOT VALID never scans existing rows, so a database that still holds legacy rows
--   can deploy, and every NEW insert/update is checked from that moment (drift stops growing). The
--   self-heal block then VALIDATEs once the table is clean, so `convalidated = t` is a property the
--   system maintains instead of a manual step. VALIDATE only scans (SHARE UPDATE EXCLUSIVE) and a
--   residual violation is caught as foreign_key_violation, leaving the constraint NOT VALID with a
--   WARNING instead of failing the boot.
--
-- WHY ON DELETE CASCADE
--   This app's tenant retire (handlers/admin_handler.rs) deletes the tenant and relies on the FK graph
--   to reclaim its children; all 48 of its tenant FKs are CASCADE today. A suppression entry is
--   meaningless without its tenant, and CASCADE keeps the retire all-or-nothing and lets the fleet
--   probe-residue sweep reclaim these children automatically instead of leaving ghosts behind.
--
-- IDEMPOTENT: guarded ADD, VALIDATE skipped when convalidated. No BEGIN/COMMIT: sqlx owns the batch.
-- TO FINISH LATER (if drift reappears): dispose of the offending rows, then re-run this file — the
-- self-heal block validates without needing a second migration.

DO $fk$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conname = 'email_suppressions_tenant_id_fkey'
           AND conrelid = 'public.email_suppressions'::regclass
    ) THEN
        ALTER TABLE public.email_suppressions
            ADD CONSTRAINT email_suppressions_tenant_id_fkey
            FOREIGN KEY (tenant_id) REFERENCES public.tenants (id)
            ON DELETE CASCADE NOT VALID;
    END IF;
END
$fk$;

DO $heal$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conname = 'email_suppressions_tenant_id_fkey'
           AND conrelid = 'public.email_suppressions'::regclass
           AND convalidated
    ) THEN
        BEGIN
            ALTER TABLE public.email_suppressions VALIDATE CONSTRAINT email_suppressions_tenant_id_fkey;
            RAISE NOTICE 'email_suppressions.email_suppressions_tenant_id_fkey validated: every existing row names a live tenant';
        EXCEPTION WHEN foreign_key_violation THEN
            RAISE WARNING 'email_suppressions.email_suppressions_tenant_id_fkey still NOT VALID: legacy rows name a dead tenant (dispose of them, then re-run this file); new writes are still rejected';
        END;
    END IF;
END
$heal$;

COMMENT ON COLUMN public.email_suppressions.tenant_id IS
    'FK to tenants(id) ON DELETE CASCADE (000082, card t_0229c0de): enforced on every write; 13 legacy dangling rows quarantined in orphaned_rows and disposed of before this shipped.';
