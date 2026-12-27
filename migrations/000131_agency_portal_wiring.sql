-- 000131_agency_portal_wiring.sql — the host wiring of the Agency client portal
-- (kanban t_f35a94f4, Duet 01MAWPQ4P1JKJ61N5W3M5JR0VY note 175).
--
-- The portal itself (branded login page, analytics-only client dashboard, PDF/CSV reports, invite +
-- sign-in + monthly-report emails, team roles, per-client credit caps, activity log) is the tested
-- crate code in crates/respondr-voice-text/src/portal over the 000129 tables. This migration adds
-- the two host-side records that wiring writes through:
--
--   portal_mail_outbox   — TEST-MODE capture of every branded client email (invite, sign-in link,
--                          monthly report). NO provider is called and no mail leaves this box:
--                          a row here IS the delivered proof until David switches a real mailer on.
--   agency_addon_charges — the $10/mo extra-domain add-on recorded as a DRAFT invoice line in the
--                          app's own billing layer. No processor object and no card charge (David,
--                          note 181: processor is EPI, accounts not created, draft only).
--
-- Idempotent: CREATE TABLE IF NOT EXISTS / CREATE INDEX IF NOT EXISTS / ON CONFLICT DO NOTHING.
-- NOT YET APPLIED TO PRODUCTION. Test on a database copy first; deploy waits for David's go.

-- ── 1. the test-mode mail capture (keyed by agency id, not tenant_id) ────────────────────────
CREATE TABLE IF NOT EXISTS portal_mail_outbox (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    agency_id   text NOT NULL DEFAULT '',
    to_email    text NOT NULL,
    from_name   text NOT NULL DEFAULT '',
    reply_to    text,
    subject     text NOT NULL,
    body        text NOT NULL,
    -- "name|mime|bytes" per attachment (text on purpose: the arch gate treats every free-form
    -- jsonb payload as an un-reviewed blob, and an attachment list is not a payload we query).
    attachments text NOT NULL DEFAULT '',
    kind        text NOT NULL DEFAULT 'client_email',
    status      text NOT NULL DEFAULT 'captured'
                CHECK (status IN ('captured', 'sent', 'failed', 'void')),
    test_mode   boolean NOT NULL DEFAULT true,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_portal_mail_outbox_created
    ON portal_mail_outbox (created_at DESC);

-- ── 2. the extra-domain add-on as a draft invoice line ───────────────────────────────────────
CREATE TABLE IF NOT EXISTS agency_addon_charges (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id   uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    addon_slug  text NOT NULL DEFAULT 'agency-extra-domain',
    quantity    integer NOT NULL DEFAULT 1,
    price_cents integer NOT NULL DEFAULT 1000,
    -- YYYY-MM (UTC), the month the add-on is billed for.
    period      text NOT NULL,
    status      text NOT NULL DEFAULT 'draft'
                CHECK (status IN ('draft', 'invoiced', 'void')),
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (tenant_id, addon_slug, period)
);
CREATE INDEX IF NOT EXISTS idx_agency_addon_charges_tenant
    ON agency_addon_charges (tenant_id, period);

-- ── 3. tenant isolation: agency_addon_charges carries tenant_id → forced + policied ──────────
DO $$
BEGIN
    EXECUTE 'ALTER TABLE agency_addon_charges ENABLE ROW LEVEL SECURITY';
    EXECUTE 'ALTER TABLE agency_addon_charges FORCE ROW LEVEL SECURITY';
    EXECUTE 'DROP POLICY IF EXISTS tenant_isolation ON agency_addon_charges';
    EXECUTE $f$
        CREATE POLICY tenant_isolation ON agency_addon_charges
            FOR ALL
            USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid
                   OR current_setting('app.service', true) = 'on')
            WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid
                        OR current_setting('app.service', true) = 'on')
    $f$;
END $$;

-- The outbox is keyed by agency_id (an agency workspace id as text), reached only through the
-- portal mailer. The boot gate requires every table without tenant_id to be registered.
INSERT INTO tenant_isolation_exempt (table_name, reason) VALUES
    ('portal_mail_outbox', 'test-mode capture of agency client emails (invite, sign-in link, monthly report), keyed by agency id; written only through the portal mailer, reached only through the agency portal routes')
ON CONFLICT DO NOTHING;

-- The app connects as `app_mcr` (not the owner), so it needs its own grants.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_mcr') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON portal_mail_outbox, agency_addon_charges TO app_mcr;
    END IF;
END $$;
