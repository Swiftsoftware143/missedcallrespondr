#!/usr/bin/env python3
"""baseline-ledger.py — write the `_sqlx_migrations` rows for migrations that ALREADY ran.

Why this exists (kanban t_bb329b9f M3, ARCHITECTURE.md rule 14): missedcallrespondr replayed all
76 `migrations/*.sql` files on every boot through `raw_sql`, so the database already has every
change but has no ledger. Handing that database to `sqlx::migrate!` would re-apply all 76 files —
including the eight carrying DELETE/DROP — inside a transaction on production. This script writes
the ledger rows a normal apply would have written, so the ledgered runner finds nothing to apply.

The write it performs is confined to the ledger itself: `CREATE TABLE IF NOT EXISTS
_sqlx_migrations` (sqlx's own DDL, byte for byte) plus one INSERT per file. No application table,
column, row or index is touched. It is not a migration and it is not DDL against customer data.

The checksum MUST be the one sqlx computes: sha384 of the file bytes, hex. That is verified against
a real sqlx run (`sqlx migrate info`) before it is used on live — see the M3 evidence.

Usage:
  baseline-ledger.py --database-url URL --migrations-dir DIR --verify
  baseline-ledger.py --database-url URL --migrations-dir DIR --apply [--confirm]

--verify  read-only: prints files/ledger/problems exactly like ledger_check.py.
--apply   creates the ledger + inserts missing rows. Idempotent. REFUSES on any conflict:
          a version already recorded with a different checksum, or a recorded version with no file.
          --confirm is required when the ledger is not empty (i.e. a re-run against a live DB).

Exit: 0 ok, 1 drift/conflict (nothing written), 2 cannot run, 3 refused (needs --confirm).
"""
import argparse
import hashlib
import os
import subprocess
import sys

LEDGER_DDL = """CREATE TABLE IF NOT EXISTS _sqlx_migrations (
    version BIGINT PRIMARY KEY,
    description TEXT NOT NULL,
    installed_on TIMESTAMPTZ NOT NULL DEFAULT now(),
    success BOOLEAN NOT NULL,
    checksum BYTEA NOT NULL,
    execution_time BIGINT NOT NULL
)"""


def psql(url, sql, tuples_only=True):
    cmd = ["psql", url, "-At", "-v", "ON_ERROR_STOP=1", "-c", sql] if tuples_only else \
          ["psql", url, "-v", "ON_ERROR_STOP=1", "-c", sql]
    return subprocess.run(cmd, capture_output=True, text=True)


def scan(migrations_dir):
    files, problems = {}, []
    for name in sorted(os.listdir(migrations_dir)):
        if not name.endswith(".sql"):
            continue
        prefix, _, rest = name.partition("_")
        if not prefix.isdigit() or not rest:
            problems.append(f"NOT_NUMBERED {name}")
            continue
        version = int(prefix)
        files.setdefault(version, []).append(name)
    for v, names in files.items():
        if len(names) > 1:
            problems.append(f"DUPLICATE_VERSION {v}: {','.join(names)}")
    return files, problems


def describe(name):
    _, _, rest = name.partition("_")
    return rest[: -len(".sql")].replace("_", " ")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--database-url", default=os.environ.get("DATABASE_URL", ""))
    ap.add_argument("--migrations-dir", default="migrations")
    ap.add_argument("--apply", action="store_true")
    ap.add_argument("--verify", action="store_true")
    ap.add_argument("--confirm", action="store_true")
    a = ap.parse_args()

    if not a.database_url:
        print("baseline-ledger: no DATABASE_URL")
        return 2
    if not os.path.isdir(a.migrations_dir):
        print(f"baseline-ledger: no migrations dir {a.migrations_dir}")
        return 2

    files, problems = scan(a.migrations_dir)
    if problems:
        for p in problems:
            print("  " + p)
        print("baseline-ledger: refusing — the files are not a valid migration set")
        return 1

    q = ("select version||'|'||encode(checksum,'hex')||'|'||success::text "
         "from _sqlx_migrations order by version")
    out = psql(a.database_url, q)
    ledger = {}
    if out.returncode == 0:
        for line in out.stdout.strip().splitlines():
            v, ck, ok = line.split("|")
            ledger[int(v)] = (ck, ok.lower().startswith("t"))
        if "does not exist" in out.stderr:
            ledger = {}
    elif "does not exist" not in out.stderr:
        print("baseline-ledger: cannot read the ledger: " + out.stderr.strip().splitlines()[0])
        return 2

    # Conflicts first: nothing is written if the programme is not safe.
    conflicts = []
    for v in sorted(set(ledger) - set(files)):
        conflicts.append(f"NO_FILE {v} (recorded in the ledger, absent from disk)")
    for v in sorted(set(files) & set(ledger)):
        name = files[v][0]
        digest = hashlib.sha384(open(os.path.join(a.migrations_dir, name), "rb").read()).hexdigest()
        if digest != ledger[v][0]:
            conflicts.append(f"CHECKSUM_MISMATCH {name} (ledger {ledger[v][0][:12]}… file {digest[:12]}…)")
        if not ledger[v][1]:
            conflicts.append(f"FAILED_ROW {v} (refusing to call a failed migration applied)")
    missing = sorted(set(files) - set(ledger))
    for c in conflicts:
        print("  " + c)
    print(f"baseline-ledger: files={len(files)} ledger_rows={len(ledger)} "
          f"to_insert={len(missing)} conflicts={len(conflicts)}")

    if conflicts:
        return 1
    if a.verify or not a.apply:
        for v in missing:
            print(f"  would insert {v:>6}  {files[v][0]}")
        return 0
    if ledger and not a.confirm:
        print("baseline-ledger: the ledger is NOT empty — re-run with --confirm to add the missing rows")
        return 3

    r = psql(a.database_url, LEDGER_DDL, tuples_only=False)
    if r.returncode != 0:
        print("baseline-ledger: cannot create the ledger: " + r.stderr.strip().splitlines()[0])
        return 2

    inserted = 0
    for v in missing:
        name = files[v][0]
        digest = hashlib.sha384(open(os.path.join(a.migrations_dir, name), "rb").read()).hexdigest()
        stmt = (
            "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) "
            f"VALUES ({v}, '{describe(name).replace(chr(39), chr(39) * 2)}', true, "
            f"decode('{digest}', 'hex'), 0) ON CONFLICT (version) DO NOTHING"
        )
        r = psql(a.database_url, stmt)
        if r.returncode != 0:
            print(f"baseline-ledger: INSERT failed for {name}: {r.stderr.strip().splitlines()[0]}")
            return 2
        inserted += 1

    print(f"baseline-ledger: inserted {inserted} ledger row(s); no application object was touched")
    return 0


if __name__ == "__main__":
    sys.exit(main())
