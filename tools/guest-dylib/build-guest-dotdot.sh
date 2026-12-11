#!/bin/sh
# Build the dot-dot lookup fixture IPA.
#
# Output: ../../tests/fixtures/guest-dotdot-app.ipa
#
# The fixture is plain C against libSystem only: it runs
# the dot-dot table (prefix-checked "." and "..", symlink
# parents, sandbox-root clamping) through guest-visible
# open/stat/lstat/chdir/unlink/readlink calls and returns
# 42 when every row passes.
#
# Requires NDK r27c at ~/workspace/android-toolchain.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
IPA_OUT="${1:-$DIR/../../tests/fixtures/guest-dotdot-app.ipa}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/stub-libs"
cp "$DIR/stub-libs/libSystem-bridge.tbd" "$WORK/stub-libs/libSystem.tbd"

"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fno-stack-protector \
  -c "$DIR/fixture-dotdot/main.c" -o "$WORK/main.o"
"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
  -L "$WORK/stub-libs" \
  "$WORK/main.o" -lSystem \
  -o "$WORK/DotdotApp"

mkdir -p "$(dirname "$IPA_OUT")"
python3 "$DIR/fixture-samples/package_ipa.py" "$WORK/DotdotApp" \
  "$IPA_OUT" DotdotApp com.example.guestdotdot dotdot
echo "built $IPA_OUT"
