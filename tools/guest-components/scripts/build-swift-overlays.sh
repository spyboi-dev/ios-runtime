#!/usr/bin/env bash
# Build guest Swift overlay replacements for libswiftos.dylib and
# libswiftQuartzCore.dylib.
#
# The swift.org iphoneos runtime libs collected by
# collect-swift-runtime.sh are back-deployment stubs for these two
# overlays: they lack the Swift API surface guest SwiftUI binds to
# (os.Logger/OSSignposter, QuartzCore CAFrameRateRange init). Each
# replacement is a small Swift dylib that re-exports the stub (kept
# in the image as libswift<Name>Stub.dylib), so two-level binds to
# /usr/lib/swift/libswift<Name>.dylib resolve both the stub symbols
# and the added API.
set -euo pipefail

GC_DIR="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${OUT:-$GC_DIR/out}"
RT="$OUT/swift-runtime"
SDK="$(xcrun --sdk iphoneos --show-sdk-path)"

build_overlay() {
  local name="$1" src="$2" module="$3"
  local stub="$RT/libswift${name}Stub.dylib"
  local orig="$RT/libswift${name}.dylib"
  [ -f "$orig" ] || { echo "FAIL: $orig not collected"; exit 1; }
  cp "$orig" "$stub"
  install_name_tool -id "@rpath/libswift${name}Stub.dylib" "$stub"
  # Overlay modules merge with the clang module of the same name.
  # For os, the SDK modulemap does not surface OSLog to the overlay,
  # so generate a modulemap over the os headers directly. For
  # QuartzCore, use the framework modulemap.
  local mm_args=()
  if [ "$module" = "os" ]; then
    mkdir -p "$OUT/overlay-modulemaps"
    cat > "$OUT/overlay-modulemaps/os.modulemap" <<EOF
module os [system] {
  header "$SDK/usr/include/os/log.h"
  header "$SDK/usr/include/os/signpost.h"
  export *
}
EOF
    mm_args=(-Xcc "-fmodule-map-file=$OUT/overlay-modulemaps/os.modulemap")
  else
    local mm="$SDK/System/Library/Frameworks/$module.framework/Modules/module.modulemap"
    [ -f "$mm" ] && mm_args=(-Xcc "-fmodule-map-file=$mm")
  fi
  echo "overlay $module modulemap: ${mm_args[*]:-none found}"
  swiftc -O -emit-library -parse-as-library \
    -module-name "$module" \
    -Xfrontend -import-underlying-module \
    ${mm_args[@]+"${mm_args[@]}"} \
    -target arm64-apple-ios18.0 \
    -sdk "$SDK" \
    -Xlinker -install_name -Xlinker "/usr/lib/swift/libswift${name}.dylib" \
    -Xlinker -reexport_library -Xlinker "$stub" \
    -o "$orig" \
    "$src"
  echo "built $orig (re-exports libswift${name}Stub.dylib)"
  nm -gU "$orig" | grep -E 'Logger|OSSignposter|CAFrameRateRange' | head -12 || true
}

build_overlay os "$GC_DIR/overlays/OSOverlay.swift" os
build_overlay QuartzCore "$GC_DIR/overlays/QuartzCoreOverlay.swift" QuartzCore

# The added symbols guest SwiftUI binds to must be present.
for sym in '_$s2os6LoggerVMa' '_$s2os12OSSignposterVMa' \
           '_$s2os6LoggerV9subsystem8categoryACSS_SStcfC' \
           '_$s2os12OSSignposterV6loggerAcA6LoggerV_tcfC' \
           '_$s2os6LoggerV9logObjectSo03OS_a1_C0Cvg'; do
  nm -gU "$RT/libswiftos.dylib" | grep -qF "$sym" || { echo "FAIL: libswiftos missing $sym"; exit 1; }
done
nm -gU "$RT/libswiftQuartzCore.dylib" | grep -qF '_$sSo16CAFrameRateRangeV10QuartzCoreE7minimum7maximum9preferredABSf_S2fSgtcfC' \
  || { echo "FAIL: libswiftQuartzCore missing CAFrameRateRange init"; exit 1; }
echo "overlay symbols verified"
