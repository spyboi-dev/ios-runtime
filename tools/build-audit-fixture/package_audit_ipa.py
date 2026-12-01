"""Package the audit fixture binaries as tests/fixtures/audit-app.ipa."""
import os
import plistlib
import sys
import zipfile

app_binary, testkit_binary, out = sys.argv[1], sys.argv[2], sys.argv[3]
app_plist = {
    "CFBundleExecutable": "AuditApp",
    "CFBundleIdentifier": "com.spyboy.auditapp",
    "CFBundleName": "AuditApp",
    "CFBundleShortVersionString": "1.0",
    "CFBundleVersion": "1",
    "MinimumOSVersion": "15.0",
}
fw_plist = {
    "CFBundleExecutable": "TestKit",
    "CFBundleIdentifier": "com.spyboy.testkit",
    "CFBundleName": "TestKit",
    "CFBundleShortVersionString": "1.0",
    "CFBundleVersion": "1",
}
os.makedirs(os.path.dirname(out), exist_ok=True)
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    z.write(app_binary, "Payload/AuditApp.app/AuditApp")
    z.writestr("Payload/AuditApp.app/Info.plist", plistlib.dumps(app_plist))
    z.write(testkit_binary, "Payload/AuditApp.app/Frameworks/TestKit.framework/TestKit")
    z.writestr(
        "Payload/AuditApp.app/Frameworks/TestKit.framework/Info.plist",
        plistlib.dumps(fw_plist),
    )
