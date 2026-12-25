#!/bin/sh
# Build the static Bubblewrap that goes into the Linux CLI, for systems without one. Needs Debian or Ubuntu.
#   sh scripts/build-bwrap.sh <output folder>
# Leaves `bwrap`, its source and its licence there. The licence (LGPL) asks us to offer the source with every release.
set -eu
VERSION=0.13.1
SHA256=0e85c8702248b8dd64144f594147553650cdd0e4c951690345faace79c217c4d
mkdir -p "$1"
OUT="$(cd "$1" && pwd)"
sudo apt-get update -q
sudo apt-get install -qy --no-install-recommends ninja-build gcc pkg-config libcap-dev python3-venv python3-pip
MESON_VENV="$(mktemp -d)"
trap 'rm -rf "$MESON_VENV"' EXIT
python3 -m venv "$MESON_VENV"
cat > "$MESON_VENV/requirements.txt" <<'EOF'
meson==1.9.1 \
    --hash=sha256:f824ab770c041a202f532f69e114c971918ed2daff7ea56583d80642564598d0 \
    --hash=sha256:4e076606f2afff7881d195574bddcd8d89286f35a17b4977a216f535dc0c74ac
EOF
"$MESON_VENV/bin/pip" install --no-deps --require-hashes -r "$MESON_VENV/requirements.txt"
MESON="$MESON_VENV/bin/meson" # the one in Ubuntu 22.04 is too old
cd "$OUT"
curl -fsSL -o "bubblewrap-$VERSION.tar.xz" "https://github.com/containers/bubblewrap/releases/download/v$VERSION/bubblewrap-$VERSION.tar.xz"
echo "$SHA256  bubblewrap-$VERSION.tar.xz" | sha256sum -c -
tar -xf "bubblewrap-$VERSION.tar.xz"
cd "bubblewrap-$VERSION"
$MESON setup build --buildtype=release --prefer-static -Dc_link_args=-static -Dman=disabled -Dtests=false -Dselinux=disabled \
  -Dbash_completion=disabled -Dzsh_completion=disabled
ninja -C build bwrap
strip -o "$OUT/bwrap" build/bwrap
cp COPYING "$OUT/bubblewrap-LICENSE.txt"
"$OUT/bwrap" --version
if ldd "$OUT/bwrap" >/dev/null 2>&1; then echo "bwrap is not static" >&2; exit 1; fi
ls -l "$OUT/bwrap"
