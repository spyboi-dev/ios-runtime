//! Darwin round 9 (Milestone 94): kevent changelist
//! coalescing, `posix_spawn` signal-state computation, QoS
//! priority inheritance with starvation aging, and sandbox
//! extension tokens.
//!
//! Round 7's `FilterBatch7` applies a changelist as given.
//! Real `kevent` callers build a changelist over many
//! registrations and submit it once; duplicate entries for
//! the same (ident, filter) pair merge before the kernel
//! sees them, and an `EV_ADD` followed by `EV_DELETE` for a
//! registration created in the same batch cancels out.
//! `coalesce_kevents9` performs that merge: filter-specific
//! `fflags` combine the way the filters combine them
//! (`EVFILT_USER` honors the `NOTE_FFAND`/`NOTE_FFOR`/
//! `NOTE_FFCOPY` control bits, vnode and proc notes OR
//! together, timer unit flags replace), `EV_ENABLE` and
//! `EV_DISABLE` resolve last-wins, and the modifier flags
//! `EV_ONESHOT`, `EV_CLEAR`, `EV_RECEIPT`, `EV_DISPATCH`
//! accumulate.
//!
//! `posix_spawn` signal state follows the spawn rules: the
//! child's blocked mask comes from `POSIX_SPAWN_SETSIGMASK`
//! or the parent, with `SIGKILL` and `SIGSTOP` always
//! cleared because neither can be blocked; signals the
//! parent ignores stay ignored unless
//! `POSIX_SPAWN_SETSIGDEF` names them, and caught signals
//! reset to their default disposition. The QoS attribute
//! (`posix_spawnattr_set_qos_class_np`) maps a `qos_class_t`
//! plus a relative priority in -15..=15 onto the thread
//! priority scale.
//!
//! The QoS scheduler models priority inheritance: a thread
//! holding a mutex a higher-QoS thread waits on runs at the
//! waiter's QoS, transitively through lock chains, and a
//! runnable thread that waits past the aging interval gains
//! one QoS class per interval so background work cannot
//! starve. All clocks are caller-supplied; nothing here
//! spawns a real thread.
//!
//! Sandbox extensions follow the
//! `sandbox_extension_issue_*` shape: the issuer mints an
//! opaque token naming a class, a path, and an expiry; the
//! holder redeems it for exactly that class and a path at
//! or under the granted one. Tokens carry a checksum, so a
//! tampered token fails instead of widening access.

use std::collections::HashMap;

use crate::events::{
    Kevent, EV_ADD, EV_CLEAR, EV_DELETE, EV_DISABLE, EV_DISPATCH, EV_ENABLE, EV_ONESHOT,
    EV_RECEIPT, EVFILT_PROC, EVFILT_USER, EVFILT_VNODE,
};
use crate::round7::{
    SpawnAttrs7, NOTE_FFAND7, NOTE_FFCOPY7, NOTE_FFCTRLMASK7, NOTE_FFLAGSMASK7, NOTE_FFOR7,
    POSIX_SPAWN_CLOEXEC_DEFAULT7, POSIX_SPAWN_RESETIDS7, POSIX_SPAWN_SETPGROUP7,
    POSIX_SPAWN_SETSID7, POSIX_SPAWN_SETSIGDEF7, POSIX_SPAWN_SETSIGMASK7,
    POSIX_SPAWN_START_SUSPENDED7,
};
use crate::DarwinError;

const EINVAL: i32 = 22;
const EPERM: i32 = 1;

fn errno(call: &'static str, errno: i32) -> DarwinError {
    DarwinError::SystemCall { call, errno }
}

// ---------------------------------------------------------------
// kevent changelist coalescing
// ---------------------------------------------------------------

/// `EV_TRIGGER` in the flags word (round 7's `EV_TRIGGER7`).
pub const EV_TRIGGER9: u16 = 0x0100;

const MODIFIER_FLAGS9: u16 = EV_ONESHOT | EV_CLEAR | EV_RECEIPT | EV_DISPATCH | EV_TRIGGER9;

/// Combine two `fflags` words for one filter the way the
/// filter itself combines a re-registration.
pub fn merge_fflags9(filter: i16, old: u32, new: u32) -> u32 {
    match filter {
        EVFILT_USER => {
            let operand = new & NOTE_FFLAGSMASK7;
            match new & NOTE_FFCTRLMASK7 {
                NOTE_FFAND7 => old & operand,
                NOTE_FFOR7 => old | operand,
                NOTE_FFCOPY7 => operand,
                _ => old, // NOTE_FFNOP
            }
        }
        EVFILT_VNODE | EVFILT_PROC => old | new,
        // Timer unit flags (NOTE_SECONDS and friends) and
        // every other filter replace on re-registration.
        _ => new,
    }
}

