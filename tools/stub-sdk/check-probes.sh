#!/bin/sh
# Check the stub SDK probes. Both probes must compile clean
# against the headers: probe_hle_only.m and
# probe_real_app_callsites.m (the calculator call sites).
# Only the probe files in this directory are compiled, never any
# cloned app source.
set -e
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
DIR="$(cd "$(dirname "$0")" && pwd)"
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fsyntax-only -I "$DIR/include" "$DIR/tests/probe_hle_only.m"
echo "probe_hle_only.m: OK"
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -fsyntax-only -I "$DIR/include" "$DIR/tests/probe_real_app_callsites.m"
echo "probe_real_app_callsites.m: OK"
