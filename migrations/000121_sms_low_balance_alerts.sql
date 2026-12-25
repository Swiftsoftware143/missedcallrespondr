-- 000121_sms_low_balance_alerts.sql — low-balance / credit alerts for the SMS wallet
-- (kanban t_3a2fd1c5, David 2026-12-25: "when we finally update missed call responder we're going
-- to want that also — the low balance alert").
--
-- The SAME low-balance alert pattern IncentiveSwift shipped the same day (commit 47b55be7, kanban
-- t_3695b751 follow-on), on this app's own tenant root. A workspace on MissedCall credits gets a
-- low-balance alert when its balance falls to (or below) a per-workspace threshold. The threshold
-- is DATA, editable by the workspace owner; when it is not set, the default is 20% of the plan's
-- monthly grant, or 10 credits when the plan grants none (a pack-only / Free workspace). The alert
-- is:
--
--   1. a banner on the Plan & Billing texting-credits card at/below the threshold (the exact
--      sentence is built in code from the balance), and
--   2. ONE email per monthly period, sent when the threshold is first crossed. The idempotency is
--      the `sms_alert_sent_period` column below: it records the last YYYY-MM (UTC) that fired, so a
--      busy workspace is emailed at most once a month, never on every text.
--
-- No new table: both columns live on `tenants` (the tenant root). BYO-key mode (`sms_mode =
-- 'own_key'`) is never alerted — that workspace pays its own Telnyx bill, so its balance here is
-- untouched.
--
-- Idempotent: ADD COLUMN IF NOT EXISTS / guarded constraint block.

ALTER TABLE public.tenants
    ADD COLUMN IF NOT EXISTS sms_alert_threshold integer;

COMMENT ON COLUMN public.tenants.sms_alert_threshold IS
    'This workspace''s own low-balance alert threshold in text credits, set on the Plan & Billing screen. NULL = the default: 20% of the plan''s monthly grant, or 10 credits when the plan grants none (pack-only / Free). Added 000121 (kanban t_3a2fd1c5).';

ALTER TABLE public.tenants
    ADD COLUMN IF NOT EXISTS sms_alert_sent_period text;

COMMENT ON COLUMN public.tenants.sms_alert_sent_period IS
    'The YYYY-MM (UTC) period in which this workspace''s low-balance email was last sent. The email fires at most once per monthly period (this column IS the idempotency), so a busy workspace is never emailed on every text. Added 000121 (kanban t_3a2fd1c5).';

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'tenants_sms_alert_threshold_check'
    ) THEN
        ALTER TABLE public.tenants
            ADD CONSTRAINT tenants_sms_alert_threshold_check
            CHECK (sms_alert_threshold IS NULL OR sms_alert_threshold >= 0);
    END IF;
END $$;
