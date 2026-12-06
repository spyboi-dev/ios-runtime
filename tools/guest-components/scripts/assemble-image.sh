#!/bin/bash
# Assemble guest-image/ layout + manifest.json from built components.
set -euo pipefail
OUT="${OUT:-$PWD/out}"
IMG="$OUT/guest-image"
rm -rf "$IMG"
mkdir -p "$IMG/usr/lib/swift" "$IMG/usr/lib" "$IMG/usr/share/icu" \
  "$IMG/System/Library/Frameworks/SwiftUI.framework"

cp "$OUT/swift-runtime"/*.dylib "$IMG/usr/lib/swift/" 2>/dev/null || true
# Runtime dylibs may be fat (arm64 + arm64e); the guest runtime is
# arm64-only, so thin them to the arm64 slice.
for f in "$IMG/usr/lib/swift"/*.dylib; do
  if lipo -info "$f" 2>/dev/null | grep -q "fat file"; then
    lipo -thin arm64 "$f" -output "$f.thin" && mv "$f.thin" "$f"
  fi
done
cp "$OUT/swift-runtime/PROVENANCE.txt" "$IMG/usr/lib/swift/" 2>/dev/null || true
cp "$OUT/foundation/libswiftFoundation.dylib" "$IMG/usr/lib/swift/"
for lib in libz.1.dylib libsqlite3.dylib libiconv.2.dylib libxml2.2.dylib \
           libicucore.A.dylib libicuuc.76.dylib libicui18n.76.dylib libicudata.76.dylib; do
  [ -f "$OUT/c-libs/$lib" ] && cp "$OUT/c-libs/$lib" "$IMG/usr/lib/"
done
[ -f "$OUT/c-libs/icu-data/icudt76l.dat" ] && cp "$OUT/c-libs/icu-data/icudt76l.dat" "$IMG/usr/share/icu/"
if [ -f "$OUT/openswiftui/OpenSwiftUI.dylib" ]; then
  cp "$OUT/openswiftui/OpenSwiftUI.dylib" "$IMG/System/Library/Frameworks/SwiftUI.framework/SwiftUI"
  install_name_tool -id /System/Library/Frameworks/SwiftUI.framework/SwiftUI \
    "$IMG/System/Library/Frameworks/SwiftUI.framework/SwiftUI" || true
fi

# Licenses
mkdir -p "$IMG/usr/share/licenses"
[ -f "$SRC/swift-foundation/LICENSE.txt" ] && cp "$SRC/swift-foundation/LICENSE.txt" "$IMG/usr/share/licenses/swift-foundation.txt" || true
for co in swift-foundation-icu swift-collections swift-syntax; do
  d="$PWD/foundation-shim/.build/checkouts/$co"
  [ -d "$d" ] || continue
  for f in "$d"/LICENSE*; do
    [ -f "$f" ] && cp "$f" "$IMG/usr/share/licenses/$co.txt" && break
  done
done
[ -d "$SRC/OpenSwiftUI" ] && cp "$SRC/OpenSwiftUI/LICENSE" "$IMG/usr/share/licenses/OpenSwiftUI.txt" 2>/dev/null || true

# Manifest with sha256
python3 - "$IMG" "$OUT/manifest.json" <<'PY'
import hashlib, json, os, sys
img, out = sys.argv[1], sys.argv[2]
entries = []
for root, _, files in os.walk(img):
    for f in sorted(files):
        p = os.path.join(root, f)
        rel = os.path.relpath(p, img)
        h = hashlib.sha256(open(p, 'rb').read()).hexdigest()
        entries.append({"path": "/" + rel, "bytes": os.path.getsize(p), "sha256": h})
manifest = {"target": "arm64-apple-ios (C libraries 16.5, Foundation 18.0)", "files": entries,
            "required_guest_deps_not_in_image": [
                "/usr/lib/libSystem.B.dylib (host Darwin bridge)",
                "/usr/lib/libobjc.A.dylib (guest ObjC runtime, P1)",
                "/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation (P1/P3)",
                "/System/Library/Frameworks/Foundation.framework/Foundation (ObjC classes, P1)",
                "/System/Library/Frameworks/UIKit.framework/UIKit (P1 guest UIKit)",
                "/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics (P1/P3)",
                "/System/Library/Frameworks/QuartzCore.framework/QuartzCore (P1/P3)"]}
json.dump(manifest, open(out, 'w'), indent=2)
print(f"manifest: {len(entries)} files")
for e in entries: print(e["bytes"], e["path"])
PY
cp "$OUT/manifest.json" "$IMG/manifest.json"
du -sh "$IMG"
