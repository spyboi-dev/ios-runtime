#!/bin/sh
# Build tests/fixtures/framework-app.ipa: an app whose main
# uses an ObjC class from a shipped framework (TestKit),
# which itself depends on a second shipped framework
# (TestKit2). Proves shipped-framework discovery, load
# order, cross-framework binding, guest class registration,
# and framework initializers at launch.
# Requires NDK r27c at ~/workspace/android-toolchain.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
SDK="$DIR/../stub-sdk/include"
OUT="${1:-$DIR/../../tests/fixtures/framework-app.ipa}"
WORK="$(mktemp -d)"

mkdir -p "$WORK/stub-libs/Foundation.framework" \
  "$WORK/stub-libs/TestKit.framework" \
  "$WORK/stub-libs/TestKit2.framework"
cp "$DIR/stub-libs/Foundation.tbd" "$WORK/stub-libs/Foundation.framework/Foundation.tbd"
cp "$DIR/stub-libs/TestKit.tbd" "$WORK/stub-libs/TestKit.framework/TestKit.tbd"
cp "$DIR/stub-libs/TestKit2.tbd" "$WORK/stub-libs/TestKit2.framework/TestKit2.tbd"
cp "$DIR/stub-libs/libobjc.tbd" "$WORK/stub-libs/libobjc.tbd"
cp "$DIR/stub-libs/libSystem.tbd" "$WORK/stub-libs/libSystem.tbd"

# TestKit2: leaf dylib, no dependencies.
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -c "$DIR/testkit2.c" -o "$WORK/testkit2.o"
"$NDK/ld64.lld" -dylib -arch arm64 -platform_version ios 15.0 18.0 \
  -install_name @rpath/TestKit2.framework/TestKit2 \
  "$WORK/testkit2.o" -o "$WORK/TestKit2"

# TestKit: ObjC class + C function, depends on TestKit2.
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -I "$SDK" -I "$DIR" \
  -c "$DIR/TKAnswer.m" -o "$WORK/TKAnswer.o"
"$NDK/ld64.lld" -dylib -arch arm64 -platform_version ios 15.0 18.0 \
  -install_name @rpath/TestKit.framework/TestKit \
  -rpath @loader_path/.. \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/TKAnswer.o" \
  -framework TestKit2 -framework Foundation -lobjc -lSystem \
  -o "$WORK/TestKit"

# App: main uses TKAnswer from TestKit.
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -I "$SDK" -I "$DIR" \
  -c "$DIR/main.m" -o "$WORK/main.o"
"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
  -rpath @executable_path/Frameworks \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/main.o" \
  -framework TestKit -framework Foundation -lobjc -lSystem \
  -o "$WORK/FrameworkApp"

mkdir -p "$(dirname "$OUT")"
python3 "$DIR/package_ipa.py" "$WORK" "$OUT"
rm -rf "$WORK"
echo "built $OUT"
