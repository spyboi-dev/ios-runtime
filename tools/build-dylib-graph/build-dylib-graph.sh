#!/bin/sh
# Build tests/fixtures/dylib-graph/*.dylib: five real MH_DYLIBs
# linked into a chain (E calls D calls C calls B calls A, each
# adding its own value through a GOT slot), a weak-import dylib,
# and a classic-format dylib without chained fixups. Real NDK
# clang + ld64.lld output, no iOS SDK. The cross-dylib calls use
# @GOTPAGE indirection, so the linker emits a bind fixup for each
# GOT slot instead of a lazy stub; ld64.lld cannot link lazy stubs
# here because dyld_stub_binder is not available (its lookup for
# the unprefixed name segfaults). Rerun to regenerate the fixtures.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
OUT="$DIR/../../tests/fixtures/dylib-graph"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
mkdir -p "$OUT"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

asm() {
    "$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
        -c "$DIR/$1.s" -o "$TMP/$1.o"
}
dylib() {
    # $1 = name, $2 = extra link args
    "$NDK/ld64.lld" -dylib -arch arm64 -platform_version ios 15.0 18.0 \
        -fixup_chains -install_name "@rpath/$1.dylib" \
        "$TMP/$1.o" $2 -o "$OUT/$1.dylib"
}

for n in libA libB libC libD libE libW libMissing; do asm "$n"; done
dylib libA ""
dylib libB "$OUT/libA.dylib"
dylib libC "$OUT/libB.dylib"
dylib libD "$OUT/libC.dylib"
dylib libE "$OUT/libD.dylib"
dylib libMissing ""
# libW imports _a_value and _missing_fn weakly: both bind when
# present, and a missing weak import binds to 0.
"$NDK/ld64.lld" -dylib -arch arm64 -platform_version ios 15.0 18.0 \
    -fixup_chains -install_name "@rpath/libW.dylib" \
    "$TMP/libW.o" -weak_library "$OUT/libA.dylib" \
    -weak_library "$OUT/libMissing.dylib" -o "$OUT/libW.dylib"
# Classic format: LC_DYLD_INFO_ONLY export trie, no chained fixups.
"$NDK/ld64.lld" -dylib -arch arm64 -platform_version ios 15.0 18.0 \
    -no_fixup_chains -install_name "@rpath/libA.dylib" \
    "$TMP/libA.o" -o "$OUT/libA_classic.dylib"
echo "built: $(ls "$OUT")"
