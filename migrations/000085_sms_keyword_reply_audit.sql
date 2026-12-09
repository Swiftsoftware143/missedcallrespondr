-- 000085 — the keyword confirmation must be quotable from the database (card t_6f1e1587)
--
-- WHY
--   000084 recorded that a STOP/START/HELP was answered (`confirmation_sent`) but not WHAT was
--   answered with, nor why the carrier refused it. Measured live 2026-12-09 on the canary
--   workspace: an inbound STOP landed the suppression row, flipped the contact and canceled the
--   parked steps, then the confirmation was attempted with the platform Telnyx key and refused
--   (401), leaving `confirmation_sent = false` and no trace of the sentence the person should have
--   received. An operator asking "what did we answer this number?" had nothing to quote, and the
--   compliance trail could not distinguish "carrier refused" from "we never tried".
--
-- WHAT
--   The audited confirmation on `sms_keyword_event`:
--     * reply_body                 — the exact sentence the app answered with (carrier wording).
--     * reply_sent                 — the provider accepted it (same fact as confirmation_sent, which
--                                    stays for older readers).
--     * reply_error                — the provider's own refusal text when it did not.
--     * reply_provider_message_id  — the carrier's id, so a delivery verdict can be reconciled.
--   Idempotent (ADD COLUMN IF NOT EXISTS), so a re-run and the from-zero harness both settle.

ALTER TABLE sms_keyword_event
    ADD COLUMN IF NOT EXISTS reply_body text,
    ADD COLUMN IF NOT EXISTS reply_sent boolean,
    ADD COLUMN IF NOT EXISTS reply_error text,
    ADD COLUMN IF NOT EXISTS reply_provider_message_id text;

COMMENT ON COLUMN sms_keyword_event.reply_body IS
    'The exact carrier confirmation sentence the app answered the inbound keyword with (card t_6f1e1587).';
COMMENT ON COLUMN sms_keyword_event.reply_error IS
    'The provider''s own refusal text when the confirmation could not be delivered.';
