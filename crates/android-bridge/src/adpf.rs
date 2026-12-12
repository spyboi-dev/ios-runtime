//! ADPF work-duration hints (Android Dynamic Performance
//! Framework, Android 13+) for the frame threads.
//!
//! After >50 ms idle the SoC governor drops CPU/GPU clocks
//! to the floor; the first swipe frames then pay the DVFS
//! ramp as 20-33 ms stalls. A hint session tells the
//! platform the target work duration per frame and the
//! actual duration of each frame, so clocks ramp ahead of
//! the work instead of behind it.
//!
//! `APerformanceHint_*` lives in `libandroid.so` and only
//! exists on Android 13+, so every symbol is resolved at
//! run time with `dlopen`/`dlsym`: the bridge library
//! still loads on Android 10, and on any host without the
//! API (x86_64 Linux tests included) resolution fails
//! clean and reporting is a no-op. `IOS_RUNTIME_ADPF=0`
//! disables hints and placement entirely.
//!
//! Eligible threads are the display-link/present thread
//! and the GPU service/submit/complete threads. Shader
//! compile workers are explicitly excluded: their work is
//! bursty, not frame-paced, and hinting it would hold
//! clocks up for background compilation. Eligible threads
//! are also pinned to the performance clusters (the
//! inherited affinity mask intersected with the perf mask,
//! so a cpuset restriction is never widened) at nice -8.

use std::ffi::c_void;
use std::sync::OnceLock;

/// Nice level for eligible frame threads.
pub const FRAME_THREAD_NICE: i32 = -8;
/// Requested rate assumed when the caller has none.
pub const DEFAULT_RATE_HZ: u32 = 120;

/// Which host thread is asking for hints/placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadRole {
    /// Display-link callbacks + present (render_frame).
    DisplayLink,
    /// GPU command service thread.
    GpuService,
    /// GPU submit thread.
    GpuSubmit,
    /// GPU completion thread.
    GpuComplete,
    /// Shader compilation worker: never hinted or pinned.
    ShaderCompile,
    /// Anything else: never hinted or pinned.
    Other,
}

impl ThreadRole {
    pub fn eligible(self) -> bool {
        matches!(
            self,
            ThreadRole::DisplayLink
                | ThreadRole::GpuService
                | ThreadRole::GpuSubmit
                | ThreadRole::GpuComplete
        )
    }
}

/// Target work duration for a requested frame rate.
/// 0 Hz means "no requested rate" and takes the 120 Hz
/// default; rates clamp to 1..=240.
pub fn target_ns_for_rate(rate_hz: u32) -> i64 {
    let hz = if rate_hz == 0 {
        DEFAULT_RATE_HZ
    } else {
        rate_hz.clamp(1, 240)
    };
    ((1_000_000_000u64 + hz as u64 / 2) / hz as u64) as i64
}

/// Target from a pacer period; a zero period takes the
/// 120 Hz default target.
pub fn target_ns_for_period(period_ns: u64) -> i64 {
    if period_ns == 0 {
        target_ns_for_rate(0)
    } else {
        period_ns as i64
    }
}

/// Performance-cluster mask from per-CPU max frequencies
/// (kHz, index = CPU id): CPUs at the top frequency are
/// the performance cluster. All-equal frequencies (a
/// homogeneous part) yield the full mask. CPUs >= 64 are
/// outside the mask width and ignored.
pub fn perf_mask_from_max_freqs(max_freqs_khz: &[u64]) -> u64 {
    let top = max_freqs_khz.iter().copied().max().unwrap_or(0);
    if top == 0 {
        return 0;
    }
    let mut mask = 0u64;
    for (cpu, &freq) in max_freqs_khz.iter().enumerate().take(64) {
        if freq == top {
            mask |= 1u64 << cpu;
        }
    }
    mask
}

/// Pin target: inherited mask intersected with the perf
/// mask. `None` when either side is empty or the
/// intersection is empty (keep the inherited mask; never
/// widen a cpuset restriction).
pub fn intersect_perf(inherited: u64, perf: u64) -> Option<u64> {
    let mask = inherited & perf;
    (mask != 0).then_some(mask)
}

/// Placement decision for one thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub mask: u64,
    pub nice: i32,
}

/// Placement for `role`: eligible roles pin to the
/// intersected perf mask at nice -8; shader-compile
/// workers and other threads get no placement.
pub fn placement_plan(role: ThreadRole, inherited: u64, perf: u64) -> Option<Placement> {
    if !role.eligible() {
        return None;
    }
    intersect_perf(inherited, perf).map(|mask| Placement {
        mask,
        nice: FRAME_THREAD_NICE,
    })
}

pub fn adpf_enabled() -> bool {
    !matches!(std::env::var("IOS_RUNTIME_ADPF"), Ok(v) if v == "0")
}

