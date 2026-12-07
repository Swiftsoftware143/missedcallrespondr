-- 000078_key_version.sql — S5/D5: every table that holds an ENCRYPTED credential records which
-- key generation sealed it (kanban t_bb329b9f M5).
--
-- Why a column and not just the `enc:v1:` prefix: the prefix describes the ENVELOPE format, not the
-- key that produced it. Rotation is only auditable if a row says which DEK generation it is under,
-- and the drill (`scripts/arch/rotate-keys.sh`) updates this column as it re-seals each row.
--
-- EXPAND-ONLY. `ADD COLUMN … NOT NULL DEFAULT 'v1'` is a catalogue change on PostgreSQL 11+: no
-- rewrite of the table, no lock beyond ACCESS EXCLUSIVE for the instant of the ALTER, and it is
-- correct for existing rows — every stored credential today was sealed with the one master key in
-- `PROVIDER_KEY_ENC_SECRET`, i.e. generation v1. Nothing is dropped, no row is updated, and the
-- constraint is expressed only as a DEFAULT so a future `rotation` release can move the default
-- without a backfill.
--
-- The app writes the CURRENT generation on every new seal
-- (`security::provider_key_crypto::current_key_version`) and decrypts with the current key first,
-- then the previous one (`PROVIDER_KEY_ENC_SECRET_PREVIOUS`) — the rotation window.

ALTER TABLE integration_targets     ADD COLUMN IF NOT EXISTS key_version text NOT NULL DEFAULT 'v1';
ALTER TABLE payment_providers       ADD COLUMN IF NOT EXISTS key_version text NOT NULL DEFAULT 'v1';
ALTER TABLE portfolio_companies     ADD COLUMN IF NOT EXISTS key_version text NOT NULL DEFAULT 'v1';
ALTER TABLE private_email_api_keys  ADD COLUMN IF NOT EXISTS key_version text NOT NULL DEFAULT 'v1';
ALTER TABLE private_email_domains   ADD COLUMN IF NOT EXISTS key_version text NOT NULL DEFAULT 'v1';
ALTER TABLE provider_keys           ADD COLUMN IF NOT EXISTS key_version text NOT NULL DEFAULT 'v1';
ALTER TABLE telnyx_config           ADD COLUMN IF NOT EXISTS key_version text NOT NULL DEFAULT 'v1';
ALTER TABLE twilio_config           ADD COLUMN IF NOT EXISTS key_version text NOT NULL DEFAULT 'v1';

COMMENT ON COLUMN integration_targets.key_version IS
  'Key generation that sealed api_key; advanced by scripts/arch/rotate-keys.sh (S5, t_bb329b9f M5)';
