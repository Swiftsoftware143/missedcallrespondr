-- 000086 — every campaign names the CoreSwift LIST it lands in, and the workspace's tags map down
-- to CRM tag names (kanban t_b15aa058, David 2026-12-08: "each campaign should be mapped to CoreSwift
-- list carrying down the tags. So tags map also.")
--
-- WHY
--   The single contact writer (`POST /api/external/contacts`) already accepts `list_id` + `tags[]`,
--   but which campaign lands in which list, and which local tag becomes which CRM tag, lived nowhere
--   an owner could see or edit: `campaigns.metadata.coreswift.list_id` was a JSON side-channel and a
--   tag was forwarded under its local name with no way to rename it for the CRM. This migration gives
--   both facts a column/table of their own, per workspace, so they are CONFIG and not code — editing
--   the map changes the next lead with no deploy.
--
-- WHAT
--   campaigns.crm_list_id     — the CoreSwift list this campaign's captures join (NULL = none chosen).
--   campaigns.crm_enabled     — this campaign pushes to the CRM (default false: opt-in per campaign).
--   campaigns.source_app      — the label the contact carries in the hub (default this app's slug).
--   campaign_tag_map          — (campaign_id, lower(local_tag)) -> crm_tag. A local tag with NO row
--                               here is carried through UNCHANGED under its own name; it is never
--                               silently dropped, and the screen lists those unmapped tags.
--   crm_push_events           — the dedupe ledger: one row per (lead_id, campaign_id, stage), so a
--                               retry or a replayed capture can never double-apply a CRM push.
--   coreswift_push_queue.event_id — the queue row remembers which ledger row it belongs to, so a
--                               successful retry can close that event.
--
-- IDEMPOTENT, because the prototype DDL for these objects was applied to the live database before
-- this file existed (measured 2026-12-09): every statement is IF NOT EXISTS / re-assertable, so the
-- from-zero harness creates them and a live re-run is a no-op.

ALTER TABLE campaigns
    ADD COLUMN IF NOT EXISTS crm_list_id text,
    ADD COLUMN IF NOT EXISTS crm_enabled boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS source_app text NOT NULL DEFAULT 'missedcallrespondr';

-- Backfill the campaigns that parked their list in metadata.coreswift.list_id.
UPDATE campaigns
   SET crm_list_id = btrim(metadata -> 'coreswift' ->> 'list_id')
 WHERE crm_list_id IS NULL
   AND metadata -> 'coreswift' ->> 'list_id' IS NOT NULL
   AND btrim(metadata -> 'coreswift' ->> 'list_id') <> '';

COMMENT ON COLUMN campaigns.crm_list_id IS
    'The CoreSwift list this campaign''s captured leads join. NULL = no list chosen, so no push.';
COMMENT ON COLUMN campaigns.crm_enabled IS
    'This campaign pushes its captures to CoreSwift (opt-in per campaign; the list must be set).';
COMMENT ON COLUMN campaigns.source_app IS
    'The source_app label the pushed contact carries in the hub.';

CREATE TABLE IF NOT EXISTS campaign_tag_map (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    campaign_id uuid NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    local_tag text NOT NULL,
    crm_tag text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT campaign_tag_map_local_tag_not_blank CHECK (btrim(local_tag) <> ''),
    CONSTRAINT campaign_tag_map_crm_tag_not_blank CHECK (btrim(crm_tag) <> '')
);

COMMENT ON TABLE campaign_tag_map IS
    'Two-column mapper: a MissedCall local tag -> the CoreSwift tag it becomes. A tag with no row here is carried through unchanged under its own name.';

CREATE UNIQUE INDEX IF NOT EXISTS campaign_tag_map_campaign_local_uniq
    ON campaign_tag_map (campaign_id, lower(local_tag));
CREATE INDEX IF NOT EXISTS campaign_tag_map_campaign_idx ON campaign_tag_map (campaign_id);
CREATE INDEX IF NOT EXISTS campaign_tag_map_tenant_idx ON campaign_tag_map (tenant_id);

CREATE TABLE IF NOT EXISTS crm_push_events (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    lead_id uuid NOT NULL,
    campaign_id uuid NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    stage text NOT NULL DEFAULT 'capture',
    state text NOT NULL DEFAULT 'pending',
    attempt integer NOT NULL DEFAULT 0,
    crm_list_id text,
    last_error text,
    created_at timestamptz NOT NULL DEFAULT now(),
    sent_at timestamptz,
    CONSTRAINT crm_push_events_state_check CHECK (state = ANY (ARRAY['pending', 'sent', 'failed'])),
    CONSTRAINT crm_push_events_once UNIQUE (lead_id, campaign_id, stage)
);

COMMENT ON TABLE crm_push_events IS
    'One row per (lead, campaign, stage): the dedupe ledger that stops a retry or a replay from double-applying a CRM push.';

CREATE INDEX IF NOT EXISTS crm_push_events_campaign_idx ON crm_push_events (campaign_id);
CREATE INDEX IF NOT EXISTS crm_push_events_tenant_idx ON crm_push_events (tenant_id);
CREATE INDEX IF NOT EXISTS crm_push_events_state_idx ON crm_push_events (state) WHERE state <> 'sent';

ALTER TABLE coreswift_push_queue ADD COLUMN IF NOT EXISTS event_id uuid;

-- Tenant isolation, the same shape 000081 gives every other tenant table (FORCE, so the owner is
-- bound too; `app.service` is the cross-tenant system arm the workers use).
ALTER TABLE campaign_tag_map ENABLE ROW LEVEL SECURITY;
ALTER TABLE campaign_tag_map FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_isolation ON campaign_tag_map;
CREATE POLICY tenant_isolation ON campaign_tag_map
    USING (
        tenant_id = (NULLIF(current_setting('app.tenant_id', true), ''))::uuid
        OR current_setting('app.service', true) = 'on'
    )
    WITH CHECK (
        tenant_id = (NULLIF(current_setting('app.tenant_id', true), ''))::uuid
        OR current_setting('app.service', true) = 'on'
    );

ALTER TABLE crm_push_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE crm_push_events FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_isolation ON crm_push_events;
CREATE POLICY tenant_isolation ON crm_push_events
    USING (
        tenant_id = (NULLIF(current_setting('app.tenant_id', true), ''))::uuid
        OR current_setting('app.service', true) = 'on'
    )
    WITH CHECK (
        tenant_id = (NULLIF(current_setting('app.tenant_id', true), ''))::uuid
        OR current_setting('app.service', true) = 'on'
    );

-- The app connects as `app_mcr` (not the owner), so it needs its own grants.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_mcr') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON campaign_tag_map TO app_mcr;
        GRANT SELECT, INSERT, UPDATE, DELETE ON crm_push_events TO app_mcr;
    END IF;
END $$;
