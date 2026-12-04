//! Swift round 11 (Milestone 102): metadata accessor
//! caching with lazy realization, witness-table
//! copy-on-write, actor isolation checking at runtime
//! boundaries, and string storage sharing with bridged
//! `NSString`.
//!
//! A type's metadata accessor realizes the metadata on
//! first use and caches it: later accesses return the
//! cached record without re-running realization.
//! Generic metadata is keyed by its type arguments, so
//! `Array<Int>` and `Array<String>` realize separately
//! while repeat accesses to either hit the cache.
//! Requesting metadata that is mid-realization (a
//! recursive accessor call from inside realization)
//! observes the incomplete state instead of recursing.
//!
//! A protocol witness table shared between conformances
//! is copied before mutation: writing through a shared
//! table copies it first, writing through a uniquely
//! held table mutates in place. The copy count is the
//! observable difference.
//!
//! Actor-isolated state may only be touched on the
//! actor's executor. `assume_isolated11` is the
//! runtime check behind `assumeIsolated`: it succeeds
//! when the current executor token is the actor's and
//! fails with a typed error at any other boundary.
//! Jobs hop onto the actor's executor and run one at a
//! time; a job that suspends lets the next job run
//! (reentrancy), and resuming re-checks isolation.
//!
//! A native Swift string bridges to `NSString` without
//! copying when its storage is contiguous ASCII: the
//! bridged object shares the buffer. Non-ASCII or
//! non-contiguous storage copies into a bridged
//! buffer. Mutating a string whose storage is shared
//! with a bridged object copies first, so the
//! `NSString` keeps its immutable view. Substrings
//! share storage with an offset until mutated.

use std::collections::HashMap;

