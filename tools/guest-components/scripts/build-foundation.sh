#!/bin/bash
# Build guest Foundation from swift-foundation (swift-6.2-RELEASE,
# a1c611f6ecc0164b5a489f23013e5c637e9e5cd1) via the foundation-shim package:
# FoundationEssentials + FoundationInternationalization linked into one
# dynamic library with module name Foundation.
#
# Why not swift-corelibs-foundation: its Package.swift states "This package
# only builds for non-Darwin targets" (platforms macOS 99.9) and it pulls
# swift-foundation from branch main, whose manifest currently fails to
# type-check under Swift 6.2.3. The Darwin Foundation Swift module is built
# from swift-foundation sources; Essentials types carry
# @_originallyDefinedIn(module: "Foundation") so symbols mangle as
# $s10Foundation..., matching Xcode-compiled guest apps.
set -euo pipefail
OUT="${OUT:-$PWD/out}"
SRC="${SRC:-$PWD/src}"
GC_DIR="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$OUT/foundation" "$SRC"

if [ ! -d "$SRC/swift-foundation" ]; then
  git clone --depth 1 --branch swift-6.2-RELEASE \
    https://github.com/swiftlang/swift-foundation.git "$SRC/swift-foundation"
fi
(cd "$SRC/swift-foundation" && git rev-parse HEAD)
# swift-foundation declares iOS 18 minimum; the guest target is iOS 16.5.
# Essentials/Internationalization back-deploy (they ship in toolchains for
# older deployment targets), so lower the declared platform in our clone.
sed -i '' 's/platforms: \[.macOS("15"), .iOS("18"), .tvOS("18"), .watchOS("11")\]/platforms: [.macOS("14"), .iOS("16.5"), .tvOS("16.5"), .watchOS("9")]/' \
  "$SRC/swift-foundation/Package.swift"
grep -n "platforms:" "$SRC/swift-foundation/Package.swift" | head -2

cd "$GC_DIR/foundation-shim"
for attempt in 1 2 3; do
  if swift package resolve; then break; fi
  echo "resolve attempt $attempt failed; retrying"; sleep 10
  [ "$attempt" = 3 ] && exit 1
done

set +e
xcodebuild build \
  -scheme GuestFoundation \
  -destination 'generic/platform=iOS' \
  -configuration Release \
  -derivedDataPath "$OUT/foundation-derived" \
  BUILD_LIBRARY_FOR_DISTRIBUTION=YES 2>&1 | tail -60
status=${PIPESTATUS[0]}
set -e
echo "xcodebuild swiftFoundation exit: $status"
if [ "$status" -ne 0 ]; then
  xcodebuild -list 2>&1 | head -40
  exit "$status"
fi

DYLIB="$(find "$OUT/foundation-derived" -name "libswiftFoundation.dylib" | grep -v dSYM | head -1)"
echo "foundation binary: $DYLIB"
cp "$DYLIB" "$OUT/foundation/libswiftFoundation.dylib"
install_name_tool -id /usr/lib/swift/libswiftFoundation.dylib "$OUT/foundation/libswiftFoundation.dylib"
find "$OUT/foundation-derived" -name "Foundation.swiftmodule" -exec cp -R {} "$OUT/foundation/" \; 2>/dev/null || true
find "$OUT/foundation-derived" -name "FoundationEssentials.swiftmodule" -exec cp -R {} "$OUT/foundation/" \; 2>/dev/null || true
find "$OUT/foundation-derived" -name "FoundationInternationalization.swiftmodule" -exec cp -R {} "$OUT/foundation/" \; 2>/dev/null || true
ls -lh "$OUT/foundation"
otool -L "$OUT/foundation/libswiftFoundation.dylib"
echo "== Foundation-module symbols exported"
nm -gU "$OUT/foundation/libswiftFoundation.dylib" | grep -c 's10Foundation' || true
nm -gU "$OUT/foundation/libswiftFoundation.dylib" | grep 's10Foundation' | head -5 || true
