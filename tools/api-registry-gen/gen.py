#!/usr/bin/env python3
"""Generate the Apple API registry data.

Sources (see ~/workspace/api-registry-sources), recorded per
table in the output:
  - Apple Developer Documentation JSON (primary enumeration):
    developer.apple.com/tutorials/data/documentation/*.json,
    fetched by fetch-docs.py into apple-docs/ (technologies
    list, framework pages, collection crawl, symbol pages).
  - theos/sdks iPhoneOS16.5.sdk headers (signatures and exact
    ObjC selectors): Frameworks/*/Headers/*.h,
    Frameworks/*/Modules/*.swiftmodule/*.swiftinterface,
    usr/include (libSystem surface).
  - tools/stub-sdk/include: the runtime's own stub headers.
  - Curated tiers in this file: third-party libraries (from
    the Awesome iOS catalog rendered at ios.libhunt.com),
    System-tier service notes (ios-sweet / ios-extra
    references), machinery checklist (Kreijstal
    ios-android-runtime, Darling Pocket PR, touchHLE), and
    per-app verification entries (appdb-style).

Output: crates/api-registry/src/data.rs. Only identifiers
are extracted (names, selectors, symbols); no documentation
prose or header text is copied into the output.
"""

import json
import os
import re
import sys
from collections import defaultdict

ROOT = os.path.expanduser("~/workspace/ios-runtime")
SDK = os.path.expanduser(
    "~/workspace/api-registry-sources/sdks/iPhoneOS16.5.sdk"
)
STUB_SDK = os.path.join(ROOT, "tools/stub-sdk/include")
OUT = os.path.join(ROOT, "crates/api-registry/src/data.rs")

# ---------------------------------------------------------------- parsing

COMMENT_BLOCK = re.compile(r"/\*.*?\*/", re.S)
COMMENT_LINE = re.compile(r"//[^\n]*")


def strip_comments(text):
    text = COMMENT_BLOCK.sub(" ", text)
    text = COMMENT_LINE.sub(" ", text)
    return text


def remove_parens(text):
    """Remove balanced (...) groups."""
    out = []
    depth = 0
    for ch in text:
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth = max(0, depth - 1)
        elif depth == 0:
            out.append(ch)
    return "".join(out)


ATTRIBUTE_MACROS = re.compile(
    r"\b(?:NS|UI|CF|CG|CA|AV|API|WK|MK|CL|HK|PH|SK|SCN|GK|CK|IN|PK|HM|CX|CP|SF|MF|AS|LA|CS|NE|NW|MC|MTL|CI|CM|CB|EK|CN|MP|ML|JS)_[A-Z0-9_]+\b"
    r"|\b__attribute__\b|\b__deprecated\b|\bNS_DEPRECATED\b|\bAPI_DEPRECATED\b"
)


def parse_selector(decl):
    """Selector string from a method declaration (after -/+)."""
    text = remove_parens(decl)
    text = ATTRIBUTE_MACROS.sub(" ", text)
    text = text.replace(";", " ").replace("{", " ")
    parts = re.findall(r"([A-Za-z_]\w*)\s*(:)?", text)
    parts = [(name, colon) for name, colon in parts if name]
    if not parts:
        return None
    if parts[0][1] == ":" or any(colon for _, colon in parts):
        selector = "".join(
            name + ":" for name, colon in parts if colon == ":"
        )
        return selector or None
    return parts[0][0]


def parse_property(decl):
    """(getter, setter_or_None) from an @property declaration."""
    readonly = "readonly" in decl
    text = remove_parens(decl)
    text = ATTRIBUTE_MACROS.sub(" ", text)
    text = text.replace("@property", " ").replace(";", " ").replace("*", " ")
    idents = re.findall(r"[A-Za-z_]\w*", text)
    if not idents:
        return None, None
    name = idents[-1]
    setter = None
    if not readonly:
        setter = "set" + name[0].upper() + name[1:] + ":"
    return name, setter


INTERFACE_RE = re.compile(
    r"@interface\s+([A-Za-z_]\w*)\s*(?::\s*([A-Za-z_]\w*))?\s*(?:\([^)]*\))?"
)
PROTOCOL_RE = re.compile(r"@protocol\s+([A-Za-z_]\w*)")


def parse_objc(text, framework, classes, protocols, selectors):
    """Fill classes {name: superclass}, protocols set,
    selectors {(class, selector, class_method)}."""
    # Split into @interface/@protocol blocks ending at @end.
    text = FORWARD_PROTOCOL_RE.sub(" ", text)
    text = FORWARD_CLASS_RE.sub(" ", text)
    pos = 0
    block_re = re.compile(r"@(interface|protocol)\b")
    while True:
        m = block_re.search(text, pos)
        if not m:
            break
        end = text.find("@end", m.end())
        if end == -1:
            break
        block = text[m.start():end]
        header_end = block.find("\n")
        header = block[:header_end] if header_end != -1 else block
        body = block[header_end:] if header_end != -1 else ""
        if m.group(1) == "interface":
            im = INTERFACE_RE.search(header)
            if im:
                name, superclass = im.group(1), im.group(2) or ""
                is_category = "(" in header.split(name, 1)[1].split(">")[0] if name in header else False
                if not is_category and name not in classes:
                    classes[name] = superclass
                parse_members(body, name, selectors)
        else:
            pm = PROTOCOL_RE.search(header)
            if pm and ";" not in header.split("@protocol", 1)[1].split("\n")[0]:
                name = pm.group(1)
                protocols.add(name)
                parse_members(body, name, selectors)
        pos = end + 4


def parse_members(body, owner, selectors):
    # Join lines into declarations ending at ';' or '{'.
    decl = ""
    for raw_line in body.splitlines():
        line = raw_line.strip()
        if not decl:
            if line.startswith("-") or line.startswith("+"):
                decl = line
            elif line.startswith("@property"):
                decl = line
            else:
                continue
        else:
            decl += " " + line
        if ";" in decl or "{" in decl:
            d = decl
            decl = ""
            if d.startswith("@property"):
                getter, setter = parse_property(d)
                if getter:
                    selectors.add((owner, getter, False))
                if setter:
                    selectors.add((owner, setter, False))
            else:
                class_method = d.startswith("+")
                selector = parse_selector(d[1:])
                if selector:
                    selectors.add((owner, selector, class_method))


