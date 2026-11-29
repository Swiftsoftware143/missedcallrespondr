-- Automatic lead/contact sync into CoreSwift: per-workspace switch + a visible outcome per person
-- row + a durable retry queue (kanban t_4b20c221).
--
-- Port of FunnelSwift's migrations 146 (queue) and 152 (switch + outcome columns). This app differs
-- in ONE way that matters: it has TWO person-creation surfaces (`leads` AND `contacts`), so both
-- tables gain the three outcome columns and the partial "failed" index. The switch itself lives in a
-- plain `tenant_settings` row under key `coreswift_sync`, exactly like FunnelSwift:
--
--     {"enabled": true, "list_id": "<hub list uuid>", "tags": ["tag", "..."]}
--
-- ABSENT MEANS OFF: no workspace starts shipping its captures anywhere by surprise, so there is NO
-- backfill here (live `provider_keys` holds no `coreswift` row today — nothing was opted in).
--
-- The `lead_id` column rides on the queue row so a successful retry can clear the `failed` mark on
-- the person row it belongs to (either table; the id is unique across both).
--
-- Fully idempotent: this app's `db::run_migrations` replays EVERY migrations/*.sql on EVERY boot
-- with no ledger, so a non-idempotent statement would crash-loop boot. Every statement here is
-- `IF NOT EXISTS` / `ADD COLUMN IF NOT EXISTS`.

CREATE TABLE IF NOT EXISTS coreswift_push_queue (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id UUID NOT NULL,
    payload JSONB NOT NULL,
    -- pending | sending | sent | failed | cancelled
    status TEXT NOT NULL DEFAULT 'pending',
    attempt INT NOT NULL DEFAULT 0,
    max_attempts INT NOT NULL DEFAULT 6,
    last_error TEXT,
    next_retry_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    sent_at TIMESTAMPTZ,
    lead_id UUID
);

-- The sweep's own query: due pending rows, oldest first.
CREATE INDEX IF NOT EXISTS coreswift_push_queue_due
    ON coreswift_push_queue (status, next_retry_at);

CREATE INDEX IF NOT EXISTS coreswift_push_queue_tenant
    ON coreswift_push_queue (tenant_id, created_at DESC);

-- The outcome of each capture's push is recorded on the person row itself, so a failure is visible
-- on the row the customer opens rather than only in a log line:
--   coreswift_sync_status  pushed | failed | skipped   (NULL = sync was off, never attempted)
--   coreswift_sync_detail  the hub's own words when it refused
--   coreswift_synced_at    when it last succeeded
ALTER TABLE leads ADD COLUMN IF NOT EXISTS coreswift_sync_status TEXT;
ALTER TABLE leads ADD COLUMN IF NOT EXISTS coreswift_sync_detail TEXT;
ALTER TABLE leads ADD COLUMN IF NOT EXISTS coreswift_synced_at TIMESTAMPTZ;

ALTER TABLE contacts ADD COLUMN IF NOT EXISTS coreswift_sync_status TEXT;
ALTER TABLE contacts ADD COLUMN IF NOT EXISTS coreswift_sync_detail TEXT;
ALTER TABLE contacts ADD COLUMN IF NOT EXISTS coreswift_synced_at TIMESTAMPTZ;

-- The console's "which captures did not reach my CRM" read, on both person surfaces.
CREATE INDEX IF NOT EXISTS idx_leads_coreswift_sync_failed
    ON leads (tenant_id, created_at DESC)
    WHERE coreswift_sync_status = 'failed';

CREATE INDEX IF NOT EXISTS idx_contacts_coreswift_sync_failed
    ON contacts (tenant_id, created_at DESC)
    WHERE coreswift_sync_status = 'failed';
