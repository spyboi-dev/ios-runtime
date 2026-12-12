//! Jetsam shedding policy: memorystatus level + tiered kills.
//!
//! iOS answers memory pressure by killing low-priority
//! processes (memorystatus/jetsam). Without it, guest processes
//! accumulate until Android's low-memory killer takes the whole
//! host app, every guest process inside it included. This module
//! is the policy core: it owns the guest-visible memorystatus
//! level and decides, per tick, which guest processes to shed.
//! It does not own a process table or a kill mechanism; the
//! caller (the multiproc host) hands it a snapshot of guest
//! processes and a kill callback, and wires the level into
//! `kern.memorystatus_level` / `memorystatus_get_level`.
//!
//! Semantics (round 47 oracle, docs/reference/idroid.md):
//!
//! - The level is host available memory as a percentage
//!   0..=100, falling as pressure rises. A constant level lies
//!   to guests that cache-trim on it.
//! - The level is shared state read live by every guest
//!   process, not a value copied at fork: clones of
//!   [`SharedLevel`] all read the same cell.
//! - Shedding is tiered. On-demand extension processes
//!   (`.appex`) go first, below 12% available. Other non-core
//!   system daemons go only below 6% (severe). Core daemons
//!   are never shed. Foreground apps are never in the severe
//!   tier: severe is limited to system-daemon executable
//!   paths, no `.app/`.
//! - Shed extensions restart on demand, so a per-path respawn
//!   cooldown (20 s) prevents churn. A cooldown entry is
//!   recorded only after a successful kill, storage is sized
//!   past the worst burst (512 slots), and the per-tick kill
//!   budget doubles under severe pressure.
//! - The once-a-second sampling throttle claims its second
//!   only when actually taking the look; stamping on every
//!   poll lets process churn defer the check indefinitely,
//!   exactly when shedding matters.
//! - Core-daemon matching uses the full executable basename.
//!   `comm` truncates at 16 bytes and long-named core daemons
//!   silently miss the exemption.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

/// Available percent below which `.appex` extensions shed.
pub const EXTENSION_THRESHOLD: u8 = 12;
/// Available percent below which non-core system daemons shed
/// too, and the per-tick budget doubles.
pub const SEVERE_THRESHOLD: u8 = 6;
/// Seconds a shed path stays exempt from re-shedding, so an
/// on-demand restart is not killed again in a churn loop.
pub const RESPAWN_COOLDOWN_SECS: u64 = 20;
/// Cooldown entries kept, sized past the worst burst.
pub const COOLDOWN_CAPACITY: usize = 512;
/// Successful kills allowed per tick outside severe pressure.
/// Doubles below [`SEVERE_THRESHOLD`].
pub const DEFAULT_TICK_BUDGET: usize = 8;
/// Minimum seconds between host-memory samples.
pub const SAMPLE_INTERVAL_SECS: u64 = 1;

/// Core daemons, matched by full executable basename. These are
/// never shed: losing one takes the session with it. The list
/// is ours to extend as the guest system image grows; matching
/// is on the whole basename, never a 16-byte `comm` prefix, so
/// long names (`identityservicesd`, 17 bytes) still match.
pub const CORE_DAEMONS: &[&str] = &[
    "launchd",
    "backboardd",
    "SpringBoard",
    "mediaserverd",
    "coreaudiod",
    "configd",
    "powerd",
    "thermalmonitord",
    "wifid",
    "locationd",
    "identityservicesd",
    "sharingd",
    "rapportd",
    "nsurlsessiond",
    "mobileassetd",
    "com.apple.WebKit.Networking",
];

/// The two numbers the level is derived from, in KiB as
/// `/proc/meminfo` reports them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemInfo {
    pub total_kb: u64,
    pub available_kb: u64,
}

impl MemInfo {
    /// Available as a percentage of total, 0..=100. A zero
    /// total (unparseable host) reads as fully available rather
    /// than triggering a shed storm on no evidence.
    pub fn level_percent(&self) -> u8 {
        if self.total_kb == 0 {
            return 100;
        }
        let pct = self.available_kb.saturating_mul(100) / self.total_kb;
        pct.min(100) as u8
    }
}

