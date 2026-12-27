-- 000128_agency_plans_draft.sql — Agency plans 1 / 2 / 3 (DRAFT / TEST-MODE ONLY).
--
-- Kanban t_c311b10d · Duet entry 01MAWPQ4P1JKJ61N5W3M5JR0VY (notes 174, 175, 176, 179, 181).
-- David approved the three Agency plans on Dec 27, 2026 4:32 PM ET ("Send them now").
--
-- NOTHING HERE IS LIVE, NOTHING IS PURCHASABLE, NO PROCESSOR OBJECT EXISTS:
--   * plans rows are seeded is_draft = true, is_active = false, payment_provider = 'none',
--     purchase_url NULL. (David 4:20 PM EST + note 181: no Stripe/EPI account, key, product,
--     price, payment link or provider row is created — the processor is named EPI and it is
--     not connected.)
--   * plan_addons rows stay is_draft = true, is_active = false.
--   * agency_settings / admin_overrides are empty; only a test account gets rows.
--   * agency_clients gains per-client credit-cap columns, all NULL by default.
--   * admin_audit_log is the who/when/why record for every override change.
--
-- Idempotent: ADD COLUMN IF NOT EXISTS / CREATE TABLE IF NOT EXISTS / ON CONFLICT DO NOTHING.

-- ── 1. plans: the agency shape (client cap + domain count + marker) ────────────────────────────
ALTER TABLE plans ADD COLUMN IF NOT EXISTS is_agency_plan boolean NOT NULL DEFAULT false;
ALTER TABLE plans ADD COLUMN IF NOT EXISTS max_client_accounts integer;
ALTER TABLE plans ADD COLUMN IF NOT EXISTS max_domains integer;

COMMENT ON COLUMN plans.is_agency_plan IS
    'TRUE for the Agency plan family (agency-1/2/3). No plan is unlimited: max_client_accounts is always set. Added 000128 (draft).';
COMMENT ON COLUMN plans.max_client_accounts IS
    'Hard cap on client accounts an Agency plan may hold (25 / 50 / 100). An admin override may lift it for one workspace. Added 000128 (draft).';
COMMENT ON COLUMN plans.max_domains IS
    'Own domains or subdomains an Agency plan includes (1 / 3 / 10). Extra domains are the agency-extra-domain add-on ($10/mo). Added 000128 (draft).';

-- The three Agency plans — DRAFT rows only (no purchase_url, no processor).
INSERT INTO plans (
    name, slug, description, price, price_monthly, price_yearly,
    features, is_active, is_draft, overage_enabled, payment_provider, purchase_url,
    sort_order, is_agency_plan, max_client_accounts, max_domains
)
VALUES
    ('Agency 1', 'agency-1',
     'Agency plan for up to 25 client accounts. Draft — not yet for sale.',
     297, 297.00, 0,
     '{"agency": true, "included_credits": 1250, "max_client_accounts": 25, "max_domains": 1,
       "client_line_fee_credits": 750, "client_setup_credits": 1100,
       "client_daily_credit_ceiling": 750, "extra_domain_price_cents": 1000,
       "agency_addon_discount_percent": 20, "alert_percentages": [80, 100], "overage": false}'::jsonb,
     false, true, false, 'none', NULL,
     100, true, 25, 1),
    ('Agency 2', 'agency-2',
     'Agency plan for up to 50 client accounts. Draft — not yet for sale.',
     497, 497.00, 0,
     '{"agency": true, "included_credits": 2500, "max_client_accounts": 50, "max_domains": 3,
       "client_line_fee_credits": 750, "client_setup_credits": 1100,
       "client_daily_credit_ceiling": 750, "extra_domain_price_cents": 1000,
       "agency_addon_discount_percent": 20, "alert_percentages": [80, 100], "overage": false}'::jsonb,
     false, true, false, 'none', NULL,
     110, true, 50, 3),
    ('Agency 3', 'agency-3',
     'Agency plan for up to 100 client accounts. Draft — not yet for sale.',
     897, 897.00, 0,
     '{"agency": true, "included_credits": 5000, "max_client_accounts": 100, "max_domains": 10,
       "client_line_fee_credits": 750, "client_setup_credits": 1100,
       "client_daily_credit_ceiling": 750, "extra_domain_price_cents": 1000,
       "agency_addon_discount_percent": 20, "alert_percentages": [80, 100], "overage": false}'::jsonb,
     false, true, false, 'none', NULL,
     120, true, 100, 10)
