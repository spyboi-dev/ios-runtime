#!/bin/bash
# OpenSwiftUI assessment + build attempt for arm64-apple-ios.
# Pin: 0.26.0 (MIT). Writes a report even on failure; exit code reflects build.
set -uo pipefail
OUT="${OUT:-$PWD/out}"
SRC="${SRC:-$PWD/src}"
mkdir -p "$OUT/openswiftui" "$SRC"
REPORT="$OUT/openswiftui/openswiftui-report.txt"
{
  echo "OpenSwiftUI assessment $(date -u +%FT%TZ)"
  echo "pin: 0.18.0 (tools 6.1; 0.26.0 requires swift-tools 6.3, see report), repo: https://github.com/OpenSwiftUIProject/OpenSwiftUI"
} > "$REPORT"

cd "$SRC"
if [ ! -d OpenSwiftUI ]; then
  git clone --depth 1 --branch 0.18.0 https://github.com/OpenSwiftUIProject/OpenSwiftUI.git >>"$REPORT" 2>&1
fi
cd OpenSwiftUI
{
  echo "HEAD: $(git rev-parse HEAD)"
  echo "--- Package.swift platforms/products"
  grep -nE "platforms:|\.iOS|\.macOS|products:|\.library|dependencies:" Package.swift | head -30
  echo "--- targets"
  ls Sources/ 2>/dev/null
  echo "--- swift version requirement"
  head -5 Package.swift
} >>"$REPORT" 2>&1

swift package resolve >>"$REPORT" 2>&1
echo "resolve exit: $?" >>"$REPORT"

set +e
xcodebuild build \
  -scheme OpenSwiftUI \
  -destination 'generic/platform=iOS' \
  -configuration Release \
  -derivedDataPath "$OUT/openswiftui-derived" \
  BUILD_LIBRARY_FOR_DISTRIBUTION=YES 2>&1 | tail -80 | tee -a "$REPORT"
status=${PIPESTATUS[0]}
set -e
echo "xcodebuild OpenSwiftUI exit: $status" | tee -a "$REPORT"
if [ "$status" -eq 0 ]; then
  find "$OUT/openswiftui-derived" -name "*.dylib" -o -name "OpenSwiftUI" -type f | grep -v dSYM | head -10 | tee -a "$REPORT"
  BIN="$(find "$OUT/openswiftui-derived" -name "OpenSwiftUI" -type f | grep -v dSYM | head -1)"
  if [ -n "$BIN" ]; then
    cp "$BIN" "$OUT/openswiftui/OpenSwiftUI.dylib"
    ls -lh "$OUT/openswiftui/OpenSwiftUI.dylib" | tee -a "$REPORT"
    otool -L "$OUT/openswiftui/OpenSwiftUI.dylib" | tee -a "$REPORT"
  fi
fi
cat "$REPORT"
exit "$status"
