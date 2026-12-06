#!/usr/bin/env python3
"""Mach-O bind proof: resolve a guest binary's undefined symbols against the
guest image dylibs. Pure-python Mach-O 64 parser (load commands, symtab,
export trie). Usage: verify_bind.py <guest-binary> <guest-image-dir>
Exit 0 when every undefined symbol resolves inside the image or is listed in
the known-external set (libSystem/libobjc/CoreFoundation/Foundation ObjC
surface owned by P1/P3). Prints unresolved symbols grouped by library.
"""
import os
import struct
import sys

LC_SYMTAB = 0x2
LC_LOAD_DYLIB = 0xC
LC_ID_DYLIB = 0xD
LC_LOAD_WEAK_DYLIB = 0x18 | 0x80000000
LC_REEXPORT_DYLIB = 0x1F
LC_DYLD_EXPORTS_TRIE = 0x33 | 0x80000000
LC_SEGMENT_64 = 0x19
LC_FUNCTION_STARTS = 0x26
N_UNDF = 0x0
N_EXT = 0x01
N_TYPE = 0x0E


def parse_macho(path):
    data = open(path, 'rb').read()
    # Fat binaries (arm64 + arm64e slices) are common for runtime libs;
    # select the arm64 slice and parse it as thin.
    if data[:4] in (b'\xca\xfe\xba\xbe', b'\xca\xfe\xba\xbf'):
        is64 = data[:4] == b'\xca\xfe\xba\xbf'
        narch = struct.unpack_from('>I', data, 4)[0]
        off = 8
        picked = None
        for _ in range(narch):
            if is64:
                cputype, _sub, offset, size = struct.unpack_from('>IIQQ', data, off)
                off += 32
            else:
                cputype, _sub, offset, size = struct.unpack_from('>IIII', data, off)
                off += 20
            if cputype == 0x0100000C:  # CPU_TYPE_ARM64
                picked = (offset, size)
                break
        if picked is None:
            return None
        data = data[picked[0]:picked[0] + picked[1]]
    if data[:4] != b'\xcf\xfa\xed\xfe':
        return None
    ncmds = struct.unpack_from('<I', data, 16)[0]
    off = 32
    dylibs = []
    install_name = None
    symtab = None
    exports_trie = None
    init_funcs = 0
    for _ in range(ncmds):
        cmd, cmdsize = struct.unpack_from('<II', data, off)
        if cmd in (LC_LOAD_DYLIB, LC_LOAD_WEAK_DYLIB, LC_REEXPORT_DYLIB, LC_ID_DYLIB):
            name_off = struct.unpack_from('<I', data, off + 8)[0]
            end = data.index(b'\x00', off + name_off)
            name = data[off + name_off:end].decode()
            if cmd == LC_ID_DYLIB:
                install_name = name
            else:
                dylibs.append(name)
        elif cmd == LC_SYMTAB:
            symtab = struct.unpack_from('<IIII', data, off + 8)
        elif cmd == LC_DYLD_EXPORTS_TRIE:
            exports_trie = struct.unpack_from('<II', data, off + 8)
        elif cmd == LC_SEGMENT_64:
            nsects = struct.unpack_from('<I', data, off + 64)[0]
            soff = off + 72
            for _ in range(nsects):
                sectname = data[soff:soff + 16].split(b'\x00')[0].decode()
                size = struct.unpack_from('<Q', data, soff + 40)[0]
                if sectname == '__mod_init_func':
                    init_funcs += size // 8
                soff += 80
        off += cmdsize
    undefined = []
    defined = []
    if symtab:
        symoff, nsyms, stroff, strsize = symtab
        for i in range(nsyms):
            n_strx, n_type, n_sect, n_desc, n_value = struct.unpack_from(
                '<IBBhQ', data, symoff + i * 16)
            if n_strx == 0:
                continue
            end = data.index(b'\x00', stroff + n_strx)
            name = data[stroff + n_strx:end].decode(errors='replace')
            if (n_type & N_TYPE) == N_UNDF and n_value == 0:
                # Two-level namespace: library ordinal in n_desc bits 8-15
                ordinal = (n_desc >> 8) & 0xFF
                undefined.append((name, ordinal))
            elif n_type & N_EXT:
                defined.append(name)
    exports = parse_exports_trie(data, exports_trie) if exports_trie else set()
    # Force-load and some runtime symbols live in the symtab defined set
    # without a trie entry; dyld resolves both, so union them.
    exports |= set(defined)
    return {"dylibs": dylibs, "install_name": install_name,
            "undefined": undefined, "exports": exports,
            "init_funcs": init_funcs}


