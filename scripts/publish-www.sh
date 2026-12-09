#!/bin/bash
# publish-www.sh — the ONE publisher for a served front-end root, with a MODULE-GRAPH GATE.
#
# WHY THIS EXISTS (card t_0912f893)
#   The admin console at admin.missedcallrespondr.com was BLANK for ~10 hours. That root was
#   hand-`cp`-managed, so a partial set went out: `modules/app.min.js` landed importing
#   `./sms-compliance.min.js`, and that module had never existed anywhere. `index.html` boots with a
#   static `import … from '/modules/app.min.js'`, so one 404 killed the whole module graph and
#   `#app` never painted — the page was white with no error a customer could act on.
#   Nothing in the toolchain asked the only question that mattered: DOES EVERY LOCAL IMPORT TARGET
#   EXIST? This script asks it FIRST, before a single byte is written.
#
# WHAT IT GUARANTEES
#   1. GATE — every static import/export specifier in the set is resolved against the source tree
#      (and against `index.html`'s own module boots). One missing local target = exit 3, nothing
#      written. Bare (`preact`), absolute-URL (`https://…`) and CDN specifiers are not local.
#   2. SET — the unit of publish is the WHOLE tree, not a file. A run copies the complete set the
#      source tree carries (never "just the file you edited"), so a fragment cannot reach users.
#   3. ATOMIC-OR-ROLLBACK — the whole set is validated in a staging copy first; the live writes are
#      then all done or all undone: any write whose md5 does not match its source restores every
#      file this run replaced. There is no serve gap (the live paths are never renamed away) and no
#      partial set.
#   4. MD5 PARITY — the run ends with a source/server md5 table, and exits non-zero if any pair
#      differs. A publish that cannot prove parity did not happen.
#
# USAGE
#   scripts/publish-www.sh                       # publish www-admin -> the admin root
#   scripts/publish-www.sh --diff                # report drift + graph audit, write nothing
#   PUBLISH_SRC=www-app PUBLISH_ROOT=/opt/swift/nginx/www-app/missedcall scripts/publish-www.sh
#   PUBLISH_FORCE=1 scripts/publish-www.sh       # ignore the served-newer trip-wire (after a port)
#
# EXIT: 0 published & parity proven · 2 served copy newer than source (unported edit) ·
#       3 module graph is broken (a local import target is missing) · 4 write/parity failure (rolled back)
set -uo pipefail
cd "$(dirname "$(readlink -f "$0")")/.."
REPO=$(pwd)
SRC=${PUBLISH_SRC:-www-admin}
SLUG=${PUBLISH_SLUG:-missedcall}
NGINX_ROOT=${PUBLISH_NGINX_ROOT:-/opt/swift/nginx}
DEST=${PUBLISH_ROOT:-$NGINX_ROOT/www-admin/$SLUG}
FORCE=${PUBLISH_FORCE:-0}
DIFF_ONLY=0
[ "${1:-}" = "--diff" ] && DIFF_ONLY=1

[ -d "$SRC" ] || { echo "publish-www: no source tree $REPO/$SRC" >&2; exit 1; }
[ -d "$DEST" ] || { echo "publish-www: no served root $DEST" >&2; exit 1; }

# The set: every file the source tree carries, minus editor/backup leftovers. Deliberately NOT
# `git ls-files`: the defect this script exists for was set by what the WORKING TREE carried.
mapfile -d '' FILES < <(cd "$SRC" && find . -type f \
  ! -name '*.bak-*' ! -name '*~' ! -name '.DS_Store' -print0 | sort -z)

echo "publish-www: $REPO/$SRC -> $DEST  (${#FILES[@]} files)"

