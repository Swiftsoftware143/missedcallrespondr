-- 000133_spam_shield.sql — Spam Shield add-on. Additive only: no existing table is touched.
-- Everything ships OFF: operator_released = false AND mode = 'off'.
-- jsonb-exception: spam_shield_calls.machine — the pure state-machine snapshot (opaque flow state, not tenant config)

CREATE TABLE spam_shield_settings (
    tenant_id          text PRIMARY KEY,
    operator_released  boolean NOT NULL DEFAULT false,        -- SwiftImpact flips this, never the owner
    mode               text NOT NULL DEFAULT 'off' CHECK (mode IN ('off','observe','live')),
    strictness         text NOT NULL DEFAULT 'standard' CHECK (strictness IN ('gentle','standard','strict')),
    greeting           text CHECK (char_length(greeting) <= 300),
    voice              text NOT NULL DEFAULT 'Telnyx.KokoroTTS.af',
    owner_ring_secs    integer NOT NULL DEFAULT 20 CHECK (owner_ring_secs BETWEEN 10 AND 40),
    monthly_minute_cap integer NOT NULL DEFAULT 400 CHECK (monthly_minute_cap BETWEEN 0 AND 100000),
    timezone           text NOT NULL DEFAULT 'America/New_York',
    emergency_words    text[] NOT NULL DEFAULT '{}',
    trusted_words      text[] NOT NULL DEFAULT '{}',
    transcript_days    integer NOT NULL DEFAULT 30 CHECK (transcript_days BETWEEN 1 AND 365),
    created_at         timestamptz NOT NULL DEFAULT now(),
    updated_at         timestamptz NOT NULL DEFAULT now()
);

-- Allowlist + blocklist in one table, so a number can never be on both.
-- tenant_id '__global__' + list 'known_spam' is the shared, read-only reputation list.
CREATE TABLE spam_shield_numbers (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id   text NOT NULL,
    number      text NOT NULL,
    list        text NOT NULL CHECK (list IN ('allow','block','known_spam')),
    label       text,
    source      text NOT NULL DEFAULT 'owner' CHECK (source IN ('owner','feedback','coreswift','import')),
    strikes     integer NOT NULL DEFAULT 0,
    verified_id boolean NOT NULL DEFAULT false,               -- marked spam on a call with validated A attestation
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (tenant_id, number)
);

CREATE TABLE spam_shield_calls (
    id               uuid PRIMARY KEY,
    tenant_id        text NOT NULL,
    call_session_id  text NOT NULL,
    caller_leg       text NOT NULL,
    connection_id    text NOT NULL,
    caller_number    text,                                    -- NULL = caller ID withheld
    business_number  text NOT NULL,
    business_name    text NOT NULL,
    forward_number   text NOT NULL,
    attestation      text,                                    -- A | B | C, or 'A+' when an A signature validated
    decision         text NOT NULL,                           -- ring_through | screen | screen_hard | reject
    risk             integer NOT NULL DEFAULT 0,
    phase            text NOT NULL,
    machine          jsonb NOT NULL,
    deadline         timestamptz,
    outcome          text,                                    -- see OUTCOMES in docs/DESIGN.md
    caller_name      text,
    reason           text,
    transcript       text,
    emergency        boolean NOT NULL DEFAULT false,
    feedback         text CHECK (feedback IN ('spam','real')),
    feedback_at      timestamptz,
    text_back        text NOT NULL DEFAULT 'none' CHECK (text_back IN ('none','pending','sent','failed')),
    lead             text NOT NULL DEFAULT 'none' CHECK (lead IN ('none','pending','sent','failed')),
    notify           text NOT NULL DEFAULT 'none' CHECK (notify IN ('none','pending','sent','failed')),
    followup_tries   integer NOT NULL DEFAULT 0,
    followup_lease   timestamptz,
    screen_seconds   integer NOT NULL DEFAULT 0,
    created_at       timestamptz NOT NULL DEFAULT now(),
    started_at       timestamptz NOT NULL DEFAULT now(),
    ended_at         timestamptz,
    UNIQUE (tenant_id, call_session_id)
);
CREATE INDEX spam_shield_calls_recent   ON spam_shield_calls (tenant_id, started_at DESC);
CREATE INDEX spam_shield_calls_caller   ON spam_shield_calls (tenant_id, caller_number, started_at DESC);
CREATE INDEX spam_shield_calls_leg      ON spam_shield_calls (tenant_id, caller_leg);
CREATE INDEX spam_shield_calls_deadline ON spam_shield_calls (tenant_id, deadline) WHERE deadline IS NOT NULL;
CREATE INDEX spam_shield_calls_followup ON spam_shield_calls (tenant_id, ended_at)
    WHERE 'pending' IN (text_back, lead, notify) OR 'failed' IN (text_back, lead, notify);

-- Why each call was treated the way it was. Append-only.
CREATE TABLE spam_shield_decisions (
    id         uuid PRIMARY KEY,
    tenant_id  text NOT NULL,
    call_id    uuid NOT NULL REFERENCES spam_shield_calls(id) ON DELETE CASCADE,
    stage      text NOT NULL,                                 -- pre_answer | conversation | owner_feedback
    decision   text NOT NULL,
    score      integer NOT NULL DEFAULT 0,
    reasons    text[] NOT NULL DEFAULT '{}',
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX spam_shield_decisions_call ON spam_shield_decisions (tenant_id, call_id);

-- Webhook de-duplication (Telnyx retries).
CREATE TABLE spam_shield_events (
    tenant_id  text NOT NULL,
    event_id   text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, event_id)
);

CREATE TABLE spam_shield_monthly (
    tenant_id        text NOT NULL,
    month            date NOT NULL,
    total_calls      integer NOT NULL DEFAULT 0,
    known_passed     integer NOT NULL DEFAULT 0,
    spam_blocked     integer NOT NULL DEFAULT 0,
    real_passed      integer NOT NULL DEFAULT 0,
    missed_recovered integer NOT NULL DEFAULT 0,
    unclear          integer NOT NULL DEFAULT 0,
    owner_overrides  integer NOT NULL DEFAULT 0,
    screen_seconds   integer NOT NULL DEFAULT 0,
    created_at       timestamptz NOT NULL DEFAULT now(),
    updated_at       timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, month)
);

DO $$
DECLARE t text;
BEGIN
  FOREACH t IN ARRAY ARRAY['spam_shield_settings','spam_shield_numbers','spam_shield_calls',
                           'spam_shield_decisions','spam_shield_events','spam_shield_monthly'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
    EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', t);
    EXECUTE format($p$CREATE POLICY tenant_isolation ON %I
        USING (tenant_id = current_setting('app.tenant_id', true) OR current_setting('app.service', true) = 'on')
        WITH CHECK (tenant_id = current_setting('app.tenant_id', true) OR current_setting('app.service', true) = 'on')$p$, t);
    EXECUTE format('GRANT SELECT, INSERT, UPDATE, DELETE ON %I TO app_mcr', t);
  END LOOP;
END $$;
