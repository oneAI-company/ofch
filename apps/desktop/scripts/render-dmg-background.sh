#!/usr/bin/env bash
# Renders src-tauri/dmg/background.html into background.tiff (normal and Retina size in one file).
set -euo pipefail
cd "$(dirname "$0")/../src-tauri/dmg"
CHROME="${CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
OUT="$(mktemp -d)"
trap 'rm -rf "$OUT"' EXIT
for scale in 1 2; do
  "$CHROME" --headless=new --disable-gpu --hide-scrollbars --allow-file-access-from-files --user-data-dir="$OUT/profile" \
    --window-size=660,420 --force-device-scale-factor=$scale --virtual-time-budget=8000 \
    --screenshot="$OUT/$scale.png" "file://$PWD/background.html" 2>/dev/null
done
sips -s dpiWidth 144 -s dpiHeight 144 "$OUT/2.png" >/dev/null
tiffutil -cathidpicheck "$OUT/1.png" "$OUT/2.png" -out background.tiff 2>/dev/null
[ -z "${PREVIEW:-}" ] || cp "$OUT/2.png" "$PREVIEW"
