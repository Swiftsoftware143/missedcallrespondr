-- 000097_a1_tenant_not_null.sql — rule 2 (§5.1 debt, kanban t_637da2fe)
--
-- Three tables had a NULLABLE `tenant_id`, so a row with no owner could exist and the RLS policy
-- (`tenant_id = current_setting('app.tenant_id')`) simply would not match it: an invisible row,
-- readable by nobody and deletable by nobody, which is the worst outcome for a support ticket.
--
-- Measured before writing this file (0 NULL rows each):
--   password_resets   1 row, 0 NULL   resolved from users at issue time
--   tickets           0 rows, 0 NULL   created by the onboarding/contact flow with a tenant
--   ticket_messages   0 rows, 0 NULL   written inside an already tenant-scoped ticket
--
-- SET NOT NULL is safe on measured data and makes the database refuse a future ownerless row.
-- Every INSERT into these three tables is verified to bind tenant_id in the same commit.
--
-- The FOUR other tables the rule flagged keep a nullable tenant_id and are ACCEPTED with a written
-- reason in scripts/arch/audit-baseline.tsv: email_send_log (1689 of 1698 rows are pre-tenant
-- provider telemetry — no parent, no way to attribute without inventing an owner),
-- onboarding_forms / onboarding_form_versions / onboarding_questions (the NULL-tenant rows are the
-- published DEMO questionnaire `0f0f0f0f-…-0001` seeded for the public preview — it has no parent
-- tenant by construction). SET NOT NULL there would mean deleting or inventing a tenant.

ALTER TABLE password_resets ALTER COLUMN tenant_id SET NOT NULL;
ALTER TABLE tickets         ALTER COLUMN tenant_id SET NOT NULL;
ALTER TABLE ticket_messages ALTER COLUMN tenant_id SET NOT NULL;
