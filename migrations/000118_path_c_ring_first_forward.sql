-- 000118_path_c_ring_first_forward.sql — Path C: ring the owner FIRST, text back only on a real miss
-- (kanban t_e57bb1c3, David 2026-12-22).
--
-- WHY. David's ruling: the Telnyx DID (407) 467-4021 is reassigned to MissedCall Respondr and
-- should first ring his Google Voice line (407) 735-6487 for ~20 seconds; the caller only gets
-- the text-back when nobody answered. Today the webhook answers on the first ring and runs intake
-- (credit + inbound_calls + response rules -> SMS) immediately, so there is no window to answer.
--
-- MODEL. Per NUMBER, because the behaviour is a property of the DID's routing, not of the fleet:
--   phone_numbers.forward_number         E.164 number to ring first (NULL/empty = today's behaviour)
--   phone_numbers.ring_timeout_seconds   how long the forward leg rings before the miss is declared
--                                        (5..60, default 20 — keeps Google Voice voicemail from
--                                        picking up and keeps the caller from waiting forever)
--
-- `pending_call_routings` is the in-flight state of ONE call that is ringing its forward number:
-- the inbound leg (call_control_id) is parked unanswered, the dial leg carries a client_state
-- marker naming the parent so the two legs' webhooks can be correlated. It is written ONLY by the
-- Telnyx webhook receiver (service scope). A row left in 'ringing' is harmless: the Telnyx
-- timeout ends the dial leg and the hang-up arm settles it.
--
-- IDEMPOTENT: ADD COLUMN IF NOT EXISTS / CREATE TABLE IF NOT EXISTS / guarded constraint.

ALTER TABLE phone_numbers
    ADD COLUMN IF NOT EXISTS forward_number text,
    ADD COLUMN IF NOT EXISTS ring_timeout_seconds integer NOT NULL DEFAULT 20;

DO $$ BEGIN
    ALTER TABLE phone_numbers
        ADD CONSTRAINT phone_numbers_ring_timeout_seconds_range
        CHECK (ring_timeout_seconds BETWEEN 5 AND 60);
EXCEPTION WHEN duplicate_object THEN NULL; END $$;

CREATE TABLE IF NOT EXISTS pending_call_routings (
    -- The INBOUND caller leg — the call the caller is on.
    call_control_id      text PRIMARY KEY,
    tenant_id            uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    caller_number        text NOT NULL,
    called_number        text NOT NULL,
    caller_name          text,
    forward_number       text NOT NULL,
    -- The outbound leg Telnyx dialled to `forward_number` (known from the dial answer and/or the
    -- dial-leg webhook). NULL until the dial was accepted.
    dial_call_control_id text,
    -- ringing   -> inbound leg parked, forward leg dialling; answer = miss, hang-up = caller gave up
    -- bridged   -> the forward leg answered and the two legs were bridged (the owner took the call)
    -- missed    -> the forward leg gave up without an answer; intake + text-back ran
    -- cancelled  -> the caller hung up while the forward leg was still ringing
    -- completed  -> a bridged call ended (bookkeeping only)
    state                text NOT NULL DEFAULT 'ringing',
    deadline             timestamptz NOT NULL,
    created_at           timestamptz NOT NULL DEFAULT now(),
    updated_at           timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT pending_call_routings_state_check
        CHECK (state IN ('ringing', 'bridged', 'missed', 'cancelled', 'completed'))
);

CREATE INDEX IF NOT EXISTS idx_pending_call_routings_dial
    ON pending_call_routings (dial_call_control_id);

ALTER TABLE pending_call_routings ENABLE ROW LEVEL SECURITY;
ALTER TABLE pending_call_routings FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS tenant_isolation ON pending_call_routings;
CREATE POLICY tenant_isolation ON pending_call_routings
    FOR ALL
    USING (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on')
    WITH CHECK (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on');

COMMENT ON TABLE pending_call_routings IS
    'In-flight Path C routing state for ONE inbound call (kanban t_e57bb1c3): the inbound leg is '
    'parked unanswered while `forward_number` rings. Written by the Telnyx webhook receiver only. '
    'Tenant table under the standard tenant_isolation policy (migrations/000118).';
COMMENT ON COLUMN phone_numbers.forward_number IS
    'Path C (kanban t_e57bb1c3): E.164 number rung FIRST for inbound calls to this DID (David''s '
    'Google Voice line). NULL/empty = answer on the first ring (the pre-Path-C behaviour).';
COMMENT ON COLUMN phone_numbers.ring_timeout_seconds IS
    'Path C: seconds the forward_number leg rings before the call is declared a miss (5..60, '
    'default 20). Only meaningful when forward_number is set.';
