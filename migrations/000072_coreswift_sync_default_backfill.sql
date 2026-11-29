-- David's rule (2026-11-28): a CoreSwift connection IS the lead-sync switch — "it is just how
-- it's supposed to be by default once the connection is made". Before this change the switch
-- (tenant_settings key `coreswift_sync`, see 000071) defaulted ABSENT = OFF, so a workspace that
-- connected before this change and never opened the switch sits with a live key and no `enabled`
-- flag. Their key WAS the opt-in; backfill it.
--
-- Two guarded, idempotent statements — this app's `db::run_migrations` replays EVERY
-- migrations/*.sql on EVERY boot with no ledger, so both must be no-ops on re-run:
--   1. Active CoreSwift key present + NO switch row  -> insert
--      {"enabled": true, "list_id": null, "tags": []}.
--   2. Active CoreSwift key present + switch row that never names `enabled` -> set enabled=true,
--      preserving list_id/tags (and any `mapping` a later build adds). An explicit
--      {"enabled": false} stores value->>'enabled' = 'false' (non-NULL), so the WHERE never
--      matches and a deliberate OFF is never reversed behind the workspace's back.

INSERT INTO tenant_settings (tenant_id, key, value)
SELECT pk.tenant_id, 'coreswift_sync', '{"enabled": true, "list_id": null, "tags": []}'::jsonb
FROM provider_keys pk
WHERE pk.provider = 'coreswift'
  AND pk.is_active = true
  AND NOT EXISTS (
      SELECT 1 FROM tenant_settings ts
      WHERE ts.tenant_id = pk.tenant_id AND ts.key = 'coreswift_sync'
  );

UPDATE tenant_settings ts
SET value = ts.value || '{"enabled": true}'::jsonb
FROM provider_keys pk
WHERE ts.key = 'coreswift_sync'
  AND ts.tenant_id = pk.tenant_id
  AND pk.provider = 'coreswift'
  AND pk.is_active = true
  AND ts.value->>'enabled' IS NULL;
