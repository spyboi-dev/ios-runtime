#!/bin/bash
# Build C guest libraries for arm64-apple-ios on a macOS runner.
# Outputs into $OUT/c-libs with guest install names.
set -euo pipefail
OUT="${OUT:-$PWD/out}"
SRC="${SRC:-$PWD/src}"
TARGET="arm64-apple-ios16.5"
SDK="$(xcrun --sdk iphoneos --show-sdk-path)"
CC="$(xcrun --sdk iphoneos --find clang)"
CXX="$(xcrun --sdk iphoneos --find clang++)"
export CC="$CC -target $TARGET -isysroot $SDK"
export CXX="$CXX -target $TARGET -isysroot $SDK"
export CXXFLAGS="-target $TARGET -isysroot $SDK -O2 -mios-version-min=16.5"
export CFLAGS="-target $TARGET -isysroot $SDK -O2 -mios-version-min=16.5"
export LDFLAGS="-target $TARGET -isysroot $SDK -mios-version-min=16.5"
mkdir -p "$OUT/c-libs" "$SRC"
cd "$SRC"

echo "== zlib 1.3.1"
curl -fsSL https://github.com/madler/zlib/releases/download/v1.3.1/zlib-1.3.1.tar.gz -o zlib.tgz
tar xzf zlib.tgz
(cd zlib-1.3.1 && ./configure --prefix="$OUT/c-libs-prefix" && make -j"$(sysctl -n hw.ncpu)" && make install)
cp "$OUT/c-libs-prefix/lib/libz.1.3.1.dylib" "$OUT/c-libs/libz.1.dylib"
install_name_tool -id /usr/lib/libz.1.dylib "$OUT/c-libs/libz.1.dylib"

echo "== sqlite 3.47.2"
curl -fsSL https://sqlite.org/2024/sqlite-amalgamation-3470200.zip -o sqlite.zip
unzip -qo sqlite.zip
$CC -dynamiclib -O2 -DSQLITE_THREADSAFE=1 -DSQLITE_ENABLE_FTS5 \
  -install_name /usr/lib/libsqlite3.dylib \
  -o "$OUT/c-libs/libsqlite3.dylib" sqlite-amalgamation-3470200/sqlite3.c

echo "== libiconv 1.17"
curl -fsSL https://ftp.gnu.org/gnu/libiconv/libiconv-1.17.tar.gz -o iconv.tgz
tar xzf iconv.tgz
(cd libiconv-1.17 && ./configure --host=arm-apple-darwin --prefix="$OUT/c-libs-prefix" \
  --disable-static --enable-shared && make -j"$(sysctl -n hw.ncpu)" && make install)
cp "$OUT/c-libs-prefix/lib/libiconv.2.dylib" "$OUT/c-libs/libiconv.2.dylib"
install_name_tool -id /usr/lib/libiconv.2.dylib "$OUT/c-libs/libiconv.2.dylib"

echo "== libxml2 2.13.5"
curl -fsSL https://download.gnome.org/sources/libxml2/2.13/libxml2-2.13.5.tar.xz -o xml2.tar.xz
tar xf xml2.tar.xz
(cd libxml2-2.13.5 && ./configure --host=arm-apple-darwin --prefix="$OUT/c-libs-prefix" \
  --without-python --without-lzma --disable-static --enable-shared \
  CPPFLAGS="-I$OUT/c-libs-prefix/include" LDFLAGS="$LDFLAGS -L$OUT/c-libs-prefix/lib" \
  && make -j"$(sysctl -n hw.ncpu)" && make install)
cp "$OUT/c-libs-prefix/lib/libxml2.2.dylib" "$OUT/c-libs/libxml2.2.dylib"
install_name_tool -id /usr/lib/libxml2.2.dylib "$OUT/c-libs/libxml2.2.dylib"

echo "== ICU 76.1 (host tools, then cross)"
curl -fsSL https://github.com/unicode-org/icu/releases/download/release-76-1/icu4c-76_1-src.tgz -o icu.tgz
tar xzf icu.tgz
mkdir -p icu-host icu-cross
(cd icu-host && env -u CFLAGS -u CXXFLAGS -u LDFLAGS CC=clang CXX=clang++ ../icu/source/configure --disable-tests --disable-samples >/dev/null && make -j"$(sysctl -n hw.ncpu)" >/dev/null)
(cd icu-cross && ../icu/source/configure --host=arm-apple-darwin \
  --with-cross-build="$SRC/icu-host" --prefix="$OUT/c-libs-prefix" \
  --disable-tests --disable-samples --disable-static --enable-shared \
  --with-data-packaging=archive >/dev/null && mkdir -p lib bin && \
  make -j"$(sysctl -n hw.ncpu)" -C stubdata >/dev/null && \
  make -j"$(sysctl -n hw.ncpu)" -C common >/dev/null && \
  make -j"$(sysctl -n hw.ncpu)" -C i18n >/dev/null && \
  mkdir -p data/out/tmp data/out/build && \
  make -j"$(sysctl -n hw.ncpu)" -C data >/dev/null && \
  make -C common install >/dev/null && make -C i18n install >/dev/null && \
  make -C data install >/dev/null && make -C stubdata install >/dev/null)
# Merge ICU libs into one libicucore.A.dylib-shaped product: keep the three libs
# and record them; guest CoreFoundation links libicucore.A.dylib, so also emit a
# combined re-export dylib.
for lib in libicuuc libicui18n libicudata; do
  cp "$OUT/c-libs-prefix/lib/$lib.76.dylib" "$OUT/c-libs/$lib.76.dylib" 2>/dev/null || \
  cp "$OUT/c-libs-prefix/lib/$lib.dylib" "$OUT/c-libs/$lib.76.dylib"
done
$CC -dynamiclib -install_name /usr/lib/libicucore.A.dylib \
  -Wl,-reexport_library,"$OUT/c-libs/libicuuc.76.dylib" \
  -Wl,-reexport_library,"$OUT/c-libs/libicui18n.76.dylib" \
  -Wl,-reexport_library,"$OUT/c-libs/libicudata.76.dylib" \
  -o "$OUT/c-libs/libicucore.A.dylib" /dev/null 2>/dev/null || \
  cp "$OUT/c-libs/libicuuc.76.dylib" "$OUT/c-libs/libicucore.A.dylib"
mkdir -p "$OUT/c-libs/icu-data"
cp "$OUT/c-libs-prefix/share/icu/76.1/icudt76l.dat" "$OUT/c-libs/icu-data/icudt76l.dat" 2>/dev/null || \
  find "$OUT/c-libs-prefix" -name 'icudt76l.dat' -exec cp {} "$OUT/c-libs/icu-data/icudt76l.dat" \;

echo "== C libs done"
ls -lh "$OUT/c-libs"
for f in "$OUT/c-libs"/*.dylib; do echo "-- $f"; otool -L "$f" | head -8; done
