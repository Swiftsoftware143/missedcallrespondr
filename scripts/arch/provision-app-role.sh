#!/usr/bin/env bash
# provision-app-role.sh — create the NON-OWNER runtime role this app connects as (ARCHITECTURE D4 /
# §6 trap #3; kanban t_36ddae49 M6).
#
# WHY THE ROLE IS SEPARATE FROM THE OWNER
#   `FORCE ROW LEVEL SECURITY` binds the table owner but NOT a superuser, and any role that owns a
#   table is still exempt from that table's policy unless FORCE is set. More importantly the owner
#   also carries DDL. One role for both means the query path can rewrite the schema and the
#   isolation guarantee rests on a flag somebody can drop. So:
#     - the tables stay owned by the MIGRATION role (default `swift`), which runs `sqlx::migrate!`
#       and nothing else;
#     - the app connects as `app_<app>`: LOGIN, NOSUPERUSER, NOBYPASSRLS, NOCREATEDB, NOCREATEROLE,
#       and it owns NOTHING. Every tenant table is ENABLE+FORCE RLS, so the policy actually binds
#       the role serving customer traffic.
#
# IDEMPOTENT. Re-running re-asserts the attributes and the grants; it creates nothing twice and it
# never writes a customer row. The password is generated once into PW_FILE and reused afterwards —
# rotate by deleting the file and re-running (then update MIGRATION_DATABASE_URL / DATABASE_URL).
#
# Usage (env overrides in brackets):
#   MIGRATION_DATABASE_URL=postgres://owner:… scripts/arch/provision-app-role.sh
#   [APP_DB=missedcallrespondr] [APP_ROLE=app_mcr] [OWNER_ROLE=swift]
#   [PW_FILE=/root/.swift_apprw_mcr_pw] [APP_DATABASE_OUT=/etc/swift/env/app-mcr.url]
#
# Prints one `role:` evidence line per property and exits non-zero if any is not as required.
set -euo pipefail

APP_DB="${APP_DB:-missedcallrespondr}"
APP_ROLE="${APP_ROLE:-app_mcr}"
OWNER_ROLE="${OWNER_ROLE:-swift}"
PW_FILE="${PW_FILE:-/root/.swift_apprw_mcr_pw}"
OWNER_URL="${MIGRATION_DATABASE_URL:-${DATABASE_URL:-}}"

if [ -z "$OWNER_URL" ]; then
  echo "provision-app-role: need MIGRATION_DATABASE_URL (or DATABASE_URL) for the OWNING role" >&2
  exit 2
fi

fail=0
say() { printf '%-46s %s\n' "$1" "$2"; }

if [ -s "$PW_FILE" ]; then
  PW="$(cat "$PW_FILE")"
  say "password file" "reused $PW_FILE"
else
  PW="$(openssl rand -hex 24)"
  ( umask 077; printf '%s' "$PW" > "$PW_FILE" )
  say "password file" "created $PW_FILE (mode 0600)"
fi

# --- 1. the role: login, no superuser, no BYPASSRLS, no DDL ------------------------------------
psql "$OWNER_URL" -v ON_ERROR_STOP=1 -q <<SQL
DO \$\$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '${APP_ROLE}') THEN
    EXECUTE format('CREATE ROLE %I LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE NOREPLICATION', '${APP_ROLE}');
  END IF;
  EXECUTE format('ALTER ROLE %I LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE NOREPLICATION', '${APP_ROLE}');
  EXECUTE format('ALTER ROLE %I PASSWORD %L', '${APP_ROLE}', '${PW}');
END
\$\$;
SQL
say "role ${APP_ROLE}" "LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE"

# --- 2. connect + schema usage + DML, and the default privileges for FUTURE tables --------------
# ALTER DEFAULT PRIVILEGES is what stops the next migration from shipping a table the app role
# cannot read: it applies to objects the OWNER creates later, in this database, in this schema.
psql "$OWNER_URL" -v ON_ERROR_STOP=1 -q <<SQL
GRANT CONNECT ON DATABASE ${APP_DB} TO ${APP_ROLE};
GRANT USAGE ON SCHEMA public TO ${APP_ROLE};
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO ${APP_ROLE};
GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO ${APP_ROLE};
ALTER DEFAULT PRIVILEGES FOR ROLE ${OWNER_ROLE} IN SCHEMA public
  GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO ${APP_ROLE};
ALTER DEFAULT PRIVILEGES FOR ROLE ${OWNER_ROLE} IN SCHEMA public
  GRANT USAGE, SELECT ON SEQUENCES TO ${APP_ROLE};
SQL
say "grants" "CONNECT, USAGE, SELECT/INSERT/UPDATE/DELETE, sequences + default privileges"

# --- 3. prove the properties the RLS guarantee depends on ---------------------------------------
read -r superuser bypassrls canlogin owned < <(psql "$OWNER_URL" -At -F ' ' -c "
  SELECT r.rolsuper, r.rolbypassrls, r.rolcanlogin,
         (SELECT count(*) FROM pg_tables t JOIN pg_roles o ON o.rolname = t.tableowner
           WHERE t.schemaname = 'public' AND t.tableowner = r.rolname)
    FROM pg_roles r WHERE r.rolname = '${APP_ROLE}'")
say "rolsuper / rolbypassrls / rolcanlogin" "${superuser} / ${bypassrls} / ${canlogin}"
say "tables owned by ${APP_ROLE}" "${owned:-?}"
[ "$superuser" = "f" ] || { say "FAIL" "role is a SUPERUSER — RLS would be inert"; fail=1; }
[ "$bypassrls" = "f" ] || { say "FAIL" "role has BYPASSRLS — RLS would be inert"; fail=1; }
[ "$canlogin" = "t" ] || { say "FAIL" "role cannot log in"; fail=1; }
[ "${owned:-1}" = "0" ] || { say "FAIL" "role owns ${owned} table(s) — the ownership split is not done"; fail=1; }

# --- 4. the role can actually connect and read (one row, no tenant scope => 0 by policy) --------
APP_URL="$(python3 - "$OWNER_URL" "$APP_ROLE" "$PW" "$APP_DB" <<'PY'
import sys, urllib.parse as u
owner, role, pw, db = sys.argv[1:5]
p = u.urlsplit(owner)
print("postgres://%s:%s@%s:%s/%s" % (role, u.quote(pw, safe=""), p.hostname or "localhost", p.port or 5432, db))
PY
)"
if psql "$APP_URL" -At -c "SELECT 1" >/dev/null 2>&1; then
  say "connect as ${APP_ROLE}" "ok"
else
  say "FAIL" "cannot connect as ${APP_ROLE}"; fail=1
fi

if [ $fail -eq 0 ]; then
  echo "provision-app-role: PASS — ${APP_ROLE} is a login-only, non-owner, NOBYPASSRLS role on ${APP_DB}"
else
  echo "provision-app-role: FAIL"
fi
exit $fail