// ---------------------------------------------------------------
// Metadata accessor caching
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metadata11 {
    pub type_name: String,
    pub generic_args: Vec<String>,
    pub size: usize,
    pub stride: usize,
    pub alignment: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MetadataState11 {
    Realizing,
    Realized,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MetadataStats11 {
    pub accesses: usize,
    pub realizations: usize,
    pub cache_hits: usize,
    /// Accesses that found realization in progress.
    pub incomplete_observations: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetadataError11 {
    /// The accessor re-entered while this metadata was
    /// being realized.
    Incomplete,
    /// No descriptor registered under this key.
    UnknownType,
}

/// Lazy metadata realization with an accessor cache,
/// keyed by (type name, generic arguments).
#[derive(Debug, Default)]
pub struct MetadataCache11 {
    descriptors: HashMap<(String, Vec<String>), (usize, usize)>,
    cache: HashMap<(String, Vec<String>), (MetadataState11, Option<Metadata11>)>,
    stats: MetadataStats11,
}

impl MetadataCache11 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> MetadataStats11 {
        self.stats
    }

    pub fn register11(
        &mut self,
        type_name: &str,
        generic_args: &[&str],
        size: usize,
        alignment: usize,
    ) {
        let key = (
            type_name.to_string(),
            generic_args.iter().map(|s| s.to_string()).collect(),
        );
        self.descriptors.insert(key, (size, alignment.max(1)));
    }

    /// Begin realization without finishing it, modeling
    /// an accessor that re-enters from inside a
    /// superclass or generic-argument realization.
    pub fn begin_realization11(
        &mut self,
        type_name: &str,
        generic_args: &[&str],
    ) -> Result<(), MetadataError11> {
        let key = Self::key11(type_name, generic_args);
        if !self.descriptors.contains_key(&key) {
            return Err(MetadataError11::UnknownType);
        }
        self.cache.insert(key, (MetadataState11::Realizing, None));
        Ok(())
    }

    fn key11(type_name: &str, generic_args: &[&str]) -> (String, Vec<String>) {
        (
            type_name.to_string(),
            generic_args.iter().map(|s| s.to_string()).collect(),
        )
    }

    /// The metadata accessor: realize on first access,
    /// serve from cache after. An access during
    /// realization completes the realization (the
    /// runtime finishes in-flight metadata on demand)
    /// but is counted as an incomplete observation.
    pub fn access11(
        &mut self,
        type_name: &str,
        generic_args: &[&str],
    ) -> Result<Metadata11, MetadataError11> {
        self.stats.accesses += 1;
        let key = Self::key11(type_name, generic_args);
        match self.cache.get(&key) {
            Some((MetadataState11::Realized, Some(metadata))) => {
                self.stats.cache_hits += 1;
                return Ok(metadata.clone());
            }
            Some((MetadataState11::Realizing, _)) => {
                self.stats.incomplete_observations += 1;
            }
            _ => {}
        }
        let Some(&(size, alignment)) = self.descriptors.get(&key) else {
            return Err(MetadataError11::UnknownType);
        };
        let metadata = Metadata11 {
            type_name: type_name.to_string(),
            generic_args: key.1.clone(),
            size,
            stride: size.div_ceil(alignment) * alignment,
            alignment,
        };
        self.cache.insert(
            key,
            (MetadataState11::Realized, Some(metadata.clone())),
        );
        self.stats.realizations += 1;
        Ok(metadata)
    }

    pub fn is_realized11(&self, type_name: &str, generic_args: &[&str]) -> bool {
        matches!(
            self.cache.get(&Self::key11(type_name, generic_args)),
            Some((MetadataState11::Realized, _))
        )
    }
}

// ---------------------------------------------------------------
// Witness table copy-on-write
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitnessTable11 {
    pub protocol: String,
    pub conforming_type: String,
    /// Requirement name -> witness id.
    pub witnesses: HashMap<String, u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CowStats11 {
    pub copies: usize,
    pub in_place_writes: usize,
}

/// A shareable witness table with copy-on-write
/// mutation, the pattern value-type storage uses.
#[derive(Debug, Clone)]
pub struct CowWitness11 {
    table: std::rc::Rc<WitnessTable11>,
    stats: CowStats11,
}

impl CowWitness11 {
    pub fn new(table: WitnessTable11) -> Self {
        Self {
            table: std::rc::Rc::new(table),
            stats: CowStats11::default(),
        }
    }

    pub fn stats(&self) -> CowStats11 {
        self.stats
    }

    pub fn is_shared11(&self) -> bool {
        std::rc::Rc::strong_count(&self.table) > 1
    }

    pub fn witness11(&self, requirement: &str) -> Option<u64> {
        self.table.witnesses.get(requirement).copied()
    }

    /// Write a witness: copies the table first when
    /// shared, mutates in place when unique. Returns
    /// whether a copy was made.
    pub fn set_witness11(&mut self, requirement: &str, witness: u64) -> bool {
        let copied = self.is_shared11();
        let table = std::rc::Rc::make_mut(&mut self.table);
        table
            .witnesses
            .insert(requirement.to_string(), witness);
        if copied {
            self.stats.copies += 1;
        } else {
            self.stats.in_place_writes += 1;
        }
        copied
    }
}

// ---------------------------------------------------------------
// Actor isolation checking
// ---------------------------------------------------------------

pub type ExecutorToken11 = u64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IsolationError11 {
    /// `assumeIsolated` from the wrong executor.
    WrongExecutor {
        expected: ExecutorToken11,
        found: ExecutorToken11,
    },
    UnknownActor(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState11 {
    Queued,
    Running,
    Suspended,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActorJob11 {
    pub id: u64,
    pub state: JobState11,
    /// Suspension points the job still has to pass.
    pub suspensions_left: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ActorStats11 {
    pub hops: usize,
    pub isolation_checks: usize,
    pub isolation_failures: usize,
    pub suspensions: usize,
    pub completions: usize,
}

/// One actor: an executor token, isolated state, and a
/// job queue that runs one job at a time with
/// reentrancy at suspension points.
#[derive(Debug)]
pub struct Actor11 {
    pub id: u64,
    executor: ExecutorToken11,
    counter: i64,
    queue: Vec<ActorJob11>,
    stats: ActorStats11,
}

impl Actor11 {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            executor: 0xAC70_0000 + id,
            counter: 0,
            queue: Vec::new(),
            stats: ActorStats11::default(),
        }
    }

    pub fn executor11(&self) -> ExecutorToken11 {
        self.executor
    }

    pub fn stats(&self) -> ActorStats11 {
        self.stats
    }

    pub fn counter11(&self) -> i64 {
        self.counter
    }

    /// The `assumeIsolated` runtime check.
    pub fn assume_isolated11(
        &mut self,
        current: ExecutorToken11,
    ) -> Result<(), IsolationError11> {
        self.stats.isolation_checks += 1;
        if current == self.executor {
            Ok(())
        } else {
            self.stats.isolation_failures += 1;
            Err(IsolationError11::WrongExecutor {
                expected: self.executor,
                found: current,
            })
        }
    }

    /// Touch isolated state; only legal on the actor's
    /// executor.
    pub fn increment11(&mut self, current: ExecutorToken11) -> Result<i64, IsolationError11> {
        self.assume_isolated11(current)?;
        self.counter += 1;
        Ok(self.counter)
    }

    /// Hop a job onto the actor's executor.
    pub fn enqueue11(&mut self, job_id: u64, suspensions: usize) {
        self.queue.push(ActorJob11 {
            id: job_id,
            state: JobState11::Queued,
            suspensions_left: suspensions,
        });
        self.stats.hops += 1;
    }

    pub fn job_state11(&self, job_id: u64) -> Option<JobState11> {
        self.queue
            .iter()
            .find(|j| j.id == job_id)
            .map(|j| j.state)
    }

    /// Run the executor until every job is done. A job
    /// runs to its next suspension point, then the
    /// next queued job runs (reentrancy); suspended
    /// jobs resume after the jobs queued behind them
    /// have had a turn. Returns job ids in completion
    /// order.
    pub fn run_executor11(&mut self) -> Vec<u64> {
        let mut completed = Vec::new();
        loop {
            let Some(index) = self
                .queue
                .iter()
                .position(|j| j.state == JobState11::Queued || j.state == JobState11::Suspended)
            else {
                break;
            };
            let job = &mut self.queue[index];
            job.state = JobState11::Running;
            if job.suspensions_left > 0 {
                job.suspensions_left -= 1;
                job.state = JobState11::Suspended;
                self.stats.suspensions += 1;
                // Move behind the other waiting jobs.
                let job = self.queue.remove(index);
                self.queue.push(job);
            } else {
                job.state = JobState11::Done;
                completed.push(job.id);
                self.stats.completions += 1;
                self.counter += 1;
            }
        }
        completed
    }
}

/// A registry of actors for boundary checks by id.
#[derive(Debug, Default)]
pub struct ActorRegistry11 {
    actors: HashMap<u64, Actor11>,
}

impl ActorRegistry11 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register11(&mut self, id: u64) -> ExecutorToken11 {
        let actor = Actor11::new(id);
        let token = actor.executor11();
        self.actors.insert(id, actor);
        token
    }

    pub fn increment_on11(
        &mut self,
        actor_id: u64,
        current: ExecutorToken11,
    ) -> Result<i64, IsolationError11> {
        self.actors
            .get_mut(&actor_id)
            .ok_or(IsolationError11::UnknownActor(actor_id))?
            .increment11(current)
    }
}

// ---------------------------------------------------------------
// Bridged string storage sharing
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StringStats11 {
    pub zero_copy_bridges: usize,
    pub copying_bridges: usize,
    pub cow_copies: usize,
    pub substring_shares: usize,
}

/// Storage shared between a Swift string and its
/// bridged `NSString` view.
#[derive(Debug)]
struct Storage11 {
    bytes: Vec<u8>,
    /// A bridged NSString holds this storage.
    bridged: bool,
}

/// A Swift string over shared storage with an offset
/// and length window (substrings share the parent).
#[derive(Debug, Clone)]
pub struct SwiftString11 {
    storage: std::rc::Rc<std::cell::RefCell<Storage11>>,
    offset: usize,
    len: usize,
    stats: StringStats11,
}

impl SwiftString11 {
    pub fn new(text: &str) -> Self {
        Self {
            storage: std::rc::Rc::new(std::cell::RefCell::new(Storage11 {
                bytes: text.as_bytes().to_vec(),
                bridged: false,
            })),
            offset: 0,
            len: text.len(),
            stats: StringStats11::default(),
        }
    }

    pub fn stats(&self) -> StringStats11 {
        self.stats
    }

    pub fn is_ascii11(&self) -> bool {
        self.storage.borrow().bytes[self.offset..self.offset + self.len]
            .iter()
            .all(|b| b.is_ascii())
    }

    pub fn text11(&self) -> String {
        let storage = self.storage.borrow();
        String::from_utf8_lossy(&storage.bytes[self.offset..self.offset + self.len])
            .into_owned()
    }

    pub fn utf8_count11(&self) -> usize {
        self.len
    }

    /// Bridge to `NSString`. Contiguous ASCII storage
    /// bridges zero-copy (the NSString shares the
    /// buffer and is marked bridged); anything else
    /// copies into a fresh bridged buffer. Returns the
    /// bridged string's text and whether it copied.
    pub fn bridge11(&mut self) -> (String, bool) {
        let zero_copy = self.is_ascii11() && self.offset == 0;
        if zero_copy {
            self.storage.borrow_mut().bridged = true;
            self.stats.zero_copy_bridges += 1;
            (self.text11(), false)
        } else {
            self.stats.copying_bridges += 1;
            (self.text11(), true)
        }
    }

    pub fn is_bridged11(&self) -> bool {
        self.storage.borrow().bridged
    }

    /// Whether mutation must copy first: the storage
    /// is shared with another string or a bridged
    /// NSString.
    pub fn needs_cow11(&self) -> bool {
        std::rc::Rc::strong_count(&self.storage) > 1 || self.is_bridged11()
    }

    fn ensure_unique11(&mut self) {
        if self.needs_cow11() {
            let text = self.text11();
            self.storage = std::rc::Rc::new(std::cell::RefCell::new(Storage11 {
                bytes: text.into_bytes(),
                bridged: false,
            }));
            self.offset = 0;
            self.len = self.storage.borrow().bytes.len();
            self.stats.cow_copies += 1;
        }
    }

    pub fn append11(&mut self, suffix: &str) {
        self.ensure_unique11();
        let mut storage = self.storage.borrow_mut();
        storage.bytes.truncate(self.offset + self.len);
        storage.bytes.extend_from_slice(suffix.as_bytes());
        self.len += suffix.len();
    }

    /// A substring sharing this storage at an offset;
    /// non-ASCII boundaries are refused.
    pub fn substring11(&mut self, start: usize, len: usize) -> Option<SwiftString11> {
        if start + len > self.len {
            return None;
        }
        let text = self.text11();
        if !text.is_char_boundary(start) || !text.is_char_boundary(start + len) {
            return None;
        }
        self.stats.substring_shares += 1;
        Some(SwiftString11 {
            storage: std::rc::Rc::clone(&self.storage),
            offset: self.offset + start,
            len,
            stats: StringStats11::default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accessor_realizes_once_and_caches() {
        let mut cache = MetadataCache11::new();
        cache.register11("Int", &[], 8, 8);
        let first = cache.access11("Int", &[]).unwrap();
        assert_eq!(first.stride, 8);
        let second = cache.access11("Int", &[]).unwrap();
        assert_eq!(first, second);
        assert_eq!(cache.stats().realizations, 1);
        assert_eq!(cache.stats().cache_hits, 1);
        assert!(cache.is_realized11("Int", &[]));
    }

    #[test]
    fn generic_arguments_key_separately() {
        let mut cache = MetadataCache11::new();
        cache.register11("Array", &["Int"], 8, 8);
        cache.register11("Array", &["String"], 8, 8);
        cache.access11("Array", &["Int"]).unwrap();
        cache.access11("Array", &["String"]).unwrap();
        cache.access11("Array", &["Int"]).unwrap();
        assert_eq!(cache.stats().realizations, 2);
        assert_eq!(cache.stats().cache_hits, 1);
        assert_eq!(
            cache.access11("Array", &["Bool"]),
            Err(MetadataError11::UnknownType)
        );
    }

    #[test]
    fn stride_rounds_up_to_alignment() {
        let mut cache = MetadataCache11::new();
        cache.register11("Pair", &[], 9, 8);
        assert_eq!(cache.access11("Pair", &[]).unwrap().stride, 16);
    }

    #[test]
    fn access_during_realization_is_observed_and_completes() {
        let mut cache = MetadataCache11::new();
        cache.register11("Node", &[], 16, 8);
        cache.begin_realization11("Node", &[]).unwrap();
        assert!(!cache.is_realized11("Node", &[]));
        let metadata = cache.access11("Node", &[]).unwrap();
        assert_eq!(metadata.size, 16);
        assert_eq!(cache.stats().incomplete_observations, 1);
        assert_eq!(cache.stats().realizations, 1);
        assert!(cache.begin_realization11("Nope", &[]).is_err());
    }

    fn table() -> WitnessTable11 {
        WitnessTable11 {
            protocol: "Drawable".into(),
            conforming_type: "Circle".into(),
            witnesses: HashMap::from([("draw".to_string(), 1u64)]),
        }
    }

    #[test]
    fn shared_witness_table_copies_on_write() {
        let mut a = CowWitness11::new(table());
        let b = a.clone();
        assert!(a.is_shared11());
        assert!(a.set_witness11("draw", 2));
        assert_eq!(a.witness11("draw"), Some(2));
        assert_eq!(b.witness11("draw"), Some(1));
        assert_eq!(a.stats().copies, 1);
    }

    #[test]
    fn unique_witness_table_writes_in_place() {
        let mut a = CowWitness11::new(table());
        assert!(!a.set_witness11("draw", 5));
        assert_eq!(a.stats().in_place_writes, 1);
        assert_eq!(a.stats().copies, 0);
    }

    #[test]
    fn isolation_check_accepts_only_the_actor_executor() {
        let mut actor = Actor11::new(1);
        let own = actor.executor11();
        assert_eq!(actor.increment11(own).unwrap(), 1);
        let err = actor.increment11(999).unwrap_err();
        assert_eq!(
            err,
            IsolationError11::WrongExecutor {
                expected: own,
                found: 999
            }
        );
        assert_eq!(actor.counter11(), 1);
        assert_eq!(actor.stats().isolation_failures, 1);
    }

    #[test]
    fn suspended_job_lets_the_next_job_run() {
        let mut actor = Actor11::new(2);
        actor.enqueue11(1, 1);
        actor.enqueue11(2, 0);
        let order = actor.run_executor11();
        // Job 1 suspends, job 2 completes, job 1
        // resumes and completes.
        assert_eq!(order, vec![2, 1]);
        assert_eq!(actor.job_state11(1), Some(JobState11::Done));
        assert_eq!(actor.stats().suspensions, 1);
        assert_eq!(actor.stats().completions, 2);
        assert_eq!(actor.counter11(), 2);
    }

    #[test]
    fn registry_routes_boundary_checks() {
        let mut registry = ActorRegistry11::new();
        let token = registry.register11(7);
        assert_eq!(registry.increment_on11(7, token).unwrap(), 1);
        assert!(registry.increment_on11(7, token + 1).is_err());
        assert_eq!(
            registry.increment_on11(8, token),
            Err(IsolationError11::UnknownActor(8))
        );
    }

    #[test]
    fn ascii_string_bridges_zero_copy() {
        let mut s = SwiftString11::new("hello");
        let (text, copied) = s.bridge11();
        assert_eq!(text, "hello");
        assert!(!copied);
        assert!(s.is_bridged11());
        assert_eq!(s.stats().zero_copy_bridges, 1);
    }

    #[test]
    fn non_ascii_string_bridges_with_a_copy() {
        let mut s = SwiftString11::new("héllo");
        let (text, copied) = s.bridge11();
        assert_eq!(text, "héllo");
        assert!(copied);
        assert!(!s.is_bridged11());
    }

    #[test]
    fn mutating_a_bridged_string_copies_first() {
        let mut s = SwiftString11::new("hello");
        s.bridge11();
        assert!(s.needs_cow11());
        s.append11(" world");
        assert_eq!(s.text11(), "hello world");
        assert_eq!(s.stats().cow_copies, 1);
        assert!(!s.is_bridged11());
        // A second append is in place now.
        s.append11("!");
        assert_eq!(s.stats().cow_copies, 1);
        assert_eq!(s.utf8_count11(), 12);
    }

    #[test]
    fn substring_shares_storage_until_mutated() {
        let mut s = SwiftString11::new("hello world");
        let mut sub = s.substring11(6, 5).unwrap();
        assert_eq!(sub.text11(), "world");
        assert!(sub.needs_cow11());
        sub.append11("!");
        assert_eq!(sub.text11(), "world!");
        assert_eq!(s.text11(), "hello world");
        assert_eq!(sub.stats().cow_copies, 1);
        assert!(s.substring11(0, 99).is_none());
        let mut accented = SwiftString11::new("héllo");
        // Byte 2 splits the two-byte é.
        assert!(accented.substring11(0, 2).is_none());
    }
}
