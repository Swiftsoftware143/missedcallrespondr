#!/bin/bash
# minify-www-admin.sh — regenerate www-admin/modules/*.min.js FROM their .js sources.
#
# WHY (card t_0912f893): the console's minified modules had been hand-edited. A hand-edited
# `leads.min.js` drifted from `leads.js` (it kept stale code and imported a different specifier
# than every sibling), and a hand-set publish shipped `app.min.js` importing a module that did not
# exist — which 404'd one edge of the module graph and left the whole admin console BLANK for ~10h.
# A `.min.js` file is a BUILD ARTEFACT: never edit it by hand, regenerate it here.
#
# USAGE
#   scripts/minify-www-admin.sh                    # every module that has a .js source
#   scripts/minify-www-admin.sh app.js leads.js    # only the ones you name
#
# The rewrite rule: a source module imports its siblings as `./name.js` (that is what the browser
# loads in the un-minified tree). The minified tree only ships `.min.js`, so every RELATIVE
# specifier is rewritten to `./name.min.js`. Bare/absolute specifiers are left alone.
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")/.."
MODDIR=www-admin/modules
command -v terser >/dev/null || { echo "minify-www-admin: terser not installed" >&2; exit 1; }

if [ "$#" -gt 0 ]; then
  SOURCES=("$@")
else
  SOURCES=()
  # Top level, the campaigns/ subdir (the voice+texting crate UI mounts there) AND its shared/
  # subdir (the fleet-shared flow-canvas module): a subdir module is a served module too, so its
  # .min.js twin must be regenerated with it.
  while IFS= read -r f; do SOURCES+=("${f#"$MODDIR"/}"); done < <(ls "$MODDIR"/*.js "$MODDIR"/campaigns/*.js "$MODDIR"/campaigns/shared/*.js 2>/dev/null | grep -v '\.min\.js$')
fi

for name in "${SOURCES[@]}"; do
  name=${name#"$MODDIR"/}
  src="$MODDIR/$name"
  out="$MODDIR/${name%.js}.min.js"
  [ -f "$src" ] || { echo "minify-www-admin: no source $src" >&2; exit 1; }
  # A .js source that is itself minified (one huge line) is NOT a source: refuse rather than
  # freeze a minified file as if it were authored code.
  if [ "$(wc -l <"$src")" -le 2 ] && [ "$(wc -c <"$src")" -gt 4000 ]; then
    echo "minify-www-admin: REFUSING $src — it looks minified; point me at the authored source" >&2
    exit 1
  fi
  tmp="$(mktemp)"
  terser "$src" --module -c -m -o "$tmp"
  # ./sibling.js -> ./sibling.min.js (quoted with ' or ")
  sed -E -i "s#(from[[:space:]]*[\"']\./[A-Za-z0-9_./-]+)\.js([\"'])#\1.min.js\2#g; s#(import[[:space:]]*[\"']\./[A-Za-z0-9_./-]+)\.js([\"'])#\1.min.js\2#g" "$tmp"
  install -m 0644 "$tmp" "$out"
  rm -f "$tmp"
  printf '  min %-24s %6s -> %6s  %s\n' "$name" "$(wc -c <"$src")" "$(wc -c <"$out")" "$(md5sum "$out" | cut -d' ' -f1)"
done
