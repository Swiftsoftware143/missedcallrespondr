-- 000135_respondr_template_drops_exempt.sql — register the shared monthly drop queue in the
-- tenant-isolation exemption registry.
--
-- respondr_template_drops carries no tenant_id: it is the admin's shared schedule of monthly
-- template drops (release month, plan slugs, template ids). Every per-account row lives in
-- respondr_template_deliveries (tenant_id + forced RLS policy, migration 000134).
--
-- The boot-time tenant isolation gate (src/db.rs::assert_tenant_isolation) refuses to serve any
-- public table that has neither a tenant_id column nor an entry in tenant_isolation_exempt, so a
-- fresh install needs this row. Idempotent.
INSERT INTO tenant_isolation_exempt (table_name, reason)
VALUES ('respondr_template_drops', 'shared monthly template drop queue and schedule (admin-surface; no tenant_id — per-account deliveries live in respondr_template_deliveries with RLS)')
ON CONFLICT DO NOTHING;
