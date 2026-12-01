#!/usr/bin/env python3
"""Assemble tests/fixtures/test-app.ipa from the built binaries.

Layout (real .ipa layout):
  Payload/TestApp.app/TestApp            real clang Mach-O, _main returns 42
  Payload/TestApp.app/Info.plist        app Info.plist
  Payload/TestApp.app/Frameworks/TestKit.framework/TestKit
                                         real clang dylib, _testkit_answer returns 42
  Payload/TestApp.app/Frameworks/TestKit.framework/Info.plist
  Payload/TestApp.app/Assets/test.txt    placeholder asset, not a compiled .car

The executable is stored (method 0) and the rest deflated, so
the loader exercises both zip methods.
"""
import os
import sys
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))


def main() -> int:
    exe = os.path.join(ROOT, "tests", "fixtures", "real-arm64-macho")
    dylib = os.path.join(HERE, "TestKit")
    for path in (exe, dylib):
        if not os.path.exists(path):
            print(f"missing input, run build-test-ipa.sh first: {path}", file=sys.stderr)
            return 1
    out = os.path.join(ROOT, "tests", "fixtures", "test-app.ipa")
    with zipfile.ZipFile(out, "w") as z:
        z.write(exe, "Payload/TestApp.app/TestApp",
                compress_type=zipfile.ZIP_STORED)
        z.write(os.path.join(HERE, "Info.plist"),
                "Payload/TestApp.app/Info.plist",
                compress_type=zipfile.ZIP_DEFLATED)
        z.write(dylib,
                "Payload/TestApp.app/Frameworks/TestKit.framework/TestKit",
                compress_type=zipfile.ZIP_DEFLATED)
        z.write(os.path.join(HERE, "TestKit-Info.plist"),
                "Payload/TestApp.app/Frameworks/TestKit.framework/Info.plist",
                compress_type=zipfile.ZIP_DEFLATED)
        z.writestr("Payload/TestApp.app/Assets/test.txt", "test asset\n",
                   compress_type=zipfile.ZIP_DEFLATED)
    print(f"built {out} ({os.path.getsize(out)} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
