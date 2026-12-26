-- 000123_call_minute_metering.sql — call-minute metering + the approved $0.03/min call overage
-- (David 2026-12-25, Muse bus 9563; kanban t_823a85fe — the second half of pricing card t_6238b191).
--
-- WHAT THIS MIGRATION ESTABLISHES (data only — no call is ever refused):
--
--   1. `included_call_minutes` — the approved ladder's CALL column as the thing it always meant:
--      a monthly allowance of talk MINUTES, metered from `call_logs.duration` (seconds; a started
--      minute rounds up, per call) by src/call_minutes.rs. The ladder's own descriptions already
--      said "300 call minutes" / "1,000 call minutes" / "4,000 call minutes":
--
--        Free        30 minutes / month
--        Starter    300 minutes / month
--        Pro      1,000 minutes / month
--        Enterprise 4,000 minutes / month
--
--   2. The call-COUNT cap `max_calls` goes UNLIMITED (-1) on every active tier. 000122 seeded the
--      ladder's call column into `max_calls`, which `POST /api/v1/calls`
--      (features::enforce_feature_limit) applies as a call COUNT — a hard stop at 30 calls on Free.
--      The approved ladder had no call count, and the approval is explicit: calls are NOT cut off
--      when the allowance is passed. Minutes beyond `included_call_minutes` are metered as overage
--      at the already-seeded rate `admin_settings.sms_overage.call_minute_cents` ($0.03/min), read
--      through `sms_wallet::overage_rates` — never hardcoded.
--
--   3. `plans.features` (JSONB object rows only — Enterprise's is an ARRAY of capability flags and
--      is left alone; `feature_limits` is what `features::resolve_limit` reads FIRST) carries the
--      same two values so the admin plan editor and the gate cannot disagree.
--
--   10DLC pass-through stays OUT (David: "no 10DLC/spend").
-- Idempotent: ON CONFLICT DO UPDATE / guarded updates.

-- ── 1. the monthly included call-minute allowance ───────────────────────────────────────────────
INSERT INTO feature_limits (plan_id, feature_key, limit_value)
SELECT p.id, 'included_call_minutes', v.limit_value
  FROM plans p
  JOIN (VALUES
      ('free',         30::bigint),
      ('starter',     300::bigint),
      ('pro-monthly', 1000::bigint),
      ('enterprise',  4000::bigint)
  ) AS v(slug, limit_value) ON v.slug = p.slug
ON CONFLICT (plan_id, feature_key) DO UPDATE SET limit_value = EXCLUDED.limit_value;

-- ── 2. the call-COUNT cap is retired to unlimited (calls are never cut off) ─────────────────────
UPDATE feature_limits f
   SET limit_value = -1
  FROM plans p
 WHERE p.id = f.plan_id
   AND p.is_active = true
   AND f.feature_key = 'max_calls';

-- ── 3. keep the JSONB object rows coherent with feature_limits ──────────────────────────────────
UPDATE plans
   SET features = features
                || jsonb_build_object('max_calls', -1)
                || jsonb_build_object('included_call_minutes',
                     CASE slug
                       WHEN 'free'        THEN 30
                       WHEN 'starter'     THEN 300
                       WHEN 'pro-monthly' THEN 1000
                       WHEN 'enterprise'  THEN 4000
                     END),
       updated_at = NOW()
 WHERE jsonb_typeof(features) = 'object'
   AND slug IN ('free', 'starter', 'pro-monthly', 'enterprise');
