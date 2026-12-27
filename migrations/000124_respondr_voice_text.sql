-- 000124_respondr_voice_text.sql — the 16 parked VOICE + TEXTING capabilities as drop-in modules
-- (David 2026-12-27, kanban t_79a51143; crate crates/respondr-voice-text).
--
-- WHAT THIS MIGRATION ESTABLISHES
--
--   1. The 16 `respondr_*` tables the crate `respondr-voice-text` stores through (`PgStore`,
--      crates/respondr-voice-text/src/store/postgres.rs). New tables only — no existing table is
--      altered, dropped or re-shaped. Every switch is OFF by default: a tenant gets a capability
--      only when (a) the app-wide env switch is on AND (b) a `respondr_tenant_features` row says so.
--
--   2. Tenant isolation on every `respondr_*` table that carries `tenant_id` (13 tables): ENABLE +
--      FORCE ROW LEVEL SECURITY with the standard `tenant_isolation` policy. The tenant id here is
--      TEXT (the crate's own key type, the text form of `tenants.id`), so the policy compares the
--      text GUC directly. The crate's store runs on the SERVICE pool (`app.service = on`), which
--      the policy admits; a request-scoped connection (`app.tenant_id` set) sees only its own rows.
--      The three tables with no `tenant_id` (respondr_tenants, respondr_brands, respondr_agencies)
--      are registered in `tenant_isolation_exempt` with their reason.
--
--   3. ONE LEAD BANK provenance (David 2026-12-27, binding): `leads` gains the provenance pair a
--      module stamps at lead creation — which campaign the lead came from and the way it arrived:
--        leads.campaign_id        uuid NULL  (campaigns.id; NULL = no campaign attached)
--        leads.campaign_name      text NULL  (snapshot of campaigns.name at capture time)
--        leads.arrival_channel    text NULL  (voice_receptionist | missed_call_textback |
--                                             outbound_caller | voicemail_drop | sms_reply | ...)
--        leads.arrival_detail     text NULL  (free-form detail, e.g. the module that captured it)
--      Unknown stays NULL — never guessed. The table holds 0 rows today (measured 2026-12-27), so
--      there is nothing knowable to backfill; the backfill block below is a no-op on an empty
--      table and only fills `arrival_channel` where a call log row PROVES the channel.
--
-- Idempotent: CREATE TABLE IF NOT EXISTS, ADD COLUMN IF NOT EXISTS, CREATE INDEX IF NOT EXISTS,
-- ON CONFLICT DO NOTHING.

-- ── 1. the 16 respondr_* tables ───────────────────────────────────────────────────────────────
-- Columns are exactly what crates/respondr-voice-text/src/store/postgres.rs binds. Times are TEXT
-- holding UTC RFC 3339 with microseconds and a Z, so they sort as text (the crate's own format).
-- Every tenant-bearing table also carries `created_at timestamptz` (the ARCHITECTURE audit floor).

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

CREATE TABLE IF NOT EXISTS respondr_tenant_features (
    tenant_id TEXT NOT NULL,
    feature TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (tenant_id, feature)
);

CREATE TABLE IF NOT EXISTS respondr_consents (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    phone TEXT NOT NULL,
    channel TEXT NOT NULL CHECK (channel IN ('sms', 'voice')),
    status TEXT NOT NULL CHECK (status IN ('granted', 'revoked')),
    source TEXT NOT NULL,
    evidence TEXT NOT NULL,
    captured_at TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS respondr_consents_lookup ON respondr_consents(tenant_id, phone, channel, captured_at);

CREATE TABLE IF NOT EXISTS respondr_suppressions (
    tenant_id TEXT NOT NULL,
    phone TEXT NOT NULL,
    channel TEXT NOT NULL,
    reason TEXT NOT NULL,
    at TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (tenant_id, phone, channel)
);

CREATE TABLE IF NOT EXISTS respondr_outbound (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id TEXT NOT NULL,
    phone TEXT NOT NULL,
    channel TEXT NOT NULL,
    kind TEXT NOT NULL,
    at TEXT NOT NULL,
    body TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS respondr_outbound_limit ON respondr_outbound(tenant_id, phone, channel, kind, at);

CREATE TABLE IF NOT EXISTS respondr_tendlc (
    tenant_id TEXT PRIMARY KEY,
    intake TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('draft', 'submitted', 'approved', 'rejected')),
    campaign_id TEXT,
    updated_at TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS respondr_kill_switch (
    tenant_id TEXT PRIMARY KEY,
    enabled INTEGER NOT NULL,
    reason TEXT NOT NULL,
    set_by TEXT NOT NULL,
    at TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS respondr_missed_calls (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    caller TEXT NOT NULL,
    at TEXT NOT NULL,
    texted_at TEXT,
    alarmed_at TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS respondr_missed_calls_due ON respondr_missed_calls(tenant_id, texted_at, alarmed_at, at);
CREATE INDEX IF NOT EXISTS respondr_missed_calls_caller ON respondr_missed_calls(tenant_id, caller);

CREATE TABLE IF NOT EXISTS respondr_calls (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    call_control_id TEXT NOT NULL UNIQUE,
    purpose TEXT NOT NULL,
    caller TEXT NOT NULL,
    started_at TEXT NOT NULL,
    record TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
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
    done INTEGER NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS respondr_jobs_due ON respondr_jobs(tenant_id, done, run_at);

CREATE TABLE IF NOT EXISTS respondr_threads (
    tenant_id TEXT NOT NULL,
    phone TEXT NOT NULL,
    kind TEXT NOT NULL,
    data TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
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

CREATE TABLE IF NOT EXISTS respondr_hub_links (
    tenant_id TEXT PRIMARY KEY,
    hub_base_url TEXT NOT NULL,
    deployment_key TEXT NOT NULL,
    -- Per-tenant HMAC shared secret for the Agent Hub link; recorded as an audit finding (G1) in
    -- scripts/arch/audit-baseline.tsv until the host seals it with key_version (follow-up card).
    shared_secret TEXT NOT NULL,
    key_version TEXT NOT NULL DEFAULT 'v1',
    mode TEXT NOT NULL,
    linked_at TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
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
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (tenant_id, phone)
);

-- Table docs (the operator reading the catalog should know what each one is for).
COMMENT ON TABLE respondr_tenants IS
    'Crate view of a MissedCall Respondr client account (migration 000124, crates/respondr-voice-text). id = text form of tenants.id. No tenant_id column: this IS the tenant.';
COMMENT ON TABLE respondr_tenant_features IS
    'Per-client capability switches for the 16 voice/texting modules. No row = off. Migration 000124.';
COMMENT ON TABLE respondr_consents IS
    'Append-only consent record (granted/revoked per phone + channel) for the voice/texting modules. Kept at least 4 years. Migration 000124.';
COMMENT ON TABLE respondr_suppressions IS
    'STOP / opt-out suppressions per client account and channel. Migration 000124.';
COMMENT ON TABLE respondr_outbound IS
    'Outbound send/call ledger used by the gate for quiet hours, frequency limits and per-hour caps. Migration 000124.';
COMMENT ON TABLE respondr_tendlc IS
    '10DLC / brand registration intake and status per client account. intake holds the business tax id: restrict who can read this table. Migration 000124.';
COMMENT ON TABLE respondr_kill_switch IS
    'Per-account emergency stop: when on, the gate blocks every non-staff send and call. Migration 000124.';
COMMENT ON TABLE respondr_missed_calls IS
    'Missed calls awaiting their text-back / owner alert, keyed by caller. Migration 000124.';
COMMENT ON TABLE respondr_calls IS
    'Call records the voice modules (receptionist, outbound caller, recording) attach to a Telnyx call_control_id. Migration 000124.';
COMMENT ON TABLE respondr_jobs IS
    'Deferred jobs (callbacks, voicemail drops, reminders) drained by the crate worker. Migration 000124.';
COMMENT ON TABLE respondr_threads IS
    'Live SMS conversation state per tenant + phone for the thread-driven modules (lead finder, booking, pause by text). Migration 000124.';
COMMENT ON TABLE respondr_brands IS
    'White-label brand settings per owner (respondr white_label module). Migration 000124.';
COMMENT ON TABLE respondr_agencies IS
    'Agency roster for the white-label module (an agency owns several respondr client accounts). Migration 000124.';
COMMENT ON TABLE respondr_hub_links IS
    'Per-tenant link to an Agent Hub deployment (base url, deployment key, shared secret, mode). Migration 000124.';
COMMENT ON TABLE respondr_leak_checks IS
    'Lead-leak check state per tenant + phone (incomplete capture flows that must be chased). Migration 000124.';
COMMENT ON TABLE respondr_leads IS
    'Crate captured-lead record (JSON) per tenant + phone, keyed to the ONE Lead Bank: every lead the voice/texting modules capture is ALSO written to the app leads table with its campaign + arrival channel provenance. Migration 000124.';
COMMENT ON COLUMN respondr_leak_checks.created_at IS
    'Crate TEXT timestamp (UTC RFC 3339) — also the audit-floor created_at column for this tenant table.';

-- ── 2. tenant isolation: 13 tenant_id tables forced + policied (TEXT tenant id) ──────────────
DO $$
DECLARE
    t text;
    tt text[] := ARRAY[
        'respondr_tenant_features', 'respondr_consents', 'respondr_suppressions', 'respondr_outbound',
        'respondr_tendlc', 'respondr_kill_switch', 'respondr_missed_calls', 'respondr_calls',
        'respondr_jobs', 'respondr_threads', 'respondr_hub_links', 'respondr_leak_checks',
        'respondr_leads'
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

-- The three tables with no tenant_id: the tenant root, the brand row keyed by owner, the agency
-- roster. Registered with their reason (the boot gate refuses an unregistered table).
INSERT INTO tenant_isolation_exempt (table_name, reason) VALUES
    ('respondr_tenants',  'respondr client-account view; its id IS the tenant (text form of tenants.id)'),
    ('respondr_brands',   'white-label brand settings keyed by owner_id, not by tenant'),
    ('respondr_agencies', 'agency roster for the white-label module (an agency owns several accounts)')
ON CONFLICT DO NOTHING;

-- The app connects as `app_mcr` (not the owner), so it needs its own grants.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_mcr') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON
            respondr_tenants, respondr_tenant_features, respondr_consents, respondr_suppressions,
            respondr_outbound, respondr_tendlc, respondr_kill_switch, respondr_missed_calls,
            respondr_calls, respondr_jobs, respondr_threads, respondr_brands, respondr_agencies,
            respondr_hub_links, respondr_leak_checks, respondr_leads
        TO app_mcr;
    END IF;
END $$;

-- ── 3. ONE LEAD BANK provenance: campaign + arrival channel on every lead ────────────────────
ALTER TABLE leads ADD COLUMN IF NOT EXISTS campaign_id uuid;
ALTER TABLE leads ADD COLUMN IF NOT EXISTS campaign_name text;
ALTER TABLE leads ADD COLUMN IF NOT EXISTS arrival_channel text;
ALTER TABLE leads ADD COLUMN IF NOT EXISTS arrival_detail text;

COMMENT ON COLUMN leads.campaign_id IS
    'The campaign (campaigns.id) this lead came from, stamped by the capturing module AT CREATION (migration 000124, kanban t_79a51143). NULL = no campaign attached — never guessed.';
COMMENT ON COLUMN leads.campaign_name IS
    'Snapshot of campaigns.name at the moment the lead was captured, so a later rename never rewrites history. NULL when campaign_id is NULL.';
COMMENT ON COLUMN leads.arrival_channel IS
    'The WAY the lead arrived, stamped at creation: voice_receptionist | missed_call_textback | outbound_caller | voicemail_drop | sms_reply | ... NULL = unknown.';
COMMENT ON COLUMN leads.arrival_detail IS
    'Free-form capture detail (e.g. the module or flow that produced the lead). NULL = none recorded.';

CREATE INDEX IF NOT EXISTS leads_provenance ON leads(tenant_id, campaign_id, arrival_channel);

-- Backfill: only what existing rows PROVE. The leads, call_logs and inbound_calls tables all held
-- 0 rows at 2026-12-27 15:00 EST, so this is a no-op today; it fills arrival_channel only where an
-- inbound call log row PROVES the call was missed, and never invents a campaign.
UPDATE leads l
   SET arrival_channel = 'missed_call_textback'
  FROM inbound_calls ic
 WHERE l.arrival_channel IS NULL
   AND l.call_id = ic.id
   AND lower(coalesce(ic.disposition, '')) IN ('missed', 'no-answer', 'no_answer', 'no answer', 'busy');
