-- Agency plan: Agency settings and the client portal (switch agency_portal). New tables only; nothing existing changes.
CREATE TABLE IF NOT EXISTS respondr_portal_settings (
    agency_id TEXT PRIMARY KEY,
    data TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS respondr_portal_domains (
    host TEXT PRIMARY KEY,
    agency_id TEXT NOT NULL,
    data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS respondr_portal_domains_agency ON respondr_portal_domains (agency_id);
CREATE TABLE IF NOT EXISTS respondr_portal_users (
    id TEXT PRIMARY KEY,
    agency_id TEXT NOT NULL,
    email TEXT NOT NULL,
    data TEXT NOT NULL,
    UNIQUE (agency_id, email)
);
-- Only SHA-256 hashes of sign-in links and sessions are stored.
CREATE TABLE IF NOT EXISTS respondr_portal_tokens (
    hash TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS respondr_portal_tokens_user ON respondr_portal_tokens (user_id, kind, created_at);

-- Agency settings: admin limit overrides, team members, activity log, per-client credit caps.
CREATE TABLE IF NOT EXISTS respondr_agency_overrides (
    agency_id TEXT PRIMARY KEY,
    data TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS respondr_agency_members (
    agency_id TEXT NOT NULL,
    email TEXT NOT NULL,
    data TEXT NOT NULL,
    PRIMARY KEY (agency_id, email)
);
CREATE TABLE IF NOT EXISTS respondr_agency_audit (
    id TEXT PRIMARY KEY,
    agency_id TEXT NOT NULL,
    at TEXT NOT NULL,
    data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS respondr_agency_audit_agency ON respondr_agency_audit (agency_id, at);
CREATE TABLE IF NOT EXISTS respondr_client_caps (
    tenant_id TEXT PRIMARY KEY,
    agency_id TEXT NOT NULL,
    data TEXT NOT NULL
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
ALTER TABLE respondr_tenants ADD COLUMN agency_id TEXT;
CREATE INDEX IF NOT EXISTS respondr_tenants_agency ON respondr_tenants(agency_id);