/// Parse the `/proc/meminfo` shape: `Name:   12345 kB` lines.
/// `MemAvailable` is the figure the kernel itself estimates as
/// available for new allocations; hosts without it fall back to
/// `MemFree`. Returns `None` when neither total nor an
/// available figure is present. Injectable: tests feed fake
/// text, the host feeds the real file.
pub fn parse_meminfo(text: &str) -> Option<MemInfo> {
    let mut total = None;
    let mut available = None;
    let mut free = None;
    for line in text.lines() {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        let value = rest
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<u64>().ok());
        match (name, value) {
            ("MemTotal", Some(v)) => total = Some(v),
            ("MemAvailable", Some(v)) => available = Some(v),
            ("MemFree", Some(v)) => free = Some(v),
            _ => {}
        }
    }
    Some(MemInfo {
        total_kb: total?,
        available_kb: available.or(free)?,
    })
}

/// Read the host's `/proc/meminfo`. `None` off Linux/Android or
/// when the file does not parse; the caller keeps the last
/// level instead of inventing one.
pub fn host_meminfo() -> Option<MemInfo> {
    parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

/// The shared memorystatus level. Every clone reads the same
/// cell live, so a guest process forked before pressure rose
/// still sees the level fall; nothing is copied at fork.
#[derive(Debug, Clone)]
pub struct SharedLevel {
    cell: Arc<AtomicU8>,
}

impl Default for SharedLevel {
    fn default() -> Self {
        Self::new(100)
    }
}

impl SharedLevel {
    pub fn new(level: u8) -> Self {
        Self {
            cell: Arc::new(AtomicU8::new(level.min(100))),
        }
    }

    /// `memorystatus_get_level`: the current level, read live.
    pub fn get_level(&self) -> u8 {
        self.cell.load(Ordering::Relaxed)
    }

    pub fn set_level(&self, level: u8) {
        self.cell.store(level.min(100), Ordering::Relaxed);
    }

    /// Fold one host sample into the level. Returns the new
    /// level.
    pub fn update_from(&self, info: MemInfo) -> u8 {
        let level = info.level_percent();
        self.set_level(level);
        level
    }

    /// Sample the host and fold it in. Returns the new level,
    /// or `None` (level unchanged) when the host has no
    /// readable meminfo.
    pub fn sample_host(&self) -> Option<u8> {
        Some(self.update_from(host_meminfo()?))
    }
}

/// Where a guest process sits in the shed order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShedTier {
    /// On-demand app extension (`.appex`): sheds first.
    Extension,
    /// Non-core system daemon: sheds only when severe.
    SystemDaemon,
    /// Core daemon: never shed.
    CoreDaemon,
    /// Foreground app (`.app/`): never shed by this policy.
    ForegroundApp,
    /// Anything else (unknown path shape): not shed. Shedding
    /// what we cannot classify risks the session for no gain.
    Other,
}

impl ShedTier {
    /// Whether this tier sheds at `level` percent available.
    pub fn sheds_at(&self, level: u8) -> bool {
        match self {
            ShedTier::Extension => level < EXTENSION_THRESHOLD,
            ShedTier::SystemDaemon => level < SEVERE_THRESHOLD,
            ShedTier::CoreDaemon | ShedTier::ForegroundApp | ShedTier::Other => false,
        }
    }
}

/// The full executable basename of a path: everything after
/// the last `/`. Never truncated; `comm`'s 16-byte cut is the
/// bug this avoids.
pub fn executable_basename(exe_path: &str) -> &str {
    exe_path.rsplit('/').next().unwrap_or(exe_path)
}