EXPORT_MACROS = (
    "FOUNDATION_EXPORT", "UIKIT_EXTERN", "CF_EXPORT", "CG_EXTERN",
    "CA_EXTERN", "AVF_EXPORT", "AVKIT_EXTERN", "WK_EXTERN",
    "COREGRAPHICS_EXTERN", "CORETEXT_EXTERN", "METAL_EXTERN",
    "EXTERN", "extern",
)

C_KEYWORDS = {
    "if", "for", "while", "return", "sizeof", "switch", "case",
    "typedef", "struct", "union", "enum", "else", "do", "goto",
}


FORWARD_PROTOCOL_RE = re.compile(r"@protocol\s+[A-Za-z_]\w*\s*(?:<[^>]*>)?\s*;")
FORWARD_CLASS_RE = re.compile(r"@class\s+[^;]*;")


def strip_at_blocks(text):
    """Remove @interface/@protocol/@implementation blocks."""
    text = FORWARD_PROTOCOL_RE.sub(" ", text)
    text = FORWARD_CLASS_RE.sub(" ", text)
    out = []
    pos = 0
    block_re = re.compile(r"@(interface|protocol|implementation)\b")
    while True:
        m = block_re.search(text, pos)
        if not m:
            out.append(text[pos:])
            break
        out.append(text[pos:m.start()])
        end = text.find("@end", m.end())
        if end == -1:
            break
        pos = end + 4
    return "".join(out)


def strip_typedefs_and_bodies(text):
    # Remove typedef statements and brace bodies (struct/enum
    # definitions, inline function bodies). A typedef ends at
    # the first semicolon at brace depth 0, so semicolons
    # inside a struct body do not end it early.
    out = []
    i = 0
    n = len(text)
    depth = 0
    while i < n:
        if depth == 0 and text.startswith("typedef", i) and (
            i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")
        ):
            j = i + len("typedef")
            inner = 0
            while j < n:
                if text[j] == "{":
                    inner += 1
                elif text[j] == "}":
                    inner = max(0, inner - 1)
                elif text[j] == ";" and inner == 0:
                    break
                j += 1
            out.append(" ")
            i = j + 1
            continue
        ch = text[i]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth = max(0, depth - 1)
            if depth == 0:
                # Terminate the statement the body belonged
                # to, so an inline function's signature does
                # not merge into the next declaration.
                out.append(";")
        elif depth == 0:
            out.append(ch)
        i += 1
    return "".join(out)


EXPORT_PREFIX_RE = re.compile(
    r"^\s*(?:[A-Z][A-Z0-9_]*\s+)*(?:extern|[A-Z][A-Z0-9_]*_EXPORT|[A-Z][A-Z0-9_]*_EXTERN)\b"
)
FUNC_NAME_RE = re.compile(r"\b([A-Za-z_]\w*)\s*\(")
IDENT_RE = re.compile(r"[A-Za-z_]\w*")


def strip_macro_calls(text):
    """Remove ALL-CAPS macro invocations with balanced parens
    (API_AVAILABLE(...), NS_DEPRECATED(...), DISPATCH_DECL
    arguments stay: only the macro name + parens go)."""
    out = []
    i = 0
    n = len(text)
    while i < n:
        m = re.match(r"[A-Z][A-Z0-9_]*", text[i:])
        if m:
            j = i + m.end()
            k = j
            while k < n and text[k] in " \t":
                k += 1
            if k < n and text[k] == "(":
                depth = 0
                limit = min(n, k + 4000)
                closed = False
                while k < limit:
                    if text[k] == "(":
                        depth += 1
                    elif text[k] == ")":
                        depth -= 1
                        if depth == 0:
                            k += 1
                            closed = True
                            break
                    k += 1
                if closed:
                    out.append(" ")
                    i = k
                    continue
                # Unbalanced within the cap (an earlier strip
                # removed a paren): not a macro call we can
                # trust; emit the name and move on.
                out.append(m.group(0))
                i = j
                continue
            out.append(m.group(0))
            i = j
            continue
        out.append(text[i])
        i += 1
    return "".join(out)


def parse_c_surface(text, functions, constants):
    text = strip_at_blocks(text)
    text = strip_typedefs_and_bodies(text)
    text = strip_macro_calls(text)
    # Statement by statement: bounded work per statement.
    for statement in text.split(";"):
        if len(statement) > 4000:
            continue
        statement = statement.strip()
        if not statement or "(" not in statement and not EXPORT_PREFIX_RE.match(statement):
            if "(" not in statement:
                continue
        if "(" in statement:
            # Function declaration: name is the identifier
            # before the first '(' that is not a macro call in
            # the return type. Take the last identifier before
            # the argument list's opening paren at depth 0.
            head = statement.split("(", 1)[0]
            idents = IDENT_RE.findall(head)
            if not idents:
                continue
            name = idents[-1]
            if name in C_KEYWORDS or name.startswith("__"):
                continue
            if len(idents) < 2 and not EXPORT_PREFIX_RE.match(statement):
                continue  # macro invocation, not a declaration
            functions.add(name)
        else:
            m = EXPORT_PREFIX_RE.match(statement)
            if not m:
                continue
            # An export-prefixed declaration with no parens is
            # a data symbol (const or not: UIAccessibilityTrait
            # values are plain externs).
            if len(IDENT_RE.findall(statement)) < 2:
                continue
            idents = IDENT_RE.findall(statement)
            if not idents:
                continue
            name = idents[-1]
            if name in C_KEYWORDS or name.startswith("__"):
                continue
            constants.add(name)


SWIFT_TYPE_RE = re.compile(
    r"^\s*public\s+(?:final\s+)?(class|struct|enum|protocol|actor)\s+([A-Za-z_]\w*)",
    re.M,
)
SWIFT_EXT_RE = re.compile(r"^\s*(?:public\s+)?extension\s+([A-Za-z_][\w.]*)", re.M)
SWIFT_FUNC_RE = re.compile(r"^\s*public\s+(?:static\s+|class\s+)?func\s+([A-Za-z_]\w*)", re.M)


def parse_swiftinterface(text, framework, swift_types, swift_functions):
    for m in SWIFT_TYPE_RE.finditer(text):
        swift_types.add((framework, m.group(2), m.group(1)))
    # Functions attributed to the nearest preceding type/extension.
    current = ""
    for line in text.splitlines():
        tm = SWIFT_TYPE_RE.match(line) or SWIFT_EXT_RE.match(line)
        if tm:
            current = tm.group(2) if tm.lastindex and tm.lastindex >= 2 else tm.group(1)
            continue
        fm = SWIFT_FUNC_RE.match(line)
        if fm:
            owner = current or framework
            swift_functions.add((framework, f"{owner}.{fm.group(1)}"))


