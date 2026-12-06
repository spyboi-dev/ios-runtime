#!/usr/bin/env python3
"""Extract ObjC method / property / C-function signatures from an
iPhoneOS SDK's headers and emit a Rust table for guest-stub-gen.

The api-registry carries identifiers only, no types. Stub IMPs
compiled with the wrong return type corrupt callers (a CGRect
return needs the x8 stret register; a double return needs d0),
so the generator needs real return kinds. This script reads the
SDK headers (the same iPhoneOS 16.5 snapshot the registry was
cross-checked against) and classifies every return and argument
into an AAPCS64 kind:

  void | id | bool | int | double | float
  hfa_f1..4 | hfa_d1..4      (homogeneous FP aggregates, SIMD regs)
  s8 | s16                   (small structs in x0 / x0:x1)
  stret:<bytes>              (large structs via the x8 pointer)

Struct sizes come from parsing typedef struct/union blocks in
the headers themselves, iterated to a fixpoint. Unknown bare
types are reported on stderr with counts so the curated table
below can grow; they fall back to `int` for enum-shaped names
and `id` otherwise, and the fallback is counted in the output
header.

Usage:
  extract-signatures.py <sdk-root> <out.rs> [registry-data.rs]

The registry data path is used to limit C-function extraction
to symbols the registry actually lists.
"""

import collections
import os
import re
import sys

# ------------------------------------------------------------------
# Curated type facts the header parse cannot derive reliably.
# Sizes are arm64 iOS values.
CURATED_STRUCTS = {
    # name: (size, hfa_kind_or_None)
    "CGPoint": (16, "hfa_d2"),
    "CGSize": (16, "hfa_d2"),
    "CGVector": (16, "hfa_d2"),
    "CGRect": (32, None),
    "NSPoint": (16, "hfa_d2"),
    "NSSize": (16, "hfa_d2"),
    "NSRect": (32, None),
    "NSRange": (16, None),
    "UIEdgeInsets": (32, None),
    "NSDirectionalEdgeInsets": (32, None),
    "UIOffset": (16, "hfa_d2"),
    "CGAffineTransform": (48, None),
    "NSAffineTransformStruct": (48, None),
    "CATransform3D": (128, None),
    "CMTime": (24, None),
    "CMTimeRange": (48, None),
    "CMTimeMapping": (96, None),
    "CMVideoDimensions": (8, None),
    "CLLocationCoordinate2D": (16, "hfa_d2"),
    "MKCoordinateSpan": (16, "hfa_d2"),
    "MKCoordinateRegion": (32, None),
    "MKMapPoint": (16, "hfa_d2"),
    "MKMapSize": (16, "hfa_d2"),
    "MKMapRect": (32, None),
    "NSDecimal": (20, None),
    "SCNVector3": (16, "hfa_f3"),
    "SCNVector4": (16, "hfa_f4"),
    "SCNMatrix4": (64, None),
    "GLKVector2": (8, "hfa_f2"),
    "GLKVector3": (12, "hfa_f3"),
    "GLKVector4": (16, "hfa_f4"),
    "GLKMatrix3": (36, None),
    "GLKMatrix4": (64, None),
    "simd_float2": (8, "hfa_f2"),
    "simd_float3": (16, "hfa_f3"),
    "simd_float4": (16, "hfa_f4"),
    "simd_double2": (16, "hfa_d2"),
    "simd_double3": (32, "hfa_d3"),
    "simd_double4": (32, "hfa_d4"),
    "simd_float2x2": (16, None),
    "simd_float3x3": (48, None),
    "simd_float4x4": (64, None),
    "simd_double2x2": (32, None),
    "simd_double3x3": (96, None),
    "simd_double4x4": (128, None),
    "vector_float2": (8, "hfa_f2"),
    "vector_float3": (16, "hfa_f3"),
    "vector_float4": (16, "hfa_f4"),
    "vector_double2": (16, "hfa_d2"),
    "vector_double3": (32, "hfa_d3"),
    "vector_double4": (32, "hfa_d4"),
    "matrix_float4x4": (64, None),
    "matrix_double4x4": (128, None),
    "CGColorRef": (8, None),
    "uuid_t": (16, None),
    "NSUUIDBytes": (16, None),
    "CFRange": (16, None),
    "CGImageMetadataTagRef": (8, None),
    "MTLSize": (24, None),
    "MTLOrigin": (24, None),
    "MTLRegion": (48, None),
    "MTLViewport": (48, None),
    "MTLScissorRect": (32, None),
    "MTLClearColor": (32, "hfa_d4"),
    "PDFPoint": (16, "hfa_d2"),
    "PDFRect": (32, None),
    "vector_int2": (8, "vec8"),
    "vector_int3": (16, "vec16"),
    "vector_int4": (16, "vec16"),
    "vector_uint2": (8, "vec8"),
    "vector_uint3": (16, "vec16"),
    "vector_uint4": (16, "vec16"),
    "vector_long2": (16, "vec16"),
    "vector_ulong2": (16, "vec16"),
    "vector_short2": (4, "vec8"),
    "vector_short4": (8, "vec8"),
    "vector_char4": (4, "vec8"),
    "vector_uchar4": (4, "vec8"),
}

