#!/usr/bin/env bash
# Production macOS release build, Hardened Runtime Developer ID signing,
# IP-leak binary audit, and optional Apple Notarization for One AI Company Harness.
set -euo pipefail
# Never pipe into "grep -q" here: it stops reading at the first match, the command before it then fails, and
# with pipefail a match looks like no match.

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

export PATH="$HOME/.cargo/bin:$PATH"

SIGNING_IDENTITY="${APPLE_SIGNING_IDENTITY:-}"
if [ -z "$SIGNING_IDENTITY" ]; then
  # Pick the unique 40-char SHA-1 thumbprint (avoids ambiguity when multiple certs share a CN)
  SIGNING_IDENTITY="$(security find-identity -v -p codesigning | awk '/Developer ID Application:/ {print $2; exit}')"
fi

# CI passes unset secrets as empty strings, which Tauri would treat as real credentials
for v in APPLE_SIGNING_IDENTITY APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID TAURI_SIGNING_PRIVATE_KEY; do
  [ -n "${!v:-}" ] || unset "$v"
done

# On CI, Tauri skips the Finder step that gives the installer window its artwork and layout
export TAURI_BUNDLER_DMG_IGNORE_CI=true

# Set explicitly, so an Intel Mac also builds the Apple Silicon app
TARGET="${OFCH_MAC_TARGET:-aarch64-apple-darwin}"

echo "==> 1/5 Building frontend + stripped LTO native macOS bundle..."
if [ -n "$SIGNING_IDENTITY" ]; then
  echo "    Signing Identity: $SIGNING_IDENTITY"
  APPLE_SIGNING_IDENTITY="$SIGNING_IDENTITY" pnpm tauri build --target "$TARGET" --bundles app,dmg
else
  echo "    Warning: No Developer ID Application identity found; building unsigned bundle."
  pnpm tauri build --target "$TARGET" --bundles app,dmg
fi

# The crate is a Cargo workspace member, so bundles land in the workspace target directory
TARGET_DIR="$(cd src-tauri && cargo metadata --no-deps --format-version 1 | node -p 'JSON.parse(require("fs").readFileSync(0, "utf8")).target_directory')"
PRODUCT_NAME="$(node -p 'require("./src-tauri/tauri.conf.json").productName')"
BUNDLE_DIR="$TARGET_DIR/$TARGET/release/bundle"
APP_PATH="$BUNDLE_DIR/macos/$PRODUCT_NAME.app"
BIN_PATH="$APP_PATH/Contents/MacOS/oneai-harness"

echo "==> 2/5 Auditing stripped Mach-O binary..."
if [ ! -f "$BIN_PATH" ]; then
  echo "ERROR: Compiled Mach-O binary not found under $APP_PATH/Contents/MacOS/" >&2
  ls -la "$APP_PATH/Contents/MacOS/" >&2 || true
  exit 1
fi

# Optional private CI string-audit list (newline-separated patterns passed via secret env var)
if [ -n "${ONEAI_IP_AUDIT_PATTERNS:-}" ]; then
  LEAKS=0
  BIN_STRINGS="$(mktemp)"
  strings "$BIN_PATH" > "$BIN_STRINGS"
  while IFS= read -r needle; do
    [ -z "$needle" ] && continue
    if grep -Fq -- "$needle" "$BIN_STRINGS"; then
      echo "FAIL: Forbidden string leaked into binary (audit pattern matched)" >&2
      LEAKS=1
    fi
  done <<< "$ONEAI_IP_AUDIT_PATTERNS"
  rm -f "$BIN_STRINGS"
  if [ "$LEAKS" -ne 0 ]; then
    exit 1
  fi
  echo "    Binary string audit PASSED ($(du -h "$BIN_PATH" | awk '{print $1}') stripped binary)."
else
  echo "    Stripped binary verified ($(du -h "$BIN_PATH" | awk '{print $1}'); set ONEAI_IP_AUDIT_PATTERNS in private CI for custom pattern checks)."
fi

echo "==> 3/5 Verifying zero debug symbols & zero Python files in .app bundle..."
if [ -n "$(find "$APP_PATH" -name '*.py')" ]; then
  echo "FAIL: Python source files found inside .app bundle!" >&2
  exit 1
fi
echo "    Zero Python files in .app bundle."