/// Classify a guest process by its executable path.
///
/// Order matters: an extension lives inside its host app
/// (`.../Foo.app/PlugIns/Bar.appex/Bar`), so `.appex` is
/// checked before `.app/`; a core basename wins over both, so
/// a core daemon is exempt wherever it is installed. The
/// severe tier is limited to system-daemon paths
/// (`/System/`, `/usr/libexec/`, `/usr/sbin/`, `/sbin/`) with
/// no `.app/` anywhere in the path.
pub fn classify(exe_path: &str) -> ShedTier {
    if CORE_DAEMONS.contains(&executable_basename(exe_path)) {
        return ShedTier::CoreDaemon;
    }
    if exe_path.contains(".appex/") || exe_path.ends_with(".appex") {
        return ShedTier::Extension;
    }
    if exe_path.contains(".app/") || exe_path.ends_with(".app") {
        return ShedTier::ForegroundApp;
    }
    const SYSTEM_PREFIXES: &[&str] = &[
        "/System/",
        "/usr/libexec/",
        "/usr/sbin/",
        "/sbin/",
        "/usr/bin/",
    ];
    if SYSTEM_PREFIXES.iter().any(|p| exe_path.starts_with(p)) {
        return ShedTier::SystemDaemon;
    }
    ShedTier::Other
}

/// One guest process in the caller's snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestProcess {
    pub pid: i32,
    /// Full executable path; classification and the respawn
    /// cooldown key on it.
    pub exe_path: String,
    /// Resident size, KiB. Within a tier, larger processes
    /// shed first: the point is freeing memory. Zero when the
    /// caller does not track it; order then stays as given.
    pub rss_kb: u64,
}

impl GuestProcess {
    pub fn new(pid: i32, exe_path: impl Into<String>) -> Self {
        Self {
            pid,
            exe_path: exe_path.into(),
            rss_kb: 0,
        }
    }

    pub fn with_rss(pid: i32, exe_path: impl Into<String>, rss_kb: u64) -> Self {
        Self {
            pid,
            exe_path: exe_path.into(),
            rss_kb,
        }
    }

    pub fn tier(&self) -> ShedTier {
        classify(&self.exe_path)
    }
}

/// What one tick did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickReport {
    /// Level the tick decided at.
    pub level: u8,
    /// Successful-kill budget the tick ran under (doubled when
    /// severe).
    pub budget: usize,
    /// Processes actually killed, in kill order.
    pub killed: Vec<GuestProcess>,
    /// Candidates the kill callback refused (already gone, or
    /// the host said no). No cooldown is recorded for these.
    pub kill_failed: Vec<GuestProcess>,
}

/// The jetsam policy: shared level, respawn cooldowns, tick
/// budget, sample throttle.
#[derive(Debug)]
pub struct JetsamPolicy {
    level: SharedLevel,
    /// Exe path -> second of its last successful shed.
    cooldowns: HashMap<String, u64>,
    tick_budget: usize,
    /// Second of the last claimed sample; `None` until the
    /// first look is actually taken.
    last_sample_secs: Option<u64>,
}

impl Default for JetsamPolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl JetsamPolicy {
    pub fn new() -> Self {
        Self {
            level: SharedLevel::default(),
            cooldowns: HashMap::new(),
            tick_budget: DEFAULT_TICK_BUDGET,
            last_sample_secs: None,
        }
    }

    /// The shared level handle to hand to guest processes and
    /// the sysctl surface. Clones read live.
    pub fn level_handle(&self) -> SharedLevel {
        self.level.clone()
    }

    /// `memorystatus_get_level`.
    pub fn memorystatus_get_level(&self) -> u8 {
        self.level.get_level()
    }

    pub fn set_tick_budget(&mut self, budget: usize) {
        self.tick_budget = budget;
    }

    /// Budget at a level: doubled under severe pressure.
    pub fn budget_at(&self, level: u8) -> usize {
        if level < SEVERE_THRESHOLD {
            self.tick_budget.saturating_mul(2)
        } else {
            self.tick_budget
        }
    }

    /// Whether a sample is due at `now_secs`. Pure check:
    /// asking does not claim the second, so polling cannot
    /// defer the look.
    pub fn sample_due(&self, now_secs: u64) -> bool {
        match self.last_sample_secs {
            None => true,
            Some(last) => now_secs >= last.saturating_add(SAMPLE_INTERVAL_SECS),
        }
    }

