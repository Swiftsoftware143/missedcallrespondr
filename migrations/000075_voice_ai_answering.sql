-- 000075_voice_ai_answering.sql
--
-- VOICE AI ANSWERING with appointment booking (kanban t_8f1d000a, David 2026-12-02).
-- An inbound call on a number whose workspace has voice AI switched on is ANSWERED by a spoken
-- voice that qualifies the caller with the workspace's own questions and books a calendar event
-- from the caller's spoken day/time. Nothing here sends a live call: the provider credential
-- (Telnyx) is on David's hold, so this schema only holds the CONFIG the answer flow reads and the
-- per-call conversation STATE the flow writes, and the flow itself is proven against a signed
-- webhook replay (see handlers/voice_ai.rs tests), not a live call.
--
-- EVERY STATEMENT IS IDEMPOTENT. `run_migrations` replays every file in this directory on each
-- boot with no ledger (measured 2026-11-28), so a non-idempotent statement here crash-loops the
-- container: ADD COLUMN IF NOT EXISTS / CREATE ... IF NOT EXISTS / UPDATE only.

-- 1. One config row per tenant. `enabled` is the workspace's own switch; a workspace that has not
--    switched it on keeps the existing answer-only flow unchanged. `questions` is a JSON array of
--    the qualification questions the voice asks in order (empty = book straight from the slot).
CREATE TABLE IF NOT EXISTS voice_ai_config (
    id UUID PRIMARY KEY,
    tenant_id UUID NOT NULL UNIQUE REFERENCES tenants(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL DEFAULT false,
    greeting TEXT NOT NULL DEFAULT 'Thanks for calling. To book an appointment, tell me what you need and a day and time that works.',
    voice TEXT NOT NULL DEFAULT 'female',
    questions JSONB NOT NULL DEFAULT '[]'::jsonb,
    appointment_duration_mins INTEGER NOT NULL DEFAULT 60,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- 2. One conversation row per live voice-AI call, keyed by the provider's call-control id so the
--    gather.ended event that follows the answer finds the SAME row and advances it. `collected`
--    holds the answers keyed by the question index + the raw slot text, so a booking that fails
--    can be retried and every booked event records what the caller actually said.
CREATE TABLE IF NOT EXISTS voice_ai_sessions (
    id UUID PRIMARY KEY,
    tenant_id UUID NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    call_id UUID REFERENCES inbound_calls(id) ON DELETE CASCADE,
    call_control_id TEXT NOT NULL,
    caller_number TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL DEFAULT 'questioning',
    question_index INTEGER NOT NULL DEFAULT 0,
    collected JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_voice_ai_sessions_control ON voice_ai_sessions (call_control_id);
CREATE INDEX IF NOT EXISTS idx_voice_ai_sessions_tenant ON voice_ai_sessions (tenant_id);
