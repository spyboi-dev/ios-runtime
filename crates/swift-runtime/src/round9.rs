//! Swift round 9 (Milestone 94): generic specialization
//! caching keyed by witness identity, existential heap
//! promotion with value-witness dispatch and copy-on-write,
//! structured task-group cancellation, and key-path
//! component evaluation.
//!
//! A specialization is identified by the generic function,
//! the type metadata of its arguments, and the witness
//! tables passed for its requirements. Two calls with the
//! same type arguments but different witness tables are
//! different specializations: the witnesses decide layout
//! and dispatch inside the body, so the cache keys on
//! witness identity, not just on types. The cache is
//! bounded and evicts least-recently-used entries.
//!
//! Existentials hold values inline in a three-word buffer
//! when the value fits, and in a heap box otherwise.
//! Round 8 modeled the layout; this round drives the
//! value witnesses: copying an inline value runs
//! initialize-with-copy, copying a boxed value retains the
//! box, mutating a shared box copies it first
//! (copy-on-write), and destroying the last reference runs
//! destroy. Every witness call is counted, so the cost
//! difference between inline and boxed storage is visible.
//!
//! Task groups are structured: the group does not finish
//! until every child is terminal, the first child error
//! cancels its siblings, and parent cancellation
//! propagates to children cooperatively — a child observes
//! cancellation at its next suspension or explicit check,
//! and a child that never suspends runs to completion.
//! Results arrive in completion order, the way
//! `for await` over a task group yields them.
//!
//! Key paths compose property, subscript, optional-chain,
//! and computed components. Reading through a nil optional
//! chain yields nil; writing through one does nothing;
//! writing through a computed component is refused.

use std::collections::HashMap;

use crate::{SwiftError, ValueWitnessTable};

// ---------------------------------------------------------------
// Generic specialization cache
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TypeArg9 {
    pub nominal: String,
    pub metadata: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SpecKey9 {
    function: String,
    args: Vec<TypeArg9>,
    witnesses: Vec<u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpecStats9 {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub entries: usize,
}

/// Bounded LRU cache of generic specializations. Identity
/// includes witness table ids: same types, different
/// witnesses, different entry.
#[derive(Debug)]
pub struct SpecCache9 {
    capacity: usize,
    entries: HashMap<SpecKey9, (u64, u64)>, // key -> (spec id, last-used tick)
    next_id: u64,
    tick: u64,
    stats: SpecStats9,
}

impl SpecCache9 {
    pub fn new9(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: HashMap::new(),
            next_id: 0,
            tick: 0,
            stats: SpecStats9::default(),
        }
    }

    pub fn stats9(&self) -> SpecStats9 {
        SpecStats9 {
            entries: self.entries.len(),
            ..self.stats
        }
    }

    fn key9(function: &str, args: &[TypeArg9], witnesses: &[u64]) -> SpecKey9 {
        SpecKey9 {
            function: function.to_string(),
            args: args.to_vec(),
            witnesses: witnesses.to_vec(),
        }
    }

    /// Look up a specialization without creating one.
    pub fn lookup9(&mut self, function: &str, args: &[TypeArg9], witnesses: &[u64]) -> Option<u64> {
        self.tick += 1;
        let key = Self::key9(function, args, witnesses);
        match self.entries.get_mut(&key) {
            Some((id, used)) => {
                *used = self.tick;
                self.stats.hits += 1;
                Some(*id)
            }
            None => None,
        }
    }

    /// Get or create the specialization for a call.
    /// Returns the specialization id and whether it was a
    /// cache hit.
    pub fn specialize9(
        &mut self,
        function: &str,
        args: &[TypeArg9],
        witnesses: &[u64],
    ) -> (u64, bool) {
        if let Some(id) = self.lookup9(function, args, witnesses) {
            return (id, true);
        }
        self.stats.misses += 1;
        self.next_id += 1;
        let id = self.next_id;
        self.tick += 1;
        if self.entries.len() >= self.capacity {
            if let Some(lru) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone())
            {
                self.entries.remove(&lru);
                self.stats.evictions += 1;
            }
        }
        self.entries
            .insert(Self::key9(function, args, witnesses), (id, self.tick));
        (id, false)
    }

    /// Entries for one function, whatever their arguments.
    pub fn entries_for9(&self, function: &str) -> usize {
        self.entries.keys().filter(|k| k.function == function).count()
    }
}