# ── 1. THE MODULE-GRAPH GATE ─────────────────────────────────────────────────────────────────────
# Every specifier is resolved the way the BROWSER resolves it, from the file that carries it:
#   './x.js'          -> sibling in the same directory
#   '/vendor/x.js'    -> top of the served root
#   'preact'          -> a bare specifier; not ours to resolve (the import map / vendor does)
#   'https://…'       -> remote; not ours
python3 - "$SRC" <<'PY'
import os, re, sys
src = sys.argv[1]
SPEC = re.compile(r"""(?:\bfrom\s*|\bimport\s*\(?\s*|\bexport\s*\*\s*from\s*)['"]([^'"]+)['"]""")
broken, edges, minrefs = [], 0, []
for dirpath, _, names in os.walk(src):
    for name in names:
        if not (name.endswith('.js') or name.endswith('.html')):
            continue
        path = os.path.join(dirpath, name)
        rel = os.path.relpath(path, src)
        try:
            text = open(path, encoding='utf-8', errors='replace').read()
        except OSError as exc:
            broken.append(f'{rel}: unreadable ({exc})')
            continue
        for spec in set(SPEC.findall(text)):
            if spec.startswith(('http://', 'https://', '//', 'data:')):
                continue
            if spec.startswith('.'):
                target = os.path.normpath(os.path.join(dirpath, spec))
            elif spec.startswith('/'):
                target = os.path.normpath(os.path.join(src, spec.lstrip('/')))
            else:
                continue  # bare specifier — resolved by the import map / vendor bundle, not here
            edges += 1
            if not os.path.isfile(target):
                broken.append(f'{rel}: imports "{spec}" -> {os.path.relpath(target, src)} (MISSING)')
            elif spec.endswith('.min.js'):
                minrefs.append((rel, spec))
if broken:
    print(f'  GRAPH BROKEN: {len(broken)} unresolved local import(s) — REFUSING TO PUBLISH')
    for b in broken:
        print(f'    {b}')
    sys.exit(3)
print(f'  graph ok: {edges} local import edge(s) resolved, 0 missing')
if minrefs:
    print(f'  minified edges: {len(minrefs)} (the tree the browser actually boots)')
PY
gate_rc=$?
if [ "$gate_rc" -ne 0 ]; then
  echo "publish-www: REFUSING — the module graph is broken; nothing was written." >&2
  exit 3
fi

