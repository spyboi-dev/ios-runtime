#!/bin/bash
# Collect Swift runtime libraries from the pinned Xcode toolchain.
# These are the Swift project's builds of the upstream swiftlang/swift source
# (Apache-2.0, redistributable as Swift runtime libraries). Provenance is
# recorded; a from-source stdlib build is follow-up work (see README).
set -euo pipefail
OUT="${OUT:-$PWD/out}"
mkdir -p "$OUT/swift-runtime"
TOOLCHAIN="$(xcode-select -p)/Toolchains/XcodeDefault.xctoolchain"
# Xcode 26 moved the iphoneos runtime libs; discover the directory that
# actually contains libswiftCore.dylib instead of assuming the old path.
SWIFT_LIB="$(find "$(xcode-select -p)" -name libswiftCore.dylib -path '*iphoneos*' 2>/dev/null | head -1 | xargs dirname)"
if [ -z "$SWIFT_LIB" ] || [ ! -d "$SWIFT_LIB" ]; then
  echo "libswiftCore.dylib not found under $(xcode-select -p)"
  find "$(xcode-select -p)" -name 'libswiftCore*' 2>/dev/null | head -20
  exit 1
fi
echo "toolchain: $TOOLCHAIN"
echo "swift runtime dir: $SWIFT_LIB"
swift --version
xcodebuild -version

LIBS="libswiftCore.dylib libswift_Concurrency.dylib libswift_StringProcessing.dylib \
libswift_RegexParser.dylib libswiftDispatch.dylib libswiftDarwin.dylib \
libswiftObjectiveC.dylib libswiftos.dylib libswiftsimd.dylib \
libswift_Builtin_float.dylib libswift_errno.dylib libswift_math.dylib \
libswift_signal.dylib libswift_stdio.dylib libswift_time.dylib \
libswiftunistd.dylib libswiftsys_time.dylib libswiftObservation.dylib \
libswiftSynchronization.dylib libswiftRegexBuilder.dylib \
libswiftCoreFoundation.dylib libswiftCoreGraphics.dylib libswiftCoreData.dylib \
libswiftNetwork.dylib libswiftUniformTypeIdentifiers.dylib \
libswiftUniformTypeIdentifiersConstants.dylib libswiftXPC.dylib \
libswiftUIKit.dylib libswiftQuartzCore.dylib libswiftMetal.dylib \
libswiftAVFoundation.dylib libswiftCoreImage.dylib libswiftCoreMedia.dylib \
libswiftCoreLocation.dylib libswiftCoreMIDI.dylib libswiftCoreAudio.dylib \
libswiftCompression.dylib libswiftGLKit.dylib libswiftMapKit.dylib \
libswiftMediaPlayer.dylib libswiftPhotosUI.dylib libswiftSceneKit.dylib \
libswiftSpriteKit.dylib libswiftStoreKit.dylib libswiftVideoToolbox.dylib \
libswiftWebKit.dylib libswiftWebKitConstants.dylib libswiftAccelerate.dylib \
libswiftAuthenticationServices.dylib libswiftCallKit.dylib libswiftCarPlay.dylib \
libswiftCloudKit.dylib libswiftFileProvider.dylib libswiftHealthKit.dylib \
libswiftHomeKit.dylib libswiftIntents.dylib libswiftLocalAuthentication.dylib \
libswiftMetricKit.dylib libswiftModelIO.dylib libswiftNaturalLanguage.dylib \
libswiftOSLog.dylib libswiftPassKit.dylib libswiftARKit.dylib \
libswiftAppleArchive.dylib libswiftDataDetection.dylib \
libswiftDeclaredAgeRange.dylib libswiftGroupActivities.dylib \
libswiftSpatial.dylib"

missing=0
# Xcode 26 splits runtime libs across dirs; search the whole developer
# dir for each library by name (iphoneos paths only).
CANDIDATES="$(find -L "$(xcode-select -p)" -name 'libswift*.dylib' \( -path '*iphoneos*' -o -path '*iPhoneOS*' \) 2>/dev/null)"
echo "== all libswiftCore.dylib locations in Xcode app"
find -L /Applications/Xcode_26.2.app -name 'libswiftCore.dylib' 2>/dev/null | head -20 || true
echo "== SDK swift dir listing"
ls "$(xcrun --sdk iphoneos --show-sdk-path)/usr/lib/swift" 2>/dev/null | head -40 || true
echo "== toolchain usr/lib listing"
ls "$TOOLCHAIN/usr/lib" 2>/dev/null | head -40 || true
echo "candidate runtime libs found: $(echo "$CANDIDATES" | grep -c . || true)"
echo "$CANDIDATES" | sed 's|/[^/]*$||' | sort -u
for lib in $LIBS; do
  # Prefer the newest swift-<version> dir; || true keeps pipefail+set -e
  # from killing the script on a library that is simply absent.
  src="$(echo "$CANDIDATES" | grep "/$lib\$" | sort -r | head -1 || true)"
  if [ -z "$src" ]; then
    # Fallback: search the whole developer dir without the iphoneos
    # path filter (some libs live outside iphoneos-named dirs).
    src="$(find -L /Applications/Xcode_26.2.app -name "$lib" 2>/dev/null | sort -r | head -1 || true)"
  fi
  if [ -n "$src" ]; then
    cp "$src" "$OUT/swift-runtime/$lib"
  else
    echo "MISSING $lib"; missing=$((missing+1))
  fi
done
echo "== swift-6.2 runtime dir listing"
ls "$(xcode-select -p)/Toolchains/XcodeDefault.xctoolchain/usr/lib/swift-6.2/iphoneos" 2>/dev/null | head -60 || true
echo "== libswiftCore type-by-name exports"
nm -gU "$OUT/swift-runtime/libswiftCore.dylib" 2>/dev/null | grep -i "getTypeByMangledName" | head -10 || true
echo "collected: $(ls "$OUT/swift-runtime" | wc -l) libs, missing: $missing"
for core in libswiftCore.dylib libswift_Concurrency.dylib; do
  [ -f "$OUT/swift-runtime/$core" ] || { echo "FAIL: core runtime lib $core not collected"; exit 1; }
done
ls -lh "$OUT/swift-runtime" | head -40
# Record provenance
{
  echo "swift_version: $(swift --version | head -1)"
  echo "xcode: $(xcodebuild -version | tr '\n' ' ')"
  echo "source: Xcode toolchain iphoneos runtime dir (Swift project builds of swiftlang/swift, Apache-2.0)"
  echo "collected_utc: $(date -u +%FT%TZ)"
} > "$OUT/swift-runtime/PROVENANCE.txt"
cat "$OUT/swift-runtime/PROVENANCE.txt"
