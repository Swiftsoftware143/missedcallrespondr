#!/usr/bin/env python3
"""check-legacy-tenant-columns.py — the legacy tenant-column name gate.

WHY: the fleet settled on ONE name for the tenant column, `tenant_id`. Two apps still carried
columns spelled `aid` (an email-template marker) and `account_id` (the checkout owner). A rename
that leaves ONE predicate behind is worse than no rename: the query still parses against the old
name in tests that mock the pool, and only production answers `42703 column does not exist`.

WHAT IT CHECKS (two arms, so a passing SQL scan cannot hide a wrong schema):
  1. SOURCE ARM — every Rust string literal in <root>/src. Comments are stripped FIRST (prose that
     says "aid IS NULL" is documentation, not a predicate), and only literal *contents* are read,
     so a Rust identifier that happens to be called `account_id` (`let account_id = ...`, a struct
     field of an unrelated model) is NOT a hit. What the arm catches is exactly the text that would
     be sent to Postgres.
  2. CATALOG ARM — when a database URL is available, no table column in `public` may still be named
     `aid` or `account_id`. This is the proof the migration actually landed, not that the code
     agrees with itself.

Usage:
  scripts/arch/check-legacy-tenant-columns.py --root .                 # source arm only
  DATABASE_URL=postgres://… scripts/arch/check-legacy-tenant-columns.py --root .   # both arms
  scripts/arch/check-legacy-tenant-columns.py --root /tmp/fixture      # gate's own fixture test
Exit: 0 clean, 1 legacy name found, 2 cannot run.
"""
import argparse
import os
import re
import sys

# A legacy name must be a WHOLE token: `paid`, `tenant-aid` and `account_idx` are not the column.
LEGACY = re.compile(r"(?<![\w-])(aid|account_id)(?![\w-])", re.IGNORECASE)

# Stripped before scanning: `//` line comments, `/* */` block comments (Rust nests them), and doc
# comments. A comment mentioning the old column is stale prose — it fails review, not the build.
SQLISH_KEYWORDS = re.compile(
    r"\b(?:select|insert|update|delete|where|from|join|set|values|returning|and|or|create|alter|drop|with)\b",
    re.IGNORECASE,
)

# `<expr> AS account_id` DECLARES an output name; it does not reference the legacy column. The admin
# portfolio report keeps `t.id AS account_id` as its wire field (the console reads it), so the gate
# counts those separately instead of failing on a name that is not a column.
ALIAS_DECL = re.compile(r"\bAS\s+$", re.IGNORECASE)


def inside_format_placeholder(lit: str, pos: int) -> bool:
    """True when the token at `pos` sits inside a Rust format placeholder (`{aid}`, `{account_id:?}`).

    A log line like `tracing::error!("leads.create: … for tenant {aid}")` is not a predicate: the
    braces make it a value interpolation, and `leads.create` merely made the literal look SQL-ish.
    `{{`/`}}` are literal braces and do not open/close a placeholder.
    """
    depth = 0
    i = 0
    while i < len(lit):
        if i == pos:
            return depth > 0
        ch = lit[i]
        if ch == "{":
            if i + 1 < len(lit) and lit[i + 1] == "{":
                i += 2
                continue
            depth += 1
        elif ch == "}":
            if i + 1 < len(lit) and lit[i + 1] == "}":
                i += 2
                continue
            if depth:
                depth -= 1
        i += 1
    return False


