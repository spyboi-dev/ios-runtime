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
# swift-foundation declares iOS 18 minimum and its sources use iOS 18
# availability internally, so the guest Foundation ships with minos 18.0.
# The guest loader must accept minos-18 dylibs for apps with lower minimums
# (real dyld loads them; our loader controls this check).
# Deployment-runtime build: Essentials references iOS 26 availability
# internally (e.g. BigString) the way OS builds do, so compile it with
# availability checking disabled, matching toolchain deployment builds.
python3 - "$SRC/swift-foundation/Package.swift" <<'PY'
import sys
p = sys.argv[1]
s = open(p).read()
old = 'let featureSettings: [SwiftSetting] = [\n    .enableExperimentalFeature("StrictConcurrency"),'
new = 'let featureSettings: [SwiftSetting] = [\n    .unsafeFlags(["-Xfrontend", "-disable-availability-checking"]),\n    .enableExperimentalFeature("StrictConcurrency"),'
assert old in s
open(p, 'w').write(s.replace(old, new))
print("patched Package.swift: deployment availability checking off")
PY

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

DYLIB="$(find "$OUT/foundation-derived" -path "*swiftFoundation.framework/swiftFoundation" -type f | grep -v dSYM | head -1)"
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
