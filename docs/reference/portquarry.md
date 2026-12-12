# PortQuarry (atomsprout/portquarry) — oracle notes

Checked 2026-12-10 at the primary repo: README, `docs/performance-plan.md`,
`docs/interpreter.md`, `docs/ios6-network-games.md`. Apache-2.0. Pushed
2026-12-10.

## What it is

The original iPhone 4 iOS 6.0 userland running on modern iPhone/iPad and
Android. Shared Rust session, ARMv7 interpreter plus an AArch64 JIT for hot
blocks, and a Darwin compatibility layer in Rust. Eleven games reached
gameplay on iPhone 14 and Pixel 6; Safari loaded example.com on both.

## Route assessment for us

The CPU route does not transfer: we execute modern arm64 guest code
natively, they interpret/JIT ARMv7. The performance engineering around
the guest does transfer, because our frame cost has the same shape:
guest QuartzCore/UIKit work dominates, presentation adds a refresh of
latency if done naively.

## Transferable semantics

### Presentation latency (performance-plan stage 4, shipped in 0.5.17)

- Fire the guest's vsync when a layer-tree commit arrives and the next
  vsync is more than 2 ms away, at most once every 8 ms. A free-running
  60 Hz timer adds 8 ms average delay on its own.
- Present from the guest's thread: set the frame on a layer of its own and
  flush the transaction there. Routing through the host main thread
  (`layer.contents` set on main) costs about one more display refresh.
- Measured: drag start to first moving frame fell from about 64 ms to
  about 25 ms in the Settings list on iPhone 14.
- Predicted touches deliberately rejected: an overshooting predicted
  position can reverse the velocity the guest measures at finger lift,
  flinging the list the wrong way. Recorded: do not feed predicted
  touches into our gesture path.
- Adopted as slice `verify/commit-vsync`: commit-triggered vsync with
  the 2 ms/8 ms rule and direct present from the guest render thread,
  probe-measured commit-to-present latency.

### Frame measurement discipline (stage 0)

- Per-frame breakdown recorded in diagnostics: guest instructions, time
  interpreting, time in native routines, time waiting; guest-thread CPU
  time at every new frame; touch-timestamp to on-screen frame time.
- Every optimization stage ends with the same scripted drags on physical
  phones; gains are stated as measured frame CPU time, not estimates.
- Our analog: the speed slice should record commit-to-present and
  touch-to-frame per frame in the probe, and report deltas on the same
  scripted scroll.

### Where frame time goes (measured, iPhone 14 interpreter)

- 84% of guest instructions in the QuartzCore render server; UIKit,
  CoreFoundation and the ObjC runtime together about 10%.
- Largest groups: `CA::Render::Updater::prepare_layer` ~14%, polygon
  pipeline ~19%, `emit_quad` family ~11%, `CA::Shape` set ops ~6%.
- Native routines replacing whole render-server functions below
  `draw_elements`, each verified by running guest and native from the
  same state and comparing registers/flags/memory (`PQ_NATIVE_CHECK=1`),
  cut a Settings frame from 1.34M to 883K interpreted instructions.
- Our analog: our guest QuartzCore is ours already, so the lesson is the
  verification pattern — any fast path we add under a guest-visible
  function gets a same-state differential check against the slow path,
  comparing only state live at the hand-off point. And `prepare_layer`
  equivalents (layer-tree diff/prepare) are where to profile first.

### Skip intermediate frames while busy (0.2.5)

0.2.5 sped up two CoreGraphics bitmap routines and skipped intermediate
frames while Settings was busy; reaching General got faster on both
phones. Coalescing: when the guest is behind, drop stale intermediate
frames and present the newest commit, rather than queueing every frame.
Fold into commit-vsync probe expectations.

### Guest network (docs/ios6-network-games.md)

Guest uses the host's network; Wi-Fi settings show a virtual connection.
Safari loaded https://example.com on both devices. Shape matches our
network gap: present a virtual interface state to the guest, route
sockets to the host stack, no guest-side TLS of our own. Deferred: our
URLSession-over-host path (bitten notes) covers the same ground for
modern apps.

