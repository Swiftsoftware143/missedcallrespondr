-- 000087 — the onboarding questionnaire, as DATA the workspace admin owns (card t_62537e2a).
--
-- WHY
--   The questions a new MissedCall Respondr workspace must answer (business name, the line we
--   answer, opening hours, where missed-call alerts go, the SMS opt-in attestation) were implied by
--   the signup form and by nothing else. An operator could not add a question, could not mark one
--   required, could not retire one, and a new question meant a code change and a deploy. The card's
--   rule is the fleet rule: NOTHING HARD-CODED — the admin edits the questions in the console and
--   the customer wizard follows, with no deploy.
--
-- THE MODEL (data, never code)
--   * `onboarding_forms` — one row per workspace, or a PLATFORM-DEFAULT row (`tenant_id IS NULL`)
--     that every workspace without its own form reads. The default is seed data in this migration,
--     not code.
--   * `onboarding_form_versions` — an explicit version ladder. Publishing is a state change
--     ('draft' -> 'published', the previous published row -> 'archived'), never an edit in place,
--     so a workspace that answered version 2 keeps version 2's questions and answers for ever.
--   * `onboarding_questions` — the editable rows: key, label, help text, type, options, required,
--     position (order), validation (jsonb), conditional (`show_if`: question key + operator +
--     value), maps_to (which merge token the answer fills), is_active.
--   * `onboarding_answers` — one row per (workspace, form version, question key). The form version
--     id is stored, so changing the form NEVER rewrites history.
--   * `onboarding_submissions` — whether this workspace finished a given version, and when.
--
-- REQUIRED = THE MINIMUM TO GO LIVE. The seeded default marks five questions required (the same
-- minimum the card names) and the two optional ones — a booking link, and the "preferred days"
-- fallback that only shows when there is no booking link — never block completion.
--
-- IDEMPOTENT: CREATE TABLE/INDEX IF NOT EXISTS, seeded rows ON CONFLICT DO NOTHING, and the RLS
-- block is a loop with DROP POLICY IF EXISTS, so the from-zero harness and a re-run on live both
-- settle. Tenant tables carry the tenant_id FK (fleet rule) and this app's ENABLE + FORCE RLS
-- policy. The platform-default rows (tenant_id IS NULL) are readable by every workspace through a
-- second, SELECT-only policy; every write still needs the owning tenant or the service scope.

