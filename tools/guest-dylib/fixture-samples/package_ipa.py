#!/usr/bin/env python3
"""Package a P4 sample executable as an .ipa.

Usage: package_ipa.py <exe> <out.ipa> <exe-name> <bundle-id> <sample>
PhotoGrid also bundles generated PNG assets.
"""
import struct
import sys
import zipfile
import zlib

INFO = """<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
\t<key>CFBundleExecutable</key>
\t<string>{exe}</string>
\t<key>CFBundleIdentifier</key>
\t<string>{bundle}</string>
\t<key>CFBundleName</key>
\t<string>{exe}</string>
\t<key>CFBundleShortVersionString</key>
\t<string>1.0</string>
\t<key>CFBundleVersion</key>
\t<string>1</string>
\t<key>MinimumOSVersion</key>
\t<string>15.0</string>
</dict>
</plist>
"""

COLORS = [
    (255, 0, 0),
    (0, 200, 0),
    (0, 0, 255),
    (255, 220, 0),
    (255, 0, 255),
    (0, 220, 220),
]


def png_solid(width, height, rgb):
    def chunk(tag, data):
        c = struct.pack(">I", len(data)) + tag + data
        return c + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    raw = b""
    row = bytes(rgb) * width
    for _ in range(height):
        raw += b"\x00" + row
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(raw))
        + chunk(b"IEND", b"")
    )


def main() -> None:
    exe_path, out_path, exe_name, bundle, sample = sys.argv[1:6]
    exe = open(exe_path, "rb").read()
    with zipfile.ZipFile(out_path, "w", zipfile.ZIP_DEFLATED) as z:
        zi = zipfile.ZipInfo(f"Payload/{exe_name}.app/{exe_name}")
        zi.external_attr = 0o755 << 16
        z.writestr(zi, exe)
        z.writestr(
            f"Payload/{exe_name}.app/Info.plist",
            INFO.format(exe=exe_name, bundle=bundle),
        )
        z.writestr(f"Payload/{exe_name}.app/PkgInfo", b"APPL????")
        if sample == "photogrid":
            for i, rgb in enumerate(COLORS):
                z.writestr(
                    f"Payload/{exe_name}.app/photo{i}.png", png_solid(110, 110, rgb)
                )


if __name__ == "__main__":
    main()
