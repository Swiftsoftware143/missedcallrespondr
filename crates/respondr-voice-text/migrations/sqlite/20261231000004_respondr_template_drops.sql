-- (SQLite) Monthly template drops for the campaign template library. Arrays are JSON text here
-- (plan_slugs / template_ids), times are UTC RFC 3339 text, the same as the other campaign
-- tables. New tables only. Idempotent.

CREATE TABLE IF NOT EXISTS respondr_template_drops (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    release_month TEXT NOT NULL,
    release_date TEXT NOT NULL,
    plan_slugs TEXT NOT NULL DEFAULT '[]',
    template_ids TEXT NOT NULL DEFAULT '[]',
    note TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'queued',
    released_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS respondr_template_deliveries (
    drop_id TEXT NOT NULL,
    template_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    plan_slug TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    seen_at TEXT,
    PRIMARY KEY (drop_id, template_id, tenant_id)
);
CREATE INDEX IF NOT EXISTS respondr_template_deliveries_tenant
    ON respondr_template_deliveries (tenant_id, created_at DESC);
