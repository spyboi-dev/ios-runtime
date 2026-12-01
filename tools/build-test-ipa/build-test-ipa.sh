#!/bin/sh
# Build tests/fixtures/test-app.ipa: a real .ipa (valid zip, real
# Payload layout) whose executable is the real clang-built
# arm64-apple-ios Mach-O from tools/real-macho and whose embedded
# framework is a real MH_DYLIB built with ld64.lld. No iOS SDK.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"

# Main executable: _main returns 42.
"$DIR/../real-macho/gen-real-macho.sh"

# Embedded framework dylib: _testkit_answer returns 42.
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding -c "$DIR/testkit.s" -o /tmp/testkit.o
"$NDK/ld64.lld" -dylib -arch arm64 -platform_version ios 15.0 18.0 \
  -install_name @rpath/TestKit.framework/TestKit \
  /tmp/testkit.o -o "$DIR/TestKit"
rm -f /tmp/testkit.o

python3 "$DIR/build_ipa.py"
