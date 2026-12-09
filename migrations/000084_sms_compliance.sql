-- 000084 — SMS compliance: the carrier-grade layer this app owns for the whole fleet
-- (card t_6f1e1587).
--
-- WHY THIS APP
--   MissedCall Respondr is the fleet's only app that actually SENDS a text. Every other app
--   (CoreSwift playbooks, FunnelSwift, IncentiveSwift, …) calls THIS app's send endpoint instead of
--   a carrier API, so the consent record, the STOP/HELP/START keywords, the first-message footer,
--   quiet hours, the SHAFT copy filter and the 10DLC registration gate live here once.
--
-- WHAT WAS MISSING (measured 2026-12-08, before this file)
--   * `src/compliance.rs` handled EMAIL unsubscribe only. The inbound webhook wrote nothing for an
--     inbound TEXT at all: Twilio's `SmsSid` fell through to the voice arm and was acked with empty
--     TwiML, and Telnyx `message.received` was treated as a delivery-status event with no id to
--     match. A STOP therefore changed nothing, and the next campaign texted the person again.
--   * `contacts` / `leads` carried no opt-in record: no `sms_opt_in`, no timestamp, no provenance.
--   * There was no place to hold a text that arrives outside the quiet window, no way to cancel the
--     pending steps of a sequence when someone replies STOP, and no 10DLC status per workspace.
--
-- THE SHAPE
--   * Opt-in provenance on the two person tables (`form|checkout|import|manual|keyword`).
--   * `sms_suppression` — the OPT-OUT LIST, keyed by (tenant, normalized phone) and NOT by contact,
--     because a person who texts STOP may have no contact row at all, and because a suppression must
--     survive that contact row being deleted. This table is the authority the send gate asks.
--   * `sms_keyword_event` — one row per inbound keyword, the audit trail quoted when someone asks
--     "when did this number opt out, and what did we answer".
--   * `sms_send_queue` — the HELD/queued arm: a text outside quiet hours is parked with a
--     `release_at`, and a STOP cancels every parked row for that number (that is the "halt the
--     sequence" promise, expressed as data rather than as a promise).
--   * `sms_10dlc_registration` — per-tenant brand registration with its validation verdict; SMS stays
--     SIMULATED (refused with a sentence) until the row says VERIFIED.
--
-- IDEMPOTENT: ADD COLUMN IF NOT EXISTS / CREATE TABLE IF NOT EXISTS / guarded constraint blocks, so
-- the from-zero harness and a re-run on live both settle. Tenant tables carry the tenant_id FK
-- (fleet rule, card t_71f03ee1) and the RLS enable+force+policy this app applies to every tenant
-- table (migration 000081), because 000081's loop had already run before these tables existed.

-- ---------------------------------------------------------------------------------------------
-- 1. OPT-IN PROVENANCE on every person row
-- ---------------------------------------------------------------------------------------------
ALTER TABLE contacts
    ADD COLUMN IF NOT EXISTS sms_opt_in boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS sms_opt_in_at timestamptz,
    ADD COLUMN IF NOT EXISTS sms_opt_in_source text,
    ADD COLUMN IF NOT EXISTS has_received_first_sms boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS timezone text;

ALTER TABLE leads
    ADD COLUMN IF NOT EXISTS sms_opt_in boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS sms_opt_in_at timestamptz,
    ADD COLUMN IF NOT EXISTS sms_opt_in_source text,
    ADD COLUMN IF NOT EXISTS has_received_first_sms boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS timezone text;

-- The four doors the card names, plus `keyword` for a person who opted back IN by texting START
-- (that is a real provenance and recording it as `manual` would be a lie in the audit row).
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'contacts_sms_opt_in_source_check') THEN
        ALTER TABLE contacts ADD CONSTRAINT contacts_sms_opt_in_source_check
            CHECK (sms_opt_in_source IS NULL
                   OR sms_opt_in_source IN ('form', 'checkout', 'import', 'manual', 'keyword'));
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'leads_sms_opt_in_source_check') THEN
        ALTER TABLE leads ADD CONSTRAINT leads_sms_opt_in_source_check
            CHECK (sms_opt_in_source IS NULL
                   OR sms_opt_in_source IN ('form', 'checkout', 'import', 'manual', 'keyword'));
    END IF;
END
$$;

