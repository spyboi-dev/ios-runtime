#!/usr/bin/env python3
"""Guest IMP inventory for the registry re-audit.

Parses the guest dylib sources (GuestFoundation.m, GuestUIKit.m,
GuestQuartzCore.m, GuestWebKit.m, GuestAVFoundation.m) and emits
one TSV row per implemented
(class, selector) with a verdict:

  real          guest IMP with real behavior: it calls a host
                bridge function, computes, branches on state,
                or drives other guest/host objects.
  storage-only  the body only stores or returns an ivar (plus
                optional retain/release-style no-ops) and never
                mirrors or computes. Counted NOT real: where
                behavior is the point (rendering, layout,
                events), storage alone is not behavior. Pure
                property storage that real iOS also implements
                as storage (e.g. UIView.tag) is still listed
                here and excluded; the rule stays conservative
                and uniform instead of arguing case by case.
  shell         class registered with no IMPs at all
                (zero-method shell); emitted once per class
                with selector "-".

Internal helpers (selectors starting with gu_, ios_, _gu, or
containing "Guest" bridge plumbing names) are emitted with
verdict "internal" so the audit can ignore them explicitly;
they never match registry entries anyway.

Usage: guest-inventory.py <out.tsv> [src-dir]
"""
import re
import sys
from pathlib import Path

SOURCES = [
    "GuestFoundation.m",
    "GuestUIKit.m",
    "GuestQuartzCore.m",
    "GuestWebKit.m",
    "GuestAVFoundation.m",
]

IMPL_RE = re.compile(r"@implementation\s+(\w+)(?:\s*\((\w+)\))?")
METHOD_RE = re.compile(
    r"^([+-])\s*\((?:[^()]|\([^()]*\))+\)\s*([A-Za-z_][\w:]*(?:\s*:\s*\((?:[^()]|\([^()]*\))+\)\s*\w+\s*(?:[A-Za-z_]\w*\s*:\s*\((?:[^()]|\([^()]*\))+\)\s*\w+\s*)*)?)\s*\{",
    re.M,
)

# A body is storage-only when, after stripping comments and
# whitespace, every statement is one of: return _ivar; /
# return ivar; / _ivar = <simple expr>; / [super ...] no-op
# forwards that only touch the same ivar, / return nil|0|NO|
# YES|constant; with no bridge call, no message send other
# than super-init style, and no control flow.
BRIDGE_RE = re.compile(r"IOSGuest\w*\s*\(")
CONTROL_RE = re.compile(r"\b(if|for|while|switch|do)\b")
SEND_RE = re.compile(r"\[\s*(?!super\b)[\w\.\(\)\s:]+[A-Za-z_]\w*\s*[:\]]")


def extract_methods(text):
    """Yield (class, selector, body) for each method definition."""
    impls = [(m.start(), m.group(1)) for m in IMPL_RE.finditer(text)]
    impls.append((len(text), None))
    for idx in range(len(impls) - 1):
        start, cls = impls[idx]
        end = impls[idx + 1][0]
        block = text[start:end]
        for m in METHOD_RE.finditer(block):
            raw = m.group(2)
            selector = build_selector(raw)
            body_start = m.end() - 1  # at '{'
            body = brace_body(block, body_start)
            yield cls, selector, body


def build_selector(raw):
    raw = " ".join(raw.split())
    # Strip parenthesized type groups (possibly nested once).
    stripped = re.sub(r"\((?:[^()]|\([^()]*\))+\)", " ", raw)
    parts = re.findall(r"([A-Za-z_]\w*)\s*:", stripped)
    if parts:
        return ":".join(parts) + ":"
    m = re.search(r"[A-Za-z_]\w*", stripped)
    return m.group(0) if m else raw


def brace_body(text, open_idx):
    depth = 0
    i = open_idx
    while i < len(text):
        c = text[i]
        if c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
            if depth == 0:
                return text[open_idx + 1 : i]
        i += 1
    return text[open_idx + 1 :]


