#!/usr/bin/env bash
# arch-gate.sh — ARCHITECTURE.md v1 conformance gate for this repo.
#
# Two properties, both mechanical:
#   1. the migration ledger matches migrations/ exactly (rule 14) — no replay, no drift, no
#      duplicate version, no edited applied file;
#   2. the audit pack reports no NEW findings vs scripts/arch/audit-baseline.tsv (ratchet over
#      rules 1-17). The ratchet exists because the fleet is being brought to the standard
#      incrementally: today's count is frozen, tomorrow's must not be worse. `--update-baseline`
#      is the ONLY way the count moves, and a commit that lowers a count should lower it here too.
#
# Read-only against the database. The only file written is audit-baseline.tsv, and only in
# --update-baseline mode.
#
# Usage:
#   DATABASE_URL=postgres://… scripts/arch/arch-gate.sh                 # full gate
#   scripts/arch/arch-gate.sh --static                                  # files-only (CI, no DB)
#   DATABASE_URL=postgres://… scripts/arch/arch-gate.sh --update-baseline
# Exit: 0 pass, 1 drift/failure, 2 cannot run.
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
BASE="$HERE/audit-baseline.tsv"
mode=full

case "${1:-}" in
  --static) mode=static ;;
  --update-baseline) mode=update ;;
  "") ;;
  *) echo "arch-gate: unknown argument '$1' (--static | --update-baseline)"; exit 2 ;;
esac

fail=0
tmp="$(mktemp)"
counts="$(mktemp)"
trap 'rm -f "$tmp" "$counts"' EXIT

# The catalog and ledger checks below need an UNFILTERED read (kanban t_36ddae49 M6). After the
# role split, DATABASE_URL is the NON-owner app role, whose connections fail closed outside a
# declared scope — a read-only catalog report through it describes an empty database. The owning
# role is the right instrument, and it is what MIGRATION_DATABASE_URL carries.
DATABASE_URL="${MIGRATION_DATABASE_URL:-${DATABASE_URL:-}}"

# --- 1. files-only: every migration numbered once, no gaps in naming -------------
python3 - "$REPO/migrations" <<'PY'
import collections, os, re, sys
mig = sys.argv[1]
seen = collections.defaultdict(list)
bad = []
if not os.path.isdir(mig):
    print(f"  NO_MIGRATIONS_DIR {mig}"); sys.exit(1)
for n in sorted(os.listdir(mig)):
    if not n.endswith(".sql"):
        continue
    m = re.match(r"^(\d+)_.+\.sql$", n)
    if not m:
        bad.append(f"NOT_NUMBERED {n}")
        continue
    seen[int(m.group(1))].append(n)
for v, names in sorted(seen.items()):
    if len(names) > 1:
        bad.append(f"DUPLICATE_VERSION {v}: {','.join(names)}")
for b in bad[:15]:
    print("  " + b)
print(f"static: files={sum(len(v) for v in seen.values())} versions={len(seen)} problems={len(bad)}")
sys.exit(1 if bad else 0)
PY
[ $? -ne 0 ] && fail=1

# --- 1b. SSRF guard present and wired (ARCHITECTURE.md S7, t_bb329b9f M4) -----------------
# A file-existence + shape check: the guard itself is proven by `cargo test security::ssrf` and by
# the live 400 on a private URL, but a release that DELETED the module must not pass the gate.
ssrf_out="$(python3 - "$REPO/src/security/ssrf.rs" <<'PY'
import sys
try:
    s = open(sys.argv[1], encoding="utf-8").read()
except OSError:
    print("  SSRF_MODULE missing src/security/ssrf.rs"); sys.exit(1)
need = ["redirect::Policy::none()", "to_ipv4_mapped", "resolve_checked", "is_blocked", "SHA-256"]
missing = [n for n in need if n not in s]
for m in missing:
    print(f"  SSRF_GUARD missing {m}")
print(f"  ssrf: guards={len(need)-len(missing)}/{len(need)}")
sys.exit(1 if missing else 0)
PY
)"
_ssrf_rc=$?
echo "$ssrf_out"
[ $_ssrf_rc -ne 0 ] && fail=1

# --- 1c. Migration order: a file must not USE a relation a LATER version creates --------------
# sqlx::migrate! applies in VERSION order. Live hides the defect (the relation is already there);
# a fresh install dies at that file — exactly how 000061_reset_tokens_hashed.sql (v61) broke the
# from-zero acceptance while updating password_resets, created by v66 (t_bb329b9f §5.0).
order_out="$(python3 "$HERE/migration-order-check.py" "$REPO" 2>&1)"
_order_rc=$?
echo "$order_out"
[ $_order_rc -ne 0 ] && fail=1