def strip_comments_and_collect_literals(src: str):
    """Return [(line_no, literal_text)] for every string literal, comments removed.

    Handles `"..."` with escapes, raw strings `r"..."`, `r#"..."#`, `r##"..."##`, and `'x'` char
    literals. Anything outside a literal is ignored, which is what keeps Rust identifiers safe.
    """
    literals = []
    i = 0
    line = 1
    n = len(src)
    while i < n:
        c = src[i]
        if c == "\n":
            line += 1
            i += 1
            continue
        # line comment
        if src.startswith("//", i):
            j = src.find("\n", i)
            i = n if j < 0 else j
            continue
        # block comment (nesting, as Rust allows)
        if src.startswith("/*", i):
            depth = 1
            i += 2
            while i < n and depth:
                if src.startswith("/*", i):
                    depth += 1
                    i += 2
                elif src.startswith("*/", i):
                    depth -= 1
                    i += 2
                else:
                    if src[i] == "\n":
                        line += 1
                    i += 1
            continue
        # raw string: r"..." / r#"..."# / r##"..."##
        m = re.match(r'r(#*)"', src[i:])
        if m and (i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_")):
            hashes = m.group(1)
            start_line = line
            i += 2 + len(hashes)
            closer = '"' + hashes
            j = src.find(closer, i)
            if j < 0:
                j = n
            text = src[i:j]
            literals.append((start_line, text))
            line += text.count("\n")
            i = min(j + len(closer), n)
            continue
        # byte string b"..." / br#"..."#: treat the b as a prefix and fall through
        if c == "b" and i + 1 < n and src[i + 1] in '"r' and (
            i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_")
        ):
            m = re.match(r'br(#*)"', src[i:])
            if m:
                hashes = m.group(1)
                start_line = line
                i += 3 + len(hashes)
                closer = '"' + hashes
                j = src.find(closer, i)
                if j < 0:
                    j = n
                text = src[i:j]
                literals.append((start_line, text))
                line += text.count("\n")
                i = min(j + len(closer), n)
                continue
            i += 1  # the quote itself is handled next pass
            continue
        # normal string
        if c == '"':
            start_line = line
            i += 1
            buf = []
            while i < n:
                ch = src[i]
                if ch == "\\" and i + 1 < n:
                    nxt = src[i + 1]
                    if nxt == "\n":
                        line += 1
                    buf.append({"n": "\n", "t": "\t", "r": "\r"}.get(nxt, nxt))
                    i += 2
                    continue
                if ch == '"':
                    i += 1
                    break
                if ch == "\n":
                    line += 1
                buf.append(ch)
                i += 1
            literals.append((start_line, "".join(buf)))
            continue
        # char literal / lifetime: only skip a real 'x' or '\n'
        if c == "'":
            m = re.match(r"'(\\.|[^\\'])'", src[i:])
            if m:
                i += m.end()
                continue
            i += 1
            continue
        i += 1
    return literals


def scan_source(root: str):
    """Return (hits, aliases_ignored, files_scanned). A hit is (path, line, snippet, name)."""
    src_dir = os.path.join(root, "src")
    if not os.path.isdir(src_dir):
        print(f"  legacy-tenant-cols: NO_SRC_DIR {src_dir}")
        return None, 0, 0
    hits = []
    aliases = 0
    files = 0
    for dirpath, _dirnames, filenames in os.walk(src_dir):
        for fn in sorted(filenames):
            if not fn.endswith(".rs") or fn.endswith(".rs.txt"):
                continue
            path = os.path.join(dirpath, fn)
            files += 1
            try:
                text = open(path, encoding="utf-8", errors="replace").read()
            except OSError as e:
                print(f"  legacy-tenant-cols: UNREADABLE {path}: {e}")
                return None, files
            for line, lit in strip_comments_and_collect_literals(text):
                for m in LEGACY.finditer(lit):
                    # only payloads that look like SQL: an English sentence or a canary token that
                    # happens to contain the word "aid" is not a query.
                    if not SQLISH_KEYWORDS.search(lit):
                        continue
                    # `{aid}` / `{account_id}` is a Rust format placeholder (a value interpolation),
                    # not a column reference — e.g. a log line that mentions `leads.create`.
                    if inside_format_placeholder(lit, m.start()):
                        continue
                    if ALIAS_DECL.search(lit[max(0, m.start() - 4) : m.start()]):
                        aliases += 1
                        continue
                    snippet = " ".join(lit[max(0, m.start() - 40) : m.end() + 40].split())
                    hits.append(
                        (
                            os.path.relpath(path, root),
                            line + lit[: m.start()].count("\n"),
                            snippet,
                            m.group(1).lower(),
                        )
                    )
    return hits, aliases, files


def scan_catalog(url: str):
    """Return [(table, column)] of surviving legacy columns, or None if the query could not run."""
    try:
        import psycopg2  # type: ignore
    except ImportError:
        psycopg2 = None
    sql = (
        "select table_name, column_name from information_schema.columns "
        "where table_schema='public' and lower(column_name) in ('aid','account_id') "
        "order by table_name, column_name"
    )
    if psycopg2 is not None:
        try:
            conn = psycopg2.connect(url, connect_timeout=8)
            with conn.cursor() as cur:
                cur.execute(sql)
                rows = [(r[0], r[1]) for r in cur.fetchall()]
            conn.close()
            return rows
        except Exception as e:  # noqa: BLE001 - any driver error means "could not run"
            print(f"  legacy-tenant-cols: CATALOG_UNAVAILABLE {type(e).__name__}")
            return None
    # fall back to psql, which every app host has
    import subprocess

    try:
        out = subprocess.run(
            ["psql", url, "-tA", "-F", "|", "-c", sql],
            capture_output=True,
            text=True,
            timeout=20,
        )
    except (OSError, subprocess.SubprocessError) as e:
        print(f"  legacy-tenant-cols: CATALOG_UNAVAILABLE {type(e).__name__}")
        return None
    if out.returncode != 0:
        print(f"  legacy-tenant-cols: CATALOG_UNAVAILABLE psql rc={out.returncode}")
        return None
    rows = []
    for line in out.stdout.strip().splitlines():
        if "|" in line:
            t, c = line.split("|", 1)
            rows.append((t, c))
    return rows


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=".", help="repo root (must contain src/)")
    ap.add_argument("--skip-catalog", action="store_true")
    args = ap.parse_args()

    root = os.path.abspath(args.root)
    hits, aliases, files = scan_source(root)
    if hits is None:
        return 2

    ok = True
    for path, line, snippet, name in hits[:20]:
        print(f"  LEGACY_COLUMN {path}:{line} [{name}] {snippet}")
    if len(hits) > 20:
        print(f"  LEGACY_COLUMN ... and {len(hits) - 20} more")
    if hits:
        ok = False

    catalog = None
    if not args.skip_catalog:
        url = os.environ.get("MIGRATION_DATABASE_URL") or os.environ.get("DATABASE_URL") or ""
        if url:
            catalog = scan_catalog(url)
            if catalog is None:
                ok = False  # a database that cannot be read is not a pass
            else:
                for table, column in catalog:
                    print(f"  LEGACY_COLUMN public.{table}.{column}")
                if catalog:
                    ok = False

    catalog_bit = "catalog=skipped" if catalog is None else f"catalog_legacy_cols={len(catalog)}"
    print(
        f"  legacy-tenant-cols: src_files={files} src_hits={len(hits)} "
        f"output_aliases_ignored={aliases} {catalog_bit} -> {'PASS' if ok else 'FAIL'}"
    )
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
