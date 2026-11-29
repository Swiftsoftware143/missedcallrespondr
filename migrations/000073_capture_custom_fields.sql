-- 000073_capture_custom_fields — every person-capture door carries arbitrary form answers.
--
-- A captured lead/contact keeps its exact answers in a `custom_fields` jsonb even where no
-- per-workspace custom-field DEFINITION exists yet (the operator can define the field later, or a
-- `field:<name>` CoreSwift mapping reads the raw key). The per-workspace store
-- (`contact_custom_fields` + `contact_field_values`) is written separately by the capture doors,
-- which is what makes a captured answer appear in the console grid AND in the mapping editor's
-- `field:` dropdown.
--
-- Fully idempotent (ADD COLUMN IF NOT EXISTS) because this runner replays every file on EVERY boot
-- with no ledger — a non-idempotent statement here crash-loops the app.
ALTER TABLE leads ADD COLUMN IF NOT EXISTS custom_fields JSONB NOT NULL DEFAULT '{}'::jsonb;
ALTER TABLE contacts ADD COLUMN IF NOT EXISTS custom_fields JSONB NOT NULL DEFAULT '{}'::jsonb;