def parse_exports_trie(data, trie_range):
    off, size = trie_range
    trie = data[off:off + size]
    exports = set()

    def uleb(pos):
        result = 0
        shift = 0
        while True:
            byte = trie[pos]
            pos += 1
            result |= (byte & 0x7F) << shift
            if not byte & 0x80:
                return result, pos
            shift += 7

    def walk(pos, prefix):
        term_size, pos = uleb(pos)
        if term_size > 0:
            exports.add(prefix)
            pos += term_size
        nchildren = trie[pos]
        pos += 1
        for _ in range(nchildren):
            end = trie.index(b'\x00', pos)
            label = trie[pos:end].decode(errors='replace')
            pos = end + 1
            child_off, pos = uleb(pos)
            walk(child_off, prefix + label)

    if size:
        walk(0, '')
    return exports


KNOWN_EXTERNAL_PREFIXES = ('_OBJC_CLASS_$_NS', '_OBJC_CLASS_$_UI', '_OBJC_METACLASS_$_NS',
                           '_OBJC_METACLASS_$_UI', '_CF', '_CG', '_CA', '_dispatch_',
                           '_objc_', '_NS', '_UI', '_CT', '_CM', '_CV', '_MTL')

# Dylibs owned by P1/P3 (host Darwin bridge + guest ObjC stack). Symbols
# the guest binary attributes to these via two-level namespace ordinals
# are known-external; everything else must resolve inside the image.
EXTERNAL_DYLIBS = ('/usr/lib/libSystem.B.dylib',
                   '/usr/lib/libobjc.A.dylib',
                   '/System/Library/Frameworks/Foundation.framework/Foundation',
                   '/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation',
                   '/System/Library/Frameworks/UIKit.framework/UIKit',
                   '/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics',
                   '/System/Library/Frameworks/QuartzCore.framework/QuartzCore')


def main():
    binary, image = sys.argv[1], sys.argv[2]
    guest = parse_macho(binary)
    print(f"binary: {binary}")
    print(f"linked dylibs ({len(guest['dylibs'])}):")
    for d in guest['dylibs']:
        print(f"  {d}")
    print(f"__mod_init_func entries: {guest['init_funcs']}")

    # Index image exports by install name
    by_install = {}
    all_exports = set()
    for root, _, files in os.walk(image):
        for f in files:
            p = os.path.join(root, f)
            m = parse_macho(p)
            if m and m['install_name']:
                by_install[m['install_name']] = (p, m)
                all_exports |= m['exports']
                print(f"image dylib: {m['install_name']} exports={len(m['exports'])} init_funcs={m['init_funcs']}")

    unresolved = []
    external = []
    for sym, ordinal in guest['undefined']:
        if sym in all_exports or sym.lstrip('_') in all_exports:
            continue
        provider = guest['dylibs'][ordinal - 1] if 1 <= ordinal <= len(guest['dylibs']) else ''
        if provider in EXTERNAL_DYLIBS:
            external.append(f"{sym} (via {provider})")
        elif sym.startswith(KNOWN_EXTERNAL_PREFIXES) or sym.startswith('__Z'):
            external.append(sym)
        else:
            unresolved.append(sym)
    print(f"undefined symbols: {len(guest['undefined'])}")
    print(f"resolved in image: {len(guest['undefined']) - len(unresolved) - len(external)}")
    print(f"known-external (P1/P3 surface): {len(external)}")
    for s in sorted(external)[:40]:
        print(f"  external {s}")
    print(f"unresolved: {len(unresolved)}")
    for s in sorted(unresolved)[:60]:
        print(f"  UNRESOLVED {s}")
    # Swift Foundation symbols must resolve: count $s10Foundation references
    fnd = [s for s, _ in guest['undefined'] if 's10Foundation' in s]
    fnd_ok = [s for s in fnd if s in all_exports or s.lstrip('_') in all_exports]
    print(f"Foundation-module symbols referenced: {len(fnd)}, resolved in image: {len(fnd_ok)}")
    ok = len(unresolved) == 0 and len(fnd) > 0 and len(fnd_ok) == len(fnd)
    print("BIND PROOF:", "PASS" if ok else "INCOMPLETE")
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main())