## Verdict

Real find. CPU route not applicable; presentation-latency semantics
adopted (commit-vsync slice), differential-check pattern and
frame-coalescing recorded for the speed and QuartzCore work.

## Round 11 update (2026-12-10): POSIX named semaphores (#54, v0.5.30)

`sem_t` is a descriptor naming a Mach semaphore. Semantics worth
matching: name longer than 31 chars returns ENAMETOOLONG
(PSEMNAMLEN is 31); O_CREAT|O_EXCL on an existing name returns
EEXIST; open without O_CREAT on a missing name returns ENOENT;
`sem_unlink` removes the name and open descriptors keep the
semaphore alive; closing the descriptor releases the handle.

Audit against our darwin-kernel round5 `sem_open` found three
divergences, all guest-visible:

- Flag values: round5 tests SysV `IPC_EXCL` (0o2000 = 0x400);
  Darwin guests pass `O_EXCL` (0x800), so O_CREAT|O_EXCL on an
  existing name never raises EEXIST. `IPC_CREAT` (0o1000) equals
  Darwin `O_CREAT` (0x200) by coincidence.
- Unlink/reopen: round5 marks the semaphore unlinked but keeps
  it in the name map, so reopening the name returns the unlinked
  semaphore. POSIX: after unlink the name is gone — open without
  O_CREAT returns ENOENT, with O_CREAT creates a fresh semaphore
  while old handles keep the old one.
- Missing refusals: no ENAMETOOLONG past 31 chars, no EOVERFLOW
  when `sem_post` would exceed SEM_VALUE_MAX.

Adopted: verify/posix-semaphores slice — Darwin flag values,
unlink/reopen semantics, name limit, overflow refusal, and a
probe that a semaphore opened in one guest process is the same
semaphore in another (named semaphores are cross-process sync).

## Round 18 update (2026-12-11): system sounds and audio session answers (v0.5.34)

v0.5.34 fixes app audio end to end (6f00a42, 566d64e,
30100de). The failure mode is guest-visible and terminal:
games whose audio engine could not open quit back to the
Home screen. The semantics that fixed it:

- Created system sounds play. `AudioServicesCreateSystemSoundID`
  loads the app's own sound files (CAF, WAV, AIFF) and
  `AudioServicesPlaySystemSound` plays them.
- Completions are real. `AudioServicesAddSystemSoundCompletion`
  is kept, and each play schedules a one-shot run-loop timer
  on the run loop and mode the app gave (main run loop,
  default mode otherwise) that calls the completion when the
  sound ends. `RemoveSystemSoundCompletion` and
  `DisposeSystemSoundID` forget it.
- Route properties answer as a phone with nothing plugged
  in: `AudioSessionGetProperty` returns "Speaker" for
  AudioRoute ('rout') and an AudioRouteDescription ('crar')
  listing the built-in microphone as input and the speaker
  as output, built as CF objects on the caller's thread.
- The OpenAL device is kept when the host has none (a
  silent device that preserves timing) and the host device
  is shared when present; an audio session setup no longer
  stalls launch (about 9 s to about 2 s there).

Our audit: the AudioToolbox system-sound entry points
(`AudioServicesCreateSystemSoundID`, `...PlaySystemSound`,
`...DisposeSystemSoundID`) exist only as api-registry
entries. The avfoundation audio output is a PCM sink with
no file decoding, no SystemSoundID table, no completion,
and no route properties, so a guest that creates a system
sound gets a stub answer and silence.

Adopted: verify/system-sounds slice — WAV/AIFF/CAF PCM
decoding into the existing audio sink, a SystemSoundID
table (create, play, dispose), completion fired when the
sound ends, and the two route properties. Probe: synthetic
fixtures in each container measuring decoded sample count,
rate, channels, and peak, plus completion timing at sound
end and dispose/unknown-ID refusals.

## Round 29 update (2026-12-11)

