#!/usr/bin/env python3
"""Swift guest inventory for the registry re-audit.

Extracts exported symbols of one Swift module from a guest
dylib (libswiftFoundation.dylib for Foundation, the guest
Combine dylib for Combine) and demangles them far enough to
recover (type path, member) pairs, which the audit matches
against the registry's demangled Swift names
("Type.member(args)", "Type.Nested").

Demangle-lite rules (Swift mangling, nominal types):
  _$s<len><Module> <type> <member...>
  <type>   := <len><ident> [V|C|O] [<len><ident> [V|C|O]]*
              (nested types repeat the ident+kind pattern)
  <member> := <len><ident> ...   named member
            | ...fC / ...fc      initializer -> "init"
            | ...fd              deinitializer -> "deinit"
  Accessors (vg/vs), witnesses (Tb/TW), metadata (Ma/Mn/Mf)
  still carry the member/type identity and count as the
  member existing; the registry counts API surface, and a
  getter+setter pair is one registry entry ("Type.prop").

Only symbols whose type path parses cleanly are emitted.
Protocol witnesses on module types from other modules
(e.g. $sSS10FoundationE...) are extensions: the registry
lists those under the extended type's framework entry names
like "String.range(of:options:locale:)", so they are emitted
with the extended type recovered from the module prefix
(SS=String, Sa=Array, SD=Dictionary, Sh=Set, Sb=Bool,
Si=Int, Sy=Substring, Sn=Range).

Usage: swift-inventory.py <dylib> <out.tsv> [Module]
Module defaults to Foundation. Rows carry the module name in
the framework column; the audit matches registry entries of
the same framework only.
Requires llvm-nm (NDK) or nm on PATH; override with NM env.
"""
import os
import re
import subprocess
import sys

EXT_TYPES = {
    "SS": "String",
    "Sa": "Array",
    "SD": "Dictionary",
    "Sh": "Set",
    "Sb": "Bool",
    "Si": "Int",
    "Sy": "Substring",
    "Sn": "Range",
    "SQ": "Equatable",
    "SH": "Hashable",
}


def read_ident(s, i):
    m = re.match(r"(\d+)", s[i:])
    if not m:
        return None, i
    n = int(m.group(1))
    start = i + len(m.group(1))
    ident = s[start : start + n]
    if len(ident) != n or not re.match(r"^[A-Za-z_]\w*$", ident):
        return None, i
    return ident, start + n


def parse_module_symbol(sym, module):
    """Return (type_path, member) or None."""
    s = sym
    if s.startswith("_$s"):
        s = s[3:]
    elif s.startswith("$s"):
        s = s[2:]
    else:
        return None
    prefix = f"{len(module)}{module}"
    ext_type = None
    if s.startswith(prefix):
        s = s[len(prefix) :]
    else:
        m = re.match(r"^([A-Za-z]{2})" + re.escape(prefix) + r"E", s)
        if not m or m.group(1) not in EXT_TYPES:
            return None
        ext_type = EXT_TYPES[m.group(1)]
        s = s[m.end() :]
        member, _ = read_ident(s, 0)
        if member:
            return ext_type, member
        if re.search(r"f[cd]$", s):
            return ext_type, "init"
        return None
    # Type path: ident [kind] (ident [kind])*
    parts = []
    i = 0
    while True:
        ident, j = read_ident(s, i)
        if ident is None:
            break
        parts.append(ident)
        i = j
        if i < len(s) and s[i] in "VCO":
            i += 1
        # Another nested ident follows only when the next
        # token is a length-prefixed ident AND what follows
        # it still leaves a member; heuristics: nested types
        # appear before any member, and member idents are
        # lowercase-first in practice for properties/methods
        # while type idents are uppercase-first. Use case.
        nxt, _ = read_ident(s, i)
        if nxt is None or not nxt[0].isupper():
            break
    if not parts:
        return None
    type_path = ".".join(parts)
    rest = s[i:]
    member, _ = read_ident(rest, 0)
    if member:
        return type_path, member
    if re.search(r"fC$|fc$|fD$", rest) or rest.startswith("f"):
        return type_path, "init"
    if rest.startswith("fd"):
        return type_path, "deinit"
    # Metadata-only symbol: type exists, no member.
    return type_path, None


def main():
    dylib, out = sys.argv[1], sys.argv[2]
    module = sys.argv[3] if len(sys.argv) > 3 else "Foundation"
    prefix = f"{len(module)}{module}"
    nm = os.environ.get("NM", "llvm-nm")
    text = subprocess.run(
        [nm, dylib], capture_output=True, text=True, check=True
    ).stdout
    types = set()
    members = set()
    parsed = 0
    total = 0
    for line in text.splitlines():
        parts = line.split()
        if len(parts) < 3:
            continue
        sym = parts[2]
        if prefix not in sym:
            continue
        total += 1
        r = parse_module_symbol(sym, module)
        if r is None:
            continue
        parsed += 1
        type_path, member = r
        types.add(type_path)
        if member:
            members.add((type_path, member))
    with open(out, "w") as f:
        f.write("framework\tkind\tname\n")
        for t in sorted(types):
            f.write(f"{module}\ttype\t{t}\n")
        for t, m in sorted(members):
            f.write(f"{module}\tfunction\t{t}.{m}\n")
    print(
        f"module {module}: symbols: {total} parsed: {parsed} "
        f"types: {len(types)} members: {len(members)}"
    )


if __name__ == "__main__":
    main()
