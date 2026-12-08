#!/bin/sh
# Build the guest Metal dylib into the guest system
# image and build the Metal fixture IPA. Also rebuilds
# the guest QuartzCore dylib (CAMetalDrawable +
# nextDrawable live there).
#
# Outputs:
#   $1/guest-system/System/Library/Frameworks/Metal.framework/Metal
#       (default $1: this directory)
#   $2 (default ../../tests/fixtures/guest-metal-app.ipa)
#
# The Metal dylib is a real arm64 Mach-O shared
# library with install name
# /System/Library/Frameworks/Metal.framework/Metal.
# It links the guest GuestFoundation dylib by install
# name; the IOSGuestMetalBridge symbol binds to the
# host Metal bridge at load.
#
# Requires NDK r27c at ~/workspace/android-toolchain.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
SDK="$DIR/../stub-sdk/include"
OUT_ROOT="${1:-$DIR}"
IPA_OUT="${2:-$DIR/../../tests/fixtures/guest-metal-app.ipa}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/stub-libs/GuestFoundation.framework" \
  "$WORK/stub-libs/UIKit.framework" \
  "$WORK/stub-libs/QuartzCore.framework" \
  "$WORK/stub-libs/Metal.framework" \
  "$WORK/stub-libs/CoreFoundation.framework" \
  "$WORK/stub-libs/Foundation.framework"
cp "$DIR/stub-libs/GuestFoundation.tbd" "$WORK/stub-libs/GuestFoundation.framework/GuestFoundation.tbd"
cp "$DIR/stub-libs/UIKit.tbd" "$WORK/stub-libs/UIKit.framework/UIKit.tbd"
cp "$DIR/stub-libs/QuartzCore.tbd" "$WORK/stub-libs/QuartzCore.framework/QuartzCore.tbd"
cp "$DIR/stub-libs/Metal.tbd" "$WORK/stub-libs/Metal.framework/Metal.tbd"
cp "$DIR/../build-calculator/stub-libs/CoreFoundation.tbd" "$WORK/stub-libs/CoreFoundation.framework/CoreFoundation.tbd"
cp "$DIR/../build-calculator/stub-libs/Foundation.tbd" "$WORK/stub-libs/Foundation.framework/Foundation.tbd"
cp "$DIR/stub-libs/libobjc.tbd" "$WORK/stub-libs/libobjc.tbd"
cp "$DIR/stub-libs/libSystem-bridge.tbd" "$WORK/stub-libs/libSystem.tbd"

# Foundation stub augmented with the host-served error
# class symbols guest Metal code messages.
cat > "$WORK/stub-libs/Foundation.framework/Foundation.tbd" <<'TBD'
--- !tapi-tbd
tbd-version: 4
targets: [ arm64-ios ]
install-name: '/System/Library/Frameworks/Foundation.framework/Foundation'
exports:
  - targets: [ arm64-ios ]
    symbols: [ _NSStringFromClass, _OBJC_CLASS_$_NSMutableString, _OBJC_CLASS_$_NSNumber, _OBJC_CLASS_$_NSError, _OBJC_METACLASS_$_NSError ]
...
TBD

# Guest Metal dylib.
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fno-stack-protector -fno-objc-arc \
  -I "$SDK" -I "$DIR/src" \
  -c "$DIR/src/GuestMetal.m" -o "$WORK/GuestMetal.o"
"$NDK/ld64.lld" -dylib -arch arm64 -platform_version ios 15.0 18.0 \
  -install_name /System/Library/Frameworks/Metal.framework/Metal \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/GuestMetal.o" \
  -framework GuestFoundation -framework Foundation -framework CoreFoundation -lobjc -lSystem \
  -o "$WORK/Metal"

METAL_DIR="$OUT_ROOT/guest-system/System/Library/Frameworks/Metal.framework"
mkdir -p "$METAL_DIR"
cp "$WORK/Metal" "$METAL_DIR/Metal"
cat > "$METAL_DIR/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key>
	<string>Metal</string>
	<key>CFBundleIdentifier</key>
	<string>com.example.guestmetal</string>
	<key>CFBundleName</key>
	<string>Metal</string>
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

# Guest QuartzCore dylib (CAMetalDrawable lives there).
"$DIR/build-guest-quartzcore.sh" "$OUT_ROOT" "$WORK/guest-layers-app.ipa"

# Metal fixture app.
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fno-stack-protector -fno-objc-arc \
  -I "$SDK" -I "$DIR/src" \
  -c "$DIR/fixture-metal/main.m" -o "$WORK/main.o"
"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/main.o" \
  -framework Metal -framework QuartzCore -framework UIKit \
  -framework GuestFoundation -framework Foundation -framework CoreFoundation \
  -lobjc -lSystem \
  -o "$WORK/GuestMetalApp"

mkdir -p "$(dirname "$IPA_OUT")"
python3 "$DIR/fixture-metal/package_ipa.py" "$WORK/GuestMetalApp" "$IPA_OUT"
echo "built $METAL_DIR/Metal"
echo "built $IPA_OUT"
