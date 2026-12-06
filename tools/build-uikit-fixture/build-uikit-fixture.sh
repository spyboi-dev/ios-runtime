#!/bin/sh
# Build the UIKit fixture (main.m in this directory) against
# the stub SDK and package it as an .ipa.
# Output: $1 or ~/workspace/uikit-fixture-test/UIKitFixture.ipa.
# Requires NDK r27c at ~/workspace/android-toolchain.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
SDK="$DIR/../stub-sdk/include"
OUT="${1:-$HOME/workspace/uikit-fixture-test/UIKitFixture.ipa}"
WORK="$(mktemp -d)"

"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding -fno-stack-protector \
  -I "$SDK" \
  -c "$DIR/main.m" -o "$WORK/main.o"

mkdir -p "$WORK/stub-libs/UIKit.framework" \
  "$WORK/stub-libs/Foundation.framework" \
  "$WORK/stub-libs/CoreFoundation.framework"
cp "$DIR/stub-libs/UIKit.tbd" "$WORK/stub-libs/UIKit.framework/UIKit.tbd"
cp "$DIR/stub-libs/Foundation.tbd" "$WORK/stub-libs/Foundation.framework/Foundation.tbd"
cp "$DIR/../build-calculator/stub-libs/CoreFoundation.tbd" "$WORK/stub-libs/CoreFoundation.framework/CoreFoundation.tbd"
cp "$DIR/../build-calculator/stub-libs/libobjc.tbd" "$WORK/stub-libs/libobjc.tbd"
cp "$DIR/../build-calculator/stub-libs/libSystem.tbd" "$WORK/stub-libs/libSystem.tbd"

"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/main.o" \
  -framework UIKit -framework Foundation -framework CoreFoundation \
  -lobjc -lSystem -o "$WORK/UIKitFixture"

mkdir -p "$(dirname "$OUT")"
python3 "$DIR/package_ipa.py" "$WORK/UIKitFixture" "$OUT"
rm -rf "$WORK"
echo "built $OUT"
