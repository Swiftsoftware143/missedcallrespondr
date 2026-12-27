-- 000129_respondr_agency_portal.sql — the agency client portal tables of the voice + texting
-- crate (crates/respondr-voice-text, migrations/postgres/20261227000003_respondr_portal.sql;
-- kanban t_97c41931, Duet 01MAWQKC95TRAKST9AXDNRV0A7).
--
-- Same shape as 000124 / 000127: new tables only (plus one nullable column), every switch OFF
-- (`agency_portal` is off by default and only an agency on an Agency plan gets past the gate).
-- Records are stored as JSONB in `data` / `record` next to the columns used for lookups; times
-- are UTC RFC 3339 text, the same as 000124 so they sort as text.
--
-- The two agency-plumbing pieces the portal reads through the crate Store (semi white label:
-- agency logo, colours and own domain on the client portal pages only — the white_label feature
-- module stays deleted): respondr_agencies, respondr_brands and respondr_tenants.agency_id.
--
-- NOT YET APPLIED TO PRODUCTION. Test on a database copy first (backup + migration + smoke);
-- deploy waits for David's go.
--
-- Idempotent: CREATE TABLE IF NOT EXISTS / CREATE INDEX IF NOT EXISTS / ON CONFLICT DO NOTHING.

-- ── 1. the 8 portal tables ──────────────────────────────────────────────────────────────────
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

-- ── 2. agency accounts + portal brand (semi white label) ─────────────────────────────────────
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

-- ── 3. tenant isolation: respondr_client_caps carries tenant_id → forced + policied ───────────
DO $$
BEGIN
    EXECUTE 'ALTER TABLE respondr_client_caps ENABLE ROW LEVEL SECURITY';
    EXECUTE 'ALTER TABLE respondr_client_caps FORCE ROW LEVEL SECURITY';
    EXECUTE 'DROP POLICY IF EXISTS tenant_isolation ON respondr_client_caps';
    EXECUTE $f$
        CREATE POLICY tenant_isolation ON respondr_client_caps
            FOR ALL
            USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')
                   OR current_setting('app.service', true) = 'on')
            WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')
                        OR current_setting('app.service', true) = 'on')
    $f$;
END $$;

-- The other tables are keyed by agency_id, not tenant_id. The boot gate requires every table
-- without a tenant_id column to be registered with a reason.
INSERT INTO tenant_isolation_exempt (table_name, reason) VALUES
    ('respondr_portal_settings', 'agency portal settings, keyed by agency_id (agency workspace = tenants.id); reached only through the agency-portal routes / service pool'),
    ('respondr_portal_domains',  'agency portal custom domains, keyed by host + agency_id; reached only through the agency-portal routes / service pool'),
    ('respondr_portal_users',    'agency client-portal logins, keyed by agency_id; reached only through the agency-portal routes / service pool'),
    ('respondr_portal_tokens',   'hashed client-portal sign-in/session tokens, keyed by user_id; reached only through the agency-portal routes / service pool'),
    ('respondr_agency_overrides','super-admin limit overrides per agency_id; admin-surface only'),
    ('respondr_agency_members',  'agency team members (owner/manager/read-only) per agency_id; reached only through the agency-portal routes'),
    ('respondr_agency_audit',    'agency activity log per agency_id; reached only through the agency-portal routes'),
    ('respondr_brands',          'agency portal brand (logo, colours, own domain) per agency id — semi white label, portal surface only'),
    ('respondr_agencies',        'agency accounts for the client portal (id, name, owner email)')
ON CONFLICT DO NOTHING;

-- The app connects as `app_mcr` (not the owner), so it needs its own grants.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_mcr') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON
            respondr_portal_settings, respondr_portal_domains, respondr_portal_users,
            respondr_portal_tokens, respondr_agency_overrides, respondr_agency_members,
            respondr_agency_audit, respondr_client_caps, respondr_brands, respondr_agencies
        TO app_mcr;
    END IF;
END $$;
