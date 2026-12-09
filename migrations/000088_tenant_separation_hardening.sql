-- 000088_tenant_separation_hardening.sql
-- TENANT SEPARATION, second pass — kanban t_3d474a65 (fleet rule: enforced on ALL apps).
--
-- WHAT WAS ALREADY TRUE when this file was written (measured live 2026-12-09 09:40 ET):
--   * the app role is `app_mcr`: rolsuper=false, rolbypassrls=false, owns 0 tables — the card's
--     "connects as a SUPERUSER with BYPASSRLS" premise was stale (000081 shipped the split);
--   * 63 tables carried tenant_id with ENABLE + FORCE ROW LEVEL SECURITY and the fleet policy;
--   * the read/write/service arms of scripts/arch/cross-tenant-rls-test.sh already PASSED.
--
-- WHAT THIS FILE FIXES — the three things that still failed the card's acceptance:
--
--   (1) FAIL CLOSED. The three onboarding tables carried a second SELECT policy,
--       `platform_default_read USING (tenant_id IS NULL)`, with NO scope requirement. A connection
--       with neither app.tenant_id nor app.service therefore saw 9 rows (1 form + 1 version + 7
--       questions) — the acceptance arm "a request with no tenant set -> 0 rows" FAILED. The
--       platform defaults are still readable by any DECLARED scope (a tenant request reads them,
--       the service scope reads everything), but an undeclared connection now sees nothing.
--
--   (2) TENANT TABLES WITH NO tenant_id. Ten tables hold tenant data (or tenant-addressable data)
--       and had no tenant_id column at all, so RLS could not apply to them: any tenant-scoped
--       query on them returned EVERY tenant's rows. Measured rows at 2026-12-09 09:45 ET:
--         account_erasures 1, checkout_sessions 4, contact_field_values 0, email_changes 0,
--         email_send_log 1698 (1683 unattributable — operator/test sends, see below),
--         list_leads 0, password_resets 1, private_email_message_labels 0, ticket_messages 0,
--         user_avatars 0.
--       Each gets tenant_id, a backfill from its parent row, an index, ENABLE + FORCE RLS and the
--       fleet policy. NOT NULL is applied ONLY where it cannot break a legitimate writer:
--         NOT NULL — contact_field_values, email_changes, list_leads,
--                    private_email_message_labels, user_avatars and account_erasures (generated
--                    from erased_tenant_id, which is already NOT NULL);
--         NULLABLE — password_resets (the forgot-password route is PUBLIC -> service scope),
--                    ticket_messages (a pre-tenant public ticket), checkout_sessions (provider
--                    webhooks), email_send_log (system sends + 1683 historical rows with no user
--                    to attribute them to). A NULL row is invisible to every tenant scope — it is
--                    reachable only by the service scope, exactly like tickets.tenant_id (000080).
--
--   (3) WRITE ATTRIBUTION. Every INSERT in the codebase omits tenant_id (the columns did not
--       exist), and several writers legitimately run in the service scope (MCP door, provider
--       webhooks, cron). Rather than edit ten Rust call sites, each new column gets
--           DEFAULT nullif(current_setting('app.tenant_id', true), '')::uuid
--       plus a BEFORE INSERT trigger that derives the tenant from the row's parent when the
--       default produced NULL. A tenant-scoped insert is therefore attributed to the caller, and a
--       service-scoped insert is attributed to the parent row's owner instead of being lost.
--
--   The exemption registry `tenant_isolation_exempt` records every remaining table that has no
--   tenant_id and WHY. `src/db.rs::assert_tenant_isolation` reads it at boot and refuses to serve
--   if a table is neither tenant-scoped nor registered.
--
-- Idempotent: every statement is IF NOT EXISTS / DROP … IF EXISTS, so a re-run settles. sqlx runs
-- this file inside its own transaction; there is deliberately no BEGIN/COMMIT here.

-- ---------------------------------------------------------------------------------------------
-- 1. THE EXEMPTION REGISTRY (boot gate input — the app role cannot read or write it)
-- ---------------------------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS tenant_isolation_exempt (
    table_name text PRIMARY KEY,
    reason     text NOT NULL
);
COMMENT ON TABLE tenant_isolation_exempt IS
    'Tables that deliberately carry NO tenant_id (platform-global config, the tenant root, pre-auth '
    'ledgers, ops artifacts). Read by src/db.rs::assert_tenant_isolation at boot; a public table '
    'that is neither tenant-scoped nor listed here stops the process from serving.';

