#!/usr/bin/env bash
# Capture Retina screenshots of the OFCH Desktop demo workbench across all 12 built-in themes
# plus the Appearance & Custom Themes Studio.
# Uses isolated /tmp/ofch-demo-home data — never touches ~/.one-ai-company-ofch/.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/../.." && pwd)"
OUT_DIR="${1:-$ROOT_DIR/docs/screenshots/themes}"
ONLY_SLUG="${2:-}"
APP_BUNDLE="$ROOT_DIR/target/release/bundle/macos/One Fucking Cheap Harness.app"
APP_BIN="$APP_BUNDLE/Contents/MacOS/oneai-harness"
DEMO_HOME="/tmp/ofch-demo-home"
TMP_PNG_DIR="/tmp/ofch-theme-shots"

mkdir -p "$OUT_DIR" "$TMP_PNG_DIR"
rm -f "$TMP_PNG_DIR"/*.png

echo "1. Seeding isolated demo workspace..."
python3 "$SCRIPT_DIR/seed_demo.py"
if [[ -n "$ONLY_SLUG" && "$ONLY_SLUG" != "studio" ]]; then
  python3 - "$DEMO_HOME/settings.json" "$ONLY_SLUG" <<'PY'
import json, sys
p, slug = sys.argv[1], sys.argv[2]
d = json.load(open(p))
d["theme"] = slug
json.dump(d, open(p, "w"), indent=2)
PY
fi

if [[ ! -x "$APP_BIN" ]]; then
  echo "Error: $APP_BIN not found. Run 'cd apps/desktop && pnpm tauri build --bundles app' first." >&2
  exit 1
fi

echo "2. Launching OFCH Desktop in isolated demo mode (ONEAI_OFCH_HOME=$DEMO_HOME)..."
pkill -x oneai-harness 2>/dev/null || true
sleep 0.6

ONEAI_OFCH_HOME="$DEMO_HOME" "$APP_BIN" >/tmp/ofch-demo-themes-app.log 2>&1 &
APP_PID=$!
trap 'kill "$APP_PID" 2>/dev/null || true' EXIT
sleep 3.8

echo "3. Driving Command Palette to capture all 12 built-in themes + Theme Studio..."
python3 - "$TMP_PNG_DIR" "$ONLY_SLUG" <<'PY'
import subprocess
import sys
import time
import Quartz

out_dir = sys.argv[1]
only_slug = sys.argv[2] if len(sys.argv) > 2 else ""

THEMES = [
    ("light", "OFCH Light"),
    ("dark", "OFCH Dark"),
    ("dracula", "Dracula"),
    ("catppuccin-mocha", "Catppuccin Mocha"),
    ("one-dark-pro", "One Dark Pro"),
    ("tokyo-night", "Tokyo Night"),
    ("gruvbox-dark", "Gruvbox Dark"),
    ("nord-frost", "Nord"),
    ("rose-pine", "Rosé Pine"),
    ("solarized-linen", "Solarized Light"),
    ("paper-sepia", "Archival Sepia"),
    ("swiss-editorial", "Swiss Editorial"),
]

def focus_app():
    subprocess.run(
        [
            "osascript",
            "-e",
            'tell application "System Events" to tell (first process whose name contains "oneai-harness") to set frontmost to true',
        ],
        check=False,
    )
    time.sleep(0.5)

def click_preview(wid, b):
    # Click dead center on "Preview app first" (measured rel_x=0.5026, rel_y=0.6448)
    focus_app()
    cx = float(b["X"]) + float(b["Width"]) * 0.5026
    cy = float(b["Y"]) + float(b["Height"]) * 0.6448
    click(cx, cy)
    time.sleep(2.0)

def find_window():
    wins = Quartz.CGWindowListCopyWindowInfo(
        Quartz.kCGWindowListOptionOnScreenOnly, Quartz.kCGNullWindowID
    )
    for w in wins:
        owner = w.get("kCGWindowOwnerName") or ""
        name = w.get("kCGWindowName") or ""
        b = w.get("kCGWindowBounds") or {}
        if ("Harness" in owner or "oneai-harness" in owner.lower() or "Harness" in name) and float(b.get("Width", 0)) > 500:
            return w["kCGWindowNumber"], b
    return None, None

def click(x: float, y: float):
    for ev_type in (
        Quartz.kCGEventMouseMoved,
        Quartz.kCGEventLeftMouseDown,
        Quartz.kCGEventLeftMouseUp,
    ):
        Quartz.CGEventPost(
            Quartz.kCGHIDEventTap,
            Quartz.CGEventCreateMouseEvent(None, ev_type, (x, y), Quartz.kCGMouseButtonLeft),
        )
        time.sleep(0.1)

def run_cmdk(query: str):
    # Use clipboard paste (Cmd+V) so macOS never drops characters or accents
    subprocess.run(["pbcopy"], input=query.encode("utf-8"), check=True)
    script = '''
tell application "System Events"
  tell process "oneai-harness"
    set frontmost to true
    key code 53
    delay 0.15
    keystroke "k" using command down
    delay 0.55
    keystroke "a" using command down
    delay 0.12
    keystroke "v" using command down
    delay 0.45
    key code 36
  end tell
end tell
'''
    subprocess.run(["osascript", "-e", script], check=True)

focus_app()
wid, b = find_window()
if not wid or not b:
    raise RuntimeError("Could not locate OFCH Desktop window")

# Dismiss Onboarding into Preview workbench ("Preview app first" button)
click_preview(wid, b)

# Capture each of the 12 built-in themes
for slug, label in THEMES:
    if only_slug and slug != only_slug:
        continue
    if only_slug != slug:
        run_cmdk(f"Theme: {label}")
    time.sleep(1.4)  # allow Mermaid diagram & CSS transitions to settle
    out_png = f"{out_dir}/theme-{slug}.png"
    subprocess.run(["screencapture", "-x", "-l", str(wid), out_png], check=True)
    print(f"  Captured {slug} ({label}) -> {out_png}")

if not only_slug or only_slug == "studio":
    # Switch back to OFCH Light and capture the Appearance & Themes Studio view
    run_cmdk("Theme: OFCH Light")
    time.sleep(0.8)
    run_cmdk("Appearance & Custom Themes Studio")
    time.sleep(1.0)
    studio_png = f"{out_dir}/theme-studio.png"
    subprocess.run(["screencapture", "-x", "-l", str(wid), studio_png], check=True)
    print(f"  Captured Theme Studio -> {studio_png}")
PY

echo "4. Compressing screenshots to crisp WebP in $OUT_DIR..."
for png in "$TMP_PNG_DIR"/*.png; do
  base="$(basename "$png" .png)"
  cwebp -quiet -q 84 -resize 1440 0 "$png" -o "$OUT_DIR/$base.webp"
  echo "  Saved $OUT_DIR/$base.webp ($(du -h "$OUT_DIR/$base.webp" | awk '{print $1}'))"
done

echo "Done! All theme screenshots saved to $OUT_DIR"
