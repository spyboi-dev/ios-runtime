#!/bin/sh
# Build the guest WebKit dylib into the guest system
# image and build the webview fixture IPA.
#
# Outputs:
#   $1/guest-system/System/Library/Frameworks/WebKit.framework/WebKit
#       (default $1: this directory)
#   $2 (default ../../tests/fixtures/guest-webview-app.ipa)
#
# The WebKit dylib is a real arm64 Mach-O shared
# library with install name
# /System/Library/Frameworks/WebKit.framework/WebKit.
# It links the guest UIKit and GuestFoundation dylibs
# by install name; the IOSGuestMediaBridge symbol binds
# to the host media bridge (index 1020) at load. NSURL,
# NSURLRequest, and NSError stay host Foundation
# classes: the build augments the Foundation stub with
# their class symbols so guest code can message them.
#
# Requires NDK r27c at ~/workspace/android-toolchain.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
SDK="$DIR/../stub-sdk/include"
OUT_ROOT="${1:-$DIR}"
IPA_OUT="${2:-$DIR/../../tests/fixtures/guest-webview-app.ipa}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/stub-libs/GuestFoundation.framework" \
  "$WORK/stub-libs/UIKit.framework" \
  "$WORK/stub-libs/WebKit.framework" \
  "$WORK/stub-libs/CoreFoundation.framework" \
  "$WORK/stub-libs/Foundation.framework"
cp "$DIR/stub-libs/GuestFoundation.tbd" "$WORK/stub-libs/GuestFoundation.framework/GuestFoundation.tbd"
cp "$DIR/stub-libs/UIKit.tbd" "$WORK/stub-libs/UIKit.framework/UIKit.tbd"
cp "$DIR/stub-libs/WebKit.tbd" "$WORK/stub-libs/WebKit.framework/WebKit.tbd"
cp "$DIR/../build-calculator/stub-libs/CoreFoundation.tbd" "$WORK/stub-libs/CoreFoundation.framework/CoreFoundation.tbd"
cp "$DIR/stub-libs/libobjc.tbd" "$WORK/stub-libs/libobjc.tbd"
cp "$DIR/stub-libs/libSystem-bridge.tbd" "$WORK/stub-libs/libSystem.tbd"

# Foundation stub augmented with the host-served URL and
# error class symbols guest WebKit code messages.
cat > "$WORK/stub-libs/Foundation.framework/Foundation.tbd" <<'TBD'
--- !tapi-tbd
tbd-version: 4
targets: [ arm64-ios ]
install-name: '/System/Library/Frameworks/Foundation.framework/Foundation'
exports:
  - targets: [ arm64-ios ]
    symbols: [ _NSStringFromClass, _OBJC_CLASS_$_NSMutableString, _OBJC_CLASS_$_NSNumber, _OBJC_CLASS_$_NSURL, _OBJC_METACLASS_$_NSURL, _OBJC_CLASS_$_NSURLRequest, _OBJC_METACLASS_$_NSURLRequest, _OBJC_CLASS_$_NSError, _OBJC_METACLASS_$_NSError ]
...
TBD

# Guest WebKit dylib.
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fno-stack-protector -fno-objc-arc \
  -I "$SDK" -I "$DIR/src" \
  -c "$DIR/src/GuestWebKit.m" -o "$WORK/GuestWebKit.o"
"$NDK/ld64.lld" -dylib -arch arm64 -platform_version ios 15.0 18.0 \
  -install_name /System/Library/Frameworks/WebKit.framework/WebKit \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/GuestWebKit.o" \
  -framework UIKit -framework GuestFoundation -framework Foundation \
  -framework CoreFoundation -lobjc -lSystem \
  -o "$WORK/WebKit"

WK_DIR="$OUT_ROOT/guest-system/System/Library/Frameworks/WebKit.framework"
mkdir -p "$WK_DIR"
cp "$WORK/WebKit" "$WK_DIR/WebKit"
cat > "$WK_DIR/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key>
	<string>WebKit</string>
	<key>CFBundleIdentifier</key>
	<string>com.example.guestwebkit</string>
	<key>CFBundleName</key>
	<string>WebKit</string>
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

# Webview fixture app.
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fno-stack-protector -fno-objc-arc \
  -I "$SDK" -I "$DIR/src" \
  -c "$DIR/fixture-webview/main.m" -o "$WORK/main.o"
"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/main.o" \
  -framework WebKit -framework UIKit -framework GuestFoundation \
  -framework Foundation -framework CoreFoundation -lobjc -lSystem \
  -o "$WORK/GuestWebViewApp"

mkdir -p "$(dirname "$IPA_OUT")"
python3 "$DIR/fixture-webview/package_ipa.py" "$WORK/GuestWebViewApp" "$IPA_OUT"
echo "built $WK_DIR/WebKit"
echo "built $IPA_OUT"