def classify(selector, body):
    if selector.startswith(("gu_", "ios_", "_gu")) or "GuestSync" in selector:
        return "internal"
    clean = re.sub(r"//[^\n]*", "", body)
    clean = re.sub(r"/\*.*?\*/", "", clean, flags=re.S)
    if BRIDGE_RE.search(clean):
        return "real"
    if CONTROL_RE.search(clean):
        return "real"
    # Message sends to anything but super/ivars count as behavior.
    sends = SEND_RE.findall(clean)
    nontrivial = [
        s
        for s in sends
        if not re.search(r"\[\s*(_\w+|self)\s+(retain|release|autorelease|copy)\b", s)
    ]
    if nontrivial:
        return "real"
    # Arithmetic / C calls beyond trivial casts count as behavior.
    if re.search(r"\b\w+\s*\([^;]*\)\s*;", clean) and not re.search(
        r"^\s*(return|_?\w+\s*=)", clean
    ):
        return "real"
    statements = [s.strip() for s in clean.split(";") if s.strip()]
    for st in statements:
        if re.match(r"^(return\s+(_?\w+|nil|NULL|0|NO|YES|self|\d+(\.\d+)?))$", st):
            continue
        if re.match(r"^_?\w+(\.\w+)?\s*=\s*[^=]+$", st) and not re.search(
            r"[+\-*/%<>&|]|\w+\s*\(", st.split("=", 1)[1]
        ):
            continue
        if re.match(r"^\[\s*super\s+\w+[:\s\]]", st):
            continue
        return "real"
    return "storage-only"


def main():
    out = Path(sys.argv[1])
    src = Path(sys.argv[2]) if len(sys.argv) > 2 else Path(__file__).parent.parent / "guest-dylib" / "src"
    rows = []
    classes_seen = {}
    for name in SOURCES:
        text = (src / name).read_text(errors="replace")
        for m in IMPL_RE.finditer(text):
            classes_seen.setdefault(m.group(1), 0)
        for cls, selector, body in extract_methods(text):
            verdict = classify(selector, body)
            rows.append((cls, selector, verdict, name))
            classes_seen[cls] = classes_seen.get(cls, 0) + 1
    # Property pairing: a plain getter counts real when its
    # setter mirrors/computes (storage + readback is the
    # property's semantics, matching how host Wave 2 getters
    # count). When both sides are storage-only, the value
    # never affects rendering or logic: both stay excluded.
    verdicts = {(c, s): v for c, s, v, _ in rows}
    paired = []
    for cls, selector, verdict, src_name in rows:
        if verdict == "storage-only" and ":" not in selector:
            setter = "set" + selector[0].upper() + selector[1:] + ":"
            is_setter = None
            if selector.startswith("is") and len(selector) > 2:
                is_setter = "set" + selector[2:] + ":"
            if verdicts.get((cls, setter)) == "real" or (
                is_setter and verdicts.get((cls, is_setter)) == "real"
            ):
                verdict = "real"
        paired.append((cls, selector, verdict, src_name))
    rows = paired
    # Ivar-flow rule: a storage-only accessor counts real
    # when its ivar is read or written by a real method in
    # the same class (the stored value flows into behavior:
    # CALayer delegate is read by the display path,
    # superlayer is written by addSublayer:). Accessors
    # whose ivar nothing else touches (CAEmitterCell state,
    # unrendered filters) stay excluded.
    bodies = {}
    for name in SOURCES:
        text = (src / name).read_text(errors="replace")
        for cls, selector, body in extract_methods(text):
            bodies[(cls, selector)] = body
    verdicts = {(c, s): v for c, s, v, _ in rows}
    live_ivars = {}
    for (cls, selector), body in bodies.items():
        if verdicts.get((cls, selector)) == "real":
            live_ivars.setdefault(cls, set()).update(re.findall(r"_\w+", body))
    flowed = []
    for cls, selector, verdict, src_name in rows:
        if verdict == "storage-only":
            body = bodies.get((cls, selector), "")
            if set(re.findall(r"_\w+", body)) & live_ivars.get(cls, set()):
                verdict = "real"
        flowed.append((cls, selector, verdict, src_name))
    rows = flowed
    for cls, count in sorted(classes_seen.items()):
        if count == 0:
            rows.append((cls, "-", "shell", ""))
    with out.open("w") as f:
        f.write("class\tselector\tverdict\tsource\n")
        for r in sorted(set(rows)):
            f.write("\t".join(r) + "\n")
    from collections import Counter

    print(Counter(r[2] for r in rows))
    print(f"classes: {len(classes_seen)} rows: {len(rows)}")


if __name__ == "__main__":
    main()
