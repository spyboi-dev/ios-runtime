#!/bin/bash
# Build guest SwiftUI from OpenSwiftUI 0.20.0 (MIT, OpenSwiftUIProject)
# for arm64-apple-ios, renamed to modules SwiftUI / SwiftUICore so
# Xcode-compiled guest apps bind against it.
#
# Pin rationale: 0.20.0 is the newest OpenSwiftUI tag on swift-tools 6.2
# (0.21.0+ require swift-tools 6.3, no released toolchain on the
# macos-26 / Xcode 26.2 / Swift 6.2.3 runner). Approved by the user
# 2026-12-06.
#
# Configuration (env gates in OpenSwiftUI's Package.swift):
# - Compute graph backend (open source) instead of Apple's private
#   AttributeGraph; OpenRenderBox shims instead of private RenderBox.
# - No DarwinPrivateFrameworks links (CoreUI/CoreSVG/SFSymbols/
#   BacklightServices off): the guest image has no private frameworks,
#   and the prior attempt (run 47630473321) died at
#   ComputeTargetDependencyGraph with those targets in the graph.
# - SwiftUI renderer off: it would link Apple's real SwiftUI.framework.
# - Dynamic library product: SwiftUI.framework (Core linked in),
#   matching the real system layout.
set -euo pipefail
OUT="${OUT:-$PWD/out}"
SRC="${SRC:-$PWD/src}"
GC_DIR="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$OUT/swiftui" "$SRC"
REPORT="$OUT/swiftui/swiftui-report.txt"

PIN_TAG="0.20.0"
PIN_SHA="84c73d51daf828aea0158afeb0c0fe0619fbfece"

if [ ! -d "$SRC/OpenSwiftUI" ]; then
  git clone --depth 1 --branch "$PIN_TAG" \
    https://github.com/OpenSwiftUIProject/OpenSwiftUI.git "$SRC/OpenSwiftUI"
fi
cd "$SRC/OpenSwiftUI"
HEAD_SHA="$(git rev-parse HEAD)"
echo "OpenSwiftUI HEAD: $HEAD_SHA (pin $PIN_SHA)"
[ "$HEAD_SHA" = "$PIN_SHA" ] || { echo "FAIL: pin mismatch"; exit 1; }

echo "== module rename OpenSwiftUI -> SwiftUI, OpenSwiftUICore -> SwiftUICore"
python3 "$GC_DIR/scripts/rename-openswiftui.py" "$SRC/OpenSwiftUI"

export OPENSWIFTUI_OPENATTRIBUTESHIMS_COMPUTE=1
# Compute 0.4.1 (OAG's default) requires swift-tools 6.3; 0.3.0-bugfix.1
# is the newest Compute on tools 6.2 and OAG's shims are unchanged
# between the two (OAG #233 touched only manifests/scripts).
export OPENATTRIBUTEGRAPH_OPENATTRIBUTESHIMS_COMPUTE_SOURCE_VERSION=0.3.0-bugfix.1
export OPENSWIFTUI_OPENATTRIBUTESHIMS_COMPUTE_SOURCE_VERSION=0.3.0-bugfix.1
export OPENSWIFTUI_OPENATTRIBUTESHIMS_ATTRIBUTEGRAPH=0
export OPENSWIFTUI_OPENATTRIBUTESHIMS_DANCEUIGRAPH=0
export OPENSWIFTUI_RENDERBOX=0
export OPENSWIFTUI_LINK_COREUI=0
export OPENSWIFTUI_LINK_CORESVG=0
export OPENSWIFTUI_LINK_SFSYMBOLS=0
export OPENSWIFTUI_LINK_BACKLIGHTSERVICES=0
export OPENSWIFTUI_SWIFTUI_RENDERER=0
export OPENSWIFTUI_SYMBOL_LOCATOR=0
export OPENSWIFTUI_SUPPORT_MULTI_PRODUCTS=1
export OPENSWIFTUI_LIBRARY_TYPE=dynamic
export OPENSWIFTUI_WERROR=0
export OPENSWIFTUI_LINK_TESTING=0
export OPENSWIFTUI_SWIFT_LOG=0
export OPENSWIFTUI_SWIFT_CRYPTO=0
export OPENSWIFTUI_TARGET_RELEASE=2024

for attempt in 1 2 3; do
  if swift package resolve; then break; fi
  echo "resolve attempt $attempt failed; retrying"; sleep 10
  [ "$attempt" = 3 ] && exit 1
done
swift package show-dependencies 2>/dev/null | head -40 || true

set +e
xcodebuild build \
  -scheme SwiftUI \
  -destination 'generic/platform=iOS' \
  -configuration Release \
  -derivedDataPath "$OUT/swiftui-derived" \
  -skipMacroValidation \
  -skipPackagePluginValidation \
  BUILD_LIBRARY_FOR_DISTRIBUTION=YES > "$OUT/swiftui/xcodebuild.log" 2>&1
status=$?
set -e
tail -40 "$OUT/swiftui/xcodebuild.log"
echo "== compiler errors"
grep -E 'error:' "$OUT/swiftui/xcodebuild.log" | sort | uniq -c | sort -rn | head -30 || true
echo "xcodebuild SwiftUI exit: $status"
if [ "$status" -ne 0 ]; then
  xcodebuild -list 2>&1 | head -40
  exit "$status"
