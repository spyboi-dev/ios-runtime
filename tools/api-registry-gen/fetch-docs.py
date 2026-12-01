#!/usr/bin/env python3
"""Fetch Apple Developer Documentation JSON for the registry.

Primary enumeration source: developer.apple.com/tutorials/data
JSON endpoints. Steps:
  1. technologies.json -> framework slugs.
  2. Framework JSONs -> collection crawl -> symbol identifiers
     per framework (classes, protocols, structs, enums,
     functions, constants).
  3. Class/protocol/struct/enum symbol JSONs for major
     frameworks (+ System) -> member lists (methods,
     properties, initializers) with symbol kinds.

Everything is cached under
~/workspace/api-registry-sources/apple-docs/ as:
  frameworks/<slug>.json
  symbols/<slug>/<symbol-path>.json
  index.json  (framework -> symbol identifiers + kinds)

Re-running skips cached files. Identifiers only are used by
gen.py; no documentation prose is copied into the registry.
"""

import concurrent.futures
import http.client
import json
import os
import re
import sys
import urllib.error
import urllib.request

BASE = "https://developer.apple.com/tutorials/data/documentation"
CACHE = os.path.expanduser("~/workspace/api-registry-sources/apple-docs")
MAJOR = {
    "uikit", "foundation", "avfoundation", "avfaudio", "avkit",
    "webkit", "quartzcore", "coregraphics", "coreanimation",
    "metal", "metalkit", "swiftui", "combine", "coredata",
    "mapkit", "corelocation", "usernotifications", "storekit",
    "coreimage", "vision", "arkit", "scenekit", "spritekit",
    "coreaudio", "audiotoolbox", "corebluetooth", "coreml",
    "healthkit", "homekit", "cloudkit", "gamekit", "passkit",
    "contacts", "eventkit", "photos", "mediaplayer",
    "corefoundation", "cfnetwork", "network", "security",
    "system", "dispatch", "xctest", "safariservices",
    "authenticationservices", "appintents", "widgetkit",
    "activitykit", "realitykit", "pencilkit", "pdfkit",
    "natural language".replace(" ", ""), "coretext", "imageio",
    "oslog", "os", "osactivity",
    # accelerate/simd stay minor: thousands of flat C
    # function pages add nothing over their headers.
}

IDENT_RE = re.compile(r"^doc://[^/]+/documentation/([^/]+)/(.+)$")


def fetch(url):
    req = urllib.request.Request(
        url, headers={"User-Agent": "ios-runtime-registry/1.0"}
    )
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            return resp.read()
    except (urllib.error.URLError, TimeoutError, OSError, http.client.HTTPException):
        return None


def cached_fetch(url, path):
    if os.path.exists(path):
        with open(path, "rb") as f:
            return f.read()
    data = fetch(url)
    if data is None:
        return None
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data)
    return data


def ident_to_url(ident):
    m = IDENT_RE.match(ident)
    if not m:
        return None
    framework, rest = m.group(1), m.group(2)
    path = f"{framework.lower()}/{rest.lower()}"
    path = path.replace("(", "%28").replace(")", "%29").replace(":", "%3A")
    return f"{BASE}/{path}.json"


def ident_cache_path(ident):
    m = IDENT_RE.match(ident)
    framework, rest = m.group(1), m.group(2)
    safe = re.sub(r"[^A-Za-z0-9._-]", "_", rest)
    return os.path.join(CACHE, "symbols", framework.lower(), safe + ".json")