// ---------------------------------------------------------------
// Existential boxes and value witnesses
// ---------------------------------------------------------------

/// The opaque existential buffer holds three words.
pub const INLINE_CAPACITY9: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WitnessOps9 {
    pub size: u64,
    pub stride: u64,
    pub alignment: u32,
    pub extra_inhabitants: u32,
    /// Bitwise-copyable values initialize with a plain
    /// copy; others run their witness.
    pub is_pod: bool,
}

impl WitnessOps9 {
    pub fn from_table9(table: &ValueWitnessTable) -> Self {
        Self {
            size: table.size,
            stride: table.stride,
            alignment: table.alignment,
            extra_inhabitants: table.extra_inhabitant_count,
            is_pod: table.flags & 0x1 != 0,
        }
    }

    pub fn fits_inline9(&self) -> bool {
        self.size as usize <= INLINE_CAPACITY9 && self.alignment <= 8
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WitnessStats9 {
    pub initialize_with_copy: u64,
    pub assign_with_copy: u64,
    pub destroy: u64,
    pub retains: u64,
    pub promotions: u64,
    pub cow_copies: u64,
    pub boxes_live: usize,
}

#[derive(Debug, Clone)]
struct BoxState9 {
    bytes: Vec<u8>,
    refcount: u32,
}

/// Heap boxes for existentials, with witness-call
/// accounting.
#[derive(Debug, Default)]
pub struct BoxLedger9 {
    boxes: HashMap<u64, BoxState9>,
    next_id: u64,
    stats: WitnessStats9,
}

impl BoxLedger9 {
    pub fn new9() -> Self {
        Self::default()
    }

    pub fn stats9(&self) -> WitnessStats9 {
        WitnessStats9 {
            boxes_live: self.boxes.len(),
            ..self.stats
        }
    }

    fn alloc9(&mut self, bytes: Vec<u8>) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.boxes.insert(
            id,
            BoxState9 {
                bytes,
                refcount: 1,
            },
        );
        id
    }

    fn retain9(&mut self, id: u64) {
        if let Some(b) = self.boxes.get_mut(&id) {
            b.refcount += 1;
            self.stats.retains += 1;
        }
    }

    fn release9(&mut self, id: u64) {
        let dead = match self.boxes.get_mut(&id) {
            Some(b) => {
                b.refcount = b.refcount.saturating_sub(1);
                b.refcount == 0
            }
            None => false,
        };
        if dead {
            self.boxes.remove(&id);
            self.stats.destroy += 1;
        }
    }

    pub fn refcount9(&self, id: u64) -> Option<u32> {
        self.boxes.get(&id).map(|b| b.refcount)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Storage9 {
    Inline(Vec<u8>),
    Boxed(u64),
}

/// One existential container driven through its value
/// witnesses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Existential9 {
    pub type_name: String,
    pub protocols: Vec<String>,
    pub ops: WitnessOps9,
    storage: Storage9,
}

impl Existential9 {
    /// Box a value: inline when it fits the buffer and
    /// the witness table allows, heap otherwise.
    pub fn make9(
        ledger: &mut BoxLedger9,
        type_name: &str,
        bytes: Vec<u8>,
        ops: WitnessOps9,
        protocols: Vec<String>,
    ) -> Result<Self, SwiftError> {
        if bytes.len() as u64 != ops.size {
            return Err(SwiftError::InvalidArgument {
                call: "existential make",
                value: bytes.len() as u64,
            });
        }
        let storage = if ops.fits_inline9() {
            Storage9::Inline(bytes)
        } else {
            Storage9::Boxed(ledger.alloc9(bytes))
        };
        Ok(Self {
            type_name: type_name.to_string(),
            protocols,
            ops,
            storage,
        })
    }

    pub fn is_inline9(&self) -> bool {
        matches!(self.storage, Storage9::Inline(_))
    }

    pub fn box_id9(&self) -> Option<u64> {
        match self.storage {
            Storage9::Boxed(id) => Some(id),
            Storage9::Inline(_) => None,
        }
    }

    pub fn value_bytes9<'a>(&'a self, ledger: &'a BoxLedger9) -> &'a [u8] {
        match &self.storage {
            Storage9::Inline(bytes) => bytes,
            Storage9::Boxed(id) => ledger
                .boxes
                .get(id)
                .map(|b| b.bytes.as_slice())
                .unwrap_or(&[]),
        }
    }

    /// Promote inline storage to a heap box
    /// (initialize-with-copy into the box). Already-boxed
    /// values stay put.
    pub fn promote9(&mut self, ledger: &mut BoxLedger9) {
        if let Storage9::Inline(bytes) = &self.storage {
            let id = ledger.alloc9(bytes.clone());
            ledger.stats.initialize_with_copy += 1;
            ledger.stats.promotions += 1;
            self.storage = Storage9::Boxed(id);
        }
    }

    /// Copy the container: inline values run
    /// initialize-with-copy; boxed values retain the box.
    pub fn copy9(&self, ledger: &mut BoxLedger9) -> Self {
        let storage = match &self.storage {
            Storage9::Inline(bytes) => {
                ledger.stats.initialize_with_copy += 1;
                Storage9::Inline(bytes.clone())
            }
            Storage9::Boxed(id) => {
                ledger.retain9(*id);
                Storage9::Boxed(*id)
            }
        };
        Self {
            type_name: self.type_name.clone(),
            protocols: self.protocols.clone(),
            ops: self.ops,
            storage,
        }
    }

    /// Mutate the value through the existential. A shared
    /// box copies first (copy-on-write); a uniquely owned
    /// box or inline buffer mutates in place.
    pub fn mutate9(&mut self, ledger: &mut BoxLedger9, edit: impl Fn(&mut Vec<u8>)) {
        match &mut self.storage {
            Storage9::Inline(bytes) => edit(bytes),
            Storage9::Boxed(id) => {
                let id = *id;
                let shared = ledger.refcount9(id).unwrap_or(0) > 1;
                if shared {
                    let bytes = ledger.boxes.get(&id).unwrap().bytes.clone();
                    let new_id = ledger.alloc9(bytes);
                    ledger.stats.initialize_with_copy += 1;
                    ledger.stats.cow_copies += 1;
                    ledger.release9(id);
                    self.storage = Storage9::Boxed(new_id);
                }
                if let Storage9::Boxed(current) = self.storage {
                    if let Some(b) = ledger.boxes.get_mut(&current) {
                        edit(&mut b.bytes);
                    }
                }
            }
        }
    }

    /// Assign another existential's value into this one
    /// (assign-with-copy): the old value is destroyed,
    /// the new one copied in.
    pub fn assign9(&mut self, ledger: &mut BoxLedger9, other: &Existential9) {
        let copied = other.copy9(ledger);
        self.destroy9(ledger);
        ledger.stats.assign_with_copy += 1;
        *self = copied;
    }

    /// Destroy the value: inline values run destroy;
    /// boxed values release the box, destroying at zero.
    pub fn destroy9(&mut self, ledger: &mut BoxLedger9) {
        match std::mem::replace(&mut self.storage, Storage9::Inline(Vec::new())) {
            Storage9::Inline(bytes) => {
                if !bytes.is_empty() {
                    ledger.stats.destroy += 1;
                }
            }
            Storage9::Boxed(id) => ledger.release9(id),
        }
    }
}

// ---------------------------------------------------------------
// Structured task groups
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildStep9 {
    /// Accumulate work into the child's value.
    Work(u64),
    /// A suspension point: observes cancellation.
    Suspend,
    /// An explicit `Task.checkCancellation()`.
    CheckCancel,
    /// Throw an error with this message.
    Fail(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildState9 {
    Pending,
    Running,
    Done(u64),
    Failed(String),
    Cancelled,
}

#[derive(Debug, Clone)]
struct Child9 {
    id: u64,
    steps: Vec<ChildStep9>,
    next: usize,
    value: u64,
    state: ChildState9,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupEvent9 {
    /// A child advanced one step without finishing.
    Progress { id: u64 },
    ChildDone { id: u64, value: u64 },
    ChildFailed { id: u64, message: String },
    ChildCancelled { id: u64 },
    GroupFinished,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupResult9 {
    /// Values in completion order.
    pub values: Vec<u64>,
    pub first_error: Option<String>,
    pub cancelled: usize,
    pub completed: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GroupStats9 {
    pub added: u64,
    pub completed: u64,
    pub failed: u64,
    pub cancelled: u64,
}

/// A structured task group. Children advance one step at
/// a time in id order; the group finishes only when every
/// child is terminal. The first failure cancels the
/// remaining children, and `cancel9` propagates the same
/// way. Cancellation is cooperative: a child observes it
/// at `Suspend` or `CheckCancel`.
#[derive(Debug, Default)]
pub struct TaskGroup9 {
    children: Vec<Child9>,
    next_id: u64,
    /// Round-robin cursor: children interleave one step
    /// at a time, the way concurrent children would.
    cursor: usize,
    cancelled: bool,
    first_error: Option<String>,
    completion_order: Vec<u64>,
    stats: GroupStats9,
}

impl TaskGroup9 {
    pub fn new9() -> Self {
        Self::default()
    }

    pub fn add9(&mut self, steps: Vec<ChildStep9>) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.children.push(Child9 {
            id,
            steps,
            next: 0,
            value: 0,
            state: ChildState9::Pending,
        });
        self.stats.added += 1;
        id
    }

    pub fn cancel9(&mut self) {
        self.cancelled = true;
    }

    pub fn is_cancelled9(&self) -> bool {
        self.cancelled
    }

    pub fn child_state9(&self, id: u64) -> Option<ChildState9> {
        self.children
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.state.clone())
    }

    pub fn stats9(&self) -> GroupStats9 {
        self.stats
    }

    pub fn is_finished9(&self) -> bool {
        self.children.iter().all(|c| {
            matches!(
                c.state,
                ChildState9::Done(_) | ChildState9::Failed(_) | ChildState9::Cancelled
            )
        })
    }

    /// Advance one child by one step, in round-robin
    /// order. Returns the event the step produced, or
    /// `GroupFinished` when every child is terminal.
    pub fn step9(&mut self) -> GroupEvent9 {
        let count = self.children.len();
        let mut index = None;
        for probe in 0..count {
            let candidate = (self.cursor + probe) % count.max(1);
            if matches!(
                self.children[candidate].state,
                ChildState9::Pending | ChildState9::Running
            ) {
                index = Some(candidate);
                break;
            }
        }
        let Some(index) = index else {
            return GroupEvent9::GroupFinished;
        };
        self.cursor = index + 1;
        let cancelled = self.cancelled;
        let child = &mut self.children[index];
        if child.state == ChildState9::Pending {
            child.state = ChildState9::Running;
        }
        let id = child.id;
        if child.next >= child.steps.len() {
            child.state = ChildState9::Done(child.value);
            let value = child.value;
            self.completion_order.push(id);
            self.stats.completed += 1;
            return GroupEvent9::ChildDone { id, value };
        }
        let step = child.steps[child.next].clone();
        child.next += 1;
        match step {
            ChildStep9::Work(n) => {
                child.value += n;
                if child.next >= child.steps.len() {
                    child.state = ChildState9::Done(child.value);
                    let value = child.value;
                    self.completion_order.push(id);
                    self.stats.completed += 1;
                    GroupEvent9::ChildDone { id, value }
                } else {
                    GroupEvent9::Progress { id }
                }
            }
            ChildStep9::Suspend | ChildStep9::CheckCancel => {
                if cancelled {
                    child.state = ChildState9::Cancelled;
                    self.stats.cancelled += 1;
                    GroupEvent9::ChildCancelled { id }
                } else if child.next >= child.steps.len() {
                    child.state = ChildState9::Done(child.value);
                    let value = child.value;
                    self.completion_order.push(id);
                    self.stats.completed += 1;
                    GroupEvent9::ChildDone { id, value }
                } else {
                    GroupEvent9::Progress { id }
                }
            }
            ChildStep9::Fail(message) => {
                child.state = ChildState9::Failed(message.clone());
                if self.first_error.is_none() {
                    self.first_error = Some(message.clone());
                }
                // Structured concurrency: the first error
                // cancels the siblings.
                self.cancelled = true;
                self.stats.failed += 1;
                GroupEvent9::ChildFailed { id, message }
            }
        }
    }

    /// Values completed so far, in completion order: the
    /// `for await` view of the group.
    pub fn completed_values9(&self) -> Vec<u64> {
        self.completion_order
            .iter()
            .filter_map(|id| match self.child_state9(*id) {
                Some(ChildState9::Done(v)) => Some(v),
                _ => None,
            })
            .collect()
    }

    /// Run until every child is terminal and collect the
    /// result. The group never returns with a child still
    /// running.
    pub fn run_to_completion9(&mut self) -> GroupResult9 {
        while !self.is_finished9() {
            self.step9();
        }
        GroupResult9 {
            values: self.completed_values9(),
            first_error: self.first_error.clone(),
            cancelled: self.stats.cancelled as usize,
            completed: self.stats.completed as usize,
        }
    }
}

// ---------------------------------------------------------------
// Key paths
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Value9 {
    Int(i64),
    Text(String),
    Bool(bool),
    Struct(Vec<(String, Value9)>),
    Array(Vec<Value9>),
    Optional(Option<Box<Value9>>),
}

impl Value9 {
    pub fn field9(&self, name: &str) -> Option<&Value9> {
        match self {
            Value9::Struct(fields) => fields.iter().find(|(n, _)| n == name).map(|(_, v)| v),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyPathError9 {
    ReadOnly(String),
    MissingField(String),
    IndexOutOfBounds(usize),
    TypeMismatch(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Component9 {
    Property(&'static str),
    OptionalChain,
    Subscript(usize),
    Computed {
        name: &'static str,
        get: fn(&Value9) -> Option<Value9>,
    },
}

/// A composed key path. Reading propagates nil through
/// optional chains; writing through a nil chain does
/// nothing; a computed component makes the path
/// read-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPath9 {
    pub components: Vec<Component9>,
}

impl KeyPath9 {
    pub fn new9(components: Vec<Component9>) -> Self {
        Self { components }
    }

    pub fn append9(&self, other: &KeyPath9) -> KeyPath9 {
        let mut components = self.components.clone();
        components.extend(other.components.iter().copied());
        KeyPath9 { components }
    }

    pub fn is_writable9(&self) -> bool {
        !self
            .components
            .iter()
            .any(|c| matches!(c, Component9::Computed { .. }))
    }

    pub fn get9(&self, root: &Value9) -> Option<Value9> {
        let mut current = root.clone();
        for component in &self.components {
            current = match component {
                Component9::Property(name) => current.field9(name)?.clone(),
                Component9::OptionalChain => match current {
                    Value9::Optional(Some(inner)) => *inner,
                    _ => return None,
                },
                Component9::Subscript(index) => match current {
                    Value9::Array(items) => items.get(*index)?.clone(),
                    _ => return None,
                },
                Component9::Computed { get, .. } => get(&current)?,
            };
        }
        Some(current)
    }

    pub fn set9(&self, root: &mut Value9, new_value: Value9) -> Result<(), KeyPathError9> {
        fn set_in9(
            components: &[Component9],
            target: &mut Value9,
            new_value: Value9,
        ) -> Result<(), KeyPathError9> {
            let Some((first, rest)) = components.split_first() else {
                *target = new_value;
                return Ok(());
            };
            match first {
                Component9::Property(name) => match target {
                    Value9::Struct(fields) => {
                        let slot = fields
                            .iter_mut()
                            .find(|(n, _)| n == name)
                            .map(|(_, v)| v)
                            .ok_or_else(|| KeyPathError9::MissingField(name.to_string()))?;
                        set_in9(rest, slot, new_value)
                    }
                    _ => Err(KeyPathError9::TypeMismatch("property on non-struct")),
                },
                Component9::OptionalChain => match target {
                    Value9::Optional(Some(inner)) => set_in9(rest, inner, new_value),
                    Value9::Optional(None) => Ok(()),
                    _ => Err(KeyPathError9::TypeMismatch("optional chain on non-optional")),
                },
                Component9::Subscript(index) => match target {
                    Value9::Array(items) => {
                        let slot = items
                            .get_mut(*index)
                            .ok_or(KeyPathError9::IndexOutOfBounds(*index))?;
                        set_in9(rest, slot, new_value)
                    }
                    _ => Err(KeyPathError9::TypeMismatch("subscript on non-array")),
                },
                Component9::Computed { name, .. } => {
                    Err(KeyPathError9::ReadOnly(name.to_string()))
                }
            }
        }
        set_in9(&self.components, root, new_value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arg(nominal: &str, metadata: u64) -> TypeArg9 {
        TypeArg9 {
            nominal: nominal.to_string(),
            metadata,
        }
    }

    #[test]
    fn spec_cache_hits_on_same_identity() {
        let mut cache = SpecCache9::new9(8);
        let (id, hit) = cache.specialize9("map", &[arg("Int", 10)], &[100]);
        assert!(!hit);
        let (id2, hit) = cache.specialize9("map", &[arg("Int", 10)], &[100]);
        assert!(hit);
        assert_eq!(id, id2);
        assert_eq!(cache.stats9().hits, 1);
        assert_eq!(cache.stats9().entries, 1);
    }

    #[test]
    fn spec_cache_distinguishes_witness_identity() {
        let mut cache = SpecCache9::new9(8);
        let (a, _) = cache.specialize9("sort", &[arg("Int", 10)], &[100]);
        // Same type argument, different witness table: a
        // different specialization.
        let (b, hit) = cache.specialize9("sort", &[arg("Int", 10)], &[200]);
        assert!(!hit);
        assert_ne!(a, b);
        // Different metadata for the same nominal name is
        // also a different entry.
        let (c, hit) = cache.specialize9("sort", &[arg("Int", 11)], &[100]);
        assert!(!hit);
        assert_ne!(a, c);
        assert_eq!(cache.entries_for9("sort"), 3);
        assert_eq!(cache.lookup9("sort", &[arg("Int", 10)], &[200]), Some(b));
    }

    #[test]
    fn spec_cache_evicts_lru() {
        let mut cache = SpecCache9::new9(2);
        cache.specialize9("f", &[arg("A", 1)], &[]);
        cache.specialize9("f", &[arg("B", 2)], &[]);
        // Touch A so B becomes least recently used.
        cache.lookup9("f", &[arg("A", 1)], &[]);
        cache.specialize9("f", &[arg("C", 3)], &[]);
        assert_eq!(cache.stats9().evictions, 1);
        assert!(cache.lookup9("f", &[arg("A", 1)], &[]).is_some());
        assert!(cache.lookup9("f", &[arg("B", 2)], &[]).is_none());
        assert_eq!(cache.stats9().entries, 2);
    }

    #[test]
    fn spec_cache_twenty_one_specializations() {
        // The bridge proof shape.
        let mut cache = SpecCache9::new9(64);
        for i in 0..21u64 {
            cache.specialize9("generic", &[arg("T", i)], &[1000 + i]);
        }
        assert_eq!(cache.stats9().entries, 21);
        assert_eq!(cache.stats9().misses, 21);
    }

    fn ops(size: u64, alignment: u32) -> WitnessOps9 {
        WitnessOps9 {
            size,
            stride: size,
            alignment,
            extra_inhabitants: 0,
            is_pod: false,
        }
    }

    #[test]
    fn existential_inline_copy_and_destroy() {
        let mut ledger = BoxLedger9::new9();
        let mut value = Existential9::make9(
            &mut ledger,
            "Small",
            vec![1, 2, 3, 4],
            ops(4, 4),
            vec!["P".to_string()],
        )
        .unwrap();
        assert!(value.is_inline9());
        let copy = value.copy9(&mut ledger);
        assert_eq!(ledger.stats9().initialize_with_copy, 1);
        assert_eq!(copy.value_bytes9(&ledger), &[1, 2, 3, 4]);
        value.destroy9(&mut ledger);
        assert_eq!(ledger.stats9().destroy, 1);
        // Size mismatch refuses.
        assert!(Existential9::make9(&mut ledger, "Bad", vec![1], ops(4, 4), vec![]).is_err());
    }

    #[test]
    fn existential_promotion_and_cow() {
        let mut ledger = BoxLedger9::new9();
        let mut value = Existential9::make9(
            &mut ledger,
            "Small",
            vec![9, 9, 9, 9],
            ops(4, 4),
            vec!["P".to_string()],
        )
        .unwrap();
        value.promote9(&mut ledger);
        assert!(!value.is_inline9());
        assert_eq!(ledger.stats9().promotions, 1);
        let mut copy = value.copy9(&mut ledger);
        let id = value.box_id9().unwrap();
        assert_eq!(ledger.refcount9(id), Some(2));
        // Mutating the shared box copies first; the other
        // container keeps the old bytes.
        copy.mutate9(&mut ledger, |bytes| bytes[0] = 1);
        assert_eq!(ledger.stats9().cow_copies, 1);
        assert_eq!(value.value_bytes9(&ledger), &[9, 9, 9, 9]);
        assert_eq!(copy.value_bytes9(&ledger), &[1, 9, 9, 9]);
        // Mutating a unique box is in place.
        copy.mutate9(&mut ledger, |bytes| bytes[1] = 2);
        assert_eq!(ledger.stats9().cow_copies, 1);
        copy.destroy9(&mut ledger);
        value.destroy9(&mut ledger);
        assert_eq!(ledger.stats9().boxes_live, 0);
        assert_eq!(ledger.stats9().destroy, 2);
    }

    #[test]
    fn existential_large_value_boxes_and_assigns() {
        let mut ledger = BoxLedger9::new9();
        let big = Existential9::make9(
            &mut ledger,
            "Big",
            vec![7u8; 32],
            ops(32, 8),
            vec!["P".to_string()],
        )
        .unwrap();
        assert!(!big.is_inline9());
        let mut target = Existential9::make9(
            &mut ledger,
            "Small",
            vec![1, 2],
            ops(2, 2),
            vec!["P".to_string()],
        )
        .unwrap();
        target.assign9(&mut ledger, &big);
        assert_eq!(ledger.stats9().assign_with_copy, 1);
        assert_eq!(target.value_bytes9(&ledger).len(), 32);
        assert_eq!(target.type_name, "Big");
        // The inline target's old value was destroyed; the
        // big box is now shared.
        assert_eq!(ledger.stats9().destroy, 1);
        assert_eq!(ledger.refcount9(big.box_id9().unwrap()), Some(2));
    }

    #[test]
    fn witness_ops_from_table() {
        let table = ValueWitnessTable {
            size: 16,
            stride: 16,
            alignment: 8,
            flags: 0x1,
            extra_inhabitant_count: 3,
        };
        let ops = WitnessOps9::from_table9(&table);
        assert!(ops.fits_inline9());
        assert!(ops.is_pod);
        assert_eq!(ops.extra_inhabitants, 3);
    }

    #[test]
    fn group_completes_in_completion_order() {
        let mut group = TaskGroup9::new9();
        group.add9(vec![ChildStep9::Work(1), ChildStep9::Suspend, ChildStep9::Work(10)]);
        group.add9(vec![ChildStep9::Work(2)]);
        let result = group.run_to_completion9();
        // Child 2 finishes first (one step), child 1 after
        // its suspension.
        assert_eq!(result.values, vec![2, 11]);
        assert_eq!(result.completed, 2);
        assert_eq!(result.first_error, None);
    }

    #[test]
    fn group_first_error_cancels_siblings() {
        let mut group = TaskGroup9::new9();
        group.add9(vec![
            ChildStep9::Work(1),
            ChildStep9::Suspend,
            ChildStep9::Work(100),
        ]);
        group.add9(vec![ChildStep9::Fail("boom".to_string())]);
        let result = group.run_to_completion9();
        assert_eq!(result.first_error.as_deref(), Some("boom"));
        assert_eq!(result.cancelled, 1);
        assert!(result.values.is_empty());
        assert!(group.is_finished9());
    }

    #[test]
    fn group_parent_cancel_is_cooperative() {
        let mut group = TaskGroup9::new9();
        // Never suspends: runs to completion despite cancel.
        let stubborn = group.add9(vec![ChildStep9::Work(5), ChildStep9::Work(5)]);
        let polite = group.add9(vec![ChildStep9::Work(1), ChildStep9::CheckCancel, ChildStep9::Work(100)]);
        group.cancel9();
        let result = group.run_to_completion9();
        assert_eq!(group.child_state9(stubborn), Some(ChildState9::Done(10)));
        assert_eq!(group.child_state9(polite), Some(ChildState9::Cancelled));
        assert_eq!(result.values, vec![10]);
    }

    #[test]
    fn group_never_finishes_with_running_child() {
        let mut group = TaskGroup9::new9();
        group.add9(vec![ChildStep9::Work(1), ChildStep9::Suspend, ChildStep9::Work(2)]);
        group.step9();
        assert!(!group.is_finished9());
        let result = group.run_to_completion9();
        assert!(group.is_finished9());
        assert_eq!(result.values, vec![3]);
    }

    fn sample_root() -> Value9 {
        Value9::Struct(vec![
            (
                "user".to_string(),
                Value9::Optional(Some(Box::new(Value9::Struct(vec![
                    ("name".to_string(), Value9::Text("ada".to_string())),
                    (
                        "scores".to_string(),
                        Value9::Array(vec![Value9::Int(3), Value9::Int(7)]),
                    ),
                ])))),
            ),
            ("count".to_string(), Value9::Int(2)),
        ])
    }

    fn doubled(value: &Value9) -> Option<Value9> {
        match value {
            Value9::Int(n) => Some(Value9::Int(n * 2)),
            _ => None,
        }
    }

    #[test]
    fn keypath_get_through_optional_and_subscript() {
        let root = sample_root();
        let path = KeyPath9::new9(vec![
            Component9::Property("user"),
            Component9::OptionalChain,
            Component9::Property("scores"),
            Component9::Subscript(1),
        ]);
        assert_eq!(path.get9(&root), Some(Value9::Int(7)));
        let path = KeyPath9::new9(vec![
            Component9::Property("user"),
            Component9::OptionalChain,
            Component9::Property("name"),
        ]);
        assert_eq!(path.get9(&root), Some(Value9::Text("ada".to_string())));
    }

    #[test]
    fn keypath_nil_chain_gets_nil_and_sets_nothing() {
        let mut root = Value9::Struct(vec![(
            "user".to_string(),
            Value9::Optional(None),
        )]);
        let path = KeyPath9::new9(vec![
            Component9::Property("user"),
            Component9::OptionalChain,
            Component9::Property("name"),
        ]);
        assert_eq!(path.get9(&root), None);
        path.set9(&mut root, Value9::Text("x".to_string())).unwrap();
        assert_eq!(path.get9(&root), None);
    }

    #[test]
    fn keypath_set_writes_through() {
        let mut root = sample_root();
        let path = KeyPath9::new9(vec![
            Component9::Property("user"),
            Component9::OptionalChain,
            Component9::Property("scores"),
            Component9::Subscript(0),
        ]);
        path.set9(&mut root, Value9::Int(42)).unwrap();
        assert_eq!(path.get9(&root), Some(Value9::Int(42)));
        let bad = KeyPath9::new9(vec![Component9::Property("missing")]);
        assert_eq!(
            bad.set9(&mut root, Value9::Int(1)),
            Err(KeyPathError9::MissingField("missing".to_string()))
        );
        let oob = KeyPath9::new9(vec![
            Component9::Property("user"),
            Component9::OptionalChain,
            Component9::Property("scores"),
            Component9::Subscript(9),
        ]);
        assert_eq!(
            oob.set9(&mut root, Value9::Int(1)),
            Err(KeyPathError9::IndexOutOfBounds(9))
        );
    }

    #[test]
    fn keypath_computed_is_read_only_and_appends() {
        let root = sample_root();
        let count = KeyPath9::new9(vec![Component9::Property("count")]);
        let doubled_path = count.append9(&KeyPath9::new9(vec![Component9::Computed {
            name: "doubled",
            get: doubled,
        }]));
        assert_eq!(doubled_path.get9(&root), Some(Value9::Int(4)));
        assert!(!doubled_path.is_writable9());
        assert!(count.is_writable9());
        let mut root = root;
        assert_eq!(
            doubled_path.set9(&mut root, Value9::Int(8)),
            Err(KeyPathError9::ReadOnly("doubled".to_string()))
        );
    }
}
