-- 000093_f1_money_numeric.sql — rule 16 (§5.1 debt, kanban t_637da2fe)
--
-- Money and a rate were stored in binary floating point. `float8` cannot represent 0.10 exactly,
-- so a summed cost drifts and two rows that should tie never do. `numeric` is exact and is the
-- fleet convention for money already in this schema (`plans.price_monthly`).
--
--   call_logs.cost             float8 -> numeric(12,2)   telephony cost per call, 2dp currency
--   dashboard_stats.response_rate float8 -> numeric(12,6)  a percentage; 6dp keeps the ratio exact
--
-- Both tables are measured EMPTY (call_logs 0 rows, dashboard_stats 0 rows), so the USING cast
-- cannot round a live value. The cast is written as `USING <col>::numeric(12,2)` so a future
-- re-run over populated data still rounds deterministically instead of failing.
--
-- Application side: sqlx has no `f64` decode for NUMERIC. `call_logs.cost` is read back through
-- `SELECT *` in src/handlers/call_log_handler.rs, so that SELECT now casts `cost::float8 AS cost`
-- — the convention this app already documents in src/handlers/plans_handler.rs. The MCP door's
-- `cost` column reads the same cast.

DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM information_schema.columns
              WHERE table_schema='public' AND table_name='call_logs'
                AND column_name='cost' AND data_type='double precision') THEN
    ALTER TABLE call_logs ALTER COLUMN cost TYPE numeric(12,2) USING cost::numeric(12,2);
  END IF;

  IF EXISTS (SELECT 1 FROM information_schema.columns
              WHERE table_schema='public' AND table_name='dashboard_stats'
                AND column_name='response_rate' AND data_type='double precision') THEN
    ALTER TABLE dashboard_stats ALTER COLUMN response_rate TYPE numeric(12,6)
      USING response_rate::numeric(12,6);
  END IF;
END $$;
