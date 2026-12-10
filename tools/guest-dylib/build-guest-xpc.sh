#!/bin/sh
# Build the XPC slice fixtures: rebuilds GuestFoundation
# (NSXPC classes live there) into the guest system image,
# then packages the XPC app + service fixture IPAs.
#
# Outputs:
#   tests/fixtures/guest-xpc-app.ipa
#   tests/fixtures/guest-xpc-service.ipa
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
SDK="$DIR/../stub-sdk/include"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# Rebuild the guest system image (GuestFoundation dylib).
"$DIR/build-guest-dylib.sh" "$DIR" "$WORK/guest-foundation-app.ipa"

mkdir -p "$WORK/stub-libs/GuestFoundation.framework" \
  "$WORK/stub-libs/CoreFoundation.framework"
cp "$DIR/stub-libs/GuestFoundation.tbd" "$WORK/stub-libs/GuestFoundation.framework/GuestFoundation.tbd"
cp "$DIR/../build-calculator/stub-libs/CoreFoundation.tbd" "$WORK/stub-libs/CoreFoundation.framework/CoreFoundation.tbd"
cp "$DIR/stub-libs/libobjc.tbd" "$WORK/stub-libs/libobjc.tbd"
cp "$DIR/stub-libs/libSystem-bridge.tbd" "$WORK/stub-libs/libSystem.tbd"

for fixture in app service; do
  "$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
    -fno-stack-protector -fno-objc-arc -fblocks -fno-exceptions -fno-objc-exceptions \
    -I "$SDK" -I "$DIR/src" \
    -c "$DIR/fixture-xpc/$fixture.m" -o "$WORK/$fixture.o"
done

"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/app.o" \
  -framework GuestFoundation -framework CoreFoundation -lobjc -lSystem \
  -o "$WORK/GuestXPCApp"
"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/service.o" \
  -framework GuestFoundation -framework CoreFoundation -lobjc -lSystem \
  -o "$WORK/GuestXPCService"

FIXTURES="$DIR/../../tests/fixtures"
python3 "$DIR/fixture-xpc/package_ipa.py" "$WORK/GuestXPCApp" \
  "$FIXTURES/guest-xpc-app.ipa" GuestXPCApp com.example.guestxpcapp
python3 "$DIR/fixture-xpc/package_ipa.py" "$WORK/GuestXPCService" \
  "$FIXTURES/guest-xpc-service.ipa" GuestXPCService com.example.calc
echo "built $FIXTURES/guest-xpc-app.ipa"
echo "built $FIXTURES/guest-xpc-service.ipa"