ON CONFLICT (slug) DO NOTHING;

-- ── 2. add-ons: the 20% agency-client discount and the agency-only extra domain ────────────────
ALTER TABLE plan_addons ADD COLUMN IF NOT EXISTS agency_price_cents integer;
ALTER TABLE plan_addons ADD COLUMN IF NOT EXISTS agency_only boolean NOT NULL DEFAULT false;

COMMENT ON COLUMN plan_addons.agency_price_cents IS
    'Monthly price for an AGENCY client: 20% off the list price (voice receptionist 7760, smart texting 2960). Added 000128 (draft).';
COMMENT ON COLUMN plan_addons.agency_only IS
    'TRUE for add-ons only an Agency plan may hold (own domain / subdomain). Added 000128 (draft).';

UPDATE plan_addons SET agency_price_cents = 7760, updated_at = now()
 WHERE slug = 'voice-receptionist' AND agency_price_cents IS DISTINCT FROM 7760;
UPDATE plan_addons SET agency_price_cents = 2960, updated_at = now()
 WHERE slug = 'smart-texting' AND agency_price_cents IS DISTINCT FROM 2960;

INSERT INTO plan_addons (
    slug, name, description, price_monthly_cents, credits_monthly, unlocks,
    is_draft, is_active, sort_order, agency_only, agency_price_cents
)
VALUES (
    'agency-extra-domain', 'Extra domain',
    'One more own domain or subdomain for an Agency plan. Agency plans only — no other plan or add-on offers it.',
    1000, 0, ARRAY['own_domain'], true, false, 10, true, NULL
)
ON CONFLICT (slug) DO NOTHING;

-- ── 3. agency_clients: per-client monthly credit cap + fee bookkeeping ─────────────────────────
ALTER TABLE agency_clients ADD COLUMN IF NOT EXISTS monthly_credit_cap integer;
ALTER TABLE agency_clients ADD COLUMN IF NOT EXISTS daily_credit_ceiling integer;
ALTER TABLE agency_clients ADD COLUMN IF NOT EXISTS setup_credits_charged_at timestamptz;
ALTER TABLE agency_clients ADD COLUMN IF NOT EXISTS line_fee_period text;

COMMENT ON COLUMN agency_clients.monthly_credit_cap IS
    'The agency''s own monthly credit cap for this client. NULL = no per-client cap set. Added 000128 (draft).';
COMMENT ON COLUMN agency_clients.daily_credit_ceiling IS
    'Daily credit ceiling for this client business; defaults to 750 (plan feature client_daily_credit_ceiling). Added 000128 (draft).';
COMMENT ON COLUMN agency_clients.setup_credits_charged_at IS
    'When the one-time 1,100-credit client setup fee was charged to the agency balance. NULL = not yet charged. Added 000128 (draft).';
COMMENT ON COLUMN agency_clients.line_fee_period IS
    'The last YYYY-MM period the 750-credit monthly line fee was charged for this active client. Added 000128 (draft).';

-- The per-client attribution for the v2 credit meter (agency balance pays for its clients).
ALTER TABLE credit_usage_events ADD COLUMN IF NOT EXISTS agency_client_id uuid;
CREATE INDEX IF NOT EXISTS idx_credit_usage_events_agency_client
    ON credit_usage_events (agency_client_id, day) WHERE agency_client_id IS NOT NULL;

