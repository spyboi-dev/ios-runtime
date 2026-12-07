#!/bin/sh
# Build the guest QuartzCore dylib into the guest system
# image, rebuild the guest UIKit dylib (UIView.layer
# wiring), and build the layers fixture IPA.
#
# Outputs:
#   $1/guest-system/System/Library/Frameworks/QuartzCore.framework/QuartzCore
#   $1/guest-system/System/Library/Frameworks/UIKit.framework/UIKit
#       (default $1: this directory)
#   $2 (default ../../tests/fixtures/guest-layers-app.ipa)
#
# The QuartzCore dylib is a real arm64 Mach-O shared
# library with install name
# /System/Library/Frameworks/QuartzCore.framework/QuartzCore.
# It links the guest UIKit and GuestFoundation dylibs by
# install name; the IOSGuestLayer* bridge symbols bind to
# host C functions at load. Guest UIKit resolves CALayer
# at runtime (objc_getClass), so it keeps no link
# dependency on QuartzCore.
#
# Requires NDK r27c at ~/workspace/android-toolchain.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
SDK="$DIR/../stub-sdk/include"
OUT_ROOT="${1:-$DIR}"
IPA_OUT="${2:-$DIR/../../tests/fixtures/guest-layers-app.ipa}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/stub-libs/GuestFoundation.framework" \
  "$WORK/stub-libs/UIKit.framework" \
  "$WORK/stub-libs/QuartzCore.framework" \
  "$WORK/stub-libs/CoreFoundation.framework" \
  "$WORK/stub-libs/Foundation.framework"
cp "$DIR/stub-libs/GuestFoundation.tbd" "$WORK/stub-libs/GuestFoundation.framework/GuestFoundation.tbd"
cp "$DIR/stub-libs/UIKit.tbd" "$WORK/stub-libs/UIKit.framework/UIKit.tbd"
cp "$DIR/stub-libs/QuartzCore.tbd" "$WORK/stub-libs/QuartzCore.framework/QuartzCore.tbd"
cp "$DIR/../build-calculator/stub-libs/CoreFoundation.tbd" "$WORK/stub-libs/CoreFoundation.framework/CoreFoundation.tbd"
cp "$DIR/../build-calculator/stub-libs/Foundation.tbd" "$WORK/stub-libs/Foundation.framework/Foundation.tbd"
cp "$DIR/stub-libs/libobjc.tbd" "$WORK/stub-libs/libobjc.tbd"
cp "$DIR/stub-libs/libSystem-bridge.tbd" "$WORK/stub-libs/libSystem.tbd"

# Font metrics header from the host embedded font (the
# UIKit rebuild needs it).
python3 "$DIR/gen-font-metrics.py" \
  "$DIR/../../crates/coregraphics/fonts/DejaVuSans.ttf" \
  "$WORK/GuestFontMetrics.h"

# Guest UIKit dylib (layer wiring).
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

# Guest QuartzCore dylib.
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fno-stack-protector -fno-objc-arc \
  -I "$SDK" -I "$DIR/src" \
  -c "$DIR/src/GuestQuartzCore.m" -o "$WORK/GuestQuartzCore.o"
"$NDK/ld64.lld" -dylib -arch arm64 -platform_version ios 15.0 18.0 \
  -install_name /System/Library/Frameworks/QuartzCore.framework/QuartzCore \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/GuestQuartzCore.o" \
  -framework UIKit -framework GuestFoundation -framework CoreFoundation \
  -lobjc -lSystem \
  -o "$WORK/QuartzCore"

FW_DIR="$OUT_ROOT/guest-system/System/Library/Frameworks/UIKit.framework"
mkdir -p "$FW_DIR"
cp "$WORK/UIKit" "$FW_DIR/UIKit"

QC_DIR="$OUT_ROOT/guest-system/System/Library/Frameworks/QuartzCore.framework"
mkdir -p "$QC_DIR"
cp "$WORK/QuartzCore" "$QC_DIR/QuartzCore"
cat > "$QC_DIR/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key>
	<string>QuartzCore</string>
	<key>CFBundleIdentifier</key>
	<string>com.example.guestquartzcore</string>
	<key>CFBundleName</key>
	<string>QuartzCore</string>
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

# Layers fixture app.
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fno-stack-protector -fno-objc-arc \
  -I "$SDK" -I "$DIR/src" \
  -c "$DIR/fixture-layers/main.m" -o "$WORK/main.o"
"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/main.o" \
  -framework QuartzCore -framework UIKit -framework GuestFoundation \
  -framework Foundation -framework CoreFoundation -lobjc -lSystem \
  -o "$WORK/GuestLayersApp"

mkdir -p "$(dirname "$IPA_OUT")"
python3 "$DIR/fixture-layers/package_ipa.py" "$WORK/GuestLayersApp" "$IPA_OUT"
echo "built $QC_DIR/QuartzCore"
echo "built $FW_DIR/UIKit"
echo "built $IPA_OUT"
