-- MissedCall Respondr voice and texting update (Postgres).
-- New tables only, all prefixed respondr_. Nothing existing is changed or dropped.
-- Times are UTC RFC 3339 text with microseconds and a Z (same as the SQLite store), so they sort as text.
-- A Postgres Store impl can bind the same strings; switch the columns to TIMESTAMPTZ if you prefer.

-- This crate's view of each client. Fill it from the app's own client table
-- (or implement Store::get_tenant over that table instead).
CREATE TABLE IF NOT EXISTS respondr_tenants (
    id TEXT PRIMARY KEY,
    business_name TEXT NOT NULL,
    timezone TEXT NOT NULL DEFAULT 'America/New_York',
    sending_number TEXT UNIQUE,
    call_connection_id TEXT,
    messaging_profile_id TEXT,
    owner_phone TEXT,
    va_phone TEXT,
    agency_id TEXT,
    knowledge TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS respondr_tenants_agency ON respondr_tenants(agency_id);

-- Per-client switches. No row = off.
CREATE TABLE IF NOT EXISTS respondr_tenant_features (
    tenant_id TEXT NOT NULL,
    feature TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant_id, feature)
);

-- Consent events, append only. Keep at least 4 years; this crate never deletes them.
CREATE TABLE IF NOT EXISTS respondr_consents (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    phone TEXT NOT NULL,
    channel TEXT NOT NULL CHECK (channel IN ('sms', 'voice')),
    status TEXT NOT NULL CHECK (status IN ('granted', 'revoked')),
    source TEXT NOT NULL,
    evidence TEXT NOT NULL,
    captured_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS respondr_consents_lookup ON respondr_consents(tenant_id, phone, channel, captured_at);

-- Opt-outs (STOP), per client account and channel.
CREATE TABLE IF NOT EXISTS respondr_suppressions (
    tenant_id TEXT NOT NULL,
    phone TEXT NOT NULL,
    channel TEXT NOT NULL,
    reason TEXT NOT NULL,
    at TEXT NOT NULL,
    PRIMARY KEY (tenant_id, phone, channel)
);

CREATE TABLE IF NOT EXISTS respondr_outbound (
    id BIGSERIAL PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    phone TEXT NOT NULL,
    channel TEXT NOT NULL,
    kind TEXT NOT NULL,
    at TEXT NOT NULL,
    body TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS respondr_outbound_limit ON respondr_outbound(tenant_id, phone, channel, kind, at);

-- 10DLC intake and status. intake holds the business tax id: restrict who can read this table.
CREATE TABLE IF NOT EXISTS respondr_tendlc (
    tenant_id TEXT PRIMARY KEY,
    intake TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('draft', 'submitted', 'approved', 'rejected')),
    campaign_id TEXT,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS respondr_kill_switch (
    tenant_id TEXT PRIMARY KEY,
    enabled INTEGER NOT NULL,
    reason TEXT NOT NULL,
    set_by TEXT NOT NULL,
    at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS respondr_missed_calls (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    caller TEXT NOT NULL,
    at TEXT NOT NULL,
    texted_at TEXT,
    alarmed_at TEXT
);
CREATE INDEX IF NOT EXISTS respondr_missed_calls_due ON respondr_missed_calls(texted_at, alarmed_at, at);
CREATE INDEX IF NOT EXISTS respondr_missed_calls_caller ON respondr_missed_calls(tenant_id, caller);

CREATE TABLE IF NOT EXISTS respondr_calls (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    call_control_id TEXT NOT NULL UNIQUE,
    purpose TEXT NOT NULL,
    caller TEXT NOT NULL,
    started_at TEXT NOT NULL,
    record TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS respondr_calls_tenant ON respondr_calls(tenant_id, started_at);

CREATE TABLE IF NOT EXISTS respondr_jobs (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    phone TEXT NOT NULL,
    job TEXT NOT NULL,
    payload TEXT NOT NULL,
    run_at TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    done INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS respondr_jobs_due ON respondr_jobs(done, run_at);

CREATE TABLE IF NOT EXISTS respondr_threads (
    tenant_id TEXT NOT NULL,
    phone TEXT NOT NULL,
    kind TEXT NOT NULL,
    data TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    PRIMARY KEY (tenant_id, phone)
);

CREATE TABLE IF NOT EXISTS respondr_brands (
    owner_id TEXT PRIMARY KEY,
    record TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS respondr_agencies (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    owner_email TEXT NOT NULL
);

-- shared_secret must match the Agent Hub deployment's shared_secret setting.
CREATE TABLE IF NOT EXISTS respondr_hub_links (
    tenant_id TEXT PRIMARY KEY,
    hub_base_url TEXT NOT NULL,
    deployment_key TEXT NOT NULL,
    shared_secret TEXT NOT NULL,
    mode TEXT NOT NULL,
    linked_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS respondr_leak_checks (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    phone TEXT NOT NULL,
    business_name TEXT,
    business_phone TEXT,
    step TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS respondr_leak_checks_open ON respondr_leak_checks(tenant_id, phone, step);

CREATE TABLE IF NOT EXISTS respondr_leads (
    tenant_id TEXT NOT NULL,
    phone TEXT NOT NULL,
    record TEXT NOT NULL,
    PRIMARY KEY (tenant_id, phone)
);
