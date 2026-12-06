#!/usr/bin/env python3
"""Package the UIKit fixture executable as an .ipa."""
import sys
import zipfile

INFO = """<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
\t<key>CFBundleDevelopmentRegion</key>
\t<string>en</string>
\t<key>CFBundleDisplayName</key>
\t<string>UIKitFixture</string>
\t<key>CFBundleExecutable</key>
\t<string>UIKitFixture</string>
\t<key>CFBundleIdentifier</key>
\t<string>com.example.uikitfixture</string>
\t<key>CFBundleInfoDictionaryVersion</key>
\t<string>6.0</string>
\t<key>CFBundleName</key>
\t<string>UIKitFixture</string>
\t<key>CFBundlePackageType</key>
\t<string>APPL</string>
\t<key>CFBundleShortVersionString</key>
\t<string>1.0</string>
\t<key>CFBundleVersion</key>
\t<string>1</string>
\t<key>LSRequiresIPhoneOS</key>
\t<string>True</string>
\t<key>MinimumOSVersion</key>
\t<string>15.0</string>
\t<key>CFBundleURLTypes</key>
\t<array>
\t\t<dict>
\t\t\t<key>CFBundleURLSchemes</key>
\t\t\t<array>
\t\t\t\t<string>uikitfixture</string>
\t\t\t</array>
\t\t</dict>
\t</array>
</dict>
</plist>
"""


def main() -> None:
    exe_path, out_path = sys.argv[1], sys.argv[2]
    exe = open(exe_path, "rb").read()
    with zipfile.ZipFile(out_path, "w", zipfile.ZIP_DEFLATED) as z:
        zi = zipfile.ZipInfo("Payload/UIKitFixture.app/UIKitFixture")
        zi.external_attr = 0o755 << 16
        z.writestr(zi, exe)
        z.writestr("Payload/UIKitFixture.app/Info.plist", INFO)
        z.writestr("Payload/UIKitFixture.app/PkgInfo", b"APPL????")


if __name__ == "__main__":
    main()
