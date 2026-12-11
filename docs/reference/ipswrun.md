# ipswrun — reference notes (oracle)

Source: https://github.com/KishanBagaria/ipswrun (MIT, Go, created
2026-11-18). Checked 2026-12-10 at the repo README and recent commits.

## What it is

Runs an arm64 Mach-O binary against the real system libraries of macOS
11+, iOS/tvOS 14+, visionOS, or watchOS 26+, fetching only the needed
parts of Apple's IPSW/OTA (150-600 MB per release, cached after first
fetch). Native execution via Hypervisor.framework on Apple silicon,
Unicorn fallback elsewhere; prebuilt binaries include linux-arm64.
The kernel side is emulated in the tool: launchd job semantics
(keep-alive by path, coalition ownership across exec), mach_vm_map
tags and purgeable memory, mach_vm_region share modes, WindowServer
drawing over a paravirtual GPU with screenshot capture.

## Why it matters here

Our registry marks every API real / stub / missing, but "real" is
judged against documented semantics. ipswrun is a behavior oracle: the
same probe binary runs against genuine iOS 14.0 and 18.7.12 libraries
and prints what the real framework returns. That gives our probe gates
an expected-output source for Foundation/UIKit semantics instead of
hand-written expectations, and settles version-difference questions
(the guest surface spans iOS 15-18) with evidence.

It is a development-time oracle only. Nothing fetched from an IPSW
ships in our APK; our implementations stay our own code written from
documented semantics and observed behavior.

## What transfers

1. **Oracle probe harness.** Run small guest probes under ipswrun
   (iOS 18.7.12) to capture expected outputs for registry entries,
   then diff our runtime's answers against them. Slice:
   `verify/oracle-probes`.
2. **Partial-fetch technique.** Range-fetching only the dyld cache
   parts a binary needs, rather than whole images — the same shape as
   our prebound guest image packaging, from the fetch side.
3. **Kernel-semantics details** worth matching where our HLE covers
   them: mach_vm_map tag/purgeable behavior, launchd coalition
   ownership surviving exec.

## Round 10 update (2026-12-10): port-set rotation, launchd re-arm

Source: ipswrun commits 02aee0a and e41ed9f (MIT; behavior oracle,
no code copied).

1. **Mach port-set receive rotates the port.** A kevent that
   receives a message through a port set moves that port to the
   back of the set's line, because the kernel's machport filter
   receives by the same routine as a direct receive
   (`filt_machportprocess`, read from source there, not measured
   of a kevent). Semantics for our kqueue/Mach layer: port sets
   are fair round-robin queues under load, not priority to the
   first ready member; a busy port cannot starve its set-mates.
   Slice: `verify/mach-portset-rotation`.
2. **launchd job monitors re-arm after every notification.**
   Routine 1002: `OSLaunchdJob` sends it each time it has been
   told of its job — job handle, a send right to the monitor
   port, and a send-once right for the next report. The routine
   is answered by nothing except keeping those rights with the
   job; an unimplemented 1002 broke runningboardd's connection
   to launchd from the first job that ended. Semantics for our
   XPC/launchd surface: monitor subscriptions are one-shot and
   must be re-armed by the client; the server side must accept
   the re-arm silently and keep the send-once right for the
   next job-state report. Folded into the same slice's probe
   expectations.

## Round 25 update (2026-12-11): extension endpoint ports go to the manager only

Source: ipswrun 27a6d68 + ee47b95 (MIT, oracle).

- launchd routine 712 (a job's attributes by pid) answers an
  extension's endpoints as dictionaries: XPCServiceEndpointName,
  XPCServiceEndpointActive (the service's provider is the target
  and active), XPCServiceEndpointNeedsActivation true,
  XPCServiceEndpointNonLaunching false, XPCServiceEndpointEvent
  false. Event streams the target asked for appear as separate
  endpoint entries.
- XPCServiceEndpointPort (a send right to the service) is added
  only when the asker is the extension's manager: entitlement
  com.apple.private.xpc.launchd.job-manager equal to the
  _ManagedBy name (com.apple.runningboard for every extension
  taken). Routine 1009 (attributes by handle) passes no asker
  and never carries ports.
- Why it matters: runningboardd builds its launch answer from
  the named endpoints that have a port
  (-[RBLaunchdProperties _parseEndpoints:withAdditionalProperties:]
  leaves out a portless endpoint), and the host creates its
  connection from that port (xpc_endpoint_create_bs_from_port).
  A portless answer made every host report "Failed to get XPC
  endpoint" for an extension that was running.
- Evidence level: non-manager portlessness measured natively
  (macOS 27.2, wallpaper extension); the manager-side answer is
  read from runningboardd's handling code, not measured. Treat
  the manager rule as code-read, the non-manager rule as
  measured.
- Our gap: darwin-kernel launchd.rs has the service registry
  and job monitors (1001/1002) but no extension endpoint model
  and no manager gating. Adoption: verify/extension-endpoints.

## Round 27 update (2026-12-11): service-bundle endpoint answer (b7fff80)

- launchd routine 712 must answer for a framework service bundle's
  process (ViewBridgeAuxiliary, started by a login): an XPC bundle
  named as its bundle, service type 5, adaptive, with its bundle's
  version or 1.0.0. No answer stopped the request, broke
  runningboardd's launchd connection for good, and no app extension
  launched after it. Measured natively (macOS 27.2).
- Folded into extension-endpoint expectations: routine 712 answers
  cover service-bundle processes, not only extension jobs. No
  separate slice; the verify/extension-endpoints slice's guest MIG
  712/1009 dispatch wiring carries this case.