# ---------------------------------------------------------------- collection

def read(path):
    try:
        with open(path, "r", encoding="utf-8", errors="replace") as f:
            return f.read()
    except OSError:
        return ""


def collect():
    classes = {}          # (framework, name) -> superclass
    protocols = set()     # (framework, name)
    selectors = set()     # (framework, class, selector, class_method)
    functions = set()     # (library, symbol)
    constants = set()     # (framework, symbol)
    swift_types = set()   # (framework, name, kind)
    swift_functions = set()  # (framework, Type.name)

    frameworks_dir = os.path.join(SDK, "System/Library/Frameworks")
    for entry in sorted(os.listdir(frameworks_dir)):
        if not entry.endswith(".framework"):
            continue
        framework = entry[: -len(".framework")]
        print(f"framework {framework}", file=sys.stderr, flush=True)
        headers_dir = os.path.join(frameworks_dir, entry, "Headers")
        fw_classes, fw_protocols, fw_selectors = {}, set(), set()
        fw_functions, fw_constants = set(), set()
        if os.path.isdir(headers_dir):
            for fname in sorted(os.listdir(headers_dir)):
                if not fname.endswith(".h"):
                    continue
                text = strip_comments(read(os.path.join(headers_dir, fname)))
                text = re.sub(r"^\s*#.*$", " ", text, flags=re.M)
                parse_objc(text, framework, fw_classes, fw_protocols, fw_selectors)
                parse_c_surface(text, fw_functions, fw_constants)
        for name, superclass in fw_classes.items():
            classes[(framework, name)] = superclass
        for name in fw_protocols:
            protocols.add((framework, name))
        for owner, selector, class_method in fw_selectors:
            selectors.add((framework, owner, selector, class_method))
        for name in fw_functions:
            functions.add((framework, "_" + name))
        for name in fw_constants:
            constants.add((framework, "_" + name))
        if framework == "Foundation":
            # NSObject itself is declared in usr/include/objc,
            # outside the framework Headers directory.
            objc_nsobject = os.path.join(SDK, "usr/include/objc/NSObject.h")
            if os.path.isfile(objc_nsobject):
                text = strip_comments(read(objc_nsobject))
                text = re.sub(r"^\s*#.*$", " ", text, flags=re.M)
                parse_objc(text, framework, fw_classes, fw_protocols, fw_selectors)
                for name, superclass in fw_classes.items():
                    classes[(framework, name)] = superclass
                for owner, selector, class_method in fw_selectors:
                    selectors.add((framework, owner, selector, class_method))
        modules_dir = os.path.join(frameworks_dir, entry, "Modules")
        if os.path.isdir(modules_dir):
            for mod in sorted(os.listdir(modules_dir)):
                if not mod.endswith(".swiftmodule"):
                    continue
                mod_dir = os.path.join(modules_dir, mod)
                for fname in sorted(os.listdir(mod_dir)):
                    if fname.endswith(".swiftinterface"):
                        parse_swiftinterface(
                            read(os.path.join(mod_dir, fname)),
                            framework,
                            swift_types,
                            swift_functions,
                        )
                        break

    # libSystem surface from usr/include.
    include_dir = os.path.join(SDK, "usr/include")
    libsystem_dirs = ["", "dispatch", "objc", "mach", "sys", "netinet", "arpa", "malloc"]
    for sub in libsystem_dirs:
        directory = os.path.join(include_dir, sub)
        if not os.path.isdir(directory):
            continue
        for fname in sorted(os.listdir(directory)):
            if not fname.endswith(".h"):
                continue
            text = strip_comments(read(os.path.join(directory, fname)))
            text = re.sub(r"^\s*#.*$", " ", text, flags=re.M)
            fw_functions, fw_constants = set(), set()
            parse_c_surface(text, fw_functions, fw_constants)
            for name in fw_functions:
                functions.add(("libSystem", "_" + name))
            for name in fw_constants:
                constants.add(("libSystem", "_" + name))

    # Stub SDK union (runtime's own headers).
    stub_frameworks = {
        "UIKit.h": "UIKit",
        "Foundation.h": "Foundation",
        "CoreFoundation.h": "CoreFoundation",
        "CGGeometry.h": "CoreGraphics",
        "objc.h": "libobjc",
    }
    if os.path.isdir(STUB_SDK):
        for fname in sorted(os.listdir(STUB_SDK)):
            if not fname.endswith(".h"):
                continue
            framework = stub_frameworks.get(fname, "Other")
            text = strip_comments(read(os.path.join(STUB_SDK, fname)))
            fw_classes, fw_protocols, fw_selectors = {}, set(), set()
            fw_functions, fw_constants = set(), set()
            parse_objc(text, framework, fw_classes, fw_protocols, fw_selectors)
            parse_c_surface(text, fw_functions, fw_constants)
            for name, superclass in fw_classes.items():
                classes.setdefault((framework, name), superclass)
            for name in fw_protocols:
                protocols.add((framework, name))
            for owner, selector, class_method in fw_selectors:
                selectors.add((framework, owner, selector, class_method))
            for name in fw_functions:
                functions.add((framework, "_" + name))
            for name in fw_constants:
                constants.add((framework, "_" + name))

    # Runtime-provided symbols no header declares: dyld and
    # the ObjC runtime export these to every image.
    for library, symbol in [
        ("dyld", "dyld_stub_binder"),
        ("libobjc", "__objc_empty_cache"),
        ("CoreFoundation", "___CFConstantStringClassReference"),
        ("libobjc", "_objc_msgSend"),
        ("libobjc", "_objc_msgSendSuper"),
        ("libobjc", "_objc_msgSendSuper2"),
        ("libobjc", "_objc_retain"),
        ("libobjc", "_objc_release"),
        ("libobjc", "_objc_autorelease"),
        ("libobjc", "_objc_autoreleasePoolPush"),
        ("libobjc", "_objc_autoreleasePoolPop"),
        ("libobjc", "_objc_storeStrong"),
        ("libobjc", "_objc_setProperty_nonatomic"),
        ("libobjc", "_objc_setProperty_atomic"),
        ("libobjc", "_objc_alloc"),
        ("libobjc", "_objc_allocWithZone"),
        ("libobjc", "_objc_opt_class"),
        ("libobjc", "_objc_opt_isKindOfClass"),
        ("libobjc", "_objc_opt_respondsToSelector"),
        ("libobjc", "_objc_lookUpClass"),
        ("libobjc", "_objc_getClass"),
        ("libobjc", "_objc_getMetaClass"),
        ("libobjc", "_objc_getProtocol"),
        ("libobjc", "_objc_retainAutoreleasedReturnValue"),
        ("libobjc", "_objc_retainAutoreleaseReturnValue"),
        ("libobjc", "_objc_retainBlock"),
        ("libobjc", "_objc_unsafeClaimAutoreleasedReturnValue"),
        ("libobjc", "_objc_loadWeakRetained"),
        ("libobjc", "_objc_storeWeak"),
        ("libobjc", "_objc_destroyWeak"),
        ("libobjc", "_objc_initWeak"),
        ("libobjc", "_objc_moveWeak"),
        ("libobjc", "_objc_copyWeak"),
        ("libobjc", "_objc_loadWeak"),
        ("libobjc", "_objc_alloc_init"),
        ("libobjc", "_objc_opt_new"),
        ("libobjc", "_objc_opt_self"),
        ("libobjc", "_objc_autoreleaseReturnValue"),
        ("libobjc", "_objc_retainAutorelease"),
        ("libobjc", "_objc_setProperty_nonatomic_copy"),
        ("libobjc", "_objc_setProperty_atomic_copy"),
        ("libobjc", "___objc_personality_v0"),
        ("libSystem", "__NSConcreteGlobalBlock"),
        ("libSystem", "__NSConcreteStackBlock"),
        ("libSystem", "__Block_copy"),
        ("libSystem", "__Block_release"),
        ("libSystem", "__Block_object_assign"),
        ("libSystem", "__Block_object_dispose"),
        ("libSystem", "__Unwind_Resume"),
        ("libSystem", "___stack_chk_fail"),
        ("libSystem", "___stack_chk_guard"),
    ]:
        functions.add((library, symbol))
    for library, symbol in [
        ("Foundation", "___NSArray0__"),
        ("Foundation", "___NSDictionary0__"),
        ("libSystem", "__dispatch_main_q"),
    ]:
        constants.add((library, symbol))

    # Docs phase (primary enumeration): classes and ObjC
    # selectors the 16.5 headers predate, Swift surface.
    doc_symbols, doc_methods, doc_classes = collect_docs()
    docs_only_classes = 0
    for (framework, name), superclass in doc_classes.items():
        if (framework, name) not in classes:
            classes[(framework, name)] = superclass
            docs_only_classes += 1
        elif superclass and not classes[(framework, name)]:
            classes[(framework, name)] = superclass
    for framework, name, kind in doc_symbols:
        if kind == "protocol" and "." not in name:
            protocols.add((framework, name))
        if kind in ("struct", "enum", "actor"):
            swift_types.add((framework, name, kind))
    for framework, owner, member, kind in doc_methods:
        if kind == "objcSelector":
            selector = member[len("objc:"):]
            selectors.add((framework, owner, selector, False))
        elif kind in ("method", "property", "init", "typeMethod", "typeProperty"):
            swift_functions.add((framework, f"{owner}.{member}"))
    print(f"docs: {len(doc_symbols)} symbols, {len(doc_methods)} methods, "
          f"{docs_only_classes} docs-only classes")

    return classes, protocols, selectors, functions, constants, swift_types, swift_functions, doc_symbols


