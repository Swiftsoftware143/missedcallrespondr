-- 000119_pending_call_routings_index_tenant_lead.sql — fix the two arch-gate findings 000118 left
-- behind (kanban t_e57bb1c3, 2026-12-22).
--
-- MEASURED after 000118 was applied live and the arch gate was re-run:
--   D1 MEDIUM 28 -> 29  idx_pending_call_routings_dial does not lead with tenant_id
--   D2 MEDIUM  0 ->  1  pending_call_routings_tenant_id_fkey has no index leading with tenant_id
-- Both are the same defect: the only secondary index on the new table led with dial_call_control_id.
-- The tenant_id FK index replaces it and the lookup index is re-created with tenant_id first, so
-- the ratchet (arch-gate: no NEW findings since the baseline) is green again.
--
-- 000118 is NOT edited: it is already in `_sqlx_migrations` and its sha384 is the ledger's — a byte
-- changed in an applied migration fails the next boot. The correction ships as its own migration.
--
-- IDEMPOTENT: DROP INDEX IF EXISTS / CREATE INDEX IF NOT EXISTS.

DROP INDEX IF EXISTS idx_pending_call_routings_dial;

-- Covers the tenant_id foreign key (D2) and the standard tenant-scoped read.
CREATE INDEX IF NOT EXISTS idx_pending_call_routings_tenant
    ON pending_call_routings (tenant_id, created_at DESC);

-- The dial-leg lookup (`WHERE dial_call_control_id = $1` from the webhook) — tenant_id leads (D1).
CREATE INDEX IF NOT EXISTS idx_pending_call_routings_tenant_dial
    ON pending_call_routings (tenant_id, dial_call_control_id);
