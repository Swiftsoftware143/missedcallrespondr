-- fleet_audit.sql — mechanical conformance pack for ARCHITECTURE.md v1 (rules 1-17)
-- Read-only. Emits one row per finding: check_id | severity | object | detail
-- Usage: psql -d <db> -f fleet_audit.sql   (safe on live; no writes, no PII values)
--
-- Changes 2026-12-10 (kanban t_924ca431, ADASwift §5.1 debt) — three precision fixes, each one
-- proven against a live database, none of which loosens a rule:
--
--   1. Column checks read BASE TABLES ONLY (`base_cols`). information_schema.columns also describes
--      VIEWS, where every column is reported nullable — so `tags` (a view over client_tags x
--      clients x system_tags) was reported by A1 as "tenant_id is nullable" for ever, with no DDL
--      able to clear it: a view column can never be NOT NULL. The rule is about tables.
--   2. D2 accepts `(tenant_id, fk_col)` as the covering index for a TENANT table. Rules 5 and 6
--      are otherwise in direct contradiction there: an index leading with the FK column is exactly
--      what rule 5 forbids on a tenant table. Every FK lookup this app makes carries the tenant
--      predicate, so a composite that starts (tenant_id, fk_col) covers it and bounds the RI check
--      to one tenant. A child table WITHOUT tenant_id still needs a plain (fk_col) index.
--   3. E1 honours `-- jsonb-exception: <table>.<column> — <reason>` lines carried by a migration.
--      ARCHITECTURE.md §1 requires exactly that escape hatch, but the pack had no way to see a
--      file. scripts/arch/arch-gate.sh harvests the lines and hands them in through the
--      `ada.jsonb_exempt` setting (comma-separated table.column). Unset => nothing exempt, so
--      running this pack by hand still reports every jsonb column.
\pset footer off
\pset pager off
WITH t AS (
  SELECT c.oid, c.relname
  FROM pg_class c
  WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r'
),
base_cols AS (
  -- Columns of BASE TABLES only (see header, fix 1): a view's columns are not schema to fix.
  SELECT col.*
  FROM information_schema.columns col
  JOIN t ON t.relname = col.table_name
  WHERE col.table_schema = 'public'
),
tenant_tables AS (
  SELECT oid, relname FROM t
  WHERE EXISTS (SELECT 1 FROM information_schema.columns col
                WHERE col.table_schema = 'public' AND col.table_name = t.relname
                  AND col.column_name = 'tenant_id')
)
SELECT check_id, severity, object, detail FROM (

-- A1: tenant_id present but nullable (rule 2)
SELECT 'A1' AS check_id, 'HIGH' AS severity, table_name AS object, 'tenant_id is nullable' AS detail
FROM base_cols
WHERE column_name='tenant_id' AND is_nullable='YES'

UNION ALL
-- A2: direct FK to tenants but no tenant_id column (rule 2)
SELECT 'A2','HIGH', c.relname, 'FK to tenants but no tenant_id column'
FROM pg_constraint con
JOIN pg_class c ON c.oid=con.conrelid
JOIN pg_class p ON p.oid=con.confrelid
WHERE con.contype='f' AND p.relname='tenants' AND c.relnamespace='public'::regnamespace
  AND NOT EXISTS (SELECT 1 FROM information_schema.columns col
                  WHERE col.table_schema='public' AND col.table_name=c.relname
                    AND col.column_name='tenant_id')

UNION ALL
-- B1: tenant table without RLS enabled (rule 7)
SELECT 'B1','HIGH', tt.relname, 'tenant table without ROW LEVEL SECURITY'
FROM tenant_tables tt JOIN pg_class c ON c.oid=tt.oid
WHERE NOT c.relrowsecurity

UNION ALL
-- B2: RLS enabled but not FORCED (rule 7)
SELECT 'B2','HIGH', tt.relname, 'RLS enabled but not FORCED (owner bypasses silently)'
FROM tenant_tables tt JOIN pg_class c ON c.oid=tt.oid
WHERE c.relrowsecurity AND NOT c.relforcerowsecurity

UNION ALL
-- B3: RLS policy that does not use the app.tenant_id GUC (rule 7)
SELECT 'B3','MEDIUM', tt.relname, 'policy without current_setting(app.tenant_id): '||pol.polname
FROM tenant_tables tt
JOIN pg_policy pol ON pol.polrelid=tt.oid
WHERE pg_get_expr(pol.polqual, pol.polrelid) NOT LIKE '%app.tenant_id%'
  AND pg_get_expr(pol.polqual, pol.polrelid) NOT LIKE '%app.workspace%'
  AND pg_get_expr(pol.polqual, pol.polrelid) <> 'true'

UNION ALL
-- B4: tenant tables with no policy at all
SELECT 'B4','HIGH', tt.relname, 'RLS scope has zero policies'
FROM tenant_tables tt
WHERE NOT EXISTS (SELECT 1 FROM pg_policy pol WHERE pol.polrelid=tt.oid)

UNION ALL
-- C1: timestamp without time zone (rule 3) — grouped per table
SELECT 'C1','MEDIUM', table_name, count(*)::text||' column(s) timestamp WITHOUT time zone'
FROM base_cols
WHERE data_type='timestamp without time zone'
GROUP BY table_name

UNION ALL
-- C2: status text column with no CHECK (rule 4)
SELECT 'C2','MEDIUM', col.table_name, 'status column with no CHECK constraint'
FROM base_cols col
WHERE col.column_name='status' AND col.data_type='text'
  AND NOT EXISTS (
    SELECT 1 FROM pg_constraint k
    WHERE k.contype='c' AND k.conrelid=('public.'||quote_ident(col.table_name))::regclass
      AND pg_get_constraintdef(k.oid) LIKE '%status%')

UNION ALL
-- C3: lifecycle booleans (rule 4)
SELECT 'C3','LOW', table_name, 'lifecycle boolean '||column_name
FROM base_cols
WHERE column_name IN ('is_active','is_archived','is_deleted','is_enabled','active')

UNION ALL
-- C4: serial / bigserial primary keys (rule 1)
SELECT 'C4','MEDIUM', t.relname, 'integer PK (serial/bigserial) — not a Rust-generated uuid'
FROM t
JOIN pg_index x ON x.indrelid=t.oid AND x.indisprimary
JOIN pg_attribute a ON a.attrelid=t.oid AND a.attnum=x.indkey[0]
WHERE a.atttypid IN ('int2'::regtype,'int4'::regtype,'int8'::regtype)

UNION ALL
-- D1: index on a tenant table that does not lead with tenant_id (rule 5)
SELECT 'D1','MEDIUM', c.relname, 'index does not lead with tenant_id: '||ic.relname
FROM pg_index x
JOIN pg_class c ON c.oid=x.indrelid
JOIN pg_class ic ON ic.oid=x.indexrelid
JOIN pg_attribute a ON a.attrelid=c.oid AND a.attnum=x.indkey[0]
WHERE c.relnamespace='public'::regnamespace AND c.relkind='r'
  AND NOT x.indisprimary AND a.attname <> 'tenant_id' AND x.indnatts > 0
  AND EXISTS (SELECT 1 FROM information_schema.columns col
              WHERE col.table_schema='public' AND col.table_name=c.relname
                AND col.column_name='tenant_id')

UNION ALL
-- D2: FK with no covering index (rule 6; (tenant_id, fk) counts on a tenant table — header fix 2)
SELECT 'D2','MEDIUM', c.relname, 'FK without leading-column index: '||con.conname
FROM pg_constraint con
JOIN pg_class c ON c.oid=con.conrelid
WHERE con.contype='f' AND c.relnamespace='public'::regnamespace
  AND NOT EXISTS (
    SELECT 1 FROM pg_index x
    WHERE x.indrelid=con.conrelid
      AND ( x.indkey[0] = con.conkey[1]
            OR ( array_length(con.conkey,1) = 1
                 AND x.indnkeyatts >= 2
                 AND x.indkey[1] = con.conkey[1]
                 AND x.indkey[0] = (SELECT att.attnum FROM pg_attribute att
                                     WHERE att.attrelid = con.conrelid
                                       AND att.attname  = 'tenant_id'
                                       AND NOT att.attisdropped) ) ) )

UNION ALL
-- E1: jsonb outside the two legal places (rule JSONB; migration-tagged exceptions honoured)
SELECT 'E1','MEDIUM', table_name, 'jsonb column outside *_version.body / integration_config: '||column_name
FROM base_cols
WHERE udt_name='jsonb'
  AND NOT (table_name LIKE '%_version' AND column_name='body')
  AND NOT (table_name='integration_config')
  AND NOT (table_name='integration_targets' AND column_name IN ('events','field_map'))
  AND NOT EXISTS (
    SELECT 1 FROM unnest(string_to_array(coalesce(current_setting('ada.jsonb_exempt', true), ''), ',')) AS e(pair)
     WHERE btrim(e.pair) = table_name || '.' || column_name)

UNION ALL
-- F1: float money (rule 16)
SELECT 'F1','MEDIUM', table_name, 'floating-point column: '||column_name||' '||udt_name
FROM base_cols
WHERE udt_name IN ('float4','float8')
  AND column_name ~ '(amount|price|cost|total|balance|revenue|fee|rate)'

UNION ALL
-- F2: PG enum types (rule 16)
SELECT 'F2','LOW', typname, 'PostgreSQL enum type (must be text + CHECK)'
FROM pg_type ty JOIN pg_namespace n ON n.oid=ty.typnamespace
WHERE n.nspname='public' AND ty.typtype='e'

UNION ALL
-- G1: potential secret columns that need key_version / envelope encryption (rule S5)
SELECT 'G1','HIGH', table_name, 'possible secret column: '||column_name
FROM base_cols
WHERE column_name ~ '(api_key|secret|_token|access_token|private_key|encryption_key|credential)'
  AND data_type IN ('text','character varying','bytea')
  AND table_name NOT IN ('login_attempts','login_lockouts')

UNION ALL
-- G2: secret column whose table has no key_version (rule S5)
SELECT 'G2','HIGH', c.table_name, 'secret column without key_version sibling: '||c.column_name
FROM base_cols c
WHERE c.column_name ~ '(api_key|secret|private_key|encryption_key|credential)'
  AND c.data_type IN ('text','character varying','bytea')
  AND NOT EXISTS (SELECT 1 FROM base_cols k
                  WHERE k.table_name=c.table_name
                    AND k.column_name IN ('key_version','dek_version'))

UNION ALL
-- H1: tables with no primary key (rule 1)
SELECT 'H1','HIGH', t.relname, 'no primary key'
FROM t WHERE NOT EXISTS (SELECT 1 FROM pg_index x WHERE x.indrelid=t.oid AND x.indisprimary)

UNION ALL
-- H2: tenant table missing created_at (rule 3 audit floor)
SELECT 'H2','LOW', tt.relname, 'no created_at column'
FROM tenant_tables tt
WHERE NOT EXISTS (SELECT 1 FROM base_cols col
                  WHERE col.table_name=tt.relname
                    AND col.column_name='created_at')

) findings
-- sqlx's own ledger table is bookkeeping, not application schema: its BIGINT version PK would
-- otherwise read as a serial-PK defect (C4) and hide a real one appearing next to it.
WHERE object NOT LIKE '\_%'
ORDER BY severity, check_id, object;
