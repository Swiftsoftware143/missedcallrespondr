-- 000091_c1_timestamptz.sql — rule 3 (§5.1 debt, kanban t_637da2fe)
--
-- 35 columns across 17 tables were `timestamp without time zone`. A naive timestamp carries no
-- instant: the same stored value means a different moment depending on the session TimeZone, and
-- every read has to guess which zone the writer meant. Every write in this app is server-side
-- `NOW()` from a session whose TimeZone is UTC (verified: `show timezone` = UTC), so
-- `USING <col> AT TIME ZONE 'UTC'` reinterprets the stored wall clock as the UTC instant it already
-- was — no value shifts, no customer row is touched, no ordering changes.
--
-- The column list is EXACT (information_schema measured before writing this file). The loop guards
-- on `data_type = 'timestamp without time zone'`, so re-running is a no-op rather than a second
-- conversion that would shift the instants by the server offset.
--
-- Application side: sqlx matches decode types exactly — a TIMESTAMPTZ read into a
-- `chrono::NaiveDateTime` is a 500 at the first read, not a warning. Every struct and every
-- `try_get` for these columns is switched to `DateTime<Utc>` in the same commit, and every
-- `Utc::now().naive_utc()` write is switched to `Utc::now()`.

DO $$
DECLARE
  r record;
  n int := 0;
BEGIN
  FOR r IN
    SELECT * FROM (VALUES
      ('activity_log','created_at'),
      ('api_keys','created_at'),
      ('api_keys','last_used_at'),
      ('api_keys','revoked_at'),
      ('call_logs','created_at'),
      ('contact_custom_fields','created_at'),
      ('contact_field_values','created_at'),
      ('contact_field_values','updated_at'),
      ('contacts','created_at'),
      ('contacts','updated_at'),
      ('follow_ups','scheduled_at'),
      ('follow_ups','completed_at'),
      ('follow_ups','created_at'),
      ('follow_ups','updated_at'),
      ('inbound_calls','call_time'),
      ('inbound_calls','created_at'),
      ('inbound_calls','updated_at'),
      ('integrations','created_at'),
      ('integrations','updated_at'),
      ('message_templates','created_at'),
      ('message_templates','updated_at'),
      ('messages','sent_at'),
      ('messages','delivered_at'),
      ('messages','created_at'),
      ('plans','created_at'),
      ('plans','updated_at'),
      ('response_rules','created_at'),
      ('response_rules','updated_at'),
      ('tenant_logos','updated_at'),
      ('tenants','created_at'),
      ('tenants','updated_at'),
      ('twilio_config','created_at'),
      ('twilio_config','updated_at'),
      ('users','created_at'),
      ('users','updated_at')
    ) AS v(tbl, col)
  LOOP
    IF EXISTS (
      SELECT 1 FROM information_schema.columns
       WHERE table_schema = 'public' AND table_name = r.tbl AND column_name = r.col
         AND data_type = 'timestamp without time zone'
    ) THEN
      EXECUTE format(
        'ALTER TABLE %I ALTER COLUMN %I TYPE timestamptz USING %I AT TIME ZONE ''UTC''',
        r.tbl, r.col, r.col
      );
      n := n + 1;
    END IF;
  END LOOP;
  RAISE NOTICE 'C1: % column(s) converted to timestamptz', n;
END $$;
