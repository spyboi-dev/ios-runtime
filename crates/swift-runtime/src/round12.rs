//! Swift round 12 (Milestone 106): protocol witness
//! thunk caching, value-witness layout for resilient
//! types, dynamic-cast failure paths, and task
//! cancellation propagation.
//!
//! Dispatch through a protocol existential resolves
//! a requirement to a witness thunk: the
//! conformance's own witness when it provides one,
//! otherwise the protocol extension's default
//! implementation. Resolutions cache per conformance
//! and requirement; replacing a witness or
//! re-registering a conformance invalidates exactly
//! the cached entries it affects, so a stale thunk
//! is never dispatched.
//!
//! A resilient type's layout is computed at runtime
//! from its fields: offsets align up in declaration
//! order, size and stride follow the widest field
//! alignment, and the value-witness flags (POD,
//! bitwise-takable) hold only when every field
//! carries them. Library evolution compares an old
//! layout with a new field list: appended fields
//! preserve offsets, inserted fields shift them,
//! and a frozen type refuses any layout change.
//!
//! A dynamic cast fails for named reasons: the
//! dynamic type is not a subclass of the target, no
//! conformance exists, a conditional conformance's
//! generic requirements are unmet, or the value is
//! nil. `as?` turns a failure into nil; `as!` traps
//! with the same reason. Nil casts to an optional
//! target succeed, and bridged types cast across
//! the bridge.
//!
//! Cancellation propagates from a task to its
//! structured children and stops at detached tasks.
//! Cancellation handlers fire in reverse
//! registration order, a handler registered on an
//! already-cancelled task fires at once, and a
//! cancellation shield hides the cancellation
//! (handlers and checkpoints included) until the
//! shield exits.

use std::collections::HashMap;