PRIMITIVE_SIZES = {
    "char": (1, 1), "signed char": (1, 1), "unsigned char": (1, 1),
    "int8_t": (1, 1), "uint8_t": (1, 1), "bool": (1, 1), "_Bool": (1, 1),
    "BOOL": (1, 1),
    "short": (2, 2), "unsigned short": (2, 2),
    "int16_t": (2, 2), "uint16_t": (2, 2), "UniChar": (2, 2),
    "int": (4, 4), "unsigned int": (4, 4), "unsigned": (4, 4),
    "int32_t": (4, 4), "uint32_t": (4, 4), "float": (4, 4),
    "long": (8, 8), "unsigned long": (8, 8), "long long": (8, 8),
    "unsigned long long": (8, 8), "int64_t": (8, 8), "uint64_t": (8, 8),
    "double": (8, 8), "size_t": (8, 8), "ssize_t": (8, 8),
    "intptr_t": (8, 8), "uintptr_t": (8, 8), "ptrdiff_t": (8, 8),
    "NSInteger": (8, 8), "NSUInteger": (8, 8),
    "CGFloat": (8, 8), "NSTimeInterval": (8, 8), "CFTimeInterval": (8, 8),
    "time_t": (8, 8), "off_t": (8, 8),
    "signed int": (4, 4), "signed long": (8, 8), "signed long long": (8, 8),
    "signed short": (2, 2), "kern_return_t": (4, 4), "mach_port_t": (4, 4),
    "CGFLOAT_TYPE": (8, 8),
}

# Bare names that are pointer-shaped in practice: block
# typedefs, typed-string enums, and class names written
# without their star by the property parser.
ID_SUFFIXES = ("Handler", "Completion", "Callback", "Block", "Pointer", "Identifier")
ID_NAMES = {"NLLanguage", "AVMediaCharacteristic", "CGFLOAT_TYPE"}

FP_TYPES = {"float": "f", "double": "d", "CGFloat": "d"}

QUALIFIERS = [
    "__kindof", "nullable", "nonnull", "_Nullable", "_Nonnull",
    "_Null_unspecified", "__nullable", "__nonnull", "const",
    "IBOutlet", "IBInspectable", "volatile", "restrict",
    "__unsafe_unretained", "__weak", "__strong", "__autoreleasing",
    "oneway", "in", "out", "inout", "bycopy", "byref",
]

unknown_types = collections.Counter()
CLASS_NAMES = set()


def strip_comments(text):
    text = re.sub(r"/\*.*?\*/", " ", text, flags=re.S)
    text = re.sub(r"//[^\n]*", " ", text)
    return text


def clean_type(t):
    t = t.strip()
    # Drop availability / attribute macros with balanced parens.
    t = re.sub(r"API_\w+\([^)]*\)", " ", t)
    t = re.sub(r"NS_AVAILABLE\([^)]*\)", " ", t)
    t = re.sub(r"__attribute__\(\(.*?\)\)", " ", t, flags=re.S)
    t = re.sub(r"<[^<>]*>", " ", t)  # generics / protocols
    for q in QUALIFIERS:
        t = re.sub(rf"\b{re.escape(q)}\b", " ", t)
    t = re.sub(r"\s+", " ", t).strip()
    return t


