#!/usr/bin/env python3
"""Package an XPC fixture executable as an .ipa.

Usage: package_ipa.py <exe> <out.ipa> <bundle-name> <bundle-id>
"""
import sys
import zipfile

INFO = """<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
\t<key>CFBundleExecutable</key>
\t<string>{name}</string>
\t<key>CFBundleIdentifier</key>
\t<string>{bundle_id}</string>
\t<key>CFBundleName</key>
\t<string>{name}</string>
\t<key>CFBundleShortVersionString</key>
\t<string>1.0</string>
\t<key>CFBundleVersion</key>
\t<string>1</string>
\t<key>MinimumOSVersion</key>
\t<string>15.0</string>
</dict>
</plist>
"""


def main() -> None:
    exe_path, out_path, name, bundle_id = sys.argv[1:5]
    exe = open(exe_path, "rb").read()
    with zipfile.ZipFile(out_path, "w", zipfile.ZIP_DEFLATED) as z:
        zi = zipfile.ZipInfo(f"Payload/{name}.app/{name}")
        zi.external_attr = 0o755 << 16
        z.writestr(zi, exe)
        z.writestr(
            f"Payload/{name}.app/Info.plist",
            INFO.format(name=name, bundle_id=bundle_id),
        )
        z.writestr(f"Payload/{name}.app/PkgInfo", b"APPL????")


if __name__ == "__main__":
    main()
