#!/usr/bin/env python3
"""Package the framework fixture binaries as an .ipa.

Usage: package_ipa.py <workdir> <out.ipa>
The workdir holds FrameworkApp, TestKit, and TestKit2
binaries built by build-framework-app.sh.
"""
import sys
import zipfile

APP_PLIST = """<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key>
	<string>FrameworkApp</string>
	<key>CFBundleIdentifier</key>
	<string>com.spyboy.frameworkapp</string>
	<key>CFBundleName</key>
	<string>FrameworkApp</string>
	<key>CFBundleShortVersionString</key>
	<string>1.0</string>
	<key>CFBundleVersion</key>
	<string>1</string>
	<key>MinimumOSVersion</key>
	<string>15.0</string>
</dict>
</plist>
"""


def framework_plist(name: str, bundle_id: str) -> str:
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key>
	<string>{name}</string>
	<key>CFBundleIdentifier</key>
	<string>{bundle_id}</string>
	<key>CFBundleName</key>
	<string>{name}</string>
	<key>CFBundleShortVersionString</key>
	<string>1.0</string>
	<key>CFBundleVersion</key>
	<string>1</string>
	<key>MinimumOSVersion</key>
	<string>15.0</string>
</dict>
</plist>
"""


def main() -> None:
    workdir, out = sys.argv[1], sys.argv[2]
    app = "Payload/FrameworkApp.app"
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
        z.write(f"{workdir}/FrameworkApp", f"{app}/FrameworkApp")
        z.writestr(f"{app}/Info.plist", APP_PLIST)
        z.writestr(f"{app}/PkgInfo", "APPL????")
        z.write(
            f"{workdir}/TestKit",
            f"{app}/Frameworks/TestKit.framework/TestKit",
        )
        z.writestr(
            f"{app}/Frameworks/TestKit.framework/Info.plist",
            framework_plist("TestKit", "com.spyboy.testkit"),
        )
        z.write(
            f"{workdir}/TestKit2",
            f"{app}/Frameworks/TestKit2.framework/TestKit2",
        )
        z.writestr(
            f"{app}/Frameworks/TestKit2.framework/Info.plist",
            framework_plist("TestKit2", "com.spyboy.testkit2"),
        )


if __name__ == "__main__":
    main()
