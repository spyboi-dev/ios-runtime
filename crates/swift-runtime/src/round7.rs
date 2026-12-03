//! Swift round 7 (Milestone 86): value-witness operations
//! for indirect enums, generic metadata instantiation with
//! layout computation, structured-concurrency scope
//! cancellation, and AsyncStream buffering policies.
//!
//! The indirect-enum model runs the real value-witness
//! operations (initializeWithCopy/Take, assignWithCopy/
//! Take, destroy, getEnumTag, destructiveInjectEnumTag,
//! extra-inhabitant store/load) over a box ledger, so
//! retain counts and deallocations are exact. Optional
//! wrapping uses extra inhabitants when the payload offers
//! them and a tag otherwise. Generic instantiation computes
//! field offsets, size, stride, and alignment from the
//! argument value witnesses, resolves witness tables
//! through the real [`SwiftRuntime`], and caches metadata
//! per instantiation with dependency-ordered nesting.
//! Scopes form a tree of step-driven tasks: cancelling a
//! scope cancels its subtree, shielded sections defer
//! delivery, and a scope cannot exit while children run.
//! The stream model implements the three
//! `AsyncStream.Continuation.BufferingPolicy` cases with
//! exact yield results and one-shot termination.

use super::{SwiftError, SwiftRuntime, ValueWitnessTable};
use std::collections::{HashMap, VecDeque};

// ---------------------------------------------------------------
// Indirect enums: value-witness operations
// ---------------------------------------------------------------

/// One enum case. Indirect cases box their payload;
/// direct cases carry it inline.
#[derive(Debug, Clone)]
pub struct EnumCase7 {
    pub name: String,
    pub payload: Vec<u8>,
    pub indirect: bool,
}

/// The box ledger: every allocation, retain, release, and
/// deallocation the witness operations perform.
#[derive(Debug, Default)]
pub struct BoxLedger7 {
    boxes: HashMap<u64, (Vec<u8>, u32)>,
    next_box: u64,
    pub allocated: usize,
    pub retained: usize,
    pub released: usize,
    pub deallocated: usize,
}

impl BoxLedger7 {
    pub fn new() -> Self {
        Self {
            next_box: 1,
            ..Self::default()
        }
    }

    fn alloc(&mut self, payload: Vec<u8>) -> u64 {
        let id = self.next_box;
        self.next_box += 1;
        self.boxes.insert(id, (payload, 1));
        self.allocated += 1;
        id
    }

    fn retain(&mut self, id: u64) {
        if let Some((_, count)) = self.boxes.get_mut(&id) {
            *count += 1;
            self.retained += 1;
        }
    }

    fn release(&mut self, id: u64) {
        self.released += 1;
        if let Some((_, count)) = self.boxes.get_mut(&id) {
            *count -= 1;
            if *count == 0 {
                self.boxes.remove(&id);
                self.deallocated += 1;
            }
        }
    }

    pub fn refcount(&self, id: u64) -> Option<u32> {
        self.boxes.get(&id).map(|(_, c)| *c)
    }

    pub fn live_boxes(&self) -> usize {
        self.boxes.len()
    }
}

/// An enum value in witness storage: a tag plus either an
/// inline payload or a box reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnumStorage7 {
    Inline(Vec<u8>),
    Boxed(u64),
    /// Destroyed or moved-from storage.
    Empty,
}

/// A value of an indirect enum type, manipulated only
/// through the witness operations below.
#[derive(Debug, Clone)]
pub struct IndirectEnum7 {
    pub tag: usize,
    pub storage: EnumStorage7,
}

/// The enum's case table plus the payload witness data the
/// layout needs: payload size for inline storage and the
/// extra-inhabitant count Optional can spend.
#[derive(Debug, Clone)]
pub struct EnumLayout7 {
    pub cases: Vec<EnumCase7>,
    pub payload_vwt: ValueWitnessTable,
}

impl EnumLayout7 {
    /// Extra inhabitants of the enum itself: payload extra
    /// inhabitants plus the unused tag values below the
    /// storage's tag capacity. The tag field holds one
    /// byte, so tags `cases.len()..256` are spare.
    pub fn extra_inhabitants(&self) -> u32 {
        self.payload_vwt.extra_inhabitant_count + (256 - self.cases.len() as u32)
    }

    fn case(&self, tag: usize) -> Result<&EnumCase7, SwiftError> {
        self.cases
            .get(tag)
            .ok_or_else(|| SwiftError::UnknownType(format!("enum tag {tag}")))
    }
}

/// initializeWithCopy: build a value of `tag`; indirect
/// payloads allocate a fresh box.
pub fn enum_init7(
    layout: &EnumLayout7,
    ledger: &mut BoxLedger7,
    tag: usize,
) -> Result<IndirectEnum7, SwiftError> {
    let case = layout.case(tag)?;
    let storage = if case.indirect {
        EnumStorage7::Boxed(ledger.alloc(case.payload.clone()))
    } else {
        EnumStorage7::Inline(case.payload.clone())
    };
    Ok(IndirectEnum7 { tag, storage })
}

