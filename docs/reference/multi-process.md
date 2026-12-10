# Multi-process guest + XPC

Shape adopted from asoft's EL0 engine (per-task helper processes,
`docs/reference/asoft-ios-android.md`): guest work that iOS runs in another
process runs in another process here too, not as an in-process stub.

## Why: speed

- **Parallel native execution.** Today every guest message that leaves guest
  code serializes through host dispatch on one thread. A helper process runs
  its guest code natively on its own core, in parallel with the main guest
  process. Service work (parsing, crypto, image decode, sync) stops competing
  with the main process's frame budget.
- **Launch overlap.** Services warm up concurrently with the main process:
  the manager spawns a registered service when the app session starts
  (prewarm), so dyld load, class registration, and service init happen while
  the main process is still launching. The first XPC call then pays only the
  round trip, not a cold service launch.
- **Low-overhead channel.** IPC is a socketpair with length-prefixed,
  batched frames: one write per request, one read per reply, no per-message
  allocation on the hot path. The probe measures round-trip latency
  (median/p95) so regressions are visible. A shared-memory ring is the
  next step if socketpair latency ever dominates; the frame format is
  transport-neutral so the swap does not change the guest surface.

## Model

- **Helper process.** The bridge host process forks; the child runs a second
  guest session (its own dyld load, class registry, and heap) for one
  service IPA. Fork keeps the same bridge binary and guest image; no exec,
  which is what Android permits an app process to do unrooted.
- **Service manifest.** Service name → service IPA path, registered by the
  host (`register_xpc_service`) or the `IOS_RUNTIME_XPC_SERVICES` manifest
  file (`name=path` lines). One helper per service name.
- **IPC transport.** Unix socketpair created before fork, carrying
  length-prefixed frames. The message shape follows Mach IPC semantics
  (behavior oracle: iDroid's ikernel IPC; implementation is ours):
  a port has one receive-right holder and counted send rights; each call
  allocates a reply port and the request carries its send-once right, so a
  reply can be sent exactly once. The header names the destination port,
  the reply port, a routine id (MIG convention: reply id = request id +
  100), the port sequence number, and the sender pid stamped at send time.
  Out-of-line bytes (string arguments and results) travel as descriptors
  after the header, the way MIG carries OOL data; integer arguments ride
  inline. Port names are per-process: name 1 is the service port (client
  holds the send right, helper holds the receive right), reply ports
  count up from 2. When the receive right dies (helper exit), queued
  messages are destroyed and sends fail with a dead-name error, which the
  guest sees as connection invalidation.
- **Lifecycle.** Spawn on prewarm or first connect; the child serves until
  the socket closes, then exits. Idle exit and crash restart are manager
  policy added with real services; the slice keeps serve-until-EOF.
- **Android constraint.** Android 12+ caps an app at 32 child processes
  (liftable in Developer options). XPC services and app extensions need
  1-3 helpers, inside the unrooted budget. asoft's full-iOS route needs
  ~250 processes and the lifted limit; per-app helpers do not.

## What moves out, what stays

- Moves out: XPC services, app extensions, and any guest work iOS isolates
  (share extensions, widgets, notification service extensions).
- Stays in the main process: display, input, and the window mirror. The
  main process owns the frame; helpers never touch it.

## Guest surface

`NSXPCConnection` / `NSXPCInterface` / `NSXPCListener` as guest classes
(GuestFoundation slice; production home is the guest Foundation overlay).
The connection's proxy is a guest object whose unknown selectors the host
forwards over the channel: integer arguments in, integer or string result
back, reply block invoked in the caller's process when the selector ends in
`withReply:`. The listener's exported object is ordinary guest code in the
service process; the host dispatches each request onto it and returns its
result. One bridge C function (`_IOSGuestXPCBridge`, index 668) carries the
ops: prewarm, connect, call, listen, serve.

## Slice limits

One service, one interface, synchronous reply. Integer arguments and
integer/string results only; no object-graph serialization (NSCoding over
the wire), no launchd, no extension UI, no entitlement checks. Those land
with the first real service that needs them.
