#!/usr/bin/env python3
"""Package the sockets fixture executable as an .ipa."""
import sys
import zipfile

INFO = """<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
\t<key>CFBundleExecutable</key>
\t<string>SocketsApp</string>
\t<key>CFBundleIdentifier</key>
\t<string>com.example.socketsapp</string>
\t<key>CFBundleName</key>
\t<string>SocketsApp</string>
\t<key>CFBundleShortVersionString</key>
\t<string>1.0</string>
\t<key>CFBundleVersion</key>
\t<string>1</string>
\t<key>MinimumOSVersion</key>
\t<string>15.0</string>
</dict>
</plist>
"""

exe_path, ipa_path = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(ipa_path, "w", zipfile.ZIP_DEFLATED) as z:
    z.writestr("Payload/SocketsApp.app/Info.plist", INFO)
    z.write(exe_path, "Payload/SocketsApp.app/SocketsApp")