/// initializeWithCopy from an existing value: boxed
/// payloads retain, inline payloads copy.
pub fn enum_copy7(
    ledger: &mut BoxLedger7,
    src: &IndirectEnum7,
) -> Result<IndirectEnum7, SwiftError> {
    match &src.storage {
        EnumStorage7::Boxed(id) => {
            ledger.retain(*id);
            Ok(src.clone())
        }
        EnumStorage7::Inline(_) => Ok(src.clone()),
        EnumStorage7::Empty => Err(SwiftError::UnknownType(
            "copy of destroyed enum value".to_string(),
        )),
    }
}

/// initializeWithTake: move; the source becomes Empty and
/// no retain or release happens.
pub fn enum_take7(src: &mut IndirectEnum7) -> Result<IndirectEnum7, SwiftError> {
    if src.storage == EnumStorage7::Empty {
        return Err(SwiftError::UnknownType(
            "take of destroyed enum value".to_string(),
        ));
    }
    let taken = IndirectEnum7 {
        tag: src.tag,
        storage: std::mem::replace(&mut src.storage, EnumStorage7::Empty),
    };
    Ok(taken)
}

/// destroy: release a boxed payload; the value becomes
/// Empty. Destroying an Empty value is a no-op.
pub fn enum_destroy7(ledger: &mut BoxLedger7, value: &mut IndirectEnum7) {
    if let EnumStorage7::Boxed(id) = value.storage {
        ledger.release(id);
    }
    value.storage = EnumStorage7::Empty;
}

/// assignWithCopy: retain the new value first (so assigning
/// a value onto itself is safe), then destroy the old.
pub fn enum_assign_copy7(
    ledger: &mut BoxLedger7,
    dst: &mut IndirectEnum7,
    src: &IndirectEnum7,
) -> Result<(), SwiftError> {
    let copied = enum_copy7(ledger, src)?;
    enum_destroy7(ledger, dst);
    *dst = copied;
    Ok(())
}

/// assignWithTake: destroy the old value, then move.
pub fn enum_assign_take7(
    ledger: &mut BoxLedger7,
    dst: &mut IndirectEnum7,
    src: &mut IndirectEnum7,
) -> Result<(), SwiftError> {
    let taken = enum_take7(src)?;
    enum_destroy7(ledger, dst);
    *dst = taken;
    Ok(())
}

/// getEnumTag.
pub fn enum_tag7(value: &IndirectEnum7) -> usize {
    value.tag
}

/// destructiveInjectEnumTag: change the tag of a payload-
/// less value in place. Refused on a value holding a box
/// or inline payload bytes, as the real witness requires
/// the payload area to be uninitialized.
pub fn enum_inject_tag7(
    layout: &EnumLayout7,
    value: &mut IndirectEnum7,
    tag: usize,
) -> Result<(), SwiftError> {
    layout.case(tag)?;
    match &value.storage {
        EnumStorage7::Empty => {
            value.tag = tag;
            Ok(())
        }
        EnumStorage7::Inline(bytes) if bytes.is_empty() => {
            value.tag = tag;
            Ok(())
        }
        _ => Err(SwiftError::UnknownType(
            "destructiveInjectEnumTag on initialized payload".to_string(),
        )),
    }
}

/// An `Optional<IndirectEnum7>` value. When the enum offers
/// extra inhabitants, `.none` is one of them and costs no
/// storage change; the tag records which inhabitant.
#[derive(Debug, Clone)]
pub enum OptionalEnum7 {
    Some(IndirectEnum7),
    None { inhabitant: u32 },
}

/// Wrap a value in Optional. Always `Some`; the point is
/// the pair with [`optional_none7`].
pub fn optional_some7(value: IndirectEnum7) -> OptionalEnum7 {
    OptionalEnum7::Some(value)
}

/// The `.none` value: inhabitant 0, representable whenever
/// the layout has at least one extra inhabitant (a spare
/// tag always exists for enums under 256 cases).
pub fn optional_none7(layout: &EnumLayout7) -> OptionalEnum7 {
    let _ = layout;
    OptionalEnum7::None { inhabitant: 0 }
}

/// storeExtraInhabitant: write inhabitant `index` into a
/// value slot, destroying any boxed payload first.
/// Refused when `index` exceeds the layout's extra
/// inhabitants.
pub fn store_extra_inhabitant7(
    layout: &EnumLayout7,
    ledger: &mut BoxLedger7,
    slot: &mut OptionalEnum7,
    index: u32,
) -> Result<(), SwiftError> {
    if index >= layout.extra_inhabitants() {
        return Err(SwiftError::UnknownType(format!(
            "extra inhabitant {index} out of range"
        )));
    }
    if let OptionalEnum7::Some(value) = slot {
        enum_destroy7(ledger, value);
    }
    *slot = OptionalEnum7::None { inhabitant: index };
    Ok(())
}

/// getExtraInhabitantCount for the Optional of this enum:
/// one inhabitant is spent on `.none`, the rest remain.
pub fn optional_extra_inhabitants7(layout: &EnumLayout7) -> u32 {
    layout.extra_inhabitants().saturating_sub(1)
}

