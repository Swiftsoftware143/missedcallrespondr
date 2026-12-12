-- 000101_provisioning_events_rls_and_status.sql — close the four architecture findings that
-- 000100 opened (kanban t_e1ce56d3). 000100 created `processed_provisioning_events` as a plain
-- table: no RLS (B1/B4), a nullable tenant_id (A1) and a `status` text column with no CHECK (C2).
-- The arch gate measured exactly those four the moment the table existed live, which is the ratchet
-- doing its job. This file is the fix, not a waiver.
--
-- WHY THE TABLE IS STILL CROSS-TENANT BY NATURE AND THAT IS NOT AN EXCEPTION:
-- the receiver (`src/affiliate_provision.rs`) claims an event id BEFORE the account exists, when
-- there is no tenant to attribute the claim to; tenant_id is filled in by the same call once the
-- account is minted. Rows are keyed by the partner's event id, so the idempotency guard must be
-- global — a tenant-scoped unique key would let one event id mint two accounts.
--
-- WHY THE POLICY IS STILL THE HOUSE POLICY (rule 7): every request runs as `app_mcr` (owns nothing,
-- NOBYPASSRLS) with `app.tenant_id` set per checkout from the task's scope, or `app.service` = 'on'
-- for cross-tenant system work. `/api/internal/provision` is mounted in the SERVICE scope by
-- `db_scope_middleware` (src/routes.rs), so the receiver's claim/finish/release statements keep
-- working unchanged, while a customer request can only ever see a row already attributed to its own
-- tenant and can never write one. The claim row (tenant_id NULL) is therefore invisible to tenants
-- and visible only in the service scope — fail closed, which is what the missing RLS was not.

ALTER TABLE processed_provisioning_events
    ADD CONSTRAINT processed_provisioning_events_status_check
    CHECK (status IN ('processing', 'provisioned', 'attributed', 'already_attributed', 'already_exists'));

ALTER TABLE processed_provisioning_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE processed_provisioning_events FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS tenant_isolation ON processed_provisioning_events;
CREATE POLICY tenant_isolation ON processed_provisioning_events
    USING (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on')
    WITH CHECK (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on');
