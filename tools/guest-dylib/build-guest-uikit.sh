#!/bin/sh
# Build the guest UIKit dylib (slice 1) into the guest
# system image and the guest UIKit fixture IPA.
#
# Outputs:
#   $1/guest-system/System/Library/Frameworks/UIKit.framework/UIKit
#       (default $1: this directory)
#   $2 (default ../../tests/fixtures/guest-uikit-app.ipa)
#
# The guest dylib is a real arm64 Mach-O shared library with
# install name /System/Library/Frameworks/UIKit.framework/UIKit.
# It links the GuestFoundation dylib (strings, collections)
# plus libobjc/CoreFoundation/libSystem stubs; the IOSGuest*
# presentation bridge symbols bind to host C functions at
# load. GuestFoundation itself is rebuilt first so the image
# carries the extended slice (format, collections).
#
# Requires NDK r27c at ~/workspace/android-toolchain (clang +
# ld64.lld), the same route as build-guest-dylib.sh.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
SDK="$DIR/../stub-sdk/include"
OUT_ROOT="${1:-$DIR}"
IPA_OUT="${2:-$DIR/../../tests/fixtures/guest-uikit-app.ipa}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/stub-libs/GuestFoundation.framework" \
  "$WORK/stub-libs/UIKit.framework" \
  "$WORK/stub-libs/CoreFoundation.framework" \
  "$WORK/stub-libs/Foundation.framework"
cp "$DIR/stub-libs/GuestFoundation.tbd" "$WORK/stub-libs/GuestFoundation.framework/GuestFoundation.tbd"
cp "$DIR/stub-libs/UIKit.tbd" "$WORK/stub-libs/UIKit.framework/UIKit.tbd"
cp "$DIR/../build-calculator/stub-libs/CoreFoundation.tbd" "$WORK/stub-libs/CoreFoundation.framework/CoreFoundation.tbd"
cp "$DIR/../build-calculator/stub-libs/Foundation.tbd" "$WORK/stub-libs/Foundation.framework/Foundation.tbd"
cp "$DIR/stub-libs/libobjc.tbd" "$WORK/stub-libs/libobjc.tbd"
cp "$DIR/stub-libs/libSystem-bridge.tbd" "$WORK/stub-libs/libSystem.tbd"

# Font metrics header from the host embedded font.
python3 "$DIR/gen-font-metrics.py" \
  "$DIR/../../crates/coregraphics/fonts/DejaVuSans.ttf" \
  "$WORK/GuestFontMetrics.h"

# GuestFoundation dylib (extended slice).
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fno-stack-protector -fno-objc-arc \
  -I "$SDK" -I "$DIR/src" \
  -c "$DIR/src/GuestFoundation.m" -o "$WORK/GuestFoundation.o"
"$NDK/ld64.lld" -dylib -arch arm64 -platform_version ios 15.0 18.0 \
  -install_name /System/Library/Frameworks/GuestFoundation.framework/GuestFoundation \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/GuestFoundation.o" \
  -framework CoreFoundation -lobjc -lSystem \
  -o "$WORK/GuestFoundation"

# Guest UIKit dylib.
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fno-stack-protector -fno-objc-arc \
  -I "$SDK" -I "$DIR/src" -I "$WORK" \
  -c "$DIR/src/GuestUIKit.m" -o "$WORK/GuestUIKit.o"
"$NDK/ld64.lld" -dylib -arch arm64 -platform_version ios 15.0 18.0 \
  -install_name /System/Library/Frameworks/UIKit.framework/UIKit \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/GuestUIKit.o" \
  -framework GuestFoundation -framework CoreFoundation -lobjc -lSystem \
  -o "$WORK/UIKit"

GF_DIR="$OUT_ROOT/guest-system/System/Library/Frameworks/GuestFoundation.framework"
mkdir -p "$GF_DIR"
cp "$WORK/GuestFoundation" "$GF_DIR/GuestFoundation"
cat > "$GF_DIR/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key>
	<string>GuestFoundation</string>
	<key>CFBundleIdentifier</key>
	<string>com.example.guestfoundation</string>
	<key>CFBundleName</key>
	<string>GuestFoundation</string>
	<key>CFBundlePackageType</key>
	<string>FMWK</string>
	<key>CFBundleShortVersionString</key>
	<string>1.2</string>
	<key>CFBundleVersion</key>
	<string>1</string>
	<key>MinimumOSVersion</key>
	<string>15.0</string>
</dict>
</plist>
PLIST

FW_DIR="$OUT_ROOT/guest-system/System/Library/Frameworks/UIKit.framework"
mkdir -p "$FW_DIR"
cp "$WORK/UIKit" "$FW_DIR/UIKit"
cat > "$FW_DIR/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key>
	<string>UIKit</string>
	<key>CFBundleIdentifier</key>
	<string>com.example.guestuikit</string>
	<key>CFBundleName</key>
	<string>UIKit</string>
	<key>CFBundlePackageType</key>
	<string>FMWK</string>
	<key>CFBundleShortVersionString</key>
	<string>1.0</string>
	<key>CFBundleVersion</key>
	<string>1</string>
	<key>MinimumOSVersion</key>
	<string>15.0</string>
</dict>
</plist>
PLIST

# Fixture app: links the guest UIKit by install name.
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fno-stack-protector -fno-objc-arc \
  -I "$SDK" -I "$DIR/src" \
  -c "$DIR/fixture-uikit/main.m" -o "$WORK/main.o"
"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/main.o" \
  -framework UIKit -framework GuestFoundation -framework Foundation \
  -framework CoreFoundation -lobjc -lSystem \
  -o "$WORK/GuestUIKitApp"

mkdir -p "$(dirname "$IPA_OUT")"
python3 "$DIR/fixture-uikit/package_ipa.py" "$WORK/GuestUIKitApp" "$IPA_OUT"
echo "built guest UIKit at $FW_DIR/UIKit"
echo "built $IPA_OUT"
