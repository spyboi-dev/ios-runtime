#!/bin/sh
# Build the cloned iPhoneCalculator (tools/real-app/) against the
# stub SDK and package it as an .ipa. The clone is a real
# third-party ObjC app; the stub SDK declares the selectors the
# HLE executes. Output: $1 or ~/workspace/real-app-test/iPhoneCalculator.ipa.
# Requires NDK r27c at ~/workspace/android-toolchain.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
SRC="$DIR/../real-app/iPhoneCalculator"
SDK="$DIR/../stub-sdk/include"
OUT="${1:-$HOME/workspace/real-app-test/iPhoneCalculator.ipa}"
WORK="$(mktemp -d)"

for f in main AppDelegate CalculatorViewController; do
  "$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
    -I "$SDK" -I "$SRC" -include "$SRC/Settings.h" \
    -c "$SRC/$f.m" -o "$WORK/$f.o"
done

mkdir -p "$WORK/stub-libs/UIKit.framework" \
  "$WORK/stub-libs/Foundation.framework" \
  "$WORK/stub-libs/CoreFoundation.framework"
cp "$DIR/stub-libs/UIKit.tbd" "$WORK/stub-libs/UIKit.framework/UIKit.tbd"
cp "$DIR/stub-libs/Foundation.tbd" "$WORK/stub-libs/Foundation.framework/Foundation.tbd"
cp "$DIR/stub-libs/CoreFoundation.tbd" "$WORK/stub-libs/CoreFoundation.framework/CoreFoundation.tbd"
cp "$DIR/stub-libs/libobjc.tbd" "$WORK/stub-libs/libobjc.tbd"
cp "$DIR/stub-libs/libSystem.tbd" "$WORK/stub-libs/libSystem.tbd"

"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/main.o" "$WORK/AppDelegate.o" "$WORK/CalculatorViewController.o" \
  -framework UIKit -framework Foundation -framework CoreFoundation \
  -lobjc -lSystem -o "$WORK/iPhoneCalculator"

mkdir -p "$(dirname "$OUT")"
python3 "$DIR/package_ipa.py" "$WORK/iPhoneCalculator" "$OUT"
rm -rf "$WORK"
echo "built $OUT"
