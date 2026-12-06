#!/bin/bash
# Build swift-corelibs-foundation (module Foundation) for arm64-apple-ios.
# Pin: swift-6.2-RELEASE (edfa17dd3623877a38967ae3edd356942fe4f655).
set -euo pipefail
OUT="${OUT:-$PWD/out}"
SRC="${SRC:-$PWD/src}"
mkdir -p "$OUT/foundation" "$SRC"
cd "$SRC"
if [ ! -d swift-corelibs-foundation ]; then
  git clone --depth 1 --branch swift-6.2-RELEASE \
    https://github.com/swiftlang/swift-corelibs-foundation.git
fi
cd swift-corelibs-foundation
git rev-parse HEAD

# SwiftPM resolve first so dependency pins are visible in logs.
# The swift-foundation manifest occasionally hits the type-check time limit
# on shared runners; retrying is the known workaround.
for attempt in 1 2 3 4 5; do
  if swift package resolve; then break; fi
  echo "resolve attempt $attempt failed; retrying"
  sleep 10
  [ "$attempt" = 5 ] && exit 1
done

# Build the Foundation product for generic iOS. SwiftPM packages build via
# xcodebuild schemes named after products/targets.
set +e
xcodebuild build \
  -scheme Foundation \
  -destination 'generic/platform=iOS' \
  -configuration Release \
  -derivedDataPath "$OUT/foundation-derived" \
  BUILD_LIBRARY_FOR_DISTRIBUTION=YES \
  SKIP_INSTALL=NO 2>&1 | tail -60
status=${PIPESTATUS[0]}
set -e
echo "xcodebuild Foundation exit: $status"
if [ "$status" -ne 0 ]; then
  echo "Foundation scheme failed; listing schemes for diagnosis"
  xcodebuild -list 2>&1 | head -60
  exit "$status"
fi

# Collect products: dylib + swiftmodules
find "$OUT/foundation-derived" -name "*.dylib" -o -name "*.framework" | head -20
DYLIB="$(find "$OUT/foundation-derived" -name "libFoundation.dylib" -o -name "Foundation" -type f | grep -v dSYM | head -1)"
echo "foundation binary: $DYLIB"
cp "$DYLIB" "$OUT/foundation/libswiftFoundation.dylib"
install_name_tool -id /usr/lib/swift/libswiftFoundation.dylib "$OUT/foundation/libswiftFoundation.dylib"
# Swift modules for fixture builds and guest image reference
find "$OUT/foundation-derived" -name "Foundation.swiftmodule" -exec cp -R {} "$OUT/foundation/" \; 2>/dev/null || true
find "$OUT/foundation-derived" -name "*.swiftmodule" | head -20
ls -lh "$OUT/foundation"
otool -L "$OUT/foundation/libswiftFoundation.dylib"
echo "== exported Foundation module symbols (sample)"
nm -gU "$OUT/foundation/libswiftFoundation.dylib" | grep -c 's10Foundation' || true
nm -gU "$OUT/foundation/libswiftFoundation.dylib" | grep 's10Foundation' | head -5 || true
