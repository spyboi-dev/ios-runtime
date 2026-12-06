#!/bin/sh
# Build the P3 survey-stub proof: generate the PushKit stub
# source from the api-registry, compile it as a guest dylib
# into the guest system image, and package the stub fixture
# IPA that verifies the guest-side census.
#
# Outputs:
#   $1/guest-system/System/Library/Frameworks/PushKit.framework/PushKit
#       (default $1: this directory; same tree as
#       build-guest-dylib.sh)
#   $2 (default ../../tests/fixtures/guest-stub-app.ipa)
#
# Requires NDK r27c at ~/workspace/android-toolchain and
# cargo for gen-stub.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
SDK="$DIR/../stub-sdk/include"
OUT_ROOT="${1:-$DIR}"
IPA_OUT="${2:-$DIR/../../tests/fixtures/guest-stub-app.ipa}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

export PATH="$HOME/.cargo/bin:$PATH"
export TMPDIR="${TMPDIR:-$HOME/workspace/tmp}"
cargo run -q --manifest-path "$DIR/gen-stub/Cargo.toml" -- PushKit "$WORK/PushKitStub.m"

mkdir -p "$WORK/stub-libs/PushKit.framework"
cp "$DIR/stub-libs/PushKit.tbd" "$WORK/stub-libs/PushKit.framework/PushKit.tbd"
cp "$DIR/stub-libs/libobjc.tbd" "$WORK/stub-libs/libobjc.tbd"
cp "$DIR/../build-calculator/stub-libs/libSystem.tbd" "$WORK/stub-libs/libSystem.tbd"

"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fno-stack-protector -fno-objc-arc \
  -I "$SDK" \
  -c "$WORK/PushKitStub.m" -o "$WORK/PushKitStub.o"
"$NDK/ld64.lld" -dylib -arch arm64 -platform_version ios 15.0 18.0 \
  -install_name /System/Library/Frameworks/PushKit.framework/PushKit \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/PushKitStub.o" \
  -lobjc -lSystem \
  -o "$WORK/PushKit"

FW_DIR="$OUT_ROOT/guest-system/System/Library/Frameworks/PushKit.framework"
mkdir -p "$FW_DIR"
cp "$WORK/PushKit" "$FW_DIR/PushKit"
cat > "$FW_DIR/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key>
	<string>PushKit</string>
	<key>CFBundleIdentifier</key>
	<string>com.example.pushkitstub</string>
	<key>CFBundleName</key>
	<string>PushKit</string>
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

"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fno-stack-protector -fno-objc-arc \
  -I "$SDK" \
  -c "$DIR/stub-fixture/main.m" -o "$WORK/main.o"
"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/main.o" \
  -framework PushKit -lobjc -lSystem \
  -o "$WORK/GuestStubApp"

mkdir -p "$(dirname "$IPA_OUT")"
python3 "$DIR/stub-fixture/package_ipa.py" "$WORK/GuestStubApp" "$IPA_OUT"
echo "built PushKit survey stub into $OUT_ROOT/guest-system"
echo "built $IPA_OUT"
