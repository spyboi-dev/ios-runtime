#!/bin/bash
# Build guest Combine from OpenCombine 0.14.0 (MIT), merged into a
# single module named Combine (see rename-opencombine.py), for
# arm64-apple-ios18.0 against the guest Foundation module.
# Output: $OUT/combine/Combine (dylib, install name
# /System/Library/Frameworks/Combine.framework/Combine),
# $OUT/combine/modules/Combine.swiftmodule + .swiftdoc,
# $OUT/combine/combine-report.txt.
set -euo pipefail
OUT="${OUT:-$PWD/out}"
SRC="${SRC:-$PWD/src}"
GC_DIR="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$OUT/combine/modules" "$SRC"
REPORT="$OUT/combine/combine-report.txt"
{
  echo "OpenCombine build $(date -u +%FT%TZ)"
  echo "pin: 0.14.0, repo: https://github.com/OpenCombine/OpenCombine"
  swift --version
} > "$REPORT"

cd "$SRC"
if [ ! -d OpenCombine ]; then
  git clone --depth 1 --branch 0.14.0 https://github.com/OpenCombine/OpenCombine.git >>"$REPORT" 2>&1
fi
echo "HEAD: $(git -C OpenCombine rev-parse HEAD)" >> "$REPORT"

MERGED="$SRC/OpenCombine-merged"
rm -rf "$MERGED"
python3 "$GC_DIR/scripts/rename-opencombine.py" "$SRC/OpenCombine" "$MERGED" >>"$REPORT" 2>&1

SDK="$(xcrun --sdk iphoneos --show-sdk-path)"
TARGET="arm64-apple-ios18.0"

echo "== C++ helpers" | tee -a "$REPORT"
HELPERS="$SRC/OpenCombine/Sources/COpenCombineHelpers"
mkdir -p "$OUT/combine/helpers"
xcrun --sdk iphoneos clang++ -O2 -std=c++17 \
  -target "$TARGET" -isysroot "$SDK" \
  -I "$HELPERS/include" \
  -c "$HELPERS/COpenCombineHelpers.cpp" \
  -o "$OUT/combine/helpers/COpenCombineHelpers.o" 2>&1 | tee -a "$REPORT"
cat > "$OUT/combine/helpers/module.modulemap" <<'MM'
module COpenCombineHelpers {
  header "COpenCombineHelpers.h"
  export *
}
MM
cp "$HELPERS/include/COpenCombineHelpers.h" "$OUT/combine/helpers/"

echo "== Swift module Combine" | tee -a "$REPORT"
# swift-version 5: OpenCombine 0.14 predates Swift 6 language-mode
# concurrency checking; the ABI is unaffected.
swiftc -O \
  -swift-version 5 \
  -target "$TARGET" \
  -sdk "$SDK" \
  -module-name Combine \
  -emit-library \
  -emit-module -emit-module-path "$OUT/combine/modules/Combine.swiftmodule" \
  -emit-module-interface-path "$OUT/combine/modules/Combine.swiftinterface" \
  -Xcc -fmodule-map-file="$OUT/combine/helpers/module.modulemap" \
  -Xcc -I"$OUT/combine/helpers" \
  -I "$OUT/foundation" \
  -L "$OUT/swift-runtime" \
  "$OUT/foundation/libswiftFoundation.dylib" \
  "$OUT/combine/helpers/COpenCombineHelpers.o" \
  -Xlinker -install_name -Xlinker /System/Library/Frameworks/Combine.framework/Combine \
  -Xlinker -rpath -Xlinker /usr/lib/swift \
  -o "$OUT/combine/Combine" \
  $(find "$MERGED" -name '*.swift' | sort) 2>&1 | tee -a "$REPORT"

file "$OUT/combine/Combine" | tee -a "$REPORT"
otool -L "$OUT/combine/Combine" | tee -a "$REPORT"
echo "s7Combine exports: $(nm -gU "$OUT/combine/Combine" | grep -c 's7Combine' || true)" | tee -a "$REPORT"
echo "undefined symbols: $(nm -u "$OUT/combine/Combine" | wc -l | tr -d ' ')" | tee -a "$REPORT"
mkdir -p "$OUT/combine/licenses"
cp "$SRC/OpenCombine/LICENSE" "$OUT/combine/licenses/opencombine.txt"
ls -lh "$OUT/combine" | tee -a "$REPORT"
