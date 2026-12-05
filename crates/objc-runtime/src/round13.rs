//! Round 13: associated-object storage policies with atomicity and
//! copy snapshots, transactional method swizzling, protocol
//! conformance memoization with negative-entry invalidation,
//! autorelease pool drain ordering under dealloc reentrancy.

use std::collections::{HashMap, HashSet};

// ---------- Associated objects ----------

/// `objc_AssociationPolicy` values, modeled by their memory and
/// atomicity semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssocPolicy13 {
    Assign,
    RetainNonatomic,
    CopyNonatomic,
    Retain,
    Copy,
}

impl AssocPolicy13 {
    pub fn is_atomic13(self) -> bool {
        matches!(self, AssocPolicy13::Retain | AssocPolicy13::Copy)
    }
    pub fn retains13(self) -> bool {
        matches!(self, AssocPolicy13::RetainNonatomic | AssocPolicy13::Retain)
    }
    pub fn copies13(self) -> bool {
        matches!(self, AssocPolicy13::CopyNonatomic | AssocPolicy13::Copy)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssocGet13 {
    Value(u64),
    Missing,
    /// An assign association whose value has deallocated. Real
    /// ObjC would hand back a dangling pointer; the store reports
    /// it instead of pretending the value is still there.
    Dangling(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssocError13 {
    UnknownValue(u64),
    DeadValue(u64),
    UnknownHost(u64),
}

#[derive(Debug, Clone)]
struct AssocValue13 {
    refcount: u32,
    payload: Vec<u8>,
    alive: bool,
}

#[derive(Debug, Clone)]
struct AssocEntry13 {
    value: u64,
    policy: AssocPolicy13,
    seq: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssocStats13 {
    pub sets: u64,
    pub copies_made: u64,
    pub retains: u64,
    pub releases: u64,
    pub lock_acquisitions: u64,
    pub dangling_gets: u64,
    pub dealloc_sweeps: u64,
}

/// Associated-object store over a value ledger. Copy policies
/// snapshot the payload into a fresh value, so later mutation of
/// the source cannot leak into the association. Retain policies
/// bump the ledger refcount; assign stores the raw id and reports
/// dangling after the value dies. Atomic policies take the store
/// lock (counted); nonatomic ones do not. Replacing an entry
/// releases the old value under the old policy, and deallocating
/// a host releases its associations in reverse insertion order.
#[derive(Debug, Default)]
pub struct AssocStore13 {
    values: HashMap<u64, AssocValue13>,
    hosts: HashMap<u64, HashMap<u64, AssocEntry13>>,
    next_value: u64,
    next_seq: u64,
    pub stats: AssocStats13,
}

impl AssocStore13 {
    pub fn new13() -> Self {
        Self::default()
    }

    /// Create a value with refcount 1 (the creator's reference).
    pub fn new_value13(&mut self, payload: &[u8]) -> u64 {
        self.next_value += 1;
        let id = self.next_value;
        self.values.insert(
            id,
            AssocValue13 {
                refcount: 1,
                payload: payload.to_vec(),
                alive: true,
            },
        );
        id
    }

    pub fn mutate_value13(&mut self, value: u64, payload: &[u8]) -> Result<(), AssocError13> {
        let v = self
            .values
            .get_mut(&value)
            .ok_or(AssocError13::UnknownValue(value))?;
        if !v.alive {
            return Err(AssocError13::DeadValue(value));
        }
        v.payload = payload.to_vec();
        Ok(())
    }

    pub fn payload13(&self, value: u64) -> Option<&[u8]> {
        self.values
            .get(&value)
            .filter(|v| v.alive)
            .map(|v| v.payload.as_slice())
    }

    pub fn refcount13(&self, value: u64) -> Option<u32> {
        self.values.get(&value).map(|v| v.refcount)
    }

    pub fn is_alive13(&self, value: u64) -> bool {
        self.values.get(&value).map(|v| v.alive).unwrap_or(false)
    }

    fn retain13(&mut self, value: u64) {
        if let Some(v) = self.values.get_mut(&value) {
            v.refcount += 1;
            self.stats.retains += 1;
        }
    }

    fn release13(&mut self, value: u64) {
        if let Some(v) = self.values.get_mut(&value) {
            v.refcount = v.refcount.saturating_sub(1);
            self.stats.releases += 1;
            if v.refcount == 0 {
                v.alive = false;
            }
        }
    }

    /// Release an external (non-association) reference.
    pub fn release_external13(&mut self, value: u64) -> Result<(), AssocError13> {
        if !self.values.contains_key(&value) {
            return Err(AssocError13::UnknownValue(value));
        }
        self.release13(value);
        Ok(())
    }

    fn release_entry13(&mut self, entry: &AssocEntry13) {
        if entry.policy.retains13() || entry.policy.copies13() {
            self.release13(entry.value);
        }
    }

    /// Set or clear (value = None) an association. The old entry,
    /// if any, is released under its own policy after the new one
    /// is installed, matching `objc_setAssociatedObject`.
    pub fn set13(
        &mut self,
        host: u64,
        key: u64,
        value: Option<u64>,
        policy: AssocPolicy13,
    ) -> Result<(), AssocError13> {
        if policy.is_atomic13() {
            self.stats.lock_acquisitions += 1;
        }
        let stored = match value {
            None => None,
            Some(v) => {
                let source = self
                    .values
                    .get(&v)
                    .ok_or(AssocError13::UnknownValue(v))?;
                if !source.alive {
                    return Err(AssocError13::DeadValue(v));
                }
                if policy.copies13() {
                    let payload = source.payload.clone();
                    self.next_value += 1;
                    let snapshot = self.next_value;
                    self.values.insert(
                        snapshot,
                        AssocValue13 {
                            refcount: 1,
                            payload,
                            alive: true,
                        },
                    );
                    self.stats.copies_made += 1;
                    Some(snapshot)
                } else if policy.retains13() {
                    self.retain13(v);
                    Some(v)
                } else {
                    Some(v)
                }
            }
        };
        self.next_seq += 1;
        let seq = self.next_seq;
        let old = {
            let entries = self.hosts.entry(host).or_default();
            match stored {
                Some(v) => entries.insert(
                    key,
                    AssocEntry13 {
                        value: v,
                        policy,
                        seq,
                    },
                ),
                None => entries.remove(&key),
            }
        };
        if let Some(old_entry) = old {
            self.release_entry13(&old_entry);
        }
        self.stats.sets += 1;
        Ok(())
    }

    pub fn get13(&mut self, host: u64, key: u64) -> AssocGet13 {
        let entry = match self.hosts.get(&host).and_then(|m| m.get(&key)) {
            Some(e) => e.clone(),
            None => return AssocGet13::Missing,
        };
        if entry.policy.is_atomic13() {
            self.stats.lock_acquisitions += 1;
        }
        if self.is_alive13(entry.value) {
            AssocGet13::Value(entry.value)
        } else {
            self.stats.dangling_gets += 1;
            AssocGet13::Dangling(entry.value)
        }
    }

    /// Deallocate a host: release every association in reverse
    /// insertion order. Returns the released value ids in release
    /// order (assign entries release nothing and are omitted).
    pub fn dealloc_host13(&mut self, host: u64) -> Result<Vec<u64>, AssocError13> {
        let entries = self
            .hosts
            .remove(&host)
            .ok_or(AssocError13::UnknownHost(host))?;
        let mut ordered: Vec<AssocEntry13> = entries.into_values().collect();
        ordered.sort_by_key(|e| std::cmp::Reverse(e.seq));
        let mut released = Vec::new();
        for entry in &ordered {
            if entry.policy.retains13() || entry.policy.copies13() {
                released.push(entry.value);
                self.release13(entry.value);
            }
        }
        self.stats.dealloc_sweeps += 1;
        Ok(released)
    }

    pub fn association_count13(&self, host: u64) -> usize {
        self.hosts.get(&host).map(|m| m.len()).unwrap_or(0)
    }
}

// ---------- Transactional swizzling ----------

#[derive(Debug, Clone)]
struct SwizzleClass13 {
    superclass: Option<String>,
    methods: HashMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwizzleError13 {
    UnknownClass(String),
    UnknownSelector { class: String, selector: String },
    SameSelector(String),
    Conflict { expected: u64, found: u64 },
    AlreadyFinished,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwizzleStats13 {
    pub committed: u64,
    pub aborted: u64,
    pub conflicts: u64,
    pub add_downs: u64,
    pub dispatches: u64,
}

/// A method table with generation-stamped swizzle transactions.
/// Preparing a transaction adds inherited IMPs down into the class
/// (so the superclass is never touched) and stamps the table
/// generation. Committing swaps both IMPs and bumps the
/// generation; a commit whose stamp is stale refuses with a
/// conflict, so two overlapping transactions cannot interleave
/// into a half-swapped pair. Aborting removes the added-down
/// entries and leaves dispatch exactly as it was. Dispatch during
/// a prepared transaction sees the original IMPs.
#[derive(Debug, Default)]
pub struct MethodTable13 {
    classes: HashMap<String, SwizzleClass13>,
    generation: u64,
    pub stats: SwizzleStats13,
}

impl MethodTable13 {
    pub fn new13() -> Self {
        Self::default()
    }

    pub fn add_class13(&mut self, name: &str, superclass: Option<&str>) {
        self.classes.insert(
            name.to_string(),
            SwizzleClass13 {
                superclass: superclass.map(|s| s.to_string()),
                methods: HashMap::new(),
            },
        );
    }

    pub fn add_method13(&mut self, class: &str, selector: &str, imp: u64) {
        if let Some(c) = self.classes.get_mut(class) {
            c.methods.insert(selector.to_string(), imp);
        }
    }

    pub fn generation13(&self) -> u64 {
        self.generation
    }

    fn resolve13(&self, class: &str, selector: &str) -> Option<(String, u64)> {
        let mut current = Some(class.to_string());
        while let Some(name) = current {
            let c = self.classes.get(&name)?;
            if let Some(imp) = c.methods.get(selector) {
                return Some((name, *imp));
            }
            current = c.superclass.clone();
        }
        None
    }

    /// Resolve a selector to its IMP, walking the superclass chain.
    pub fn dispatch13(&mut self, class: &str, selector: &str) -> Option<u64> {
        self.stats.dispatches += 1;
        self.resolve13(class, selector).map(|(_, imp)| imp)
    }

    pub fn own_imp13(&self, class: &str, selector: &str) -> Option<u64> {
        self.classes.get(class).and_then(|c| c.methods.get(selector).copied())
    }

    /// Begin a swizzle transaction on `class` between two
    /// selectors. Inherited IMPs are added down first.
    pub fn begin_swizzle13(
        &mut self,
        class: &str,
        sel_a: &str,
        sel_b: &str,
    ) -> Result<SwizzleTxn13, SwizzleError13> {
        if sel_a == sel_b {
            return Err(SwizzleError13::SameSelector(sel_a.to_string()));
        }
        if !self.classes.contains_key(class) {
            return Err(SwizzleError13::UnknownClass(class.to_string()));
        }
        let (owner_a, imp_a) = self.resolve13(class, sel_a).ok_or_else(|| {
            SwizzleError13::UnknownSelector {
                class: class.to_string(),
                selector: sel_a.to_string(),
            }
        })?;
        let (owner_b, imp_b) = self.resolve13(class, sel_b).ok_or_else(|| {
            SwizzleError13::UnknownSelector {
                class: class.to_string(),
                selector: sel_b.to_string(),
            }
        })?;
        let mut added_down = Vec::new();
        for (sel, owner, imp) in [(sel_a, owner_a, imp_a), (sel_b, owner_b, imp_b)] {
            if owner != class {
                self.classes
                    .get_mut(class)
                    .unwrap()
                    .methods
                    .insert(sel.to_string(), imp);
                added_down.push(sel.to_string());
                self.stats.add_downs += 1;
            }
        }
        Ok(SwizzleTxn13 {
            class: class.to_string(),
            sel_a: sel_a.to_string(),
            sel_b: sel_b.to_string(),
            imp_a,
            imp_b,
            added_down,
            base_generation: self.generation,
            finished: false,
        })
    }

    /// Commit: swap the pair and bump the generation. Refuses when
    /// another transaction committed since this one began.
    pub fn commit_swizzle13(
        &mut self,
        txn: &mut SwizzleTxn13,
    ) -> Result<Vec<String>, SwizzleError13> {
        if txn.finished {
            return Err(SwizzleError13::AlreadyFinished);
        }
        if txn.base_generation != self.generation {
            self.stats.conflicts += 1;
            return Err(SwizzleError13::Conflict {
                expected: txn.base_generation,
                found: self.generation,
            });
        }
        let class = self
            .classes
            .get_mut(&txn.class)
            .ok_or_else(|| SwizzleError13::UnknownClass(txn.class.clone()))?;
        class.methods.insert(txn.sel_a.clone(), txn.imp_b);
        class.methods.insert(txn.sel_b.clone(), txn.imp_a);
        self.generation += 1;
        txn.finished = true;
        self.stats.committed += 1;
        // Classes whose dispatch resolves through the swapped pair:
        // the class itself and every subclass.
        let mut invalidated = vec![txn.class.clone()];
        let mut frontier = vec![txn.class.clone()];
        while let Some(parent) = frontier.pop() {
            for (name, c) in &self.classes {
                if c.superclass.as_deref() == Some(parent.as_str())
                    && !invalidated.contains(name)
                {
                    invalidated.push(name.clone());
                    frontier.push(name.clone());
                }
            }
        }
        invalidated.sort();
        Ok(invalidated)
    }

    /// Abort: remove added-down entries; dispatch is unchanged.
    pub fn abort_swizzle13(&mut self, txn: &mut SwizzleTxn13) -> Result<(), SwizzleError13> {
        if txn.finished {
            return Err(SwizzleError13::AlreadyFinished);
        }
        if let Some(class) = self.classes.get_mut(&txn.class) {
            for sel in &txn.added_down {
                class.methods.remove(sel);
            }
        }
        txn.finished = true;
        self.stats.aborted += 1;
        Ok(())
    }

    /// Convenience: begin and commit in one step.
    pub fn exchange13(
        &mut self,
        class: &str,
        sel_a: &str,
        sel_b: &str,
    ) -> Result<Vec<String>, SwizzleError13> {
        let mut txn = self.begin_swizzle13(class, sel_a, sel_b)?;
        self.commit_swizzle13(&mut txn)
    }
}

#[derive(Debug, Clone)]
pub struct SwizzleTxn13 {
    class: String,
    sel_a: String,
    sel_b: String,
    imp_a: u64,
    imp_b: u64,
    added_down: Vec<String>,
    base_generation: u64,
    finished: bool,
}

impl SwizzleTxn13 {
    pub fn added_down13(&self) -> &[String] {
        &self.added_down
    }
    pub fn base_generation13(&self) -> u64 {
        self.base_generation
    }
}

// ---------- Conformance memoization ----------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoStats13 {
    pub hits: u64,
    pub misses: u64,
    pub inherited_hits: u64,
    pub invalidations: u64,
    pub negative_entries: u64,
}

#[derive(Debug, Clone)]
struct MemoEntry13 {
    conforms: bool,
    class_generation: u64,
    protocol_generation: u64,
}

/// Protocol conformance memoization with generation stamps.
/// Positive answers inherit: a subclass query reuses a superclass
/// positive without recomputing. Negative answers are cached too,
/// but a category adding conformance bumps the class generation
/// for that class and every subclass, and a protocol gaining a
/// parent bumps the protocol generation, so stale negatives are
/// dropped instead of served. Conformance itself is computed
/// over the class chain crossed with the protocol inheritance
/// closure.
#[derive(Debug, Default)]
pub struct ConformanceMemo13 {
    superclasses: HashMap<String, Option<String>>,
    adopted: HashMap<String, HashSet<String>>,
    protocol_parents: HashMap<String, HashSet<String>>,
    class_generations: HashMap<String, u64>,
    protocol_generations: HashMap<String, u64>,
    memo: HashMap<(String, String), MemoEntry13>,
    pub stats: MemoStats13,
}

impl ConformanceMemo13 {
    pub fn new13() -> Self {
        Self::default()
    }

    pub fn register_class13(&mut self, name: &str, superclass: Option<&str>, adopts: &[&str]) {
        self.superclasses
            .insert(name.to_string(), superclass.map(|s| s.to_string()));
        self.adopted.insert(
            name.to_string(),
            adopts.iter().map(|s| s.to_string()).collect(),
        );
        self.class_generations.insert(name.to_string(), 0);
    }

    pub fn register_protocol13(&mut self, name: &str, parents: &[&str]) {
        self.protocol_parents.insert(
            name.to_string(),
            parents.iter().map(|s| s.to_string()).collect(),
        );
        self.protocol_generations.insert(name.to_string(), 0);
    }

    fn class_chain13(&self, class: &str) -> Vec<String> {
        let mut chain = Vec::new();
        let mut current = Some(class.to_string());
        while let Some(name) = current {
            if chain.contains(&name) {
                break;
            }
            current = self.superclasses.get(&name).cloned().flatten();
            chain.push(name);
        }
        chain
    }

    fn protocol_closure13(&self, protocol: &str) -> HashSet<String> {
        let mut closure = HashSet::new();
        let mut stack = vec![protocol.to_string()];
        while let Some(p) = stack.pop() {
            if closure.insert(p.clone()) {
                if let Some(parents) = self.protocol_parents.get(&p) {
                    stack.extend(parents.iter().cloned());
                }
            }
        }
        closure
    }

    fn compute13(&self, class: &str, protocol: &str) -> bool {
        // Conforms when any class in the chain adopts the protocol
        // or a protocol that inherits from it.
        let mut adopted_closure = HashSet::new();
        for name in self.class_chain13(class) {
            if let Some(adopts) = self.adopted.get(&name) {
                for a in adopts {
                    adopted_closure.extend(self.protocol_closure13(a));
                }
            }
        }
        adopted_closure.contains(protocol)
    }

    fn generations13(&self, class: &str, protocol: &str) -> (u64, u64) {
        (
            self.class_generations.get(class).copied().unwrap_or(0),
            self.protocol_generations.get(protocol).copied().unwrap_or(0),
        )
    }

    fn fresh13(&self, class: &str, protocol: &str, entry: &MemoEntry13) -> bool {
        let (cg, pg) = self.generations13(class, protocol);
        entry.class_generation == cg && entry.protocol_generation == pg
    }

    pub fn conforms13(&mut self, class: &str, protocol: &str) -> bool {
        let key = (class.to_string(), protocol.to_string());
        if let Some(entry) = self.memo.get(&key).cloned() {
            if self.fresh13(class, protocol, &entry) {
                self.stats.hits += 1;
                return entry.conforms;
            }
            self.memo.remove(&key);
            self.stats.invalidations += 1;
        }
        // Positive inheritance: a fresh positive on any superclass
        // answers the subclass without a recompute.
        for ancestor in self.class_chain13(class).into_iter().skip(1) {
            let akey = (ancestor.clone(), protocol.to_string());
            if let Some(entry) = self.memo.get(&akey).cloned() {
                if entry.conforms && self.fresh13(&ancestor, protocol, &entry) {
                    self.stats.inherited_hits += 1;
                    let (cg, pg) = self.generations13(class, protocol);
                    self.memo.insert(
                        key,
                        MemoEntry13 {
                            conforms: true,
                            class_generation: cg,
                            protocol_generation: pg,
                        },
                    );
                    return true;
                }
            }
        }
        self.stats.misses += 1;
        let result = self.compute13(class, protocol);
        if !result {
            self.stats.negative_entries += 1;
        }
        let (cg, pg) = self.generations13(class, protocol);
        self.memo.insert(
            key,
            MemoEntry13 {
                conforms: result,
                class_generation: cg,
                protocol_generation: pg,
            },
        );
        result
    }

    fn bump_class_tree13(&mut self, class: &str) {
        // Bump the class and every subclass (their chain changed).
        let names: Vec<String> = self.superclasses.keys().cloned().collect();
        for name in names {
            if self.class_chain13(&name).iter().any(|c| c == class) {
                *self.class_generations.entry(name).or_insert(0) += 1;
            }
        }
    }

    /// A category adds a conformance to `class`. Negative memo
    /// entries for the class and its subclasses go stale.
    pub fn add_category_conformance13(&mut self, class: &str, protocol: &str) {
        self.adopted
            .entry(class.to_string())
            .or_default()
            .insert(protocol.to_string());
        self.bump_class_tree13(class);
    }

    /// A protocol gains a parent; memo entries go stale for the
    /// protocol, every protocol inheriting from it, and every
    /// protocol in its new closure (conformance to an ancestor
    /// can flip when a descendant gains that ancestor).
    pub fn add_protocol_parent13(&mut self, protocol: &str, parent: &str) {
        self.protocol_parents
            .entry(protocol.to_string())
            .or_default()
            .insert(parent.to_string());
        let closure = self.protocol_closure13(protocol);
        let names: Vec<String> = self.protocol_parents.keys().cloned().collect();
        for name in names {
            if closure.contains(&name) || self.protocol_closure13(&name).contains(protocol) {
                *self.protocol_generations.entry(name).or_insert(0) += 1;
            }
        }
    }

    pub fn memo_len13(&self) -> usize {
        self.memo.len()
    }
}

// ---------- Autorelease pool drain ordering ----------

pub const POOL_PAGE_CAPACITY_13: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PoolError13 {
    UnknownObject(u64),
    BadToken { token: u64, depth: usize },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DrainReport13 {
    /// Objects released, in release order.
    pub released: Vec<u64>,
    /// Objects whose refcount reached zero during the drain.
    pub deallocs: Vec<u64>,
    /// Objects autoreleased during the drain and deferred to the
    /// parent pool instead of being released immediately.
    pub deferred: Vec<u64>,
    pub pages_freed: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PoolStats13 {
    pub autoreleases: u64,
    pub releases: u64,
    pub deallocs: u64,
    pub deferred: u64,
    pub leaked_no_pool: u64,
    pub pages_allocated: u64,
    pub pages_reused: u64,
}

/// Autorelease pools with drain-time reentrancy. Pools are a
/// stack of pages (8 slots each); draining releases in reverse
/// insertion order. When a release deallocates an object, the
/// objects its dealloc autoreleases land in the parent pool, not
/// the draining one, so a drain always terminates with exactly
/// the objects that were in the pool when it started. Freed pages
/// are kept as a hot page for the next pool.
#[derive(Debug, Default)]
pub struct PoolStack13 {
    refcounts: HashMap<u64, u32>,
    on_dealloc: HashMap<u64, Vec<u64>>,
    pools: Vec<Vec<u64>>,
    hot_pages: usize,
    pub stats: PoolStats13,
}

impl PoolStack13 {
    pub fn new13() -> Self {
        Self::default()
    }

    pub fn new_object13(&mut self, id: u64, refcount: u32) {
        self.refcounts.insert(id, refcount);
    }

    /// Register objects that `id`'s dealloc autoreleases (its
    /// ivars, in real code).
    pub fn set_dealloc_autoreleases13(&mut self, id: u64, children: &[u64]) {
        self.on_dealloc.insert(id, children.to_vec());
    }

    pub fn refcount13(&self, id: u64) -> Option<u32> {
        self.refcounts.get(&id).copied()
    }

    pub fn depth13(&self) -> usize {
        self.pools.len()
    }

    /// Push a pool; returns its depth token.
    pub fn push13(&mut self) -> u64 {
        self.pools.push(Vec::new());
        self.pools.len() as u64
    }

    pub fn autorelease13(&mut self, id: u64) -> Result<(), PoolError13> {
        if !self.refcounts.contains_key(&id) {
            return Err(PoolError13::UnknownObject(id));
        }
        match self.pools.last_mut() {
            Some(pool) => {
                if pool.len() % POOL_PAGE_CAPACITY_13 == 0 {
                    if self.hot_pages > 0 {
                        self.hot_pages -= 1;
                        self.stats.pages_reused += 1;
                    } else {
                        self.stats.pages_allocated += 1;
                    }
                }
                pool.push(id);
                self.stats.autoreleases += 1;
                Ok(())
            }
            None => {
                self.stats.leaked_no_pool += 1;
                Ok(())
            }
        }
    }

    fn release_one13(&mut self, id: u64, report: &mut DrainReport13) {
        let rc = self.refcounts.get_mut(&id).expect("object known");
        *rc = rc.saturating_sub(1);
        self.stats.releases += 1;
        report.released.push(id);
        if *rc == 0 {
            self.stats.deallocs += 1;
            report.deallocs.push(id);
            if let Some(children) = self.on_dealloc.get(&id).cloned() {
                for child in children {
                    // Dealloc-time autoreleases go to the parent
                    // pool (the draining pool is already popped),
                    // or leak when there is none.
                    match self.pools.last_mut() {
                        Some(pool) => {
                            pool.push(child);
                            report.deferred.push(child);
                            self.stats.deferred += 1;
                        }
                        None => {
                            self.stats.leaked_no_pool += 1;
                        }
                    }
                }
            }
        }
    }

    /// Drain the top pool: release its objects in reverse
    /// insertion order. Dealloc side effects defer to the parent.
    pub fn drain13(&mut self) -> DrainReport13 {
        let mut report = DrainReport13::default();
        let pool = match self.pools.pop() {
            Some(p) => p,
            None => return report,
        };
        report.pages_freed = pool.len().div_ceil(POOL_PAGE_CAPACITY_13);
        self.hot_pages += report.pages_freed;
        for id in pool.iter().rev() {
            self.release_one13(*id, &mut report);
        }
        report
    }

    /// Drain pools down to (and including) the pool at `token`
    /// depth, innermost first. Returns one report per pool.
    pub fn pop_to13(&mut self, token: u64) -> Result<Vec<DrainReport13>, PoolError13> {
        if token == 0 || token as usize > self.pools.len() {
            return Err(PoolError13::BadToken {
                token,
                depth: self.pools.len(),
            });
        }
        let mut reports = Vec::new();
        while self.pools.len() >= token as usize {
            reports.push(self.drain13());
        }
        Ok(reports)
    }

    pub fn pool_sizes13(&self) -> Vec<usize> {
        self.pools.iter().map(|p| p.len()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ----- associated objects -----

    #[test]
    fn copy_policy_snapshots_payload() {
        let mut store = AssocStore13::new13();
        let value = store.new_value13(b"original");
        store.set13(1, 10, Some(value), AssocPolicy13::CopyNonatomic).unwrap();
        store.mutate_value13(value, b"mutated!").unwrap();
        let got = store.get13(1, 10);
        let snapshot = match got {
            AssocGet13::Value(id) => id,
            other => panic!("expected value, got {other:?}"),
        };
        assert_ne!(snapshot, value);
        assert_eq!(store.payload13(snapshot), Some(&b"original"[..]));
        assert_eq!(store.stats.copies_made, 1);
    }

    #[test]
    fn retain_and_replace_release_accounting() {
        let mut store = AssocStore13::new13();
        let a = store.new_value13(b"a");
        let b = store.new_value13(b"b");
        store.set13(1, 10, Some(a), AssocPolicy13::RetainNonatomic).unwrap();
        assert_eq!(store.refcount13(a), Some(2));
        store.set13(1, 10, Some(b), AssocPolicy13::RetainNonatomic).unwrap();
        assert_eq!(store.refcount13(a), Some(1));
        assert_eq!(store.refcount13(b), Some(2));
        store.set13(1, 10, None, AssocPolicy13::RetainNonatomic).unwrap();
        assert_eq!(store.refcount13(b), Some(1));
        assert_eq!(store.get13(1, 10), AssocGet13::Missing);
        store.release_external13(b).unwrap();
        assert!(!store.is_alive13(b));
    }

    #[test]
    fn assign_reports_dangling_after_value_death() {
        let mut store = AssocStore13::new13();
        let value = store.new_value13(b"weak-ish");
        store.set13(1, 10, Some(value), AssocPolicy13::Assign).unwrap();
        assert_eq!(store.refcount13(value), Some(1));
        assert_eq!(store.get13(1, 10), AssocGet13::Value(value));
        store.release_external13(value).unwrap();
        assert_eq!(store.get13(1, 10), AssocGet13::Dangling(value));
        assert_eq!(store.stats.dangling_gets, 1);
        assert_eq!(
            store.set13(1, 11, Some(value), AssocPolicy13::Assign),
            Err(AssocError13::DeadValue(value))
        );
    }

    #[test]
    fn atomic_policies_take_the_lock() {
        let mut store = AssocStore13::new13();
        let value = store.new_value13(b"v");
        store.set13(1, 10, Some(value), AssocPolicy13::RetainNonatomic).unwrap();
        store.get13(1, 10);
        assert_eq!(store.stats.lock_acquisitions, 0);
        store.set13(1, 10, Some(value), AssocPolicy13::Retain).unwrap();
        store.get13(1, 10);
        assert_eq!(store.stats.lock_acquisitions, 2);
    }

    #[test]
    fn dealloc_host_releases_in_reverse_insertion_order() {
        let mut store = AssocStore13::new13();
        let a = store.new_value13(b"a");
        let b = store.new_value13(b"b");
        let c = store.new_value13(b"c");
        store.set13(1, 10, Some(a), AssocPolicy13::RetainNonatomic).unwrap();
        store.set13(1, 11, Some(b), AssocPolicy13::Assign).unwrap();
        store.set13(1, 12, Some(c), AssocPolicy13::RetainNonatomic).unwrap();
        let released = store.dealloc_host13(1).unwrap();
        assert_eq!(released, vec![c, a]);
        assert_eq!(store.refcount13(a), Some(1));
        assert_eq!(store.refcount13(b), Some(1));
        assert_eq!(store.association_count13(1), 0);
        assert_eq!(store.dealloc_host13(1), Err(AssocError13::UnknownHost(1)));
    }

    // ----- swizzling -----

    fn swizzle_fixture13() -> MethodTable13 {
        let mut table = MethodTable13::new13();
        table.add_class13("Base", None);
        table.add_method13("Base", "greet", 100);
        table.add_method13("Base", "farewell", 200);
        table.add_class13("Sub", Some("Base"));
        table.add_method13("Sub", "greet", 101);
        table.add_class13("Leaf", Some("Sub"));
        table
    }

    #[test]
    fn exchange_swaps_and_reports_subclasses() {
        let mut table = swizzle_fixture13();
        let invalidated = table.exchange13("Sub", "greet", "farewell").unwrap();
        assert_eq!(invalidated, vec!["Leaf".to_string(), "Sub".to_string()]);
        assert_eq!(table.dispatch13("Sub", "greet"), Some(200));
        assert_eq!(table.dispatch13("Sub", "farewell"), Some(101));
        assert_eq!(table.dispatch13("Leaf", "greet"), Some(200));
        // Base is untouched: farewell was added down, not swapped there.
        assert_eq!(table.dispatch13("Base", "greet"), Some(100));
        assert_eq!(table.dispatch13("Base", "farewell"), Some(200));
        assert_eq!(table.stats.add_downs, 1);
        assert_eq!(table.generation13(), 1);
    }

    #[test]
    fn dispatch_during_prepare_sees_originals() {
        let mut table = swizzle_fixture13();
        let mut txn = table.begin_swizzle13("Sub", "greet", "farewell").unwrap();
        assert_eq!(txn.added_down13(), &["farewell".to_string()]);
        assert_eq!(table.dispatch13("Sub", "greet"), Some(101));
        assert_eq!(table.dispatch13("Sub", "farewell"), Some(200));
        table.commit_swizzle13(&mut txn).unwrap();
        assert_eq!(table.dispatch13("Sub", "greet"), Some(200));
        assert_eq!(
            table.commit_swizzle13(&mut txn),
            Err(SwizzleError13::AlreadyFinished)
        );
    }

    #[test]
    fn abort_removes_added_down_entries() {
        let mut table = swizzle_fixture13();
        let mut txn = table.begin_swizzle13("Sub", "greet", "farewell").unwrap();
        assert_eq!(table.own_imp13("Sub", "farewell"), Some(200));
        table.abort_swizzle13(&mut txn).unwrap();
        assert_eq!(table.own_imp13("Sub", "farewell"), None);
        assert_eq!(table.dispatch13("Sub", "greet"), Some(101));
        assert_eq!(table.generation13(), 0);
        assert_eq!(table.stats.aborted, 1);
    }

    #[test]
    fn overlapping_transactions_conflict_on_commit() {
        let mut table = swizzle_fixture13();
        let mut first = table.begin_swizzle13("Sub", "greet", "farewell").unwrap();
        let mut second = table.begin_swizzle13("Base", "greet", "farewell").unwrap();
        table.commit_swizzle13(&mut first).unwrap();
        assert_eq!(
            table.commit_swizzle13(&mut second),
            Err(SwizzleError13::Conflict {
                expected: 0,
                found: 1
            })
        );
        assert_eq!(table.stats.conflicts, 1);
        // Second transaction can still abort cleanly.
        table.abort_swizzle13(&mut second).unwrap();
        assert_eq!(table.dispatch13("Base", "greet"), Some(100));
    }

    #[test]
    fn swizzle_refuses_unknown_and_same_selectors() {
        let mut table = swizzle_fixture13();
        assert_eq!(
            table.exchange13("Sub", "greet", "greet"),
            Err(SwizzleError13::SameSelector("greet".to_string()))
        );
        assert_eq!(
            table.exchange13("Sub", "greet", "missing"),
            Err(SwizzleError13::UnknownSelector {
                class: "Sub".to_string(),
                selector: "missing".to_string()
            })
        );
        assert_eq!(
            table.exchange13("Nope", "greet", "farewell"),
            Err(SwizzleError13::UnknownClass("Nope".to_string()))
        );
    }

    // ----- conformance memo -----

    fn memo_fixture13() -> ConformanceMemo13 {
        let mut memo = ConformanceMemo13::new13();
        memo.register_protocol13("Drawable", &[]);
        memo.register_protocol13("Shape", &["Drawable"]);
        memo.register_protocol13("Printable", &[]);
        memo.register_class13("Base", None, &["Shape"]);
        memo.register_class13("Sub", Some("Base"), &[]);
        memo.register_class13("Other", None, &[]);
        memo
    }

    #[test]
    fn conformance_flows_through_protocol_inheritance() {
        let mut memo = memo_fixture13();
        assert!(memo.conforms13("Base", "Shape"));
        assert!(memo.conforms13("Base", "Drawable"));
        assert!(!memo.conforms13("Base", "Printable"));
        assert!(memo.conforms13("Sub", "Drawable"));
        assert!(!memo.conforms13("Other", "Drawable"));
        assert_eq!(memo.stats.negative_entries, 2);
    }

    #[test]
    fn memo_hits_and_positive_inheritance() {
        let mut memo = memo_fixture13();
        assert!(memo.conforms13("Base", "Drawable"));
        assert!(memo.conforms13("Base", "Drawable"));
        assert_eq!(memo.stats.hits, 1);
        assert!(memo.conforms13("Sub", "Drawable"));
        assert_eq!(memo.stats.inherited_hits, 1);
        assert_eq!(memo.stats.misses, 1);
    }

    #[test]
    fn category_conformance_invalidates_negatives() {
        let mut memo = memo_fixture13();
        assert!(!memo.conforms13("Sub", "Printable"));
        assert!(!memo.conforms13("Sub", "Printable"));
        assert_eq!(memo.stats.hits, 1);
        memo.add_category_conformance13("Base", "Printable");
        assert!(memo.conforms13("Sub", "Printable"));
        assert_eq!(memo.stats.invalidations, 1);
        assert!(memo.conforms13("Base", "Printable"));
    }

    #[test]
    fn protocol_parent_addition_invalidates() {
        let mut memo = memo_fixture13();
        assert!(!memo.conforms13("Base", "Printable"));
        memo.add_protocol_parent13("Shape", "Printable");
        assert!(memo.conforms13("Base", "Printable"));
        assert_eq!(memo.stats.invalidations, 1);
        assert!(memo.conforms13("Sub", "Printable"));
    }

    // ----- pools -----

    #[test]
    fn drain_releases_in_reverse_order() {
        let mut pools = PoolStack13::new13();
        for id in [1u64, 2, 3] {
            pools.new_object13(id, 1);
        }
        pools.push13();
        for id in [1u64, 2, 3] {
            pools.autorelease13(id).unwrap();
        }
        let report = pools.drain13();
        assert_eq!(report.released, vec![3, 2, 1]);
        assert_eq!(report.deallocs, vec![3, 2, 1]);
        assert_eq!(report.pages_freed, 1);
        assert_eq!(pools.depth13(), 0);
    }

    #[test]
    fn dealloc_autoreleases_defer_to_parent_pool() {
        let mut pools = PoolStack13::new13();
        pools.new_object13(1, 1);
        pools.new_object13(2, 1);
        pools.new_object13(3, 2);
        pools.set_dealloc_autoreleases13(2, &[3]);
        pools.push13(); // parent
        pools.push13(); // inner
        pools.autorelease13(1).unwrap();
        pools.autorelease13(2).unwrap();
        let inner = pools.drain13();
        assert_eq!(inner.released, vec![2, 1]);
        assert_eq!(inner.deferred, vec![3]);
        assert_eq!(pools.refcount13(3), Some(2));
        assert_eq!(pools.pool_sizes13(), vec![1]);
        let parent = pools.drain13();
        assert_eq!(parent.released, vec![3]);
        assert_eq!(pools.refcount13(3), Some(1));
    }

    #[test]
    fn pop_to_drains_innermost_first_and_pages_reuse() {
        let mut pools = PoolStack13::new13();
        for id in 1..=10u64 {
            pools.new_object13(id, 1);
        }
        let outer = pools.push13();
        pools.autorelease13(1).unwrap();
        pools.push13();
        for id in 2..=10u64 {
            pools.autorelease13(id).unwrap();
        }
        assert_eq!(pools.stats.pages_allocated, 3); // 1 + 2 pages
        let reports = pools.pop_to13(outer).unwrap();
        assert_eq!(reports.len(), 2);
        assert_eq!(reports[0].released.len(), 9);
        assert_eq!(reports[1].released, vec![1]);
        assert_eq!(pools.depth13(), 0);
        pools.push13();
        pools.autorelease13(1).unwrap();
        assert_eq!(pools.stats.pages_reused, 1);
        assert_eq!(
            pools.pop_to13(99),
            Err(PoolError13::BadToken {
                token: 99,
                depth: 1
            })
        );
    }

    #[test]
    fn no_pool_autorelease_counts_as_leak() {
        let mut pools = PoolStack13::new13();
        pools.new_object13(1, 1);
        pools.autorelease13(1).unwrap();
        assert_eq!(pools.stats.leaked_no_pool, 1);
        assert_eq!(pools.refcount13(1), Some(1));
        assert_eq!(
            pools.autorelease13(42),
            Err(PoolError13::UnknownObject(42))
        );
        let empty = pools.drain13();
        assert!(empty.released.is_empty());
    }
}
