#!/bin/sh
# Copy the native binaries into the npm or Python package before it is published.
#   sh scripts/vendor-binaries.sh <folder with native-<target>/ofch> <vendor folder>
set -eu
for target in aarch64-apple-darwin x86_64-apple-darwin x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu; do
  mkdir -p "$2/$target"
  # Build artifacts lose the executable bit
  install -m 755 "$1/native-$target/ofch" "$2/$target/ofch"
done