# --- 1d. One name for the tenant: no legacy `aid` / `account_id` column survives --------------
# kanban t_6a8c7713 (fleet rename). Two arms, because either alone is half a check:
#   * static: every Rust string literal that looks like SQL is scanned for a reference to a
#     legacy column name (`WHERE aid = …`, `INSERT INTO t (… account_id …)`, try_get("aid")).
#     A stale bind site is a failure the compiler cannot see — sqlx::query takes an untyped
#     string here, so a query naming the pre-rename column compiles clean and dies at runtime
#     on the one request that reaches it.
#   * fixture: the same checker run against scripts/arch/fixtures/legacy-tenant-column, which
#     carries a known-bad query. The gate FAILS if the fixture passes — a detector that cannot
#     fail is not a gate.
# Full mode adds the live catalog: public must carry neither column name.
legacy_args=(--root "$REPO")
[ "$mode" = static ] && legacy_args+=(--skip-catalog)
legacy_out="$(python3 "$HERE/check-legacy-tenant-columns.py" "${legacy_args[@]}" 2>&1)"
_legacy_rc=$?
echo "$legacy_out"
[ $_legacy_rc -ne 0 ] && fail=1

if python3 "$HERE/check-legacy-tenant-columns.py" --root "$HERE/fixtures/legacy-tenant-column" --skip-catalog >/dev/null 2>&1; then
  echo "  legacy-tenant-cols: FIXTURE_NOT_DETECTED — a known-bad query passed the checker"
  fail=1
else
  echo "  legacy-tenant-cols: fixture detected (the check can fail)"
fi

if [ "$mode" = static ]; then
  if [ $fail -eq 0 ]; then echo "arch-gate: PASS (static)"; else echo "arch-gate: FAIL (static)"; fi
  exit $fail
fi

if [ -z "${DATABASE_URL:-}" ]; then
  echo "arch-gate: DATABASE_URL unset — use --static for the files-only gate"
  exit 2
fi

# --- 2. migration ledger vs files (rule 14) -------------------------------------
ledger_out="$(python3 "$HERE/ledger_check.py" --database-url "$DATABASE_URL" --migrations-dir "$REPO/migrations" 2>&1)"
ledger_rc=$?
echo "$ledger_out"
if [ $ledger_rc -ne 0 ]; then
  if [ -f "$HERE/known-gaps.tsv" ] && grep -q '^LEDGER' "$HERE/known-gaps.tsv"; then
    printf 'arch-gate: WAIVED ledger — %s\n' "$(grep -m1 '^LEDGER' "$HERE/known-gaps.tsv" | cut -f2-)"
  else
    fail=1
  fi
fi

# --- 2b. jsonb exceptions declared by migrations (E1 escape hatch, ARCHITECTURE §1) ----------
# ARCHITECTURE.md §1: a jsonb column outside `*_version.body` / `integration_config` may be kept
# only when its migration carries `-- jsonb-exception: <table>.<column> — <reason>`. The audit pack
# is pure SQL and cannot read a file, so the declaration is harvested here and handed to the pack
# through the `ada.jsonb_exempt` setting. Two properties matter and are both enforced:
#   * an exception is per COLUMN, not per check — a new jsonb column anywhere still fails E1;
#   * an exception naming a column that no longer exists is a STALE WAIVER and fails the gate, so
#     the list cannot rot into a blanket "E1 is fine".
jsonb_exempt="$(grep -rhoE -- '--[[:space:]]*jsonb-exception:[[:space:]]*[a-z_][a-z0-9_]*\.[a-z_][a-z0-9_]*' \
                  "$REPO/migrations"/*.sql 2>/dev/null \
                | sed -E 's/.*jsonb-exception:[[:space:]]*//' | sort -u | paste -sd, -)"
if [ -n "$jsonb_exempt" ]; then
  stale="$(psql "$DATABASE_URL" -At -c "WITH x AS (SELECT unnest(string_to_array('$jsonb_exempt', ',')) AS pair)
      SELECT pair FROM x WHERE NOT EXISTS (
        SELECT 1 FROM information_schema.columns c
         WHERE c.table_schema='public'
           AND c.table_name  = split_part(x.pair, '.', 1)
           AND c.column_name = split_part(x.pair, '.', 2))" 2>/dev/null)"
  if [ -n "$stale" ]; then
    echo "  E1 jsonb-exception names a column that does not exist (stale waiver): $(echo "$stale" | paste -sd' ' -)"
    fail=1
  fi
  echo "  jsonb-exceptions: $(echo "$jsonb_exempt" | tr ',' '\n' | grep -c .) column(s) declared by migrations"
