#!/usr/bin/env bash
# Capture any macOS window by owner/title substring with native Retina shadow.
set -euo pipefail
OWNER="${1:?Usage: capture_window.sh <window-owner-substring> <output.png>}"
OUT="${2:?Usage: capture_window.sh <window-owner-substring> <output.png>}"
mkdir -p "$(dirname "$OUT")"

WID="$(python3 - "$OWNER" <<'PY'
import sys, Quartz
target = sys.argv[1].lower()
wins = Quartz.CGWindowListCopyWindowInfo(Quartz.kCGWindowListOptionOnScreenOnly, Quartz.kCGNullWindowID)
for w in wins:
    owner = (w.get("kCGWindowOwnerName") or "").lower()
    name = (w.get("kCGWindowName") or "").lower()
    b = w.get("kCGWindowBounds") or {}
    if (target in owner or target in name) and float(b.get("Width", 0)) > 300:
        print(w.get("kCGWindowNumber"))
        break
PY
)"
if [[ -z "$WID" ]]; then
  echo "Window matching '$OWNER' not found." >&2
  exit 1
fi
screencapture -x -l "$WID" "$OUT"
echo "Captured $OUT (window $WID)"