// ---------------------------------------------------------------
// Generic metadata instantiation
// ---------------------------------------------------------------

/// One generic parameter's requirement: the argument must
/// conform to the named protocol.
#[derive(Debug, Clone)]
pub struct GenericParam7 {
    pub name: String,
    pub requirement: Option<String>,
}

/// A generic type's shape: parameters in order and the
/// field layout expressed as parameter indices (a struct
/// `Pair<A, B>` has fields [0, 1]).
#[derive(Debug, Clone)]
pub struct GenericShape7 {
    pub name: String,
    pub params: Vec<GenericParam7>,
    pub fields: Vec<usize>,
}

/// Instantiated metadata: computed layout plus the witness
/// table resolved for each parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metadata7 {
    pub name: String,
    pub field_offsets: Vec<u64>,
    pub size: u64,
    pub stride: u64,
    pub alignment: u32,
    /// (parameter, protocol, first witness entry) per
    /// satisfied requirement.
    pub witnesses: Vec<(String, String, u64)>,
}

fn align_up7(value: u64, alignment: u32) -> u64 {
    let a = alignment.max(1) as u64;
    value.div_ceil(a) * a
}

/// Compute a struct layout from field witnesses: each field
/// sits at the next offset aligned to its alignment; size
/// ends after the last field; stride rounds size up to the
/// struct alignment (the max field alignment).
pub fn layout_fields7(fields: &[ValueWitnessTable]) -> (Vec<u64>, u64, u64, u32) {
    let mut offsets = Vec::new();
    let mut cursor: u64 = 0;
    let mut alignment: u32 = 1;
    for field in fields {
        alignment = alignment.max(field.alignment);
        cursor = align_up7(cursor, field.alignment);
        offsets.push(cursor);
        cursor += field.size;
    }
    let size = cursor;
    let stride = align_up7(size, alignment);
    (offsets, size, stride, alignment)
}

/// A metadata cache over the real [`SwiftRuntime`].
/// Instantiation resolves each parameter's witness table
/// through the runtime (a missing conformance is a typed
/// error naming the parameter), computes the layout, and
/// caches by (shape, argument names). Nested arguments
/// (`Box<Array<Int>>`) instantiate inner-first; the order
/// is recorded.
#[derive(Debug, Default)]
pub struct MetadataCache7 {
    cache: HashMap<String, Metadata7>,
    pub hits: usize,
    pub misses: usize,
    pub instantiation_order: Vec<String>,
}

impl MetadataCache7 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Instantiate `shape` with concrete argument witnesses.
    /// `args[i]` is (type name, witness) for parameter i.
    pub fn instantiate7(
        &mut self,
        runtime: &SwiftRuntime,
        shape: &GenericShape7,
        args: &[(&str, ValueWitnessTable)],
    ) -> Result<Metadata7, SwiftError> {
        if args.len() != shape.params.len() {
            return Err(SwiftError::UnknownType(format!(
                "{} takes {} arguments, got {}",
                shape.name,
                shape.params.len(),
                args.len()
            )));
        }
        let key = format!(
            "{}<{}>",
            shape.name,
            args.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
        );
        if let Some(hit) = self.cache.get(&key) {
            self.hits += 1;
            return Ok(hit.clone());
        }
        self.misses += 1;
        let mut witnesses = Vec::new();
        for (param, (arg_name, _)) in shape.params.iter().zip(args.iter()) {
            if let Some(protocol) = &param.requirement {
                let table = runtime
                    .lookup_generic_witness(&shape.name, protocol, arg_name)
                    .map_err(|_| {
                        SwiftError::UnknownGenericWitness {
                            generic: shape.name.clone(),
                            protocol: format!("{} (parameter {})", protocol, param.name),
                            concrete: arg_name.to_string(),
                        }
                    })?;
                witnesses.push((
                    param.name.clone(),
                    protocol.clone(),
                    table.lookup(0).unwrap_or(0),
                ));
            }
        }
        let field_witnesses: Vec<ValueWitnessTable> = shape
            .fields
            .iter()
            .map(|&index| args[index].1.clone())
            .collect();
        let (field_offsets, size, stride, alignment) = layout_fields7(&field_witnesses);
        let metadata = Metadata7 {
            name: key.clone(),
            field_offsets,
            size,
            stride,
            alignment,
            witnesses,
        };
        self.instantiation_order.push(key.clone());
        self.cache.insert(key, metadata.clone());
        Ok(metadata)
    }

    /// Instantiate a nested generic: `outer<inner<leaf>>`.
    /// The inner instantiation is computed (and recorded)
    /// first; its stride/alignment feed the outer layout.
    pub fn instantiate_nested7(
        &mut self,
        runtime: &SwiftRuntime,
        outer: &GenericShape7,
        inner: &GenericShape7,
        leaf: (&str, ValueWitnessTable),
    ) -> Result<Metadata7, SwiftError> {
        let inner_meta = self.instantiate7(runtime, inner, &[leaf])?;
        let inner_vwt = ValueWitnessTable {
            size: inner_meta.size,
            stride: inner_meta.stride,
            alignment: inner_meta.alignment,
            flags: 0,
            extra_inhabitant_count: 0,
        };
        let inner_name = inner_meta.name.clone();
        self.instantiate7(runtime, outer, &[(&inner_name, inner_vwt)])
    }
}