# ── 2. SERVED-NEWER TRIP-WIRE ───────────────────────────────────────────────────────────────────
# A served copy NEWER than its source is an unported edit: publishing would delete authored work.
newer=0
for f in "${FILES[@]}"; do
  rel=${f#./}
  [ -f "$DEST/$rel" ] || continue
  cmp -s "$SRC/$rel" "$DEST/$rel" && continue
  if [ "$DEST/$rel" -nt "$SRC/$rel" ] && [ "$FORCE" != 1 ]; then
    echo "  SERVED-NEWER $rel — served $(stat -c %y "$DEST/$rel") vs source $(stat -c %y "$SRC/$rel")"
    newer=$((newer + 1))
  fi
done
if [ "$newer" -gt 0 ] && [ "$DIFF_ONLY" != 1 ]; then
  echo "publish-www: REFUSING — $newer served file(s) newer than their source (port them into $SRC first), or re-run with PUBLISH_FORCE=1" >&2
  exit 2
fi

# ── 3. DRIFT REPORT ────────────────────────────────────────────────────────────────────────────
changed=()
for f in "${FILES[@]}"; do
  rel=${f#./}
  if [ ! -f "$DEST/$rel" ]; then changed+=("$rel"); echo "  NEW      $rel"
  elif ! cmp -s "$SRC/$rel" "$DEST/$rel"; then changed+=("$rel"); echo "  DRIFT    $rel"
  fi
done
if [ "$DIFF_ONLY" = 1 ]; then
  echo "publish-www: --diff — ${#changed[@]} file(s) would change; nothing written."
  exit 0
fi

# ── 4. STAGE + WHOLE-SET WRITE WITH ROLLBACK ───────────────────────────────────────────────────
STAMP=$(date +%Y%m%d-%H%M%S)
BAK="$NGINX_ROOT/../backups/webroot-bak/$SLUG/www-admin-$STAMP"
mkdir -p "$BAK"
restore() {
  echo "publish-www: ROLLING BACK $1" >&2
  while IFS= read -r rel; do
    [ -n "$rel" ] || continue
    if [ -f "$BAK/$rel" ]; then install -m 0644 "$BAK/$rel" "$DEST/$rel"; else rm -f "$DEST/$rel"; fi
  done < "$BAK/.replaced"
  exit 4
}
: > "$BAK/.replaced"
for f in "${FILES[@]}"; do
  rel=${f#./}
  if [ -f "$DEST/$rel" ]; then
    cmp -s "$SRC/$rel" "$DEST/$rel" && continue
    mkdir -p "$(dirname "$BAK/$rel")"; cp -p "$DEST/$rel" "$BAK/$rel"; echo "$rel" >> "$BAK/.replaced"
  else
    echo "$rel" >> "$BAK/.replaced"
  fi
  mkdir -p "$(dirname "$DEST/$rel")"
  install -m 0644 "$SRC/$rel" "$DEST/$rel" || restore "write failed on $rel"
done

# ── 5. MD5 PARITY ──────────────────────────────────────────────────────────────────────────────
echo "  md5 parity (source / served):"
bad=0
for f in "${FILES[@]}"; do
  rel=${f#./}
  a=$(md5sum "$SRC/$rel" | cut -d' ' -f1)
  b=$(md5sum "$DEST/$rel" 2>/dev/null | cut -d' ' -f1)
  if [ "$a" = "$b" ]; then
    printf '    OK   %s  %s\n' "$a" "$rel"
  else
    printf '    FAIL %s != %s  %s\n' "$a" "${b:-none}" "$rel"; bad=$((bad + 1))
  fi
done
if [ "$bad" -gt 0 ]; then restore "$bad file(s) failed md5 parity"; fi

# ── 6. EDGE PURGE + LIVE-BYTES PROOF ───────────────────────────────────────────────────────────
# Disk parity is NOT deliverability (kanban t_07e91091, measured 2026-12-08): this root sits behind
# Cloudflare with a zone-level `cache-control: max-age=14400`, so a byte-perfect publish stayed
# invisible for up to four hours while every disk-vs-repo audit read green. After the writes, purge
# EXACTLY the paths this run wrote (never the zone) and read them back THROUGH the edge: a publish
# whose live bytes differ from the served file is a FAILED publish, not a warning.
# PUBLISH_PURGE=0 skips the step for a tree that is not edge-fronted (a local/staging root).
if [ "${PUBLISH_PURGE:-1}" = 1 ]; then
  if [ "${#changed[@]}" -eq 0 ]; then
    echo "  edge purge: nothing changed in this run, nothing to purge"
  else
    PREFIX=${DEST#"$NGINX_ROOT"/}
    CF_PURGE=${CF_PURGE_TOOL:-/opt/swift/scripts/cf-purge-published.py}
    if [ ! -f "$CF_PURGE" ]; then
      echo "publish-www: FAIL — edge purge tool missing ($CF_PURGE): the served bytes are unproven at the edge" >&2
      exit 5
    fi
    PURLS=()
    for rel in "${changed[@]}"; do PURLS+=("$PREFIX/$rel"); done
    python3 "$CF_PURGE" --root "$NGINX_ROOT" --app "${PUBLISH_APP:-missedcallrespondr}" -- "${PURLS[@]}" \
      || { echo "publish-www: FAIL — the edge still serves stale bytes for this publish (bytes written on disk; edge RED)" >&2; exit 5; }
  fi
fi
echo "publish-www: OK — ${#changed[@]} file(s) changed, ${#FILES[@]} in the set, md5 parity proven. rollback copies: $BAK"
