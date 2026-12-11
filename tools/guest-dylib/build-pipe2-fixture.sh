#!/bin/sh
# Build the pipe2/dup3 fixture IPA (round 22): a plain C
# guest main that drives pipe2/dup3/fcntl through the
# libSystem C surface and returns 42 only when every check
# holds. No guest dylib is involved; the fixture links
# libSystem alone.
#
# Output: $1 (default ../../tests/fixtures/guest-pipe2-app.ipa)
#
# Requires NDK r27c at ~/workspace/android-toolchain.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
IPA_OUT="${1:-$DIR/../../tests/fixtures/guest-pipe2-app.ipa}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/stub-libs"
cp "$DIR/../build-calculator/stub-libs/libSystem.tbd" "$WORK/stub-libs/libSystem.tbd"

"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fno-stack-protector \
  -c "$DIR/fixture-pipe2/main.c" -o "$WORK/main.o"
"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
  -undefined dynamic_lookup \
  -L "$WORK/stub-libs" \
  "$WORK/main.o" \
  -lSystem \
  -o "$WORK/GuestPipe2App"

mkdir -p "$(dirname "$IPA_OUT")"
python3 "$DIR/fixture-pipe2/package_ipa.py" "$WORK/GuestPipe2App" "$IPA_OUT"
echo "built $IPA_OUT"