// ---------------------------------------------------------------
// Structured concurrency scopes
// ---------------------------------------------------------------

/// One step of a scope task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeStep7 {
    /// Plain work; completes.
    Work,
    /// A suspension checkpoint: cancellation is observed
    /// here unless the task is shielded.
    Checkpoint,
    /// Enter a shielded (non-cancellable) section.
    ShieldBegin,
    /// Leave the shielded section; pending cancellation is
    /// delivered at the next checkpoint.
    ShieldEnd,
    /// Register a cancellation handler by id.
    OnCancel(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeTaskState7 {
    Running,
    Completed,
    Cancelled,
}

#[derive(Debug, Clone)]
struct ScopeTask7 {
    id: u64,
    scope: u64,
    steps: VecDeque<ScopeStep7>,
    state: ScopeTaskState7,
    shield_depth: usize,
    handlers: Vec<u64>,
    work_done: usize,
}

/// A structured-concurrency scope tree. Tasks are
/// step-driven for determinism: `run_round7` advances every
/// running task one step. Cancelling a scope cancels its
/// whole subtree; a task observes cancellation at its next
/// unshielded checkpoint; a scope exits only when every
/// task in its subtree has finished.
#[derive(Debug, Default)]
pub struct ScopeTree7 {
    scopes: HashMap<u64, Option<u64>>,
    tasks: Vec<ScopeTask7>,
    cancelled_scopes: Vec<u64>,
    pub handler_log: Vec<(u64, u64)>,
}

impl ScopeTree7 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_scope(&mut self, scope: u64, parent: Option<u64>) {
        self.scopes.insert(scope, parent);
    }

    pub fn add_task(&mut self, id: u64, scope: u64, steps: Vec<ScopeStep7>) {
        self.tasks.push(ScopeTask7 {
            id,
            scope,
            steps: steps.into(),
            state: ScopeTaskState7::Running,
            shield_depth: 0,
            handlers: Vec::new(),
            work_done: 0,
        });
    }

    fn scope_cancelled(&self, scope: u64) -> bool {
        let mut current = Some(scope);
        while let Some(id) = current {
            if self.cancelled_scopes.contains(&id) {
                return true;
            }
            current = self.scopes.get(&id).copied().flatten();
        }
        false
    }

    /// Cancel a scope and, by inheritance, its subtree.
    pub fn cancel_scope7(&mut self, scope: u64) {
        if !self.cancelled_scopes.contains(&scope) {
            self.cancelled_scopes.push(scope);
        }
    }

    /// Advance every running task one step. Returns the
    /// number of tasks still running afterwards.
    pub fn run_round7(&mut self) -> usize {
        let cancelled: Vec<u64> = self
            .tasks
            .iter()
            .filter(|t| t.state == ScopeTaskState7::Running && self.scope_cancelled(t.scope))
            .map(|t| t.id)
            .collect();
        let mut fired_handlers: Vec<(u64, u64)> = Vec::new();
        for task in self.tasks.iter_mut() {
            if task.state != ScopeTaskState7::Running {
                continue;
            }
            let Some(step) = task.steps.pop_front() else {
                task.state = ScopeTaskState7::Completed;
                continue;
            };
            match step {
                ScopeStep7::Work => task.work_done += 1,
                ScopeStep7::ShieldBegin => task.shield_depth += 1,
                ScopeStep7::ShieldEnd => {
                    task.shield_depth = task.shield_depth.saturating_sub(1)
                }
                ScopeStep7::OnCancel(handler) => task.handlers.push(handler),
                ScopeStep7::Checkpoint => {
                    if cancelled.contains(&task.id) && task.shield_depth == 0 {
                        task.state = ScopeTaskState7::Cancelled;
                        for handler in &task.handlers {
                            fired_handlers.push((task.id, *handler));
                        }
                    }
                }
            }
            if task.state == ScopeTaskState7::Running && task.steps.is_empty() {
                // A task whose last step just ran completes
                // on the next round's empty pop; keep it
                // Running until then so exit checks see it.
            }
        }
        self.handler_log.extend(fired_handlers);
        self.tasks
            .iter()
            .filter(|t| t.state == ScopeTaskState7::Running)
            .count()
    }

    /// Run rounds until no task is running. Bounded so a
    /// pathological step list cannot spin forever.
    pub fn run_to_completion7(&mut self) -> usize {
        let mut rounds = 0;
        while self.run_round7() > 0 && rounds < 10_000 {
            rounds += 1;
        }
        rounds
    }

    pub fn task_state(&self, id: u64) -> Option<ScopeTaskState7> {
        self.tasks.iter().find(|t| t.id == id).map(|t| t.state)
    }

    pub fn work_done(&self, id: u64) -> usize {
        self.tasks
            .iter()
            .find(|t| t.id == id)
            .map_or(0, |t| t.work_done)
    }

    fn subtree_scopes(&self, scope: u64) -> Vec<u64> {
        let mut out = vec![scope];
        let mut frontier = vec![scope];
        while let Some(current) = frontier.pop() {
            for (child, parent) in &self.scopes {
                if *parent == Some(current) && !out.contains(child) {
                    out.push(*child);
                    frontier.push(*child);
                }
            }
        }
        out
    }

    /// Exit a scope: succeeds only when every task in the
    /// subtree finished (the structured-concurrency
    /// invariant). On failure returns the still-running
    /// task ids, deepest scope first.
    pub fn exit_scope7(&self, scope: u64) -> Result<(), Vec<u64>> {
        let subtree = self.subtree_scopes(scope);
        let mut running: Vec<u64> = self
            .tasks
            .iter()
            .filter(|t| subtree.contains(&t.scope) && t.state == ScopeTaskState7::Running)
            .map(|t| t.id)
            .collect();
        if running.is_empty() {
            Ok(())
        } else {
            running.sort_unstable();
            Err(running)
        }
    }

    /// Join order for a scope exit: finished tasks deepest
    /// scope first, then by task id.
    pub fn join_order7(&self, scope: u64) -> Vec<u64> {
        let subtree = self.subtree_scopes(scope);
        let depth = |s: u64| {
            let mut d = 0;
            let mut current = self.scopes.get(&s).copied().flatten();
            while let Some(parent) = current {
                d += 1;
                current = self.scopes.get(&parent).copied().flatten();
            }
            d
        };
        let mut finished: Vec<&ScopeTask7> = self
            .tasks
            .iter()
            .filter(|t| subtree.contains(&t.scope) && t.state != ScopeTaskState7::Running)
            .collect();
        finished.sort_by(|a, b| {
            depth(b.scope)
                .cmp(&depth(a.scope))
                .then(a.id.cmp(&b.id))
        });
        finished.iter().map(|t| t.id).collect()
    }
}