class TypeDB:
    def __init__(self):
        self.aliases = {}          # name -> type text
        self.structs = {}          # name -> (size, align, hfa_kind_or_None)
        self.enums = set()
        self.raw_structs = {}      # name -> (fields_text, is_union)
        for name, (size, hfa) in CURATED_STRUCTS.items():
            align = 8
            if hfa and hfa.startswith("hfa_d"):
                align = 8
            self.structs[name] = (size, align, hfa)

    # -- parsing -------------------------------------------------
    def parse_file(self, text):
        text = strip_comments(text)
        for m in re.finditer(r"\bNS_ENUM\(\s*([\w ]+?)\s*,\s*(\w+)\s*\)", text):
            self.enums.add(m.group(2))
            self.aliases[m.group(2)] = m.group(1).strip()
        for m in re.finditer(r"\bCF_ENUM\(\s*([\w ]+?)\s*,\s*(\w+)\s*\)", text):
            self.enums.add(m.group(2))
            self.aliases[m.group(2)] = m.group(1).strip()
        for m in re.finditer(r"\benum\s+(\w+)\s*\{", text):
            self.enums.add(m.group(1))
        # typedef struct/union blocks
        for m in re.finditer(
            r"typedef\s+(struct|union)\s*(\w+)?\s*\{([^{}]*)\}\s*(\w+)\s*;", text, re.S
        ):
            kind, _tag, fields, name = m.groups()
            self.raw_structs[name] = (fields, kind == "union")
        for m in re.finditer(r"\b(struct|union)\s+(\w+)\s*\{([^{}]*)\}\s*;", text, re.S):
            kind, name, fields = m.groups()
            self.raw_structs.setdefault(name, (fields, kind == "union"))
        # simple typedefs: typedef <type> <name>;
        for m in re.finditer(r"typedef\s+([^;{}]+?)\s+(\w+)\s*;", text):
            body, name = m.groups()
            body = clean_type(body)
            if body and "(" not in body and name not in self.structs:
                self.aliases.setdefault(name, body)
        # typedef of a known struct under another name
        for m in re.finditer(r"typedef\s+(?:struct\s+)?(\w+)\s+(\w+)\s*;", text):
            src, name = m.groups()
            if src in self.raw_structs or src in CURATED_STRUCTS:
                self.aliases.setdefault(name, src)

    def resolve_alias(self, t, depth=0):
        if depth > 8:
            return t
        if t in self.aliases:
            return self.resolve_alias(self.aliases[t], depth + 1)
        return t

    def field_size(self, ftype):
        """(size, align, fp_leaf) or None when unknown."""
        t = clean_type(ftype)
        if "*" in t:
            return (8, 8, None)
        t = self.resolve_alias(t)
        if t in PRIMITIVE_SIZES:
            size, align = PRIMITIVE_SIZES[t]
            return (size, align, FP_TYPES.get(t))
        if t in self.structs:
            size, align, hfa = self.structs[t]
            if hfa and hfa.startswith("hfa_"):
                leaf = hfa[4]  # 'f' or 'd'
                count = int(hfa[5:])
                return (size, align, (leaf, count))
            return (size, align, None)
        if t in self.enums:
            return (8, 8, None) if self.aliases.get(t, "").find("long") >= 0 else (4, 4, None)
        return None

    def compute_structs(self):
        for _ in range(12):
            changed = False
            for name, (fields, is_union) in self.raw_structs.items():
                if name in CURATED_STRUCTS:
                    continue
                parsed = self.compute_one(fields, is_union)
                if parsed and self.structs.get(name) != parsed:
                    self.structs[name] = parsed
                    changed = True
            if not changed:
                break

    def compute_one(self, fields, is_union):
        members = []
        for chunk in fields.split(";"):
            chunk = chunk.strip()
            if not chunk:
                continue
            chunk = re.sub(r"__attribute__\(\(.*?\)\)", " ", chunk, flags=re.S)
            if ":" in chunk and not re.search(r"\bcase\b", chunk):
                # bitfield: count as one int unit, never HFA
                members.append((4, 4, None))
                continue
            m = re.match(r"(.+?)\s+(\w+)\s*(\[\s*(\d+)\s*\])?$", chunk)
            if not m:
                # anonymous struct/union member or pointer declarator
                if "*" in chunk:
                    members.append((8, 8, None))
                    continue
                return None
            ftype, _fname, _arr, count = m.groups()
            count = int(count) if count else 1
            info = self.field_size(ftype)
            if info is None:
                return None
            size, align, leaf = info
            if count > 1:
                if isinstance(leaf, tuple):
                    leaf = (leaf[0], leaf[1] * count)
                elif leaf:
                    leaf = (leaf, count)
                members.append((size * count, align, leaf))
            else:
                if leaf and not isinstance(leaf, tuple):
                    leaf = (leaf, 1)
                members.append((size, align, leaf))
        if not members:
            return None
        align = max(a for _, a, _ in members)
        if is_union:
            size = max(s for s, _, _ in members)
            hfa = None
        else:
            offset = 0
            for size, a, _ in members:
                offset = (offset + a - 1) // a * a + size
            size = (offset + align - 1) // align * align
            leaves = [leaf for _, _, leaf in members]
            if all(leaf is not None for leaf in leaves):
                kinds = {leaf[0] for leaf in leaves}
                total = sum(leaf[1] for leaf in leaves)
                if len(kinds) == 1 and 1 <= total <= 4:
                    hfa = f"hfa_{kinds.pop()}{total}"
                else:
                    hfa = None
            else:
                hfa = None
        return (size, align, hfa)

    # -- classification ------------------------------------------
    def classify(self, t):
        """AAPCS64 kind token for a type string."""
        raw = t
        t = clean_type(t)
        # Availability-macro remnants: ", ios(12.0)) void"
        if ") " in t:
            t = t.rsplit(") ", 1)[-1].strip()
        if not t:
            return "id"
        if "^" in t or "(*" in t.replace(" ", "") or "[" in t:
            return "id"  # block / function pointer / array of objects
        if t == "void" or t == "IBAction":
            return "void"
        if t.endswith("*") or "*" in t:
            return "id"
        if t == "CGFLOAT_TYPE":
            return "double"
        if t in ID_NAMES or t.endswith(ID_SUFFIXES):
            return "id"
        if t in CLASS_NAMES:
            return "id"
        t = self.resolve_alias(t)
        if t == "void":
            return "void"
        if t in ("BOOL", "_Bool", "bool"):
            return "bool"
        if t == "float":
            return "float"
        if t in ("double", "CGFloat", "NSTimeInterval", "CFTimeInterval"):
            return "double"
        if t in ("id", "instancetype", "Class", "SEL", "IMP", "Protocol"):
            return "id"
        if t.endswith("Ref") or t.startswith("dispatch_") or t.startswith("CF"):
            return "id"
        if t in PRIMITIVE_SIZES:
            return "int"
        if t in self.enums:
            return "int"
        base = t.replace("struct ", "").strip()
        if base in self.structs:
            size, _align, hfa = self.structs[base]
            if hfa:
                return hfa
            if size <= 8:
                return "s8"
            if size <= 16:
                return "s16"
            return f"stret:{size}"
        if base in self.raw_structs:
            # struct we could not size: treat as stret 32 and count it
            unknown_types[f"unsized-struct:{base}"] += 1
            return "stret:32"
        # enum-shaped fallbacks
        if re.search(r"(Result|State|Type|Mode|Options|Style|Kind|Status|Error|Code|Flags|Flag|Mask|Behavior|Direction|Alignment|Position|Visibility|Level|Priority|Quality|Format|Encoding|Unit|Calendar|Locale|TimeZone|Orientation|Characteristic)$", base):
            return "int"
        unknown_types[base] += 1
        return "int" if base[:1].isupper() and " " not in base else "id"


