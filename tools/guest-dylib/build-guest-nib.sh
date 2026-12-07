#!/bin/sh
# Build the guest nib + storyboard fixture IPAs.
#
# Outputs:
#   $1 (default ../../tests/fixtures/guest-nib-app.ipa)
#   $2 (default ../../tests/fixtures/guest-storyboard-app.ipa)
#
# Both apps link UIKit by install name; the guest system
# image supplies the guest UIKit dylib (build it with
# build-guest-uikit.sh). This script does not rebuild the
# guest dylibs. Nib resources come from gen-nib.py and are
# round-trip checked (--check / --check-storyboard)
# before packaging, so a malformed archive fails the
# build instead of the probe.
#
# Requires NDK r27c at ~/workspace/android-toolchain.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
SDK="$DIR/../stub-sdk/include"
NIB_IPA_OUT="${1:-$DIR/../../tests/fixtures/guest-nib-app.ipa}"
STORYBOARD_IPA_OUT="${2:-$DIR/../../tests/fixtures/guest-storyboard-app.ipa}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/stub-libs/GuestFoundation.framework" \
  "$WORK/stub-libs/UIKit.framework" \
  "$WORK/stub-libs/CoreFoundation.framework" \
  "$WORK/stub-libs/Foundation.framework"
cp "$DIR/stub-libs/GuestFoundation.tbd" "$WORK/stub-libs/GuestFoundation.framework/GuestFoundation.tbd"
cp "$DIR/stub-libs/UIKit.tbd" "$WORK/stub-libs/UIKit.framework/UIKit.tbd"
cp "$DIR/../build-calculator/stub-libs/CoreFoundation.tbd" "$WORK/stub-libs/CoreFoundation.framework/CoreFoundation.tbd"
cp "$DIR/../build-calculator/stub-libs/Foundation.tbd" "$WORK/stub-libs/Foundation.framework/Foundation.tbd"
cp "$DIR/stub-libs/libobjc.tbd" "$WORK/stub-libs/libobjc.tbd"
cp "$DIR/stub-libs/libSystem-bridge.tbd" "$WORK/stub-libs/libSystem.tbd"

build_app() {
  # $1 fixture dir, $2 executable name
  "$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
    -fno-stack-protector -fno-objc-arc \
    -I "$SDK" -I "$DIR/src" \
    -c "$DIR/$1/main.m" -o "$WORK/$2.o"
  "$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
    -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
    "$WORK/$2.o" \
    -framework UIKit -framework GuestFoundation -framework Foundation \
    -framework CoreFoundation -lobjc -lSystem \
    -o "$WORK/$2"
}

# Nib resources, verified before packaging.
python3 "$DIR/gen-nib.py" nib-view "$WORK/NibView.nib"
python3 "$DIR/gen-nib.py" --check "$WORK/NibView.nib"
python3 "$DIR/gen-nib.py" storyboard "$WORK/Main.storyboardc"
python3 "$DIR/gen-nib.py" --check-storyboard "$WORK/Main.storyboardc"

build_app fixture-nib GuestNibApp
mkdir -p "$(dirname "$NIB_IPA_OUT")"
python3 "$DIR/fixture-nib/package_ipa.py" \
  "$WORK/GuestNibApp" "$WORK/NibView.nib" "$NIB_IPA_OUT"
echo "built $NIB_IPA_OUT"

build_app fixture-storyboard GuestStoryboardApp
mkdir -p "$(dirname "$STORYBOARD_IPA_OUT")"
python3 "$DIR/fixture-storyboard/package_ipa.py" \
  "$WORK/GuestStoryboardApp" "$WORK/Main.storyboardc" "$STORYBOARD_IPA_OUT"
echo "built $STORYBOARD_IPA_OUT"
