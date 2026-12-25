-- 000122_missedcall_pricing_ladder.sql — the approved MissedCall Respondr pricing setup
-- (David, 2026-12-25, Muse bus 9563; agency scope amended by Muse bus 9566/9567, kanban t_6238b191).
--
-- WHAT THIS MIGRATION ESTABLISHES (data only — no code path is gated on anything new here):
--
--   1. THE SWIFT SOFTWARE SELF-SERVE LADDER (public prices come from these rows, never a page):
--
--        Plan        Price      Text credits / mo   Numbers   Notes
--        Free        $0         50 ONCE (starter)   1         no monthly grant
--        Starter     $39        1,500               1         NEW tier
--        Pro         $99        4,500               3         the approved 4,500-text tier
--        Enterprise  $299       15,000              10        white label, multi-tenant
--
--      Overage (approved): $0.02 per extra text credit, $0.03 per extra call minute.
--      The legacy "$49 Pro Monthly" row BECOMES the $99 Pro tier (slug stays `pro-monthly`, so
--      every existing link and the ?plan= slug keep resolving). The retired $49 "Pro" row stays
--      inactive and hidden. The Managed tier ($149/mo) is a SwiftImpact Solutions SERVICE and is
--      deliberately NOT a row in `plans` (David's company-split ruling, 2026-12-25).
--
--      Free's `included_credits` drops from 50 to 0 so the 50 starter credits stay ONCE-ONLY
--      (`starter_credits` still seats them at signup) — Free never receives a monthly grant.
--
--   2. CREDIT PACKS + OVERAGE RATES — `admin_settings` data, operator-editable, never code:
--        sms_credit_packs  the paid top-up packs offered on Plan & Billing, priced at $0.02/credit
--        sms_overage       the published per-unit overage rates ($0.02/text, $0.03/call minute)
--      No 10DLC pass-through line is created here (David: "no 10DLC/spend").
--
--   3. THE AGENCY ROSTER (Muse bus 9566/9567/9571 — SwiftImpact's OWN clients):
--        tenants.is_agency    the ONE flag that opens the Agency tab inside an account
--        agency_clients       the agency account's client roster. NOT tenants. Tenant-scoped by
--                             RLS to the agency's own workspace, and NO platform-admin route
--                             reads or writes it — the admin console sees portfolio + regular
--                             customers only; SwiftImpact's clients are reachable ONLY by
--                             impersonating the SwiftImpact account.
--      Record fields per Muse bus 9571: business, website, contact, phone, email, access_email.
--      `access_email` is the address the client's own ANALYTICS-ONLY login is minted for (a
--      `client_analytics` users row: its own analytics dashboard and nothing else).
--
-- Idempotent: guarded INSERT / ON CONFLICT / ADD COLUMN IF NOT EXISTS / guarded constraint.

-- ── 1. the self-serve ladder ────────────────────────────────────────────────────────────────────

-- Starter — the new $39 tier (1,500 texts, 1 number, 300 call minutes).
INSERT INTO plans (name, slug, price, price_monthly, price_yearly, sort_order, is_active,
                   description, features)
SELECT 'Starter', 'starter', 39, 39.00, 390.00, 1, true,
       '1,500 text credits a month · 1 phone number · 300 call minutes',
       '{"included_credits": 1500, "max_phone_numbers": 1, "max_calls": 300}'::jsonb
 WHERE NOT EXISTS (SELECT 1 FROM plans WHERE slug = 'starter');

-- Pro — the approved 4,500-text tier at $99 (the existing `pro-monthly` row IS this tier).
-- `bonus_credits` goes: 4,500 is the whole monthly grant now (5,000 + 1,500 = 6,500 was the old).
UPDATE plans
   SET name = 'Pro',
       price = 99,
       price_monthly = 99.00,
       price_yearly = 990.00,
       sort_order = 2,
       is_active = true,
       description = '4,500 text credits a month · 3 phone numbers · 1,000 call minutes',
       features = (COALESCE(features, '{}'::jsonb) - 'bonus_credits')
                  || '{"included_credits": 4500, "max_phone_numbers": 3, "max_calls": 1000}'::jsonb,
       updated_at = NOW()
 WHERE slug = 'pro-monthly';

-- Free — 50 starter credits ONCE (no monthly grant), 1 number, 30 call minutes.
UPDATE plans
   SET sort_order = 0,
       features = COALESCE(features, '{}'::jsonb)
                  || '{"starter_credits": 50, "included_credits": 0, "max_phone_numbers": 1, "max_calls": 30}'::jsonb,
       updated_at = NOW()
 WHERE slug = 'free';

-- Enterprise — $299, 15,000 texts, 10 numbers, 4,000 call minutes.
-- Its `features` is a JSON ARRAY of capability flags (never merged with an object), so the
-- entitlements live in `feature_limits`, which is what `features::resolve_limit` reads FIRST.
UPDATE plans
   SET price = 299,
       price_monthly = 299.00,
       price_yearly = 2990.00,
       sort_order = 3,
       is_active = true,
       description = '15,000 text credits a month · 10 phone numbers · 4,000 call minutes · white label · priority support',
       updated_at = NOW()
 WHERE slug = 'enterprise';

-- Entitlements, in the table the gate reads first (`feature_limits`), for every active tier.
INSERT INTO feature_limits (plan_id, feature_key, limit_value)
SELECT p.id, v.feature_key, v.limit_value
  FROM plans p
  CROSS JOIN (VALUES
      ('free',        'included_credits',    0::bigint),
      ('free',        'max_phone_numbers',   1::bigint),
      ('free',        'max_calls',          30::bigint),
      ('starter',     'included_credits', 1500::bigint),
      ('starter',     'max_phone_numbers',   1::bigint),
      ('starter',     'max_calls',         300::bigint),
      ('pro-monthly', 'included_credits', 4500::bigint),
      ('pro-monthly', 'max_phone_numbers',   3::bigint),
      ('pro-monthly', 'max_calls',        1000::bigint),
      ('enterprise',  'included_credits', 15000::bigint),
      ('enterprise',  'max_phone_numbers',  10::bigint),
      ('enterprise',  'max_calls',        4000::bigint)
  ) AS v(plan_slug, feature_key, limit_value)
 WHERE p.slug = v.plan_slug
ON CONFLICT (plan_id, feature_key) DO UPDATE SET limit_value = EXCLUDED.limit_value;

-- ── 2. credit packs + overage rates (admin_settings DATA, operator-editable) ────────────────────

INSERT INTO admin_settings (key, value, description) VALUES (
    'sms_credit_packs',
    '{"per_text_cents": 2,
      "packs": [
        {"id": "pack_500",  "label": "500 text credits",  "credits": 500,  "price_cents": 1000},
        {"id": "pack_1500", "label": "1,500 text credits", "credits": 1500, "price_cents": 3000},
        {"id": "pack_4500", "label": "4,500 text credits", "credits": 4500, "price_cents": 9000}
      ]}'::jsonb,
    'Paid text-credit top-up packs offered on Plan & Billing, priced at the approved $0.02 per extra text credit. DATA, never code: edit here to change a pack. Seeded by migration 000122 (David 2026-12-25).'
)
ON CONFLICT (key) DO NOTHING;