# ---------------------------------------------------------------- docs phase

DOCS_DIR = os.path.expanduser("~/workspace/api-registry-sources/apple-docs")
DOC_IDENT_RE = re.compile(r"^doc://[^/]+/documentation/([^/]+)/(.+)$")
DOC_SUFFIX_RE = re.compile(r"-[a-z0-9]{4,6}$")


def doc_symbol_name(path_tail):
    """Registry name for a docs symbol path tail: nested
    types join with '.', disambiguation suffixes drop."""
    parts = []
    for part in path_tail.split("/"):
        part = re.sub(r"-swift\.(struct|enum|class|protocol|actor)$", "", part)
        part = DOC_SUFFIX_RE.sub("", part)
        parts.append(part)
    return ".".join(parts)


def swift_to_objc_selector(swift_name):
    """ObjC selector for a Swift method name from the docs,
    or None when the name has no ObjC form."""
    if "(" not in swift_name:
        return swift_name
    base, _, rest = swift_name.partition("(")
    labels = [label for label in rest.rstrip(")").split(":") if label != ""]
    if not labels:
        return base
    if base == "init":
        first = labels[0]
        if first == "_":
            return None
        selector = "initWith" + first[0].upper() + first[1:] + ":"
        for label in labels[1:]:
            selector += ("" if label == "_" else label) + ":"
        return selector
    selector = base
    for i, label in enumerate(labels):
        if i == 0 and label != "_":
            selector += label[0].upper() + label[1:]
        elif label != "_":
            selector += label
        selector += ":"
    return selector