REVOKE ALL ON tenant_isolation_exempt FROM PUBLIC;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_mcr') THEN
        EXECUTE 'REVOKE ALL ON tenant_isolation_exempt FROM app_mcr';
    END IF;
END $$;

INSERT INTO tenant_isolation_exempt (table_name, reason) VALUES
    ('_sqlx_migrations',            'sqlx ledger — infrastructure, no tenant'),
    ('tenants',                     'the tenant root itself; its id IS the tenant'),
    ('tenant_isolation_exempt',     'this registry — owner-only, revoked from the app role'),
    ('plans',                       'platform pricing catalogue, shared by all tenants'),
    ('feature_limits',              'platform plan limits, keyed by plan'),
    ('admin_settings',              'platform-admin settings (one row per key)'),
    ('available_providers',         'platform provider catalogue'),
    ('payment_providers',           'platform payment credentials (admin surface only)'),
    ('integration_provider_presets','platform preset catalogue'),
    ('telnyx_config',               'platform SMS provider config, one row'),
    ('twilio_config',               'platform SMS provider config, one row'),
    ('login_attempts',              'pre-auth lockout ledger — the tenant is not known yet'),
    ('payment_webhook_events',      'provider webhooks arrive with no tenant context; tenant is resolved later'),
    ('orphaned_rows',               'ops quarantine report (A2/M7), not customer data'),
    ('email_templates',             'platform email wording; GET/POST /api/v1/email-templates is admin-surface only'),
    ('erasure_billing_retention',   'billing-retention ledger keyed by erased_tenant_id, kept after the tenant is gone')
ON CONFLICT (table_name) DO UPDATE SET reason = EXCLUDED.reason;

-- ---------------------------------------------------------------------------------------------
-- 2. FAIL CLOSED — platform defaults are readable by a DECLARED scope only
-- ---------------------------------------------------------------------------------------------
-- The three columns are NULLABLE by design (a NULL tenant_id IS the platform-default row), so the
-- boot gate requires the reason to be stated on the column.
COMMENT ON COLUMN onboarding_forms.tenant_id IS
    'Nullable by design: NULL is the platform-default form every workspace reads until it has one '
    'of its own (000087). Readable by any declared scope, writable only by the owning tenant or the '
    'service scope (000088).';
COMMENT ON COLUMN onboarding_form_versions.tenant_id IS
    'Nullable by design: a platform-default form''s versions carry NULL. Readable by any declared '
    'scope, writable only by the owning tenant or the service scope (000088).';
COMMENT ON COLUMN onboarding_questions.tenant_id IS
    'Nullable by design: questions of the platform-default form carry NULL. Readable by any '
    'declared scope, writable only by the owning tenant or the service scope (000088).';

DO $$
DECLARE
    t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['onboarding_forms', 'onboarding_form_versions', 'onboarding_questions']
    LOOP
        EXECUTE format('DROP POLICY IF EXISTS platform_default_read ON public.%I', t);
        EXECUTE format(
            $fmt$CREATE POLICY platform_default_read ON public.%I
                    FOR SELECT
                    USING (tenant_id IS NULL
                           AND (nullif(current_setting('app.tenant_id', true), '')::uuid IS NOT NULL
                                OR current_setting('app.service', true) = 'on'))$fmt$, t);
    END LOOP;
END $$;

-- ---------------------------------------------------------------------------------------------
-- 3. WRITE ATTRIBUTION — derive the tenant from the parent row when the default produced NULL
-- ---------------------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION public.parent_tenant_cmp(parent_tbl text, row_id uuid, tenant uuid)
RETURNS text
LANGUAGE plpgsql
STABLE
SECURITY DEFINER
SET search_path = public, pg_temp
AS $$
DECLARE
    pt   uuid;
    seen boolean;