-- ---------------------------------------------------------------------------------------------
-- 1. THE FORM (one per workspace, or the platform default)
-- ---------------------------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS onboarding_forms (
    id         uuid PRIMARY KEY,
    -- NULL = the platform-default form every workspace reads until it has one of its own.
    tenant_id  uuid REFERENCES tenants (id) ON DELETE CASCADE,
    name       text NOT NULL DEFAULT 'Business onboarding',
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

-- Exactly one form per workspace, and exactly one platform default.
CREATE UNIQUE INDEX IF NOT EXISTS onboarding_forms_tenant_key
    ON onboarding_forms (tenant_id) WHERE tenant_id IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS onboarding_forms_one_default
    ON onboarding_forms ((true)) WHERE tenant_id IS NULL;

-- ---------------------------------------------------------------------------------------------
-- 2. THE VERSION LADDER (publishing is explicit; history is immutable)
-- ---------------------------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS onboarding_form_versions (
    id           uuid PRIMARY KEY,
    form_id      uuid NOT NULL REFERENCES onboarding_forms (id) ON DELETE CASCADE,
    -- Denormalised from the form so every table on this ladder carries the same tenant key the
    -- fleet's RLS policy reads. NULL for a platform-default form's versions.
    tenant_id    uuid REFERENCES tenants (id) ON DELETE CASCADE,
    version      integer NOT NULL,
    status       text NOT NULL DEFAULT 'draft'
                 CHECK (status IN ('draft', 'published', 'archived')),
    published_at timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT onboarding_form_versions_number_positive CHECK (version > 0),
    CONSTRAINT onboarding_form_versions_form_version_key UNIQUE (form_id, version)
);

-- One live version per form. The publisher archives the previous one in the same transaction.
CREATE UNIQUE INDEX IF NOT EXISTS onboarding_form_versions_one_published
    ON onboarding_form_versions (form_id) WHERE status = 'published';

-- ---------------------------------------------------------------------------------------------
-- 3. THE QUESTIONS (everything the admin can edit)
-- ---------------------------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS onboarding_questions (
    id               uuid PRIMARY KEY,
    form_version_id  uuid NOT NULL REFERENCES onboarding_form_versions (id) ON DELETE CASCADE,
    tenant_id        uuid REFERENCES tenants (id) ON DELETE CASCADE,
    -- The stable machine key: merge tokens, conditional references and MCP tools all use it.
    key              text NOT NULL,
    label            text NOT NULL,
    help_text        text,
    -- text | textarea | url | phone | email | number | select | multiselect | toggle | hours
    type             text NOT NULL DEFAULT 'text',
    options          jsonb NOT NULL DEFAULT '[]'::jsonb,
    required         boolean NOT NULL DEFAULT false,
    -- 0-based order inside the version. Reordering rewrites this column, nothing else.
    position         integer NOT NULL DEFAULT 0,
    -- { "regex": "…", "message": "…", "min": n, "max": n }
    validation       jsonb,
    -- { "question_key": "booking_link", "operator": "is_empty", "value": null }
    -- operators: is_empty | is_not_empty | equals | not_equals | contains | is_true | is_false
    conditional      jsonb,
    -- The merge token this answer fills, e.g. business.name / business.phone / business.hours.
    maps_to          text,
    is_active        boolean NOT NULL DEFAULT true,
    created_at       timestamptz NOT NULL DEFAULT now(),
    updated_at       timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT onboarding_questions_key_nonempty CHECK (length(btrim(key)) > 0),
    CONSTRAINT onboarding_questions_type_check CHECK (type IN (
        'text', 'textarea', 'url', 'phone', 'email', 'number', 'select', 'multiselect',
        'toggle', 'hours'
    )),
    CONSTRAINT onboarding_questions_version_key_key UNIQUE (form_version_id, key)
);

CREATE INDEX IF NOT EXISTS onboarding_questions_version_order
    ON onboarding_questions (form_version_id, position, created_at);

-- ---------------------------------------------------------------------------------------------
-- 4. THE ANSWERS (per workspace, per form version — history is never rewritten)
-- ---------------------------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS onboarding_answers (
    id              uuid PRIMARY KEY,
    tenant_id       uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    form_version_id uuid NOT NULL REFERENCES onboarding_form_versions (id) ON DELETE CASCADE,
    question_id     uuid REFERENCES onboarding_questions (id) ON DELETE SET NULL,
    question_key    text NOT NULL,
    -- Copied at answer time so the merge-token mapping is history too, not a live join that a later
    -- edit could silently change.
    maps_to         text,
    value           jsonb,
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT onboarding_answers_one_per_question UNIQUE (tenant_id, form_version_id, question_key)
);

CREATE INDEX IF NOT EXISTS onboarding_answers_tenant
    ON onboarding_answers (tenant_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS onboarding_submissions (
    tenant_id       uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    form_version_id uuid NOT NULL REFERENCES onboarding_form_versions (id) ON DELETE CASCADE,
    completed_at    timestamptz,
    updated_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, form_version_id)
);

-- ---------------------------------------------------------------------------------------------
-- 5. THE PLATFORM-DEFAULT FORM (seed DATA — the card's five required questions + two optional)
-- ---------------------------------------------------------------------------------------------
INSERT INTO onboarding_forms (id, tenant_id, name)
VALUES ('0f0f0f0f-0000-4000-8000-000000000001', NULL, 'Business onboarding')
ON CONFLICT DO NOTHING;

INSERT INTO onboarding_form_versions (id, form_id, tenant_id, version, status, published_at)
VALUES ('0f0f0f0f-0000-4000-8000-000000000002',
        '0f0f0f0f-0000-4000-8000-000000000001',
        NULL, 1, 'published', now())
ON CONFLICT DO NOTHING;

INSERT INTO onboarding_questions
    (id, form_version_id, tenant_id, key, label, help_text, type, options, required, position,
     validation, conditional, maps_to, is_active)
VALUES
    ('0f0f0f0f-0000-4000-8000-000000000101',
     '0f0f0f0f-0000-4000-8000-000000000002', NULL,
     'business_name', 'Business name',
     'The name your callers see, and the name we use when we text them back.',
     'text', '[]'::jsonb, true, 0,
     '{"min": 2, "max": 120}'::jsonb, NULL, 'business.name', true),
    ('0f0f0f0f-0000-4000-8000-000000000102',
     '0f0f0f0f-0000-4000-8000-000000000002', NULL,
     'business_phone', 'Business phone number',
     'The number customers call. This is the line MissedCall answers and texts back from.',
     'phone', '[]'::jsonb, true, 1,
     '{"min": 7, "max": 15}'::jsonb, NULL, 'business.phone', true),
    ('0f0f0f0f-0000-4000-8000-000000000103',
     '0f0f0f0f-0000-4000-8000-000000000002', NULL,
     'business_hours', 'Opening hours',
     'For example: Mon-Fri 9am-5pm, Sat 9am-1pm. We quote this to callers and in your texts.',
     'hours', '[]'::jsonb, true, 2,
     '{"min": 2, "max": 160}'::jsonb, NULL, 'business.hours', true),
    ('0f0f0f0f-0000-4000-8000-000000000104',
     '0f0f0f0f-0000-4000-8000-000000000002', NULL,
     'owner_alert_number', 'Where should missed-call alerts go?',
     'The mobile number that receives a text every time a call is missed.',
     'phone', '[]'::jsonb, true, 3,
     '{"min": 7, "max": 15}'::jsonb, NULL, 'business.owner_alert_number', true),
    ('0f0f0f0f-0000-4000-8000-000000000105',
     '0f0f0f0f-0000-4000-8000-000000000002', NULL,
     'sms_opt_in', 'Text alerts and caller replies',
     'I confirm this business wants to send and receive operational texts through MissedCall Respondr, and that the owner alert number above belongs to the business.',
     'toggle', '[]'::jsonb, true, 4,
     NULL, NULL, 'business.sms_opt_in', true),
    ('0f0f0f0f-0000-4000-8000-000000000106',
     '0f0f0f0f-0000-4000-8000-000000000002', NULL,
     'booking_link', 'Online booking link (optional)',
     'If you have a booking page, callers are sent straight to it. Leave it blank and we ask them for their preferred days instead.',
     'url', '[]'::jsonb, false, 5,
     '{"regex": "^https?://", "message": "Enter a full web address starting with http:// or https://"}'::jsonb,
     NULL, 'business.booking_link', true),
    ('0f0f0f0f-0000-4000-8000-000000000107',
     '0f0f0f0f-0000-4000-8000-000000000002', NULL,
     'preferred_days', 'Preferred days for bookings',
     'Only asked when there is no booking link: tell callers which days you can take appointments.',
     'text', '[]'::jsonb, false, 6,
     '{"max": 160}'::jsonb,
     '{"question_key": "booking_link", "operator": "is_empty", "value": null}'::jsonb,
     'business.preferred_days', true)
ON CONFLICT DO NOTHING;

-- ---------------------------------------------------------------------------------------------
-- 6. RLS — ENABLE + FORCE with the fleet's tenant policy, plus a SELECT-only policy that makes the
--    platform-default rows readable by every workspace (writes still need the tenant or service
--    scope). Runs AFTER the seed so the seed never needs a GUC.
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
           AND c.relname IN ('onboarding_forms', 'onboarding_form_versions',
                             'onboarding_questions', 'onboarding_answers',
                             'onboarding_submissions')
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
        -- The platform-default form, its versions and its questions are shared seed data: every
        -- workspace may READ them, nobody may write them outside the service scope.
        IF t IN ('onboarding_forms', 'onboarding_form_versions', 'onboarding_questions') THEN
            EXECUTE format('DROP POLICY IF EXISTS platform_default_read ON public.%I', t);
            EXECUTE format(
                $fmt$CREATE POLICY platform_default_read ON public.%I
                        FOR SELECT
                        USING (tenant_id IS NULL)$fmt$, t);
        END IF;
        n := n + 1;
    END LOOP;
    RAISE NOTICE 'onboarding questionnaire: % table(s) now ENABLE + FORCE with tenant_isolation', n;
END
$$;

COMMENT ON TABLE onboarding_forms IS
    'The onboarding questionnaire definition: one row per workspace, or the platform default (tenant_id IS NULL) every workspace reads until it has its own (card t_62537e2a).';
COMMENT ON TABLE onboarding_form_versions IS
    'Explicit publish ladder. A workspace keeps the version it answered, so editing the form never rewrites history (card t_62537e2a).';
COMMENT ON TABLE onboarding_questions IS
    'Admin-editable onboarding questions: key, label, type, options, required, order, validation, conditional show_if and the merge token each answer fills. Nothing about the questionnaire is hard-coded (card t_62537e2a).';
COMMENT ON TABLE onboarding_answers IS
    'One answer per workspace + form version + question key, with the version id kept so a form change never rewrites stored answers (card t_62537e2a).';
COMMENT ON TABLE onboarding_submissions IS
    'Whether a workspace completed a given onboarding form version, and when (card t_62537e2a).';