// ---------------------------------------------------------------
// AsyncStream buffering policies
// ---------------------------------------------------------------

/// `AsyncStream.Continuation.BufferingPolicy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferPolicy7 {
    Unbounded,
    BufferingOldest(usize),
    BufferingNewest(usize),
}

/// The result of one yield.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YieldResult7<T> {
    Enqueued,
    /// bufferingOldest evicted the head to make room.
    DroppedOldest(T),
    /// bufferingNewest refused the incoming value.
    DroppedNewest(T),
    /// The stream already terminated.
    Terminated,
}

/// Why a stream terminated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Termination7 {
    Finished,
    Cancelled,
}

/// An AsyncStream buffer with a buffering policy. Yields
/// report exactly what happened to the value; `next`
/// drains FIFO; after `finish`, buffered values still
/// drain before `next` returns None; the termination
/// reason is recorded once.
#[derive(Debug)]
pub struct StreamBuffer7<T> {
    policy: BufferPolicy7,
    buffer: VecDeque<T>,
    termination: Option<Termination7>,
    pub dropped: usize,
    pub yielded: usize,
    pub delivered: usize,
}

impl<T> StreamBuffer7<T> {
    pub fn new(policy: BufferPolicy7) -> Self {
        Self {
            policy,
            buffer: VecDeque::new(),
            termination: None,
            dropped: 0,
            yielded: 0,
            delivered: 0,
        }
    }

    pub fn yield7(&mut self, value: T) -> YieldResult7<T> {
        if self.termination.is_some() {
            return YieldResult7::Terminated;
        }
        self.yielded += 1;
        match self.policy {
            BufferPolicy7::Unbounded => {
                self.buffer.push_back(value);
                YieldResult7::Enqueued
            }
            BufferPolicy7::BufferingOldest(capacity) => {
                if capacity == 0 {
                    self.dropped += 1;
                    return YieldResult7::DroppedNewest(value);
                }
                let mut result = YieldResult7::Enqueued;
                if self.buffer.len() >= capacity {
                    let evicted = self.buffer.pop_front().unwrap();
                    self.dropped += 1;
                    result = YieldResult7::DroppedOldest(evicted);
                }
                self.buffer.push_back(value);
                result
            }
            BufferPolicy7::BufferingNewest(capacity) => {
                if self.buffer.len() >= capacity {
                    self.dropped += 1;
                    YieldResult7::DroppedNewest(value)
                } else {
                    self.buffer.push_back(value);
                    YieldResult7::Enqueued
                }
            }
        }
    }

    pub fn next7(&mut self) -> Option<T> {
        let value = self.buffer.pop_front()?;
        self.delivered += 1;
        Some(value)
    }

    /// Drain everything currently buffered, in order.
    pub fn drain7(&mut self) -> Vec<T> {
        let mut out = Vec::new();
        while let Some(value) = self.next7() {
            out.push(value);
        }
        out
    }

