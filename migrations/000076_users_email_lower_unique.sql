-- ONE EMAIL = ONE ACCOUNT, case-insensitively (kanban t_e739b596, David 2026-12-06).
--
-- `users_email_key` is UNIQUE on the RAW string, so `marcusjreed@uberip.com` and
-- `MarcusJReed@Uberip.com` were two different logins — and the signup doors only *checked* for a
-- duplicate before writing (a fast path both racing signups pass). The index below is the real,
-- atomic backstop: one address, one account, whatever the case.
--
-- Duplicate check FIRST, out loud: if the table already holds two rows that differ only by case,
-- this migration RAISES with the list instead of failing anonymously inside the index build
-- (which would surface in the boot log as a bare "could not create unique index" with no names).
-- A raise is deliberate: a silent skip would leave the app running with no guarantee at all.
-- Measured on the live DB the day this shipped: 10 users, 10 distinct lower(email), 0 duplicates.
DO $$
DECLARE
    dupe_list text;
BEGIN
    SELECT string_agg(format('%s (x%s)', d.email, d.n), '; ')
      INTO dupe_list
      FROM (
            SELECT lower(email) AS email, count(*) AS n
              FROM users
             GROUP BY 1
            HAVING count(*) > 1
           ) d;

    IF dupe_list IS NOT NULL THEN
        RAISE EXCEPTION
            'users_email_lower_key NOT created — users already holds case-insensitive duplicates: %',
            dupe_list;
    END IF;
END $$;

-- Idempotent: this runner replays every migration file on each boot with no ledger.
CREATE UNIQUE INDEX IF NOT EXISTS users_email_lower_key ON users (lower(email));

-- The old case-sensitive index still earns its place (it is what `users_email_key` the CONSTRAINT
-- throws, and a lookup by the exact stored value is still a btree hit), but the case-insensitive
-- login lookup (`WHERE lower(email) = $1`, every auth door) now has an index that matches it.
