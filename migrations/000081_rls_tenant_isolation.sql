-- 000081 — tenant isolation at the DATABASE level: ENABLE + FORCE ROW LEVEL SECURITY on every
-- tenant table (ARCHITECTURE.md D4 / rule 7; kanban t_36ddae49).
--
-- WHY
--   `WHERE tenant_id = $1` in every handler is one forgotten line away from a breach. The backstop
--   is the database itself: the app connects as `app_mcr`, a role that does NOT own these tables and
--   does NOT carry BYPASSRLS (ARCHITECTURE §6 trap #3 — an owner connection makes RLS silently
--   inert, which is why the ownership split ships with this file and not after it).
--
-- HOW A QUERY IS SCOPED
--   `src/db.rs` sets, on EVERY connection checkout, one of two session variables:
--     app.tenant_id = '<uuid>'  — an authenticated request: only that tenant's rows exist
--     app.service   = 'on'      — system work (boot backfills, workers, the MCP door, the anonymous
--                                 router, the platform-admin surface) which is cross-tenant by nature
--   Neither set (any query outside a declared scope) matches NOTHING: the policy fails CLOSED.
--
--   `nullif(current_setting('app.tenant_id', true), '')::uuid` is NULL when the GUC is unset or
--   empty, and `tenant_id = NULL` is NULL — not true — so the row is invisible. There is no
--   "unset means everything" arm on purpose.
--
-- FORCE, not just ENABLE
--   Without FORCE the table OWNER bypasses the policy. FORCE makes the policy bind the owner too;
--   only a superuser (the migration role) is exempt, and that role runs no customer query.
--
-- IDEMPOTENT: re-running on an already-protected database drops and recreates the same policy and
-- re-asserts the flags. It touches NO row of customer data: the only table it creates is
-- `rls_probes`, which exists so the cross-tenant test (scripts/arch/cross-tenant-rls-test.sh) can
-- prove the WRITE arm as well as the read arm without writing into a customer table.

-- The write arm's instrument: two columns that matter (tenant_id + note) and nothing else.
CREATE TABLE IF NOT EXISTS rls_probes (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id uuid NOT NULL,
    note text NOT NULL DEFAULT '',
    created_at timestamptz NOT NULL DEFAULT now()
);

COMMENT ON TABLE rls_probes IS
    'Probe table for the cross-tenant RLS acceptance (scripts/arch/cross-tenant-rls-test.sh). Carries NO customer data; every row is created and removed by that test.';

DO $$
DECLARE
    t text;
    n int := 0;
BEGIN
    FOR t IN
        SELECT c.relname
          FROM pg_class c
          JOIN pg_namespace ns ON ns.oid = c.relnamespace
         WHERE ns.nspname = 'public'
           AND c.relkind = 'r'
           AND c.relname <> '_sqlx_migrations'
           AND EXISTS (
                 SELECT 1 FROM information_schema.columns ic
                  WHERE ic.table_schema = 'public'
                    AND ic.table_name = c.relname
                    AND ic.column_name = 'tenant_id')
         ORDER BY c.relname
    LOOP
        EXECUTE format('ALTER TABLE public.%I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE public.%I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('DROP POLICY IF EXISTS tenant_isolation ON public.%I', t);
        EXECUTE format(
            $fmt$CREATE POLICY tenant_isolation ON public.%I
                    FOR ALL
                    USING (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
                           OR current_setting('app.service', true) = 'on')
                    WITH CHECK (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
                           OR current_setting('app.service', true) = 'on')$fmt$, t);
        n := n + 1;
    END LOOP;
    RAISE NOTICE 'rls: % tenant table(s) now ENABLE + FORCE with the tenant_isolation policy', n;
END
$$;