def collect_docs():
    """Returns (doc_symbols, doc_methods, doc_classes):
    doc_symbols {(framework, name, kind)},
    doc_methods {(framework, class, swift_name, kind)},
    doc_classes {(framework, name): superclass} for classes
    the docs enumerate (superclass from Inherits From)."""
    doc_symbols, doc_methods, doc_classes = set(), set(), {}
    index_path = os.path.join(DOCS_DIR, "index.json")
    if not os.path.exists(index_path):
        print("docs index missing; run fetch-docs.py", file=sys.stderr)
        return doc_symbols, doc_methods, doc_classes
    with open(index_path) as f:
        index = json.load(f)
    frameworks = index.get("frameworks", {})
    for slug, symbols in index.get("symbols", {}).items():
        framework = frameworks.get(slug, slug)
        for ident, kind in symbols.items():
            m = DOC_IDENT_RE.match(ident)
            if not m:
                continue
            name = doc_symbol_name(m.group(2))
            doc_symbols.add((framework, name, kind or "symbol"))
            if kind == "class" and "." not in name:
                doc_classes.setdefault((framework, name), "")
    # Inheritance + Objective-C availability from fetched
    # type pages (references there carry no symbolKind, so
    # member kinds come from the crawl index below).
    occ_owners = set()
    symbols_dir = os.path.join(DOCS_DIR, "symbols")
    if os.path.isdir(symbols_dir):
        for slug in sorted(os.listdir(symbols_dir)):
            framework = frameworks.get(slug, slug)
            slug_dir = os.path.join(symbols_dir, slug)
            for fname in sorted(os.listdir(slug_dir)):
                if not fname.endswith(".json"):
                    continue
                try:
                    with open(os.path.join(slug_dir, fname)) as f:
                        page = json.load(f)
                except (OSError, json.JSONDecodeError):
                    continue
                metadata = page.get("metadata", {})
                if metadata.get("role") != "symbol":
                    continue
                owner = metadata.get("title", "")
                if not owner:
                    continue
                for section in page.get("relationshipsSections", []):
                    if section.get("type") == "inheritsFrom":
                        for ident in section.get("identifiers", []):
                            m = DOC_IDENT_RE.match(ident)
                            if m:
                                superclass = doc_symbol_name(m.group(2))
                                doc_classes[(framework, owner)] = superclass
                if any(
                    trait.get("interfaceLanguage") == "occ"
                    for variant in page.get("variants", [])
                    for trait in variant.get("traits", [])
                ):
                    occ_owners.add((framework, owner))
    # Members from the crawl index: identifiers below a type
    # (tail has "/"), kind from the crawl classification.
    for slug, symbols in index.get("symbols", {}).items():
        framework = frameworks.get(slug, slug)
        for ident, kind in symbols.items():
            if kind not in ("method", "property", "init", "typeMethod", "typeProperty"):
                continue
            m = DOC_IDENT_RE.match(ident)
            if not m:
                continue
            tail = m.group(2)
            if "/" not in tail:
                continue
            owner = doc_symbol_name(tail.split("/", 1)[0])
            member = tail.rsplit("/", 1)[1]
            member = DOC_SUFFIX_RE.sub("", member)
            member = re.sub(r"-swift\.(property|method)$", "", member)
            doc_methods.add((framework, owner, member, kind))
            if (framework, owner) in occ_owners:
                if kind in ("method", "init", "typeMethod"):
                    selector = swift_to_objc_selector(member)
                    if selector:
                        doc_methods.add(
                            (framework, owner, "objc:" + selector, "objcSelector")
                        )
                elif kind in ("property", "typeProperty"):
                    doc_methods.add(
                        (framework, owner, "objc:" + member, "objcSelector")
                    )
    return doc_symbols, doc_methods, doc_classes


# ---------------------------------------------------------------- curated tiers

# Third-party tier: popular libraries apps embed via
# CocoaPods/SPM, top entries per Awesome iOS category
# (catalog at ios.libhunt.com). Framework dependencies and
# notable APIs from each library's documented podspec /
# Package.swift surface. These run as guest code; coverage
# for them means embedded-framework loading works and their
# Apple-API dependencies are real.
THIRD_PARTY = [
    # (library, category, frameworks, notable APIs)
    ("Alamofire", "Networking", "Foundation", "URLSession, URLRequest"),
    ("AFNetworking", "Networking", "Foundation,Security", "NSURLSession, AFHTTPSessionManager"),
    ("Moya", "Networking", "Foundation", "Alamofire, Endpoint"),
    ("SDWebImage", "Image", "UIKit,Foundation,ImageIO", "UIImageView+WebCache, SDImageCache"),
    ("Kingfisher", "Image", "UIKit,Foundation", "KingfisherManager, UIImageView+kf"),
    ("Nuke", "Image", "UIKit,Foundation", "ImagePipeline, LazyImageView"),
    ("PINRemoteImage", "Image", "UIKit,Foundation,ImageIO", "PINRemoteImageManager"),
    ("Realm", "Database", "Foundation", "RLMRealm, RLMObject"),
    ("GRDB", "Database", "Foundation", "DatabaseQueue, sqlite3"),
    ("FMDB", "Database", "Foundation", "FMDatabase, sqlite3"),
    ("ObjectBox", "Database", "Foundation", "Store, Box"),
    ("MagicalRecord", "Core Data", "CoreData,Foundation", "NSManagedObjectContext+MagicalRecord"),
    ("SnapKit", "Layout", "UIKit", "NSLayoutConstraint, ConstraintMaker"),
    ("Masonry", "Layout", "UIKit", "NSLayoutConstraint, MASConstraint"),
    ("Lottie", "Animation", "UIKit,QuartzCore,CoreGraphics", "LOTAnimationView, CALayer"),
    ("Hero", "Animation", "UIKit,QuartzCore", "HeroTransition, UIViewController transitions"),
    ("pop", "Animation", "QuartzCore,UIKit", "POPAnimation, POPSpringAnimation"),
    ("MBProgressHUD", "UI", "UIKit,QuartzCore", "MBProgressHUD, UIVisualEffectView"),
    ("SVProgressHUD", "UI", "UIKit,QuartzCore", "SVProgressHUD"),
    ("IQKeyboardManager", "UI", "UIKit", "UITextField, UIScrollView"),
    ("Charts", "Charts", "UIKit,QuartzCore,CoreGraphics", "LineChartView, BarChartView"),
    ("PopupView", "Popup", "SwiftUI,UIKit", "PopupView, UIHostingController"),
    ("ActionSheetPicker-3.0", "UI", "UIKit", "UIPickerView, UIActionSheet"),
    ("FSCalendar", "Calendar", "UIKit,QuartzCore", "FSCalendar, UICollectionView"),
    ("JTAppleCalendar", "Calendar", "UIKit", "JTACMonthView, UICollectionView"),
    ("KVKCalendar", "Calendar", "UIKit", "CalendarView, UICollectionView"),
    ("RevenueCat", "Payments", "StoreKit,Foundation", "Purchases, SKPaymentQueue, StoreKit 2"),
    ("SwiftyStoreKit", "Payments", "StoreKit,Foundation", "SKPaymentQueue, SKProduct"),
    ("Stripe", "Payments", "UIKit,Foundation,PassKit,SafariServices", "STPPaymentContext, PKPayment, ASWebAuthenticationSession"),
    ("Braintree", "Payments", "UIKit,Foundation,PassKit", "BTPayPalDriver, PKPayment"),
    ("CocoaLumberjack", "Logging", "Foundation", "DDLog, DDFileLogger"),
    ("SwiftyBeaver", "Logging", "Foundation", "SwiftyBeaver, ConsoleDestination"),
    ("Rainbow", "Logging", "Foundation", "Rainbow, ANSI colors"),
    ("RxSwift", "Reactive Programming", "Foundation", "Observable, DisposeBag"),
    ("ReactiveSwift", "Reactive Programming", "Foundation", "SignalProducer, Property"),
    ("PromiseKit", "Concurrency", "Foundation", "Promise, firstly"),
    ("SwiftyJSON", "JSON", "Foundation", "JSON, NSJSONSerialization"),
    ("ObjectMapper", "JSON", "Foundation", "Mappable, Mapper"),
    ("CSV.swift", "CSV", "Foundation", "CSVReader, CSVWriter"),
    ("JOSESwift", "Authentication", "Foundation,Security", "JWS, JWE, SecKey"),
    ("KeychainAccess", "Authentication", "Security,Foundation", "SecItem, Keychain"),
    ("GoogleSignIn", "Authentication", "UIKit,AuthenticationServices,Security", "GIDSignIn, ASWebAuthenticationSession"),
    ("FirebaseCore", "Official", "Foundation,Security", "FIRApp, FirebaseOptions"),
    ("FirebaseAuth", "Official", "Foundation,Security,AuthenticationServices", "FIRAuth, ASAuthorization"),
    ("FirebaseFirestore", "Official", "Foundation", "FIRFirestore, FIRDocumentSnapshot"),
    ("FirebaseMessaging", "Official", "Foundation,UserNotifications,UIKit", "FIRMessaging, UNUserNotificationCenter"),
    ("FirebaseCrashlytics", "Official", "Foundation", "FIRCrashlytics, MetricKit"),
    ("AWS SDK", "Official", "Foundation,Security,CFNetwork", "AWSCore, AWSCognitoIdentity"),
    ("Facebook SDK", "Official", "UIKit,Foundation,SafariServices,AuthenticationServices", "FBSDKLoginKit, ASWebAuthenticationSession"),
    ("Sentry", "Debugging", "Foundation,UIKit,MetricKit", "SentrySDK, MXMetricManager"),
    ("Segment", "Analytics", "Foundation,UIKit", "SEGAnalytics, UIApplication lifecycle"),
    ("GoogleMaps", "Maps", "UIKit,CoreLocation,QuartzCore,OpenGLES", "GMSMapView, CLLocationManager"),
    ("Mapbox", "Maps", "UIKit,CoreLocation,Metal", "MGLMapView, CLLocationManager"),
    ("VLCKit", "Video", "AVFoundation,CoreMedia,VideoToolbox,AudioToolbox,UIKit", "VLCMediaPlayer, CMSampleBuffer"),
    ("AudioKit", "Audio", "AVFoundation,CoreAudio,AudioToolbox", "AKAudioEngine, AVAudioEngine"),
    ("TensorFlow Lite", "Machine Learning", "Foundation,Metal,Accelerate", "Interpreter, MTLDevice"),
    ("OneSignal", "Push Notifications", "UserNotifications,Foundation,UIKit", "OneSignal, UNUserNotificationCenter"),
    ("JLRoutes", "App Routing", "Foundation,UIKit", "JLRoutes, UIApplication openURL"),
    ("SwiftSoup", "XML & HTML", "Foundation", "Document, Element"),
    ("SwifterSwift", "Utility", "Foundation,UIKit", "extensions"),
    ("SwiftBoost", "Utility", "Foundation,UIKit", "extensions"),
    ("Composable Architecture", "Architecture Patterns", "SwiftUI,Combine,Foundation", "Store, Reducer, @State"),
    ("Verge", "Architecture Patterns", "SwiftUI,Combine", "Store, @State"),
    ("PermissionsKit", "Permissions", "UIKit,AVFoundation,CoreLocation,Photos,UserNotifications", "Permission, CLLocationManager, PHPhotoLibrary"),
    ("Agrume", "Image", "UIKit,Photos", "Agrume, UIScrollView"),
    ("MotionMachine", "Animation", "UIKit,QuartzCore", "MotionMachine, CAAnimation"),
]