-- ---------------------------------------------------------------------------------------------
-- 2. THE OPT-OUT LIST — per workspace + normalized phone, contact row not required
-- ---------------------------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS sms_suppression (
    tenant_id        uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    -- Digits only, last 11 max (E.164 without the '+'), so "(813) 555-0101" and "+18135550101"
    -- are ONE row. Written and read only through `crate::sms::normalize_phone`.
    phone_normalized text NOT NULL,
    opted_out        boolean NOT NULL DEFAULT true,
    -- 'stop_keyword' | 'start_keyword' | 'manual'
    reason           text NOT NULL DEFAULT 'stop_keyword',
    first_opt_out_at timestamptz NOT NULL DEFAULT now(),
    last_event_at    timestamptz NOT NULL DEFAULT now(),
    -- Arch-gate H2: every tenant table carries created_at.
    created_at       timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, phone_normalized)
);

-- Idempotent for a database where the row above already exists (an interrupted apply): the CREATE
-- TABLE IF NOT EXISTS above cannot add a column to an existing table.
ALTER TABLE sms_suppression ADD COLUMN IF NOT EXISTS created_at timestamptz NOT NULL DEFAULT now();

CREATE INDEX IF NOT EXISTS sms_suppression_opted_out_idx
    ON sms_suppression (tenant_id, phone_normalized) WHERE opted_out;

-- ---------------------------------------------------------------------------------------------
-- 3. KEYWORD AUDIT — one row per inbound STOP / HELP / START / other
-- ---------------------------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS sms_keyword_event (
    id                  uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id           uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    phone_normalized    text NOT NULL,
    from_number         text NOT NULL,
    to_number           text NOT NULL,
    -- the keyword as the carrier delivered it ('stop', 'start', 'help', or NULL for ordinary text)
    keyword             text,
    -- 'opt_out' | 'opt_in' | 'help' | 'inbox' | 'duplicate_stop'
    action              text NOT NULL,
    provider            text,
    provider_message_id text,
    confirmation_sent   boolean NOT NULL DEFAULT false,
    note                text,
    created_at          timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS sms_keyword_event_tenant_phone_idx
    ON sms_keyword_event (tenant_id, phone_normalized, created_at DESC);

-- ---------------------------------------------------------------------------------------------
-- 4. THE HOLD QUEUE — quiet hours, sequence steps, and the halt-on-STOP record
-- ---------------------------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS sms_send_queue (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id     uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    to_number     text NOT NULL,
    -- digits only, so STOP can cancel a parked row whatever formatting the sender used
    phone_normalized text NOT NULL,
    from_number   text,
    body          text NOT NULL,
    source_app    text,
    template_key  text,
    sequence_id   text,
    node_id       text,
    -- held   : waiting for the quiet-hours window to open (release_at)
    -- sent   : handed to the provider (message_id names the messages row)
    -- skipped: never sent for a compliance reason (hold_reason says which) — the sequence continues
    -- canceled: the recipient replied STOP (or the sequence was retired) before delivery
    -- refused: the 10DLC gate or the copy filter said no; nothing was attempted
    status        text NOT NULL DEFAULT 'held'
                  CHECK (status IN ('held', 'sent', 'skipped', 'canceled', 'refused', 'failed')),
    hold_reason   text,
    release_at    timestamptz,
    attempts      integer NOT NULL DEFAULT 0,
    message_id    uuid,
    last_error    text,
    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now()
);

-- Arch-gate D1: an index on a tenant table must LEAD with tenant_id. Dropped and recreated rather
-- than `IF NOT EXISTS` so a database where an earlier draft of this file created the old shape
-- converges on the rule instead of keeping it.
DROP INDEX IF EXISTS sms_send_queue_due_idx;
CREATE INDEX IF NOT EXISTS sms_send_queue_due_idx
    ON sms_send_queue (tenant_id, release_at) WHERE status = 'held';
CREATE INDEX IF NOT EXISTS sms_send_queue_phone_idx
    ON sms_send_queue (tenant_id, phone_normalized) WHERE status = 'held';

-- ---------------------------------------------------------------------------------------------
-- 5. 10DLC / BRAND REGISTRATION per workspace
-- ---------------------------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS sms_10dlc_registration (
    tenant_id          uuid PRIMARY KEY REFERENCES tenants (id) ON DELETE CASCADE,
    legal_business_name text,
    business_address    text,
    ein                 text,
    website             text,
    privacy_policy_url  text,
    opt_in_proof_url    text,
    -- 2-3 sample messages (an array of strings); each must carry the brand name and the STOP line.
    -- `text[]`, not jsonb: the arch gate allows jsonb only on `*_version.body` / `integration_config`,
    -- and this is a plain list of strings read and written as a list.
    sample_messages     text[] NOT NULL DEFAULT '{}',
    -- 'telnyx' | 'twilio' — which carrier account the workspace registers with (BYOK)
    provider            text,
    -- UNVERIFIED starts as SIMULATED. Only VERIFIED lets a text leave.
    brand_status        text NOT NULL DEFAULT 'UNVERIFIED'
                        CHECK (brand_status IN ('UNVERIFIED', 'PENDING', 'VERIFIED', 'REJECTED')),
    brand_score         integer,
    daily_cap           integer,
    rejection_reason    text,
    submitted_at        timestamptz,
    last_checked_at     timestamptz,
    -- Arch-gate H2: every tenant table carries created_at.
    created_at          timestamptz NOT NULL DEFAULT now(),
    updated_at          timestamptz NOT NULL DEFAULT now()
);

-- Idempotent for a database where the table above already exists (an interrupted apply).
ALTER TABLE sms_10dlc_registration ADD COLUMN IF NOT EXISTS created_at timestamptz NOT NULL DEFAULT now();

-- An interrupted apply of an earlier draft of THIS file created `sample_messages` as jsonb. The
-- table is created by this file, so no row can predate it — drop and re-add rather than hand-parse
-- jsonb into an array (PostgreSQL forbids a subquery in a transform expression).
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM information_schema.columns
                WHERE table_schema = 'public'
                  AND table_name = 'sms_10dlc_registration'
                  AND column_name = 'sample_messages'
                  AND data_type = 'jsonb') THEN
        ALTER TABLE sms_10dlc_registration DROP COLUMN sample_messages;
        ALTER TABLE sms_10dlc_registration
            ADD COLUMN sample_messages text[] NOT NULL DEFAULT '{}';
    END IF;
