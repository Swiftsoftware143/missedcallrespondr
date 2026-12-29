#!/bin/bash
# Parity guard: MissedCall Respondr's copy of the fleet-shared block-map canvas must stay
# byte-identical to the canonical master (/opt/swift/shared/js/flow-canvas.js + .css), and the
# campaign builder adapter (flow-canvas.js) must be the same file in the crate's UI and in both
# served consoles. Fails on any drift. Same guard Agent Hub runs (web/scripts/flow-canvas-parity.sh).
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")/.."
master=/opt/swift/shared/js
[ -f "$master/flow-canvas.js" ] || { echo "flow-canvas parity: canonical master $master/flow-canvas.js not found (this guard runs on the fleet host)" >&2; exit 2; }
copies=(
  crates/respondr-voice-text/ui/shared
  www-app/dashboard/modules/campaigns/shared
  www-admin/modules/campaigns/shared
)
rc=0
for d in "${copies[@]}"; do
  for f in flow-canvas.js flow-canvas.css; do
    if ! cmp -s "$master/$f" "$d/$f"; then
      echo "flow-canvas parity FAILED: $d/$f differs from $master/$f" >&2
      rc=1
    fi
  done
done
# The adapter is Respondr's own file (NODE_TYPES, ports, quickCheck + the shared canvas);
# the crate copy is the source and the two served consoles carry it verbatim.
for d in www-app/dashboard/modules/campaigns www-admin/modules/campaigns; do
  if ! cmp -s crates/respondr-voice-text/ui/flow-canvas.js "$d/flow-canvas.js"; then
    echo "flow-canvas parity FAILED: $d/flow-canvas.js differs from crates/respondr-voice-text/ui/flow-canvas.js" >&2
    rc=1
  fi
done
[ "$rc" = 0 ] && echo "flow-canvas parity OK ($(grep -o 'FLOW_CANVAS_VERSION = "[^"]*"' "$master/flow-canvas.js" | head -1))"
exit $rc