    /// Claim this second's sample. Returns true (and stamps)
    /// only when actually taking the look; a caller that polls
    /// and decides not to sample must not call this.
    pub fn claim_sample(&mut self, now_secs: u64) -> bool {
        if self.sample_due(now_secs) {
            self.last_sample_secs = Some(now_secs);
            true
        } else {
            false
        }
    }

    /// Whether `exe_path` is inside its respawn cooldown at
    /// `now_secs`: shed less than 20 s ago.
    pub fn in_cooldown(&self, exe_path: &str, now_secs: u64) -> bool {
        match self.cooldowns.get(exe_path) {
            Some(&shed_at) => now_secs < shed_at.saturating_add(RESPAWN_COOLDOWN_SECS),
            None => false,
        }
    }

    /// Candidates to shed at `level`, in kill order: extensions
    /// before daemons, larger resident size first within a
    /// tier, input order otherwise. Cooldown paths are left
    /// out. The list is not budget-trimmed; [`Self::tick`]
    /// applies the budget as kills succeed.
    pub fn candidates(
        &self,
        level: u8,
        processes: &[GuestProcess],
        now_secs: u64,
    ) -> Vec<GuestProcess> {
        let mut picked: Vec<(usize, GuestProcess)> = processes
            .iter()
            .enumerate()
            .filter(|(_, p)| p.tier().sheds_at(level))
            .filter(|(_, p)| !self.in_cooldown(&p.exe_path, now_secs))
            .map(|(i, p)| (i, p.clone()))
            .collect();
        picked.sort_by(|(ia, a), (ib, b)| {
            let tier_rank = |t: ShedTier| match t {
                ShedTier::Extension => 0,
                ShedTier::SystemDaemon => 1,
                _ => 2,
            };
            tier_rank(a.tier())
                .cmp(&tier_rank(b.tier()))
                .then(b.rss_kb.cmp(&a.rss_kb))
                .then(ia.cmp(ib))
        });
        picked.into_iter().map(|(_, p)| p).collect()
    }

    /// One shedding tick at the current shared level. `kill`
    /// returns true when the process actually died; only then
    /// is the path's cooldown recorded and the budget spent.
    /// A failed kill spends neither and the tick moves on to
    /// the next candidate, so one stuck process cannot block
    /// the rest.
    pub fn tick(
        &mut self,
        processes: &[GuestProcess],
        now_secs: u64,
        mut kill: impl FnMut(&GuestProcess) -> bool,
    ) -> TickReport {
        let level = self.level.get_level();
        let budget = self.budget_at(level);
        let mut report = TickReport {
            level,
            budget,
            killed: Vec::new(),
            kill_failed: Vec::new(),
        };
        for candidate in self.candidates(level, processes, now_secs) {
            if report.killed.len() >= budget {
                break;
            }
            if kill(&candidate) {
                self.record_cooldown(&candidate.exe_path, now_secs);
                report.killed.push(candidate);
            } else {
                report.kill_failed.push(candidate);
            }
        }
        report
    }

