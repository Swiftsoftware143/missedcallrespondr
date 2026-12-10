-- 000096_h2_created_at.sql — rule 3 audit floor (§5.1 debt, kanban t_637da2fe)
--
-- Ten tables carry no `created_at`. Without it nobody can answer "when did this row appear" — the
-- operator's audit questions and every retention sweep need that column, and a table that only has
-- `updated_at` loses the original instant the moment the row is edited.
--
-- Row counts measured before writing this file: account_erasures 1, tenant_settings 2, every other
-- table 0. `DEFAULT now()` therefore stamps three pre-existing rows with the migration instant.
-- That is the earliest instant the row's creation can be PROVEN from the database; it is not a
-- claim about when the row was really created, and no existing value is overwritten.
--
-- `timestamptz`, not `timestamp`: rule 3, and the instant is what an audit column is for.

ALTER TABLE account_erasures              ADD COLUMN IF NOT EXISTS created_at timestamptz NOT NULL DEFAULT now();
ALTER TABLE dashboard_stats               ADD COLUMN IF NOT EXISTS created_at timestamptz NOT NULL DEFAULT now();
ALTER TABLE list_leads                    ADD COLUMN IF NOT EXISTS created_at timestamptz NOT NULL DEFAULT now();
ALTER TABLE onboarding_submissions        ADD COLUMN IF NOT EXISTS created_at timestamptz NOT NULL DEFAULT now();
ALTER TABLE private_email_message_labels  ADD COLUMN IF NOT EXISTS created_at timestamptz NOT NULL DEFAULT now();
ALTER TABLE private_email_storage_notices ADD COLUMN IF NOT EXISTS created_at timestamptz NOT NULL DEFAULT now();
ALTER TABLE tenant_email_signatures       ADD COLUMN IF NOT EXISTS created_at timestamptz NOT NULL DEFAULT now();
ALTER TABLE tenant_logos                  ADD COLUMN IF NOT EXISTS created_at timestamptz NOT NULL DEFAULT now();
ALTER TABLE tenant_settings               ADD COLUMN IF NOT EXISTS created_at timestamptz NOT NULL DEFAULT now();
ALTER TABLE user_avatars                  ADD COLUMN IF NOT EXISTS created_at timestamptz NOT NULL DEFAULT now();

-- The tenant-leading read path for the two tables that are read per tenant.
CREATE INDEX IF NOT EXISTS idx_tenant_settings_created ON tenant_settings (tenant_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_account_erasures_created ON account_erasures (tenant_id, created_at DESC);