else
  echo "  jsonb-exceptions: none declared"
fi

# --- 3. audit pack, ratcheted (rules 1-17) --------------------------------------
if ! psql "$DATABASE_URL" -q -c "SET ada.jsonb_exempt = '${jsonb_exempt}'" \
        -At -F $'\t' -f "$HERE/fleet_audit.sql" > "$tmp"; then
  echo "arch-gate: audit pack could not run against the database"
  exit 2
fi
awk -F'\t' 'NF>=2 && $1 != "" {c[$1]++} END {for (k in c) print k"\t"c[k]}' "$tmp" | sort > "$counts"

if [ "$mode" = update ]; then
  # Preserve the acceptance reason (3rd column) of every check that is still present. A count that
  # reached 0 drops out of the measurement and therefore out of the baseline — the ratchet only
  # moves down. Header lines (# …) are carried over verbatim.
  if [ -f "$BASE" ]; then
    awk -F'\t' -v OFS='\t' '
      NR==FNR { if ($0 ~ /^#/) hdr[++nh]=$0; else if ($1 != "") reason[$1]=$3; next }
      FNR==1 { for (i=1;i<=nh;i++) print hdr[i] }
      { r = ($1 in reason) ? reason[$1] : ""; if (r == "") print $1, $2; else print $1, $2, r }
    ' "$BASE" "$counts" > "$counts.merged" && mv "$counts.merged" "$BASE"
  else
    cp "$counts" "$BASE"
  fi
  echo "arch-gate: baseline written — $(grep -vc '^#' "$BASE") checks, $(awk -F'\t' '!/^#/ {s+=$2} END {print s+0}' "$BASE") findings frozen"
  exit $fail
fi

if [ ! -f "$BASE" ]; then
  echo "arch-gate: no audit-baseline.tsv — run --update-baseline once and commit it"
  exit 2
fi

regress="$(awk -F'\t' '
  NR==FNR {base[$1]=$2; next}
  {new[$1]=$2}
  END {
    for (k in new) {
      b = (k in base) ? base[k] : 0
      if (new[k] > b) printf "%s\t%d\t%d\n", k, b, new[k]
    }
  }' "$BASE" "$counts" | sort -t$'\t' -k3,3nr)"

if [ -n "$regress" ]; then
  fail=1
  echo "arch-gate: NEW findings since the baseline (ratchet broke):"
  echo "$regress" | head -12 | while IFS=$'\t' read -r check before after; do
    case "$check" in
      A*|B*|G*|H1) sev=HIGH ;;
      C1|C2|C4|D*|E1|F1) sev=MEDIUM ;;
      *) sev=LOW ;;
    esac
    printf '  %-4s %-6s %s -> %s\n' "$check" "$sev" "$before" "$after"
  done
  echo "  (detail: psql \"\$DATABASE_URL\" -f $HERE/fleet_audit.sql | grep -E '^($(echo "$regress" | cut -f1 | paste -sd'|'))')"
else
  echo "audit: $(awk -F'\t' '{s+=$2} END {print s+0}' "$counts") findings, none new vs baseline"
fi

# --- 4. cross-tenant isolation through the APP role (§5.2) ----------------------
# The acceptance for the RLS work: with the app role connected, tenant A must not see or write one
# row of tenant B. It runs here (not in a unit test) because the property is a database property —
# policies + FORCE + a NON-owner, NOBYPASSRLS role — and no amount of Rust can prove it.
# Exit 2 means "could not run" (role not provisioned yet / no app-role URL): that is NOT a pass,
# so it fails the gate exactly like a broken assertion. Set ARCH_GATE_SKIP_XTENANT=1 only in a
# files-only CI that has no database.
if [ "${ARCH_GATE_SKIP_XTENANT:-0}" = "1" ]; then
  echo "  cross-tenant: SKIPPED via ARCH_GATE_SKIP_XTENANT=1"
else
  xt_out="$("$HERE/cross-tenant-rls-test.sh" 2>&1)"
  xt_rc=$?
  echo "$xt_out" | sed 's/^/  /'
  if [ $xt_rc -ne 0 ]; then
    [ $xt_rc -eq 2 ] && echo "  cross-tenant: could not run (app role not provisioned for this database)"
    fail=1
  fi
fi

if [ $fail -eq 0 ]; then
  echo "arch-gate: PASS"
else
  echo "arch-gate: FAIL"
fi
exit $fail