def balanced(text, start):
    """text[start] == '(' -> (inner, index_after_close)"""
    depth = 0
    for i in range(start, len(text)):
        if text[i] == "(":
            depth += 1
        elif text[i] == ")":
            depth -= 1
            if depth == 0:
                return text[start + 1:i], i + 1
    return text[start + 1:], len(text)


def parse_method_decl(decl, db):
    """decl like '- (CGRect)frame' or '+ (id)foo:(int)x bar:(id)y'."""
    decl = decl.strip()
    if not decl or decl[0] not in "+-":
        return None
    class_method = decl[0] == "+"
    rest = decl[1:].lstrip()
    if not rest.startswith("("):
        return None
    ret_type, idx = balanced(rest, 0)
    rest = rest[idx:].strip()
    # strip trailing attributes/macros after the selector
    rest = re.split(r"\bAPI_|\bNS_AVAILABLE|__attribute__|;", rest)[0].strip()
    parts = []
    args = []
    pos = 0
    while pos < len(rest):
        m = re.match(r"(\w+)", rest[pos:])
        if not m:
            break
        parts.append(m.group(1))
        pos += m.end()
        while pos < len(rest) and rest[pos] == " ":
            pos += 1
        if pos < len(rest) and rest[pos] == ":":
            pos += 1
            while pos < len(rest) and rest[pos] == " ":
                pos += 1
            if pos < len(rest) and rest[pos] == "(":
                atype, pos2 = balanced(rest, pos)
                args.append(db.classify(atype))
                pos = pos2
            else:
                args.append("id")
            m2 = re.match(r"\s*\w+", rest[pos:])
            if m2:
                pos += m2.end()
            while pos < len(rest) and rest[pos] == " ":
                pos += 1
        else:
            break
    if not parts:
        return None
    selector = ":".join(parts) + (":" if args else "")
    return selector, class_method, db.classify(ret_type), args