/// Combine two `data` words. A timer re-registration
/// replaces the interval; other filters take the newest
/// submission.
pub fn merge_data9(_filter: i16, _old: i64, new: i64) -> i64 {
    new
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CoalesceStats9 {
    pub input: usize,
    pub output: usize,
    /// Entries absorbed into an earlier entry for the same
    /// (ident, filter) pair.
    pub merged: usize,
    /// `EV_ADD`/`EV_DELETE` pairs that cancelled outright.
    pub cancelled_pairs: usize,
    /// Entries dropped because their registration was
    /// already deleted earlier in the batch.
    pub dropped_after_delete: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coalesced9 {
    pub events: Vec<Kevent>,
    pub stats: CoalesceStats9,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingState9 {
    /// An `EV_ADD` created in this batch.
    Added,
    /// An `EV_DELETE` against a registration the batch did
    /// not create.
    Deleted,
}

/// Coalesce a kevent changelist. Entries for one
/// (ident, filter) pair merge into a single entry in
/// first-seen order:
///
/// - `EV_ADD` + `EV_ADD` merges (`fflags` per filter,
///   modifiers accumulate, `udata` last-wins).
/// - `EV_ADD` + `EV_DELETE` cancels both: the registration
///   never reaches the kernel.
/// - `EV_DELETE` + `EV_ADD` becomes one `EV_ADD` (a
///   re-registration).
/// - `EV_DELETE` + `EV_DELETE` dedups to one.
/// - `EV_ENABLE`/`EV_DISABLE` resolve last-wins inside the
///   merged flags; either one after a delete is dropped.
/// - A bare enable/disable with no add in the batch stays
///   as its own entry.
pub fn coalesce_kevents9(changes: &[Kevent]) -> Coalesced9 {
    let mut stats = CoalesceStats9 {
        input: changes.len(),
        ..Default::default()
    };
    let mut order: Vec<(u64, i16)> = Vec::new();
    let mut pending: HashMap<(u64, i16), (Kevent, PendingState9)> = HashMap::new();
    let mut bare: Vec<Kevent> = Vec::new();

    for change in changes {
        let key = (change.ident, change.filter);
        let is_add = change.flags & EV_ADD != 0;
        let is_delete = change.flags & EV_DELETE != 0;
        match pending.get(&key).map(|(_, s)| *s) {
            None => {
                if is_add {
                    order.push(key);
                    pending.insert(key, (*change, PendingState9::Added));
                } else if is_delete {
                    order.push(key);
                    pending.insert(key, (*change, PendingState9::Deleted));
                } else {
                    // Enable/disable (or a trigger) against a
                    // registration outside the batch: it
                    // passes through unmerged.
                    bare.push(*change);
                }
            }
            Some(PendingState9::Added) => {
                if is_delete {
                    pending.remove(&key);
                    order.retain(|k| *k != key);
                    stats.cancelled_pairs += 1;
                } else {
                    let (merged, _) = pending.get_mut(&key).unwrap();
                    merged.fflags = merge_fflags9(change.filter, merged.fflags, change.fflags);
                    merged.data = merge_data9(change.filter, merged.data, change.data);
                    merged.udata = change.udata;
                    merged.flags |= change.flags & MODIFIER_FLAGS9;
                    if change.flags & EV_ENABLE != 0 {
                        merged.flags = (merged.flags & !EV_DISABLE) | EV_ENABLE;
                    }
                    if change.flags & EV_DISABLE != 0 {
                        merged.flags = (merged.flags & !EV_ENABLE) | EV_DISABLE;
                    }
                    stats.merged += 1;
                }
            }
            Some(PendingState9::Deleted) => {
                if is_add {
                    let mut revived = *change;
                    revived.flags = (revived.flags & !EV_DELETE) | EV_ADD;
                    pending.insert(key, (revived, PendingState9::Added));
                    stats.merged += 1;
                } else if is_delete {
                    stats.merged += 1;
                } else {
                    stats.dropped_after_delete += 1;
                }
            }
        }
    }

    let mut events: Vec<Kevent> = order
        .iter()
        .filter_map(|k| pending.get(k).map(|(e, _)| *e))
        .collect();
    events.extend(bare);
    stats.output = events.len();
    Coalesced9 { events, stats }
}

// ---------------------------------------------------------------
// posix_spawn signal state and attribute validation
// ---------------------------------------------------------------

/// Darwin signal numbers that cannot be blocked, caught,
/// or ignored: `SIGKILL` (9) and `SIGSTOP` (17).
pub const SIGKILL9: u32 = 9;
pub const SIGSTOP9: u32 = 17;

/// Bit for signal `sig` in a signal mask (bit sig-1).
pub fn sig_bit9(sig: u32) -> u64 {
    if sig == 0 || sig > 64 {
        0
    } else {
        1u64 << (sig - 1)
    }
}

pub const UNBLOCKABLE9: u64 = (1u64 << (SIGKILL9 - 1)) | (1u64 << (SIGSTOP9 - 1));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpawnSigState9 {
    /// Signals blocked in the child.
    pub blocked: u64,
    /// Signals the child ignores.
    pub ignored: u64,
    /// Signals reset to their default disposition: caught
    /// signals always, ignored ones named by
    /// `POSIX_SPAWN_SETSIGDEF`.
    pub defaulted: u64,
    /// `SETSIGDEF` bits naming `SIGKILL`/`SIGSTOP`, which
    /// cannot change disposition and were dropped.
    pub sigdef_unchangeable: u64,
}

/// Compute the child's signal state from the parent's and
/// the spawn attributes.
pub fn spawn_sig_state9(
    parent_blocked: u64,
    parent_ignored: u64,
    parent_caught: u64,
    attrs: &SpawnAttrs7,
) -> SpawnSigState9 {
    let blocked = if attrs.flags & POSIX_SPAWN_SETSIGMASK7 != 0 {
        attrs.sigmask
    } else {
        parent_blocked
    } & !UNBLOCKABLE9;

    let mut ignored = parent_ignored & !UNBLOCKABLE9;
    let mut defaulted = parent_caught & !UNBLOCKABLE9;
    let mut sigdef_unchangeable = 0u64;
    if attrs.flags & POSIX_SPAWN_SETSIGDEF7 != 0 {
        sigdef_unchangeable = attrs.sigdefault & UNBLOCKABLE9;
        let named = attrs.sigdefault & !UNBLOCKABLE9;
        ignored &= !named;
        defaulted |= named;
    }
    SpawnSigState9 {
        blocked,
        ignored,
        defaulted,
        sigdef_unchangeable,
    }
}

/// `qos_class_t` values from `sys/qos.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum QosClass9 {
    Maintenance,
    Background,
    Utility,
    Default,
    UserInitiated,
    UserInteractive,
}

impl QosClass9 {
    pub fn from_raw9(raw: u32) -> Option<Self> {
        Some(match raw {
            0x05 => Self::Maintenance,
            0x09 => Self::Background,
            0x11 => Self::Utility,
            0x15 => Self::Default,
            0x19 => Self::UserInitiated,
            0x21 => Self::UserInteractive,
            _ => return None,
        })
    }

    pub fn raw9(self) -> u32 {
        match self {
            Self::Maintenance => 0x05,
            Self::Background => 0x09,
            Self::Utility => 0x11,
            Self::Default => 0x15,
            Self::UserInitiated => 0x19,
            Self::UserInteractive => 0x21,
        }
    }

    /// Base thread priority for the class on the Darwin
    /// 0..=63 scale.
    pub fn base_priority9(self) -> i32 {
        match self {
            Self::Maintenance => 2,
            Self::Background => 4,
            Self::Utility => 20,
            Self::Default => 31,
            Self::UserInitiated => 37,
            Self::UserInteractive => 47,
        }
    }

    pub fn rank9(self) -> u8 {
        match self {
            Self::Maintenance => 0,
            Self::Background => 1,
            Self::Utility => 2,
            Self::Default => 3,
            Self::UserInitiated => 4,
            Self::UserInteractive => 5,
        }
    }

    pub fn from_rank9(rank: u8) -> Self {
        match rank {
            0 => Self::Maintenance,
            1 => Self::Background,
            2 => Self::Utility,
            3 => Self::Default,
            4 => Self::UserInitiated,
            _ => Self::UserInteractive,
        }
    }
}

/// `posix_spawnattr_set_qos_class_np`: the class base
/// priority shifted by a relative priority, clamped to
/// -15..=15 and to the 0..=63 scale.
pub fn spawn_priority9(qos: QosClass9, relative: i32) -> i32 {
    (qos.base_priority9() + relative.clamp(-15, 15)).clamp(0, 63)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpawnAttrReport9 {
    /// The child's process group: `attrs.pgroup`, or the
    /// child's own pid when `SETPGROUP` names 0.
    pub pgid: i32,
    pub new_session: bool,
    pub suspended: bool,
    pub reset_ids: bool,
    pub cloexec_default: bool,
}

const SPAWN_KNOWN_FLAGS9: u16 = POSIX_SPAWN_RESETIDS7
    | POSIX_SPAWN_SETPGROUP7
    | POSIX_SPAWN_SETSIGDEF7
    | POSIX_SPAWN_SETSIGMASK7
    | POSIX_SPAWN_START_SUSPENDED7
    | POSIX_SPAWN_SETSID7
    | POSIX_SPAWN_CLOEXEC_DEFAULT7;

/// Validate spawn attributes and resolve the effective
/// process group. Unknown flags, `SETSID` with
/// `SETPGROUP`, and a negative process group are `EINVAL`,
/// matching `posix_spawn` failing without a child.
pub fn validate_spawn_attrs9(
    attrs: &SpawnAttrs7,
    parent_pgid: i32,
    child_pid: i32,
) -> Result<SpawnAttrReport9, DarwinError> {
    if attrs.flags & !SPAWN_KNOWN_FLAGS9 != 0 {
        return Err(errno("posix_spawn", EINVAL));
    }
    let setsid = attrs.flags & POSIX_SPAWN_SETSID7 != 0;
    let setpgroup = attrs.flags & POSIX_SPAWN_SETPGROUP7 != 0;
    if setsid && setpgroup {
        return Err(errno("posix_spawn", EINVAL));
    }
    if child_pid <= 0 {
        return Err(errno("posix_spawn", EINVAL));
    }
    let pgid = if setsid {
        child_pid
    } else if setpgroup {
        if attrs.pgroup < 0 {
            return Err(errno("posix_spawn", EINVAL));
        }
        if attrs.pgroup == 0 {
            child_pid
        } else {
            attrs.pgroup
        }
    } else {
        parent_pgid
    };
    Ok(SpawnAttrReport9 {
        pgid,
        new_session: setsid,
        suspended: attrs.flags & POSIX_SPAWN_START_SUSPENDED7 != 0,
        reset_ids: attrs.flags & POSIX_SPAWN_RESETIDS7 != 0,
        cloexec_default: attrs.flags & POSIX_SPAWN_CLOEXEC_DEFAULT7 != 0,
    })
}

// ---------------------------------------------------------------
// QoS priority inheritance and aging
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QosStats9 {
    pub locks_acquired: u64,
    pub locks_blocked: u64,
    pub unlocks: u64,
    /// Picks where the chosen thread ran above its base QoS
    /// through inheritance.
    pub inherited_picks: u64,
    /// Picks where aging raised the chosen thread.
    pub aged_picks: u64,
}

#[derive(Debug, Clone)]
struct QosThread9 {
    base: QosClass9,
    /// When the thread last became runnable-and-waiting.
    runnable_since: u64,
    blocked_on: Option<u64>,
}

/// A step-driven QoS scheduler. Threads run at their base
/// QoS unless a higher-QoS thread waits on a mutex they
/// hold (priority inheritance, transitive through lock
/// chains) or they have waited runnable past the aging
/// interval (one class per interval, capped at
/// `UserInitiated` so aging never outranks interactive
/// work).
#[derive(Debug)]
pub struct QosScheduler9 {
    threads: HashMap<u64, QosThread9>,
    owners: HashMap<u64, u64>,
    aging_step_ms: u64,
    stats: QosStats9,
}

impl QosScheduler9 {
    pub fn new9(aging_step_ms: u64) -> Self {
        Self {
            threads: HashMap::new(),
            owners: HashMap::new(),
            aging_step_ms: aging_step_ms.max(1),
            stats: QosStats9::default(),
        }
    }

    pub fn add_thread9(&mut self, id: u64, base: QosClass9, now_ms: u64) {
        self.threads.insert(
            id,
            QosThread9 {
                base,
                runnable_since: now_ms,
                blocked_on: None,
            },
        );
    }

    pub fn stats9(&self) -> QosStats9 {
        self.stats
    }

    pub fn owner9(&self, mutex: u64) -> Option<u64> {
        self.owners.get(&mutex).copied()
    }

    /// Try to take `mutex`. Returns true when acquired;
    /// false when the thread blocks behind the owner.
    pub fn lock9(&mut self, thread: u64, mutex: u64, now_ms: u64) -> bool {
        if !self.threads.contains_key(&thread) {
            return false;
        }
        match self.owners.get(&mutex) {
            None => {
                self.owners.insert(mutex, thread);
                self.stats.locks_acquired += 1;
                true
            }
            Some(&owner) if owner == thread => {
                self.stats.locks_acquired += 1;
                true
            }
            Some(_) => {
                if let Some(t) = self.threads.get_mut(&thread) {
                    t.blocked_on = Some(mutex);
                    t.runnable_since = now_ms;
                }
                self.stats.locks_blocked += 1;
                false
            }
        }
    }

    /// Release `mutex`. The longest-waiting blocked thread
    /// (ties: lowest id) takes ownership and becomes
    /// runnable. Returns the new owner, if any.
    pub fn unlock9(&mut self, thread: u64, mutex: u64, now_ms: u64) -> Option<u64> {
        if self.owners.get(&mutex) != Some(&thread) {
            return None;
        }
        self.stats.unlocks += 1;
        let mut waiters: Vec<(u64, u64)> = self
            .threads
            .iter()
            .filter(|(_, t)| t.blocked_on == Some(mutex))
            .map(|(id, t)| (t.runnable_since, *id))
            .collect();
        waiters.sort_unstable();
        match waiters.first() {
            Some(&(_, next)) => {
                self.owners.insert(mutex, next);
                if let Some(t) = self.threads.get_mut(&next) {
                    t.blocked_on = None;
                    t.runnable_since = now_ms;
                }
                Some(next)
            }
            None => {
                self.owners.remove(&mutex);
                None
            }
        }
    }

    /// Effective QoS of a thread at `now_ms`: base raised
    /// by inheritance from waiters on mutexes it holds
    /// (transitively), then by aging for runnable threads.
    pub fn effective_qos9(&self, thread: u64, now_ms: u64) -> Option<QosClass9> {
        let t = self.threads.get(&thread)?;
        // Inheritance fixpoint: a holder inherits the
        // effective QoS of every thread blocked on its
        // mutexes, which may itself be inherited.
        let mut eff: HashMap<u64, u8> = self
            .threads
            .iter()
            .map(|(id, th)| (*id, th.base.rank9()))
            .collect();
        loop {
            let mut changed = false;
            for (waiter, wth) in &self.threads {
                if let Some(mutex) = wth.blocked_on {
                    if let Some(owner) = self.owners.get(&mutex) {
                        let w = eff[waiter];
                        let o = eff.get_mut(owner).unwrap();
                        if w > *o {
                            *o = w;
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        let mut rank = eff[&thread];
        if t.blocked_on.is_none() {
            let waited = now_ms.saturating_sub(t.runnable_since);
            let steps = (waited / self.aging_step_ms).min(5) as u8;
            if steps > 0 {
                rank = rank
                    .max(t.base.rank9().saturating_add(steps))
                    .min(QosClass9::UserInitiated.rank9());
            }
        }
        Some(QosClass9::from_rank9(rank))
    }

    /// Pick the runnable thread with the highest effective
    /// QoS (ties: longest waiting, then lowest id). The
    /// picked thread's wait clock restarts.
    pub fn pick_next9(&mut self, now_ms: u64) -> Option<u64> {
        let mut best: Option<(u8, u64, u64)> = None; // (rank, since, id)
        for (id, t) in &self.threads {
            if t.blocked_on.is_some() {
                continue;
            }
            let rank = self.effective_qos9(*id, now_ms).unwrap().rank9();
            let cand = (rank, t.runnable_since, *id);
            let better = match best {
                None => true,
                Some(b) => {
                    cand.0 > b.0
                        || (cand.0 == b.0 && (cand.1 < b.1 || (cand.1 == b.1 && cand.2 < b.2)))
                }
            };
            if better {
                best = Some(cand);
            }
        }
        let (_, _, id) = best?;
        let base_rank = self.threads[&id].base.rank9();
        let eff_rank = self.effective_qos9(id, now_ms).unwrap().rank9();
        if eff_rank > base_rank {
            let inherited = self.owners.values().any(|o| *o == id)
                && self
                    .threads
                    .values()
                    .any(|t| t.blocked_on.is_some());
            if inherited {
                self.stats.inherited_picks += 1;
            } else {
                self.stats.aged_picks += 1;
            }
        }
        if let Some(t) = self.threads.get_mut(&id) {
            t.runnable_since = now_ms;
        }
        Some(id)
    }
}

// ---------------------------------------------------------------
// Sandbox extension tokens
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExtClass9 {
    FileRead,
    FileWrite,
    MachLookup,
    Generic,
}

impl ExtClass9 {
    pub fn name9(self) -> &'static str {
        match self {
            Self::FileRead => "com.apple.app-sandbox.read",
            Self::FileWrite => "com.apple.app-sandbox.write",
            Self::MachLookup => "com.apple.app-sandbox.mach",
            Self::Generic => "com.apple.app-sandbox.generic",
        }
    }

    fn code9(self) -> u8 {
        match self {
            Self::FileRead => 1,
            Self::FileWrite => 2,
            Self::MachLookup => 3,
            Self::Generic => 4,
        }
    }

    fn from_code9(code: u8) -> Option<Self> {
        Some(match code {
            1 => Self::FileRead,
            2 => Self::FileWrite,
            3 => Self::MachLookup,
            4 => Self::Generic,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtGrant9 {
    pub class: ExtClass9,
    pub path: String,
    pub expires_ms: u64,
    pub single_use: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExtStats9 {
    pub issued: u64,
    pub redeemed: u64,
    pub refused: u64,
    pub revoked: u64,
}

fn fnv1a9(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn to_hex9(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex9(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(text.len() / 2);
    let nibble = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            _ => None,
        }
    };
    for pair in bytes.chunks(2) {
        out.push((nibble(pair[0])? << 4) | nibble(pair[1])?);
    }
    Some(out)
}

/// Sandbox extension issuer. Tokens encode class, path,
/// expiry, single-use, and a nonce, checksummed so a
/// modified token refuses instead of granting.
#[derive(Debug, Default)]
pub struct SandboxExtensions9 {
    live: HashMap<u64, ExtGrant9>,
    next_nonce: u64,
    stats: ExtStats9,
}

impl SandboxExtensions9 {
    pub fn new9() -> Self {
        Self::default()
    }

    pub fn stats9(&self) -> ExtStats9 {
        self.stats
    }

    pub fn live_count9(&self) -> usize {
        self.live.len()
    }

    /// Issue a token for `class` over `path`, valid for
    /// `ttl_ms` from `now_ms`.
    pub fn issue9(
        &mut self,
        class: ExtClass9,
        path: &str,
        now_ms: u64,
        ttl_ms: u64,
        single_use: bool,
    ) -> Result<String, DarwinError> {
        if !path.starts_with('/') || path.is_empty() {
            return Err(errno("sandbox_extension_issue", EINVAL));
        }
        self.next_nonce += 1;
        let nonce = self.next_nonce;
        let grant = ExtGrant9 {
            class,
            path: path.to_string(),
            expires_ms: now_ms.saturating_add(ttl_ms),
            single_use,
        };
        let mut payload = Vec::new();
        payload.push(class.code9());
        payload.extend_from_slice(&nonce.to_le_bytes());
        payload.extend_from_slice(&grant.expires_ms.to_le_bytes());
        payload.push(u8::from(single_use));
        payload.extend_from_slice(path.as_bytes());
        let checksum = fnv1a9(&payload);
        payload.extend_from_slice(&checksum.to_le_bytes());
        self.live.insert(nonce, grant);
        self.stats.issued += 1;
        Ok(to_hex9(&payload))
    }

    fn parse9(token: &str) -> Result<(u64, ExtGrant9), DarwinError> {
        let bad = || errno("sandbox_extension_consume", EINVAL);
        let bytes = from_hex9(token).ok_or_else(bad)?;
        if bytes.len() < 1 + 8 + 8 + 1 + 8 {
            return Err(bad());
        }
        let (payload, check) = bytes.split_at(bytes.len() - 8);
        let stored = u64::from_le_bytes(check.try_into().unwrap());
        if fnv1a9(payload) != stored {
            return Err(bad());
        }
        let class = ExtClass9::from_code9(payload[0]).ok_or_else(bad)?;
        let nonce = u64::from_le_bytes(payload[1..9].try_into().unwrap());
        let expires_ms = u64::from_le_bytes(payload[9..17].try_into().unwrap());
        let single_use = payload[17] != 0;
        let path = String::from_utf8(payload[18..].to_vec()).map_err(|_| bad())?;
        Ok((
            nonce,
            ExtGrant9 {
                class,
                path,
                expires_ms,
                single_use,
            },
        ))
    }

    /// Redeem a token for `class` at `path`. The path must
    /// equal the granted path or sit under it at a `/`
    /// boundary; an expired, revoked, consumed, or
    /// mismatched token is `EPERM`.
    pub fn redeem9(
        &mut self,
        token: &str,
        class: ExtClass9,
        path: &str,
        now_ms: u64,
    ) -> Result<ExtGrant9, DarwinError> {
        let (nonce, claimed) = Self::parse9(token)?;
        let refuse = |this: &mut Self| {
            this.stats.refused += 1;
            errno("sandbox_extension_consume", EPERM)
        };
        let grant = match self.live.get(&nonce) {
            Some(g) if *g == claimed => g.clone(),
            _ => return Err(refuse(self)),
        };
        if grant.class != class {
            return Err(refuse(self));
        }
        let under = path == grant.path
            || (path.starts_with(&grant.path)
                && (grant.path.ends_with('/')
                    || path.as_bytes().get(grant.path.len()) == Some(&b'/')));
        if !under {
            return Err(refuse(self));
        }
        if now_ms >= grant.expires_ms {
            self.live.remove(&nonce);
            return Err(refuse(self));
        }
        if grant.single_use {
            self.live.remove(&nonce);
        }
        self.stats.redeemed += 1;
        Ok(grant)
    }

    /// Revoke a token before it is redeemed.
    pub fn revoke9(&mut self, token: &str) -> bool {
        match Self::parse9(token) {
            Ok((nonce, _)) => {
                if self.live.remove(&nonce).is_some() {
                    self.stats.revoked += 1;
                    true
                } else {
                    false
                }
            }
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{EVFILT_READ, EVFILT_SIGNAL, EVFILT_TIMER, EVFILT_WRITE};

    fn ev(ident: u64, filter: i16, flags: u16) -> Kevent {
        Kevent::new(ident, filter, flags)
    }

    #[test]
    fn add_add_merges_with_filter_fflags() {
        let mut a = ev(3, EVFILT_VNODE, EV_ADD);
        a.fflags = 0x01; // NOTE_DELETE
        a.udata = 10;
        let mut b = ev(3, EVFILT_VNODE, EV_ADD | EV_CLEAR);
        b.fflags = 0x02; // NOTE_WRITE
        b.udata = 20;
        let out = coalesce_kevents9(&[a, b]);
        assert_eq!(out.events.len(), 1);
        assert_eq!(out.events[0].fflags, 0x03);
        assert_eq!(out.events[0].udata, 20);
        assert_ne!(out.events[0].flags & EV_CLEAR, 0);
        assert_eq!(out.stats.merged, 1);
        assert_eq!(out.stats.output, 1);
    }

    #[test]
    fn add_delete_cancels_and_delete_add_revives() {
        let out = coalesce_kevents9(&[
            ev(3, EVFILT_READ, EV_ADD),
            ev(3, EVFILT_READ, EV_DELETE),
            ev(4, EVFILT_WRITE, EV_DELETE),
            ev(4, EVFILT_WRITE, EV_ADD),
        ]);
        assert_eq!(out.events.len(), 1);
        assert_eq!(out.events[0].ident, 4);
        assert_ne!(out.events[0].flags & EV_ADD, 0);
        assert_eq!(out.stats.cancelled_pairs, 1);
    }

    #[test]
    fn enable_disable_last_wins_and_delete_drops_later() {
        let out = coalesce_kevents9(&[
            ev(3, EVFILT_READ, EV_ADD),
            ev(3, EVFILT_READ, EV_DISABLE),
            ev(3, EVFILT_READ, EV_ENABLE),
            ev(5, EVFILT_READ, EV_DELETE),
            ev(5, EVFILT_READ, EV_ENABLE),
            ev(5, EVFILT_READ, EV_DELETE),
        ]);
        let first = out.events.iter().find(|e| e.ident == 3).unwrap();
        assert_ne!(first.flags & EV_ENABLE, 0);
        assert_eq!(first.flags & EV_DISABLE, 0);
        assert_eq!(out.stats.dropped_after_delete, 1);
        assert_eq!(out.stats.merged, 3);
    }

    #[test]
    fn user_fflags_honor_ff_ops() {
        assert_eq!(merge_fflags9(EVFILT_USER, 0x0f, NOTE_FFAND7 | 0x03), 0x03);
        assert_eq!(merge_fflags9(EVFILT_USER, 0x01, NOTE_FFOR7 | 0x02), 0x03);
        assert_eq!(merge_fflags9(EVFILT_USER, 0x0f, NOTE_FFCOPY7 | 0x05), 0x05);
        assert_eq!(merge_fflags9(EVFILT_USER, 0x07, crate::round7::NOTE_FFNOP7 | 0x01), 0x07);
        assert_eq!(merge_fflags9(crate::events::EVFILT_TIMER, 0x01, 0x04), 0x04);
        assert_eq!(merge_fflags9(EVFILT_PROC, 0x01, 0x02), 0x03);
    }

    #[test]
    fn timer_readd_replaces_interval() {
        let mut a = ev(1, EVFILT_TIMER, EV_ADD);
        a.data = 100;
        let mut b = ev(1, EVFILT_TIMER, EV_ADD);
        b.data = 250;
        let out = coalesce_kevents9(&[a, b, ev(2, EVFILT_SIGNAL, EV_ADD)]);
        assert_eq!(out.events.len(), 2);
        assert_eq!(out.events[0].data, 250);
        assert_eq!(out.events[1].ident, 2);
    }

    #[test]
    fn spawn_sigmask_clears_unblockable() {
        let attrs = SpawnAttrs7 {
            flags: POSIX_SPAWN_SETSIGMASK7,
            sigmask: sig_bit9(2) | UNBLOCKABLE9,
            ..Default::default()
        };
        let state = spawn_sig_state9(sig_bit9(3), 0, 0, &attrs);
        assert_eq!(state.blocked, sig_bit9(2));
        // Without SETSIGMASK the parent mask carries over.
        let attrs = SpawnAttrs7::default();
        let state = spawn_sig_state9(sig_bit9(3) | UNBLOCKABLE9, 0, 0, &attrs);
        assert_eq!(state.blocked, sig_bit9(3));
    }

    #[test]
    fn spawn_sigdef_moves_ignored_to_default() {
        let attrs = SpawnAttrs7 {
            flags: POSIX_SPAWN_SETSIGDEF7,
            sigdefault: sig_bit9(1) | sig_bit9(SIGKILL9),
            ..Default::default()
        };
        let state = spawn_sig_state9(0, sig_bit9(1) | sig_bit9(4), sig_bit9(5), &attrs);
        assert_eq!(state.ignored, sig_bit9(4));
        assert_eq!(state.defaulted, sig_bit9(1) | sig_bit9(5));
        assert_eq!(state.sigdef_unchangeable, sig_bit9(SIGKILL9));
    }

    #[test]
    fn spawn_attrs_validate_pgroup_and_session() {
        let attrs = SpawnAttrs7 {
            flags: POSIX_SPAWN_SETPGROUP7,
            pgroup: 0,
            ..Default::default()
        };
        let report = validate_spawn_attrs9(&attrs, 100, 4242).unwrap();
        assert_eq!(report.pgid, 4242);
        let attrs = SpawnAttrs7 {
            flags: POSIX_SPAWN_SETSID7 | POSIX_SPAWN_START_SUSPENDED7,
            ..Default::default()
        };
        let report = validate_spawn_attrs9(&attrs, 100, 4242).unwrap();
        assert!(report.new_session);
        assert!(report.suspended);
        assert_eq!(report.pgid, 4242);
        let bad = SpawnAttrs7 {
            flags: POSIX_SPAWN_SETSID7 | POSIX_SPAWN_SETPGROUP7,
            ..Default::default()
        };
        assert!(validate_spawn_attrs9(&bad, 100, 1).is_err());
        let bad = SpawnAttrs7 {
            flags: POSIX_SPAWN_SETPGROUP7,
            pgroup: -3,
            ..Default::default()
        };
        assert!(validate_spawn_attrs9(&bad, 100, 1).is_err());
        let bad = SpawnAttrs7 {
            flags: 0x8000,
            ..Default::default()
        };
        assert!(validate_spawn_attrs9(&bad, 100, 1).is_err());
    }

    #[test]
    fn spawn_priority_clamps_relative() {
        assert_eq!(spawn_priority9(QosClass9::Default, 0), 31);
        assert_eq!(spawn_priority9(QosClass9::Default, 100), 46);
        assert_eq!(spawn_priority9(QosClass9::Background, -100), 0);
        assert_eq!(QosClass9::from_raw9(0x21), Some(QosClass9::UserInteractive));
        assert_eq!(QosClass9::from_raw9(0x22), None);
    }

    #[test]
    fn qos_inheritance_is_transitive() {
        let mut sched = QosScheduler9::new9(1000);
        sched.add_thread9(1, QosClass9::Background, 0);
        sched.add_thread9(2, QosClass9::Utility, 0);
        sched.add_thread9(3, QosClass9::UserInteractive, 0);
        assert!(sched.lock9(1, 10, 0));
        assert!(sched.lock9(2, 20, 0));
        assert!(!sched.lock9(2, 10, 0)); // 2 waits on 1
        assert!(!sched.lock9(3, 20, 0)); // 3 waits on 2
        assert_eq!(sched.effective_qos9(2, 0), Some(QosClass9::UserInteractive));
        assert_eq!(sched.effective_qos9(1, 0), Some(QosClass9::UserInteractive));
        assert_eq!(sched.pick_next9(0), Some(1));
        assert_eq!(sched.stats9().inherited_picks, 1);
        // Unlock hands the mutex to the waiter.
        assert_eq!(sched.unlock9(1, 10, 5), Some(2));
        assert_eq!(sched.owner9(10), Some(2));
        assert_eq!(sched.effective_qos9(1, 5), Some(QosClass9::Background));
    }

    #[test]
    fn qos_aging_raises_starved_thread() {
        let mut sched = QosScheduler9::new9(100);
        sched.add_thread9(1, QosClass9::Background, 0);
        sched.add_thread9(2, QosClass9::Default, 0);
        assert_eq!(sched.pick_next9(0), Some(2));
        // Thread 1 has now waited 300 ms: three aging steps
        // lift Background (1) to UserInitiated (4), above
        // thread 2's Default, whose clock restarted at 0.
        assert_eq!(sched.effective_qos9(1, 300), Some(QosClass9::UserInitiated));
        assert_eq!(sched.pick_next9(300), Some(1));
        assert_eq!(sched.stats9().aged_picks, 1);
        // Aging never lifts past UserInitiated.
        assert_eq!(
            sched.effective_qos9(2, 100_000),
            Some(QosClass9::UserInitiated)
        );
    }

    #[test]
    fn qos_unlock_picks_longest_waiter() {
        let mut sched = QosScheduler9::new9(1000);
        sched.add_thread9(1, QosClass9::Default, 0);
        sched.add_thread9(2, QosClass9::Default, 0);
        sched.add_thread9(3, QosClass9::Default, 0);
        assert!(sched.lock9(1, 7, 0));
        assert!(!sched.lock9(3, 7, 10));
        assert!(!sched.lock9(2, 7, 20));
        assert_eq!(sched.unlock9(1, 7, 30), Some(3));
        assert_eq!(sched.unlock9(2, 7, 30), None); // not the owner
    }

    #[test]
    fn sandbox_extension_round_trip() {
        let mut ext = SandboxExtensions9::new9();
        let token = ext
            .issue9(ExtClass9::FileRead, "/tmp/shared", 0, 1000, false)
            .unwrap();
        let grant = ext
            .redeem9(&token, ExtClass9::FileRead, "/tmp/shared/file.txt", 10)
            .unwrap();
        assert_eq!(grant.path, "/tmp/shared");
        // Reusable: redeem again at the exact path.
        assert!(ext.redeem9(&token, ExtClass9::FileRead, "/tmp/shared", 20).is_ok());
        // Sibling prefix without a slash boundary refuses.
        assert!(ext
            .redeem9(&token, ExtClass9::FileRead, "/tmp/shared2", 20)
            .is_err());
        // Wrong class refuses.
        assert!(ext
            .redeem9(&token, ExtClass9::FileWrite, "/tmp/shared", 20)
            .is_err());
        assert_eq!(ext.stats9().redeemed, 2);
        assert_eq!(ext.stats9().refused, 2);
    }

    #[test]
    fn sandbox_extension_single_use_expiry_and_tamper() {
        let mut ext = SandboxExtensions9::new9();
        let token = ext
            .issue9(ExtClass9::MachLookup, "/mach/svc", 0, 100, true)
            .unwrap();
        assert!(ext.redeem9(&token, ExtClass9::MachLookup, "/mach/svc", 10).is_ok());
        assert!(ext.redeem9(&token, ExtClass9::MachLookup, "/mach/svc", 10).is_err());
        let token = ext
            .issue9(ExtClass9::FileRead, "/data", 0, 50, false)
            .unwrap();
        assert!(ext.redeem9(&token, ExtClass9::FileRead, "/data", 50).is_err());
        assert_eq!(ext.live_count9(), 0);
        // Tamper: flip the last hex digit.
        let token = ext
            .issue9(ExtClass9::FileRead, "/data", 0, 500, false)
            .unwrap();
        let mut bad = token.clone();
        let last = bad.pop().unwrap();
        bad.push(if last == '0' { '1' } else { '0' });
        assert!(ext.redeem9(&bad, ExtClass9::FileRead, "/data", 10).is_err());
        assert!(ext.revoke9(&token));
        assert!(ext.redeem9(&token, ExtClass9::FileRead, "/data", 10).is_err());
        assert!(ext.issue9(ExtClass9::FileRead, "relative", 0, 1, false).is_err());
    }

    #[test]
    fn coalesce_twenty_one_pairs() {
        // The bridge proof shape: 21 duplicate pairs merge
        // to 21 entries.
        let mut changes = Vec::new();
        for i in 0..21u64 {
            changes.push(ev(100 + i, EVFILT_READ, EV_ADD));
            changes.push(ev(100 + i, EVFILT_READ, EV_ADD | EV_CLEAR));
        }
        let out = coalesce_kevents9(&changes);
        assert_eq!(out.events.len(), 21);
        assert_eq!(out.stats.merged, 21);
    }
}
