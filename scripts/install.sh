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
URL="https://github.com/${REPO}/releases/latest/download/${ASSET}"

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

printf "Installing ofch (%s)...\n" "$TARGET"
if ! curl -fsSL "$URL" -o "$TMP_DIR/$ASSET"; then
  echo "Prebuilt binary not found for $TARGET at $URL." >&2
  echo "Install from source instead: cargo install --git https://github.com/$REPO ofch" >&2
  exit 1
fi

tar -xzf "$TMP_DIR/$ASSET" -C "$TMP_DIR"
mkdir -p "$INSTALL_DIR"
install -m 755 "$TMP_DIR/ofch" "$INSTALL_DIR/ofch"

printf "\nInstalled ofch to %s/ofch\n" "$INSTALL_DIR"
case ":$PATH:" in
  *":$INSTALL_DIR:"*) ;;
  *)
    printf "\nAdd this to your shell profile (~/.zshrc or ~/.bashrc):\n"
    printf "  export PATH=\"%s:\$PATH\"\n" "$INSTALL_DIR"
    ;;
esac

printf "\nNext step:\n  ofch auth login\n\n"
