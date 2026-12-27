-- (Postgres) Times are UTC RFC 3339 text, same as 20261227000001, so they sort as text.
-- MissedCall Respondr campaigns: template library, client campaigns, number schedules,
-- split tests, runs, closed leads and analytics events. New tables only; nothing existing changes.
-- Records are stored as JSON in `data` next to the columns used for lookups.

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