BEGIN
    EXECUTE format('SELECT tenant_id, true FROM public.%I WHERE id = $1', parent_tbl)
       INTO pt, seen USING row_id;
    IF NOT COALESCE(seen, false) THEN
        RETURN 'missing';
    END IF;
    IF pt IS NULL THEN
        RETURN 'null';
    END IF;
    RETURN CASE WHEN pt = tenant THEN 'same' ELSE 'other' END;
END;
$$;
COMMENT ON FUNCTION public.parent_tenant_cmp(text, uuid, uuid) IS
    'same|other|null|missing for a parent row, read with the OWNER''s rights so RLS cannot hide the '
    'parent from the check (measured on the probe DB: an invoker-rights lookup saw nothing under '
    'tenant A, so a cross-tenant insert was accepted and re-labelled). Returns a verdict, never '
    'another tenant''s uuid.';
REVOKE ALL ON FUNCTION public.parent_tenant_cmp(text, uuid, uuid) FROM PUBLIC;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_mcr') THEN
        EXECUTE 'GRANT EXECUTE ON FUNCTION public.parent_tenant_cmp(text, uuid, uuid) TO app_mcr';
    END IF;
END $$;

CREATE OR REPLACE FUNCTION public.fill_tenant_from_parent()
RETURNS trigger
LANGUAGE plpgsql
AS $$
DECLARE
    parent_tbl text := TG_ARGV[0];
    fk_col     text := TG_ARGV[1];
    fk_val     uuid;
    derived    uuid;
    verdict    text;
BEGIN
    fk_val := (to_jsonb(NEW) ->> fk_col)::uuid;
    IF NEW.tenant_id IS NULL THEN
        -- A service-scoped writer that passed no tenant: take the parent's.
        IF fk_val IS NOT NULL THEN
            EXECUTE format('SELECT tenant_id FROM public.%I WHERE id = $1', parent_tbl)
               INTO derived USING fk_val;
        END IF;
        NEW.tenant_id := derived;
    ELSIF fk_val IS NOT NULL THEN
        -- The column DEFAULT stamps the caller's scope. A row whose parent belongs to a DIFFERENT
        -- tenant must not be accepted wearing this tenant's label — refuse it the way the policy
        -- refuses a foreign row.
        verdict := public.parent_tenant_cmp(parent_tbl, fk_val, NEW.tenant_id);
        IF verdict = 'other' THEN
            RAISE EXCEPTION 'cross-tenant write refused: %.% names a parent of another tenant',
                TG_TABLE_NAME, fk_col USING ERRCODE = '42501';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;
COMMENT ON FUNCTION public.fill_tenant_from_parent() IS
    'BEFORE INSERT/UPDATE: when tenant_id is NULL (a service-scoped writer that did not pass one), '
    'copy it from the parent row named in TG_ARGV[0] via the FK column in TG_ARGV[1]; when it is set '
    'but the parent belongs to another tenant, refuse the write (42501). Tenant-scoped inserts carry '
    'the caller''s tenant through the column DEFAULT.';

-- ---------------------------------------------------------------------------------------------
-- 4. account_erasures — the tenant is the erased tenant, by definition
-- ---------------------------------------------------------------------------------------------
ALTER TABLE account_erasures ADD COLUMN IF NOT EXISTS tenant_id uuid
    GENERATED ALWAYS AS (erased_tenant_id) STORED;
-- The generation expression cannot yield NULL (erased_tenant_id is NOT NULL), but ADD COLUMN does
-- not inherit the flag, so state it: the boot gate requires tenant_id NOT NULL on every tenant table.
ALTER TABLE account_erasures ALTER COLUMN tenant_id SET NOT NULL;
COMMENT ON COLUMN account_erasures.tenant_id IS
    'Generated from erased_tenant_id (NOT NULL): an erasure record belongs to the tenant it erased.';

