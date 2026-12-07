#!/usr/bin/env python3
"""Mach-O bind proof for the Combine fixture + guest Combine dylib.

Usage: verify_bind_combine.py <guest-image-dir> <binary> [<binary>...]

Same attribution rules as verify_bind_swiftui.py, except the
fixture's Combine-module symbols ($s7Combine) must resolve 100%
inside the image (Combine.framework is in the image now, so it is
not an external attribution target).
"""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from verify_bind import parse_macho  # noqa: E402

EXTERNAL_DYLIBS = (
    '/usr/lib/libSystem.B.dylib',
    '/usr/lib/libobjc.A.dylib',
    '/usr/lib/libc++.1.dylib',
    '/usr/lib/libc++abi.dylib',
    '/usr/lib/libBlocksRuntime.dylib',
    '/usr/lib/system/libdispatch.dylib',
    '/System/Library/Frameworks/Foundation.framework/Foundation',
    '/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation',
    '/System/Library/Frameworks/UIKit.framework/UIKit',
    '/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics',
    '/System/Library/Frameworks/QuartzCore.framework/QuartzCore',
    '/System/Library/Frameworks/CoreText.framework/CoreText',
    '/System/Library/Frameworks/CoreServices.framework/CoreServices',
    '/System/Library/Frameworks/ImageIO.framework/ImageIO',
    '/System/Library/Frameworks/Metal.framework/Metal',
    '/System/Library/Frameworks/Security.framework/Security',
    '/System/Library/Frameworks/SystemConfiguration.framework/SystemConfiguration',
    '/System/Library/Frameworks/UniformTypeIdentifiers.framework/UniformTypeIdentifiers',
    '/System/Library/Frameworks/CoreData.framework/CoreData',
    '/System/Library/Frameworks/AVFoundation.framework/AVFoundation',
    '/System/Library/Frameworks/WebKit.framework/WebKit',
    '/System/Library/Frameworks/CoreLocation.framework/CoreLocation',
    '/System/Library/Frameworks/UserNotifications.framework/UserNotifications',
    '/System/Library/Frameworks/AppKit.framework/AppKit',
    '/System/Library/Frameworks/Accessibility.framework/Accessibility',
    '/System/Library/Frameworks/CoreTransferable.framework/CoreTransferable',
    '/System/Library/Frameworks/Network.framework/Network',
    '/usr/lib/swift/libswiftUniformTypeIdentifiers.dylib',
    '/usr/lib/swift/libswift_errno.dylib',
    '/usr/lib/swift/libswiftDemangle.dylib',
)

LOADER_PROVIDED = ('__swift_FORCE_LOAD_$_swiftFoundation',
                   '__swift_FORCE_LOAD_$_swiftContacts')

FLAT_PREFIXES = ('_OBJC_CLASS_$_NS', '_OBJC_CLASS_$_UI', '_OBJC_CLASS_$_CA',
                 '_OBJC_CLASS_$_MTL', '_OBJC_METACLASS_$_NS',
                 '_OBJC_METACLASS_$_UI', '_CF', '_CG', '_CA', '_CT', '_CM',
                 '_CV', '_MTL', '_NS', '_UI', '_dispatch_', '_objc_',
                 '_MG', '_AX', '_UT', '_Sec', '_SC', '__Z')


def check(binary, all_exports):
    guest = parse_macho(binary)
    print(f"== {binary}")
    print(f"linked dylibs ({len(guest['dylibs'])}):")
    for d in guest['dylibs']:
        print(f"  {d}")
    print(f"__mod_init_func entries: {guest['init_funcs']}")
    resolved = 0
    external = {}
    flat = []
    unresolved = []
    for sym, ordinal in guest['undefined']:
        if sym in all_exports or sym.lstrip('_') in all_exports:
            resolved += 1
            continue
        provider = guest['dylibs'][ordinal - 1] if 1 <= ordinal <= len(guest['dylibs']) else ''
        if sym in LOADER_PROVIDED:
            external.setdefault('loader-provided (guest_libsystem.rs)', []).append(sym)
        elif provider in EXTERNAL_DYLIBS:
            external.setdefault(provider, []).append(sym)
        elif ordinal == 0 and sym.startswith(FLAT_PREFIXES):
            flat.append(sym)
        else:
            unresolved.append((sym, provider))
    total = len(guest['undefined'])
    print(f"undefined: {total}, resolved in image: {resolved}, "
          f"external attributed: {sum(len(v) for v in external.values())}, "
          f"flat attributed: {len(flat)}, unexplained: {len(unresolved)}")
    for provider in sorted(external):
        syms = sorted(external[provider])
        print(f"  external via {provider}: {len(syms)}")
        for s in syms[:10]:
            print(f"    {s}")
        if len(syms) > 10:
            print(f"    ... and {len(syms) - 10} more")
    for s in sorted(flat)[:20]:
        print(f"  flat {s}")
    for s, p in sorted(unresolved)[:60]:
        print(f"  UNRESOLVED {s} (provider: {p or 'flat'})")
    combine = [s for s, _ in guest['undefined'] if 's7Combine' in s]
    combine_ok = [s for s in combine
                  if s in all_exports or s.lstrip('_') in all_exports]
    print(f"Combine-module symbols referenced: {len(combine)}, "
          f"resolved in image: {len(combine_ok)}")
    return len(unresolved) == 0 and len(combine_ok) == len(combine)


def main():
    image = sys.argv[1]
    binaries = sys.argv[2:]
    all_exports = set()
    for root, _, files in os.walk(image):
        for f in files:
            p = os.path.join(root, f)
            m = parse_macho(p)
            if m and m['install_name']:
                all_exports |= m['exports']
                print(f"image dylib: {m['install_name']} exports={len(m['exports'])} "
                      f"init_funcs={m['init_funcs']}")
    ok = True
    for binary in binaries:
        ok = check(binary, all_exports) and ok
    print("BIND PROOF PASS" if ok else "BIND PROOF FAIL")
    sys.exit(0 if ok else 1)


if __name__ == '__main__':
    main()
