# Nightcap (Mac edition) — reference notes (oracle)

Source: https://github.com/CoderDayton/nightcap-mac (GPL-3.0-or-later,
C++, created 2026-11-07). Checked 2026-12-10 at the repo README and
tree layout. Oracle only: behavior and architecture, no code copied.

## What it is

A Mach-O loader and Darwin compatibility layer that runs the x86-64
macOS build of Roblox's desktop client directly on Linux, drawing its
Metal graphics through Vulkan. Single-app scope, like HytaleMobile,
but the app is a shipping game client with a modern Metal renderer,
which makes its translation depth the interesting part. Tree layout
shows dedicated modules: `air` (Metal shader translation), `metal`,
`macho`, `loader`, `darwin`, `webview`, `audio`, `network`, `perf`.

## Why it matters here

Our Metal gaps are argument buffers, mipmaps, stencil, and the
on-device GPU run. metal2vulkan's own coverage doc ranks argument
encoders as missing there too. A layer that renders a real game's
Metal output through Vulkan is evidence of which Metal features a
shipping client actually exercises and what translation shapes survive
contact with them. Depth not yet mined: this note records the route
and where to look (`air`, `metal`, `perf` modules) when the
metal-depth slice reaches argument buffers.

## What does not transfer

- x86-64 macOS target; ours is arm64 iOS. Loader and dyld details
  differ; the Metal feature-usage evidence is the transferable part.
- Single-app shortcuts tuned to one client.
- GPL-3.0: read for behavior, write our own.
