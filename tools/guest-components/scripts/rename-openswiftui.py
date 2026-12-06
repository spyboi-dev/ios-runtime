#!/usr/bin/env python3
"""Rename OpenSwiftUI modules to SwiftUI / SwiftUICore in a cloned tree.

Guest apps compiled by Xcode import `SwiftUI` and reference symbols
mangled `$s7SwiftUI...` (Apple builds SwiftUICore with
`-module-abi-name SwiftUI`, so Core types mangle as SwiftUI too).
OpenSwiftUI ships modules `OpenSwiftUI` / `OpenSwiftUICore`, whose
symbols mangle `$s11OpenSwiftUI...` / `$s15OpenSwiftUICore...` and
would never bind for a real guest app. This patch renames the two
targets (and their source dirs) and rewrites imports, so the built
dylibs export the same mangled names real SwiftUI does.

Usage: rename-openswiftui.py <OpenSwiftUI clone dir>
"""
import os
import re
import sys

root = sys.argv[1]

# 1. Source dirs follow target names (SwiftPM default path).
for old, new in (("OpenSwiftUICore", "SwiftUICore"), ("OpenSwiftUI", "SwiftUI")):
    src = os.path.join(root, "Sources", old)
    dst = os.path.join(root, "Sources", new)
    if os.path.isdir(src) and not os.path.exists(dst):
        os.rename(src, dst)
        print(f"renamed Sources/{old} -> Sources/{new}")

# 2. Package.swift: target/product/dependency names + ABI name.
manifest_path = os.path.join(root, "Package.swift")
manifest = open(manifest_path).read()
manifest = manifest.replace('"OpenSwiftUICore"', '"SwiftUICore"')
# Rename every "OpenSwiftUI" module reference except the EnvManager
# domain registration (env keys stay OPENSWIFTUI_*).
manifest = manifest.replace('register(domain: "OpenSwiftUI")', 'register(domain: "OPENSWIFTUI_DOMAIN")')
manifest = manifest.replace('"OpenSwiftUI"', '"SwiftUI"')
manifest = manifest.replace('register(domain: "OPENSWIFTUI_DOMAIN")', 'register(domain: "OpenSwiftUI")')
# Core types must mangle as SwiftUI, like Apple's SwiftUICore build.
manifest = manifest.replace('"-module-abi-name", "SwiftUI"', '"-module-abi-name", "SwiftUI"')
open(manifest_path, "w").write(manifest)
print("Package.swift renamed")

# 3. Imports + macro-generated module references in Swift sources.
import_core = re.compile(r"\bimport OpenSwiftUICore\b")
import_main = re.compile(r"\bimport OpenSwiftUI\b")
changed = 0
for dirpath, _, files in os.walk(os.path.join(root, "Sources")):
    for name in files:
        if not name.endswith((".swift", ".c", ".h", ".m", ".mm", ".cpp", ".hpp", ".cc")):
            continue
        path = os.path.join(dirpath, name)
        text = open(path).read()
        new = import_core.sub("import SwiftUICore", text)
        new = import_main.sub("import SwiftUI", new)
        new = new.replace('"OpenSwiftUICore.EnvironmentKey"', '"SwiftUICore.EnvironmentKey"')
        # Module-qualified references (OpenSwiftUI.View, @OpenSwiftUI.Binding,
        # OpenSwiftUICore.UniqueID). The lookbehind keeps string literals
        # such as "OpenSwiftUI.updateSchedule", org.OpenSwiftUIProject.*
        # identifiers, and file-name references such as
        # "CGPath+OpenSwiftUI.h" untouched.
        new = re.sub(r"(?<![\w\".+/])OpenSwiftUICore\.", "SwiftUICore.", new)
        new = re.sub(r"(?<![\w\".+/])OpenSwiftUI\.", "SwiftUI.", new)
        # Hardcoded mangled names (@_silgen_name, C protocol-descriptor
        # tables). ABI symbols use the module ABI name (OpenSwiftUI ->
        # SwiftUI); internal symbols use the real module name
        # (OpenSwiftUICore -> SwiftUICore). Substitution indices are
        # unaffected by the name-length change.
        new = new.replace("$s11OpenSwiftUI", "$s7SwiftUI")
        new = new.replace("$s15OpenSwiftUICore", "$s11SwiftUICore")
        if new != text:
            open(path, "w").write(new)
            changed += 1
print(f"imports rewritten in {changed} files")

# 4. Fail loudly on leftover module references that would break the build.
leftovers = []
for dirpath, _, files in os.walk(os.path.join(root, "Sources")):
    for name in files:
        if not name.endswith((".swift", ".c", ".h", ".m", ".mm", ".cpp", ".hpp", ".cc")):
            continue
        path = os.path.join(dirpath, name)
        for i, line in enumerate(open(path), 1):
            if re.search(r"\bimport OpenSwiftUI(Core)?\b", line):
                leftovers.append(f"{path}:{i}: {line.strip()}")
            if re.search(r"(?<![\w\".+/])OpenSwiftUI(Core)?\.[A-Z]", line):
                leftovers.append(f"{path}:{i}: {line.strip()}")
            if "s11OpenSwiftUI" in line or "s15OpenSwiftUICore" in line:
                leftovers.append(f"{path}:{i}: {line.strip()}")
if leftovers:
    print("LEFTOVER imports:")
    print("\n".join(leftovers[:20]))
    sys.exit(1)
print("rename complete")
