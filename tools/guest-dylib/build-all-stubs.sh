#!/bin/sh
# Build the full P3 guest system image: survey stub dylibs
# for every registry framework plus the real guest dylibs,
# assembled as a directory tree and packed as EROFS.
#
# Outputs:
#   $1/guest-image/            assembled tree (default $1: this dir)
#   $1/guest-system.erofs      packed image (deterministic)
#   $1/guest-image/manifest.json  stub manifest with counts
#
# Pipeline: dump the host-real surface (ipa-audit), extract
# real guest classes from the P1 dylibs, generate all stubs
# (gen-stub --all), compile+link each stub dylib against the
# .tbd set of its dependencies, assemble, pack twice and
# compare hashes for determinism.
#
# Requires NDK r27c, cargo, python3, mkfs.erofs.
set -e
DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$DIR/../.." && pwd)"
NDK="$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin"
SDK="$DIR/../stub-sdk/include"
OUT_ROOT="${1:-$DIR}"
IMAGE_DIR="$OUT_ROOT/guest-image"
EROFS_OUT="$OUT_ROOT/guest-system.erofs"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

export PATH="$HOME/.cargo/bin:$PATH"
export TMPDIR="${TMPDIR:-$HOME/workspace/tmp}"
mkdir -p "$TMPDIR"

echo "== host-real surface =="
cargo build -q -p ipa-audit --manifest-path "$ROOT/Cargo.toml"
"$ROOT/target/debug/ipa-audit" --dump-real "$WORK/host-real.tsv"

echo "== real guest classes =="
# Classes defined by real guest dylibs (P1 guest-system) are
# excluded from stubs so a stub never shadows real behavior.
: > "$WORK/real-classes.txt"
: > "$WORK/real-class-frameworks.tsv"
for fwbin in "$DIR"/guest-system/System/Library/Frameworks/*.framework/*; do
    [ -f "$fwbin" ] || continue
    case "$fwbin" in *.plist) continue;; esac
    fwname="$(basename "$(dirname "$fwbin")" .framework)"
    # Defined class symbols only (global __objc_data entries),
    # not undefined references or classrefs.
    "$NDK/llvm-objdump" --syms "$fwbin" 2>/dev/null \
        | sed -n 's/.*g[[:space:]][[:space:]]*O[[:space:]][[:space:]]*__DATA,__objc_data[[:space:]][[:space:]]*_OBJC_CLASS_\$_\([A-Za-z0-9_]*\).*/\1/p' \
        | sort -u > "$WORK/classes-$fwname.txt"
    cat "$WORK/classes-$fwname.txt" >> "$WORK/real-classes.txt"
    while IFS= read -r cls; do
        printf '%s\t%s\n' "$cls" "$fwname" >> "$WORK/real-class-frameworks.tsv"
    done < "$WORK/classes-$fwname.txt"
done
sort -u "$WORK/real-classes.txt" -o "$WORK/real-classes.txt"
echo "real guest classes excluded: $(wc -l < "$WORK/real-classes.txt")"

echo "== generate stubs =="
mkdir -p "$WORK/stub-src"
cargo run -q --manifest-path "$DIR/gen-stub/Cargo.toml" -- \
    --all "$WORK/stub-src" \
    --exclude-real "$WORK/host-real.tsv" \
    --exclude-classes "$WORK/real-classes.txt" \
    > "$WORK/gen-stub.log"
tail -1 "$WORK/gen-stub.log"

echo "== stub-libs (.tbd set) =="
mkdir -p "$WORK/stub-libs"
cp "$DIR/stub-libs/libobjc.tbd" "$WORK/stub-libs/libobjc.tbd"
# Guest-owned libSystem tbd: the stub set binds compiler
# memset calls against it, and the guest libSystem dylib
# built below provides the real implementation.
cp "$DIR/stub-libs/libSystem.tbd" "$WORK/stub-libs/libSystem.tbd"
# Real guest frameworks keep their hand-written tbds; the
# generated CoreFoundation tbd must not shadow the constant
# string reference, so the build-calculator one wins there.
mkdir -p "$WORK/stub-libs/GuestFoundation.framework"
cp "$DIR/stub-libs/GuestFoundation.tbd" "$WORK/stub-libs/GuestFoundation.framework/GuestFoundation.tbd"
python3 - "$WORK/stub-src" "$WORK/stub-libs" <<'PY'
import os, shutil, sys
src, dst = sys.argv[1], sys.argv[2]
for name in sorted(os.listdir(src)):
    if not name.endswith(".tbd"):
        continue
    fw = name[:-4]
    target = os.path.join(dst, f"{fw}.framework")
    os.makedirs(target, exist_ok=True)
    shutil.copy(os.path.join(src, name), os.path.join(target, name))
