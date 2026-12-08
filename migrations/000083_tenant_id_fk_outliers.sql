-- 000083 — tenant_id -> tenants(id) FK on the LAST three tenant_id outliers:
--   coreswift_push_queue, feedback, rls_probes   (card t_71f03ee1)
--
-- WHY
--   These three carry a `tenant_id uuid NOT NULL` with no foreign key to tenants, so a tenant retire
--   left their rows behind with nothing to reclaim them. It is an OUTLIER fix, not a new convention:
--   re-measured live 2026-12-08 as superuser, missedcallrespondr holds 52 tables with a tenant_id
--   column and 49 of them already have a real FK to tenants(id); after this file it is 52/52. (The
--   parent card's list also named `integration_targets` and `tags` — both ALREADY carry
--   `..._tenant_id_fkey ON DELETE CASCADE` in THIS database, so nothing is done for them here.)
--
-- DRIFT: ZERO, so a PLAIN VALIDATING FK (no NOT VALID, no quarantine, nothing disposed)
--   Measured 2026-12-08 at census time, read as superuser (all three tables are RLS FORCE, so a
--   count(*) as the app role would be a false negative):
--     coreswift_push_queue 0 rows / 0 dangling
--     feedback             0 rows / 0 dangling
--     rls_probes           0 rows / 0 dangling
--   Nothing has to tolerate a legacy row on this database, so the constraint is added VALIDATING and
--   `convalidated = t` from the moment it lands. The previous card (000082, t_0229c0de) had to use
--   NOT VALID because 13 legacy rows existed; that shape is not needed here.
--
--   The one thing a plain ADD cannot survive is a row that appears BETWEEN this census and the deploy
--   (all three tables take live writes: the CoreSwift push worker, customer feedback, the cross-tenant
--   RLS test). That case is handled below: the ADD is retried as NOT VALID with a WARNING instead of
--   failing the boot, and the self-heal block then validates it as soon as the table is clean again.
--   On a database with no drift the first branch wins and nothing is ever NOT VALID.
--
-- THE PARENT IS `tenants`, VERIFIED IN CODE (not assumed)
--   coreswift_push_queue.tenant_id — INSERTed by this app's own outbox (handlers/coreswift_external.rs,
--     `INSERT INTO coreswift_push_queue (tenant_id, payload, ...)`) from the tenant that owns the lead;
--     the sweeper re-reads tenant_id per row. This queue is NOT written by CoreSwift-CRM — CoreSwift-CRM
--     has no such table; it is a per-app outbox duplicated by name across this fleet's apps. Its only
--     writer and its only delete path are inside THIS app.
--   feedback.tenant_id             — INSERT binds claims.aid (the tenant, the same value
--     admin_handler::guard_protected compares a tenant id against); the reader is operator-wide and
--     RLS FORCE gates it.
--   rls_probes.tenant_id           — probe row for scripts/arch/cross-tenant-rls-test.sh; the probe
--     tenant it names must be a live tenant for the test to mean anything.
--
-- WHY ON DELETE CASCADE
--   This app retires a workspace with a bare `DELETE FROM tenants` and relies entirely on the FK graph
--   (admin_handler.rs::delete_tenant and probe_sweep.rs both issue the DELETE with no child sweep), so
--   a NO ACTION FK here would turn every retire into a 23503. All 49 of this database's tenant FKs are
--   CASCADE — that is what this schema already means by "this row belongs to that tenant". None of
--   these three rows means anything without its tenant: a pending CoreSwift push for a deleted workspace
--   must NOT be delivered, customer feedback for a workspace that no longer exists is not part of any
--   retention policy, and an RLS probe is pure test scaffolding.
--
-- IDEMPOTENT: every ADD is guarded by name and every VALIDATE is skipped when convalidated.
-- No BEGIN/COMMIT: sqlx runs this file as one batch.
--
-- TO FINISH LATER (only if a row lands mid-deploy and the fallback fires): dispose of the offending
-- rows, then re-run this file — the self-heal block validates without a second migration.