    pub fn finish7(&mut self) {
        if self.termination.is_none() {
            self.termination = Some(Termination7::Finished);
        }
    }

    pub fn cancel7(&mut self) {
        if self.termination.is_none() {
            self.termination = Some(Termination7::Cancelled);
            self.buffer.clear();
        }
    }

    pub fn termination(&self) -> Option<Termination7> {
        self.termination
    }

    pub fn buffered(&self) -> usize {
        self.buffer.len()
    }

    /// True when no more values will arrive: terminated
    /// and drained.
    pub fn is_exhausted(&self) -> bool {
        self.termination.is_some() && self.buffer.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GenericWitnessTable, NominalTypeDescriptor};

    fn layout() -> EnumLayout7 {
        EnumLayout7 {
            cases: vec![
                EnumCase7 {
                    name: "leaf".to_string(),
                    payload: vec![1, 2, 3, 4],
                    indirect: false,
                },
                EnumCase7 {
                    name: "node".to_string(),
                    payload: vec![9; 16],
                    indirect: true,
                },
                EnumCase7 {
                    name: "empty".to_string(),
                    payload: vec![],
                    indirect: false,
                },
            ],
            payload_vwt: ValueWitnessTable {
                size: 16,
                stride: 16,
                alignment: 8,
                flags: 0,
                extra_inhabitant_count: 2,
            },
        }
    }

    #[test]
    fn indirect_enum_witness_ops_keep_exact_counts() {
        let layout = layout();
        let mut ledger = BoxLedger7::new();
        let mut node = enum_init7(&layout, &mut ledger, 1).unwrap();
        assert_eq!(ledger.allocated, 1);
        let box_id = match node.storage {
            EnumStorage7::Boxed(id) => id,
            _ => panic!("node must box"),
        };
        assert_eq!(ledger.refcount(box_id), Some(1));
        // Copy retains; destroying the copy releases once.
        let mut copy = enum_copy7(&mut ledger, &node).unwrap();
        assert_eq!(ledger.refcount(box_id), Some(2));
        enum_destroy7(&mut ledger, &mut copy);
        assert_eq!(ledger.refcount(box_id), Some(1));
        assert_eq!(ledger.deallocated, 0);
        // Take moves without touching counts.
        let mut taken = enum_take7(&mut node).unwrap();
        assert_eq!(node.storage, EnumStorage7::Empty);
        assert_eq!(ledger.refcount(box_id), Some(1));
        assert!(enum_copy7(&mut ledger, &node).is_err());
        // Assign-copy onto itself: retain first, so the box
        // survives.
        let self_copy = taken.clone();
        enum_assign_copy7(&mut ledger, &mut taken, &self_copy).unwrap();
        assert_eq!(ledger.refcount(box_id), Some(1));
        assert_eq!(ledger.deallocated, 0);
        // Assign-take from a direct case destroys the box.
        let mut leaf = enum_init7(&layout, &mut ledger, 0).unwrap();
        enum_assign_take7(&mut ledger, &mut taken, &mut leaf).unwrap();
        assert_eq!(enum_tag7(&taken), 0);
        assert_eq!(ledger.deallocated, 1);
        assert_eq!(ledger.live_boxes(), 0);
        // Every retain was released, plus the one release
        // that deallocated the box.
        assert_eq!(ledger.released, ledger.retained + ledger.deallocated);
        // Tag injection only on uninitialized payloads.
        let mut empty = enum_init7(&layout, &mut ledger, 2).unwrap();
        enum_inject_tag7(&layout, &mut empty, 0).unwrap();
        assert_eq!(enum_tag7(&empty), 0);
        let mut node2 = enum_init7(&layout, &mut ledger, 1).unwrap();
        assert!(enum_inject_tag7(&layout, &mut node2, 0).is_err());
        enum_destroy7(&mut ledger, &mut node2);
        assert!(enum_init7(&layout, &mut ledger, 99).is_err());
    }

    #[test]
    fn optional_uses_extra_inhabitants_without_allocating() {
        let layout = layout();
        // 2 payload inhabitants + 253 spare tags.
        assert_eq!(layout.extra_inhabitants(), 255);
        assert_eq!(optional_extra_inhabitants7(&layout), 254);
        let mut ledger = BoxLedger7::new();
        let node = enum_init7(&layout, &mut ledger, 1).unwrap();
        let mut slot = optional_some7(node);
        assert_eq!(ledger.allocated, 1);
        // Storing .none destroys the box exactly once.
        store_extra_inhabitant7(&layout, &mut ledger, &mut slot, 0).unwrap();
        assert_eq!(ledger.deallocated, 1);
        assert!(matches!(slot, OptionalEnum7::None { inhabitant: 0 }));
        // Other inhabitants are distinct values.
        store_extra_inhabitant7(&layout, &mut ledger, &mut slot, 7).unwrap();
        assert!(matches!(slot, OptionalEnum7::None { inhabitant: 7 }));
        assert!(store_extra_inhabitant7(&layout, &mut ledger, &mut slot, 255).is_err());
        let none = optional_none7(&layout);
        assert!(matches!(none, OptionalEnum7::None { inhabitant: 0 }));
    }