def main():
    os.makedirs(CACHE, exist_ok=True)
    tech = cached_fetch(
        f"{BASE}/technologies.json", os.path.join(CACHE, "technologies.json")
    )
    if tech is None:
        print("technologies.json fetch failed", file=sys.stderr)
        return 1
    tech_doc = json.loads(tech)
    frameworks = {}
    for ident, ref in tech_doc.get("references", {}).items():
        m = re.match(r"^doc://[^/]+/documentation/([^/]+)$", ident)
        if m and ref.get("kind") == "symbol":
            frameworks[m.group(1).lower()] = m.group(1)
    print(f"frameworks: {len(frameworks)}")

    # Framework JSONs.
    def fetch_framework(item):
        slug, name = item
        path = os.path.join(CACHE, "frameworks", f"{slug}.json")
        data = cached_fetch(f"{BASE}/{slug}.json", path)
        return slug, data is not None

    with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
        results = dict(pool.map(fetch_framework, sorted(frameworks.items())))
    ok = [s for s, good in results.items() if good]
    print(f"framework jsons ok: {len(ok)}/{len(frameworks)}")

    # Collection crawl per framework: BFS over identifiers,
    # fetching pages that are not symbols, collecting symbols.
    index = {}

    def crawl_framework(slug):
        path = os.path.join(CACHE, "frameworks", f"{slug}.json")
        if not os.path.exists(path):
            return slug, {}
        with open(path) as f:
            doc = json.load(f)
        symbols = {}
        seen_pages = set()
        type_symbols = set()
        queue = []
        for ident, ref in doc.get("references", {}).items():
            if IDENT_RE.match(ident) and f"/{slug}/" in ident.lower():
                queue.append(ident)

        def tail_parts(ident):
            m = IDENT_RE.match(ident)
            return m.group(2).split("/") if m else []

        def is_member(ident):
            parts = tail_parts(ident)
            return len(parts) >= 2 and parts[0] in type_symbols

        major = slug in MAJOR

        def shape_classify(ident, parts):
            last = parts[-1] if parts else ""
            if "(" in last:
                return "init" if last.startswith("init") else "method"
            if last[:1].isupper():
                return "type"
            if len(parts) >= 2:
                return "property"
            return "symbol"

        def fetch_page(ident):
            url = ident_to_url(ident)
            if url is None:
                return ident, None
            return ident, cached_fetch(url, ident_cache_path(ident))

        while queue:
            # Split the queue into shape-classified symbols
            # and pages that need fetching; fetch in parallel.
            to_fetch = []
            pending, queue = queue, []
            for ident in pending:
                if ident in seen_pages or ident in symbols:
                    continue
                seen_pages.add(ident)
                parts = tail_parts(ident)
                if not major:
                    # Minor frameworks: headers already
                    # enumerate their selectors and functions,
                    # so the docs pass only records symbol
                    # identifiers. Fetch collection pages
                    # (hyphenated tails) to discover symbols;
                    # classify the rest by shape.
                    last = parts[-1] if parts else ""
                    if "-" not in last:
                        symbols[ident] = shape_classify(ident, parts)
                        continue
                elif is_member(ident):
                    # Member of a known type: classify by
                    # shape, no fetch needed. Member details
                    # for major frameworks come from the
                    # type's own page.
                    symbols[ident] = shape_classify(ident, parts)
                    continue
                elif len(parts) >= 2 and "(" in parts[-1]:
                    symbols[ident] = "method"
                    continue
                to_fetch.append(ident)
            if not to_fetch:
                continue
            with concurrent.futures.ThreadPoolExecutor(max_workers=16) as pool:
                pages = dict(pool.map(fetch_page, to_fetch))
            for ident in to_fetch:
                data = pages.get(ident)
                if data is None:
                    continue
                try:
                    page = json.loads(data)
                except json.JSONDecodeError:
                    continue
                parts = tail_parts(ident)
                metadata = page.get("metadata", {})
                if metadata.get("role") == "symbol":
                    kind = metadata.get("symbolKind", "")
                    symbols[ident] = kind
                    if kind in ("class", "protocol", "struct", "enum", "actor") and len(parts) == 1:
                        type_symbols.add(parts[0])
                for child, ref in page.get("references", {}).items():
                    if IDENT_RE.match(child) and f"/{slug}/" in child.lower():
                        queue.append(child)
        return slug, symbols

    with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
        for slug, symbols in pool.map(crawl_framework, ok):
            index[slug] = symbols
            print(f"  {slug}: {len(symbols)} symbols")

    # Symbol JSONs for type symbols in major frameworks.
    wanted = []
    for slug, symbols in index.items():
        if slug not in MAJOR:
            continue
        for ident, kind in symbols.items():
            if kind in ("class", "protocol", "struct", "enum", "actor"):
                wanted.append(ident)
    print(f"type symbol jsons to fetch: {len(wanted)}")

    def fetch_symbol(ident):
        url = ident_to_url(ident)
        if url is None:
            return ident, False
        return ident, cached_fetch(url, ident_cache_path(ident)) is not None

    fetched = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=12) as pool:
        for ident, good in pool.map(fetch_symbol, wanted):
            fetched += 1 if good else 0
    print(f"symbol jsons ok: {fetched}/{len(wanted)}")

    with open(os.path.join(CACHE, "index.json"), "w") as f:
        json.dump({"frameworks": frameworks, "symbols": index}, f)
    print("wrote index.json")
    return 0


if __name__ == "__main__":
    sys.exit(main())
