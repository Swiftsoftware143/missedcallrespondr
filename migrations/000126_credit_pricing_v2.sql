-- 000126_credit_pricing_v2.sql — MissedCall Respondr credit pricing v2 (DRAFT / TEST-MODE ONLY).
--
-- Kanban t_26081670 · Duet entry 01MAWH2Y8JNDKW0JDGBYDET6C7 (notes 148-153) + David's answer
-- 2026-12-27 3:28 PM ET (bus, via Muse): the credit unit STAYS "1 credit = 1 text segment = $0.02"
-- and the approved $0.01-credit figures are re-expressed in text credits (x0.5, rounded up).
--
-- NOTHING HERE IS LIVE. Every row this migration writes is marked draft/test:
--   * admin_settings.credit_pricing  carries {"draft": true, ...} — the per-action credit costs,
--     the approved packs ($10/500, $25/1,300, $100/5,500), the overage rates and the caps.
--     The live settings the app reads today (admin_settings.sms_credit_packs, admin_settings.
--     sms_overage) are NOT TOUCHED.
--   * plan_addons rows are seeded is_draft = true. No tenant holds an add-on; tenant_addons is
--     created empty and only ever written by an operator on a test account.
--   * the enforcement switch is per-tenant: tenants.credit_policy_v2 defaults FALSE, so the
--     existing charge path and the existing balances behave exactly as they did before this
--     migration. Only a tenant flagged credit_policy_v2 = true (a test account) is metered by the
--     new engine (src/credit_pricing.rs).
--   * plans rows are NOT EDITED. was-1,500/4,500/15,000 already sit on Starter / Pro / Enterprise.
--
-- Idempotent: ADD COLUMN IF NOT EXISTS / CREATE TABLE IF NOT EXISTS / ON CONFLICT DO NOTHING.

-- ── 1. plans: draft marker + the overage switch (off by default, free tier never overages) ──────
ALTER TABLE plans ADD COLUMN IF NOT EXISTS is_draft boolean NOT NULL DEFAULT false;
ALTER TABLE plans ADD COLUMN IF NOT EXISTS overage_enabled boolean NOT NULL DEFAULT false;

COMMENT ON COLUMN plans.overage_enabled IS
    'Whether usage past the monthly credit grant may run on overage. OFF by default; the Free tier never overages regardless (enforced in src/credit_pricing.rs). Added 000126 (draft pricing).';

-- ── 2. tenants: test-rate flag, the v2 enforcement switch, and the daily ceiling ────────────────
ALTER TABLE tenants ADD COLUMN IF NOT EXISTS is_test_account boolean NOT NULL DEFAULT false;
ALTER TABLE tenants ADD COLUMN IF NOT EXISTS credit_policy_v2 boolean NOT NULL DEFAULT false;
ALTER TABLE tenants ADD COLUMN IF NOT EXISTS daily_credit_ceiling integer NOT NULL DEFAULT 1500;

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'tenants_daily_credit_ceiling_check') THEN
        ALTER TABLE tenants
            ADD CONSTRAINT tenants_daily_credit_ceiling_check CHECK (daily_credit_ceiling >= 0);
    END IF;
END $$;

COMMENT ON COLUMN tenants.credit_policy_v2 IS
    'TRUE on a TEST account only: the v2 per-action credit meter + caps (src/credit_pricing.rs) apply to this workspace. FALSE everywhere else, so live charging is unchanged until David says go. Added 000126.';
COMMENT ON COLUMN tenants.daily_credit_ceiling IS
    'Max credits this business may spend in one UTC day under the v2 meter. Default 1500, operator-adjustable per account. Added 000126.';
COMMENT ON COLUMN tenants.is_test_account IS
    'TRUE for a non-production account created for pricing tests. Never a customer. Added 000126.';