def parse_property(decl, db):
    """@property (attrs) Type name; -> [(selector, False, ret, args)]"""
    m = re.match(r"@property\s*(\(([^)]*)\))?\s*(.+?);?\s*$", decl.strip(), re.S)
    if not m:
        return []
    attrs = m.group(2) or ""
    body = m.group(3).strip()
    body = re.split(r"\bAPI_|\bNS_AVAILABLE|__attribute__", body)[0].strip()
    m2 = re.match(r"(.+?)\s*\*?\s*(\w+)\s*$", body)
    if not m2:
        return []
    ptype, name = m2.groups()
    if "*" in body.split(name)[0][-3:]:
        ptype = ptype + " *"
    kind = db.classify(ptype)
    getter = name
    gm = re.search(r"getter\s*=\s*(\w+)", attrs)
    if gm:
        getter = gm.group(1)
    out = [(getter, False, kind, [])]
    if "readonly" not in attrs:
        sm = re.search(r"setter\s*=\s*(\w+:)", attrs)
        setter = sm.group(1) if sm else "set" + name[:1].upper() + name[1:] + ":"
        out.append((setter, False, "void", [kind]))
    return out


def extract_methods(text, framework, db, out):
    text = strip_comments(text)
    current = None
    lines = text.split("\n")
    i = 0
    while i < len(lines):
        line = lines[i].strip()
        m = re.match(r"@(interface|protocol|implementation)\s+(\w+)", line)
        if m:
            current = m.group(2)
            i += 1
            continue
        if line.startswith("@end"):
            current = None
            i += 1
            continue
        if current is None:
            i += 1
            continue
        if line.startswith("@property"):
            decl = line
            while ";" not in decl and i + 1 < len(lines):
                i += 1
                decl += " " + lines[i].strip()
            for sel, cm, ret, args in parse_property(decl, db):
                out.append((framework, current, sel, cm, ret, args))
            i += 1
            continue
        if line.startswith("-") or line.startswith("+"):
            decl = line
            while ";" not in decl and "{" not in decl and i + 1 < len(lines):
                i += 1
                decl += " " + lines[i].strip()
            parsed = parse_method_decl(decl, db)
            if parsed:
                sel, cm, ret, args = parsed
                out.append((framework, current, sel, cm, ret, args))
            i += 1
            continue
        i += 1


def extract_functions(text, wanted, db, out):
    text = strip_comments(text)
    # Remove @interface..@end blocks so method decls are not
    # mistaken for C functions.
    text = re.sub(r"@(interface|protocol|implementation)\b.*?@end", " ", text, flags=re.S)
    if not wanted:
        return
    pattern = re.compile(r"\b(" + "|".join(re.escape(w) for w in sorted(wanted)) + r")\s*\(")
    for m in pattern.finditer(text):
        name = m.group(1)
        # statement start: previous ';' or '}' or blank line boundary
        start = max(text.rfind(";", 0, m.start()), text.rfind("}", 0, m.start()),
                    text.rfind("\n\n", 0, m.start()))
        stmt = text[start + 1:m.start()].strip()
        stmt = re.sub(r"^(extern|static|inline|CG_EXTERN|CG_INLINE|FOUNDATION_EXPORT|FOUNDATION_STATIC_INLINE|UIKIT_EXTERN|API_AVAILABLE\([^)]*\)|__attribute__\(\(.*?\)\))\s+", "", stmt, flags=re.S)
        stmt = re.sub(r"\b\w+_EXTERN\b", " ", stmt)
        stmt = re.sub(r"\b\w+_INLINE\b", " ", stmt)
        stmt = clean_type(stmt)
        if not stmt or len(stmt) > 80:
            continue
        if re.search(r"\b(return|if|while|for|sizeof)\b", stmt):
            continue
        out.setdefault(name, db.classify(stmt))


