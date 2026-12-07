#!/usr/bin/env python3
"""migration-order-check.py — a migration must never USE a relation that a LATER version creates.

sqlx::migrate! applies migrations in VERSION order, not the order a human reads them and not
filename order. A forward reference therefore compiles fine and the LIVE database keeps working
(the relation is already there), while a FRESH install dies at that file — the exact class that
cost the from-zero acceptance run at migration 000061 (`UPDATE password_resets` while
000066_password_resets.sql is what creates it).

Scope kept honest: SQL comments are stripped (they name tables constantly) and anything inside a
`DO $$ ... $$` block is skipped, because those bodies are guarded by construction
(`IF EXISTS (SELECT ... pg_constraint ...)`), which is how 000044 legitimately touches
password_resets before 000066.

Usage: migration-order-check.py <repo-dir>   -> exit 0 clean, exit 1 with one line per defect.
"""
import glob, os, re, sys

repo = sys.argv[1] if len(sys.argv) > 1 else '.'
mig = os.path.join(repo, 'migrations')
files = sorted(glob.glob(os.path.join(mig, '*.sql')))
if not files:
    sys.exit('no migrations under ' + mig)

COMMENT = re.compile(r'--[^\n]*|/\*.*?\*/', re.S)
DOBLOCK = re.compile(r'DO\s+\$[a-z_]*\$.*?\$[a-z_]*\$', re.S | re.I)


def version(path):
    m = re.match(r'(\d+)', os.path.basename(path))
    return int(m.group(1)) if m else None


def stripped(path):
    sql = open(path).read()
    sql = DOBLOCK.sub(' ', COMMENT.sub(' ', sql))
    return COMMENT.sub(' ', sql)


created = {}
for f in files:
    v = version(f)
    if v is None:
        continue
    for m in re.finditer(r'CREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?(?:"?public"?\.)?"?([a-z0-9_]+)"?',
                         stripped(f), re.I):
        created.setdefault(m.group(1).lower(), (v, os.path.basename(f)))

REF = re.compile(r'\b(?:FROM|JOIN|UPDATE|INTO|TABLE)\s+(?:ONLY\s+)?(?:"?public"?\.)?"?([a-z_][a-z0-9_]*)"?', re.I)
SKIP = {'if', 'exists', 'only', 'select', 'table', 'public'}

bad = 0
seen = set()
for f in files:
    v = version(f)
    if v is None:
        continue
    for m in REF.finditer(stripped(f)):
        t = m.group(1).lower()
        if t in SKIP:
            continue
        if t in created and created[t][0] > v:
            key = (os.path.basename(f), t)
            if key in seen:
                continue
            seen.add(key)
            print('DEFECT %s (v%d) uses relation %s, created only by %s (v%d)'
                  % (os.path.basename(f), v, t, created[t][1], created[t][0]))
            bad += 1
print('migration-order: files=%d tables_created=%d forward_refs=%d' % (len(files), len(created), bad))
sys.exit(1 if bad else 0)