- Guest network state visible and live (v0.5.37): the config
  store serves en0 IPv4 state, the primary interface and the
  AirPort entry and notifies watchers, so the guest sees a
  joined Wi-Fi network with full signal instead of searching;
  SCNetworkReachability finds the internet through Wi-Fi via
  a routing socket + SIOCGIFFLAGS for en0; toggling guest
  network access reaches the running guest at once (power/
  link events, store notifications, status bar follow in
  every process); with access off, app lookups/connections
  past loopback fail and are counted (daemons not counted,
  idle boot counts nothing) and the host hints once per
  launch. Our gap: network-stack publishes configd lo0/en0 +
  InterfaceNamer, but SCNetworkReachability is registry-only,
  with no joined-Wi-Fi state, no watcher notification, no
  live toggle. Deferred: network-state slice.

## Round 30 update (2026-12-11)

- Alpha-last window bitmaps (dd6ef70, v0.5.38): an app linked
  before iOS 6 gets a kCGImageAlphaPremultipliedLast |
  kCGBitmapByteOrder32Little context (red in the top byte of
  each word, alpha in the bottom). Reading every such bitmap
  as BGRA turned green purple and took red for alpha. Fix:
  read the context's bitmap info and rotate alpha-last words
  into ARGB. Folded into QuartzCore/UIKit bitmap
  expectations: bitmapInfo byte order and alpha position
  honored at context creation and window capture.

## Round 34 update (2026-12-11): v0.5.36–v0.5.38

- Duplicate frames halve fixed-step games (0.5.36): each
  frame reached the screen twice, so a game stepping once
  per refresh got every other refresh and ran at half speed
  while fps looked smooth. Present exactly once per guest
  frame. Ours: `FramePacer` CommitVsync consumes the pending
  commit on `begin_present`, and damage-present skips
  unchanged copies; the surface-wiring stage must keep the
  presented sequence monotonic and never re-present a seq
  (link-only fires included).
- AudioQueue offline rendering is the compressed-music path
  (0.5.37): FMOD decodes music through
  `AudioQueueOfflineRender`, pulling decoded frames at the
  guest's pace with no realtime clock; effects and music
  share one output (0.5.36). Ours: the AudioQueue symbols
  are registry entries only. Adopted as
  `verify/audioqueue-offline`.
- Intro movies run for their length and complete even when
  frames are not displayed (0.5.37): completion is
  duration-driven, independent of frame display. Folded
  into mp4-playback expectations.
- Guest `idleTimerDisabled` keeps the host screen on
  (0.5.37). Ours: registry entry only, no
  `FLAG_KEEP_SCREEN_ON` wiring. Deferred: keep-screen-on
  slice.
- Alpha-last window bitmaps (dd6ef70): recorded in the
  round 30 update above.
- Removing an app deletes its per-app data folder (0.5.35):
  saves, settings, and caches go with the app. Folded into
  launcher lifecycle expectations.

### Round 36 update (2026-12-12, 85a3bc0)

Always-on crash record (Apache-2.0). Diagnostics/Crashes
holds what the runtime was doing at the crash: for a fatal
signal the fault address, registers and return addresses;
for a runtime panic its message and backtrace; for an
uncaught exception its stack. The next launch offers to
share the report, and Export Log includes it. A launch the
system ended without a signal leaves its notes in
previous.txt, so a silent kill still leaves evidence.

Our runtime has startup breadcrumbs and a diagnostics card
naming stage and signal, but no persisted guest crash
record with fault address/registers/return addresses, no
previous-launch notes, and no next-launch surfacing.
Adoption: verify/crash-record.

### Round 37 update (2026-12-12): status reports what guests played

Source: atomsprout/portquarry eb393a5 (Apache-2.0).

Device-check status.json gains audio_played and audio_output.
audio_played counts, per audio path, the events and how many
carried sound: system sounds, OpenAL plays, AudioQueue
buffers, AudioQueue buffers played, RemoteIO slices, offline
renders. Paths with nothing are omitted. audio_output carries
the route and volume. Recording turns on at the first summary
call; the summary drains the event record into running totals.
Purpose stated there: a phone check can confirm sound without
anyone listening.

