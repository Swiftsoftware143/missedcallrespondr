-- 000127_respondr_campaigns.sql — the 8 `respondr_campaign*` tables for the campaigns update of the
-- voice + texting crate (crate crates/respondr-voice-text, migrations/postgres/
-- 20261227000002_respondr_campaigns.sql; kanban t_5f549b34, Duet 01MAWMN84NYC11HTCRQSFQN8E1).
--
-- Same shape as 000124: new tables only, nothing existing is altered or dropped, every switch is
-- OFF (campaign_templates, campaign_flows, campaign_switching, split_testing, analytics).
-- Records are stored as JSONB in `data` next to the columns used for lookups; times are UTC
-- RFC 3339 text, the same as 000124 so they sort as text.
-- The host reads them through `src/voice_text_campaigns.rs` (PgCampaignStore).
--
-- Idempotent: CREATE TABLE IF NOT EXISTS / CREATE INDEX IF NOT EXISTS / ON CONFLICT DO NOTHING.

-- ── 1. the 8 tables ──────────────────────────────────────────────────────────────────────────
CREATE TABLE IF NOT EXISTS respondr_campaign_templates (
    id TEXT PRIMARY KEY,
    data JSONB NOT NULL
);

CREATE TABLE IF NOT EXISTS respondr_template_assignments (
    template_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    data JSONB NOT NULL,
    PRIMARY KEY (template_id, tenant_id)
);
CREATE INDEX IF NOT EXISTS respondr_template_assignments_tenant ON respondr_template_assignments (tenant_id);

CREATE TABLE IF NOT EXISTS respondr_campaigns (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    data JSONB NOT NULL
);
CREATE INDEX IF NOT EXISTS respondr_campaigns_tenant ON respondr_campaigns (tenant_id);

CREATE TABLE IF NOT EXISTS respondr_number_plans (
    tenant_id TEXT NOT NULL,
    number TEXT NOT NULL,
    data JSONB NOT NULL,
    PRIMARY KEY (tenant_id, number)
);

CREATE TABLE IF NOT EXISTS respondr_split_tests (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    data JSONB NOT NULL
);
CREATE INDEX IF NOT EXISTS respondr_split_tests_tenant ON respondr_split_tests (tenant_id);

CREATE TABLE IF NOT EXISTS respondr_campaign_runs (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    phone TEXT NOT NULL,
    call_control_id TEXT,
    status TEXT NOT NULL,
    due_at TEXT,
    started_at TEXT NOT NULL,
    data JSONB NOT NULL
);
CREATE INDEX IF NOT EXISTS respondr_campaign_runs_person ON respondr_campaign_runs (tenant_id, phone, status, started_at);
CREATE INDEX IF NOT EXISTS respondr_campaign_runs_call ON respondr_campaign_runs (call_control_id);
CREATE INDEX IF NOT EXISTS respondr_campaign_runs_due ON respondr_campaign_runs (status, due_at);

CREATE TABLE IF NOT EXISTS respondr_closed_leads (
    tenant_id TEXT NOT NULL,
    phone TEXT NOT NULL,
    closed_at TEXT NOT NULL,
    PRIMARY KEY (tenant_id, phone)
);

CREATE TABLE IF NOT EXISTS respondr_campaign_events (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    campaign_id TEXT,
    kind TEXT NOT NULL,
    at TEXT NOT NULL,
    data JSONB NOT NULL
);
CREATE INDEX IF NOT EXISTS respondr_campaign_events_tenant_at ON respondr_campaign_events (tenant_id, at);
CREATE INDEX IF NOT EXISTS respondr_campaign_events_at ON respondr_campaign_events (at);

-- ── 2. tenant isolation: the 7 tenant_id tables forced + policied (TEXT tenant id) ───────────
DO $$
DECLARE
    t text;
    tt text[] := ARRAY[
        'respondr_template_assignments', 'respondr_campaigns', 'respondr_number_plans',
        'respondr_split_tests', 'respondr_campaign_runs', 'respondr_closed_leads',
        'respondr_campaign_events'
    ];
BEGIN
    FOREACH t IN ARRAY tt LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('DROP POLICY IF EXISTS tenant_isolation ON %I', t);
        EXECUTE format($f$
            CREATE POLICY tenant_isolation ON %I
                FOR ALL
                USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')
                       OR current_setting('app.service', true) = 'on')
                WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')
                            OR current_setting('app.service', true) = 'on')
        $f$, t);
    END LOOP;
END $$;

-- The one table with no tenant_id: the shared template library. Registered with its reason.
INSERT INTO tenant_isolation_exempt (table_name, reason) VALUES
    ('respondr_campaign_templates', 'shared campaign template library (catalogue; admin-surface and read-only for clients)')
ON CONFLICT DO NOTHING;

-- The app connects as `app_mcr` (not the owner), so it needs its own grants.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_mcr') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON
            respondr_campaign_templates, respondr_template_assignments, respondr_campaigns,
            respondr_number_plans, respondr_split_tests, respondr_campaign_runs,
            respondr_closed_leads, respondr_campaign_events
        TO app_mcr;
    END IF;
END $$;