PY
mkdir -p "$WORK/stub-libs/CoreFoundation.framework"
cp "$DIR/../build-calculator/stub-libs/CoreFoundation.tbd" "$WORK/stub-libs/CoreFoundation.framework/CoreFoundation.tbd"

echo "== compile + link stub dylibs =="
mkdir -p "$WORK/dylibs" "$WORK/logs"
python3 - "$WORK/stub-src/manifest.json" "$WORK/real-class-frameworks.tsv" > "$WORK/jobs.tsv" <<'PY'
import json, sys
manifest = json.load(open(sys.argv[1]))
real_fw = {}
for line in open(sys.argv[2]):
    parts = line.rstrip("\n").split("\t")
    if len(parts) == 2:
        real_fw[parts[0]] = parts[1]
for fw in manifest["frameworks"]:
    deps = list(fw["deps"])
    for sup in fw["host_superclasses"]:
        if sup in real_fw and real_fw[sup] not in deps:
            deps.append(real_fw[sup])
    print(f"{fw['framework']}\t{','.join(deps)}")
PY

: > "$WORK/failures.txt"
: > "$WORK/linked.txt"
WORK="$WORK" NDK="$NDK" SDK="$SDK" python3 - <<'PY'
import concurrent.futures, os, subprocess

work, ndk, sdk = os.environ["WORK"], os.environ["NDK"], os.environ["SDK"]
jobs = []
for line in open(os.path.join(work, "jobs.tsv")):
    parts = line.rstrip("\n").split("\t")
    fw = parts[0]
    deps = [d for d in (parts[1].split(",") if len(parts) > 1 else []) if d]
    jobs.append((fw, deps))

def build(job):
    fw, deps = job
    src = os.path.join(work, "stub-src", f"{fw}Stub.m")
    obj = os.path.join(work, "dylibs", f"{fw}.o")
    out = os.path.join(work, "dylibs", fw)
    log_path = os.path.join(work, "logs", f"{fw}.log")
    with open(log_path, "w") as log:
        r = subprocess.run(
            [f"{ndk}/clang", "-target", "arm64-apple-ios", "-nostdlib",
             "-ffreestanding", "-fno-stack-protector", "-fno-objc-arc",
             "-I", sdk, "-c", src, "-o", obj],
            stdout=log, stderr=subprocess.STDOUT)
        if r.returncode != 0:
            return (fw, "COMPILE-FAIL")
        fwargs = []
        for dep in deps:
            fwargs += ["-framework", dep]
        with open(src) as fh:
            if "CFConstantString" in fh.read():
                fwargs += ["-framework", "CoreFoundation"]
        base = [f"{ndk}/ld64.lld", "-dylib", "-arch", "arm64",
                "-platform_version", "ios", "15.0", "18.0",
                "-install_name", f"/System/Library/Frameworks/{fw}.framework/{fw}",
                "-F", os.path.join(work, "stub-libs"),
                "-L", os.path.join(work, "stub-libs")]
        tail = [obj] + fwargs + ["-lobjc", "-lSystem", "-o", out]
        r = subprocess.run(base + tail, stdout=log, stderr=subprocess.STDOUT)
        if r.returncode == 0:
            return (fw, "OK")
        r = subprocess.run(base + ["-undefined", "dynamic_lookup"] + tail,
                           stdout=log, stderr=subprocess.STDOUT)
        if r.returncode == 0:
            return (fw, "DYNAMIC-LOOKUP")
        return (fw, "LINK-FAIL")

with concurrent.futures.ThreadPoolExecutor(max_workers=os.cpu_count() or 4) as pool:
    results = sorted(pool.map(build, jobs))
with open(os.path.join(work, "linked.txt"), "w") as fh:
    for fw, status in results:
        if status != "LINK-FAIL" and status != "COMPILE-FAIL":
            fh.write(f"{status} {fw}\n")
with open(os.path.join(work, "failures.txt"), "w") as fh:
    for fw, status in results:
        if status in ("LINK-FAIL", "COMPILE-FAIL"):
            fh.write(f"{status} {fw}\n")
