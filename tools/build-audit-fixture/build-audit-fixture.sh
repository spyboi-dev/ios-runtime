#!/bin/sh
# Build tests/fixtures/audit-app.ipa: a small ObjC app plus an
# embedded TestKit framework, for the ipa-loader audit tests.
# The app imports UILabel/TestKitGreeter classes, references
# selectors, defines AuditThing, and imports _testkit_answer
# from TestKit. Requires NDK r27c at ~/workspace/android-toolchain.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
SDK="$DIR/../stub-sdk/include"
CALC="$DIR/../build-calculator"
OUT="$DIR/../../tests/fixtures/audit-app.ipa"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/stub-libs/UIKit.framework" \
  "$WORK/stub-libs/Foundation.framework" \
  "$WORK/stub-libs/CoreFoundation.framework" \
  "$WORK/stub-libs/TestKit.framework"
cp "$CALC/stub-libs/UIKit.tbd" "$WORK/stub-libs/UIKit.framework/UIKit.tbd"
cat > "$WORK/stub-libs/Foundation.framework/Foundation.tbd" <<'TBD'
--- !tapi-tbd
tbd-version: 4
targets: [ arm64-ios ]
install-name: '/System/Library/Frameworks/Foundation.framework/Foundation'
exports:
  - targets: [ arm64-ios ]
    symbols: [ _NSStringFromClass, _OBJC_CLASS_$_NSObject, _OBJC_CLASS_$_NSString, _OBJC_CLASS_$_NSMutableString, _OBJC_CLASS_$_NSNumber, _OBJC_METACLASS_$_NSObject, _OBJC_METACLASS_$_NSString ]
...
TBD
cp "$CALC/stub-libs/CoreFoundation.tbd" "$WORK/stub-libs/CoreFoundation.framework/CoreFoundation.tbd"
cp "$CALC/stub-libs/libobjc.tbd" "$WORK/stub-libs/libobjc.tbd"
cp "$CALC/stub-libs/libSystem.tbd" "$WORK/stub-libs/libSystem.tbd"
cat > "$WORK/stub-libs/TestKit.framework/TestKit.tbd" <<'TBD'
--- !tapi-tbd
tbd-version: 4
targets: [ arm64-ios ]
install-name: '@rpath/TestKit.framework/TestKit'
exports:
  - targets: [ arm64-ios ]
    symbols: [ _testkit_answer ]
    objc-classes: [ TestKitGreeter ]
...
TBD

"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -I "$SDK" -I "$DIR" -c "$DIR/TestKit.m" -o "$WORK/TestKit.o"
"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 -dylib \
  -install_name '@rpath/TestKit.framework/TestKit' \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/TestKit.o" -framework Foundation -framework CoreFoundation -lobjc -lSystem \
  -o "$WORK/TestKit"

"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
  -I "$SDK" -I "$DIR" -c "$DIR/main.m" -o "$WORK/main.o"
"$NDK/ld64.lld" -arch arm64 -platform_version ios 15.0 18.0 \
  -F "$WORK/stub-libs" -L "$WORK/stub-libs" \
  "$WORK/main.o" -framework UIKit -framework Foundation \
  -framework CoreFoundation -framework TestKit \
  -lobjc -lSystem -o "$WORK/AuditApp"

python3 "$DIR/package_audit_ipa.py" "$WORK/AuditApp" "$WORK/TestKit" "$OUT"
echo "built $OUT"
