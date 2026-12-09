-- 000089_tenant_id_rename.sql
-- ONE NAME FOR THE TENANT COLUMN — kanban t_6a8c7713 (fleet rename, CEO sign-off bus seq 4921).
--
-- Two columns in this app still carried a second spelling of "the tenant":
--   * checkout_sessions.account_id  (uuid NOT NULL) — the real owner of a checkout row;
--   * email_templates.aid           (uuid, NULL on 4/4 rows) — a per-tenant override slot that
--                                     NOTHING has written since t_1774cee3 (the create path binds
--                                     NULL on purpose), used only as the "fleet default" marker.
--
-- MEASURED BEFORE WRITING THIS (live, 2026-12-09 18:10 UTC):
--   checkout_sessions 4 rows — account_id set on all 4, tenant_id NULL on all 4. The empty
--   tenant_id was added by 000088 (backfill from `users` found no parent: these 4 rows are probe
--   rows whose users/tenants no longer exist), together with an FK and an RLS policy that key on it.
--   email_templates 4 rows — aid NULL on all 4; no tenant_id column; the table is registered in
--   `tenant_isolation_exempt` ("platform email wording; admin-surface only").
--
-- WHAT THIS FILE DOES — and the one place it does NOT rename, with the reason:
--
--   1. checkout_sessions: account_id -> tenant_id. A rename is impossible while 000088's empty
--      tenant_id exists, so that column is retired first (it holds no value: asserted below), then
--      the rename lands with the invariants the fleet expects on a tenant column: NOT NULL, the
--      app.tenant_id DEFAULT 000088 used, the tenants FK (NOT VALID — the 4 pre-existing rows name
--      tenants that no longer exist and must not be rewritten or deleted to satisfy a constraint),
--      an index leading with tenant_id, and the fleet tenant_isolation policy. The policy has to be
--      dropped before the column it references and recreated after, or Postgres takes it out with
--      the column. NO ROW IS WRITTEN: the retired column was empty and the surviving values are
--      already correct.
--
--   2. email_templates.aid: RETIRED, not renamed. A nullable tenant_id here is the wrong end state
--      for this app, measured in two places:
--        * arch audit rule A1 (tenant_id nullable) is a HIGH finding and `arch-gate.sh` refuses a
--          NEW one — a nullable tenant_id could only ship by raising the ratchet;
--        * the boot gate `db::assert_tenant_isolation` demands ENABLE+FORCE RLS on any table that
--          carries tenant_id, and the fleet policy would then hide the 4 platform-default rows
--          (tenant_id NULL) from every tenant scope — `email::lookup_db_template` would stop
--          finding the welcome/credentials templates that go out to real customers.
--      The column carries NO information today (4/4 NULL, no writer sets it non-NULL) and the
--      guard below refuses to drop it if that ever stops being true. The "fleet default" semantics
--      stay where they already live: `is_default`. The unique index is recreated on
--      `(template_type) WHERE is_default = true` — the SAME constraint (at most one fleet default
--      per type), because `COALESCE(aid, nil)` was a constant inside a partial index that already
--      pinned `aid IS NULL`.
--
--   3. erasure: `erase_tenant` (000064) walks `information_schema.columns … column_name =
--      'tenant_id'`, so it never saw `account_id` — a closing tenant's checkout rows survived the
--      purge. After this file they are inside the walk. The function itself needs no edit; the
--      coverage is proven in the clone rehearsal by erasing a seeded tenant and reading back zero
--      checkout rows.

-- ---------------------------------------------------------------------------------------------
-- 0. GUARDS — refuse to destroy information. These run first, on the live database, and RAISE
--    (aborting the whole migration, which sqlx applies in one transaction) if the premises above
--    are no longer true.
-- ---------------------------------------------------------------------------------------------
DO $$
DECLARE
    v_bad bigint;
BEGIN
    SELECT count(*) INTO v_bad FROM email_templates WHERE aid IS NOT NULL;
    IF v_bad > 0 THEN
        RAISE EXCEPTION
            'email_templates.aid carries % non-NULL row(s): retiring the column would lose them. '
            'Migrate those rows to a tenant-scoped design first; this file must not drop data.', v_bad;
    END IF;

    SELECT count(*) INTO v_bad FROM checkout_sessions WHERE tenant_id IS NOT NULL;
    IF v_bad > 0 THEN
        RAISE EXCEPTION
            'checkout_sessions.tenant_id carries % value(s), so it is not the empty column 000088 '
            'left behind: MERGE the two columns instead of retiring one. This migration assumed it '
            'was empty and would destroy those values.', v_bad;
    END IF;
END $$;

-- ---------------------------------------------------------------------------------------------
-- 1. email_templates — retire the vestigial `aid` (guard above proved it is NULL on every row)
-- ---------------------------------------------------------------------------------------------
-- Dropping the column takes the partial unique index with it (its WHERE clause names the column).
ALTER TABLE email_templates DROP COLUMN aid;

CREATE UNIQUE INDEX idx_email_templates_unique
    ON email_templates (template_type)
    WHERE is_default = true;

