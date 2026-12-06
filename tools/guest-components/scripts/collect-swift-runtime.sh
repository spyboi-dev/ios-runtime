#!/bin/bash
# Collect Swift runtime libraries from the pinned Xcode toolchain.
# These are the Swift project's builds of the upstream swiftlang/swift source
# (Apache-2.0, redistributable as Swift runtime libraries). Provenance is
# recorded; a from-source stdlib build is follow-up work (see README).
set -euo pipefail
OUT="${OUT:-$PWD/out}"
mkdir -p "$OUT/swift-runtime"
TOOLCHAIN="$(xcode-select -p)/Toolchains/XcodeDefault.xctoolchain"
SWIFT_LIB="$TOOLCHAIN/usr/lib/swift/iphoneos"
echo "toolchain: $TOOLCHAIN"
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
for lib in $LIBS; do
  if [ -f "$SWIFT_LIB/$lib" ]; then
    cp "$SWIFT_LIB/$lib" "$OUT/swift-runtime/$lib"
  else
    echo "MISSING $lib"; missing=$((missing+1))
  fi
done
echo "collected: $(ls "$OUT/swift-runtime" | wc -l) libs, missing: $missing"
ls -lh "$OUT/swift-runtime" | head -40
# Record provenance
{
  echo "swift_version: $(swift --version | head -1)"
  echo "xcode: $(xcodebuild -version | tr '\n' ' ')"
  echo "source: Xcode toolchain iphoneos runtime dir (Swift project builds of swiftlang/swift, Apache-2.0)"
  echo "collected_utc: $(date -u +%FT%TZ)"
} > "$OUT/swift-runtime/PROVENANCE.txt"
cat "$OUT/swift-runtime/PROVENANCE.txt"