PY
echo "linked: $(wc -l < "$WORK/linked.txt")  dynamic-lookup: $(grep -c DYNAMIC-LOOKUP "$WORK/linked.txt" || true)  failures: $(wc -l < "$WORK/failures.txt")"
if [ -s "$WORK/failures.txt" ]; then
    cat "$WORK/failures.txt"
    for fw in $(awk '{print $2}' "$WORK/failures.txt"); do
        echo "--- $fw log (tail) ---"
        tail -5 "$WORK/logs/$fw.log"
    done
    exit 1
fi

echo "== assemble guest image =="
rm -rf "$IMAGE_DIR"
mkdir -p "$IMAGE_DIR/System/Library/Frameworks" "$IMAGE_DIR/usr/lib"
for fwbin in "$WORK"/dylibs/*; do
    case "$fwbin" in *.o) continue;; esac
    fw="$(basename "$fwbin")"
    fwdir="$IMAGE_DIR/System/Library/Frameworks/$fw.framework"
    mkdir -p "$fwdir"
    cp "$fwbin" "$fwdir/$fw"
    cat > "$fwdir/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key>
	<string>$fw</string>
	<key>CFBundleIdentifier</key>
	<string>com.example.stub.$fw</string>
	<key>CFBundleName</key>
	<string>$fw</string>
	<key>CFBundlePackageType</key>
	<string>FMWK</string>
	<key>CFBundleShortVersionString</key>
	<string>1.0</string>
	<key>CFBundleVersion</key>
	<string>1</string>
	<key>MinimumOSVersion</key>
	<string>15.0</string>
</dict>
</plist>
PLIST
done
# Real guest dylibs ride beside the stubs.
for fwdir in "$DIR"/guest-system/System/Library/Frameworks/*.framework; do
    [ -d "$fwdir" ] || continue
    cp -R "$fwdir" "$IMAGE_DIR/System/Library/Frameworks/"
done
# Guest libSystem: real memory functions for the memset
# calls the stub dylibs emit when zeroing struct returns.
"$NDK/clang" -target arm64-apple-ios -nostdlib -ffreestanding \
    -fno-stack-protector -fno-builtin \
    -c "$DIR/src/GuestLibSystem.c" -o "$WORK/GuestLibSystem.o"
"$NDK/ld64.lld" -dylib -arch arm64 \
    -platform_version ios 15.0 18.0 \
    -install_name /usr/lib/libSystem.B.dylib \
    "$WORK/GuestLibSystem.o" -o "$IMAGE_DIR/usr/lib/libSystem.B.dylib"
cp "$WORK/stub-src/manifest.json" "$IMAGE_DIR/manifest.json"
cp "$WORK/host-real.tsv" "$IMAGE_DIR/host-real.tsv"
{
    echo "# stub link results (OK = strict link, DYNAMIC-LOOKUP = fallback)"
    cat "$WORK/linked.txt"
    echo "# failures"
    cat "$WORK/failures.txt"
    echo "# real guest classes excluded from stubs"
    cat "$WORK/real-classes.txt"
} > "$IMAGE_DIR/build-report.txt"
find "$IMAGE_DIR" -type f | wc -l | xargs echo "image files:"

echo "== prebind (fast-launch fixups) =="
"$DIR/build-prebound.sh" "$IMAGE_DIR"

echo "== pack EROFS (twice, determinism check) =="
pack() {
    mkfs.erofs -b4096 -x-1 -T 0 --all-root \
        -U 11111111-2222-3333-4444-555555555555 \
        -L guest-system "$1" "$IMAGE_DIR" > "$WORK/mkfs.log" 2>&1
}
pack "$EROFS_OUT"
pack "$WORK/second.erofs"
h1="$(sha256sum "$EROFS_OUT" | cut -d' ' -f1)"
h2="$(sha256sum "$WORK/second.erofs" | cut -d' ' -f1)"
echo "erofs sha256: $h1"
if [ "$h1" != "$h2" ]; then
    echo "EROFS PACKING IS NOT DETERMINISTIC: $h1 != $h2"
    exit 1
fi
ls -lh "$EROFS_OUT"
du -sh "$IMAGE_DIR"
echo "built guest image at $IMAGE_DIR"
echo "packed $EROFS_OUT"
