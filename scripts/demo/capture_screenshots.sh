#!/usr/bin/env bash
# Capture clean Retina website screenshots of OFCH Desktop & CLI using isolated demo data.
# Never touches ~/.one-ai-company-ofch/ or real workspaces.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/../.." && pwd)"
OUT_DIR="${1:-$ROOT_DIR/docs/screenshots}"
APP_BIN="$ROOT_DIR/target/release/bundle/macos/OFCH.app/Contents/MacOS/oneai-harness"
DEMO_HOME="/tmp/ofch-demo-home"

mkdir -p "$OUT_DIR"

echo "1. Seeding isolated demo workspace..."
python3 "$SCRIPT_DIR/seed_demo.py"

if [[ ! -x "$APP_BIN" ]]; then
  echo "Error: $APP_BIN not found. Run 'cd apps/desktop && pnpm tauri build --bundles app' first." >&2
  exit 1
fi

capture_window() {
  local owner="$1"
  local outfile="$2"
  local wid
  wid="$(python3 - "$owner" <<'PY'
import sys, Quartz
target = sys.argv[1].lower()
wins = Quartz.CGWindowListCopyWindowInfo(Quartz.kCGWindowListOptionOnScreenOnly, Quartz.kCGNullWindowID)
best = None
for w in wins:
    owner = (w.get("kCGWindowOwnerName") or "").lower()
    name = (w.get("kCGWindowName") or "").lower()
    b = w.get("kCGWindowBounds") or {}
    if (target in owner or target in name) and float(b.get("Width", 0)) > 400:
        best = w.get("kCGWindowNumber")
        break
print(best or "")
PY
)"
  if [[ -z "$wid" ]]; then
    echo "Could not find window for '$owner'" >&2
    return 1
  fi
  screencapture -x -l "$wid" "$outfile"
  echo "  Saved $outfile (window $wid)"
}

echo "2. Launching OFCH Desktop in isolated demo mode (ONEAI_OFCH_HOME=$DEMO_HOME)..."
pkill -x oneai-harness 2>/dev/null || true
sleep 0.5

ONEAI_OFCH_HOME="$DEMO_HOME" "$APP_BIN" >/tmp/ofch-demo-app.log 2>&1 &
APP_PID=$!
sleep 3.5

echo "3. Capturing Desktop Onboarding screen..."
capture_window "OFCH" "$OUT_DIR/desktop-onboarding.png"

echo "4. Entering Preview mode and capturing Desktop Workbench (with live Mermaid artifact)..."
python3 - "$OUT_DIR/desktop-workbench.png" <<'PY'
import sys, time, subprocess, Quartz

out = sys.argv[1]
subprocess.run(["osascript", "-e", 'tell application "System Events" to set frontmost of process "oneai-harness" to true'])
time.sleep(0.3)
wins = Quartz.CGWindowListCopyWindowInfo(Quartz.kCGWindowListOptionOnScreenOnly, Quartz.kCGNullWindowID)
b = wid = None
for w in wins:
    owner = (w.get("kCGWindowOwnerName") or "")
    if ("OFCH" in owner or "oneai-harness" in owner.lower()) and float((w.get("kCGWindowBounds") or {}).get("Width", 0)) > 500:
        b, wid = w["kCGWindowBounds"], w["kCGWindowNumber"]
        break
if b and wid:
    cx = float(b["X"]) + float(b["Width"]) * 0.495
    cy = float(b["Y"]) + float(b["Height"]) * 0.552
    for ev_type in (Quartz.kCGEventMouseMoved, Quartz.kCGEventLeftMouseDown, Quartz.kCGEventLeftMouseUp):
        Quartz.CGEventPost(Quartz.kCGHIDEventTap, Quartz.CGEventCreateMouseEvent(None, ev_type, (cx, cy), Quartz.kCGMouseButtonLeft))
        time.sleep(0.08)
    time.sleep(1.5)
    subprocess.run(["screencapture", "-x", "-l", str(wid), out], check=True)
    print(f"  Saved {out} (window {wid})")
PY

echo "5. Stopping demo Desktop app..."
kill "$APP_PID" 2>/dev/null || true

echo "Done! Website-ready screenshots saved to $OUT_DIR"
