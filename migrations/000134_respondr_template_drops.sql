-- 000134_respondr_template_drops.sql — monthly template drops for the campaign template library
-- (crate crates/respondr-voice-text, migrations/postgres/20261231000004_respondr_template_drops.sql).
--
-- David via Muse seq 12377: "template stays library copy, use admin assign per plan, monthly drip".
-- A drop queues library templates for a release month, linked to payment plan slugs (empty = every
-- plan). On its release date each matching client account gets one delivery row per template —
-- once, thanks to the (drop_id, template_id, tenant_id) primary key — and the templates appear in
-- that account's library marked "New this month".
--
-- New tables only, plain typed columns (no JSONB); nothing existing is altered or dropped.
-- Idempotent: CREATE TABLE IF NOT EXISTS / CREATE INDEX IF NOT EXISTS.

CREATE TABLE IF NOT EXISTS respondr_template_drops (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    -- 'YYYY-MM'
    release_month TEXT NOT NULL,
    release_date DATE NOT NULL,
    -- Payment plan slugs that get this drop. Empty = every plan.
    plan_slugs TEXT[] NOT NULL DEFAULT '{}',
    -- Library template ids included in the drop.
    template_ids TEXT[] NOT NULL DEFAULT '{}',
    note TEXT NOT NULL DEFAULT '',
    -- queued | released | cancelled
    status TEXT NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued', 'released', 'cancelled')),
    released_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS respondr_template_drops_due
    ON respondr_template_drops (release_date, status);

-- Per-account delivery log: one row per (drop, template, account), so nobody gets the same
-- template twice and a re-run never duplicates a delivery.
CREATE TABLE IF NOT EXISTS respondr_template_deliveries (
    drop_id TEXT NOT NULL REFERENCES respondr_template_drops(id) ON DELETE CASCADE,
    template_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    plan_slug TEXT NOT NULL DEFAULT '',
    -- when the template was delivered to this account (the audit-floor created_at)
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    seen_at TIMESTAMPTZ,
    PRIMARY KEY (drop_id, template_id, tenant_id)
);
CREATE INDEX IF NOT EXISTS respondr_template_deliveries_tenant
    ON respondr_template_deliveries (tenant_id, created_at DESC);

-- Tenant-scoped delivery rows carry the standard tenant isolation policy (rule 7).
ALTER TABLE respondr_template_deliveries ENABLE ROW LEVEL SECURITY;
ALTER TABLE respondr_template_deliveries FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_isolation ON respondr_template_deliveries;
CREATE POLICY tenant_isolation ON respondr_template_deliveries
    FOR ALL
    USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')
           OR current_setting('app.service', true) = 'on')
    WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')
                OR current_setting('app.service', true) = 'on');

-- The app connects as `app_mcr` (not the owner), so it needs its own grants.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_mcr') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON respondr_template_drops, respondr_template_deliveries TO app_mcr;
    END IF;
END $$;
