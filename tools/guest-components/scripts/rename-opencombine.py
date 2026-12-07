#!/usr/bin/env python3
"""Merge OpenCombine into a single module named Combine.

Guest apps import `Combine` and reference symbols mangled
`$s7Combine...`. OpenCombine ships modules `OpenCombine`,
`OpenCombineFoundation`, and `OpenCombineDispatch`; on Apple
platforms all of that surface (subjects, operators, Foundation
publishers, Dispatch schedulers) lives in the one `Combine` module.
This script copies the three source trees into one directory,
removes the internal imports, rewrites module qualifiers, and
forces the `#if !canImport(Combine)` compatibility branches on
(the iOS SDK can import the system Combine, which would otherwise
exclude exactly the definitions we are providing).

Usage: rename-opencombine.py <OpenCombine clone dir> <output dir>
"""
import os
import re
import shutil
import sys

src_root = sys.argv[1]
out_dir = sys.argv[2]

modules = ("OpenCombine", "OpenCombineFoundation", "OpenCombineDispatch")
os.makedirs(out_dir, exist_ok=True)

# Files whose definitions duplicate another merged module's
# (OpenCombineFoundation/Helpers/Locking.swift only re-declares
# the UnfairLock typealiases OpenCombine/Helpers/Locking.swift
# already provides).
skip = {
    os.path.join("OpenCombineFoundation", "Helpers", "Locking.swift"),
    # Violations.swift only re-declares the assertNonZero helper
    # OpenCombine/Helpers/Violations.swift already defines;
    # keeping both makes the merged module ambiguous.
    os.path.join("OpenCombineFoundation", "Helpers", "Violations.swift"),
}

count = 0
for module in modules:
    src = os.path.join(src_root, "Sources", module)
    for dirpath, _, files in os.walk(src):
        for name in files:
            if not name.endswith(".swift"):
                continue
            if os.path.join(module, os.path.relpath(os.path.join(dirpath, name), src)) in skip:
                continue
            path = os.path.join(dirpath, name)
            text = open(path).read()
            # Internal imports disappear in the merged module.
            text = re.sub(
                r"(?m)^\s*(?:@_exported\s+)?import\s+OpenCombine(?:Foundation|Dispatch)?\s*\n",
                "",
                text,
            )
            # Module-qualified self references follow the new name.
            text = text.replace("OpenCombineFoundation.", "Combine.")
            text = text.replace("OpenCombineDispatch.", "Combine.")
            text = text.replace("OpenCombine.", "Combine.")
            # We are Combine: enable the branches OpenCombine guards
            # for platforms without the system framework.
            text = text.replace("#if !canImport(Combine)", "#if true")
            # OperationQueue+Scheduler uses DispatchQueue/DispatchTime
            # relying on Foundation's Dispatch re-export, which the
            # guest Foundation module does not provide; import it.
            if name == "OperationQueue+Scheduler.swift":
                text = text.replace("import Foundation\n",
                                    "import Foundation\nimport Dispatch\n", 1)
            # Portability uses the Swift CF overlay's CFRunLoopMode
            # struct; the guest CoreFoundation surface exposes the C
            # CFString form, so spell the two uses directly.
            # `options ?? .init()` infers an optional SchedulerOptions
            # in the merged module; spell the type out.
            if name == "DispatchQueue+Scheduler.swift":
                text = text.replace("let options = options ?? .init()",
                                    "let options: SchedulerOptions = options ?? SchedulerOptions()")
            if name == "Portability.swift":
                text = text.replace("CFRunLoopMode.defaultMode.rawValue",
                                    "kCFRunLoopDefaultMode")
                text = text.replace("return CFRunLoopMode(rawValue as CFString)",
                                    "return rawValue as CFString")
            rel = os.path.relpath(path, src)
            # swiftc rejects duplicate basenames across the
            # merged module (Utils.swift exists in two trees);
            # prefix every file with its source module tag.
            tag = {"OpenCombine": "OC", "OpenCombineFoundation": "OCF",
                   "OpenCombineDispatch": "OCD"}[module]
            rel = os.path.join(os.path.dirname(rel), f"{tag}_{os.path.basename(rel)}")
            dst = os.path.join(out_dir, module, rel)
            os.makedirs(os.path.dirname(dst), exist_ok=True)
            open(dst, "w").write(text)
            count += 1

print(f"merged {count} swift files into {out_dir}")
