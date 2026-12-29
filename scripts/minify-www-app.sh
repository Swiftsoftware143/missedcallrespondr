#!/bin/bash
# minify-www-app.sh — regenerate www-app/dashboard/modules/*.min.js FROM their .js sources.
#
# The customer console (www-app/dashboard/index.html) boots from the .min.js twins, exactly like
# the admin console does (scripts/minify-www-admin.sh). A `.min.js` file is a BUILD ARTEFACT:
# never edit it by hand, regenerate it here and commit both files together.
#
# USAGE
#   scripts/minify-www-app.sh                    # every module that has a .js source
#   scripts/minify-www-app.sh integrations.js    # only the ones you name
#
# The rewrite rule: a source module imports its siblings as `./name.js`; the minified tree only
# ships `.min.js`, so every RELATIVE specifier is rewritten to `./name.min.js`.
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")/.."
MODDIR=www-app/dashboard/modules
command -v terser >/dev/null || { echo "minify-www-app: terser not installed" >&2; exit 1; }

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
  [ -f "$src" ] || { echo "minify-www-app: no source $src" >&2; exit 1; }
  if [ "$(wc -l <"$src")" -le 2 ] && [ "$(wc -c <"$src")" -gt 4000 ]; then
    echo "minify-www-app: REFUSING $src — it looks minified; point me at the authored source" >&2
    exit 1
  fi
  tmp="$(mktemp)"
  terser "$src" --module -c -m -o "$tmp"
  sed -E -i "s#(from[[:space:]]*[\"']\./[A-Za-z0-9_./-]+)\.js([\"'])#\1.min.js\2#g; s#(import[[:space:]]*[\"']\./[A-Za-z0-9_./-]+)\.js([\"'])#\1.min.js\2#g" "$tmp"
  install -m 0644 "$tmp" "$out"
  rm -f "$tmp"
  printf '  min %-24s %6s -> %6s  %s\n' "$name" "$(wc -c <"$src")" "$(wc -c <"$out")" "$(md5sum "$out" | cut -d' ' -f1)"
done
