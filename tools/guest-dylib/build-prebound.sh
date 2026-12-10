#!/bin/sh
# Package the prebound variant of an assembled guest system
# image: rebases and intra-system binds applied once, so
# launch skips per-image symbol work for system dylibs.
#
# Usage: build-prebound.sh [image-dir]   (default: ./guest-image)
# Writes <image-dir>/prebound/<label> patched dylibs and
# <image-dir>/prebind-manifest.txt. Run after assembly and
# before EROFS packing; the packed image carries both.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$DIR/../.." && pwd)"
IMAGE_DIR="${1:-$DIR/guest-image}"

export PATH="$HOME/.cargo/bin:$PATH"
export TMPDIR="${TMPDIR:-$HOME/workspace/tmp}"
mkdir -p "$TMPDIR"

cargo run -q -p android-bridge --example prebind_image \
    --manifest-path "$ROOT/Cargo.toml" -- "$IMAGE_DIR"