-- ---------------------------------------------------------------------------------------------
-- 5. THE TEN TABLES — tenant_id, backfill, index, FK, FORCE RLS, policy, insert trigger
-- ---------------------------------------------------------------------------------------------
DO $$
DECLARE
    tbl      text;
    nulls    bigint;
    have_fk  boolean;
    tables   text[] := ARRAY['account_erasures', 'checkout_sessions', 'contact_field_values',
                             'email_changes', 'email_send_log', 'list_leads', 'password_resets',
                             'private_email_message_labels', 'ticket_messages', 'user_avatars'];
    hot      jsonb := '{
        "account_erasures":            {"cols": "tenant_id",              "parent": null,                 "fk": null},
        "checkout_sessions":           {"cols": "tenant_id, provider_session_id", "parent": "users",      "fk": "user_id"},
        "contact_field_values":        {"cols": "tenant_id, contact_id",  "parent": "contacts",           "fk": "contact_id"},
        "email_changes":               {"cols": "tenant_id, user_id",     "parent": "users",              "fk": "user_id"},
        "email_send_log":              {"cols": "tenant_id, created_at DESC", "parent": null,             "fk": null},
        "list_leads":                  {"cols": "tenant_id, list_id",     "parent": "lists",              "fk": "list_id"},
        "password_resets":             {"cols": "tenant_id, user_id",     "parent": "users",              "fk": "user_id"},
        "private_email_message_labels":{"cols": "tenant_id, message_id",  "parent": "private_email_messages", "fk": "message_id"},
        "ticket_messages":             {"cols": "tenant_id, ticket_id",   "parent": "tickets",            "fk": "ticket_id"},
        "user_avatars":                {"cols": "tenant_id, user_id",     "parent": "users",              "fk": "user_id"}
    }'::jsonb;
    must_not_null text[] := ARRAY['account_erasures', 'contact_field_values', 'email_changes',
                                  'list_leads', 'private_email_message_labels', 'user_avatars'];
