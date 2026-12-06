#!/bin/bash
# Build guest Foundation from swift-foundation (swift-6.2-RELEASE,
# a1c611f6ecc0164b5a489f23013e5c637e9e5cd1) as one module named Foundation:
# FoundationEssentials + FoundationInternationalization sources compiled
# together, the way the Darwin toolchain builds libswiftFoundation.
#
# Why amalgamated: Essentials types carry no @_originallyDefinedIn, so a
# separate-module build mangles symbols as $s20FoundationEssentials...,
# which Xcode-compiled guest apps never reference (verified: first shim
# build exported 0 $s10Foundation symbols). Compiling the sources into
# module Foundation mangles them as $s10Foundation..., matching guest
# apps. Internationalization's `import FoundationEssentials` lines are
# canImport-guarded, so the merged module compiles without them.
#
# Why not swift-corelibs-foundation: its Package.swift states "This
# package only builds for non-Darwin targets" (platforms macOS 99.9) and
# it pulls swift-foundation from branch main, whose manifest fails to
# type-check under Swift 6.2.3 (deterministic, 5/5 retries).
set -euo pipefail
OUT="${OUT:-$PWD/out}"
SRC="${SRC:-$PWD/src}"
GC_DIR="$(cd "$(dirname "$0")/.." && pwd)"
SHIM="$GC_DIR/foundation-shim"
mkdir -p "$OUT/foundation" "$SRC"

if [ ! -d "$SRC/swift-foundation" ]; then
  git clone --depth 1 --branch swift-6.2-RELEASE \
    https://github.com/swiftlang/swift-foundation.git "$SRC/swift-foundation"
fi
(cd "$SRC/swift-foundation" && git rev-parse HEAD)

# Stage amalgamated sources into the shim package (generated, gitignored).
# swift-foundation declares iOS 18 minimum and its sources use iOS 18
# availability internally, so guest Foundation ships with minos 18.0; the
# guest loader must accept minos-18 dylibs for apps with lower minimums.
echo "== staging amalgamated Foundation sources"
rm -rf "$SHIM/Sources/Foundation" "$SHIM/Sources/_FoundationCShims" "$SHIM/Sources/FoundationMacros"
mkdir -p "$SHIM/Sources/Foundation" "$SHIM/Sources/_FoundationCShims" "$SHIM/Sources/FoundationMacros"
cp -R "$SRC/swift-foundation/Sources/FoundationEssentials/." "$SHIM/Sources/Foundation/"
cp -R "$SRC/swift-foundation/Sources/FoundationInternationalization/." "$SHIM/Sources/Foundation/"
cp -R "$SRC/swift-foundation/Sources/_FoundationCShims/." "$SHIM/Sources/_FoundationCShims/"
cp -R "$SRC/swift-foundation/Sources/FoundationMacros/." "$SHIM/Sources/FoundationMacros/"
find "$SHIM/Sources" -name CMakeLists.txt -delete
# Amalgamation patch: a few files qualify names with their origin module
# (FoundationEssentials.ParseStrategy etc.) in non-framework branches.
# Requalify them with this module's name (Foundation.): stripping the
# qualifier entirely breaks name lookup inside `extension Decimal`,
# where ParseStrategy/FormatStyle resolve to the nested Decimal types
# instead of the protocols. Defining FOUNDATION_FRAMEWORK instead would
# enable Apple-private module imports (DarwinPrivate, XPCPrivate, ...)
# that public SDKs do not ship.
find "$SHIM/Sources/Foundation" -name '*.swift' -exec perl -pi -e 's/FoundationEssentials\./Foundation./g; s/FoundationInternationalization\./Foundation./g' {} +
echo "staged swift files: $(find "$SHIM/Sources/Foundation" -name '*.swift' | wc -l)"

cd "$SHIM"
for attempt in 1 2 3; do
  if swift package resolve; then break; fi
  echo "resolve attempt $attempt failed; retrying"; sleep 10
  [ "$attempt" = 3 ] && exit 1
done
swift package show-dependencies 2>/dev/null | head -30 || true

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

DYLIB="$(find "$OUT/foundation-derived" -path "*swiftFoundation.framework/swiftFoundation" -type f | grep -v dSYM | head -1)"
echo "foundation binary: $DYLIB"
cp "$DYLIB" "$OUT/foundation/libswiftFoundation.dylib"
install_name_tool -id /usr/lib/swift/libswiftFoundation.dylib "$OUT/foundation/libswiftFoundation.dylib"
strip -x "$OUT/foundation/libswiftFoundation.dylib" || true
find "$OUT/foundation-derived" -name "Foundation.swiftmodule" -exec cp -R {} "$OUT/foundation/" \; 2>/dev/null || true
ls -lh "$OUT/foundation"
otool -L "$OUT/foundation/libswiftFoundation.dylib"
echo "== Foundation-module symbols exported"
count="$(nm -gU "$OUT/foundation/libswiftFoundation.dylib" | grep -c 's10Foundation' || true)"
echo "s10Foundation exports: $count"
nm -gU "$OUT/foundation/libswiftFoundation.dylib" | grep 's10Foundation' | head -5 || true
[ "$count" -gt 1000 ] || { echo "FAIL: guest Foundation exports too few Foundation-module symbols"; exit 1; }
