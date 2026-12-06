#!/bin/bash
# Build the Swift fixture two ways:
#  1. macOS host binary, run it, assert the computed result (behavior proof).
#  2. arm64-apple-ios binary linked against the guest Foundation + runtime
#     built by the earlier steps (Mach-O proof for the P1 loader path).
set -euo pipefail
OUT="${OUT:-$PWD/out}"
FIXTURE_DIR="$(cd "$(dirname "$0")/../fixture" && pwd)"
mkdir -p "$OUT/fixture"

echo "== host build + run"
swiftc -O -o "$OUT/fixture/SwiftFixture-host" "$FIXTURE_DIR/SwiftFixture.swift"
RESULT="$("$OUT/fixture/SwiftFixture-host")"
echo "host result: $RESULT"
[ "$RESULT" = "RESULT 42 2026-12-06 56" ] || { echo "unexpected host result"; exit 1; }

echo "== guest build (arm64-apple-ios18.0)"
SDK="$(xcrun --sdk iphoneos --show-sdk-path)"
# Compile against the guest Foundation module and link the guest
# libswiftFoundation by path, so the binary records its install name
# /usr/lib/swift/libswiftFoundation.dylib and references the same
# $s10Foundation symbols the guest image exports.
EXTRA=()
if [ -e "$OUT/foundation/Foundation.swiftmodule" ]; then
  EXTRA+=(-I "$OUT/foundation")
fi
swiftc -O \
  -target arm64-apple-ios18.0 \
  -sdk "$SDK" \
  ${EXTRA[@]+"${EXTRA[@]}"} \
  -L "$OUT/swift-runtime" \
  "$OUT/foundation/libswiftFoundation.dylib" \
  -Xlinker -rpath -Xlinker /usr/lib/swift \
  -o "$OUT/fixture/SwiftFixture-guest" \
  "$FIXTURE_DIR/SwiftFixture.swift"
file "$OUT/fixture/SwiftFixture-guest"
otool -L "$OUT/fixture/SwiftFixture-guest"

echo "== package as a minimal .app inside an .ipa-shaped bundle"
APP="$OUT/fixture/SwiftFixture.app"
mkdir -p "$APP"
cp "$OUT/fixture/SwiftFixture-guest" "$APP/SwiftFixture"
cat > "$APP/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key><string>SwiftFixture</string>
	<key>CFBundleIdentifier</key><string>dev.spyboy.swiftfixture</string>
	<key>CFBundleName</key><string>SwiftFixture</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>1.0</string>
	<key>CFBundleVersion</key><string>1</string>
	<key>MinimumOSVersion</key><string>18.0</string>
</dict>
</plist>
PLIST
mkdir -p "$OUT/fixture/Payload"
cp -R "$APP" "$OUT/fixture/Payload/"
(cd "$OUT/fixture" && zip -qr SwiftFixture.ipa Payload)
ls -lh "$OUT/fixture"
