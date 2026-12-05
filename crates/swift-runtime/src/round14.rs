//! Round 14: value witness table operations over a box ledger,
//! protocol witness table dispatch with conditional conformances,
//! generic specialization caching with partial specializations,
//! runtime type metadata uniquing.

use std::collections::{HashMap, HashSet, VecDeque};

// ---------- Value witness operations ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind14 {
    /// Bitwise-copyable payload; copies are free.
    Trivial,
    /// Reference-counted box payload.
    Boxed,
    /// Optional over a boxed payload: empty is an extra
    /// inhabitant and never touches the box ledger.
    OptionalBoxed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeDesc14 {
    pub name: String,
    pub kind: ValueKind14,
}

impl TypeDesc14 {
    pub fn new14(name: &str, kind: ValueKind14) -> Self {
        Self {
            name: name.to_string(),
            kind,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value14 {
    Inline(u64),
    Boxed(u64),
    Empty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotState14 {
    Uninitialized,
    Initialized(Value14),
    Destroyed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot14 {
    pub ty: TypeDesc14,
    pub state: SlotState14,
}

impl Slot14 {
    pub fn uninitialized14(ty: TypeDesc14) -> Self {
        Self {
            ty,
            state: SlotState14::Uninitialized,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VwtError14 {
    CopyFromUninitialized,
    TakeFromUninitialized,
    DestroyUninitialized,
    DoubleDestroy,
    AssignToUninitialized,
    TypeMismatch { dst: String, src: String },
    UnknownBox(u64),
}

#[derive(Debug, Clone)]
struct Box14 {
    refcount: u32,
    payload: u64,
    alive: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VwtStats14 {
    pub copies: u64,
    pub takes: u64,
    pub assigns: u64,
    pub destroys: u64,
    pub box_retains: u64,
    pub box_releases: u64,
    pub boxes_freed: u64,
}

/// Value witness operations over a box ledger. Copy retains the
/// box, take moves it and leaves the source uninitialized, assign
/// destroys the destination's old value before installing the new
/// one, and destroy releases exactly once: double destroys and
/// copies from uninitialized slots are typed errors, never
/// silent ledger corruption. Optional empties spend the extra
/// inhabitant and skip the ledger entirely.
#[derive(Debug, Default)]
pub struct VwtEngine14 {
    boxes: HashMap<u64, Box14>,
    next_box: u64,
    pub stats: VwtStats14,
}

impl VwtEngine14 {
    pub fn new14() -> Self {
        Self::default()
    }

    pub fn new_box14(&mut self, payload: u64) -> u64 {
        self.next_box += 1;
        let id = self.next_box;
        self.boxes.insert(
            id,
            Box14 {
                refcount: 1,
                payload,
                alive: true,
            },
        );
        id
    }

    pub fn box_refcount14(&self, id: u64) -> Option<u32> {
        self.boxes.get(&id).map(|b| b.refcount)
    }

    pub fn box_alive14(&self, id: u64) -> bool {
        self.boxes.get(&id).map(|b| b.alive).unwrap_or(false)
    }

    pub fn box_payload14(&self, id: u64) -> Option<u64> {
        self.boxes.get(&id).filter(|b| b.alive).map(|b| b.payload)
    }

    fn retain_box14(&mut self, id: u64) -> Result<(), VwtError14> {
        let b = self.boxes.get_mut(&id).ok_or(VwtError14::UnknownBox(id))?;
        b.refcount += 1;
        self.stats.box_retains += 1;
        Ok(())
    }

    fn release_box14(&mut self, id: u64) -> Result<(), VwtError14> {
        let b = self.boxes.get_mut(&id).ok_or(VwtError14::UnknownBox(id))?;
        b.refcount = b.refcount.saturating_sub(1);
        self.stats.box_releases += 1;
        if b.refcount == 0 {
            b.alive = false;
            self.stats.boxes_freed += 1;
        }
        Ok(())
    }

    fn check_types14(dst: &Slot14, src: &Slot14) -> Result<(), VwtError14> {
        if dst.ty != src.ty {
            return Err(VwtError14::TypeMismatch {
                dst: dst.ty.name.clone(),
                src: src.ty.name.clone(),
            });
        }
        Ok(())
    }

    fn copied_value14(&mut self, value: Value14) -> Result<Value14, VwtError14> {
        match value {
            Value14::Boxed(id) => {
                self.retain_box14(id)?;
                Ok(Value14::Boxed(id))
            }
            other => Ok(other),
        }
    }

    fn destroy_value14(&mut self, value: Value14) -> Result<(), VwtError14> {
        match value {
            Value14::Boxed(id) => self.release_box14(id),
            _ => Ok(()),
        }
    }

    /// initializeWithCopy: dst must be uninitialized.
    pub fn initialize_with_copy14(
        &mut self,
        dst: &mut Slot14,
        src: &Slot14,
    ) -> Result<(), VwtError14> {
        Self::check_types14(dst, src)?;
        let value = match src.state {
            SlotState14::Initialized(v) => v,
            _ => return Err(VwtError14::CopyFromUninitialized),
        };
        if dst.state != SlotState14::Uninitialized {
            return Err(VwtError14::AssignToUninitialized);
        }
        dst.state = SlotState14::Initialized(self.copied_value14(value)?);
        self.stats.copies += 1;
        Ok(())
    }

    /// initializeWithTake: dst must be uninitialized; src is left
    /// uninitialized and the box is not retained.
    pub fn initialize_with_take14(
        &mut self,
        dst: &mut Slot14,
        src: &mut Slot14,
    ) -> Result<(), VwtError14> {
        Self::check_types14(dst, src)?;
        let value = match src.state {
            SlotState14::Initialized(v) => v,
            _ => return Err(VwtError14::TakeFromUninitialized),
        };
        if dst.state != SlotState14::Uninitialized {
            return Err(VwtError14::AssignToUninitialized);
        }
        dst.state = SlotState14::Initialized(value);
        src.state = SlotState14::Uninitialized;
        self.stats.takes += 1;
        Ok(())
    }

    /// assignWithCopy: dst must be initialized; its old value is
    /// destroyed after the copy is taken, so self-assignment is
    /// safe.
    pub fn assign_with_copy14(
        &mut self,
        dst: &mut Slot14,
        src: &Slot14,
    ) -> Result<(), VwtError14> {
        Self::check_types14(dst, src)?;
        let value = match src.state {
            SlotState14::Initialized(v) => v,
            _ => return Err(VwtError14::CopyFromUninitialized),
        };
        let old = match dst.state {
            SlotState14::Initialized(v) => v,
            _ => return Err(VwtError14::AssignToUninitialized),
        };
        let new_value = self.copied_value14(value)?;
        dst.state = SlotState14::Initialized(new_value);
        self.destroy_value14(old)?;
        self.stats.assigns += 1;
        self.stats.copies += 1;
        Ok(())
    }

    /// assignWithTake: dst must be initialized; src is left
    /// uninitialized.
    pub fn assign_with_take14(
        &mut self,
        dst: &mut Slot14,
        src: &mut Slot14,
    ) -> Result<(), VwtError14> {
        Self::check_types14(dst, src)?;
        let value = match src.state {
            SlotState14::Initialized(v) => v,
            _ => return Err(VwtError14::TakeFromUninitialized),
        };
        let old = match dst.state {
            SlotState14::Initialized(v) => v,
            _ => return Err(VwtError14::AssignToUninitialized),
        };
        dst.state = SlotState14::Initialized(value);
        src.state = SlotState14::Uninitialized;
        self.destroy_value14(old)?;
        self.stats.assigns += 1;
        self.stats.takes += 1;
        Ok(())
    }

    pub fn destroy14(&mut self, slot: &mut Slot14) -> Result<(), VwtError14> {
        match slot.state {
            SlotState14::Initialized(v) => {
                slot.state = SlotState14::Destroyed;
                self.stats.destroys += 1;
                self.destroy_value14(v)
            }
            SlotState14::Uninitialized => Err(VwtError14::DestroyUninitialized),
            SlotState14::Destroyed => Err(VwtError14::DoubleDestroy),
        }
    }

    /// projectBuffer: the payload address a witness call receives.
    /// Boxed values project to their box, inline values to
    /// themselves, empties to the extra-inhabitant tag.
    pub fn project_buffer14(&self, slot: &Slot14) -> Option<Value14> {
        match slot.state {
            SlotState14::Initialized(v) => Some(v),
            _ => None,
        }
    }

    /// initializeBufferWithCopyOfBuffer over a run of slots.
    pub fn initialize_buffer_with_copy14(
        &mut self,
        dst: &mut [Slot14],
        src: &[Slot14],
    ) -> Result<(), VwtError14> {
        if dst.len() != src.len() {
            return Err(VwtError14::TypeMismatch {
                dst: format!("{} slots", dst.len()),
                src: format!("{} slots", src.len()),
            });
        }
        for (d, s) in dst.iter_mut().zip(src.iter()) {
            self.initialize_with_copy14(d, s)?;
        }
        Ok(())
    }
}

// ---------- Protocol witness tables ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReqKind14 {
    Method,
    AssociatedType,
    BaseProtocol,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement14 {
    pub name: String,
    pub kind: ReqKind14,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WitnessSource14 {
    Conformance,
    Default,
    Inherited,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitnessEntry14 {
    pub requirement: String,
    pub witness: u64,
    pub source: WitnessSource14,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitnessTable14 {
    pub ty: String,
    pub protocol: String,
    pub entries: Vec<WitnessEntry14>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PwtError14 {
    UnknownProtocol(String),
    NoConformance { ty: String, protocol: String },
    MissingWitness { ty: String, requirement: String },
    UnmetConditional { ty: String, protocol: String, arg: String },
    ConformanceCycle { ty: String, protocol: String },
}

#[derive(Debug, Clone)]
struct Conformance14 {
    witnesses: HashMap<String, u64>,
    /// (generic arg type, required protocol) pairs that must hold
    /// for this conformance to apply.
    conditional_on: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PwtStats14 {
    pub tables_built: u64,
    pub dispatches: u64,
    pub default_fallbacks: u64,
    pub inherited_entries: u64,
    pub conditional_checks: u64,
}

/// Protocol witness table construction and dispatch. Table layout
/// puts base-protocol entries first (in parent declaration
/// order), then associated types, then methods. Each entry
/// resolves through the conformance's own witnesses, then a
/// protocol-extension default; base entries are inherited from
/// the base conformance's table. Conditional conformances apply
/// only when every generic argument satisfies its requirement,
/// checked recursively with cycle protection.
#[derive(Debug, Default)]
pub struct PwtRegistry14 {
    requirements: HashMap<String, Vec<Requirement14>>,
    parents: HashMap<String, Vec<String>>,
    conformances: HashMap<(String, String), Conformance14>,
    defaults: HashMap<(String, String), u64>,
    pub stats: PwtStats14,
}

impl PwtRegistry14 {
    pub fn new14() -> Self {
        Self::default()
    }

    pub fn register_protocol14(
        &mut self,
        name: &str,
        parents: &[&str],
        requirements: Vec<Requirement14>,
    ) {
        self.parents
            .insert(name.to_string(), parents.iter().map(|s| s.to_string()).collect());
        self.requirements.insert(name.to_string(), requirements);
    }

    pub fn register_conformance14(
        &mut self,
        ty: &str,
        protocol: &str,
        witnesses: &[(&str, u64)],
        conditional_on: &[(&str, &str)],
    ) {
        self.conformances.insert(
            (ty.to_string(), protocol.to_string()),
            Conformance14 {
                witnesses: witnesses
                    .iter()
                    .map(|(n, w)| (n.to_string(), *w))
                    .collect(),
                conditional_on: conditional_on
                    .iter()
                    .map(|(a, p)| (a.to_string(), p.to_string()))
                    .collect(),
            },
        );
    }

    pub fn register_default14(&mut self, protocol: &str, requirement: &str, witness: u64) {
        self.defaults
            .insert((protocol.to_string(), requirement.to_string()), witness);
    }

    fn conformance_applies14(
        &mut self,
        ty: &str,
        protocol: &str,
        visiting: &mut HashSet<(String, String)>,
    ) -> Result<&Conformance14, PwtError14> {
        let key = (ty.to_string(), protocol.to_string());
        if !visiting.insert(key.clone()) {
            return Err(PwtError14::ConformanceCycle {
                ty: ty.to_string(),
                protocol: protocol.to_string(),
            });
        }
        let conf = self.conformances.get(&key).ok_or_else(|| PwtError14::NoConformance {
            ty: ty.to_string(),
            protocol: protocol.to_string(),
        })?;
        let conditions = conf.conditional_on.clone();
        for (arg, required) in &conditions {
            self.stats.conditional_checks += 1;
            self.conformance_applies14(arg, required, visiting).map_err(|_| {
                PwtError14::UnmetConditional {
                    ty: ty.to_string(),
                    protocol: protocol.to_string(),
                    arg: arg.clone(),
                }
            })?;
        }
        visiting.remove(&key);
        Ok(self.conformances.get(&key).unwrap())
    }

    pub fn build_pwt14(
        &mut self,
        ty: &str,
        protocol: &str,
    ) -> Result<WitnessTable14, PwtError14> {
        if !self.requirements.contains_key(protocol) {
            return Err(PwtError14::UnknownProtocol(protocol.to_string()));
        }
        let mut visiting = HashSet::new();
        let conf = self.conformance_applies14(ty, protocol, &mut visiting)?.clone();
        let mut entries = Vec::new();
        // Base protocols first: inherit their entries wholesale.
        for parent in self.parents.get(protocol).cloned().unwrap_or_default() {
            let base = self.build_pwt14(ty, &parent)?;
            for entry in base.entries {
                self.stats.inherited_entries += 1;
                entries.push(WitnessEntry14 {
                    source: WitnessSource14::Inherited,
                    ..entry
                });
            }
        }
        let requirements = self.requirements.get(protocol).cloned().unwrap_or_default();
        for kind in [ReqKind14::AssociatedType, ReqKind14::Method] {
            for req in requirements.iter().filter(|r| r.kind == kind) {
                if let Some(w) = conf.witnesses.get(&req.name) {
                    entries.push(WitnessEntry14 {
                        requirement: req.name.clone(),
                        witness: *w,
                        source: WitnessSource14::Conformance,
                    });
                } else if let Some(w) = self
                    .defaults
                    .get(&(protocol.to_string(), req.name.clone()))
                {
                    self.stats.default_fallbacks += 1;
                    entries.push(WitnessEntry14 {
                        requirement: req.name.clone(),
                        witness: *w,
                        source: WitnessSource14::Default,
                    });
                } else {
                    return Err(PwtError14::MissingWitness {
                        ty: ty.to_string(),
                        requirement: req.name.clone(),
                    });
                }
            }
        }
        self.stats.tables_built += 1;
        Ok(WitnessTable14 {
            ty: ty.to_string(),
            protocol: protocol.to_string(),
            entries,
        })
    }

    pub fn dispatch14(&mut self, table: &WitnessTable14, requirement: &str) -> Option<u64> {
        let found = table
            .entries
            .iter()
            .find(|e| e.requirement == requirement)
            .map(|e| e.witness);
        if found.is_some() {
            self.stats.dispatches += 1;
        }
        found
    }
}

// ---------- Specialization cache ----------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SpecKey14 {
    function: String,
    type_args: Vec<String>,
    witness_ids: Vec<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpecStats14 {
    pub hits: u64,
    pub misses: u64,
    pub partial_hits: u64,
    pub evictions: u64,
    pub invalidations: u64,
}

/// Generic specialization cache. Full specializations are keyed
/// by function, type arguments, and witness identities, with LRU
/// eviction. Partial specializations fix a subset of arguments;
/// completing one with the remaining arguments yields a full
/// specialization that shares the partial's identity stem, and
/// repeating the same completion hits. Replacing a witness
/// invalidates exactly the entries that used it.
#[derive(Debug)]
pub struct SpecCache14 {
    capacity: usize,
    entries: HashMap<SpecKey14, u64>,
    lru: VecDeque<SpecKey14>,
    partials: HashMap<(String, Vec<(usize, String)>), u64>,
    next_id: u64,
    pub stats: SpecStats14,
}

impl SpecCache14 {
    pub fn new14(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: HashMap::new(),
            lru: VecDeque::new(),
            partials: HashMap::new(),
            next_id: 0,
            stats: SpecStats14::default(),
        }
    }

    fn touch14(&mut self, key: &SpecKey14) {
        if let Some(pos) = self.lru.iter().position(|k| k == key) {
            self.lru.remove(pos);
        }
        self.lru.push_back(key.clone());
    }

    fn insert14(&mut self, key: SpecKey14) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.entries.insert(key.clone(), id);
        self.touch14(&key);
        while self.entries.len() > self.capacity {
            if let Some(victim) = self.lru.pop_front() {
                self.entries.remove(&victim);
                self.stats.evictions += 1;
            } else {
                break;
            }
        }
        id
    }

    /// Specialize `function` for concrete type and witness
    /// arguments. Returns (specialization id, was_hit).
    pub fn specialize14(
        &mut self,
        function: &str,
        type_args: &[&str],
        witness_ids: &[u64],
    ) -> (u64, bool) {
        let key = SpecKey14 {
            function: function.to_string(),
            type_args: type_args.iter().map(|s| s.to_string()).collect(),
            witness_ids: witness_ids.to_vec(),
        };
        if let Some(id) = self.entries.get(&key).copied() {
            self.stats.hits += 1;
            self.touch14(&key);
            return (id, true);
        }
        self.stats.misses += 1;
        (self.insert14(key), false)
    }

    /// Register a partial specialization fixing some argument
    /// positions. Returns its partial id.
    pub fn specialize_partial14(
        &mut self,
        function: &str,
        fixed: &[(usize, &str)],
    ) -> u64 {
        let key = (
            function.to_string(),
            fixed
                .iter()
                .map(|(i, s)| (*i, s.to_string()))
                .collect::<Vec<_>>(),
        );
        if let Some(id) = self.partials.get(&key).copied() {
            self.stats.partial_hits += 1;
            return id;
        }
        self.next_id += 1;
        let id = self.next_id;
        self.partials.insert(key, id);
        id
    }

    /// Complete a partial specialization with the remaining
    /// arguments. The full key is the fixed arguments merged with
    /// the remaining ones in position order, so completing the
    /// same partial twice with the same arguments hits.
    pub fn complete14(
        &mut self,
        partial_id: u64,
        arity: usize,
        remaining: &[&str],
        witness_ids: &[u64],
    ) -> Option<(u64, bool)> {
        let (function, fixed) = self
            .partials
            .iter()
            .find(|(_, id)| **id == partial_id)
            .map(|(k, _)| k.clone())?;
        let mut args: Vec<Option<String>> = vec![None; arity];
        for (pos, value) in &fixed {
            if *pos < arity {
                args[*pos] = Some(value.clone());
            }
        }
        let mut rest = remaining.iter();
        for slot in args.iter_mut() {
            if slot.is_none() {
                *slot = rest.next().map(|s| s.to_string());
            }
        }
        if args.iter().any(|a| a.is_none()) {
            return None;
        }
        let full: Vec<String> = args.into_iter().map(|a| a.unwrap()).collect();
        let key = SpecKey14 {
            function,
            type_args: full,
            witness_ids: witness_ids.to_vec(),
        };
        if let Some(id) = self.entries.get(&key).copied() {
            self.stats.hits += 1;
            self.touch14(&key);
            return Some((id, true));
        }
        self.stats.misses += 1;
        Some((self.insert14(key), false))
    }

    /// Drop every specialization that used `witness_id`.
    pub fn invalidate_witness14(&mut self, witness_id: u64) -> usize {
        let victims: Vec<SpecKey14> = self
            .entries
            .keys()
            .filter(|k| k.witness_ids.contains(&witness_id))
            .cloned()
            .collect();
        let count = victims.len();
        for victim in victims {
            self.entries.remove(&victim);
            if let Some(pos) = self.lru.iter().position(|k| k == &victim) {
                self.lru.remove(pos);
            }
        }
        self.stats.invalidations += count as u64;
        count
    }

    pub fn len14(&self) -> usize {
        self.entries.len()
    }
}

// ---------- Metadata uniquing ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaState14 {
    Incomplete,
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestKind14 {
    /// Layout only; witnesses may stay unrealized.
    Shape,
    /// Full metadata with witness tables.
    Complete,
    /// Existential container metadata.
    Existential,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field14 {
    pub name: String,
    /// Nominal type name of the field, or a primitive size name
    /// ("Int", "Double", "Bool", "Pointer").
    pub ty: String,
    /// Reference fields (class refs, boxes) break value recursion.
    pub indirect: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metadata14 {
    pub id: u64,
    pub nominal: String,
    pub args: Vec<u64>,
    pub size: usize,
    pub alignment: usize,
    pub field_offsets: Vec<usize>,
    pub state: MetaState14,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetaError14 {
    UnknownNominal(String),
    ArgCount { nominal: String, want: usize, got: usize },
    RecursiveValueType { cycle: Vec<String> },
    ConflictingNominal { nominal: String, image: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetaStats14 {
    pub requests: u64,
    pub uniquing_hits: u64,
    pub created: u64,
    pub completions: u64,
    pub image_merges: u64,
}

#[derive(Debug, Clone)]
struct Nominal14 {
    fields: Vec<Field14>,
    generic_params: usize,
    image: String,
}

fn primitive_size14(name: &str) -> Option<(usize, usize)> {
    match name {
        "Int" | "Double" | "Pointer" => Some((8, 8)),
        "Float" | "Int32" => Some((4, 4)),
        "Bool" => Some((1, 1)),
        _ => None,
    }
}

/// Runtime type metadata with uniquing. The same (nominal,
/// argument metadata) pair always yields the same metadata id,
/// across images: re-registering an identical nominal from
/// another image merges, a conflicting shape refuses. Shape
/// requests realize layout only; Complete requests also mark
/// witnesses realized. Recursive types complete through
/// placeholders when the recursion passes through an indirect
/// field, and refuse with the cycle named when it does not.
#[derive(Debug, Default)]
pub struct MetadataRegistry14 {
    nominals: HashMap<String, Nominal14>,
    cache: HashMap<(String, Vec<u64>), u64>,
    metadata: HashMap<u64, Metadata14>,
    next_id: u64,
    pub stats: MetaStats14,
}

impl MetadataRegistry14 {
    pub fn new14() -> Self {
        Self::default()
    }

    pub fn register_nominal14(
        &mut self,
        name: &str,
        fields: Vec<Field14>,
        generic_params: usize,
        image: &str,
    ) -> Result<(), MetaError14> {
        if let Some(existing) = self.nominals.get(name) {
            if existing.fields == fields && existing.generic_params == generic_params {
                self.stats.image_merges += 1;
                return Ok(());
            }
            return Err(MetaError14::ConflictingNominal {
                nominal: name.to_string(),
                image: image.to_string(),
            });
        }
        self.nominals.insert(
            name.to_string(),
            Nominal14 {
                fields,
                generic_params,
                image: image.to_string(),
            },
        );
        Ok(())
    }

    fn layout14(
        &mut self,
        nominal: &str,
        args: &[u64],
        visiting: &mut Vec<String>,
    ) -> Result<(usize, usize, Vec<usize>), MetaError14> {
        let def = self
            .nominals
            .get(nominal)
            .cloned()
            .ok_or_else(|| MetaError14::UnknownNominal(nominal.to_string()))?;
        if visiting.iter().any(|n| n == nominal) {
            let mut cycle = visiting.clone();
            cycle.push(nominal.to_string());
            return Err(MetaError14::RecursiveValueType { cycle });
        }
        visiting.push(nominal.to_string());
        let mut offset = 0usize;
        let mut alignment = 1usize;
        let mut offsets = Vec::new();
        for field in &def.fields {
            let (fsize, falign) = if field.indirect {
                (8, 8)
            } else if let Some(p) = primitive_size14(&field.ty) {
                p
            } else if field.ty.starts_with('T') && field.ty[1..].chars().all(|c| c.is_ascii_digit()) {
                // Generic parameter T0, T1, ...: use the argument's layout.
                let idx: usize = field.ty[1..].parse().unwrap_or(0);
                match args.get(idx).and_then(|id| self.metadata.get(id)) {
                    Some(m) => (m.size, m.alignment),
                    None => (8, 8),
                }
            } else {
                let (s, a, _) = self.layout14(&field.ty, &[], visiting)?;
                (s, a)
            };
            offset = offset.div_ceil(falign) * falign;
            offsets.push(offset);
            offset += fsize;
            alignment = alignment.max(falign);
        }
        visiting.pop();
        let size = if def.fields.is_empty() {
            0
        } else {
            offset.div_ceil(alignment) * alignment
        };
        Ok((size, alignment, offsets))
    }

    pub fn request14(
        &mut self,
        nominal: &str,
        args: &[u64],
        kind: RequestKind14,
    ) -> Result<u64, MetaError14> {
        self.stats.requests += 1;
        let def = self
            .nominals
            .get(nominal)
            .ok_or_else(|| MetaError14::UnknownNominal(nominal.to_string()))?;
        if def.generic_params != args.len() {
            return Err(MetaError14::ArgCount {
                nominal: nominal.to_string(),
                want: def.generic_params,
                got: args.len(),
            });
        }
        let key = (nominal.to_string(), args.to_vec());
        if let Some(id) = self.cache.get(&key).copied() {
            self.stats.uniquing_hits += 1;
            if kind != RequestKind14::Shape {
                let m = self.metadata.get_mut(&id).unwrap();
                if m.state == MetaState14::Incomplete {
                    m.state = MetaState14::Complete;
                    self.stats.completions += 1;
                }
            }
            return Ok(id);
        }
        let mut visiting = Vec::new();
        let (size, alignment, field_offsets) = self.layout14(nominal, args, &mut visiting)?;
        self.next_id += 1;
        let id = self.next_id;
        let state = if kind == RequestKind14::Shape {
            MetaState14::Incomplete
        } else {
            MetaState14::Complete
        };
        if state == MetaState14::Complete {
            self.stats.completions += 1;
        }
        self.metadata.insert(
            id,
            Metadata14 {
                id,
                nominal: nominal.to_string(),
                args: args.to_vec(),
                size,
                alignment,
                field_offsets,
                state,
            },
        );
        self.cache.insert(key, id);
        self.stats.created += 1;
        Ok(id)
    }

    pub fn metadata14(&self, id: u64) -> Option<&Metadata14> {
        self.metadata.get(&id)
    }

    pub fn nominal_image14(&self, name: &str) -> Option<&str> {
        self.nominals.get(name).map(|n| n.image.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed_ty14() -> TypeDesc14 {
        TypeDesc14::new14("Boxed", ValueKind14::Boxed)
    }

    fn slot_with_box14(engine: &mut VwtEngine14, payload: u64) -> Slot14 {
        let id = engine.new_box14(payload);
        Slot14 {
            ty: boxed_ty14(),
            state: SlotState14::Initialized(Value14::Boxed(id)),
        }
    }

    // ----- value witnesses -----

    #[test]
    fn copy_retains_take_moves() {
        let mut engine = VwtEngine14::new14();
        let src = slot_with_box14(&mut engine, 7);
        let box_id = match src.state {
            SlotState14::Initialized(Value14::Boxed(id)) => id,
            _ => unreachable!(),
        };
        let mut dst = Slot14::uninitialized14(boxed_ty14());
        engine.initialize_with_copy14(&mut dst, &src).unwrap();
        assert_eq!(engine.box_refcount14(box_id), Some(2));
        let mut taken = Slot14::uninitialized14(boxed_ty14());
        let mut src2 = src.clone();
        engine.initialize_with_take14(&mut taken, &mut src2).unwrap();
        assert_eq!(src2.state, SlotState14::Uninitialized);
        assert_eq!(engine.box_refcount14(box_id), Some(2));
        engine.destroy14(&mut dst).unwrap();
        engine.destroy14(&mut taken).unwrap();
        assert_eq!(engine.box_refcount14(box_id), Some(0));
        assert!(!engine.box_alive14(box_id));
        assert_eq!(engine.stats.boxes_freed, 1);
    }

    #[test]
    fn assign_destroys_old_and_self_assign_is_safe() {
        let mut engine = VwtEngine14::new14();
        let mut dst = slot_with_box14(&mut engine, 1);
        let old_box = match dst.state {
            SlotState14::Initialized(Value14::Boxed(id)) => id,
            _ => unreachable!(),
        };
        let src = slot_with_box14(&mut engine, 2);
        engine.assign_with_copy14(&mut dst, &src).unwrap();
        assert!(!engine.box_alive14(old_box));
        // Self-assignment: copy first, then destroy old.
        let snapshot = dst.clone();
        engine.assign_with_copy14(&mut dst, &snapshot).unwrap();
        let new_box = match dst.state {
            SlotState14::Initialized(Value14::Boxed(id)) => id,
            _ => unreachable!(),
        };
        assert!(engine.box_alive14(new_box));
        assert_eq!(engine.box_refcount14(new_box), Some(2));
    }

    #[test]
    fn witness_errors_are_typed() {
        let mut engine = VwtEngine14::new14();
        let empty = Slot14::uninitialized14(boxed_ty14());
        let mut dst = Slot14::uninitialized14(boxed_ty14());
        assert_eq!(
            engine.initialize_with_copy14(&mut dst, &empty),
            Err(VwtError14::CopyFromUninitialized)
        );
        assert_eq!(
            engine.destroy14(&mut dst),
            Err(VwtError14::DestroyUninitialized)
        );
        let mut slot = slot_with_box14(&mut engine, 3);
        engine.destroy14(&mut slot).unwrap();
        assert_eq!(engine.destroy14(&mut slot), Err(VwtError14::DoubleDestroy));
        let other_ty = Slot14::uninitialized14(TypeDesc14::new14("Other", ValueKind14::Trivial));
        let mut dst2 = Slot14::uninitialized14(boxed_ty14());
        assert!(matches!(
            engine.initialize_with_copy14(&mut dst2, &other_ty),
            Err(VwtError14::TypeMismatch { .. })
        ));
    }

    #[test]
    fn optional_empty_skips_the_ledger() {
        let mut engine = VwtEngine14::new14();
        let ty = TypeDesc14::new14("Opt", ValueKind14::OptionalBoxed);
        let src = Slot14 {
            ty: ty.clone(),
            state: SlotState14::Initialized(Value14::Empty),
        };
        let mut dst = Slot14::uninitialized14(ty.clone());
        engine.initialize_with_copy14(&mut dst, &src).unwrap();
        assert_eq!(engine.stats.box_retains, 0);
        engine.destroy14(&mut dst).unwrap();
        assert_eq!(engine.stats.box_releases, 0);
        assert_eq!(engine.project_buffer14(&src), Some(Value14::Empty));
    }

    #[test]
    fn buffer_copy_initializes_every_slot() {
        let mut engine = VwtEngine14::new14();
        let src: Vec<Slot14> = (0..3).map(|i| slot_with_box14(&mut engine, i)).collect();
        let mut dst: Vec<Slot14> = (0..3)
            .map(|_| Slot14::uninitialized14(boxed_ty14()))
            .collect();
        engine.initialize_buffer_with_copy14(&mut dst, &src).unwrap();
        assert_eq!(engine.stats.copies, 3);
        for slot in dst.iter_mut() {
            engine.destroy14(slot).unwrap();
        }
        assert_eq!(engine.stats.box_releases, 3);
    }

    // ----- witness tables -----

    fn pwt_fixture14() -> PwtRegistry14 {
        let mut reg = PwtRegistry14::new14();
        reg.register_protocol14(
            "Drawable",
            &[],
            vec![Requirement14 {
                name: "draw".into(),
                kind: ReqKind14::Method,
            }],
        );
        reg.register_protocol14(
            "Shape",
            &["Drawable"],
            vec![
                Requirement14 {
                    name: "area".into(),
                    kind: ReqKind14::Method,
                },
                Requirement14 {
                    name: "Unit".into(),
                    kind: ReqKind14::AssociatedType,
                },
            ],
        );
        reg.register_conformance14("Circle", "Drawable", &[("draw", 11)], &[]);
        reg.register_conformance14("Circle", "Shape", &[("area", 12), ("Unit", 13)], &[]);
        reg
    }

    #[test]
    fn pwt_layout_inherits_base_then_types_then_methods() {
        let mut reg = pwt_fixture14();
        let table = reg.build_pwt14("Circle", "Shape").unwrap();
        let names: Vec<&str> = table.entries.iter().map(|e| e.requirement.as_str()).collect();
        assert_eq!(names, vec!["draw", "Unit", "area"]);
        assert_eq!(table.entries[0].source, WitnessSource14::Inherited);
        assert_eq!(reg.dispatch14(&table, "area"), Some(12));
        assert_eq!(reg.dispatch14(&table, "draw"), Some(11));
        assert_eq!(reg.dispatch14(&table, "missing"), None);
        assert_eq!(reg.stats.dispatches, 2);
    }

    #[test]
    fn pwt_defaults_fill_missing_witnesses() {
        let mut reg = pwt_fixture14();
        reg.register_conformance14("Square", "Drawable", &[], &[]);
        assert!(matches!(
            reg.build_pwt14("Square", "Drawable"),
            Err(PwtError14::MissingWitness { .. })
        ));
        reg.register_default14("Drawable", "draw", 99);
        let table = reg.build_pwt14("Square", "Drawable").unwrap();
        assert_eq!(table.entries[0].witness, 99);
        assert_eq!(table.entries[0].source, WitnessSource14::Default);
        assert_eq!(reg.stats.default_fallbacks, 1);
    }

    #[test]
    fn conditional_conformance_checks_arguments() {
        let mut reg = pwt_fixture14();
        reg.register_protocol14(
            "Collection",
            &[],
            vec![Requirement14 {
                name: "count".into(),
                kind: ReqKind14::Method,
            }],
        );
        // Array<Circle> conforms when Circle is Drawable.
        reg.register_conformance14(
            "Array<Circle>",
            "Collection",
            &[("count", 21)],
            &[("Circle", "Drawable")],
        );
        reg.register_conformance14(
            "Array<Blob>",
            "Collection",
            &[("count", 22)],
            &[("Blob", "Drawable")],
        );
        assert!(reg.build_pwt14("Array<Circle>", "Collection").is_ok());
        assert_eq!(
            reg.build_pwt14("Array<Blob>", "Collection"),
            Err(PwtError14::UnmetConditional {
                ty: "Array<Blob>".into(),
                protocol: "Collection".into(),
                arg: "Blob".into()
            })
        );
        assert_eq!(
            reg.build_pwt14("Nope", "Collection"),
            Err(PwtError14::NoConformance {
                ty: "Nope".into(),
                protocol: "Collection".into()
            })
        );
    }

    // ----- specialization cache -----

    #[test]
    fn specialization_hits_misses_and_lru_eviction() {
        let mut cache = SpecCache14::new14(2);
        let (a, hit) = cache.specialize14("map", &["Int"], &[1]);
        assert!(!hit);
        let (a2, hit) = cache.specialize14("map", &["Int"], &[1]);
        assert!(hit);
        assert_eq!(a, a2);
        cache.specialize14("map", &["String"], &[2]);
        cache.specialize14("filter", &["Int"], &[1]);
        assert_eq!(cache.stats.evictions, 1);
        // "map Int" was least recently used? Order: map/Int touched
        // last at its hit, then map/String, then filter/Int evicts
        // the oldest: map/Int.
        let (_, hit) = cache.specialize14("map", &["Int"], &[1]);
        assert!(!hit);
        assert_eq!(cache.len14(), 2);
    }

    #[test]
    fn partial_specialization_completes_and_hits() {
        let mut cache = SpecCache14::new14(8);
        let partial = cache.specialize_partial14("zip", &[(0, "Int")]);
        let partial2 = cache.specialize_partial14("zip", &[(0, "Int")]);
        assert_eq!(partial, partial2);
        assert_eq!(cache.stats.partial_hits, 1);
        let (full, hit) = cache.complete14(partial, 2, &["String"], &[5]).unwrap();
        assert!(!hit);
        let (full2, hit) = cache.complete14(partial, 2, &["String"], &[5]).unwrap();
        assert!(hit);
        assert_eq!(full, full2);
        // The completed key equals the direct specialization key.
        let (direct, hit) = cache.specialize14("zip", &["Int", "String"], &[5]);
        assert!(hit);
        assert_eq!(direct, full);
        assert_eq!(cache.complete14(partial, 3, &["String"], &[5]), None);
    }

    #[test]
    fn witness_invalidation_drops_only_users() {
        let mut cache = SpecCache14::new14(8);
        cache.specialize14("a", &["Int"], &[1]);
        cache.specialize14("b", &["Int"], &[2]);
        cache.specialize14("c", &["Int"], &[1, 2]);
        assert_eq!(cache.invalidate_witness14(1), 2);
        assert_eq!(cache.len14(), 1);
        let (_, hit) = cache.specialize14("b", &["Int"], &[2]);
        assert!(hit);
        assert_eq!(cache.stats.invalidations, 2);
    }

    // ----- metadata -----

    fn field14(name: &str, ty: &str) -> Field14 {
        Field14 {
            name: name.to_string(),
            ty: ty.to_string(),
            indirect: false,
        }
    }

    #[test]
    fn metadata_uniques_across_requests_and_images() {
        let mut reg = MetadataRegistry14::new14();
        let fields = vec![field14("x", "Double"), field14("flag", "Bool")];
        reg.register_nominal14("Point", fields.clone(), 0, "App").unwrap();
        reg.register_nominal14("Point", fields, 0, "Lib").unwrap();
        assert_eq!(reg.stats.image_merges, 1);
        let a = reg.request14("Point", &[], RequestKind14::Shape).unwrap();
        let b = reg.request14("Point", &[], RequestKind14::Complete).unwrap();
        assert_eq!(a, b);
        assert_eq!(reg.stats.uniquing_hits, 1);
        let meta = reg.metadata14(a).unwrap();
        assert_eq!(meta.size, 16);
        assert_eq!(meta.field_offsets, vec![0, 8]);
        assert_eq!(meta.state, MetaState14::Complete);
        assert_eq!(reg.stats.completions, 1);
    }

    #[test]
    fn generic_metadata_layout_uses_argument_sizes() {
        let mut reg = MetadataRegistry14::new14();
        reg.register_nominal14(
            "Pair",
            vec![field14("first", "T0"), field14("second", "T1")],
            2,
            "App",
        )
        .unwrap();
        reg.register_nominal14("Small", vec![field14("b", "Bool")], 0, "App")
            .unwrap();
        let small = reg.request14("Small", &[], RequestKind14::Complete).unwrap();
        let pair = reg
            .request14("Pair", &[small, small], RequestKind14::Complete)
            .unwrap();
        let meta = reg.metadata14(pair).unwrap();
        assert_eq!(meta.field_offsets, vec![0, 1]);
        assert_eq!(meta.size, 2);
        assert_eq!(
            reg.request14("Pair", &[small], RequestKind14::Complete),
            Err(MetaError14::ArgCount {
                nominal: "Pair".into(),
                want: 2,
                got: 1
            })
        );
    }

    #[test]
    fn recursive_value_type_refused_indirect_recursion_ok() {
        let mut reg = MetadataRegistry14::new14();
        reg.register_nominal14("Node", vec![field14("next", "Node")], 0, "App")
            .unwrap();
        match reg.request14("Node", &[], RequestKind14::Complete) {
            Err(MetaError14::RecursiveValueType { cycle }) => {
                assert_eq!(cycle, vec!["Node".to_string(), "Node".to_string()]);
            }
            other => panic!("expected recursion refusal, got {other:?}"),
        }
        reg.register_nominal14(
            "List",
            vec![Field14 {
                name: "next".into(),
                ty: "List".into(),
                indirect: true,
            }],
            0,
            "App",
        )
        .unwrap();
        let list = reg.request14("List", &[], RequestKind14::Complete).unwrap();
        assert_eq!(reg.metadata14(list).unwrap().size, 8);
    }

    #[test]
    fn conflicting_nominal_registration_refuses() {
        let mut reg = MetadataRegistry14::new14();
        reg.register_nominal14("Point", vec![field14("x", "Double")], 0, "App")
            .unwrap();
        assert_eq!(
            reg.register_nominal14("Point", vec![field14("x", "Int")], 0, "Lib"),
            Err(MetaError14::ConflictingNominal {
                nominal: "Point".into(),
                image: "Lib".into()
            })
        );
        assert_eq!(
            reg.request14("Nope", &[], RequestKind14::Shape),
            Err(MetaError14::UnknownNominal("Nope".into()))
        );
    }
}