BEGIN
    FOREACH tbl IN ARRAY tables
    LOOP

        -- 5a. the column (account_erasures already has it, generated)
        IF tbl <> 'account_erasures' THEN
            EXECUTE format('ALTER TABLE public.%I ADD COLUMN IF NOT EXISTS tenant_id uuid', tbl);
            EXECUTE format(
                'ALTER TABLE public.%I ALTER COLUMN tenant_id SET DEFAULT '
                'nullif(current_setting(''app.tenant_id'', true), '''')::uuid', tbl);
        END IF;

        -- 5b. backfill from the parent row (or, for the send log, from the recipient's account)
        IF (hot -> tbl ->> 'parent') IS NOT NULL THEN
            EXECUTE format(
                'UPDATE public.%I c SET tenant_id = p.tenant_id FROM public.%I p '
                'WHERE c.%I = p.id AND c.tenant_id IS NULL',
                tbl, hot -> tbl ->> 'parent', hot -> tbl ->> 'fk');
        END IF;
        IF tbl = 'email_send_log' THEN
            UPDATE email_send_log l
               SET tenant_id = u.tenant_id
              FROM users u
             WHERE l.tenant_id IS NULL
               AND lower(u.email) = lower(l.to_email)
               AND (SELECT count(*) FROM users u2 WHERE lower(u2.email) = lower(l.to_email)) = 1;
        END IF;

        -- 5c. index on the hot path
        EXECUTE format('CREATE INDEX IF NOT EXISTS %I ON public.%I (%s)',
                       tbl || '_tenant_idx', tbl, hot -> tbl ->> 'cols');

        -- 5d. FK to the tenant root (NOT VALID + VALIDATE, the 000082 pattern). NOT for
        -- account_erasures: an erasure record exists BECAUSE the tenant is gone, so the FK could
        -- never validate (measured live: its one row names a deleted tenant).
        IF tbl <> 'account_erasures' THEN
            SELECT EXISTS (
                SELECT 1 FROM pg_constraint
                 WHERE conname = tbl || '_tenant_fk' AND conrelid = ('public.' || quote_ident(tbl))::regclass
            ) INTO have_fk;
            IF NOT have_fk THEN
                EXECUTE format(
                    'ALTER TABLE public.%I ADD CONSTRAINT %I FOREIGN KEY (tenant_id) '
                    'REFERENCES tenants (id) ON DELETE CASCADE NOT VALID', tbl, tbl || '_tenant_fk');
            END IF;
            EXECUTE format('ALTER TABLE public.%I VALIDATE CONSTRAINT %I', tbl, tbl || '_tenant_fk');
        END IF;

        -- 5e. ENABLE + FORCE RLS with the fleet policy
        EXECUTE format('ALTER TABLE public.%I ENABLE ROW LEVEL SECURITY', tbl);
        EXECUTE format('ALTER TABLE public.%I FORCE ROW LEVEL SECURITY', tbl);
        EXECUTE format('DROP POLICY IF EXISTS tenant_isolation ON public.%I', tbl);
        EXECUTE format(
            $fmt$CREATE POLICY tenant_isolation ON public.%I
                    FOR ALL
                    USING (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
                           OR current_setting('app.service', true) = 'on')
                    WITH CHECK (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
                           OR current_setting('app.service', true) = 'on')$fmt$, tbl);

        -- 5f. insert-time attribution from the parent
        IF (hot -> tbl ->> 'parent') IS NOT NULL THEN
            EXECUTE format('DROP TRIGGER IF EXISTS fill_tenant ON public.%I', tbl);
            EXECUTE format(
                'CREATE TRIGGER fill_tenant BEFORE INSERT OR UPDATE ON public.%I FOR EACH ROW '
                'EXECUTE FUNCTION public.fill_tenant_from_parent(%L, %L)',
                tbl, hot -> tbl ->> 'parent', hot -> tbl ->> 'fk');
        END IF;

        -- 5g. NOT NULL only where no legitimate writer can produce NULL
        IF tbl = ANY(must_not_null) AND tbl <> 'account_erasures' THEN
            EXECUTE format('SELECT count(*) FROM public.%I WHERE tenant_id IS NULL', tbl) INTO nulls;
            IF nulls = 0 THEN
                EXECUTE format('ALTER TABLE public.%I ALTER COLUMN tenant_id SET NOT NULL', tbl);
            ELSE
                EXECUTE format(
                    'INSERT INTO orphaned_rows (table_name, row_id, reason) '
                    'SELECT %L, id, %L FROM public.%I WHERE tenant_id IS NULL ON CONFLICT DO NOTHING',
                    tbl,
                    'tenant_id NULL at 000088; left nullable because the row could not be attributed. '
                    'NULL rows are invisible to every tenant scope (service scope only).',
                    tbl);
            END IF;
        END IF;
    END LOOP;
END $$;

COMMENT ON COLUMN password_resets.tenant_id IS
    'Nullable by design: the forgot-password route is PUBLIC, so the insert runs in the service '
    'scope with no tenant (000088). A NULL row is invisible to tenants; reset lookup runs in the '
    'service scope.';
COMMENT ON COLUMN ticket_messages.tenant_id IS
    'Nullable by design: a pre-tenant public ticket (tickets.tenant_id NULL, 000080) has messages '
    'with no tenant. NULL rows are service-scope only.';
COMMENT ON COLUMN checkout_sessions.tenant_id IS
    'Nullable by design: provider webhooks run in the service scope and may create/update a session '
    'before a tenant can be resolved; the insert trigger derives it from user_id when it can.';
COMMENT ON COLUMN email_send_log.tenant_id IS
    'Nullable by design: system/operator sends have no tenant, and 1683 historical rows match no '
    'user. Tenant-scoped reads (the Email panel log) now see only their own sends.';

-- ---------------------------------------------------------------------------------------------
-- 6. SELF-CHECK — this file must leave every tenant table forced, policied, and indexed
-- ---------------------------------------------------------------------------------------------
DO $$
DECLARE
    bad text;
BEGIN
    SELECT string_agg(c.relname, ', ') INTO bad
      FROM pg_class c
      JOIN pg_namespace n ON n.oid = c.relnamespace
     WHERE n.nspname = 'public'
       AND c.relkind = 'r'
       AND EXISTS (SELECT 1 FROM information_schema.columns ic
                    WHERE ic.table_schema = 'public' AND ic.table_name = c.relname
                      AND ic.column_name = 'tenant_id')
       AND (NOT c.relrowsecurity
            OR NOT c.relforcerowsecurity
            OR NOT EXISTS (SELECT 1 FROM pg_policy p WHERE p.polrelid = c.oid));
    IF bad IS NOT NULL THEN
        RAISE EXCEPTION '000088 self-check: tenant table(s) without FORCE RLS + policy: %', bad;
    END IF;
END $$;
