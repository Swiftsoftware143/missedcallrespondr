#!/usr/bin/env bash
# rotate-keys.sh — S5 credential-key rotation DRILL (ARCHITECTURE.md §1 S5 / §5.4, kanban t_bb329b9f M5)
#
# WHAT IT DOES. Re-seals every `enc:v1:` credential in this app under a NEW master key and advances
# the row's `key_version` (migration 000078 / 045). The envelope prefix stays `enc:v1:` because that
# prefix names the FORMAT (pgp_sym / base64), which does not change; the key GENERATION is the
# `key_version` column. The DB CHECK constraints enforce `enc:v1:%`, so rewriting the prefix would
# abort every UPDATE — do not "improve" it to enc:v2.
#
# WHY THE DRILL RUNS ON A CLONE. This is a full rewrite of every ciphertext in the database: it
# cannot be rolled back without the old dump, so the production run is an operator decision made
# with the dump in hand. The script refuses the live database by NAME (missedcallrespondr /
# adaswift) and requires --confirm to write anything at all.
#
# WHAT "PASSED" MEANS. (1) every row that was enc:v1: is now stamped with the new generation,
# (2) every one of those rows DECRYPTS with the new key (the verification query raises if not),
# (3) a row that was not encrypted is untouched. The app can read both generations during the
# window because `decrypt_from_storage` tries the current key, then `PROVIDER_KEY_ENC_SECRET_PREVIOUS`.
#
# Usage:
#   scripts/arch/rotate-keys.sh --database-url postgres://…/clone --from-secret "$OLD" \
#       --to-secret "$NEW" [--to-version v2] [--confirm]
#
# Exit: 0 pass, 1 verification failed, 2 refused (live DB / bad args).
set -uo pipefail

DB_URL=""
FROM_SECRET=""
TO_SECRET=""
TO_VERSION="v2"
CONFIRM=0

usage() {
  sed -n '2,30p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
  exit 2
}

while [ $# -gt 0 ]; do
  case "$1" in
    --database-url) DB_URL="${2:-}"; shift 2 ;;
    --from-secret)  FROM_SECRET="${2:-}"; shift 2 ;;
    --to-secret)    TO_SECRET="${2:-}"; shift 2 ;;
    --to-version)   TO_VERSION="${2:-}"; shift 2 ;;
    --confirm)      CONFIRM=1; shift ;;
    -h|--help)      usage ;;
    *) echo "rotate-keys: unknown argument '$1'" >&2; exit 2 ;;
  esac
done

[ -n "$DB_URL" ] || { echo "rotate-keys: --database-url is required" >&2; exit 2; }
[ -n "$FROM_SECRET" ] || { echo "rotate-keys: --from-secret is required" >&2; exit 2; }
[ -n "$TO_SECRET" ] || { echo "rotate-keys: --to-secret is required" >&2; exit 2; }
[ "${#TO_SECRET}" -ge 32 ] || { echo "rotate-keys: --to-secret must be at least 32 chars (same floor as the app)" >&2; exit 2; }
[ "${#FROM_SECRET}" -ge 32 ] || { echo "rotate-keys: --from-secret must be at least 32 chars" >&2; exit 2; }

DB_NAME="${DB_URL##*/}"
DB_NAME="${DB_NAME%%\?*}"
case "$DB_NAME" in
  missedcallrespondr|adaswift)
    echo "rotate-keys: REFUSING — '$DB_NAME' is the LIVE database. Rotate a clone first, take a dump, then run the production rotation as a planned operator action." >&2
    exit 2
    ;;
esac

PGP_OPTS="cipher-algo=aes256, compress-algo=0, s2k-mode=3"

# table:column — every column that holds an `enc:v1:` credential (see fleet_audit.sql rule G2).
PAIRS=(
  "integration_targets:api_key"
  "payment_providers:api_key_encrypted"
  "payment_providers:webhook_secret_encrypted"
  "portfolio_companies:smtp_api_key"
  "private_email_api_keys:api_key_encrypted"
  "private_email_domains:mailgun_api_key"
  "private_email_domains:smtp_password_encrypted"
  "provider_keys:api_key"
  "telnyx_config:api_key"
  "telnyx_config:webhook_secret"
  "twilio_config:auth_token"
)

# NOTE: psql does NOT interpolate :'var' in a -c string — the APPLY path below needs real
# interpolation, so the SQL goes through stdin (-f -) where psql's lexer runs.
psql_q() { printf '%s\n' "$1" | psql "$DB_URL" -v ON_ERROR_STOP=1 -At -v from_secret="$FROM_SECRET" -v to_secret="$TO_SECRET" -v to_version="$TO_VERSION" -f -; }

echo "rotate-keys: database=$DB_NAME to_version=$TO_VERSION mode=$([ $CONFIRM -eq 1 ] && echo APPLY || echo DRY-RUN)"

total=0
for pair in "${PAIRS[@]}"; do
  t="${pair%%:*}"; c="${pair##*:}"
  n="$(psql "$DB_URL" -At -c "SELECT count(*) FROM $t WHERE $c LIKE 'enc:%'")" || { echo "rotate-keys: cannot read $t.$c" >&2; exit 1; }
  echo "  $t.$c: $n sealed row(s)"
  total=$((total + n))
  [ "$CONFIRM" -eq 1 ] || continue
  [ "$n" -gt 0 ] || continue
  psql_q "UPDATE $t
             SET $c = 'enc:v1:' || replace(encode(pgp_sym_encrypt(
                         pgp_sym_decrypt(decode(substr($c, 8), 'base64'), :'from_secret'),
                         :'to_secret', '$PGP_OPTS'), 'base64'), chr(10), ''),
                 key_version = :'to_version'
           WHERE $c LIKE 'enc:%'" >/dev/null || { echo "rotate-keys: re-seal FAILED on $t.$c" >&2; exit 1; }
  psql_q "ALTER TABLE $t ALTER COLUMN key_version SET DEFAULT '$TO_VERSION'" >/dev/null
done

if [ "$CONFIRM" -eq 0 ]; then
  echo "rotate-keys: DRY-RUN — $total row(s) would be re-sealed; re-run with --confirm"
  exit 0
fi

# VERIFY: every sealed row must open with the NEW key, and every row must carry the new generation.
bad=0
for pair in "${PAIRS[@]}"; do
  t="${pair%%:*}"; c="${pair##*:}"
  # A decrypt failure RAISES in PostgreSQL, so a non-zero exit here is the proof failing.
  if ! psql_q "SELECT count(*) FROM $t WHERE $c LIKE 'enc:%' AND pgp_sym_decrypt(decode(substr($c, 8), 'base64'), :'to_secret') IS NOT NULL" >/dev/null; then
    echo "  FAIL $t.$c — a row does not decrypt under the new key" >&2
    bad=1
  fi
  behind="$(psql "$DB_URL" -At -c "SELECT count(*) FROM $t WHERE $c LIKE 'enc:%' AND coalesce(key_version,'') <> '$TO_VERSION'")"
  echo "  $t.$c: sealed=$(psql "$DB_URL" -At -c "SELECT count(*) FROM $t WHERE $c LIKE 'enc:%'") behind=$behind"
  [ "$behind" = "0" ] || bad=1
done

if [ "$bad" -ne 0 ]; then
  echo "rotate-keys: FAIL — do not switch PROVIDER_KEY_ENC_SECRET" >&2
  exit 1
fi
echo "rotate-keys: PASS — $total row(s) re-sealed at $TO_VERSION and all decrypt under the new key"