Our adoption: verify/audio-played-summary. Per-path event and
audible counters in avfoundation, fed by the existing
system-sound decoders, the AudioQueue paths (offline render
landed in verify/audioqueue-offline), and the guest PCM output
path; audible = nonzero samples in the buffer. Surface the
summary plus output route/volume in the diagnostics card so
the on-device audio check is evidence, not a listening test.
Probe: silent buffers count as events but not audible; audible
buffers count in both; empty paths omitted.

### Round 42 update (2026-12-12): crash-note audio-path summary

Source: atomsprout/portquarry e7a3110 (v0.6.0), Apache-2.0.
Verified at the commit (DiagnosticLog.java, CrashRecord.swift,
mobile/src/jni.rs, runtime `audio_summary()`).

The crash record's periodic sampled note (phase, fps, memory) ends
with what guest apps have played, by audio path:
`sound played: AudioQueue buffers 30 (30 audible), …`, or `none`
when nothing played. Counters are cumulative since the first call
and separate buffers rendered from buffers audible, so an exported
log from a reporter with a silent game shows whether the game asked
for sound at all and through which path, versus sound produced but
lost on the way out (#67: Sonic 1 silent, Minecraft PE audible —
the distinction decided where to look).

Our state after rounds 36-37: verify/crash-record persists fault
and panic records with previous-launch notes, and
verify/audio-played-summary counts played/audible events per path
for the diagnostics card, but the crash record itself carries no
audio line. Adopted: verify/audio-path-summary (the sampled audio
note rides in the crash record, panic record, signal record, and
previous-launch notes, fed by a non-draining peek at the
audio-played counters).

### Round 50 update (2026-12-12): thread exception ports, loopback listeners

Source: atomsprout/portquarry 6da3e2f, Apache-2.0. Verified at
the commit (runtime/src/mach/exception.rs, network.rs, bsd.rs).
Oracle semantics only; no code copied.

Thread Mach exception handlers. A thread registers an
EXC_BAD_ACCESS port (mask 1<<1, EXCEPTION_DEFAULT behavior,
flavor recorded); setting port 0 clears it, a non-default
behavior or a port without a send right / reply queue is
KERN_INVALID_ARGUMENT. On a fault the kernel-side raises
exception_raise (MIG 2401) to that port carrying send rights
for the faulting thread and the task, code 1 (invalid address)
or 2 (protection failure), and the fault address as subcode.
If the handler queue is at its limit the raise is refused and
the fault stays fatal. The handler's reply resumes the
faulting thread, so a guest that probes a protected page on
purpose (Adobe AIR in Super Hexagon there) survives its own
fault. get_exception_ports answers a fixed 32-descriptor array
with only the masked-in handler present.

Our state: crates/darwin-kernel/src/exceptions.rs is task-level
only — one handler per exception type, Handled/Forward, guest
handler on a fresh stack. No thread ports, no mask/behavior/
flavor validation, no queue limit, no resume disposition.
Adopted: verify/thread-exception-ports.

Loopback-only real TCP listeners. listen/accept are allowed
only for stream AF_INET/AF_INET6 sockets already bound to a
loopback address: an unbound socket would listen on every
interface, so it is refused EOPNOTSUPP, as are local
(AF_UNIX) sockets. accept writes the peer sockaddr and the
accepted socket inherits the listener's status flags.
Separately, read() larger than 1 MiB copies in bounded chunks
so one call reaches EOF; a count above i32::MAX is EINVAL.

Our state: SocketTable (darwin-kernel round2) is in-memory
mock only — accept returns the peer's own fd, nothing reaches
host TCP, and there is no chunked large-read path. Adopted:
verify/loopback-listen (real host TCP gated to loopback-bound
stream sockets, typed refusals otherwise, chunked >1 MiB read).
