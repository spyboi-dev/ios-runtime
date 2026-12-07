#!/bin/sh
# Build the P4 sample-suite fixture IPAs (counter,
# stopwatch, palette, notes, photogrid). Each app links
# UIKit/QuartzCore by install name; the guest system image
# supplies the guest dylibs. Outputs:
# ../../tests/fixtures/sample-<name>-app.ipa
#
# Requires NDK r27c at ~/workspace/android-toolchain.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
SDK="$DIR/../stub-sdk/include"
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

build_one() {
  name="$1"; exe="$2"; bundle="$3"
  "$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
    -fno-stack-protector -fno-objc-arc \
    -I "$SDK" -I "$DIR/src" \
    -c "$DIR/fixture-samples/$name/main.m" -o "$WORK/$name.o"
  "$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
    -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
    "$WORK/$name.o" \
    -framework UIKit -framework QuartzCore -framework GuestFoundation \
    -framework Foundation -framework CoreFoundation -lobjc -lSystem \
    -o "$WORK/$exe"
  python3 "$DIR/fixture-samples/package_ipa.py" "$WORK/$exe" \
    "$DIR/../../tests/fixtures/sample-$name-app.ipa" "$exe" "$bundle" "$name"
  echo "built sample-$name-app.ipa"
}

build_one counter CounterApp com.example.sample.counter
build_one stopwatch StopwatchApp com.example.sample.stopwatch
build_one palette PaletteApp com.example.sample.palette
build_one notes NotesApp com.example.sample.notes
build_one photogrid PhotoGridApp com.example.sample.photogrid
