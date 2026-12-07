#!/usr/bin/env python3
"""ledger_check.py — prove the migration ledger matches the files on disk.

ARCHITECTURE.md rule 14 / §5 criterion 3: "ledger rows == files; checksum mismatch fails boot".

Compares every row of `_sqlx_migrations` with `migrations/<prefix>_*.sql`:
  - file sha384 must equal the ledger's checksum (sqlx stores sha384 of the file bytes)
  - every applied version must have a file, every file must be applied
  - no row may be failed
  - no duplicate version on disk

Usage: ledger_check.py [--database-url URL] [--migrations-dir DIR]
Exit 0 = ledger and files agree, 1 = drift / missing ledger, 2 = cannot run.
No PII, no secrets: versions, filenames and hashes only.
"""
import argparse
import hashlib
import os
import subprocess
import sys


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--database-url", default=os.environ.get("DATABASE_URL", ""))
    ap.add_argument("--migrations-dir", default="migrations")
    a = ap.parse_args()

    mig = a.migrations_dir
    if not os.path.isdir(mig):
        print(f"ledger: no migrations dir at {mig}")
        return 2
    url = a.database_url
    if not url:
        print("ledger: no DATABASE_URL")
        return 2

    files = {}
    problems = []
    for name in sorted(os.listdir(mig)):
        if not name.endswith(".sql"):
            continue
        prefix = name.split("_", 1)[0]
        if not prefix.isdigit():
            problems.append(f"NOT_NUMBERED {name}")
            continue
        files.setdefault(int(prefix), []).append(name)

    q = (
        "select version||'|'||encode(checksum,'hex')||'|'||success::text "
        "from _sqlx_migrations order by version"
    )
    out = subprocess.run(
        ["psql", url, "-At", "-c", q], capture_output=True, text=True
    )
    if out.returncode != 0:
        first = (out.stderr.strip().splitlines() or ["unknown error"])[0]
        print(f"ledger: FAIL no_ledger — _sqlx_migrations not readable ({first})")
        return 1

    ledger = {}
    for line in out.stdout.strip().splitlines():
        v, ck, ok = line.split("|")
        ledger[int(v)] = ck
        if not ok.lower().startswith("t"):
            problems.append(f"FAILED_ROW {v}")

    for v, names in files.items():
        if len(names) > 1:
            problems.append(f"DUPLICATE_VERSION {v}: {','.join(names)}")
    for v in sorted(set(files) - set(ledger)):
        problems.append(f"NEVER_APPLIED {v}_{files[v][0]}")
    for v in sorted(set(ledger) - set(files)):
        problems.append(f"NO_FILE {v}")
    for v in sorted(set(files) & set(ledger)):
        p = os.path.join(mig, files[v][0])
        with open(p, "rb") as fh:
            digest = hashlib.sha384(fh.read()).hexdigest()
        if digest != ledger[v]:
            problems.append(f"CHECKSUM_MISMATCH {files[v][0]}")

    print(
        f"ledger: files={len(files)} ledger_rows={len(ledger)} problems={len(problems)}"
    )
    for p in problems[:25]:
        print("  " + p)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
