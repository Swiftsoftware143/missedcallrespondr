-- (Postgres) Agency client portal (switch agency_portal). Times are UTC RFC 3339 text, as in the other files. New tables only.
CREATE TABLE IF NOT EXISTS respondr_portal_settings (
    agency_id TEXT PRIMARY KEY,
    data JSONB NOT NULL
);
CREATE TABLE IF NOT EXISTS respondr_portal_domains (
    host TEXT PRIMARY KEY,
    agency_id TEXT NOT NULL,
    data JSONB NOT NULL
);
CREATE INDEX IF NOT EXISTS respondr_portal_domains_agency ON respondr_portal_domains (agency_id);
CREATE TABLE IF NOT EXISTS respondr_portal_users (
    id TEXT PRIMARY KEY,
    agency_id TEXT NOT NULL,
    email TEXT NOT NULL,
    data JSONB NOT NULL,
    UNIQUE (agency_id, email)
);
-- Only SHA-256 hashes of sign-in links and sessions are stored.
CREATE TABLE IF NOT EXISTS respondr_portal_tokens (
    hash TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    data JSONB NOT NULL
);
CREATE INDEX IF NOT EXISTS respondr_portal_tokens_user ON respondr_portal_tokens (user_id, kind, created_at);

-- Agency settings: admin limit overrides, team members, activity log, per-client credit caps.
CREATE TABLE IF NOT EXISTS respondr_agency_overrides (
    agency_id TEXT PRIMARY KEY,
    data JSONB NOT NULL
);
CREATE TABLE IF NOT EXISTS respondr_agency_members (
    agency_id TEXT NOT NULL,
    email TEXT NOT NULL,
    data JSONB NOT NULL,
    PRIMARY KEY (agency_id, email)
);
CREATE TABLE IF NOT EXISTS respondr_agency_audit (
    id TEXT PRIMARY KEY,
    agency_id TEXT NOT NULL,
    at TEXT NOT NULL,
    data JSONB NOT NULL
);
CREATE INDEX IF NOT EXISTS respondr_agency_audit_agency ON respondr_agency_audit (agency_id, at);
CREATE TABLE IF NOT EXISTS respondr_client_caps (
    tenant_id TEXT PRIMARY KEY,
    agency_id TEXT NOT NULL,
    data JSONB NOT NULL
);

-- Agency accounts and their portal brand (semi white label: agency logo, colours and own domain on
-- the client portal only). Restored for the client portal after the 3:05 PM white_label removal.
CREATE TABLE IF NOT EXISTS respondr_brands (
    owner_id TEXT PRIMARY KEY,
    record TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS respondr_agencies (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    owner_email TEXT NOT NULL
);
ALTER TABLE respondr_tenants ADD COLUMN IF NOT EXISTS agency_id TEXT;
CREATE INDEX IF NOT EXISTS respondr_tenants_agency ON respondr_tenants(agency_id);
