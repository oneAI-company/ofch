#!/usr/bin/env bash
# Runs a command with the signing certificate, Apple notary key and update key from Secret Manager.
# Everything lives in a temporary folder and keychain that are deleted afterwards.
#
#   bash scripts/with-release-secrets.sh bash scripts/release-macos.sh
set -euo pipefail

PROJECT="${OFCH_SECRETS_PROJECT:-oneai-company}"
DIR="$(mktemp -d)"
KEYCHAIN="$DIR/release.keychain-db"
OLD_KEYCHAINS=()
while IFS= read -r line; do OLD_KEYCHAINS+=("$line"); done < <(security list-keychains -d user | sed -E 's/^ *"(.*)"$/\1/')
cleanup() {
  security list-keychains -d user -s "${OLD_KEYCHAINS[@]}"
  security delete-keychain "$KEYCHAIN" 2>/dev/null || true
  rm -rf "$DIR"
}
trap cleanup EXIT

secret() { gcloud secrets versions access latest --project "$PROJECT" --secret "$1" --out-file="$DIR/$1"; }
for name in developer-id-p12 developer-id-p12-password ASC_KEY ASC_KEY_ID ASC_ISSUER_ID ofch-updater-private-key; do secret "$name"; done

KEYCHAIN_PASSWORD="$(uuidgen)"
security create-keychain -p "$KEYCHAIN_PASSWORD" "$KEYCHAIN"
security set-keychain-settings -lut 7200 "$KEYCHAIN"
security unlock-keychain -p "$KEYCHAIN_PASSWORD" "$KEYCHAIN"
security import "$DIR/developer-id-p12" -f pkcs12 -k "$KEYCHAIN" -P "$(cat "$DIR/developer-id-p12-password")" -T /usr/bin/codesign >/dev/null
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$KEYCHAIN_PASSWORD" "$KEYCHAIN" >/dev/null
security list-keychains -d user -s "$KEYCHAIN" "${OLD_KEYCHAINS[@]}"

APPLE_SIGNING_IDENTITY="$(security find-identity -v -p codesigning "$KEYCHAIN" | awk '/Developer ID Application:/ {print $2; exit}')"
[ -n "$APPLE_SIGNING_IDENTITY" ] || { echo "ERROR: the stored Developer ID certificate is missing or expired" >&2; exit 1; }
export APPLE_SIGNING_IDENTITY
export APPLE_NOTARY_KEY_PATH="$DIR/ASC_KEY"
APPLE_NOTARY_KEY_ID="$(cat "$DIR/ASC_KEY_ID")"
APPLE_NOTARY_ISSUER="$(cat "$DIR/ASC_ISSUER_ID")"
TAURI_SIGNING_PRIVATE_KEY="$(cat "$DIR/ofch-updater-private-key")"
export APPLE_NOTARY_KEY_ID APPLE_NOTARY_ISSUER TAURI_SIGNING_PRIVATE_KEY

"$@"