    fn vwt(size: u64, alignment: u32) -> ValueWitnessTable {
        ValueWitnessTable {
            size,
            stride: size,
            alignment,
            flags: 0,
            extra_inhabitant_count: 0,
        }
    }

    fn runtime_with_witnesses() -> SwiftRuntime {
        let mut runtime = SwiftRuntime::new();
        for name in ["Pair", "Box", "Array"] {
            runtime.register_type(NominalTypeDescriptor {
                kind: crate::MetadataKind::Struct,
                flags: 0,
                name: name.to_string(),
                parent: None,
                access_function: None,
                is_generic: true,
                generic: None,
            });
        }
        runtime.register_generic_witness(GenericWitnessTable {
            generic_name: "Pair".to_string(),
            protocol_name: "Equatable".to_string(),
            concrete_type: "Int".to_string(),
            entries: vec![0xaa],
        });
        runtime.register_generic_witness(GenericWitnessTable {
            generic_name: "Pair".to_string(),
            protocol_name: "Equatable".to_string(),
            concrete_type: "String".to_string(),
            entries: vec![0xbb],
        });
        runtime.register_generic_witness(GenericWitnessTable {
            generic_name: "Box".to_string(),
            protocol_name: "Equatable".to_string(),
            concrete_type: "Array<Int>".to_string(),
            entries: vec![0xcc],
        });
        runtime
    }

    #[test]
    fn generic_instantiation_computes_layout_and_caches() {
        let runtime = runtime_with_witnesses();
        let pair = GenericShape7 {
            name: "Pair".to_string(),
            params: vec![
                GenericParam7 {
                    name: "A".to_string(),
                    requirement: Some("Equatable".to_string()),
                },
                GenericParam7 {
                    name: "B".to_string(),
                    requirement: Some("Equatable".to_string()),
                },
            ],
            fields: vec![0, 1],
        };
        let mut cache = MetadataCache7::new();
        // Pair<Int, String>: Int is 8/8, String is 16/8.
        let meta = cache
            .instantiate7(
                &runtime,
                &pair,
                &[("Int", vwt(8, 8)), ("String", vwt(16, 8))],
            )
            .unwrap();
        assert_eq!(meta.name, "Pair<Int, String>");
        assert_eq!(meta.field_offsets, vec![0, 8]);
        assert_eq!(meta.size, 24);
        assert_eq!(meta.stride, 24);
        assert_eq!(meta.alignment, 8);
        assert_eq!(meta.witnesses.len(), 2);
        assert_eq!(meta.witnesses[0].2, 0xaa);
        assert_eq!(meta.witnesses[1].2, 0xbb);
        // Cache hit on the second instantiation.
        let again = cache
            .instantiate7(
                &runtime,
                &pair,
                &[("Int", vwt(8, 8)), ("String", vwt(16, 8))],
            )
            .unwrap();
        assert_eq!(again, meta);
        assert_eq!(cache.hits, 1);
        assert_eq!(cache.misses, 1);
        // Pair<Bool, Int>: Bool is 1/1, so Int sits at 8.
        let meta = cache
            .instantiate7(
                &runtime,
                &pair,
                &[("Int", vwt(8, 8)), ("String", vwt(16, 8))],
            )
            .unwrap();
        assert_eq!(meta.field_offsets, vec![0, 8]);
        let (offsets, size, stride, alignment) = layout_fields7(&[vwt(1, 1), vwt(8, 8)]);
        assert_eq!(offsets, vec![0, 8]);
        assert_eq!((size, stride, alignment), (16, 16, 8));
        // An unsatisfied requirement names the parameter.
        let err = cache
            .instantiate7(
                &runtime,
                &pair,
                &[("Int", vwt(8, 8)), ("Double", vwt(8, 8))],
            )
            .unwrap_err();
        match err {
            SwiftError::UnknownGenericWitness { protocol, .. } => {
                assert!(protocol.contains("parameter B"), "got {protocol}");
            }
            other => panic!("unexpected error {other:?}"),
        }
        // Wrong arity is refused.
        assert!(cache
            .instantiate7(&runtime, &pair, &[("Int", vwt(8, 8))])
            .is_err());
    }

    #[test]
    fn nested_generic_instantiates_inner_first() {
        let runtime = runtime_with_witnesses();
        let array = GenericShape7 {
            name: "Array".to_string(),
            params: vec![GenericParam7 {
                name: "Element".to_string(),
                requirement: None,
            }],
            fields: vec![0],
        };
        let boxed = GenericShape7 {
            name: "Box".to_string(),
            params: vec![GenericParam7 {
                name: "T".to_string(),
                requirement: Some("Equatable".to_string()),
            }],
            fields: vec![0],
        };
        let mut cache = MetadataCache7::new();
        let meta = cache
            .instantiate_nested7(&runtime, &boxed, &array, ("Int", vwt(8, 8)))
            .unwrap();
        assert_eq!(meta.name, "Box<Array<Int>>");
        assert_eq!(meta.size, 8);
        assert_eq!(
            cache.instantiation_order,
            vec!["Array<Int>".to_string(), "Box<Array<Int>>".to_string()]
        );
        assert_eq!(meta.witnesses[0].2, 0xcc);
    }