-- ── 3. add-ons: catalogue + per-workspace attachment ────────────────────────────────────────────
CREATE TABLE IF NOT EXISTS plan_addons (
    id                  uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    slug                text NOT NULL UNIQUE,
    name                text NOT NULL,
    description         text,
    price_monthly_cents integer NOT NULL DEFAULT 0,
    credits_monthly     integer NOT NULL DEFAULT 0,
    unlocks             text[] NOT NULL DEFAULT '{}',
    is_draft            boolean NOT NULL DEFAULT true,
    is_active           boolean NOT NULL DEFAULT false,
    sort_order          integer NOT NULL DEFAULT 0,
    created_at          timestamptz NOT NULL DEFAULT now(),
    updated_at          timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tenant_addons (
    id                 uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id          uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    addon_id           uuid NOT NULL REFERENCES plan_addons(id) ON DELETE CASCADE,
    status             text NOT NULL DEFAULT 'draft',
    is_test            boolean NOT NULL DEFAULT true,
    started_at         timestamptz NOT NULL DEFAULT now(),
    current_period_end timestamptz,
    created_at         timestamptz NOT NULL DEFAULT now(),
    updated_at         timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT tenant_addons_status_shape CHECK (status IN ('active', 'draft', 'test', 'cancelled')),
    UNIQUE (tenant_id, addon_id)
);

CREATE INDEX IF NOT EXISTS idx_tenant_addons_tenant ON tenant_addons (tenant_id);

ALTER TABLE tenant_addons ENABLE ROW LEVEL SECURITY;
ALTER TABLE tenant_addons FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS tenant_isolation ON tenant_addons;
CREATE POLICY tenant_isolation ON tenant_addons
    FOR ALL
    USING (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on')
    WITH CHECK (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on');

COMMENT ON TABLE plan_addons IS
    'Add-on catalogue (draft): Voice receptionist $97/mo 2,500 credits; Smart texting $37/mo 750 credits. Seeded is_draft = true, is_active = false by 000126.';
COMMENT ON TABLE tenant_addons IS
    'Which workspace holds which add-on. Empty until David says go; a test account may carry a row marked status = test.';

-- ── 4. the v2 usage events (one row per billed action) ─────────────────────────────────────────
CREATE TABLE IF NOT EXISTS credit_usage_events (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id    uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    action       text NOT NULL,
    units        integer NOT NULL DEFAULT 1,
    credits      integer NOT NULL DEFAULT 0,
    billable     boolean NOT NULL DEFAULT true,
    outcome      text NOT NULL DEFAULT 'charged',
    simulated    boolean NOT NULL DEFAULT false,
    day          date NOT NULL DEFAULT (now() AT TIME ZONE 'UTC')::date,
    reference    text,
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_credit_usage_events_tenant_day
    ON credit_usage_events (tenant_id, day);

ALTER TABLE credit_usage_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE credit_usage_events FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS tenant_isolation ON credit_usage_events;
CREATE POLICY tenant_isolation ON credit_usage_events
    FOR ALL
    USING (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on')
    WITH CHECK (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on');

COMMENT ON TABLE credit_usage_events IS
    'v2 credit meter: one row per metered action (text sent/received, MMS, call minute, AI minute, recording, transfer, callback attempt, voicemail drop, lead lookup). simulated = true for the test-account synthetic events (no real text or call). Added 000126.';
COMMENT ON COLUMN credit_usage_events.outcome IS
    'One of: charged, unlimited, byok_nonbillable, stopped_zero_credit, stopped_daily_ceiling, buffer_used, overage, free_no_overage, draft_not_applied.';

-- ── 5. the 80% / 100% credit alerts, one row per threshold per period ──────────────────────────
CREATE TABLE IF NOT EXISTS credit_alert_events (
    id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id      uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    period         text NOT NULL,
    threshold      integer NOT NULL,
    balance_after  integer,
    credits_used   integer,
    credits_grant  integer,
    created_at     timestamptz NOT NULL DEFAULT now(),
    UNIQUE (tenant_id, period, threshold)
);

ALTER TABLE credit_alert_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE credit_alert_events FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS tenant_isolation ON credit_alert_events;
CREATE POLICY tenant_isolation ON credit_alert_events
    FOR ALL
    USING (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on')
    WITH CHECK (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on');

COMMENT ON TABLE credit_alert_events IS
    'Owner credit alerts at 80% and 100% of the month''s credits. One row per workspace per period per threshold (the UNIQUE is the idempotency). Added 000126.';

-- ── 6. the ledger accepts the v2 meter''s debits ────────────────────────────────────────────────
ALTER TABLE credit_transactions DROP CONSTRAINT IF EXISTS credit_transactions_action_shape;
ALTER TABLE credit_transactions
    ADD CONSTRAINT credit_transactions_action_shape CHECK (action IN (
        'sms_credit_grant', 'sms_send', 'sms_refund', 'sms_credit_purchase', 'admin_adjust',
        'credit_usage', 'credit_usage_refund'
    ));

-- ── 7. the draft settings document (single operator-editable row) ──────────────────────────────
INSERT INTO admin_settings (key, value, description, updated_at)
VALUES (
    'credit_pricing',
    '{
      "draft": true,
      "unit": {"credit": "one text segment", "cents": 2},
      "costs": {
        "text_sent": 1,
        "text_received": 1,
        "mms_sent": 3,
        "call_minute": 1,
        "ai_receptionist_minute": 8,
        "recording_minute": 1,
        "transfer_to_owner": 10,
        "callback_attempt": 2,
        "voicemail_drop": 2,
        "lead_lookup": 1,
        "guardrails": 0
      },
      "byok_billable": false,
      "packs": [
        {"id": "pack_500", "label": "500 text credits", "credits": 500, "price_cents": 1000},
        {"id": "pack_1300", "label": "1,300 text credits", "credits": 1300, "price_cents": 2500},
        {"id": "pack_5500", "label": "5,500 text credits", "credits": 5500, "price_cents": 10000}
      ],
      "overage": {"text_credit_cents": 2, "call_minute_cents": 3, "enabled_by_default": false},
      "caps": {
        "alert_percentages": [80, 100],
        "zero_credit_stop": true,
        "textback_buffer_credits": 100,
        "daily_ceiling_default": 1500,
        "ai_call_max_minutes": 10
      },
      "always_included": ["kill_switch", "consent_records", "quiet_hours", "tendlc_intake", "tendlc_gate"],
      "ungated": ["hub_link", "leak_check"]
    }'::jsonb,
    'Credit pricing v2 (DRAFT, kanban t_26081670, Duet 01MAWH2Y8JNDKW0JDGBYDET6C7): per-action credit costs, approved packs, overage and caps. Nothing reads this row in production until a tenant is flagged credit_policy_v2.',
    now()
)
ON CONFLICT (key) DO NOTHING;

-- ── 8. the two add-ons (draft rows) ────────────────────────────────────────────────────────────
INSERT INTO plan_addons (slug, name, description, price_monthly_cents, credits_monthly, unlocks, is_draft, is_active, sort_order)
VALUES
    ('voice-receptionist', 'Voice receptionist',
     'Voice receptionist, call recording, outbound caller and voicemail drops.',
     9700, 2500,
     ARRAY['voice_receptionist', 'call_recording', 'outbound_caller', 'voicemail_drop'],
     true, false, 1),
    ('smart-texting', 'Smart texting',
     'Thread booking, lead finder, pause by text and the two-minute alarm.',
     3700, 750,
     ARRAY['thread_booking', 'lead_finder', 'pause_by_text', 'two_minute_alarm'],
     true, false, 2)
ON CONFLICT (slug) DO NOTHING;

-- ── 9. the boot gate: register the one new table that carries no tenant_id, and grant the app role ──
INSERT INTO tenant_isolation_exempt (table_name, reason) VALUES
    ('plan_addons', 'platform add-on catalogue, shared by all tenants (admin-surface only)')
ON CONFLICT DO NOTHING;

-- The app connects as `app_mcr` (not the owner), so the new tables need their own grants.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_mcr') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON
            plan_addons, tenant_addons, credit_usage_events, credit_alert_events
            TO app_mcr;
    END IF;
END $$;

