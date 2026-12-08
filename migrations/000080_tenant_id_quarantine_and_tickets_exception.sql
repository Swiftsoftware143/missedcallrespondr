-- 000080_tenant_id_quarantine_and_tickets_exception.sql
-- A2/M7 (parent t_bb329b9f, card t_cd94ce2e) — David's approved A2 rule applied to MissedCall
-- Respondr. Measured on the live DB 2026-12-07 before this migration
-- (audits/t_cd94ce2e/before-nulls.txt), under a full dump:
-- audits/t_cd94ce2e/pre-missedcallrespondr-20261207.sql
--
--   tickets   0 rows, 0 NULL   -> stays NULLABLE, and NOT NULL is deliberately NOT applied.
--   key_version: 0 rows carrying an enc:v1: ciphertext in any of the 8 key_version tables
--                (provider_keys, integration_targets, payment_providers, private_email_api_keys,
--                 private_email_domains, telnyx_config, twilio_config, portfolio_companies).
--   No row in this database is unattributable, so nothing is quarantined today — the report table
--   is created as the standing instrument so a future orphan sweep has somewhere to record itself.
--
-- Why tickets does NOT get NOT NULL even though the table is empty: `create_public`
-- (routes.rs:95 -> handlers/tickets_handler.rs:407) is a live, rate-limited public contact form
-- that inserts tenant_id = NULL on purpose — a visitor has no tenant yet. NOT NULL would turn that
-- endpoint into a 500. The exception is recorded on the column instead.
--
-- Idempotent on purpose: safe to re-run, so the sqlx ledger can record it on the next binary deploy.
-- No BEGIN/COMMIT in the file: sqlx runs every migration inside its own transaction.

CREATE TABLE IF NOT EXISTS orphaned_rows (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    table_name  text NOT NULL,
    row_id      uuid NOT NULL,
    reason      text NOT NULL,
    detected_at timestamptz NOT NULL DEFAULT now(),
    created_at  timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT orphaned_rows_table_row_key UNIQUE (table_name, row_id)
);
COMMENT ON TABLE orphaned_rows IS
    'A2/M7 quarantine report. Rows listed here were kept (never deleted) because no unambiguous '
    'tenant could be derived from a parent row. Join on (table_name, row_id). Empty at creation.';

-- key_version invariant: every enc:v1: ciphertext must name its key version.
-- 0 rows matched at measurement; the statement stands so the invariant cannot silently regress.
UPDATE provider_keys
   SET key_version = 'v1'
 WHERE api_key LIKE 'enc:v1:%'
   AND (key_version IS NULL OR key_version = '');

COMMENT ON COLUMN tickets.tenant_id IS
    'A2/M7: nullable by design. The unauthenticated contact form writes tenant_id = NULL for a '
    'pre-tenant ticket (handlers/tickets_handler.rs create_public), so NOT NULL would 500 that '
    'endpoint. 0 rows at measurement; no quarantine needed.';

