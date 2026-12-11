#!/bin/sh
# Build the sockets fixture IPA (network-egress slice).
# Output: ../../tests/fixtures/guest-sockets-app.ipa
# Requires NDK r27c at ~/workspace/android-toolchain.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
SDK="$DIR/../stub-sdk/include"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/stub-libs/CoreFoundation.framework"
cp "$DIR/../build-calculator/stub-libs/CoreFoundation.tbd" "$WORK/stub-libs/CoreFoundation.framework/CoreFoundation.tbd"
cp "$DIR/stub-libs/libobjc.tbd" "$WORK/stub-libs/libobjc.tbd"
cp "$DIR/stub-libs/libSystem-bridge.tbd" "$WORK/stub-libs/libSystem.tbd"

"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fno-stack-protector -fno-objc-arc \
  -I "$SDK" -I "$DIR/src" \
  -c "$DIR/fixture-sockets/main.c" -o "$WORK/main.o"
"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/main.o" \
  -framework CoreFoundation -lobjc -lSystem \
  -o "$WORK/SocketsApp"

mkdir -p "$DIR/../../tests/fixtures"
python3 "$DIR/fixture-sockets/package_ipa.py" "$WORK/SocketsApp" \
  "$DIR/../../tests/fixtures/guest-sockets-app.ipa"
echo "built guest-sockets-app.ipa"
