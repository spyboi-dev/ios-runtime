#!/bin/bash
# Build the SwiftUI fixture app for arm64-apple-ios against the guest
# SwiftUI module + guest Foundation/runtime, and package
# it as an IPA. The binary records the guest install names
# (/System/Library/Frameworks/SwiftUI.framework/SwiftUI etc.), so the
# bind proof measures the same binding a real guest app performs.
set -euo pipefail
OUT="${OUT:-$PWD/out}"
GC_DIR="$(cd "$(dirname "$0")/.." && pwd)"
FIXTURE_DIR="$GC_DIR/fixture-swiftui"
mkdir -p "$OUT/swiftui-fixture"

SDK="$(xcrun --sdk iphoneos --show-sdk-path)"
SHIMS=()
for shim in "$OUT/swiftui"/OpenRenderBoxShims "$OUT/swiftui"/OpenCoreGraphicsShims*; do
  [ -f "$shim" ] && SHIMS+=("$shim")
done
# SwiftUI's interface pulls in C/C++ modules (ComputeCxx and friends);
# hand the compiler the modulemaps Xcode generated for the SwiftUI
# build, and enable C++ interop to match how those modules were built.
MODULEMAPS=()
for mm in "$OUT/swiftui-derived/Build/Intermediates.noindex/GeneratedModuleMaps-iphoneos"/*.modulemap; do
  [ -f "$mm" ] && MODULEMAPS+=(-Xcc "-fmodule-map-file=$mm")
done
# Cxx targets ship their own modulemaps in the checkouts (Xcode does
# not copy them into GeneratedModuleMaps). Add only the *Cxx ones:
# blanket-adding checkout modulemaps redefines Platform/Utilities
# across packages.
for mm in "$OUT/swiftui-derived/SourcePackages/checkouts"/*/Sources/*Cxx/include/module.modulemap; do
  [ -f "$mm" ] && MODULEMAPS+=(-Xcc "-fmodule-map-file=$mm" -Xcc "-I$(dirname "$mm")")
done
# SwiftUI's interface also requires Apple's UIFoundation_Private clang
# module. Xcode's explicit-module scan finds its modulemap in the SDK;
# plain swiftc does not, so locate the modulemap that declares it.
mm="$(grep -rl 'module UIFoundation_Private' \
  "$SDK/System/Library/Frameworks" "$SDK/System/Library/PrivateFrameworks" \
  2>/dev/null | head -1 || true)"
if [ -n "$mm" ]; then
  echo "UIFoundation_Private modulemap: $mm"
  MODULEMAPS+=(-Xcc "-fmodule-map-file=$mm")
else
  echo "WARN: no modulemap declaring UIFoundation_Private found in SDK"
  find "$SDK" -path '*UIFoundation*' -name '*.modulemap' 2>/dev/null | head -10 || true
fi
swiftc -O \
  -target arm64-apple-ios18.0 \
  -sdk "$SDK" \
  -cxx-interoperability-mode=default \
  -F "$SDK/System/Library/PrivateFrameworks" \
  "${MODULEMAPS[@]}" \
  -I "$OUT/swiftui/modules" \
  -I "$OUT/foundation" \
  -L "$OUT/swift-runtime" \
  "$OUT/swiftui/SwiftUI" \
  "${SHIMS[@]}" \
  "$OUT/foundation/libswiftFoundation.dylib" \
  -Xlinker -rpath -Xlinker /usr/lib/swift \
  -o "$OUT/swiftui-fixture/SwiftUIFixture-guest" \
  "$FIXTURE_DIR/SwiftUIFixture.swift"
file "$OUT/swiftui-fixture/SwiftUIFixture-guest"
otool -L "$OUT/swiftui-fixture/SwiftUIFixture-guest"
echo "fixture s7SwiftUI references: $(nm -u "$OUT/swiftui-fixture/SwiftUIFixture-guest" | grep -c 's7SwiftUI' || true)"

APP="$OUT/swiftui-fixture/SwiftUIFixture.app"
mkdir -p "$APP"
cp "$OUT/swiftui-fixture/SwiftUIFixture-guest" "$APP/SwiftUIFixture"
cat > "$APP/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key><string>SwiftUIFixture</string>
	<key>CFBundleIdentifier</key><string>dev.spyboy.swiftuifixture</string>
	<key>CFBundleName</key><string>SwiftUIFixture</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>1.0</string>
	<key>CFBundleVersion</key><string>1</string>
	<key>MinimumOSVersion</key><string>18.0</string>
	<key>UIApplicationSceneManifest</key>
	<dict>
		<key>UIApplicationSupportsMultipleScenes</key><false/>
	</dict>
</dict>
</plist>
PLIST
mkdir -p "$OUT/swiftui-fixture/Payload"
cp -R "$APP" "$OUT/swiftui-fixture/Payload/"
(cd "$OUT/swiftui-fixture" && zip -qr SwiftUIFixture.ipa Payload)
ls -lh "$OUT/swiftui-fixture"