type GetManager = unsafe extern "C" fn() -> *mut c_void;
type CreateSession = unsafe extern "C" fn(*mut c_void, *const i32, usize, i64) -> *mut c_void;
type UpdateTarget = unsafe extern "C" fn(*mut c_void, i64) -> i32;
type ReportActual = unsafe extern "C" fn(*mut c_void, i64) -> i32;
type CloseSession = unsafe extern "C" fn(*mut c_void);

struct Api {
    get_manager: GetManager,
    create_session: CreateSession,
    update_target: UpdateTarget,
    report_actual: ReportActual,
    close_session: CloseSession,
}

/// Resolve `APerformanceHint_*` from libandroid.so once.
/// `None` on Android < 13, on non-Android hosts, or when
/// any required symbol is missing: callers fall back to
/// no hints, never to a load failure.
fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let lib = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        if lib.is_null() {
            return None;
        }
        // The handle is deliberately leaked: the resolved
        // function pointers must stay valid for the process.
        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                let p = libc::dlsym(lib, concat!($name, "\0").as_ptr() as *const libc::c_char);
                if p.is_null() {
                    return None;
                }
                std::mem::transmute::<*mut c_void, $ty>(p)
            }};
        }
        Some(Api {
            get_manager: sym!("APerformanceHint_getManager", GetManager),
            create_session: sym!("APerformanceHint_createSession", CreateSession),
            update_target: sym!("APerformanceHint_updateTargetWorkDuration", UpdateTarget),
            report_actual: sym!("APerformanceHint_reportActualWorkDuration", ReportActual),
            close_session: sym!("APerformanceHint_closeSession", CloseSession),
        })
    })
    .as_ref()
}

/// Whether the ADPF API resolved on this host.
pub fn api_available() -> bool {
    api().is_some()
}

/// One hint session over a set of thread ids.
pub struct HintSession {
    session: *mut c_void,
    target_ns: i64,
}

// The session handle is only used through &mut self.
unsafe impl Send for HintSession {}

impl HintSession {
    /// Create a session for `tids` at `target_ns`. `None`
    /// when the API is absent, hints are disabled, the
    /// role is ineligible (shader-compile workers), or the
    /// platform refuses the session.
    pub fn create(role: ThreadRole, tids: &[i32], target_ns: i64) -> Option<Self> {
        if !role.eligible() || tids.is_empty() || !adpf_enabled() {
            return None;
        }
        let api = api()?;
        let target_ns = target_ns.max(1);
        let session = unsafe {
            let manager = (api.get_manager)();
            if manager.is_null() {
                return None;
            }
            (api.create_session)(manager, tids.as_ptr(), tids.len(), target_ns)
        };
        if session.is_null() {
            return None;
        }
        Some(Self { session, target_ns })
    }

    pub fn target_ns(&self) -> i64 {
        self.target_ns
    }

    /// Update the target when the requested rate changes.
    pub fn update_target(&mut self, target_ns: i64) {
        let target_ns = target_ns.max(1);
        if target_ns == self.target_ns {
            return;
        }
        if let Some(api) = api() {
            unsafe { (api.update_target)(self.session, target_ns) };
            self.target_ns = target_ns;
        }
    }

    /// Report one frame's actual work duration.
    pub fn report_actual(&mut self, actual_ns: i64) {
        if let Some(api) = api() {
            unsafe { (api.report_actual)(self.session, actual_ns.max(1)) };
        }
    }
}

impl Drop for HintSession {
    fn drop(&mut self) {
        if let Some(api) = api() {
            unsafe { (api.close_session)(self.session) };
        }
    }
}

/// Current thread's kernel tid.
fn current_tid() -> i32 {
    unsafe { libc::syscall(libc::SYS_gettid) as i32 }
}

/// Inherited affinity mask of the current thread
/// (CPUs >= 64 truncated). 0 when unreadable.
#[cfg(target_os = "android")]
fn inherited_mask() -> u64 {
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        if libc::sched_getaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &mut set) != 0 {
            return 0;
        }
        let mut mask = 0u64;
        for cpu in 0..64 {
            if libc::CPU_ISSET(cpu, &set) {
                mask |= 1u64 << cpu;
            }
        }
        mask
    }
}

/// Perf mask from cpufreq sysfs; 0 when unreadable.
#[cfg(target_os = "android")]
fn perf_mask() -> u64 {
    let mut freqs = Vec::new();
    for cpu in 0..64 {
        let path = format!("/sys/devices/system/cpu/cpu{cpu}/cpufreq/cpuinfo_max_freq");
        match std::fs::read_to_string(&path) {
            Ok(text) => freqs.push(text.trim().parse::<u64>().unwrap_or(0)),
            Err(_) => break,
        }
    }
    perf_mask_from_max_freqs(&freqs)
}

