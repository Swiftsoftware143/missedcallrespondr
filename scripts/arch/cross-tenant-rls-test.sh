#!/usr/bin/env bash
# cross-tenant-rls-test.sh — ARCHITECTURE §5.2 acceptance for this app (kanban t_36ddae49 M6).
#
# Proves that the app role cannot read or write another tenant's rows. It connects as the APP role
# only (never the owner), so it is also a live check that the role split is in place:
#
#   APP_DATABASE_URL=postgres://app_x:…  scripts/arch/cross-tenant-rls-test.sh
#
# With APP_DATABASE_URL unset the credentials are derived from $(APP_PW_FILE) (default
# /root/.swift_apprw_<role>_pw, written by provision-app-role.sh) and the database/host of
# MIGRATION_DATABASE_URL (or DATABASE_URL). Exit 2 means the test could not run — never a pass.
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec python3 "$HERE/cross_tenant_rls_test.py" "$@"
