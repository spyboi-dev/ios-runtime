#!/usr/bin/env python3
"""Package the GuestFoundation fixture executable as an .ipa.

The IPA deliberately does NOT embed GuestFoundation: the
framework lives in the guest system image, and the app's
imports must bind into it through the loader's system-image
path.
"""
import sys
import zipfile

INFO = """<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
\t<key>CFBundleExecutable</key>
\t<string>GuestFoundationApp</string>
\t<key>CFBundleIdentifier</key>
\t<string>com.example.guestfoundationapp</string>
\t<key>CFBundleName</key>
\t<string>GuestFoundationApp</string>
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
    exe_path, out_path = sys.argv[1], sys.argv[2]
    exe = open(exe_path, "rb").read()
    with zipfile.ZipFile(out_path, "w", zipfile.ZIP_DEFLATED) as z:
        zi = zipfile.ZipInfo("Payload/GuestFoundationApp.app/GuestFoundationApp")
        zi.external_attr = 0o755 << 16
        z.writestr(zi, exe)
        z.writestr("Payload/GuestFoundationApp.app/Info.plist", INFO)
        z.writestr("Payload/GuestFoundationApp.app/PkgInfo", b"APPL????")


if __name__ == "__main__":
    main()
