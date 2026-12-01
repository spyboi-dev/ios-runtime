#!/usr/bin/env python3
"""Generate tests/fixtures/minimal-arm64-exec.

Minimal MH_EXECUTE arm64 fixture. __TEXT at 0x100000000, __text at file
offset 208 holds `mov x0, #42; ret` (8 bytes). LC_MAIN entryoff is 208,
an offset from the start of __TEXT. Byte-identical to the builder in
crates/macho-loader/src/lib.rs tests.
"""
import struct
import sys
from pathlib import Path

MH_MAGIC_64 = 0xFEEDFACF
CPU_TYPE_ARM64 = 0x0100000C
CPU_SUBTYPE_ARM64 = 0
MH_EXECUTE = 0x2
LC_SEGMENT_64 = 0x19
LC_MAIN = 0x28

CODE = bytes([0x40, 0x05, 0x80, 0xD2, 0xC0, 0x03, 0x5F, 0xD6])
CODE_OFF = 208
VMADDR = 0x100000000


def fixed(s, n):
    b = s.encode()
    return b + b"\x00" * (n - len(b))


def main():
    seg = struct.pack("<II", LC_SEGMENT_64, 72 + 80)
    seg += fixed("__TEXT", 16)
    seg += struct.pack("<QQQQIIII", VMADDR, 0x4000, 0, CODE_OFF + len(CODE), 7, 5, 1, 0)
    seg += fixed("__text", 16) + fixed("__TEXT", 16)
    seg += struct.pack("<QQIIIII", VMADDR + CODE_OFF, len(CODE), CODE_OFF, 2, 0, 0, 0x80000400)
    seg += struct.pack("<III", 0, 0, 0)
    main_cmd = struct.pack("<IIQQ", LC_MAIN, 24, CODE_OFF, 0)
    header = struct.pack(
        "<IIIIIIII", MH_MAGIC_64, CPU_TYPE_ARM64, CPU_SUBTYPE_ARM64,
        MH_EXECUTE, 2, len(seg) + len(main_cmd), 0, 0,
    )
    buf = header + seg + main_cmd
    assert len(buf) == CODE_OFF, len(buf)
    buf += CODE
    out = Path(__file__).resolve().parent.parent / "tests" / "fixtures" / "minimal-arm64-exec"
    out.write_bytes(buf)
    print(f"wrote {out} ({len(buf)} bytes)")


if __name__ == "__main__":
    sys.exit(main())
