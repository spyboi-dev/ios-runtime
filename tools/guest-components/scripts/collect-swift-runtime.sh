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
# Xcode 26's toolchain ships only back-deployment runtime dylibs
# (swift-5.0/5.5 dirs); its libswiftCore lacks current symbols such as
# swift_getTypeByMangledNameInContext2, and libswift_Builtin_float.dylib
# is absent entirely. The swift.org toolchain package for the same Swift
# release ships the full iphoneos runtime set, so collect from there
# first and fall back to Xcode's dirs.
SWIFT_PKG_VERSION="6.2.3"
SWIFT_PKG_URL="https://download.swift.org/swift-${SWIFT_PKG_VERSION}-release/xcode/swift-${SWIFT_PKG_VERSION}-RELEASE/swift-${SWIFT_PKG_VERSION}-RELEASE-osx.pkg"
PKG_DIR="$OUT/toolchain-pkg"
if [ ! -d "$PKG_DIR" ]; then
  echo "== downloading swift.org toolchain pkg $SWIFT_PKG_VERSION"
  curl -fsSL -o "$OUT/swift-toolchain.pkg" "$SWIFT_PKG_URL"
  ls -lh "$OUT/swift-toolchain.pkg"
  pkgutil --expand-full "$OUT/swift-toolchain.pkg" "$PKG_DIR"
fi
# One traversal per tree collects every libswift*.dylib; per-library
# matching happens against these lists.
PKG_CANDIDATES="$(find -L "$PKG_DIR" -name 'libswift*.dylib' 2>/dev/null)"
CANDIDATES="$(find -L "$(xcode-select -p)" -name 'libswift*.dylib' 2>/dev/null)"
echo "== pkg libswiftCore.dylib locations"
echo "$PKG_CANDIDATES" | grep '/libswiftCore\.dylib$' || true
echo "== Xcode libswiftCore.dylib locations"
echo "$CANDIDATES" | grep '/libswiftCore\.dylib$' || true
echo "pkg candidate runtime libs: $(echo "$PKG_CANDIDATES" | grep -c . || true)"
echo "$PKG_CANDIDATES" | sed 's|/[^/]*$||' | sort -u | head -20
for lib in $LIBS; do
  # || true keeps pipefail+set -e from killing the script on a
  # library that is simply absent.
  src="$(echo "$PKG_CANDIDATES" | grep "/$lib\$" | grep -i 'iphoneos' | sort -r | head -1 || true)"
  if [ -z "$src" ]; then
    src="$(echo "$PKG_CANDIDATES" | grep "/$lib\$" | sort -r | head -1 || true)"
  fi
  if [ -z "$src" ]; then
    src="$(echo "$CANDIDATES" | grep "/$lib\$" | grep -i 'iphoneos' | sort -r | head -1 || true)"
  fi
  if [ -z "$src" ]; then
    src="$(echo "$CANDIDATES" | grep "/$lib\$" | sort -r | head -1 || true)"
  fi
  if [ -n "$src" ]; then
    cp "$src" "$OUT/swift-runtime/$lib"
  else
    echo "MISSING $lib"; missing=$((missing+1))
  fi
done
echo "== libswiftCore type-by-name exports"
nm -gU "$OUT/swift-runtime/libswiftCore.dylib" 2>/dev/null | grep -i "getTypeByMangledName" | head -10 || true
echo "collected: $(ls "$OUT/swift-runtime" | wc -l) libs, missing: $missing"
for core in libswiftCore.dylib libswift_Concurrency.dylib libswift_Builtin_float.dylib; do
  [ -f "$OUT/swift-runtime/$core" ] || { echo "FAIL: core runtime lib $core not collected"; exit 1; }
done
nm -gU "$OUT/swift-runtime/libswiftCore.dylib" > "$OUT/core-symbols.txt"
grep -q '_swift_getTypeByMangledNameInContext2' "$OUT/core-symbols.txt" \
  || { echo "FAIL: collected libswiftCore lacks swift_getTypeByMangledNameInContext2 (wrong runtime vintage)"; exit 1; }
ls -lh "$OUT/swift-runtime" | head -40
# Record provenance
{
  echo "swift_version: $(swift --version | head -1)"
  echo "xcode: $(xcodebuild -version | tr '\n' ' ')"
  echo "source: swift.org toolchain pkg $SWIFT_PKG_VERSION iphoneos runtime libs, Xcode back-deployment dirs as fallback (Swift project builds of swiftlang/swift, Apache-2.0)"
  echo "pkg_url: $SWIFT_PKG_URL"
  echo "collected_utc: $(date -u +%FT%TZ)"
} > "$OUT/swift-runtime/PROVENANCE.txt"
cat "$OUT/swift-runtime/PROVENANCE.txt"
