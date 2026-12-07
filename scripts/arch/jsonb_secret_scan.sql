-- jsonb_secret_scan.sql — ARCHITECTURE.md rule 11 proof: no secret/PII keys inside JSONB.
-- Emits one row per (table, column) that contains at least one secret-named key. Keys only, never values.
\pset footer off
\pset pager off
\set QUIET on
SELECT format(
  'SELECT %L AS tbl, %L AS col, count(*) AS rows_with_secret_key FROM %I WHERE EXISTS (SELECT 1 FROM jsonb_each_text(%I) e WHERE e.key ~* ''^(email|phone|mobile|token|api_key|apikey|secret|ssn|password|pass|card|cvv|auth)$'' ) UNION ALL ',
  table_name, column_name, table_name, column_name)
FROM information_schema.columns
WHERE table_schema='public' AND udt_name='jsonb'
ORDER BY table_name, column_name
\gexec
SELECT 'END' AS tbl, '' AS col, 0 AS rows_with_secret_key WHERE false;