fi

PROD="$OUT/swiftui-derived/Build/Products/Release-iphoneos"
echo "products dir: $PROD"
ls "$PROD" | head -30

mkdir -p "$OUT/swiftui/modules" "$OUT/swiftui/licenses"
# One dynamic product: SwiftUI.framework (Core target statically
# linked in, ABI name SwiftUI), matching how guest apps bind.
for fw in SwiftUI; do
  BIN="$PROD/PackageFrameworks/$fw.framework/$fw"
  [ -f "$BIN" ] || BIN="$(find "$OUT/swiftui-derived" -path "*$fw.framework/$fw" -type f | grep -v dSYM | head -1)"
  [ -n "$BIN" ] && [ -f "$BIN" ] || { echo "FAIL: $fw binary not found"; exit 1; }
  cp "$BIN" "$OUT/swiftui/$fw"
  install_name_tool -id "/System/Library/Frameworks/$fw.framework/$fw" "$OUT/swiftui/$fw"
  strip -x "$OUT/swiftui/$fw" || true
  MOD="$(find "$OUT/swiftui-derived" -name "$fw.swiftmodule" -type d | head -1)"
  [ -n "$MOD" ] && cp -R "$MOD" "$OUT/swiftui/modules/" || { echo "FAIL: $fw.swiftmodule not found"; exit 1; }
  echo "== $fw"
  ls -lh "$OUT/swiftui/$fw"
  otool -L "$OUT/swiftui/$fw"
  echo "$fw s7SwiftUI exports: $(nm -gU "$OUT/swiftui/$fw" | grep -c 's7SwiftUI' || true)"
  echo "$fw s11SwiftUICore exports: $(nm -gU "$OUT/swiftui/$fw" | grep -c 's11SwiftUICore' || true)"
  echo "$fw s11OpenSwiftUI exports (must be 0): $(nm -gU "$OUT/swiftui/$fw" | grep -c 's11OpenSwiftUI' || true)"
done

# Compile-time modules for fixture/client builds: SwiftUI's public
# interface references the shim/graph modules, so ship every built
# .swiftmodule alongside (not part of the guest image).
find "$OUT/swiftui-derived" -name "*.swiftmodule" -type d \
  -not -path "*dSYM*" | while read -r mod; do
  base="$(basename "$mod")"
  [ -d "$OUT/swiftui/modules/$base" ] || cp -R "$mod" "$OUT/swiftui/modules/"
done
ls "$OUT/swiftui/modules"

# Dynamic shim frameworks SwiftUI/SwiftUICore load at runtime
# (OpenRenderBoxShims, OpenCoreGraphicsShims). Ship them as guest
# frameworks and point the SwiftUI dylibs at their image paths.
for shimdir in "$PROD/PackageFrameworks"/OpenRenderBoxShims.framework \
               "$PROD/PackageFrameworks"/OpenCoreGraphicsShims*.framework; do
  [ -d "$shimdir" ] || continue
  name="$(basename "$shimdir" .framework)"
  cp "$shimdir/$name" "$OUT/swiftui/$name"
  install_name_tool -id "/System/Library/Frameworks/$name.framework/$name" "$OUT/swiftui/$name"
  strip -x "$OUT/swiftui/$name" || true
  for fw in SwiftUI; do
    install_name_tool -change "@rpath/$name.framework/$name" \
      "/System/Library/Frameworks/$name.framework/$name" "$OUT/swiftui/$fw" || true
  done
  echo "shim $name bytes: $(stat -f%z "$OUT/swiftui/$name")"
  otool -L "$OUT/swiftui/$name"
done

# Licenses for OpenSwiftUI + every resolved dependency checkout.
cp "$SRC/OpenSwiftUI/LICENSE" "$OUT/swiftui/licenses/OpenSwiftUI.txt"
CHECKOUTS="$OUT/swiftui-derived/SourcePackages/checkouts"
[ -d "$CHECKOUTS" ] || CHECKOUTS="$SRC/OpenSwiftUI/.build/checkouts"
for co in "$CHECKOUTS"/*/; do
  [ -d "$co" ] || continue
  name="$(basename "$co")"
  for f in "$co"LICENSE* "$co"COPYING* "$co"License*; do
    if [ -f "$f" ]; then
      cp "$f" "$OUT/swiftui/licenses/$name.txt"
      break
    fi
  done
done
ls "$OUT/swiftui/licenses"

{
  echo "OpenSwiftUI guest build $(date -u +%FT%TZ)"
  echo "pin: $PIN_TAG $PIN_SHA"
  echo "graph backend: Compute; private frameworks: none; renderer: OpenRenderBox shims"
  echo "modules: SwiftUI + SwiftUICore (renamed; Core ABI name SwiftUI)"
  for fw in SwiftUI; do
    echo "$fw bytes: $(stat -f%z "$OUT/swiftui/$fw")"
    echo "$fw sha256: $(shasum -a 256 "$OUT/swiftui/$fw" | cut -d' ' -f1)"
  done
} > "$REPORT"
cat "$REPORT"