def main():
    sdk = sys.argv[1]
    out_path = sys.argv[2]
    registry_path = sys.argv[3] if len(sys.argv) > 3 else None

    wanted_functions = set()
    class_framework = {}
    if registry_path:
        cur = None
        for line in open(registry_path):
            m = re.match(r"pub static (\w+):", line)
            if m:
                cur = m.group(1)
                continue
            if line.startswith("];"):
                cur = None
                continue
            t = re.findall(r'"([^"]*)"', line)
            if cur == "FUNCTIONS" and len(t) == 2:
                wanted_functions.add(t[1].lstrip("_"))
            elif cur == "CLASSES" and len(t) == 3:
                class_framework.setdefault(t[1], t[0])
                CLASS_NAMES.add(t[1])

    headers = []
    fw_root = os.path.join(sdk, "System/Library/Frameworks")
    for fw in sorted(os.listdir(fw_root)):
        if not fw.endswith(".framework"):
            continue
        name = fw[:-len(".framework")]
        hdir = os.path.join(fw_root, fw, "Headers")
        if not os.path.isdir(hdir):
            continue
        for root, _dirs, files in os.walk(hdir):
            for f in sorted(files):
                if f.endswith(".h"):
                    headers.append((name, os.path.join(root, f)))

    db = TypeDB()
    texts = []
    for fw, path in headers:
        try:
            with open(path, encoding="utf-8", errors="replace") as fh:
                texts.append((fw, fh.read()))
        except OSError:
            continue
    for _fw, text in texts:
        db.parse_file(text)
    db.compute_structs()

    methods = []
    functions = {}
    for fw, text in texts:
        extract_methods(text, fw, db, methods)
        extract_functions(text, wanted_functions, db, functions)

    # Resolve (class, selector, class_method) conflicts: prefer
    # the header from the class's registry framework, then the
    # most specific return kind.
    specificity = {"void": 0, "id": 1, "bool": 2, "int": 2, "float": 3, "double": 3,
                   "s8": 4, "s16": 4}

    def spec(kind):
        if kind.startswith("stret") or kind.startswith("hfa"):
            return 5
        return specificity.get(kind, 1)

    best = {}
    for fw, cls, sel, cm, ret, args in methods:
        key = (cls, sel, cm)
        score = (1 if class_framework.get(cls) == fw else 0, spec(ret), len(args))
        if key not in best or score > best[key][0]:
            best[key] = (score, ret, args)

    method_rows = sorted(
        (cls, sel, cm, ret, ",".join(args)) for (cls, sel, cm), (_s, ret, args) in best.items()
    )

    # Selector-only fallback where every class agrees on the kind.
    by_selector = collections.defaultdict(set)
    for (_cls, sel, _cm), (_s, ret, _args) in best.items():
        by_selector[sel].add(ret)
    selector_rows = sorted(
        (sel, next(iter(kinds))) for sel, kinds in by_selector.items() if len(kinds) == 1
    )

    function_rows = sorted(functions.items())

    with open(out_path, "w") as fh:
        fh.write("// Generated by tools/guest-dylib/gen-stub/extract-signatures.py\n")
        fh.write("// from the iPhoneOS 16.5 SDK headers. Do not edit; regenerate.\n")
        fh.write(f"// {len(method_rows)} method signatures, {len(selector_rows)} unanimous\n")
        fh.write(f"// selector fallbacks, {len(function_rows)} C function signatures.\n\n")
        fh.write("/// (class, selector, is_class_method, return_kind, arg_kinds_csv)\n")
        fh.write("pub static METHOD_SIGS: &[(&str, &str, bool, &str, &str)] = &[\n")
        for cls, sel, cm, ret, args in method_rows:
            fh.write(f'    ("{cls}", "{sel}", {str(cm).lower()}, "{ret}", "{args}"),\n')
        fh.write("];\n\n")
        fh.write("/// (selector, return_kind) where all declaring classes agree.\n")
        fh.write("pub static SELECTOR_SIGS: &[(&str, &str)] = &[\n")
        for sel, ret in selector_rows:
            fh.write(f'    ("{sel}", "{ret}"),\n')
        fh.write("];\n\n")
        fh.write("/// (function, return_kind) for registry C functions.\n")
        fh.write("pub static FUNC_SIGS: &[(&str, &str)] = &[\n")
        for name, ret in function_rows:
            fh.write(f'    ("{name}", "{ret}"),\n')
        fh.write("];\n")

    print(f"methods {len(method_rows)} selector-fallbacks {len(selector_rows)} functions {len(function_rows)}")
    print(f"structs sized {len(db.structs)} enums {len(db.enums)}")
    if unknown_types:
        print("unknown types (top 30):", file=sys.stderr)
        for name, count in unknown_types.most_common(30):
            print(f"  {count:5d} {name}", file=sys.stderr)


if __name__ == "__main__":
    main()
