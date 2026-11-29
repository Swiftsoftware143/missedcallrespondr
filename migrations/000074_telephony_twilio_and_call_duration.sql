-- 000074_telephony_twilio_and_call_duration.sql
--
-- Three things, all approved by David on 2026-11-29 (bus seq 3483):
--
--   1. Twilio becomes a REAL provider. These are the columns the provider seam needs on the rows
--      this app already writes, plus the operator's platform credential row.
--   2. Call DURATION: the provider's own call id is stored at intake, so a hang-up / status
--      callback can find the row and write end-minus-start. Before this, a real inbound call
--      always stored `duration = NULL` while the console printed a Duration column.
--   3. `available_providers.twilio.coming_soon` flips to false: the key is now READ by code
--      (`handlers::telephony`), which is the only reason that flag ever existed.
--
-- EVERY STATEMENT IS IDEMPOTENT. `run_migrations` replays every file in this directory on each
-- boot with no ledger (measured 2026-11-28), so a non-idempotent statement here crash-loops the
-- container: ADD COLUMN IF NOT EXISTS / CREATE ... IF NOT EXISTS / UPDATE only.

-- 1. The provider whose webhook wrote the row, and that provider's OWN call id.
--    Telnyx: `call_control_id`. Twilio: `CallSid`. Both are text; neither is a uuid.
ALTER TABLE inbound_calls ADD COLUMN IF NOT EXISTS provider TEXT;
ALTER TABLE inbound_calls ADD COLUMN IF NOT EXISTS provider_call_id TEXT;
CREATE INDEX IF NOT EXISTS idx_inbound_calls_provider_call
    ON inbound_calls (provider_call_id)
    WHERE provider_call_id IS NOT NULL;

-- 2. The matching call_logs row, so a hang-up writes the same duration the call row carries.
--    `call_id` is the join the intake path already knows; `provider_call_id` is the fallback a
--    callback uses when the row was written before this migration.
ALTER TABLE call_logs ADD COLUMN IF NOT EXISTS call_id UUID REFERENCES inbound_calls(id) ON DELETE CASCADE;
ALTER TABLE call_logs ADD COLUMN IF NOT EXISTS provider_call_id TEXT;
CREATE INDEX IF NOT EXISTS idx_call_logs_call_id ON call_logs (call_id);

-- 3. The operator's platform Twilio credential (mirrors `telnyx_config`). A tenant that brings its
--    own Twilio account uses `provider_keys` (provider = 'twilio') instead; this row is what the
--    app uses when it is the operator who pays for the number.
CREATE TABLE IF NOT EXISTS twilio_config (
    id UUID PRIMARY KEY,
    account_sid TEXT NOT NULL DEFAULT '',
    auth_token TEXT NOT NULL DEFAULT '',
    default_from_number TEXT,
    created_at TIMESTAMP NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMP NOT NULL DEFAULT NOW()
);

-- 3b. The PROVIDER's id for a held number: Twilio's IncomingPhoneNumber SID (`PN...`) is what a
--     release and a re-configuration call take. Telnyx keeps its own in `telnyx_connection_id`.
ALTER TABLE phone_numbers ADD COLUMN IF NOT EXISTS provider_number_sid TEXT;

-- 4. Twilio is spendable now: POST /api/v1/provider-keys accepts and VALIDATES a Twilio key, the
--    inbound receiver verifies X-Twilio-Signature, and outbound SMS has a Twilio transport.
UPDATE available_providers SET coming_soon = false WHERE key = 'twilio';
