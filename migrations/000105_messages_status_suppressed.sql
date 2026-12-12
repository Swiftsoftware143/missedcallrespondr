-- messages.status must accept 'suppressed', because the app WRITES that value.
--
-- `src/handlers/message_handler.rs::suppressed_number` refuses to contact the provider for a number
-- the NANP reserves for fiction (exchange 555, subscriber 0100-0199) and returns
-- `ProviderOutcome { status: "suppressed", .. }`: "record the row as `suppressed` and do NOT contact
-- the provider". `src/sms.rs::record_message` stores whatever the outcome carries, so the INSERT
-- binds 'suppressed' — which `messages_status_check` (migration 000092) did not list. The insert was
-- therefore refused with `new row for relation "messages" violates check constraint
-- "messages_status_check"` and the whole row was lost, including a reply the sender had already been
-- shown by the keyword/booking arm.
--
-- Measured 2026-12-12 by the booking-conversation probe (kanban t_1c2d2314): every booking reply to a
-- 555-01xx probe caller logged that ERROR and left no `messages` row, so the probe could not read the
-- text the bot produced even though the conversation state machine had advanced correctly.
--
-- Additive only: no value is removed, so every existing row stays valid. NOT VALID + VALIDATE keeps
-- the lock off the table while the constraint is proved against existing rows, exactly as 000092 did.
ALTER TABLE messages
  DROP CONSTRAINT IF EXISTS messages_status_check;
ALTER TABLE messages
  ADD CONSTRAINT messages_status_check
  CHECK (status IN ('logged','queued','sending','sent','delivered','failed','received',
                    'held','withheld','canceled','cancelled','undelivered','suppressed')) NOT VALID;
ALTER TABLE messages VALIDATE CONSTRAINT messages_status_check;
