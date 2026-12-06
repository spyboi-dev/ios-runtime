#!/bin/sh
# Build the P1 guest system image and its fixture IPA.
#
# Outputs:
#   $1/guest-system/System/Library/Frameworks/GuestFoundation.framework/GuestFoundation
#       (default $1: this directory)
#   $2 (default ../../tests/fixtures/guest-foundation-app.ipa)
#
# The guest dylib is a real arm64 Mach-O shared library with
# install name /System/Library/Frameworks/GuestFoundation.framework/GuestFoundation.
# The fixture app links against it through a .tbd stub and
# does not embed it: at launch the runtime must load the
# dylib from the guest system image directory and bind the
# app's imports into it.
#
# Requires NDK r27c at ~/workspace/android-toolchain (clang +
# ld64.lld), the same route as tools/build-framework-app.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
SDK="$DIR/../stub-sdk/include"
OUT_ROOT="${1:-$DIR}"
IPA_OUT="${2:-$DIR/../../tests/fixtures/guest-foundation-app.ipa}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/stub-libs/GuestFoundation.framework" \
  "$WORK/stub-libs/CoreFoundation.framework"
cp "$DIR/stub-libs/GuestFoundation.tbd" "$WORK/stub-libs/GuestFoundation.framework/GuestFoundation.tbd"
cp "$DIR/../build-calculator/stub-libs/CoreFoundation.tbd" "$WORK/stub-libs/CoreFoundation.framework/CoreFoundation.tbd"
cp "$DIR/stub-libs/libobjc.tbd" "$WORK/stub-libs/libobjc.tbd"
cp "$DIR/../build-calculator/stub-libs/libSystem.tbd" "$WORK/stub-libs/libSystem.tbd"

# Guest dylib: NSString/NSMutableString/NSNumber in guest
# code. Depends only on libobjc + libSystem (host bridges)
# and CoreFoundation for the constant-string class reference.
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

FW_DIR="$OUT_ROOT/guest-system/System/Library/Frameworks/GuestFoundation.framework"
mkdir -p "$FW_DIR"
cp "$WORK/GuestFoundation" "$FW_DIR/GuestFoundation"
cat > "$FW_DIR/Info.plist" <<'PLIST'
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

# Fixture app: links the guest framework by install name.
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fno-stack-protector -fno-objc-arc \
  -I "$SDK" -I "$DIR/src" \
  -c "$DIR/fixture/main.m" -o "$WORK/main.o"
"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/main.o" \
  -framework GuestFoundation -framework CoreFoundation -lobjc -lSystem \
  -o "$WORK/GuestFoundationApp"

mkdir -p "$(dirname "$IPA_OUT")"
python3 "$DIR/fixture/package_ipa.py" "$WORK/GuestFoundationApp" "$IPA_OUT"
echo "built guest system image at $OUT_ROOT/guest-system"
echo "built $IPA_OUT"
