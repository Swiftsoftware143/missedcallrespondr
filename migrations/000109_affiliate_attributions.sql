-- 000109_affiliate_attributions.sql — affiliate attribution lives on the (PERSON, PRODUCT) pair,
-- write-once (kanban t_d776d77d; David, 2026-12-14: ONE PERSON, ONE RECORD, ONE AFFILIATE PER
-- SOFTWARE; same rule as CoreSwift-CRM migration 300 / IncentiveSwift / FunnelSwift 185).
--
-- WHY. Until now MissedCall Respondr recorded "who referred this account" in ONE column on the
-- account row (`tenants.referred_by_affiliate_id`, migration 000100). Three things that column
-- cannot say:
--
--   * A person who arrives through a DIFFERENT affiliate for a DIFFERENT software. The account is
--     one; the attribution is per (person, product). With one column the second product's affiliate
--     was REFUSED as `target_app ... is not this app` — the first affiliate kept a credit for
--     software they never referred (an affiliate for app A taking credit for app B), and the
--     second was dropped.
--   * The person is a shared record: one email = one person, whether or not they hold an account
--     here. Attribution is a fact about the person and the software; it does not need a customer
--     record to exist in this app.
--   * The money path must read ONLY this product's affiliate. A pair row makes that structural.
--
-- THE RULE THIS TABLE ENFORCES (by construction, not by a pre-check):
--   * ONE row per (person_email, product) — the unique index below. First touch wins: every writer
--     does INSERT … ON CONFLICT (person_email, product) DO NOTHING and NO code path updates
--     affiliate_id, so a later affiliate can never overwrite the first on the same product.
--   * ONE person, one record: `person_email` is the normalized (trimmed, lowercased) address — the
--     same identity `users.email` already declares unique on lower(email) (`users_email_lower_key`).
--   * PER SOFTWARE: `product` is the fleet's software slug (`affiliate_products.source_app` in the
--     flagship, e.g. `missedcallrespondr`, `adaswift`, `coreswift`). An attribution for one
--     product says nothing about any other.
--   * The money path reads ONLY its own product's row: the checkout field and the upgrade event
--     carry the affiliate of `(owner email, 'missedcallrespondr')` and nothing else.
--
-- BACKFILL: every account attributed under the old column gets its equivalent pair row, so no
-- existing credit is lost and the column stays a derived mirror for the `missedcallrespondr`
-- product. Measured live before this file: tenants=9, users=9, affiliates=0, referred_tenants=0 —
-- so the unique indexes below are creatable with no collision and the backfill inserts 0 rows.
--
-- IDEMPOTENT: CREATE … IF NOT EXISTS, ON CONFLICT DO NOTHING, guarded policy rebuilds.

CREATE TABLE IF NOT EXISTS affiliate_attributions (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    -- The person. Normalized lowercase; one email = one person.
    person_email text NOT NULL,
    -- The software (fleet product slug). One row per (person, product) — see the unique index.
    product      text NOT NULL,
    -- The affiliate (a UUID minted by the flagship's affiliate ledger). Never rewritten.
    affiliate_id uuid NOT NULL,
    -- The person's account here, when one exists. NULL for a person who has no account in this
    -- app yet (the attribution is still a fact about the person and the product).
    tenant_id    uuid REFERENCES tenants(id) ON DELETE SET NULL,
    -- How the row got here: the signed provisioning receiver, or the one-time backfill of the
    -- account column. Named so a reader can tell a recovered credit from a live one.
    source       text NOT NULL DEFAULT 'provision',
    created_at   timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT affiliate_attributions_person_email_lower CHECK (person_email = lower(person_email)),
    CONSTRAINT affiliate_attributions_product_lower CHECK (product = lower(product)),
    CONSTRAINT affiliate_attributions_source_known CHECK (source IN ('provision', 'backfill'))
);

-- THE RULE AS AN INDEX: one attribution per (person, product). A second affiliate for the same
-- pair conflicts here and the writer's DO NOTHING leaves the first in place.
CREATE UNIQUE INDEX IF NOT EXISTS idx_affiliate_attributions_person_product
    ON affiliate_attributions (person_email, product);

-- "Who did this affiliate bring in?" — the same lookup the flagship's ledger answers.
CREATE INDEX IF NOT EXISTS idx_affiliate_attributions_affiliate
    ON affiliate_attributions (affiliate_id);

-- The checkout reads the row by the account/person it is charging.
CREATE INDEX IF NOT EXISTS idx_affiliate_attributions_tenant
    ON affiliate_attributions (tenant_id)
    WHERE tenant_id IS NOT NULL;

-- Backfill the one column this table replaces (product `missedcallrespondr`, the software this app
-- sells). The person is the account's owner user (earliest `account_owner`, else earliest user);
-- an account with no user has no address to key on and is skipped.
INSERT INTO affiliate_attributions (person_email, product, affiliate_id, tenant_id, source)
SELECT lower(o.email), 'missedcallrespondr', t.referred_by_affiliate_id, t.id, 'backfill'
  FROM tenants t
  JOIN LATERAL (
        SELECT email
          FROM users
         WHERE tenant_id = t.id
           AND email IS NOT NULL
         ORDER BY CASE WHEN role = 'account_owner' THEN 0 WHEN role = 'admin' THEN 1 ELSE 2 END,
                  created_at ASC
         LIMIT 1
       ) o ON true
 WHERE t.referred_by_affiliate_id IS NOT NULL
ON CONFLICT (person_email, product) DO NOTHING;

-- Row-level security, the standard tenant_isolation policy. The receiver is an internal route and
-- runs in the SERVICE scope (`app.service = 'on'`) so it can write a row whose tenant_id is still
-- NULL; a workspace sees only its own rows; no scope sees nothing (fail closed). No policy grants
-- an UPDATE of affiliate_id to any caller.
ALTER TABLE affiliate_attributions ENABLE ROW LEVEL SECURITY;
ALTER TABLE affiliate_attributions FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS tenant_isolation ON affiliate_attributions;
CREATE POLICY tenant_isolation ON affiliate_attributions
    FOR ALL
    USING (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on')
    WITH CHECK (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on');

COMMENT ON TABLE affiliate_attributions IS
    'Affiliate attribution per (person_email, product), write-once: one row per pair, first touch '
    'wins, never updated. Source of truth for MissedCall Respondr''s money path; '
    'tenants.referred_by_affiliate_id is a mirror for the missedcallrespondr product (migration 000109, kanban t_d776d77d).';
COMMENT ON COLUMN affiliate_attributions.person_email IS
    'The normalized (lowercased) address = the one person record; users.email is unique on the same '
    'value (users_email_lower_key).';
COMMENT ON COLUMN affiliate_attributions.product IS
    'Fleet software slug (affiliate_products.source_app). An affiliate credited for one product '
    'takes no credit for another.';