# System tier: kernel services real iOS userland exercises,
# from the ios-sweet bring-up (XNU xnu-8796 + unmodified
# iOS 16.7.16 userland) and the ios-extra architecture
# review. Exercised-by marks the daemons whose boot path
# needs the service; apps depend on these transitively.
# Reference only; no code copied.
SYSTEM_TIER = [
    # (service, exercised by, note)
    ("Mach tasks, threads, ports, VM", "launchd, backboardd, SpringBoard, all apps", "XNU Mach layer under every process; work intervals (PRIV_WORK_INTERVAL) pace CoreAnimation"),
    ("dyld shared cache + launchd bootstrap", "launchd, all daemons", "Boot order: dyld + shared cache -> launchd -> daemons -> backboardd + SpringBoard"),
    ("IOSurface (IOCoreSurfaceRoot)", "backboardd, SpringBoard, CoreAnimation", "Real buffer allocation, mappings, refcounts; already-mapped lookup semantics matter (snapshot crash); optional selectors/sync partial in reference"),
    ("IOMobileFramebuffer (AppleCLCD) SwapEnd", "backboardd", "Display scanout: latest pending swap wins; vsync from timer in reference, hardware vblank is the gap"),
    ("IOHIDFamily event queue (digitizer)", "backboardd", "Touch as HID digitizer events; edge-origin contacts marked for home/app-switcher gestures"),
    ("IOHIDFamily consumer keys", "backboardd", "Power/volume as HID consumer events; lock/wake path"),
    ("IOPMPowerSource", "SpringBoard", "Battery publication; reference is a static source, fuel-gauge algorithm is the gap"),
    ("MobileGestalt device identity", "SpringBoard, mobileactivationd", "hw.product/hw.target from device tree drive UI shape and activation"),
    ("AMFI entitlements + Sandbox", "launchd, all apps", "Reference grants platform status permissively; real policy enforcement is the gap"),
    ("AppleKeyStore / SEP", "mobileactivationd, SpringBoard", "Reference is an unlocked stub; data protection classes are the gap"),
    ("HFS+/APFS root + cryptex layout", "launchd, all daemons", "Root volume layout and shared-cache links must match boot expectations"),
    ("IONetworkInterface + configd", "configd (missing in reference)", "Kernel packet path alone does not configure iOS networking; IONetworkInterface service is the gap"),
    ("IOKit GPU service + Metal device plugin", "backboardd, SpringBoard, Metal apps", "Metal loads through a service-to-device-plugin interface; IOSurface-backed drawables; command submission, GPU address space, firmware and power/clock sequencing (ARC/GMU/SMMU contracts) are the GPU-tier gaps; on Android these map to the Vulkan driver"),
    ("Audio/camera/sensor daemons", "SpringBoard, apps (failing in reference)", "Daemons start and fail or relaunch when drivers are absent; apps must tolerate missing hardware services"),
    ("Watchdog + crash reporting", "launchd, all apps", "Slow-boot and crash-loop behavior shapes daemon supervision"),
]