/// Apply placement to the current thread (Android only;
/// best-effort: affinity/nice refusals keep the inherited
/// placement). Returns the plan that was attempted.
#[cfg(target_os = "android")]
fn apply_placement(role: ThreadRole) -> Option<Placement> {
    if !adpf_enabled() {
        return None;
    }
    let plan = placement_plan(role, inherited_mask(), perf_mask())?;
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        for cpu in 0..64 {
            if plan.mask & (1u64 << cpu) != 0 {
                libc::CPU_SET(cpu, &mut set);
            }
        }
        libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set);
        libc::setpriority(libc::PRIO_PROCESS, current_tid() as u32, plan.nice);
    }
    Some(plan)
}

thread_local! {
    /// Present-thread session state: created lazily on the
    /// first reported frame, `None` inside once resolution
    /// or creation has failed (no per-frame retry).
    static PRESENT_SESSION: std::cell::RefCell<Option<Option<HintSession>>> =
        const { std::cell::RefCell::new(None) };
}

/// Report one presented frame's work duration from the
/// display-link/present thread. First call creates the
/// session (and applies perf-cluster placement on
/// Android); later calls update the target when the
/// pacer period changes and report the actual duration.
/// No-op where the API is absent.
pub fn report_present_work(actual_ns: u64, period_ns: u64) {
    if !adpf_enabled() {
        return;
    }
    PRESENT_SESSION.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            #[cfg(target_os = "android")]
            apply_placement(ThreadRole::DisplayLink);
            *slot = Some(HintSession::create(
                ThreadRole::DisplayLink,
                &[current_tid()],
                target_ns_for_period(period_ns),
            ));
        }
        if let Some(Some(session)) = slot.as_mut() {
            session.update_target(target_ns_for_period(period_ns));
            session.report_actual(actual_ns as i64);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_math() {
        assert_eq!(target_ns_for_rate(120), 8_333_333);
        assert_eq!(target_ns_for_rate(60), 16_666_667);
        assert_eq!(target_ns_for_rate(90), 11_111_111);
        assert_eq!(target_ns_for_rate(0), 8_333_333); // 120 Hz default
        assert_eq!(target_ns_for_rate(1000), target_ns_for_rate(240));
        assert_eq!(target_ns_for_period(16_666_667), 16_666_667);
        assert_eq!(target_ns_for_period(0), 8_333_333);
    }

    #[test]
    fn mask_intersect() {
        // 4 little (cpu0-3) + 3 big (cpu4-6) + 1 prime (cpu7):
        // perf = prime only at top freq.
        let freqs = [1800, 1800, 1800, 1800, 2800, 2800, 2800, 3200];
        assert_eq!(perf_mask_from_max_freqs(&freqs), 0b1000_0000);
        // Big+prime share the top on some parts.
        let freqs = [1800, 1800, 1800, 1800, 3200, 3200, 3200, 3200];
        assert_eq!(perf_mask_from_max_freqs(&freqs), 0b1111_0000);
        assert_eq!(perf_mask_from_max_freqs(&[2000; 8]), 0xff);
        assert_eq!(perf_mask_from_max_freqs(&[]), 0);
        // Inherited cpuset is never widened.
        assert_eq!(intersect_perf(0b0000_1111, 0b1111_0000), None);
        assert_eq!(intersect_perf(0b1111_1111, 0b1111_0000), Some(0b1111_0000));
        assert_eq!(intersect_perf(0, 0xff), None);
        assert_eq!(intersect_perf(0xff, 0), None);
    }

    #[test]
    fn compile_workers_excluded() {
        for role in [
            ThreadRole::DisplayLink,
            ThreadRole::GpuService,
            ThreadRole::GpuSubmit,
            ThreadRole::GpuComplete,
        ] {
            assert!(role.eligible());
            assert_eq!(
                placement_plan(role, 0xff, 0xf0),
                Some(Placement {
                    mask: 0xf0,
                    nice: -8
                })
            );
        }
        for role in [ThreadRole::ShaderCompile, ThreadRole::Other] {
            assert!(!role.eligible());
            assert_eq!(placement_plan(role, 0xff, 0xf0), None);
            assert!(HintSession::create(role, &[1], target_ns_for_rate(120)).is_none());
        }
    }

    #[test]
    fn absent_api_falls_back_clean() {
        // Hosts without libandroid.so (x86_64 Linux CI):
        // resolution fails clean and every entry point is a
        // no-op rather than a load error.
        #[cfg(not(target_os = "android"))]
        {
            assert!(!api_available());
            assert!(HintSession::create(
                ThreadRole::DisplayLink,
                &[current_tid()],
                target_ns_for_rate(120)
            )
            .is_none());
            report_present_work(5_000_000, 8_333_333);
        }
    }
}
