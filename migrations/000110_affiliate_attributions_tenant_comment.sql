-- 000110_affiliate_attributions_tenant_comment.sql — document the one nullable tenant_id on the
-- new attribution pair table (kanban t_d776d77d). The boot gate (`tenant isolation gate: nullable
-- tenant_id with no documented reason`) requires every nullable tenant_id column to carry its
-- reason as a column comment; the attribution row for a product this app does not sell is a fact
-- about the PERSON and the software and carries NO account here (tenant_id NULL, fail-closed under
-- ENABLE+FORCE RLS and writable only in the service scope). Idempotent: a COMMENT is a pure
-- metadata rewrite.
COMMENT ON COLUMN affiliate_attributions.tenant_id IS
    'The person''s account in this app when one exists; NULL for a person attributed to a product '
    'this app does not sell (no account minted). The row is ENABLE+FORCE RLS under the house '
    'tenant_isolation policy and is written only in the service scope, so a NULL tenant_id row is '
    'fail-closed and invisible to every tenant (migration 000110, kanban t_d776d77d).';