# Machinery tier: loader/runtime capabilities beyond the API
# surface. Status: real (implemented), stub (exists, partial
# semantics), missing. Sources: Kreijstal ios-android-runtime
# fixture-forced fixes, Darling Pocket PR #1468, touchHLE
# in-depth write-ups. Reference only; no code copied.
MACHINERY = [
    # (item, status, note, source)
    ("ObjC metadata in __DATA_CONST", "real", "Guest class parsing scans every segment for __objc_classlist, segment-agnostic", "Kreijstal fixture"),
    ("Relative method lists (iOS 14+ ABI)", "real", "Relative entries decoded with offset bases in guest class parsing and audit", "Kreijstal fixture"),
    ("Relative protocol lists", "stub", "Method lists parsed; guest protocol registration from __objc_protolist not yet wired", "Kreijstal fixture"),
    ("ld64.lld relative names at __objc_selrefs slots", "real", "Both name forms accepted: direct string and selref-slot dereference", "Kreijstal fixture"),
    ("ARC direct runtime calls", "real", "objc_alloc, objc_alloc_init, objc_opt_new, objc_opt_class, objc_opt_isKindOfClass, objc_opt_respondsToSelector, objc_opt_self, objc_allocWithZone", "Kreijstal fixture"),
    ("Chained fixups (LC_DYLD_CHAINED_FIXUPS)", "real", "arm64e chained-fixup binding in the launch path", "Kreijstal fixture"),
    ("LC_DYLD_EXPORTS_TRIE without LC_DYLD_INFO", "stub", "Trie region recorded by the parser, not walked; needed for cross-image symbol resolution", "Kreijstal fixture"),
    ("Shipped dylib/framework loading", "missing", "Audit extracts embedded frameworks; launch binds and runs the main executable only", "Kreijstal fixture"),
    ("Nib/storyboard loading", "stub", "NSKeyedUnarchiver is real; UINib/UIStoryboard object-graph instantiation and initWithCoder wiring missing", "Darling Pocket"),
    ("Auto Layout constraint solver", "missing", "Layout is frame/autoresizing based; no Cassowary-style solver behind NSLayoutConstraint", "Darling Pocket"),
    ("SwiftUI at the ABI level", "stub", "SwiftUI model renders through UIKit HLE; guest SwiftUI binaries need metadata/witness-table view-graph fidelity", "Darling Pocket"),
    ("Media sample-buffer pipeline", "missing", "AVFoundation state machine and WAV playback; no VideoToolbox decode to CoreVideo buffers to playback pipeline", "Darling Pocket"),
    ("Compiled asset catalogs (Assets.car)", "missing", "UIImage(named:)/UIColor(named:) need BOM/CoreUI rendition decoding", "Darling Pocket"),
    ("Guest IMP dispatch from msgSend", "stub", "call_guest_fn and callback-stack slices exist; msgSend to guest classes does not yet execute IMPs (R3)", "touchHLE in depth"),
    ("Host-to-guest callbacks (blocks, delegates)", "stub", "call_guest_block invokes guest blocks; delegate/completion callback wiring is partial", "touchHLE in depth"),
    ("+initialize lazy class initialization", "missing", "Image initializers run; per-class +initialize on first message not yet sent", "touchHLE in depth"),
    ("Non-fragile ivar offset reconciliation", "missing", "Guest instance_size parsed; ivar offset variables in guest images not yet written", "touchHLE in depth"),
    ("Typed guest/host marshaling", "stub", "Hand-rolled MsgCall/gate marshaling with variadic stack args; no CallFromGuest-style declarative layer", "touchHLE in depth"),
    ("Selector interning from __objc_selrefs", "real", "Selector table built at bind; guest selrefs canonicalized by name", "touchHLE in depth"),
    ("UIKit view semantics (window, layers, scenes)", "stub", "Behavior reference: Darling Pocket notes on UIView.window, layer backing, scene lifecycle; our scene/window model is partial", "Darling Pocket"),
]

# Verification tier: per-app status entries in the shape of
# the touchHLE app compatibility database (appdb): app,
# bundle, status (runs / partial / fails), stage reached,
# notes. Filled from actual runs; update after each proof.
VERIFICATION = [
    # (app, bundle id, status, stage, note)
    ("iPhoneCalculator", "com.example.iphonecalculator", "partial", "guest window + first frame", "Binds 23/23 real, 0 bulk-bound; guest window key and visible, 22 buttons built, label shows 0, 22/22 button rects painted under qemu; taps are R4"),
    ("SPYTube", "in.spytube.app", "partial", "bound launch: lifecycle + tab UI construction", "154/154 symbols real, 0 bulk-bound, 690 dispatches, no fatal; census top UIFont fontWithName:size:, NSDictionary dictionaryWithObjects:forKeys:count:, UIImage systemImageNamed:; catalog and playback not reached; local-only audit"),
    ("TestKit test app", "com.spyboy.testapp", "runs", "full launch on device", "End-to-end device proof: window rendered, taps landed"),
]

# ---------------------------------------------------------------- emission

def rust_str(s):
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"') + '"'


