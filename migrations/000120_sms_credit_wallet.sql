-- 000120_sms_credit_wallet.sql — the SMS credit wallet (Muse bus seq 9484, David 2026-12-25).
--
-- WHAT. MissedCall Respondr texts callers back on the platform's Telnyx account
-- (`telnyx_config`, one fleet row) or on the workspace's OWN Telnyx key
-- (`provider_keys`, `telephony::resolve_sms`). Until this migration the meter was per inbound
-- CALL (`tenant_plans.credit_balance` decremented in `telnyx_handler::deduct_credit`) with no
-- ledger, no monthly refill and no rollover: a workspace bought credits once and never again.
--
-- This migration adds the SAME SMS credits model IncentiveSwift shipped on 2026-12-25
-- (kanban t_3695b751, Prime's spec):
--   * 1 credit = 1 TEXT MESSAGE, charged on the send and refunded if the provider refuses it.
--   * A monthly grant per plan, read from the plan's own entitlement (`included_credits`), lazy and
--     catching up on its own, with unused credits rolling over up to 2x the grant.
--   * A per-workspace mode: `credits` (MissedCall's Telnyx account, metered) or `own_key`
--     (the workspace's own Telnyx key, their bill, credits untouched).
--   * A ledger (`credit_transactions`) so every credit movement is a row, not a silent UPDATE.
--
-- IDEMPOTENT: every statement is CREATE ... IF NOT EXISTS or guarded.

-- ── 1. per-workspace texting mode ───────────────────────────────────────────────────────────────
ALTER TABLE tenants ADD COLUMN IF NOT EXISTS sms_mode text NOT NULL DEFAULT 'credits';

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'tenants_sms_mode_shape'
    ) THEN
        ALTER TABLE tenants
            ADD CONSTRAINT tenants_sms_mode_shape CHECK (sms_mode IN ('credits', 'own_key'));
    END IF;
END $$;

COMMENT ON COLUMN tenants.sms_mode IS
    'How this workspace pays for texts: credits = MissedCall''s Telnyx account, 1 credit per text; '
    'own_key = the workspace''s own Telnyx key (provider_keys), their bill, credits untouched. '
    'Added 000120 (David 2026-12-25, Muse bus 9484).';

-- ── 2. the credit ledger ────────────────────────────────────────────────────────────────────────
CREATE TABLE IF NOT EXISTS credit_transactions (
    id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id      uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    -- Signed: negative = spent, positive = granted / refunded.
    amount         integer NOT NULL,
    -- The wallet balance the moment this row was written.
    balance_after  integer NOT NULL,
    action         text NOT NULL,
    reference_type text,
    reference_id   text,
    description    text,
    created_at     timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT credit_transactions_action_shape CHECK (action IN (
        'sms_credit_grant', 'sms_send', 'sms_refund', 'sms_credit_purchase', 'admin_adjust'
    ))
);

CREATE INDEX IF NOT EXISTS idx_credit_transactions_tenant
    ON credit_transactions (tenant_id, created_at DESC);

-- ONE grant row per workspace per month: the monthly grant is idempotent BY CONSTRUCTION, so a
-- double read, a retried cron or two concurrent sends can never grant the same month twice.
CREATE UNIQUE INDEX IF NOT EXISTS credit_transactions_sms_grant_uidx
    ON credit_transactions (tenant_id, reference_id)
    WHERE action = 'sms_credit_grant';

ALTER TABLE credit_transactions ENABLE ROW LEVEL SECURITY;
ALTER TABLE credit_transactions FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS tenant_isolation ON credit_transactions;
CREATE POLICY tenant_isolation ON credit_transactions
    FOR ALL
    USING (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on')
    WITH CHECK (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on');

COMMENT ON TABLE credit_transactions IS
    'Per-workspace SMS credit ledger (migrations/000120, David 2026-12-25, Muse bus 9484): one row '
    'per credit movement. Actions: sms_credit_grant (monthly plan grant, reference_id = YYYY-MM, '
    'unique per workspace per month), sms_send (1 credit per text, written by sms_wallet::charge_text), '
    'sms_refund (provider refused the text), sms_credit_purchase, admin_adjust. Tenant table under '
    'the standard tenant_isolation policy.';
COMMENT ON COLUMN credit_transactions.tenant_id IS
    'Owning workspace. NOT NULL: every credit movement belongs to exactly one tenant.';
COMMENT ON COLUMN credit_transactions.reference_id IS
    'Grant rows carry the grant period YYYY-MM (unique per workspace); send rows carry the recipient '
    'number; refund rows carry the provider refusal.';