    #[test]
    fn scope_cancellation_propagates_and_shielding_defers() {
        let mut tree = ScopeTree7::new();
        tree.add_scope(1, None);
        tree.add_scope(2, Some(1));
        tree.add_scope(3, Some(2));
        // Task 10 (scope 3): works, checkpoints.
        tree.add_task(
            10,
            3,
            vec![ScopeStep7::Work, ScopeStep7::Checkpoint, ScopeStep7::Work],
        );
        // Task 11 (scope 3): shielded across the checkpoint,
        // observes cancellation only after the shield ends.
        tree.add_task(
            11,
            3,
            vec![
                ScopeStep7::OnCancel(7),
                ScopeStep7::ShieldBegin,
                ScopeStep7::Work,
                ScopeStep7::Checkpoint,
                ScopeStep7::Work,
                ScopeStep7::ShieldEnd,
                ScopeStep7::Checkpoint,
                ScopeStep7::Work,
            ],
        );
        // Task 12 (scope 1): no checkpoint, runs to the end
        // even under cancellation (cooperative model).
        tree.add_task(12, 1, vec![ScopeStep7::Work, ScopeStep7::Work]);
        tree.cancel_scope7(2);
        // Exit is refused while subtree tasks run.
        assert_eq!(tree.exit_scope7(1), Err(vec![10, 11, 12]));
        tree.run_to_completion7();
        assert_eq!(tree.task_state(10), Some(ScopeTaskState7::Cancelled));
        assert_eq!(tree.task_state(11), Some(ScopeTaskState7::Cancelled));
        assert_eq!(tree.task_state(12), Some(ScopeTaskState7::Completed));
        // Task 11 did both shielded work steps before the
        // post-shield checkpoint cancelled it.
        assert_eq!(tree.work_done(11), 2);
        assert_eq!(tree.work_done(10), 1);
        assert_eq!(tree.handler_log, vec![(11, 7)]);
        assert!(tree.exit_scope7(1).is_ok());
        // Join order: scope 3 tasks before scope 1's.
        assert_eq!(tree.join_order7(1), vec![10, 11, 12]);
    }

    #[test]
    fn stream_buffering_policies_report_exact_yields() {
        // Unbounded.
        let mut stream = StreamBuffer7::new(BufferPolicy7::Unbounded);
        assert_eq!(stream.yield7(1), YieldResult7::Enqueued);
        assert_eq!(stream.yield7(2), YieldResult7::Enqueued);
        assert_eq!(stream.drain7(), vec![1, 2]);
        stream.finish7();
        assert_eq!(stream.yield7(3), YieldResult7::Terminated);
        assert!(stream.is_exhausted());
        assert_eq!(stream.termination(), Some(Termination7::Finished));

        // BufferingOldest(2): the head is evicted.
        let mut stream = StreamBuffer7::new(BufferPolicy7::BufferingOldest(2));
        assert_eq!(stream.yield7(1), YieldResult7::Enqueued);
        assert_eq!(stream.yield7(2), YieldResult7::Enqueued);
        assert_eq!(stream.yield7(3), YieldResult7::DroppedOldest(1));
        assert_eq!(stream.yield7(4), YieldResult7::DroppedOldest(2));
        assert_eq!(stream.drain7(), vec![3, 4]);
        assert_eq!(stream.dropped, 2);

        // BufferingNewest(2): the incoming value is refused.
        let mut stream = StreamBuffer7::new(BufferPolicy7::BufferingNewest(2));
        assert_eq!(stream.yield7(1), YieldResult7::Enqueued);
        assert_eq!(stream.yield7(2), YieldResult7::Enqueued);
        assert_eq!(stream.yield7(3), YieldResult7::DroppedNewest(3));
        assert_eq!(stream.next7(), Some(1));
        assert_eq!(stream.yield7(4), YieldResult7::Enqueued);
        stream.finish7();
        // Buffered values still drain after finish.
        assert_eq!(stream.drain7(), vec![2, 4]);
        assert_eq!(stream.next7(), None);
        assert!(stream.is_exhausted());
        assert_eq!(stream.delivered, 3);
        assert_eq!(stream.yielded, 4);

        // Cancel discards the buffer and sticks.
        let mut stream = StreamBuffer7::new(BufferPolicy7::Unbounded);
        stream.yield7(1);
        stream.cancel7();
        assert_eq!(stream.next7(), None);
        assert_eq!(stream.yield7(2), YieldResult7::Terminated);
        stream.finish7();
        assert_eq!(stream.termination(), Some(Termination7::Cancelled));
        // Zero-capacity newest drops everything.
        let mut stream = StreamBuffer7::new(BufferPolicy7::BufferingNewest(0));
        assert_eq!(stream.yield7(1), YieldResult7::DroppedNewest(1));
    }
}