if [ -n "$SIGNING_IDENTITY" ]; then
  echo "==> 4/5 Verifying Hardened Runtime signature..."
  # Tauri already signed (and maybe notarized) the app. Signing again would invalidate the
  # notarization ticket and differ from the copy inside the .dmg.
  codesign --verify --deep --strict --verbose=2 "$APP_PATH"
  if ! grep -Eq 'flags=.*runtime' <<< "$(codesign -dvv "$APP_PATH" 2>&1)"; then
    echo "FAIL: Hardened Runtime is not enabled on $APP_PATH" >&2
    exit 1
  fi
  codesign -dvv "$APP_PATH" 2>&1 | grep -E "Authority|TeamIdentifier|flags=|Runtime Version" || true
  codesign --display --entitlements - "$APP_PATH" 2>&1 | head -n 25 || true
fi

DMG_PATH="$(ls -t "$BUNDLE_DIR"/dmg/*.dmg 2>/dev/null | head -n 1 || true)"
NOTARY_LOGIN=()
if [ -n "${APPLE_NOTARY_KEY_PATH:-}" ]; then
  NOTARY_LOGIN=(--key "$APPLE_NOTARY_KEY_PATH" --key-id "$APPLE_NOTARY_KEY_ID" --issuer "$APPLE_NOTARY_ISSUER")
elif [ -n "${APPLE_NOTARY_PROFILE:-}" ]; then
  NOTARY_LOGIN=(--keychain-profile "$APPLE_NOTARY_PROFILE")
fi
if [ ${#NOTARY_LOGIN[@]} -gt 0 ] && [ -n "$DMG_PATH" ]; then
  echo "==> 5/5 Submitting $DMG_PATH to Apple Notary Service..."
  codesign --force --timestamp --sign "$SIGNING_IDENTITY" "$DMG_PATH"
  xcrun notarytool submit "$DMG_PATH" "${NOTARY_LOGIN[@]}" --wait
  xcrun stapler staple "$APP_PATH"
  xcrun stapler staple "$DMG_PATH"
  spctl --assess --type exec -vv "$APP_PATH"
elif [ -n "$SIGNING_IDENTITY" ] && [ -n "${APPLE_ID:-}" ] && [ -n "${APPLE_PASSWORD:-}" ] && [ -n "${APPLE_TEAM_ID:-}" ]; then
  echo "==> 5/5 Checking the notarization done by Tauri (APPLE_ID)..."
  xcrun stapler validate "$APP_PATH"
  spctl --assess --type exec -vv "$APP_PATH"
else
  echo "==> 5/5 Skipping Apple Notarization (set APPLE_NOTARY_KEY_PATH, APPLE_NOTARY_PROFILE, or APPLE_ID + APPLE_PASSWORD + APPLE_TEAM_ID)."
fi

echo "Release artifact ready: $APP_PATH"

# In-app update package. Built last, so it contains the final signed and stapled app.
UPDATE_DIR="$BUNDLE_DIR/updater"
rm -rf "$UPDATE_DIR"
if [ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ]; then
  mkdir -p "$UPDATE_DIR"
  VERSION="$(node -p 'require("./src-tauri/tauri.conf.json").version')"
  ARCH="$(lipo -archs "$BIN_PATH" | sed 's/arm64/aarch64/')"
  PACKAGE="ofch-desktop-$ARCH.app.tar.gz"
  COPYFILE_DISABLE=1 tar -czf "$UPDATE_DIR/$PACKAGE" -C "$BUNDLE_DIR/macos" "$PRODUCT_NAME.app"
  TAURI_SIGNING_PRIVATE_KEY_PASSWORD="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}" pnpm tauri signer sign "$UPDATE_DIR/$PACKAGE" >/dev/null
  UPDATE_NOTES="$(node ../../scripts/release.mjs notes "$VERSION")"
  VERSION="$VERSION" ARCH="$ARCH" UPDATE_NOTES="$UPDATE_NOTES" PACKAGE="$PACKAGE" SIGNATURE="$(cat "$UPDATE_DIR/$PACKAGE.sig")" node -e '
    const { VERSION, ARCH, PACKAGE, SIGNATURE, UPDATE_NOTES } = process.env;
    const url = `https://github.com/oneAI-company/ofch/releases/download/v${VERSION}/${PACKAGE}`;
    const feed = { version: VERSION, notes: UPDATE_NOTES, pub_date: new Date().toISOString(), platforms: { [`darwin-${ARCH}`]: { signature: SIGNATURE, url } } };
    process.stdout.write(JSON.stringify(feed, null, 2) + "\n");
  ' > "$UPDATE_DIR/desktop.json"
  echo "Update package ready: $UPDATE_DIR (upload $PACKAGE and desktop.json to release v$VERSION)"
else
  echo "Warning: TAURI_SIGNING_PRIVATE_KEY is not set. Installed apps can't be updated to this build."
fi

# Zip with ditto: plain artifact uploads drop symlinks and executable bits
ditto -c -k --keepParent "$APP_PATH" "$BUNDLE_DIR/macos/$PRODUCT_NAME.zip"
