#!/usr/bin/env sh
# One Fucking Cheap Harness (ofch) — Native Rust CLI Installer
# Usage: curl -fsSL https://raw.githubusercontent.com/oneAI-company/ofch/main/scripts/install.sh | sh
set -eu

REPO="oneAI-company/ofch"
INSTALL_DIR="${OFCH_INSTALL_DIR:-$HOME/.local/bin}"

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
  Darwin)
    case "$ARCH" in
      arm64|aarch64) TARGET="aarch64-apple-darwin" ;;
      x86_64)        TARGET="x86_64-apple-darwin" ;;
      *) echo "Unsupported macOS architecture: $ARCH" >&2; exit 1 ;;
    esac
    ;;
  Linux)
    case "$ARCH" in
      x86_64)        TARGET="x86_64-unknown-linux-gnu" ;;
      arm64|aarch64) TARGET="aarch64-unknown-linux-gnu" ;;
      *) echo "Unsupported Linux architecture: $ARCH" >&2; exit 1 ;;
    esac
    ;;
  *)
    echo "Unsupported OS: $OS. Download releases directly at https://github.com/$REPO/releases" >&2
    exit 1
    ;;
esac

ASSET="ofch-${TARGET}.tar.gz"

if [ -n "${OFCH_VERSION:-}" ]; then
  case "$OFCH_VERSION" in
    v*) TAG="$OFCH_VERSION" ;;
    *)  TAG="v$OFCH_VERSION" ;;
  esac
else
  LATEST_URL="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest")"
  TAG="${LATEST_URL##*/}"
fi

if ! printf '%s\n' "$TAG" | grep -Eq '^v[0-9]{1,6}\.[0-9]{1,6}\.[0-9]{1,6}$'; then
  echo "Could not resolve a valid release tag (got: '$TAG')." >&2
  exit 1
fi

BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"
URL="${BASE_URL}/${ASSET}"
SUMS_URL="${BASE_URL}/SHA256SUMS.txt"

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

printf "Installing ofch %s (%s)...\n" "$TAG" "$TARGET"
if ! curl -fsSL "$URL" -o "$TMP_DIR/$ASSET"; then
  echo "Prebuilt binary not found for $TARGET at $URL." >&2
  echo "Install from source instead: cargo install --git https://github.com/$REPO ofch" >&2
  exit 1
fi

if ! curl -fsSL "$SUMS_URL" -o "$TMP_DIR/SHA256SUMS.txt"; then
  echo "Checksum file SHA256SUMS.txt not found at $SUMS_URL. Refusing unverified install." >&2
  exit 1
fi

EXPECTED="$(awk -v f="$ASSET" '$2 == f || $2 == ("*" f) || $2 == ("./" f) { print tolower($1); exit }' "$TMP_DIR/SHA256SUMS.txt")"
if ! printf '%s\n' "$EXPECTED" | grep -Eq '^[0-9a-f]{64}$'; then
  echo "Checksum entry for $ASSET missing from SHA256SUMS.txt ($TAG). Refusing unverified install." >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL="$(sha256sum "$TMP_DIR/$ASSET" | awk '{ print tolower($1) }')"
elif command -v shasum >/dev/null 2>&1; then
  ACTUAL="$(shasum -a 256 "$TMP_DIR/$ASSET" | awk '{ print tolower($1) }')"
else
  echo "Neither sha256sum nor shasum is installed; cannot verify SHA-256 digest. Aborting." >&2
  exit 1
fi

if [ "$ACTUAL" != "$EXPECTED" ]; then
  echo "SHA-256 verification FAILED for $ASSET ($TAG)!" >&2
  echo "  expected: $EXPECTED" >&2
  echo "  actual:   $ACTUAL" >&2
  exit 1
fi
printf "Verified SHA-256 (%s)\n" "$EXPECTED"

mkdir -p "$TMP_DIR/extract"
tar -xzf "$TMP_DIR/$ASSET" -C "$TMP_DIR/extract"
if [ ! -f "$TMP_DIR/extract/ofch" ] || [ -L "$TMP_DIR/extract/ofch" ]; then
  echo "Archive $ASSET did not contain a regular 'ofch' binary. Aborting." >&2
  exit 1
fi

mkdir -p "$INSTALL_DIR"
if [ -L "$INSTALL_DIR/ofch" ]; then
  echo "Refusing to install over symlink at $INSTALL_DIR/ofch." >&2
  exit 1
fi
STAGE="$(mktemp "$INSTALL_DIR/.ofch.tmp.XXXXXX")"
chmod 755 "$STAGE"
cp "$TMP_DIR/extract/ofch" "$STAGE"
chmod 755 "$STAGE"
mv -f "$STAGE" "$INSTALL_DIR/ofch"

printf "\nInstalled ofch to %s/ofch\n" "$INSTALL_DIR"
case ":$PATH:" in
  *":$INSTALL_DIR:"*) ;;
  *)
    printf "\nAdd this to your shell profile (~/.zshrc or ~/.bashrc):\n"
    printf "  export PATH=\"%s:\$PATH\"\n" "$INSTALL_DIR"
    ;;
esac

printf "\nNext step:\n  ofch login\n\n"
