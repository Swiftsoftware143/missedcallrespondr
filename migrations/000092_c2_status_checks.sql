-- 000092_c2_status_checks.sql — rule 4 (§5.1 debt, kanban t_637da2fe)
--
-- Four `status` text columns had no CHECK, so nothing in the database refused a typo'd state: a
-- writer could store `'pendig'` and every `WHERE status = 'pending'` query would silently stop
-- seeing the row. The vocabulary below is MEASURED from the write paths, not invented:
--
--   coreswift_push_queue.status  default 'pending'   (000071)
--                                src/handlers/coreswift_external.rs writes pending, sending, sent,
--                                cancelled, failed
--   feedback.status              default 'open'      (000054); src/feedback.rs reads it back, the
--                                admin console resolves/closes/ignores a report
--   follow_ups.status            default 'pending'   src/handlers/follow_up_handler.rs writes
--                                pending/completed/cancelled; `rescheduled` and `skipped` are the
--                                other two states the follow-up edit form and response-rule path
--                                expose, and the MCP door binds a caller-supplied status
--   messages.status              default 'logged'    (000023); message_handler writes sent, failed,
--                                delivered; sms.rs writes held/canceled for the compliance path and
--                                the inbound path writes received
--
-- `messages` carries the widest set because this app has three write paths into it (console,
-- provider delivery receipts, SMS compliance). The CHECK is the closed set of states the code can
-- produce; anything else is a bug and should fail loudly at the write instead of becoming an
-- invisible row.
--
-- NOT VALID then VALIDATE: a NOT VALID constraint is added without scanning the table and then
-- validated, so a future large table does not hold a lock for the whole check. All four tables are
-- measured EMPTY today (0 rows each), so validation cannot fail on legacy data; if a legacy value
-- ever appears, this file fails loudly at validate time rather than silently accepting it.

ALTER TABLE coreswift_push_queue
  DROP CONSTRAINT IF EXISTS coreswift_push_queue_status_check;
ALTER TABLE coreswift_push_queue
  ADD CONSTRAINT coreswift_push_queue_status_check
  CHECK (status IN ('pending','sending','sent','failed','cancelled')) NOT VALID;
ALTER TABLE coreswift_push_queue VALIDATE CONSTRAINT coreswift_push_queue_status_check;

ALTER TABLE feedback
  DROP CONSTRAINT IF EXISTS feedback_status_check;
ALTER TABLE feedback
  ADD CONSTRAINT feedback_status_check
  CHECK (status IN ('open','new','resolved','closed','ignored')) NOT VALID;
ALTER TABLE feedback VALIDATE CONSTRAINT feedback_status_check;

ALTER TABLE follow_ups
  DROP CONSTRAINT IF EXISTS follow_ups_status_check;
ALTER TABLE follow_ups
  ADD CONSTRAINT follow_ups_status_check
  CHECK (status IN ('pending','completed','cancelled','canceled','rescheduled','skipped')) NOT VALID;
ALTER TABLE follow_ups VALIDATE CONSTRAINT follow_ups_status_check;

ALTER TABLE messages
  DROP CONSTRAINT IF EXISTS messages_status_check;
ALTER TABLE messages
  ADD CONSTRAINT messages_status_check
  CHECK (status IN ('logged','queued','sending','sent','delivered','failed','received',
                    'held','withheld','canceled','cancelled','undelivered')) NOT VALID;
ALTER TABLE messages VALIDATE CONSTRAINT messages_status_check;
