-- 000132_credit_pricing_caps_correction.sql — David's approved CAPS for the draft credit-pricing
-- document (Duet 01MAWH2Y8JNDKW0JDGBYDET6C7 answer, 2026-12-28 ~10:20 PM EST; kanban t_885e5e92).
--
-- The 000126 draft row carried placeholder caps: textback_buffer_credits 100 and
-- daily_ceiling_default 1500. David's approved values are:
--   text-back buffer    50 credits  (text-back may run this far past a zero balance)
--   daily ceiling       750 credits per business per day
--
-- The 000126 file is already applied and stays untouched (sqlx checksums it). This forward
-- migration patches ONLY those two numbers in the existing draft row; every other field of the
-- document (unit, per-action costs, packs, overage, always_included, ungated) is left as-is, and
-- `draft` stays TRUE — nothing in the live charge path reads this row.
--
-- One DO block, so the draft guard and the write are atomic in any runner: a document that is not
-- draft is refused with an exception and nothing is written. Idempotent: re-running writes the
-- same two values. No DDL, no new table, no grants.

DO $$
DECLARE
    d boolean;
BEGIN
    SELECT (value->>'draft')::boolean INTO d FROM admin_settings WHERE key = 'credit_pricing';
    IF NOT FOUND THEN
        RAISE NOTICE 'credit_pricing row absent — nothing to patch (000126 seeds it)';
        RETURN;
    END IF;
    IF d IS NOT TRUE THEN
        RAISE EXCEPTION 'credit_pricing row is not draft — refusing to patch caps on a live document';
    END IF;

    UPDATE admin_settings
    SET value = jsonb_set(
            jsonb_set(value, '{caps,textback_buffer_credits}', to_jsonb(50), true),
            '{caps,daily_ceiling_default}', to_jsonb(750), true
        ),
        updated_at = now()
    WHERE key = 'credit_pricing';
END $$;