-- ── 4. agency_settings: the Agency settings tab (logo, colours, own domain, report choices) ────
CREATE TABLE IF NOT EXISTS agency_settings (
    tenant_id             uuid PRIMARY KEY REFERENCES tenants(id) ON DELETE CASCADE,
    logo_url              text,
    primary_color         text,
    accent_color          text,
    custom_domain         text,
    custom_domain_status  text NOT NULL DEFAULT 'draft',
    support_email         text,
    report_fields         jsonb NOT NULL DEFAULT
        '["missed_calls","replies","bookings","message_answers"]'::jsonb,
    report_schedule       text NOT NULL DEFAULT 'monthly',
    created_at            timestamptz NOT NULL DEFAULT now(),
    updated_at            timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT agency_settings_domain_status_shape
        CHECK (custom_domain_status IN ('draft', 'pending', 'verified', 'disabled')),
    CONSTRAINT agency_settings_report_schedule_shape
        CHECK (report_schedule IN ('monthly', 'off'))
);

COMMENT ON TABLE agency_settings IS
    'Per-agency portal settings: logo, colours, own domain/subdomain, support email, which numbers clients see in reports. Semi white label only — Respondr branding stays on Respondr''s own pages. Added 000128 (draft).';

-- ── 5. admin_overrides: the super-admin (David only) lift of a plan limit ──────────────────────
CREATE TABLE IF NOT EXISTS admin_overrides (
    id                   uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id            uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    client_cap           integer,
    max_domains          integer,
    monthly_credit_cap   integer,
    daily_credit_ceiling integer,
    plan_features        jsonb,
    reason               text NOT NULL,
    is_active            boolean NOT NULL DEFAULT true,
    set_by               uuid,
    set_by_email         text,
    set_by_role          text,
    created_at           timestamptz NOT NULL DEFAULT now(),
    updated_at           timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_admin_overrides_tenant ON admin_overrides (tenant_id, is_active);

COMMENT ON TABLE admin_overrides IS
    'Super-admin (David) override of a workspace''s plan limits: client cap, domain count, credit caps, plan features. Every change is also written to admin_audit_log with who/when/why. Added 000128 (draft).';

-- ── 6. admin_audit_log: who changed what, when, and why ────────────────────────────────────────
CREATE TABLE IF NOT EXISTS admin_audit_log (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id    uuid,
    actor_id     uuid,
    actor_email  text,
    actor_role   text,
    action       text NOT NULL,
    target_type  text NOT NULL,
    target_id    text,
    before       jsonb,
    after        jsonb,
    reason       text,
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_admin_audit_log_tenant ON admin_audit_log (tenant_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_admin_audit_log_action ON admin_audit_log (action, created_at DESC);

COMMENT ON TABLE admin_audit_log IS
    'Platform audit trail for super-admin actions (overrides, limit lifts): actor, tenant, action, before/after and the reason. Added 000128 (draft).';

-- The boot gate requires a documented reason for a NULLABLE tenant_id (a platform-wide audit row
-- has no workspace); the override rows always carry their tenant id.
COMMENT ON COLUMN admin_audit_log.tenant_id IS
    'The workspace the audited change belongs to. NULL only for a platform-wide row that names no workspace; every override change carries its tenant id. Added 000128.';

-- ── 7. RLS + grants (the app connects as app_mcr, not the owner) ───────────────────────────────
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_mcr') THEN
        RAISE NOTICE 'app_mcr role absent — RLS policies still created, grants skipped';
    END IF;
END $$;

ALTER TABLE agency_settings ENABLE ROW LEVEL SECURITY;
ALTER TABLE agency_settings FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_isolation ON agency_settings;
CREATE POLICY tenant_isolation ON agency_settings
    FOR ALL
    USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on')
    WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on');

ALTER TABLE admin_overrides ENABLE ROW LEVEL SECURITY;
ALTER TABLE admin_overrides FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_isolation ON admin_overrides;
CREATE POLICY tenant_isolation ON admin_overrides
    FOR ALL
    USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on')
    WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on');

ALTER TABLE admin_audit_log ENABLE ROW LEVEL SECURITY;
ALTER TABLE admin_audit_log FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_isolation ON admin_audit_log;
CREATE POLICY tenant_isolation ON admin_audit_log
    FOR ALL
    USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on')
    WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on');

DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_mcr') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON
            agency_settings, admin_overrides, admin_audit_log
        TO app_mcr;
    END IF;
END $$;
