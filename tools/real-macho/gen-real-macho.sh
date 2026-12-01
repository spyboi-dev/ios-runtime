#!/bin/sh
# Build a real arm64-apple-ios Mach-O executable with the NDK clang.
# No iOS SDK is installed, so the program is freestanding (-nostdlib)
# and _main just returns 42. Output: tests/fixtures/real-arm64-macho.
# The NDK clang (18.0.3) targets arm64-apple-ios for codegen and
# ld64.lld links a real MH_EXECUTE with __PAGEZERO, __TEXT,
# __LINKEDIT, LC_BUILD_VERSION (platform ios, minos 15.0, sdk 18.0)
# and LC_MAIN. Requires NDK r27c at ~/workspace/android-toolchain.
set -e
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
DIR="$(cd "$(dirname "$0")" && pwd)"
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding -c "$DIR/main.s" -o /tmp/real-macho.o
"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 /tmp/real-macho.o -o "$DIR/../../tests/fixtures/real-arm64-macho"
rm -f /tmp/real-macho.o
echo "built tests/fixtures/real-arm64-macho"