    fn record_cooldown(&mut self, exe_path: &str, now_secs: u64) {
        if !self.cooldowns.contains_key(exe_path) && self.cooldowns.len() >= COOLDOWN_CAPACITY {
            // Sized past the worst burst; if a burst still
            // overflows it, the oldest entry goes first.
            if let Some(oldest) = self
                .cooldowns
                .iter()
                .min_by_key(|(_, &at)| at)
                .map(|(path, _)| path.clone())
            {
                self.cooldowns.remove(&oldest);
            }
        }
        self.cooldowns.insert(exe_path.to_string(), now_secs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meminfo(total_kb: u64, available_kb: u64) -> String {
        format!(
            "MemTotal:       {total_kb} kB\n\
             MemFree:         123456 kB\n\
             MemAvailable:   {available_kb} kB\n\
             Buffers:          54321 kB\n"
        )
    }

    fn table() -> Vec<GuestProcess> {
        vec![
            GuestProcess::new(
                101,
                "/private/var/containers/Bundle/Application/X/Foo.app/PlugIns/Share.appex/Share",
            ),
            GuestProcess::new(102, "/usr/libexec/routined"),
            // 17-byte basename: comm would truncate this to
            // "identityservices" and miss the core exemption.
            GuestProcess::new(103, "/usr/libexec/identityservicesd"),
            GuestProcess::new(
                104,
                "/private/var/containers/Bundle/Application/X/Foo.app/Foo",
            ),
            GuestProcess::new(
                105,
                "/System/Library/CoreServices/SpringBoard.app/SpringBoard",
            ),
        ]
    }

    fn killed_pids(report: &TickReport) -> Vec<i32> {
        report.killed.iter().map(|p| p.pid).collect()
    }

    #[test]
    fn level_falls_with_pressure_and_is_read_live() {
        let policy = JetsamPolicy::new();
        // A handle handed out before pressure rose, as a forked
        // guest would hold: it must read the live cell, not a
        // fork-time copy.
        let guest_handle = policy.level_handle();

        let calm = parse_meminfo(&meminfo(8_000_000, 4_000_000)).unwrap();
        policy.level_handle().update_from(calm);
        assert_eq!(guest_handle.get_level(), 50);
        assert_eq!(policy.memorystatus_get_level(), 50);

        let pressured = parse_meminfo(&meminfo(8_000_000, 400_000)).unwrap();
        policy.level_handle().update_from(pressured);
        assert_eq!(guest_handle.get_level(), 5);
        assert_eq!(policy.memorystatus_get_level(), 5);

        // MemFree fallback and junk tolerance.
        let no_available =
            parse_meminfo("MemTotal: 1000 kB\nMemFree: 250 kB\nHugePages_Total: 0\n").unwrap();
        assert_eq!(no_available.level_percent(), 25);
        assert_eq!(parse_meminfo("not meminfo\n"), None);
        // Over-reporting available clamps at 100.
        assert_eq!(
            MemInfo {
                total_kb: 100,
                available_kb: 250
            }
            .level_percent(),
            100
        );
    }

    #[test]
    fn appex_sheds_at_11_daemons_do_not() {
        let mut policy = JetsamPolicy::new();
        policy.level_handle().set_level(11);
        let report = policy.tick(&table(), 1_000, |_| true);
        assert_eq!(report.level, 11);
        assert_eq!(killed_pids(&report), vec![101]);

        // At the threshold itself nothing sheds: below 12, not
        // at 12.
        let mut policy = JetsamPolicy::new();
        policy.level_handle().set_level(12);
        let report = policy.tick(&table(), 1_000, |_| true);
        assert!(report.killed.is_empty());
    }

    #[test]
    fn daemons_shed_at_5_core_and_foreground_never() {
        let mut policy = JetsamPolicy::new();
        policy.level_handle().set_level(5);
        let report = policy.tick(&table(), 1_000, |_| true);
        // Extension first, then the non-core daemon. The
        // long-basename core daemon (103), the foreground app
        // (104), and SpringBoard (105) survive severe.
        assert_eq!(killed_pids(&report), vec![101, 102]);

        // Even at zero available they survive.
        let mut policy = JetsamPolicy::new();
        policy.level_handle().set_level(0);
        let report = policy.tick(&table(), 1_000, |_| true);
        assert_eq!(killed_pids(&report), vec![101, 102]);
    }

    #[test]
    fn classification_uses_full_basename_and_path_shape() {
        assert_eq!(
            classify("/usr/libexec/identityservicesd"),
            ShedTier::CoreDaemon
        );
        assert_eq!(
            executable_basename("/usr/libexec/identityservicesd").len(),
            17
        );
        // A daemon whose name merely starts with a core name is
        // not core: full-basename match, not prefix.
        assert_eq!(
            classify("/usr/libexec/identityservicesd-helper"),
            ShedTier::SystemDaemon
        );
        // Extension inside its host app is an extension, not a
        // foreground app.
        assert_eq!(
            classify("/x/Foo.app/PlugIns/Bar.appex/Bar"),
            ShedTier::Extension
        );
        assert_eq!(classify("/x/Foo.app/Foo"), ShedTier::ForegroundApp);
        assert_eq!(classify("/usr/libexec/routined"), ShedTier::SystemDaemon);
        assert_eq!(classify("/private/var/tmp/mystery"), ShedTier::Other);
    }

    #[test]
    fn cooldown_blocks_respawn_churn_for_20s() {
        let mut policy = JetsamPolicy::new();
        policy.level_handle().set_level(11);
        let report = policy.tick(&table(), 1_000, |_| true);
        assert_eq!(killed_pids(&report), vec![101]);

        // The extension restarted on demand (new pid, same
        // path): inside 20 s it is not shed again.
        let mut respawned = table();
        respawned[0].pid = 201;
        let report = policy.tick(&respawned, 1_019, |_| true);
        assert!(report.killed.is_empty());

        // At 20 s the cooldown has run out.
        let report = policy.tick(&respawned, 1_020, |_| true);
        assert_eq!(killed_pids(&report), vec![201]);
    }

    #[test]
    fn cooldown_recorded_only_after_successful_kill() {
        let mut policy = JetsamPolicy::new();
        policy.level_handle().set_level(11);
        // Kill fails: no cooldown, and the next tick retries
        // immediately instead of waiting out 20 s.
        let report = policy.tick(&table(), 1_000, |_| false);
        assert!(report.killed.is_empty());
        assert_eq!(report.kill_failed.len(), 1);
        assert!(!policy.in_cooldown(&table()[0].exe_path, 1_001));

        let report = policy.tick(&table(), 1_001, |_| true);
        assert_eq!(killed_pids(&report), vec![101]);
        assert!(policy.in_cooldown(&table()[0].exe_path, 1_002));
    }

    #[test]
    fn severe_budget_doubles() {
        let many: Vec<GuestProcess> = (0..32)
            .map(|i| GuestProcess::new(200 + i, format!("/x/Foo.app/PlugIns/Ext{i}.appex/Ext{i}")))
            .collect();

        let mut policy = JetsamPolicy::new();
        policy.level_handle().set_level(11);
        let report = policy.tick(&many, 1_000, |_| true);
        assert_eq!(report.budget, DEFAULT_TICK_BUDGET);
        assert_eq!(report.killed.len(), DEFAULT_TICK_BUDGET);

        let mut policy = JetsamPolicy::new();
        policy.level_handle().set_level(5);
        let report = policy.tick(&many, 1_000, |_| true);
        assert_eq!(report.budget, DEFAULT_TICK_BUDGET * 2);
        assert_eq!(report.killed.len(), DEFAULT_TICK_BUDGET * 2);
    }

    #[test]
    fn sample_throttle_claims_only_when_taking_the_look() {
        let mut policy = JetsamPolicy::new();
        // Polling without claiming never defers the sample.
        for _ in 0..10 {
            assert!(policy.sample_due(500));
        }
        assert!(policy.claim_sample(500));
        assert!(!policy.sample_due(500));
        assert!(!policy.claim_sample(500));
        // Polls inside the second do not push the next due time.
        for _ in 0..10 {
            assert!(!policy.sample_due(500));
        }
        assert!(policy.sample_due(501));
        assert!(policy.claim_sample(501));
    }

    #[test]
    fn larger_processes_shed_first_within_a_tier() {
        let processes = vec![
            GuestProcess::with_rss(1, "/x/A.app/PlugIns/Small.appex/Small", 10),
            GuestProcess::with_rss(2, "/x/A.app/PlugIns/Big.appex/Big", 900),
            GuestProcess::with_rss(3, "/usr/libexec/routined", 5_000),
        ];
        let mut policy = JetsamPolicy::new();
        policy.level_handle().set_level(5);
        let report = policy.tick(&processes, 1_000, |_| true);
        // Extensions before daemons regardless of size; within
        // extensions, biggest first.
        assert_eq!(killed_pids(&report), vec![2, 1, 3]);
    }
}