COMMENT ON INDEX idx_email_templates_unique IS
    'At most ONE fleet-default template per template_type (kanban t_6a8c7713). Replaces the '
    '(template_type, COALESCE(aid,nil), is_default) WHERE aid IS NULL AND is_default index: with '
    'aid retired, the COALESCE key part was a constant and the partial predicate already fixed '
    'is_default = true.';

COMMENT ON COLUMN email_templates.is_default IS
    'true = this row is the platform default for its template_type, readable by every tenant. The '
    '4 platform rows carry no tenant (this table is admin-surface only and is registered in '
    'tenant_isolation_exempt). Before t_6a8c7713 the same fact was ALSO encoded as email_templates.aid '
    'IS NULL, a column no code ever wrote; it is now encoded here alone.';

-- ---------------------------------------------------------------------------------------------
-- 2. checkout_sessions — the real rename (account_id -> tenant_id)
-- ---------------------------------------------------------------------------------------------
-- The RLS policy references tenant_id, so it must be dropped explicitly: dropping the column with
-- the policy still in place is either an error or (with CASCADE) a silent policy removal.
DROP POLICY IF EXISTS tenant_isolation ON checkout_sessions;

-- Retire 000088's empty tenant_id. Its FK (checkout_sessions_tenant_fk) and its index
-- (checkout_sessions_tenant_idx) are dropped with it; both are recreated below on the real column.
ALTER TABLE checkout_sessions DROP COLUMN tenant_id;

ALTER TABLE checkout_sessions RENAME COLUMN account_id TO tenant_id;

ALTER INDEX idx_checkout_sessions_account_id RENAME TO idx_checkout_sessions_tenant_id;

-- 000088's tenant-leading index, back on the column that now holds the owner. The webhook lookup
-- (provider_session_id + provider_type, service scope) keeps idx_checkout_sessions_provider_session.
CREATE INDEX checkout_sessions_tenant_idx
    ON checkout_sessions (tenant_id, provider_session_id);

-- Every invariant 000088 put on its (empty) column, now on the real one. The DEFAULT keeps the
-- fail-closed behaviour for any writer that omits the column: it derives the scope the request
-- already declared, and stays NULL (invisible to every tenant) when no scope is declared.
ALTER TABLE checkout_sessions
    ALTER COLUMN tenant_id SET DEFAULT nullif(current_setting('app.tenant_id', true), '')::uuid;

ALTER TABLE checkout_sessions ALTER COLUMN tenant_id SET NOT NULL;

-- NOT VALID on purpose: the 4 rows that predate this file name tenants that no longer exist.
-- Validating would either fail the migration or force an UPDATE/DELETE of customer rows — both
-- are forbidden by the card. NOT VALID still enforces the FK (and its ON DELETE CASCADE, which the
-- erasure path relies on) for every row written from now on.
ALTER TABLE checkout_sessions
    ADD CONSTRAINT checkout_sessions_tenant_fk
    FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON DELETE CASCADE NOT VALID;

CREATE POLICY tenant_isolation ON checkout_sessions
    FOR ALL
    USING (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on')
    WITH CHECK (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on');

ALTER TABLE checkout_sessions ENABLE ROW LEVEL SECURITY;
ALTER TABLE checkout_sessions FORCE ROW LEVEL SECURITY;

COMMENT ON COLUMN checkout_sessions.tenant_id IS
    'The tenant that owns this checkout (was account_id, renamed by t_6a8c7713). NOT NULL: a row '
    'with no owner is a row no scope can see, which is how 000088 lost 4 live rows. The FK is NOT '
    'VALID because those 4 pre-existing rows reference tenants that no longer exist; it is enforced '
    'for every row written from now on.';

-- ---------------------------------------------------------------------------------------------
-- 3. Verification — the migration is not done because it ran; it is done because the catalog and
--    the data say so. Any failure here aborts the transaction.
-- ---------------------------------------------------------------------------------------------
DO $$
DECLARE
    v_left bigint;
    v_null bigint;
    v_pol  bigint;
BEGIN
    SELECT count(*) INTO v_left
      FROM information_schema.columns
     WHERE table_schema = 'public'
       AND table_name IN ('checkout_sessions', 'email_templates')
       AND column_name IN ('aid', 'account_id');
    IF v_left > 0 THEN
        RAISE EXCEPTION 'legacy column name(s) still present on checkout_sessions/email_templates';
    END IF;

    SELECT count(*) INTO v_null FROM checkout_sessions WHERE tenant_id IS NULL;
    IF v_null > 0 THEN
        RAISE EXCEPTION 'checkout_sessions.tenant_id is NULL on % row(s) after the rename', v_null;
    END IF;

    SELECT count(*) INTO v_pol
      FROM pg_policy p JOIN pg_class c ON c.oid = p.polrelid
     WHERE c.relname = 'checkout_sessions' AND p.polname = 'tenant_isolation';
    IF v_pol <> 1 THEN
        RAISE EXCEPTION 'checkout_sessions is missing its tenant_isolation policy after the rename';
    END IF;
END $$;