DO $fk$
BEGIN
    -- Plain validating ADD: drift is 0 on this database, so this validates on the spot.
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conname = 'coreswift_push_queue_tenant_id_fkey'
           AND conrelid = 'public.coreswift_push_queue'::regclass
    ) THEN
        BEGIN
            ALTER TABLE public.coreswift_push_queue
                ADD CONSTRAINT coreswift_push_queue_tenant_id_fkey
                FOREIGN KEY (tenant_id) REFERENCES public.tenants (id)
                ON DELETE CASCADE;
        EXCEPTION WHEN foreign_key_violation THEN
            ALTER TABLE public.coreswift_push_queue
                ADD CONSTRAINT coreswift_push_queue_tenant_id_fkey
                FOREIGN KEY (tenant_id) REFERENCES public.tenants (id)
                ON DELETE CASCADE NOT VALID;
            RAISE WARNING 'coreswift_push_queue_tenant_id_fkey: a row named a dead tenant between census and deploy, added NOT VALID (new writes still rejected; self-heal below will validate)';
        END;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conname = 'feedback_tenant_id_fkey'
           AND conrelid = 'public.feedback'::regclass
    ) THEN
        BEGIN
            ALTER TABLE public.feedback
                ADD CONSTRAINT feedback_tenant_id_fkey
                FOREIGN KEY (tenant_id) REFERENCES public.tenants (id)
                ON DELETE CASCADE;
        EXCEPTION WHEN foreign_key_violation THEN
            ALTER TABLE public.feedback
                ADD CONSTRAINT feedback_tenant_id_fkey
                FOREIGN KEY (tenant_id) REFERENCES public.tenants (id)
                ON DELETE CASCADE NOT VALID;
            RAISE WARNING 'feedback_tenant_id_fkey: a row named a dead tenant between census and deploy, added NOT VALID (new writes still rejected; self-heal below will validate)';
        END;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conname = 'rls_probes_tenant_id_fkey'
           AND conrelid = 'public.rls_probes'::regclass
    ) THEN
        BEGIN
            ALTER TABLE public.rls_probes
                ADD CONSTRAINT rls_probes_tenant_id_fkey
                FOREIGN KEY (tenant_id) REFERENCES public.tenants (id)
                ON DELETE CASCADE;
        EXCEPTION WHEN foreign_key_violation THEN
            ALTER TABLE public.rls_probes
                ADD CONSTRAINT rls_probes_tenant_id_fkey
                FOREIGN KEY (tenant_id) REFERENCES public.tenants (id)
                ON DELETE CASCADE NOT VALID;
            RAISE WARNING 'rls_probes_tenant_id_fkey: a row named a dead tenant between census and deploy, added NOT VALID (new writes still rejected; self-heal below will validate)';
        END;
    END IF;
END
$fk$;

-- Self-heal (fleet guard idiom): only does work if the fallback above fired. VALIDATE scans under
-- SHARE UPDATE EXCLUSIVE — it blocks neither reads nor writes — and a residual violation is caught as
-- foreign_key_violation, leaving the constraint NOT VALID with a WARNING instead of failing the boot.
DO $heal$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conname = 'coreswift_push_queue_tenant_id_fkey'
           AND conrelid = 'public.coreswift_push_queue'::regclass
           AND convalidated
    ) THEN
        BEGIN
            ALTER TABLE public.coreswift_push_queue VALIDATE CONSTRAINT coreswift_push_queue_tenant_id_fkey;
            RAISE NOTICE 'coreswift_push_queue_tenant_id_fkey validated: every existing row names a live tenant';
        EXCEPTION WHEN foreign_key_violation THEN
            RAISE WARNING 'coreswift_push_queue_tenant_id_fkey still NOT VALID: a row names a dead tenant; new writes are still rejected';
        END;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conname = 'feedback_tenant_id_fkey'
           AND conrelid = 'public.feedback'::regclass
           AND convalidated
    ) THEN
        BEGIN
            ALTER TABLE public.feedback VALIDATE CONSTRAINT feedback_tenant_id_fkey;
            RAISE NOTICE 'feedback_tenant_id_fkey validated: every existing row names a live tenant';
        EXCEPTION WHEN foreign_key_violation THEN
            RAISE WARNING 'feedback_tenant_id_fkey still NOT VALID: a row names a dead tenant; new writes are still rejected';
        END;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conname = 'rls_probes_tenant_id_fkey'
           AND conrelid = 'public.rls_probes'::regclass
           AND convalidated
    ) THEN
        BEGIN
            ALTER TABLE public.rls_probes VALIDATE CONSTRAINT rls_probes_tenant_id_fkey;
            RAISE NOTICE 'rls_probes_tenant_id_fkey validated: every existing row names a live tenant';
        EXCEPTION WHEN foreign_key_violation THEN
            RAISE WARNING 'rls_probes_tenant_id_fkey still NOT VALID: a row names a dead tenant; new writes are still rejected';
        END;
    END IF;
END
$heal$;

COMMENT ON COLUMN public.coreswift_push_queue.tenant_id IS
    'FK to tenants(id) ON DELETE CASCADE (000083, card t_71f03ee1): enforced on every write; 0 dangling rows at census, constraint validated on arrival.';
COMMENT ON COLUMN public.feedback.tenant_id IS
    'FK to tenants(id) ON DELETE CASCADE (000083, card t_71f03ee1): enforced on every write; 0 dangling rows at census, constraint validated on arrival.';
COMMENT ON COLUMN public.rls_probes.tenant_id IS
    'FK to tenants(id) ON DELETE CASCADE (000083, card t_71f03ee1): probe rows can only name a live tenant; 0 dangling rows at census, constraint validated on arrival.';
