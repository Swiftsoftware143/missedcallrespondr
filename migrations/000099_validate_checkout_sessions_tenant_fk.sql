-- 000099_validate_checkout_sessions_tenant_fk.sql — close the NOT VALID loophole on
-- checkout_sessions (card t_8b51331b).
--
-- WHAT THIS FILE CHANGES
--   checkout_sessions_tenant_fk (tenant_id -> tenants.id, ON DELETE CASCADE) was declared
--   NOT VALID on purpose by 000089_tenant_id_rename.sql: 4 pre-existing rows named tenants that no
--   longer existed, and the card that shipped the rename refused to rewrite or delete customer rows
--   to satisfy a constraint. NOT VALID checks every NEW write but keeps `convalidated = false` — so a
--   pg_dump carries `ADD CONSTRAINT ... NOT VALID`, a restore never proves the referents, and the
--   "4 rows that predate this file" became a permanent exemption nobody was tracking. That is the
--   loophole this file removes: the constraint must be VALID, not merely present.
--
-- WHY IT IS SAFE TO DO NOW (measured, 2026-12-10)
--   The 4 legacy rows are GONE. Provenance was recovered instead of guessed, and is recorded on card
--   t_8b51331b: at 02:36:49 EST (07:36:49Z) a scheduled cron session in the swiftsoftware-ceo profile
--   ran, as the superuser role `swift`, the statement
--       delete from checkout_sessions s
--        where not exists (select 1 from tenants t where t.id = s.tenant_id)
--          and s.metadata->>'purchase_url' like 'https://example.com/%'
--        returning id;
--   and it returned exactly 4 ids (a7220300-e94a-4943-a381-7aa050718f8b, a70174c6-f508-44d6-b323-
--   f1473662ef61, ca226352-9b4d-40c8-8d41-3c51d03aee77, 49669fba-3fea-4275-bc26-8246300a32a3).
--   They were synthetic probe payment sessions (metadata.purchase_url = https://example.com/...), not
--   customer data, and src/ still contains no DELETE path for this table. The DELETE was unlogged
--   (log_statement = none) and authorised by no migration — the reason it is written down here is so
--   the next reader does not have to re-derive it from WAL forensics.
--
-- WHAT THE CONSTRAINT NOW MEANS
--   VALID = every existing row names a live tenant AND pg_dump | psql can rebuild it, so a restore of
--   this database can no longer come back silently WITHOUT the foreign key (the failure mode the
--   fleet guard fk-orphan-watch exists to prevent). New writes were already rejected before this file.
--
-- IDEMPOTENT: the loop validates only constraints whose convalidated is false, so a re-run is a no-op
-- on a database that is already clean. No BEGIN/COMMIT: sqlx owns the batch.
--
-- FAIL-CLOSED, DELIBERATELY (this is the one place the 000082 self-heal idiom is NOT reused): 000082
-- turns a foreign_key_violation into a WARNING so a dirty database can still boot. That WARNING is
-- exactly the state this file exists to end, so a residual orphan ABORTS the boot with a message that
-- names the constraint and the remedy. A database that cannot satisfy its own tenant FK must be fixed,
-- not served.

DO $validate_fks$
DECLARE
    r         record;
    remaining int := 0;
BEGIN
    FOR r IN
        SELECT c.conname
          FROM pg_constraint c
         WHERE c.conrelid = 'public.checkout_sessions'::regclass
           AND c.contype = 'f'
           AND NOT c.convalidated
         ORDER BY c.conname
    LOOP
        BEGIN
            EXECUTE format('ALTER TABLE public.checkout_sessions VALIDATE CONSTRAINT %I', r.conname);
            RAISE NOTICE 'checkout_sessions.% VALIDATED: every existing row names a live parent', r.conname;
        EXCEPTION WHEN foreign_key_violation THEN
            RAISE EXCEPTION
                'checkout_sessions.% still carries orphan child rows. This file FINISHES the constraint '
                'instead of tolerating it (card t_8b51331b): dispose of the offending rows — they are '
                'synthetic probe rows, and the disposal must be recorded on a card, never run as an '
                'ad-hoc DELETE against a live table — then redeploy.', r.conname;
        END;
    END LOOP;

    SELECT count(*) INTO remaining
      FROM pg_constraint c
     WHERE c.conrelid = 'public.checkout_sessions'::regclass
       AND c.contype = 'f'
       AND NOT c.convalidated;

    IF remaining > 0 THEN
        RAISE EXCEPTION
            'checkout_sessions still has % foreign key(s) that are NOT VALID after this migration', remaining;
    END IF;
END
$validate_fks$;

-- A constraint that says nothing about why it is trustworthy rots back into folklore. This comment is
-- part of the schema, so it travels in the dump and shows up in \d+ on any restored copy.
COMMENT ON CONSTRAINT checkout_sessions_tenant_fk ON public.checkout_sessions IS
    'tenant_id -> tenants(id) ON DELETE CASCADE, VALID since 000099 (card t_8b51331b). 000089 shipped it NOT VALID because 4 probe rows named dead tenants; those rows were deleted 2026-12-10 02:36:49 EST by a swiftsoftware-ceo cron session (provenance on t_8b51331b) and the constraint was then validated, so a pg_dump|psql restore rebuilds it enforced.';