INSERT INTO admin_settings (key, value, description) VALUES (
    'sms_overage',
    '{"text_credit_cents": 2, "call_minute_cents": 3}'::jsonb,
    'Approved overage rates: $0.02 per extra text credit, $0.03 per extra call minute (David 2026-12-25). Seeded by migration 000122.'
)
ON CONFLICT (key) DO NOTHING;

-- ── 3. the agency roster (SwiftImpact''s OWN clients — never tenants, never admin-visible) ──────

ALTER TABLE tenants ADD COLUMN IF NOT EXISTS is_agency boolean NOT NULL DEFAULT false;

COMMENT ON COLUMN tenants.is_agency IS
    'True for the ONE account that runs the Agency tab (SwiftImpact Solutions). The Agency tab lets that account keep its own client roster (agency_clients); it is never public and no platform-admin route lists those clients (Muse bus 9566/9567). Added 000122.';

UPDATE tenants SET is_agency = true WHERE slug = 'swiftimpact-solutions' AND is_agency = false;

CREATE TABLE IF NOT EXISTS agency_clients (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    -- The AGENCY's own workspace (the tenant running the Agency tab). RLS tenant column.
    tenant_id    uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    -- The record the agency fills per client (Muse bus 9571).
    business     text NOT NULL,
    website      text,
    contact_name text,
    phone        text,
    email        text,
    -- The address the CLIENT's own analytics-only login is created for (kept apart from `email`:
    -- the contact's mailbox and the login mailbox can differ).
    access_email text,
    status       text NOT NULL DEFAULT 'active',
    notes        text,
    -- Optional: the client's OWN MissedCall workspace, when the client has one. The analytics
    -- dashboard reads that workspace's numbers (and NEVER another workspace's). NULL = none yet.
    workspace_tenant_id uuid REFERENCES tenants(id) ON DELETE SET NULL,
    created_by   uuid,
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT agency_clients_status_shape CHECK (status IN ('active', 'paused', 'archived'))
);

-- One client record per access_email inside one agency (the client login is resolved by it).
CREATE UNIQUE INDEX IF NOT EXISTS agency_clients_access_email_uidx
    ON agency_clients (tenant_id, lower(access_email))
    WHERE access_email IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_agency_clients_tenant
    ON agency_clients (tenant_id, created_at DESC);

-- Covering index for the optional workspace link (audit rule D2: an FK needs a leading-column
-- index; on a tenant table `(tenant_id, fk_col)` counts).
CREATE INDEX IF NOT EXISTS idx_agency_clients_workspace
    ON agency_clients (tenant_id, workspace_tenant_id)
    WHERE workspace_tenant_id IS NOT NULL;

ALTER TABLE agency_clients ENABLE ROW LEVEL SECURITY;
ALTER TABLE agency_clients FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS tenant_isolation ON agency_clients;
CREATE POLICY tenant_isolation ON agency_clients
    FOR ALL
    USING (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on')
    WITH CHECK (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
                OR current_setting('app.service', true) = 'on');

COMMENT ON TABLE agency_clients IS
    'The agency account''s OWN client roster (migration 000122, Muse bus 9563/9566/9567). NOT tenants — a client here is not a workspace, not on the platform admin''s tenant list, and has NO /api/v1/admin/* read or write. Reachable only from the signed-in agency account (tenants.is_agency = true) at /api/v1/agency/clients, or by an operator IMPERSONATING that account. Tenant table under the standard tenant_isolation policy.';
COMMENT ON COLUMN agency_clients.tenant_id IS
    'The AGENCY workspace that owns this client row (tenants.is_agency = true). Never the client''s own id — a client here is not a tenant.';
COMMENT ON COLUMN agency_clients.status IS
    'active | paused | archived — the agency''s own bookkeeping label for the client.';