END
$$;

-- ---------------------------------------------------------------------------------------------
-- 6. MESSAGES: what the fleet API recorded about a send
-- ---------------------------------------------------------------------------------------------
ALTER TABLE messages
    ADD COLUMN IF NOT EXISTS source_app text,
    ADD COLUMN IF NOT EXISTS template_key text,
    ADD COLUMN IF NOT EXISTS sequence_id text,
    ADD COLUMN IF NOT EXISTS node_id text,
    -- true when this app appended the first-message "Reply STOP to opt out" line
    ADD COLUMN IF NOT EXISTS footer_added boolean NOT NULL DEFAULT false,
    -- true when the business name had to be appended to satisfy AT&T's identification rule
    ADD COLUMN IF NOT EXISTS business_name_added boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS hold_until timestamptz;

-- ---------------------------------------------------------------------------------------------
-- 7. RLS on the four new tenant tables (000081's loop predates them)
-- ---------------------------------------------------------------------------------------------
DO $$
DECLARE
    t text;
    n int := 0;
BEGIN
    FOR t IN
        SELECT c.relname
          FROM pg_class c
          JOIN pg_namespace ns ON ns.oid = c.relnamespace
         WHERE ns.nspname = 'public'
           AND c.relkind = 'r'
           AND c.relname IN ('sms_suppression', 'sms_keyword_event', 'sms_send_queue',
                             'sms_10dlc_registration')
    LOOP
        EXECUTE format('ALTER TABLE public.%I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE public.%I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('DROP POLICY IF EXISTS tenant_isolation ON public.%I', t);
        EXECUTE format(
            $fmt$CREATE POLICY tenant_isolation ON public.%I
                    FOR ALL
                    USING (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
                           OR current_setting('app.service', true) = 'on')
                    WITH CHECK (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
                           OR current_setting('app.service', true) = 'on')$fmt$, t);
        n := n + 1;
    END LOOP;
    RAISE NOTICE 'sms compliance: % tenant table(s) now ENABLE + FORCE with the tenant_isolation policy', n;
END
$$;

COMMENT ON TABLE sms_suppression IS
    'Carrier-grade SMS opt-out list, per workspace + normalized phone. The authority every send gate asks before a text leaves (card t_6f1e1587).';
COMMENT ON TABLE sms_keyword_event IS
    'One row per inbound SMS keyword (STOP/HELP/START/other) with the action taken and whether a carrier confirmation was sent (card t_6f1e1587).';
COMMENT ON TABLE sms_send_queue IS
    'Texts held outside quiet hours or parked as sequence steps; a STOP cancels every held row for that number (card t_6f1e1587).';
COMMENT ON TABLE sms_10dlc_registration IS
    'Per-workspace 10DLC brand registration and validation verdict. SMS stays simulated until brand_status = VERIFIED (card t_6f1e1587).';
