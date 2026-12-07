#!/usr/bin/env python3
"""Package the GuestStoryboard fixture executable as an .ipa.

The app declares UIMainStoryboardFile = Main and carries
Main.storyboardc (built by gen-nib.py: Info.plist plus
List.nib and Detail.nib) at the bundle root. UIKit itself
is not embedded: it lives in the guest system image and
the app's imports bind into it through the loader's
system-image path.
"""
import sys
import zipfile
from pathlib import Path

INFO = """<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
\t<key>CFBundleExecutable</key>
\t<string>GuestStoryboardApp</string>
\t<key>CFBundleIdentifier</key>
\t<string>com.example.gueststoryboardapp</string>
\t<key>CFBundleName</key>
\t<string>GuestStoryboardApp</string>
\t<key>CFBundleShortVersionString</key>
\t<string>1.0</string>
\t<key>CFBundleVersion</key>
\t<string>1</string>
\t<key>MinimumOSVersion</key>
\t<string>15.0</string>
\t<key>UIMainStoryboardFile</key>
\t<string>Main</string>
</dict>
</plist>
"""


def main() -> None:
    exe_path, storyboardc, out_path = sys.argv[1], Path(sys.argv[2]), sys.argv[3]
    exe = open(exe_path, "rb").read()
    with zipfile.ZipFile(out_path, "w", zipfile.ZIP_DEFLATED) as z:
        zi = zipfile.ZipInfo("Payload/GuestStoryboardApp.app/GuestStoryboardApp")
        zi.external_attr = 0o755 << 16
        z.writestr(zi, exe)
        z.writestr("Payload/GuestStoryboardApp.app/Info.plist", INFO)
        z.writestr("Payload/GuestStoryboardApp.app/PkgInfo", b"APPL????")
        for name in ("Info.plist", "List.nib", "Detail.nib"):
            z.writestr(
                f"Payload/GuestStoryboardApp.app/Main.storyboardc/{name}",
                (storyboardc / name).read_bytes(),
            )


if __name__ == "__main__":
    main()