def emit(classes, protocols, selectors, functions, constants, swift_types, swift_functions, doc_symbols):
    lines = []
    lines.append("// Generated by tools/api-registry-gen/gen.py.")
    lines.append("// Enumeration source (primary): Apple Developer Documentation JSON")
    lines.append("// (developer.apple.com/tutorials/data/documentation), fetched by")
    lines.append("// tools/api-registry-gen/fetch-docs.py. Signatures and exact ObjC")
    lines.append("// selectors cross-checked against iPhoneOS 16.5 SDK headers")
    lines.append("// (theos/sdks) and tools/stub-sdk headers. Curated tiers record")
    lines.append("// their sources inline. Identifiers only; regenerate with:")
    lines.append("//   python3 tools/api-registry-gen/fetch-docs.py")
    lines.append("//   python3 tools/api-registry-gen/gen.py")
    lines.append("")
    lines.append("pub const SDK_SOURCE: &str = \"Apple Developer Documentation JSON + iPhoneOS 16.5 SDK headers + stub-sdk union\";")
    lines.append("")
    lines.append("/// (framework, class, superclass). Superclass is empty for roots")
    lines.append("/// and for classes whose superclass the headers do not name.")
    lines.append("pub static CLASSES: &[(&str, &str, &str)] = &[")
    for (framework, name), superclass in sorted(classes.items()):
        lines.append(
            f"    ({rust_str(framework)}, {rust_str(name)}, {rust_str(superclass)}),"
        )
    lines.append("];")
    lines.append("")
    lines.append("/// (framework, protocol).")
    lines.append("pub static PROTOCOLS: &[(&str, &str)] = &[")
    for framework, name in sorted(protocols):
        lines.append(f"    ({rust_str(framework)}, {rust_str(name)}),")
    lines.append("];")
    lines.append("")
    lines.append("/// (framework, class, selector, is_class_method).")
    lines.append("pub static SELECTORS: &[(&str, &str, &str, bool)] = &[")
    for framework, owner, selector, class_method in sorted(selectors):
        lines.append(
            f"    ({rust_str(framework)}, {rust_str(owner)}, {rust_str(selector)}, {str(class_method).lower()}),"
        )
    lines.append("];")
    lines.append("")
    lines.append("/// (library, symbol). Symbols carry the Mach-O leading underscore.")
    lines.append("pub static FUNCTIONS: &[(&str, &str)] = &[")
    for library, symbol in sorted(functions):
        lines.append(f"    ({rust_str(library)}, {rust_str(symbol)}),")
    lines.append("];")
    lines.append("")
    lines.append("/// (framework, symbol). Extern data constants.")
    lines.append("pub static CONSTANTS: &[(&str, &str)] = &[")
    for framework, symbol in sorted(constants):
        lines.append(f"    ({rust_str(framework)}, {rust_str(symbol)}),")
    lines.append("];")
    lines.append("")
    lines.append("/// (framework, name, kind) for Swift public types.")
    lines.append("pub static SWIFT_TYPES: &[(&str, &str, &str)] = &[")
    for framework, name, kind in sorted(swift_types):
        lines.append(
            f"    ({rust_str(framework)}, {rust_str(name)}, {rust_str(kind)}),"
        )
    lines.append("];")
    lines.append("")
    lines.append("/// (framework, Type.function) for Swift public functions.")
    lines.append("pub static SWIFT_FUNCTIONS: &[(&str, &str)] = &[")
    for framework, name in sorted(swift_functions):
        lines.append(f"    ({rust_str(framework)}, {rust_str(name)}),")
    lines.append("];")
    lines.append("")
    lines.append("/// (framework, name, kind): every symbol the Apple Developer")
    lines.append("/// Documentation enumerates, the primary enumeration source.")
    lines.append("pub static DOC_SYMBOLS: &[(&str, &str, &str)] = &[")
    for framework, name, kind in sorted(doc_symbols):
        lines.append(
            f"    ({rust_str(framework)}, {rust_str(name)}, {rust_str(kind)}),"
        )
    lines.append("];")
    lines.append("")
    lines.append("/// (library, category, frameworks CSV, notable APIs).")
    lines.append("/// Source: Awesome iOS catalog (ios.libhunt.com); dependencies")
    lines.append("/// from each library's documented podspec / Package.swift.")
    lines.append("pub static THIRD_PARTY: &[(&str, &str, &str, &str)] = &[")
    for library, category, frameworks_csv, apis in THIRD_PARTY:
        lines.append(
            f"    ({rust_str(library)}, {rust_str(category)}, {rust_str(frameworks_csv)}, {rust_str(apis)}),"
        )
    lines.append("];")
    lines.append("")
    lines.append("/// (service, exercised by, note): kernel services real iOS")
    lines.append("/// userland exercises. Source: ios-sweet bring-up and the")
    lines.append("/// ios-extra architecture review (reference only).")
    lines.append("pub static SYSTEM_TIER: &[(&str, &str, &str)] = &[")
    for service, exercised_by, note in SYSTEM_TIER:
        lines.append(
            f"    ({rust_str(service)}, {rust_str(exercised_by)}, {rust_str(note)}),"
        )
    lines.append("];")
    lines.append("")
    lines.append("/// (item, status, note, source): loader/runtime machinery")
    lines.append("/// beyond the API surface. Status is real, stub, or missing.")
    lines.append("pub static MACHINERY: &[(&str, &str, &str, &str)] = &[")
    for item, status, note, source in MACHINERY:
        lines.append(
            f"    ({rust_str(item)}, {rust_str(status)}, {rust_str(note)}, {rust_str(source)}),"
        )
    lines.append("];")
    lines.append("")
    lines.append("/// (app, bundle id, status, stage reached, note): per-app")
    lines.append("/// verification entries in the shape of the touchHLE app")
    lines.append("/// compatibility database. Status is runs, partial, or fails.")
    lines.append("pub static VERIFICATION: &[(&str, &str, &str, &str, &str)] = &[")
    for app, bundle, status, stage, note in VERIFICATION:
        lines.append(
            f"    ({rust_str(app)}, {rust_str(bundle)}, {rust_str(status)}, {rust_str(stage)}, {rust_str(note)}),"
        )
    lines.append("];")
    lines.append("")
    return "\n".join(lines)


def main():
    if not os.path.isdir(SDK):
        print(f"SDK not found at {SDK}", file=sys.stderr)
        return 1
    data = collect()
    classes, protocols, selectors, functions, constants, swift_types, swift_functions, doc_symbols = data
    print(f"classes: {len(classes)}")
    print(f"protocols: {len(protocols)}")
    print(f"selectors: {len(selectors)}")
    print(f"functions: {len(functions)}")
    print(f"constants: {len(constants)}")
    print(f"swift types: {len(swift_types)}")
    print(f"swift functions: {len(swift_functions)}")
    print(f"doc symbols: {len(doc_symbols)}")
    print(f"third-party libraries: {len(THIRD_PARTY)}")
    print(f"system-tier services: {len(SYSTEM_TIER)}")
    print(f"machinery items: {len(MACHINERY)}")
    per_fw = defaultdict(int)
    for framework, _ in classes:
        per_fw[framework] += 1
    print("top frameworks by class count:")
    for framework, count in sorted(per_fw.items(), key=lambda kv: -kv[1])[:15]:
        print(f"  {framework}: {count}")
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    with open(OUT, "w", encoding="utf-8") as f:
        f.write(emit(*data))
    print(f"wrote {OUT} ({os.path.getsize(OUT)} bytes)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
