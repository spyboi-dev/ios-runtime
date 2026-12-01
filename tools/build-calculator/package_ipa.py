#!/usr/bin/env python3
"""Package the calculator executable as an .ipa."""
import sys
import zipfile

INFO = """<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleDisplayName</key>
	<string>iPhoneCalculator</string>
	<key>CFBundleExecutable</key>
	<string>iPhoneCalculator</string>
	<key>CFBundleIdentifier</key>
	<string>com.example.iphonecalculator</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>iPhoneCalculator</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>1.0</string>
	<key>CFBundleVersion</key>
	<string>1</string>
	<key>LSRequiresIPhoneOS</key>
	<string>True</string>
	<key>MinimumOSVersion</key>
	<string>15.0</string>
</dict>
</plist>
"""


def main() -> None:
    exe_path, out_path = sys.argv[1], sys.argv[2]
    exe = open(exe_path, "rb").read()
    with zipfile.ZipFile(out_path, "w", zipfile.ZIP_DEFLATED) as z:
        zi = zipfile.ZipInfo("Payload/iPhoneCalculator.app/iPhoneCalculator")
        zi.external_attr = 0o755 << 16
        z.writestr(zi, exe)
        z.writestr("Payload/iPhoneCalculator.app/Info.plist", INFO)
        z.writestr("Payload/iPhoneCalculator.app/PkgInfo", b"APPL????")


if __name__ == "__main__":
    main()
