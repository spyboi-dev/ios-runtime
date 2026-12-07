#!/usr/bin/env python3
"""Package the GuestNib fixture executable as an .ipa.

The IPA carries NibView.nib (built by gen-nib.py) at the
app bundle root, where initWithNibName:bundle: finds it.
UIKit itself is not embedded: it lives in the guest system
image and the app's imports bind into it through the
loader's system-image path.
"""
import sys
import zipfile

INFO = """<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
\t<key>CFBundleExecutable</key>
\t<string>GuestNibApp</string>
\t<key>CFBundleIdentifier</key>
\t<string>com.example.guestnibapp</string>
\t<key>CFBundleName</key>
\t<string>GuestNibApp</string>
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
    exe_path, nib_path, out_path = sys.argv[1], sys.argv[2], sys.argv[3]
    exe = open(exe_path, "rb").read()
    nib = open(nib_path, "rb").read()
    with zipfile.ZipFile(out_path, "w", zipfile.ZIP_DEFLATED) as z:
        zi = zipfile.ZipInfo("Payload/GuestNibApp.app/GuestNibApp")
        zi.external_attr = 0o755 << 16
        z.writestr(zi, exe)
        z.writestr("Payload/GuestNibApp.app/Info.plist", INFO)
        z.writestr("Payload/GuestNibApp.app/PkgInfo", b"APPL????")
        z.writestr("Payload/GuestNibApp.app/NibView.nib", nib)


if __name__ == "__main__":
    main()