// ---------------------------------------------------------------
// Witness thunk caching
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement12 {
    pub name: String,
    pub has_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Protocol12 {
    pub name: String,
    pub requirements: Vec<Requirement12>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conformance12 {
    pub id: u64,
    pub type_name: String,
    pub protocol: String,
    /// Requirement name to witness thunk id.
    pub witnesses: HashMap<String, u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThunkSource12 {
    Witness,
    Default,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thunk12 {
    pub id: u64,
    pub source: ThunkSource12,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThunkError12 {
    UnknownProtocol(String),
    UnknownConformance(u64),
    UnknownRequirement {
        protocol: String,
        requirement: String,
    },
    MissingWitness {
        conformance: u64,
        requirement: String,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThunkStats12 {
    pub resolutions: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub invalidations: usize,
    pub default_dispatches: usize,
}

fn default_thunk_id12(protocol: &str, requirement: &str) -> u64 {
    let mut state: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in protocol.bytes().chain([0]).chain(requirement.bytes()) {
        state ^= byte as u64;
        state = state.wrapping_mul(0x100_0000_01b3);
        state ^= state >> 29;
    }
    state | 1
}

/// Witness-thunk resolution with a per-conformance
/// cache and targeted invalidation.
#[derive(Debug, Default)]
pub struct ThunkCache12 {
    protocols: HashMap<String, Protocol12>,
    conformances: HashMap<u64, Conformance12>,
    cache: HashMap<(u64, String), Thunk12>,
    stats: ThunkStats12,
}

impl ThunkCache12 {
    pub fn new12() -> Self {
        Self::default()
    }

    pub fn stats12(&self) -> ThunkStats12 {
        self.stats
    }

    pub fn register_protocol12(&mut self, protocol: Protocol12) {
        self.protocols.insert(protocol.name.clone(), protocol);
    }

    /// Register a conformance. Re-registering an id
    /// replaces it and invalidates its cached
    /// thunks.
    pub fn register_conformance12(
        &mut self,
        conformance: Conformance12,
    ) -> Result<usize, ThunkError12> {
        if !self.protocols.contains_key(&conformance.protocol) {
            return Err(ThunkError12::UnknownProtocol(conformance.protocol));
        }
        let id = conformance.id;
        self.conformances.insert(id, conformance);
        Ok(self.invalidate12(id))
    }

    /// Drop cached thunks for one conformance.
    /// Returns entries removed.
    pub fn invalidate12(&mut self, conformance: u64) -> usize {
        let before = self.cache.len();
        self.cache.retain(|(id, _), _| *id != conformance);
        let removed = before - self.cache.len();
        self.stats.invalidations += removed;
        removed
    }

    /// Drop cached thunks for every conformance of
    /// a protocol.
    pub fn invalidate_protocol12(&mut self, protocol: &str) -> usize {
        let ids: Vec<u64> = self
            .conformances
            .values()
            .filter(|c| c.protocol == protocol)
            .map(|c| c.id)
            .collect();
        ids.iter().map(|id| self.invalidate12(*id)).sum()
    }

    /// Replace one witness, invalidating its cached
    /// resolution.
    pub fn replace_witness12(
        &mut self,
        conformance: u64,
        requirement: &str,
        thunk_id: u64,
    ) -> Result<(), ThunkError12> {
        let record = self
            .conformances
            .get_mut(&conformance)
            .ok_or(ThunkError12::UnknownConformance(conformance))?;
        record
            .witnesses
            .insert(requirement.to_string(), thunk_id);
        if self
            .cache
            .remove(&(conformance, requirement.to_string()))
            .is_some()
        {
            self.stats.invalidations += 1;
        }
        Ok(())
    }

    /// Resolve a requirement dispatch: the
    /// conformance's witness, else the protocol
    /// default, else a named missing-witness error.
    pub fn dispatch12(
        &mut self,
        conformance: u64,
        requirement: &str,
    ) -> Result<Thunk12, ThunkError12> {
        self.stats.resolutions += 1;
        let key = (conformance, requirement.to_string());
        if let Some(thunk) = self.cache.get(&key) {
            self.stats.cache_hits += 1;
            return Ok(*thunk);
        }
        self.stats.cache_misses += 1;
        let record = self
            .conformances
            .get(&conformance)
            .ok_or(ThunkError12::UnknownConformance(conformance))?;
        let protocol = self
            .protocols
            .get(&record.protocol)
            .ok_or_else(|| ThunkError12::UnknownProtocol(record.protocol.clone()))?;
        let requirement_record = protocol
            .requirements
            .iter()
            .find(|r| r.name == requirement)
            .ok_or_else(|| ThunkError12::UnknownRequirement {
                protocol: record.protocol.clone(),
                requirement: requirement.to_string(),
            })?;
        let thunk = if let Some(id) = record.witnesses.get(requirement) {
            Thunk12 {
                id: *id,
                source: ThunkSource12::Witness,
            }
        } else if requirement_record.has_default {
            self.stats.default_dispatches += 1;
            Thunk12 {
                id: default_thunk_id12(&record.protocol, requirement),
                source: ThunkSource12::Default,
            }
        } else {
            return Err(ThunkError12::MissingWitness {
                conformance,
                requirement: requirement.to_string(),
            });
        };
        self.cache.insert(key, thunk);
        Ok(thunk)
    }
}

// ---------------------------------------------------------------
// Resilient value-witness layout
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field12 {
    pub name: String,
    pub size: usize,
    pub alignment: usize,
    pub is_pod: bool,
    pub bitwise_takable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout12 {
    pub offsets: Vec<(String, usize)>,
    pub size: usize,
    pub stride: usize,
    pub alignment: usize,
    /// Bytes inside the stride that hold no field.
    pub padding: usize,
    pub is_pod: bool,
    pub is_bitwise_takable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutError12 {
    BadAlignment(String),
    Duplicate(String),
    FrozenChange,
}

fn align_up12(value: usize, alignment: usize) -> usize {
    value.div_ceil(alignment) * alignment
}

/// Compute a resilient struct layout: fields in
/// declaration order, each aligned up; stride
/// rounds size to the widest alignment. An empty
/// struct has size 0 and stride 1.
pub fn layout_resilient12(fields: &[Field12]) -> Result<Layout12, LayoutError12> {
    let mut seen: Vec<&str> = Vec::new();
    for field in fields {
        if seen.contains(&field.name.as_str()) {
            return Err(LayoutError12::Duplicate(field.name.clone()));
        }
        seen.push(&field.name);
        if !field.alignment.is_power_of_two() || field.alignment > 64 {
            return Err(LayoutError12::BadAlignment(field.name.clone()));
        }
    }
    if fields.is_empty() {
        return Ok(Layout12 {
            offsets: Vec::new(),
            size: 0,
            stride: 1,
            alignment: 1,
            padding: 1,
            is_pod: true,
            is_bitwise_takable: true,
        });
    }
    let alignment = fields.iter().map(|f| f.alignment).max().unwrap();
    let mut offsets = Vec::new();
    let mut cursor = 0usize;
    let mut field_bytes = 0usize;
    for field in fields {
        cursor = align_up12(cursor, field.alignment);
        offsets.push((field.name.clone(), cursor));
        cursor += field.size;
        field_bytes += field.size;
    }
    let size = cursor;
    let stride = align_up12(size, alignment);
    Ok(Layout12 {
        offsets,
        size,
        stride,
        alignment,
        padding: stride - field_bytes,
        is_pod: fields.iter().all(|f| f.is_pod),
        is_bitwise_takable: fields.iter().all(|f| f.bitwise_takable),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evolution12 {
    pub layout: Layout12,
    /// Fields present in both layouts whose offset
    /// moved.
    pub shifted: Vec<String>,
    pub appended: Vec<String>,
    pub removed: Vec<String>,
    pub size_delta: i64,
    /// Every surviving field kept its offset.
    pub offsets_preserved: bool,
}

/// Compare an old field list with a new one under
/// library evolution. A frozen type refuses any
/// change to offsets, size, stride, or field set.
pub fn evolve_layout12(
    old: &[Field12],
    new: &[Field12],
    frozen: bool,
) -> Result<Evolution12, LayoutError12> {
    let old_layout = layout_resilient12(old)?;
    let layout = layout_resilient12(new)?;
    let old_offsets: HashMap<&str, usize> = old_layout
        .offsets
        .iter()
        .map(|(name, offset)| (name.as_str(), *offset))
        .collect();
    let new_offsets: HashMap<&str, usize> = layout
        .offsets
        .iter()
        .map(|(name, offset)| (name.as_str(), *offset))
        .collect();
    let shifted: Vec<String> = new
        .iter()
        .filter(|field| {
            old_offsets
                .get(field.name.as_str())
                .is_some_and(|old| *old != new_offsets[field.name.as_str()])
        })
        .map(|field| field.name.clone())
        .collect();
    let appended: Vec<String> = new
        .iter()
        .filter(|field| !old_offsets.contains_key(field.name.as_str()))
        .map(|field| field.name.clone())
        .collect();
    let removed: Vec<String> = old
        .iter()
        .filter(|field| !new_offsets.contains_key(field.name.as_str()))
        .map(|field| field.name.clone())
        .collect();
    if frozen
        && (!shifted.is_empty()
            || !appended.is_empty()
            || !removed.is_empty()
            || layout.size != old_layout.size
            || layout.stride != old_layout.stride)
    {
        return Err(LayoutError12::FrozenChange);
    }
    Ok(Evolution12 {
        size_delta: layout.size as i64 - old_layout.size as i64,
        offsets_preserved: shifted.is_empty(),
        layout,
        shifted,
        appended,
        removed,
    })
}

// ---------------------------------------------------------------
// Dynamic-cast failure paths
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition12 {
    /// The concrete generic argument type that must
    /// conform.
    pub generic_arg: String,
    pub protocol: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConformanceRef12 {
    pub protocol: String,
    pub conditions: Vec<Condition12>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeDesc12 {
    pub name: String,
    pub superclass: Option<String>,
    pub conformances: Vec<ConformanceRef12>,
    /// The type this one bridges to, when it has a
    /// bridged counterpart.
    pub bridge_to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Value12 {
    pub type_name: String,
    pub is_nil: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CastTarget12 {
    Class(String),
    Protocol(String),
    OptionalClass(String),
    OptionalProtocol(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CastVia12 {
    Identity,
    Subclass,
    Conformance,
    Bridge,
    NilOptional,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CastFailure12 {
    NotSubclass { from: String, to: String },
    NoConformance { type_name: String, protocol: String },
    ConditionalUnmet { generic_arg: String, protocol: String },
    NilValue,
    UnknownType(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CastOutcome12 {
    Success { via: CastVia12 },
    /// `as?` failure: the cast yields nil.
    Nil(CastFailure12),
    /// `as!` failure: the cast traps.
    Trap(CastFailure12),
}

/// Dynamic casts over a type graph with superclass
/// chains, inherited and conditional conformances,
/// and bridging.
#[derive(Debug, Default)]
pub struct CastEngine12 {
    types: HashMap<String, TypeDesc12>,
}

impl CastEngine12 {
    pub fn new12() -> Self {
        Self::default()
    }

    pub fn register12(&mut self, desc: TypeDesc12) {
        self.types.insert(desc.name.clone(), desc);
    }

    fn chain12(&self, type_name: &str) -> Option<Vec<String>> {
        let mut chain = Vec::new();
        let mut current = type_name.to_string();
        loop {
            if chain.contains(&current) {
                return Some(chain);
            }
            let desc = self.types.get(&current)?;
            chain.push(current.clone());
            match &desc.superclass {
                Some(superclass) => current = superclass.clone(),
                None => return Some(chain),
            }
        }
    }

    pub fn is_subclass12(&self, from: &str, to: &str) -> bool {
        self.chain12(from)
            .is_some_and(|chain| chain.iter().any(|name| name == to))
    }

    fn conforms12(&self, type_name: &str, protocol: &str) -> Result<bool, CastFailure12> {
        let chain = self
            .chain12(type_name)
            .ok_or_else(|| CastFailure12::UnknownType(type_name.to_string()))?;
        let mut unmet: Option<CastFailure12> = None;
        for name in &chain {
            for conformance in &self.types[name].conformances {
                if conformance.protocol != protocol {
                    continue;
                }
                let mut conditions_met = true;
                for condition in &conformance.conditions {
                    match self.conforms12(&condition.generic_arg, &condition.protocol) {
                        Ok(true) => {}
                        Ok(false) | Err(_) => {
                            conditions_met = false;
                            if unmet.is_none() {
                                unmet = Some(CastFailure12::ConditionalUnmet {
                                    generic_arg: condition.generic_arg.clone(),
                                    protocol: condition.protocol.clone(),
                                });
                            }
                        }
                    }
                }
                if conditions_met {
                    return Ok(true);
                }
            }
        }
        match unmet {
            Some(failure) => Err(failure),
            None => Ok(false),
        }
    }

    fn bridged12(&self, from: &str, to: &str) -> bool {
        let forward = self
            .types
            .get(from)
            .and_then(|desc| desc.bridge_to.as_deref())
            == Some(to);
        let backward = self
            .types
            .get(to)
            .and_then(|desc| desc.bridge_to.as_deref())
            == Some(from);
        forward || backward
    }

    fn check12(&self, value: &Value12, target: &CastTarget12) -> Result<CastVia12, CastFailure12> {
        let optional = matches!(
            target,
            CastTarget12::OptionalClass(_) | CastTarget12::OptionalProtocol(_)
        );
        if value.is_nil {
            return if optional {
                Ok(CastVia12::NilOptional)
            } else {
                Err(CastFailure12::NilValue)
            };
        }
        if !self.types.contains_key(&value.type_name) {
            return Err(CastFailure12::UnknownType(value.type_name.clone()));
        }
        match target {
            CastTarget12::Class(to) | CastTarget12::OptionalClass(to) => {
                if value.type_name == *to {
                    Ok(CastVia12::Identity)
                } else if self.is_subclass12(&value.type_name, to) {
                    Ok(CastVia12::Subclass)
                } else if self.bridged12(&value.type_name, to) {
                    Ok(CastVia12::Bridge)
                } else {
                    Err(CastFailure12::NotSubclass {
                        from: value.type_name.clone(),
                        to: to.clone(),
                    })
                }
            }
            CastTarget12::Protocol(protocol) | CastTarget12::OptionalProtocol(protocol) => {
                match self.conforms12(&value.type_name, protocol) {
                    Ok(true) => Ok(CastVia12::Conformance),
                    Ok(false) => Err(CastFailure12::NoConformance {
                        type_name: value.type_name.clone(),
                        protocol: protocol.clone(),
                    }),
                    Err(failure) => Err(failure),
                }
            }
        }
    }

    /// Cast `value` to `target`. Unforced casts
    /// (`as?`) yield `Nil` on failure; forced casts
    /// (`as!`) trap with the failure reason.
    pub fn cast12(&self, value: &Value12, target: &CastTarget12, forced: bool) -> CastOutcome12 {
        match self.check12(value, target) {
            Ok(via) => CastOutcome12::Success { via },
            Err(failure) => {
                if forced {
                    CastOutcome12::Trap(failure)
                } else {
                    CastOutcome12::Nil(failure)
                }
            }
        }
    }
}

// ---------------------------------------------------------------
// Task cancellation propagation
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelError12 {
    UnknownTask(u32),
    DuplicateTask(u32),
    UnknownParent(u32),
    Cancelled,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CancelStats12 {
    pub cancellations: usize,
    pub handler_firings: usize,
    pub checkpoints_thrown: usize,
    pub shielded_cancellations: usize,
}

#[derive(Debug)]
struct Task12 {
    parent: Option<u32>,
    detached: bool,
    cancelled: bool,
    finished: bool,
    shield_depth: u32,
    /// Cancelled while shielded: handlers wait for
    /// the shield to exit.
    pending_cancel: bool,
    handlers: Vec<String>,
    fired: Vec<String>,
}

/// A structured task tree with cooperative
/// cancellation: propagation to structured
/// children, reverse-order handler firing, and
/// cancellation shields.
#[derive(Debug, Default)]
pub struct CancelTree12 {
    tasks: HashMap<u32, Task12>,
    stats: CancelStats12,
}

impl CancelTree12 {
    pub fn new12() -> Self {
        Self::default()
    }

    pub fn stats12(&self) -> CancelStats12 {
        self.stats
    }

    pub fn add_task12(
        &mut self,
        id: u32,
        parent: Option<u32>,
        detached: bool,
    ) -> Result<(), CancelError12> {
        if self.tasks.contains_key(&id) {
            return Err(CancelError12::DuplicateTask(id));
        }
        if let Some(parent_id) = parent {
            if !self.tasks.contains_key(&parent_id) {
                return Err(CancelError12::UnknownParent(parent_id));
            }
        }
        self.tasks.insert(
            id,
            Task12 {
                parent,
                detached,
                cancelled: false,
                finished: false,
                shield_depth: 0,
                pending_cancel: false,
                handlers: Vec::new(),
                fired: Vec::new(),
            },
        );
        Ok(())
    }

    fn task_mut12(&mut self, id: u32) -> Result<&mut Task12, CancelError12> {
        self.tasks.get_mut(&id).ok_or(CancelError12::UnknownTask(id))
    }

    fn fire_handlers12(&mut self, id: u32, deliveries: &mut Vec<(u32, String)>) {
        let task = self.tasks.get_mut(&id).unwrap();
        let handlers: Vec<String> = task.handlers.drain(..).collect();
        for name in handlers.into_iter().rev() {
            task.fired.push(name.clone());
            deliveries.push((id, name));
            self.stats.handler_firings += 1;
        }
    }

    /// Register a cancellation handler. On an
    /// already-cancelled, unshielded task the
    /// handler fires at once; the returned
    /// deliveries name it.
    pub fn register_handler12(
        &mut self,
        id: u32,
        name: &str,
    ) -> Result<Vec<(u32, String)>, CancelError12> {
        let fire_now = {
            let task = self.task_mut12(id)?;
            task.handlers.push(name.to_string());
            task.cancelled && task.shield_depth == 0 && !task.finished
        };
        let mut deliveries = Vec::new();
        if fire_now {
            self.fire_handlers12(id, &mut deliveries);
        }
        Ok(deliveries)
    }

    fn structured_descendants12(&self, root: u32) -> Vec<u32> {
        let mut order = vec![root];
        let mut index = 0;
        while index < order.len() {
            let current = order[index];
            index += 1;
            let mut children: Vec<u32> = self
                .tasks
                .iter()
                .filter(|(_, task)| task.parent == Some(current) && !task.detached)
                .map(|(id, _)| *id)
                .collect();
            children.sort_unstable();
            order.extend(children);
        }
        order
    }

    /// Cancel a task and its structured subtree.
    /// Handlers fire in reverse registration order,
    /// parents before children; shielded tasks defer
    /// their handlers to shield exit. Cancelling a
    /// finished task is a no-op. Returns handler
    /// deliveries in firing order.
    pub fn cancel12(&mut self, id: u32) -> Result<Vec<(u32, String)>, CancelError12> {
        if !self.tasks.contains_key(&id) {
            return Err(CancelError12::UnknownTask(id));
        }
        let mut deliveries = Vec::new();
        for task_id in self.structured_descendants12(id) {
            let (already, finished, shielded) = {
                let task = &self.tasks[&task_id];
                (task.cancelled, task.finished, task.shield_depth > 0)
            };
            if finished || already {
                continue;
            }
            self.stats.cancellations += 1;
            if shielded {
                let task = self.tasks.get_mut(&task_id).unwrap();
                task.cancelled = true;
                task.pending_cancel = true;
                self.stats.shielded_cancellations += 1;
            } else {
                self.tasks.get_mut(&task_id).unwrap().cancelled = true;
                self.fire_handlers12(task_id, &mut deliveries);
            }
        }
        Ok(deliveries)
    }

    pub fn enter_shield12(&mut self, id: u32) -> Result<(), CancelError12> {
        self.task_mut12(id)?.shield_depth += 1;
        Ok(())
    }

    /// Exit a shield; a cancellation deferred by the
    /// shield fires its handlers now.
    pub fn exit_shield12(&mut self, id: u32) -> Result<Vec<(u32, String)>, CancelError12> {
        let fire = {
            let task = self.task_mut12(id)?;
            task.shield_depth = task.shield_depth.saturating_sub(1);
            task.shield_depth == 0 && task.pending_cancel
        };
        let mut deliveries = Vec::new();
        if fire {
            self.tasks.get_mut(&id).unwrap().pending_cancel = false;
            self.fire_handlers12(id, &mut deliveries);
        }
        Ok(deliveries)
    }

    /// A cancellation checkpoint: throws when the
    /// task is cancelled outside a shield.
    pub fn checkpoint12(&mut self, id: u32) -> Result<(), CancelError12> {
        let task = self
            .tasks
            .get(&id)
            .ok_or(CancelError12::UnknownTask(id))?;
        if task.cancelled && task.shield_depth == 0 && !task.finished {
            self.stats.checkpoints_thrown += 1;
            return Err(CancelError12::Cancelled);
        }
        Ok(())
    }

    /// Shield-aware cancellation state: inside a
    /// shield the task does not observe its
    /// cancellation.
    pub fn is_cancelled12(&self, id: u32) -> bool {
        self.tasks
            .get(&id)
            .is_some_and(|task| task.cancelled && task.shield_depth == 0)
    }

    pub fn cancellation_requested12(&self, id: u32) -> bool {
        self.tasks.get(&id).is_some_and(|task| task.cancelled)
    }

    pub fn fired_handlers12(&self, id: u32) -> &[String] {
        self.tasks
            .get(&id)
            .map(|task| task.fired.as_slice())
            .unwrap_or(&[])
    }

    pub fn finish12(&mut self, id: u32) -> Result<(), CancelError12> {
        self.task_mut12(id)?.finished = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thunk_cache12() -> ThunkCache12 {
        let mut cache = ThunkCache12::new12();
        cache.register_protocol12(Protocol12 {
            name: "Drawable".to_string(),
            requirements: vec![
                Requirement12 {
                    name: "draw".to_string(),
                    has_default: false,
                },
                Requirement12 {
                    name: "describe".to_string(),
                    has_default: true,
                },
                Requirement12 {
                    name: "resize".to_string(),
                    has_default: false,
                },
            ],
        });
        cache
            .register_conformance12(Conformance12 {
                id: 1,
                type_name: "Circle".to_string(),
                protocol: "Drawable".to_string(),
                witnesses: HashMap::from([("draw".to_string(), 500)]),
            })
            .unwrap();
        cache
    }

    #[test]
    fn witness_dispatch_caches() {
        let mut cache = thunk_cache12();
        let thunk = cache.dispatch12(1, "draw").unwrap();
        assert_eq!(thunk.id, 500);
        assert_eq!(thunk.source, ThunkSource12::Witness);
        assert_eq!(cache.dispatch12(1, "draw").unwrap(), thunk);
        assert_eq!(cache.stats12().cache_hits, 1);
        assert_eq!(cache.stats12().cache_misses, 1);
    }

    #[test]
    fn default_implementation_fallback() {
        let mut cache = thunk_cache12();
        let thunk = cache.dispatch12(1, "describe").unwrap();
        assert_eq!(thunk.source, ThunkSource12::Default);
        assert_eq!(
            thunk.id,
            default_thunk_id12("Drawable", "describe")
        );
        assert_eq!(cache.stats12().default_dispatches, 1);
    }

    #[test]
    fn missing_witness_and_unknowns_refused() {
        let mut cache = thunk_cache12();
        assert_eq!(
            cache.dispatch12(1, "resize"),
            Err(ThunkError12::MissingWitness {
                conformance: 1,
                requirement: "resize".to_string(),
            })
        );
        assert!(matches!(
            cache.dispatch12(1, "nope"),
            Err(ThunkError12::UnknownRequirement { .. })
        ));
        assert!(matches!(
            cache.dispatch12(99, "draw"),
            Err(ThunkError12::UnknownConformance(99))
        ));
        assert!(cache
            .register_conformance12(Conformance12 {
                id: 2,
                type_name: "Square".to_string(),
                protocol: "Nope".to_string(),
                witnesses: HashMap::new(),
            })
            .is_err());
    }

    #[test]
    fn replace_witness_invalidates_cached_thunk() {
        let mut cache = thunk_cache12();
        assert_eq!(cache.dispatch12(1, "draw").unwrap().id, 500);
        cache.replace_witness12(1, "draw", 501).unwrap();
        assert_eq!(cache.stats12().invalidations, 1);
        assert_eq!(cache.dispatch12(1, "draw").unwrap().id, 501);
        assert_eq!(cache.stats12().cache_misses, 2);
    }

    #[test]
    fn reregister_conformance_invalidates_its_entries() {
        let mut cache = thunk_cache12();
        cache.dispatch12(1, "draw").unwrap();
        cache.dispatch12(1, "describe").unwrap();
        let removed = cache
            .register_conformance12(Conformance12 {
                id: 1,
                type_name: "Circle".to_string(),
                protocol: "Drawable".to_string(),
                witnesses: HashMap::from([
                    ("draw".to_string(), 600),
                    ("describe".to_string(), 601),
                ]),
            })
            .unwrap();
        assert_eq!(removed, 2);
        assert_eq!(cache.dispatch12(1, "describe").unwrap().source, ThunkSource12::Witness);
        assert_eq!(cache.invalidate_protocol12("Drawable"), 1);
    }

    fn field(name: &str, size: usize, alignment: usize) -> Field12 {
        Field12 {
            name: name.to_string(),
            size,
            alignment,
            is_pod: true,
            bitwise_takable: true,
        }
    }

    #[test]
    fn resilient_layout_offsets_and_padding() {
        let fields = vec![
            field("flag", 1, 1),
            field("ptr", 8, 8),
            field("count", 4, 4),
        ];
        let layout = layout_resilient12(&fields).unwrap();
        assert_eq!(
            layout.offsets,
            vec![
                ("flag".to_string(), 0),
                ("ptr".to_string(), 8),
                ("count".to_string(), 16),
            ]
        );
        assert_eq!(layout.size, 20);
        assert_eq!(layout.stride, 24);
        assert_eq!(layout.alignment, 8);
        assert_eq!(layout.padding, 11);
        assert!(layout.is_pod && layout.is_bitwise_takable);
    }

    #[test]
    fn empty_struct_and_flag_propagation() {
        let layout = layout_resilient12(&[]).unwrap();
        assert_eq!((layout.size, layout.stride, layout.alignment), (0, 1, 1));
        let mut fields = vec![field("a", 8, 8)];
        fields[0].is_pod = false;
        let layout = layout_resilient12(&fields).unwrap();
        assert!(!layout.is_pod);
        assert!(layout.is_bitwise_takable);
        assert!(layout_resilient12(&[field("a", 8, 3)]).is_err());
        assert!(layout_resilient12(&[field("a", 8, 8), field("a", 8, 8)]).is_err());
    }

    #[test]
    fn appended_field_preserves_offsets() {
        let old = vec![field("a", 8, 8), field("b", 4, 4)];
        let new = vec![field("a", 8, 8), field("b", 4, 4), field("c", 8, 8)];
        let evolution = evolve_layout12(&old, &new, false).unwrap();
        assert!(evolution.offsets_preserved);
        assert_eq!(evolution.appended, vec!["c".to_string()]);
        assert_eq!(evolution.size_delta, 12);
    }

    #[test]
    fn inserted_field_shifts_and_frozen_refuses() {
        let old = vec![field("a", 8, 8), field("b", 8, 8)];
        let new = vec![field("a", 8, 8), field("x", 8, 8), field("b", 8, 8)];
        let evolution = evolve_layout12(&old, &new, false).unwrap();
        assert_eq!(evolution.shifted, vec!["b".to_string()]);
        assert!(!evolution.offsets_preserved);
        assert_eq!(
            evolve_layout12(&old, &new, true),
            Err(LayoutError12::FrozenChange)
        );
        assert!(evolve_layout12(&old, &old, true).is_ok());
    }

    fn cast_engine12() -> CastEngine12 {
        let mut engine = CastEngine12::new12();
        let desc = |name: &str, superclass: Option<&str>| TypeDesc12 {
            name: name.to_string(),
            superclass: superclass.map(|s| s.to_string()),
            conformances: Vec::new(),
            bridge_to: None,
        };
        engine.register12(desc("Animal", None));
        engine.register12(desc("Dog", Some("Animal")));
        engine.register12(desc("Cat", Some("Animal")));
        let mut dog = desc("Dog", Some("Animal"));
        dog.conformances.push(ConformanceRef12 {
            protocol: "Pet".to_string(),
            conditions: Vec::new(),
        });
        engine.register12(dog);
        let mut array = desc("Array", None);
        array.conformances.push(ConformanceRef12 {
            protocol: "Equatable".to_string(),
            conditions: vec![Condition12 {
                generic_arg: "Dog".to_string(),
                protocol: "Equatable".to_string(),
            }],
        });
        engine.register12(array);
        let mut dog_eq = desc("Dog", Some("Animal"));
        dog_eq.conformances.push(ConformanceRef12 {
            protocol: "Pet".to_string(),
            conditions: Vec::new(),
        });
        dog_eq.conformances.push(ConformanceRef12 {
            protocol: "Equatable".to_string(),
            conditions: Vec::new(),
        });
        engine.register12(dog_eq);
        let mut string = desc("String", None);
        string.bridge_to = Some("NSString".to_string());
        engine.register12(string);
        engine.register12(desc("NSString", None));
        engine
    }

    fn value(type_name: &str) -> Value12 {
        Value12 {
            type_name: type_name.to_string(),
            is_nil: false,
        }
    }

    #[test]
    fn subclass_cast_succeeds_sibling_fails() {
        let engine = cast_engine12();
        assert_eq!(
            engine.cast12(&value("Dog"), &CastTarget12::Class("Animal".to_string()), false),
            CastOutcome12::Success {
                via: CastVia12::Subclass
            }
        );
        assert_eq!(
            engine.cast12(&value("Dog"), &CastTarget12::Class("Dog".to_string()), false),
            CastOutcome12::Success {
                via: CastVia12::Identity
            }
        );
        assert_eq!(
            engine.cast12(&value("Cat"), &CastTarget12::Class("Dog".to_string()), false),
            CastOutcome12::Nil(CastFailure12::NotSubclass {
                from: "Cat".to_string(),
                to: "Dog".to_string(),
            })
        );
        assert!(matches!(
            engine.cast12(&value("Cat"), &CastTarget12::Class("Dog".to_string()), true),
            CastOutcome12::Trap(_)
        ));
    }

    #[test]
    fn protocol_and_conditional_conformance_casts() {
        let engine = cast_engine12();
        assert_eq!(
            engine.cast12(&value("Dog"), &CastTarget12::Protocol("Pet".to_string()), false),
            CastOutcome12::Success {
                via: CastVia12::Conformance
            }
        );
        assert!(matches!(
            engine.cast12(&value("Cat"), &CastTarget12::Protocol("Pet".to_string()), false),
            CastOutcome12::Nil(CastFailure12::NoConformance { .. })
        ));
        // Array: Equatable where Dog: Equatable holds.
        assert_eq!(
            engine.cast12(
                &value("Array"),
                &CastTarget12::Protocol("Equatable".to_string()),
                false
            ),
            CastOutcome12::Success {
                via: CastVia12::Conformance
            }
        );
    }

    #[test]
    fn conditional_unmet_reports_requirement() {
        let mut engine = CastEngine12::new12();
        let mut array = TypeDesc12 {
            name: "Array".to_string(),
            superclass: None,
            conformances: vec![ConformanceRef12 {
                protocol: "Equatable".to_string(),
                conditions: vec![Condition12 {
                    generic_arg: "Cat".to_string(),
                    protocol: "Equatable".to_string(),
                }],
            }],
            bridge_to: None,
        };
        engine.register12(array.clone());
        array.name = "Cat".to_string();
        array.conformances.clear();
        engine.register12(array);
        assert_eq!(
            engine.cast12(
                &value("Array"),
                &CastTarget12::Protocol("Equatable".to_string()),
                false
            ),
            CastOutcome12::Nil(CastFailure12::ConditionalUnmet {
                generic_arg: "Cat".to_string(),
                protocol: "Equatable".to_string(),
            })
        );
    }

    #[test]
    fn nil_and_bridge_casts() {
        let engine = cast_engine12();
        let nil = Value12 {
            type_name: "Dog".to_string(),
            is_nil: true,
        };
        assert_eq!(
            engine.cast12(&nil, &CastTarget12::OptionalClass("Animal".to_string()), false),
            CastOutcome12::Success {
                via: CastVia12::NilOptional
            }
        );
        assert_eq!(
            engine.cast12(&nil, &CastTarget12::Class("Animal".to_string()), false),
            CastOutcome12::Nil(CastFailure12::NilValue)
        );
        assert_eq!(
            engine.cast12(
                &value("String"),
                &CastTarget12::Class("NSString".to_string()),
                false
            ),
            CastOutcome12::Success {
                via: CastVia12::Bridge
            }
        );
        assert!(matches!(
            engine.cast12(&value("Nope"), &CastTarget12::Class("Animal".to_string()), false),
            CastOutcome12::Nil(CastFailure12::UnknownType(_))
        ));
    }

    fn cancel_tree12() -> CancelTree12 {
        let mut tree = CancelTree12::new12();
        tree.add_task12(1, None, false).unwrap();
        tree.add_task12(2, Some(1), false).unwrap();
        tree.add_task12(3, Some(2), false).unwrap();
        tree.add_task12(4, Some(1), true).unwrap();
        tree
    }

    #[test]
    fn cancellation_propagates_to_structured_children() {
        let mut tree = cancel_tree12();
        tree.register_handler12(2, "child").unwrap();
        tree.register_handler12(4, "detached").unwrap();
        let deliveries = tree.cancel12(1).unwrap();
        assert_eq!(deliveries, vec![(2, "child".to_string())]);
        assert!(tree.is_cancelled12(3));
        assert!(!tree.is_cancelled12(4));
        assert_eq!(tree.stats12().cancellations, 3);
    }

    #[test]
    fn handlers_fire_reverse_order_and_immediately_when_cancelled() {
        let mut tree = cancel_tree12();
        tree.register_handler12(1, "first").unwrap();
        tree.register_handler12(1, "second").unwrap();
        let deliveries = tree.cancel12(1).unwrap();
        assert_eq!(
            deliveries,
            vec![
                (1, "second".to_string()),
                (1, "first".to_string()),
            ]
        );
        let deliveries = tree.register_handler12(1, "late").unwrap();
        assert_eq!(deliveries, vec![(1, "late".to_string())]);
        assert_eq!(
            tree.fired_handlers12(1),
            &["second".to_string(), "first".to_string(), "late".to_string()]
        );
    }

    #[test]
    fn shield_defers_handlers_and_checkpoint() {
        let mut tree = cancel_tree12();
        tree.register_handler12(1, "handler").unwrap();
        tree.enter_shield12(1).unwrap();
        let deliveries = tree.cancel12(1).unwrap();
        assert!(deliveries.is_empty());
        assert!(!tree.is_cancelled12(1));
        assert!(tree.cancellation_requested12(1));
        assert!(tree.checkpoint12(1).is_ok());
        let deliveries = tree.exit_shield12(1).unwrap();
        assert_eq!(deliveries, vec![(1, "handler".to_string())]);
        assert!(tree.is_cancelled12(1));
        assert_eq!(tree.checkpoint12(1), Err(CancelError12::Cancelled));
        assert_eq!(tree.stats12().shielded_cancellations, 1);
    }

    #[test]
    fn checkpoint_throws_and_finished_cancel_is_noop() {
        let mut tree = cancel_tree12();
        assert!(tree.checkpoint12(2).is_ok());
        tree.cancel12(2).unwrap();
        assert_eq!(tree.checkpoint12(2), Err(CancelError12::Cancelled));
        assert_eq!(tree.stats12().checkpoints_thrown, 1);
        tree.finish12(3).unwrap();
        let before = tree.stats12().cancellations;
        tree.cancel12(3).unwrap();
        assert_eq!(tree.stats12().cancellations, before);
        assert!(tree.cancel12(99).is_err());
        assert!(tree.add_task12(9, Some(99), false).is_err());
    }
}
