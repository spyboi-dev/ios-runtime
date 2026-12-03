//! Swift round 8 (Milestone 90): protocol witness table
//! layout with associated type and conformance
//! requirements, existential container promotion and
//! opening, actor reentrancy with executor hopping, and
//! string interpolation segment building.
//!
//! The witness table layout follows the ABI grouping: the
//! conformance descriptor word first, then associated type
//! witnesses (type metadata pointers), then associated
//! conformance witnesses (witness table pointers), then
//! method witnesses, each group in requirement declaration
//! order. The existential container is the opaque layout:
//! a three-word value buffer, the type metadata word, and
//! one witness word per protocol; a value promotes inline
//! when it fits the buffer, and `Optional` of an
//! existential spends the metadata word's null extra
//! inhabitant. Actor jobs are step-driven: `await` suspends
//! and the executor runs the next job (reentrancy), and
//! nonisolated work hops off the executor and back.

use std::collections::HashMap;

use crate::{SwiftError, ValueWitnessTable};

// ---------------------------------------------------------------
// Protocol witness tables
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Requirement8 {
    Method { name: String },
    AssociatedType { name: String },
    AssociatedConformance { assoc_type: String, protocol: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolDesc8 {
    pub name: String,
    pub requirements: Vec<Requirement8>,
}

/// Word offsets of each witness group in a protocol
/// witness table, and the total size in words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PwtLayout8 {
    pub assoc_type_base: usize,
    pub assoc_conf_base: usize,
    pub method_base: usize,
    pub word_count: usize,
}

pub fn pwt_layout8(desc: &ProtocolDesc8) -> PwtLayout8 {
    let assoc_types = desc
        .requirements
        .iter()
        .filter(|r| matches!(r, Requirement8::AssociatedType { .. }))
        .count();
    let assoc_confs = desc
        .requirements
        .iter()
        .filter(|r| matches!(r, Requirement8::AssociatedConformance { .. }))
        .count();
    let methods = desc
        .requirements
        .iter()
        .filter(|r| matches!(r, Requirement8::Method { .. }))
        .count();
    PwtLayout8 {
        assoc_type_base: 1,
        assoc_conf_base: 1 + assoc_types,
        method_base: 1 + assoc_types + assoc_confs,
        word_count: 1 + assoc_types + assoc_confs + methods,
    }
}

/// The witnesses a conforming type provides: associated
/// type metadata pointers, associated conformance witness
/// tables, and method IMPs, keyed by requirement.
#[derive(Debug, Clone, Default)]
pub struct PwtProvided8 {
    pub assoc_types: HashMap<String, u64>,
    pub assoc_confs: HashMap<(String, String), u64>,
    pub methods: HashMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PwtError8 {
    MissingAssociatedType(String),
    MissingAssociatedConformance(String, String),
    MissingMethod(String),
    UnknownRequirement(usize),
}

/// A built protocol witness table: the descriptor word
/// plus one word per requirement witness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pwt8 {
    pub protocol: String,
    pub layout: PwtLayout8,
    pub words: Vec<u64>,
    desc: ProtocolDesc8,
}

/// Build a witness table from provided witnesses. A
/// missing witness is an error naming the requirement;
/// extra provided entries are ignored.
pub fn build_pwt8(
    desc: &ProtocolDesc8,
    conformance_descriptor: u64,
    provided: &PwtProvided8,
) -> Result<Pwt8, PwtError8> {
    let layout = pwt_layout8(desc);
    let mut words = vec![0u64; layout.word_count];
    words[0] = conformance_descriptor;
    let (mut at, mut ac, mut m) = (0usize, 0usize, 0usize);
    for req in &desc.requirements {
        match req {
            Requirement8::AssociatedType { name } => {
                let word = provided
                    .assoc_types
                    .get(name)
                    .copied()
                    .ok_or_else(|| PwtError8::MissingAssociatedType(name.clone()))?;
                words[layout.assoc_type_base + at] = word;
                at += 1;
            }
            Requirement8::AssociatedConformance {
                assoc_type,
                protocol,
            } => {
                let word = provided
                    .assoc_confs
                    .get(&(assoc_type.clone(), protocol.clone()))
                    .copied()
                    .ok_or_else(|| {
                        PwtError8::MissingAssociatedConformance(
                            assoc_type.clone(),
                            protocol.clone(),
                        )
                    })?;
                words[layout.assoc_conf_base + ac] = word;
                ac += 1;
            }
            Requirement8::Method { name } => {
                let word = provided
                    .methods
                    .get(name)
                    .copied()
                    .ok_or_else(|| PwtError8::MissingMethod(name.clone()))?;
                words[layout.method_base + m] = word;
                m += 1;
            }
        }
    }
    Ok(Pwt8 {
        protocol: desc.name.clone(),
        layout,
        words,
        desc: desc.clone(),
    })
}

impl Pwt8 {
    fn word_for(&self, requirement_index: usize) -> Result<usize, PwtError8> {
        let req = self
            .desc
            .requirements
            .get(requirement_index)
            .ok_or(PwtError8::UnknownRequirement(requirement_index))?;
        let (mut at, mut ac, mut m) = (0usize, 0usize, 0usize);
        for (i, r) in self.desc.requirements.iter().enumerate() {
            let offset = match r {
                Requirement8::AssociatedType { .. } => {
                    let o = self.layout.assoc_type_base + at;
                    at += 1;
                    o
                }
                Requirement8::AssociatedConformance { .. } => {
                    let o = self.layout.assoc_conf_base + ac;
                    ac += 1;
                    o
                }
                Requirement8::Method { .. } => {
                    let o = self.layout.method_base + m;
                    m += 1;
                    o
                }
            };
            if i == requirement_index {
                let _ = req;
                return Ok(offset);
            }
        }
        Err(PwtError8::UnknownRequirement(requirement_index))
    }

    /// The witness word for a requirement by declaration
    /// index, with its offset in the table.
    pub fn witness8(&self, requirement_index: usize) -> Result<(usize, u64), PwtError8> {
        let offset = self.word_for(requirement_index)?;
        Ok((offset, self.words[offset]))
    }

    pub fn method_witness8(&self, name: &str) -> Option<u64> {
        let mut m = 0usize;
        for req in &self.desc.requirements {
            if let Requirement8::Method { name: n } = req {
                if n == name {
                    return Some(self.words[self.layout.method_base + m]);
                }
                m += 1;
            }
        }
        None
    }

    pub fn assoc_type8(&self, name: &str) -> Option<u64> {
        let mut at = 0usize;
        for req in &self.desc.requirements {
            if let Requirement8::AssociatedType { name: n } = req {
                if n == name {
                    return Some(self.words[self.layout.assoc_type_base + at]);
                }
                at += 1;
            }
        }
        None
    }

    pub fn assoc_conf8(&self, assoc_type: &str, protocol: &str) -> Option<u64> {
        let mut ac = 0usize;
        for req in &self.desc.requirements {
            if let Requirement8::AssociatedConformance {
                assoc_type: a,
                protocol: p,
            } = req
            {
                if a == assoc_type && p == protocol {
                    return Some(self.words[self.layout.assoc_conf_base + ac]);
                }
                ac += 1;
            }
        }
        None
    }
}

/// The unmet requirements of a would-be conformance, named
/// for diagnostics: `type Element`, `Element: Equatable`,
/// `method next()`.
pub fn unmet_requirements8(desc: &ProtocolDesc8, provided: &PwtProvided8) -> Vec<String> {
    let mut out = Vec::new();
    for req in &desc.requirements {
        match req {
            Requirement8::AssociatedType { name } => {
                if !provided.assoc_types.contains_key(name) {
                    out.push(format!("type {name}"));
                }
            }
            Requirement8::AssociatedConformance {
                assoc_type,
                protocol,
            } => {
                if !provided
                    .assoc_confs
                    .contains_key(&(assoc_type.clone(), protocol.clone()))
                {
                    out.push(format!("{assoc_type}: {protocol}"));
                }
            }
            Requirement8::Method { name } => {
                if !provided.methods.contains_key(name) {
                    out.push(format!("method {name}"));
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------
// Existential containers
// ---------------------------------------------------------------

/// The box ledger for existential storage: allocations,
/// retains, releases, deallocations.
#[derive(Debug, Default)]
pub struct BoxLedger8 {
    boxes: HashMap<u64, (Vec<u8>, u32)>,
    next_box: u64,
    pub allocated: usize,
    pub retained: usize,
    pub released: usize,
    pub deallocated: usize,
}

impl BoxLedger8 {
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

    fn payload(&self, id: u64) -> Option<&[u8]> {
        self.boxes.get(&id).map(|(p, _)| p.as_slice())
    }

    pub fn refcount(&self, id: u64) -> Option<u32> {
        self.boxes.get(&id).map(|(_, c)| *c)
    }

    pub fn live_boxes(&self) -> usize {
        self.boxes.len()
    }
}

/// The value buffer of an opaque existential: three words.
pub const EXISTENTIAL_BUFFER_WORDS8: usize = 3;
pub const EXISTENTIAL_BUFFER_BYTES8: usize = EXISTENTIAL_BUFFER_WORDS8 * 8;

/// A concrete type's existential storage facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExistentialLayout8 {
    pub witness: ValueWitnessTable,
    pub is_class_ref: bool,
    pub protocol_count: usize,
}

impl ExistentialLayout8 {
    /// A value promotes inline when it fits the three-word
    /// buffer at pointer alignment.
    pub fn fits_inline8(&self) -> bool {
        self.witness.size as usize <= EXISTENTIAL_BUFFER_BYTES8
            && self.witness.alignment <= 8
    }

    /// Container size in words: buffer + metadata + one
    /// witness word per protocol.
    pub fn container_words8(&self) -> usize {
        EXISTENTIAL_BUFFER_WORDS8 + 1 + self.protocol_count
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExistentialStorage8 {
    Inline([u64; EXISTENTIAL_BUFFER_WORDS8]),
    Boxed(u64),
}

/// Where an opened existential's value lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Projection8 {
    /// At the start of the container's buffer.
    Inline,
    /// In this box's payload.
    Boxed(u64),
}

/// An opaque existential container: value storage, the
/// type metadata word, and witness words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Existential8 {
    pub layout: ExistentialLayout8,
    pub metadata: u64,
    pub witnesses: Vec<u64>,
    storage: ExistentialStorage8,
    destroyed: bool,
}

impl Existential8 {
    /// Promote a concrete value into a container: inline
    /// when it fits the buffer, boxed otherwise. A class
    /// reference promotes as its object id in the first
    /// buffer word, retained.
    pub fn promote8(
        ledger: &mut BoxLedger8,
        layout: ExistentialLayout8,
        metadata: u64,
        witnesses: Vec<u64>,
        bytes: &[u8],
    ) -> Result<Self, SwiftError> {
        if witnesses.len() != layout.protocol_count {
            return Err(SwiftError::InvalidArgument {
                call: "existential_promote8",
                value: witnesses.len() as u64,
            });
        }
        if layout.is_class_ref {
            if bytes.len() != 8 {
                return Err(SwiftError::InvalidArgument {
                    call: "existential_promote8",
                    value: bytes.len() as u64,
                });
            }
            let object = u64::from_le_bytes(bytes.try_into().unwrap());
            ledger.retain(object);
            let mut words = [0u64; EXISTENTIAL_BUFFER_WORDS8];
            words[0] = object;
            return Ok(Self {
                layout,
                metadata,
                witnesses,
                storage: ExistentialStorage8::Inline(words),
                destroyed: false,
            });
        }
        if bytes.len() as u64 != layout.witness.size {
            return Err(SwiftError::InvalidArgument {
                call: "existential_promote8",
                value: bytes.len() as u64,
            });
        }
        let storage = if layout.fits_inline8() {
            let mut words = [0u64; EXISTENTIAL_BUFFER_WORDS8];
            let mut padded = [0u8; EXISTENTIAL_BUFFER_BYTES8];
            padded[..bytes.len()].copy_from_slice(bytes);
            for i in 0..EXISTENTIAL_BUFFER_WORDS8 {
                words[i] = u64::from_le_bytes(
                    padded[i * 8..i * 8 + 8].try_into().unwrap(),
                );
            }
            ExistentialStorage8::Inline(words)
        } else {
            ExistentialStorage8::Boxed(ledger.alloc(bytes.to_vec()))
        };
        Ok(Self {
            layout,
            metadata,
            witnesses,
            storage,
            destroyed: false,
        })
    }

    pub fn is_inline8(&self) -> bool {
        matches!(self.storage, ExistentialStorage8::Inline(_))
    }

    /// Open the existential: where the value lives.
    pub fn project8(&self) -> Projection8 {
        match self.storage {
            ExistentialStorage8::Inline(_) => Projection8::Inline,
            ExistentialStorage8::Boxed(id) => Projection8::Boxed(id),
        }
    }

    /// The value's bytes, wherever they live.
    pub fn value_bytes8(&self, ledger: &BoxLedger8) -> Vec<u8> {
        match &self.storage {
            ExistentialStorage8::Inline(words) => {
                let mut out = Vec::new();
                for word in words {
                    out.extend_from_slice(&word.to_le_bytes());
                }
                out.truncate(self.layout.witness.size as usize);
                out
            }
            ExistentialStorage8::Boxed(id) => {
                ledger.payload(*id).map(|p| p.to_vec()).unwrap_or_default()
            }
        }
    }

    /// Copy the container through the value witnesses:
    /// inline values copy their words; boxed values copy
    /// into a fresh box (value semantics); a class
    /// reference retains.
    pub fn copy8(&self, ledger: &mut BoxLedger8) -> Self {
        let storage = match &self.storage {
            ExistentialStorage8::Inline(words) => {
                if self.layout.is_class_ref {
                    ledger.retain(words[0]);
                }
                ExistentialStorage8::Inline(*words)
            }
            ExistentialStorage8::Boxed(id) => {
                let payload = ledger.payload(*id).map(|p| p.to_vec()).unwrap_or_default();
                ExistentialStorage8::Boxed(ledger.alloc(payload))
            }
        };
        Self {
            layout: self.layout,
            metadata: self.metadata,
            witnesses: self.witnesses.clone(),
            storage,
            destroyed: false,
        }
    }

    /// Destroy the container: boxed storage releases its
    /// box; a class reference releases the object; inline
    /// POD storage does nothing. Destroying twice is a
    /// no-op.
    pub fn destroy8(&mut self, ledger: &mut BoxLedger8) {
        if self.destroyed {
            return;
        }
        self.destroyed = true;
        match &self.storage {
            ExistentialStorage8::Inline(words) => {
                if self.layout.is_class_ref {
                    ledger.release(words[0]);
                }
            }
            ExistentialStorage8::Boxed(id) => ledger.release(*id),
        }
    }
}

/// `Optional` of an existential: `none` spends the
/// metadata word's null extra inhabitant, so the optional
/// is exactly as wide as the container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptionalExistential8 {
    None { protocol_count: usize },
    Some(Existential8),
}

impl OptionalExistential8 {
    pub fn none8(protocol_count: usize) -> Self {
        Self::None { protocol_count }
    }

    pub fn some8(container: Existential8) -> Self {
        Self::Some(container)
    }

    pub fn is_none8(&self) -> bool {
        matches!(self, Self::None { .. })
    }

    /// The metadata word as stored: 0 for `none`.
    pub fn metadata_word8(&self) -> u64 {
        match self {
            Self::None { .. } => 0,
            Self::Some(c) => c.metadata,
        }
    }

    pub fn container_words8(&self) -> usize {
        match self {
            Self::None { protocol_count } => {
                EXISTENTIAL_BUFFER_WORDS8 + 1 + protocol_count
            }
            Self::Some(c) => c.layout.container_words8(),
        }
    }
}

// ---------------------------------------------------------------
// Actors: reentrancy and executor hopping
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActorStep8 {
    /// Isolated work, in abstract units.
    Work(u64),
    /// Suspend at an await point until `resume8(tag)`.
    Await(u64),
    /// Run a nonisolated segment off the actor executor.
    HopOff(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActorJobState8 {
    Queued,
    Suspended(u64),
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActorEvent8 {
    Started(u64),
    Worked { job: u64, units: u64 },
    Suspended { job: u64, tag: u64 },
    Resumed(u64),
    HoppedOff { job: u64, units: u64 },
    Completed(u64),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ActorStats8 {
    pub work_units: u64,
    pub off_actor_units: u64,
    pub suspensions: u64,
    pub hops_off: u64,
    /// Times a different job ran isolated work between two
    /// work steps of the same job: the reentrancy measure.
    pub reentrant_interleavings: u64,
    pub completed: u64,
}

struct ActorJob8 {
    id: u64,
    steps: Vec<ActorStep8>,
    next: usize,
    state: ActorJobState8,
    worked_before: bool,
}

/// A serial actor executor. Jobs run one at a time in
/// FIFO order; an `Await` step suspends the job and the
/// executor takes the next runnable job, so other jobs'
/// isolated work interleaves (reentrancy). `HopOff` runs
/// its units off the executor: the job yields the actor
/// for that segment and re-queues behind waiting jobs,
/// the way a nonisolated async call hops off and back.
pub struct Actor8 {
    jobs: Vec<ActorJob8>,
    queue: Vec<u64>,
    last_worker: Option<u64>,
    journal: Vec<ActorEvent8>,
    stats: ActorStats8,
}

impl Actor8 {
    pub fn new() -> Self {
        Self {
            jobs: Vec::new(),
            queue: Vec::new(),
            last_worker: None,
            journal: Vec::new(),
            stats: ActorStats8::default(),
        }
    }

    pub fn stats(&self) -> ActorStats8 {
        self.stats
    }

    pub fn journal8(&self) -> &[ActorEvent8] {
        &self.journal
    }

    pub fn submit8(&mut self, id: u64, steps: Vec<ActorStep8>) {
        self.jobs.push(ActorJob8 {
            id,
            steps,
            next: 0,
            state: ActorJobState8::Queued,
            worked_before: false,
        });
        self.queue.push(id);
    }

    pub fn job_state8(&self, id: u64) -> Option<ActorJobState8> {
        self.jobs.iter().find(|j| j.id == id).map(|j| j.state)
    }

    /// Resume every job suspended on `tag`; resumed jobs
    /// re-queue behind jobs already waiting.
    pub fn resume8(&mut self, tag: u64) -> usize {
        let mut resumed = 0;
        for job in &mut self.jobs {
            if job.state == ActorJobState8::Suspended(tag) {
                job.state = ActorJobState8::Queued;
                self.queue.push(job.id);
                self.journal.push(ActorEvent8::Resumed(job.id));
                resumed += 1;
            }
        }
        resumed
    }

    /// Run the executor until no job is runnable (all done
    /// or suspended) or `max_turns` job turns ran. A turn
    /// runs one job until it suspends, hops off, or
    /// completes. Returns the turns run.
    pub fn run8(&mut self, max_turns: usize) -> usize {
        let mut turns = 0;
        while turns < max_turns {
            let Some(&job_id) = self.queue.first() else {
                break;
            };
            self.queue.remove(0);
            turns += 1;
            self.journal.push(ActorEvent8::Started(job_id));
            let pos = self.jobs.iter().position(|j| j.id == job_id).unwrap();
            loop {
                let step = {
                    let job = &mut self.jobs[pos];
                    if job.next >= job.steps.len() {
                        job.state = ActorJobState8::Done;
                        self.stats.completed += 1;
                        self.journal.push(ActorEvent8::Completed(job_id));
                        break;
                    }
                    let step = job.steps[job.next].clone();
                    job.next += 1;
                    step
                };
                match step {
                    ActorStep8::Work(units) => {
                        if self.jobs[pos].worked_before
                            && self.last_worker != Some(job_id)
                        {
                            self.stats.reentrant_interleavings += 1;
                        }
                        self.jobs[pos].worked_before = true;
                        self.last_worker = Some(job_id);
                        self.stats.work_units += units;
                        self.journal.push(ActorEvent8::Worked { job: job_id, units });
                    }
                    ActorStep8::Await(tag) => {
                        self.jobs[pos].state = ActorJobState8::Suspended(tag);
                        self.stats.suspensions += 1;
                        self.journal.push(ActorEvent8::Suspended { job: job_id, tag });
                        break;
                    }
                    ActorStep8::HopOff(units) => {
                        self.stats.hops_off += 1;
                        self.stats.off_actor_units += units;
                        self.journal
                            .push(ActorEvent8::HoppedOff { job: job_id, units });
                        // Back on the executor behind waiting
                        // jobs.
                        self.queue.push(job_id);
                        break;
                    }
                }
            }
        }
        turns
    }

    pub fn all_done8(&self) -> bool {
        self.jobs.iter().all(|j| j.state == ActorJobState8::Done)
    }
}

impl Default for Actor8 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------
// String interpolation
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntFormat8 {
    pub radix: u32,
    pub uppercase: bool,
    pub width: usize,
    pub pad: char,
}

impl Default for IntFormat8 {
    fn default() -> Self {
        Self {
            radix: 10,
            uppercase: false,
            width: 0,
            pad: ' ',
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Segment8 {
    Literal(String),
    Int { value: i64, format: IntFormat8 },
    Float { value: f64, precision: usize },
    Bool(bool),
    OptionalInt(Option<i64>),
    Text(String),
}

/// Render an integer in a radix with sign-plus-magnitude
/// digits (Swift's `String(_:radix:)` shape), then pad to
/// width: `0` pads after the sign, other pads before it.
pub fn format_int8(value: i64, format: IntFormat8) -> String {
    let radix = format.radix.clamp(2, 36);
    let negative = value < 0;
    let mut magnitude = value.unsigned_abs();
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut body = String::new();
    if magnitude == 0 {
        body.push('0');
    }
    while magnitude > 0 {
        let d = (magnitude % radix as u64) as usize;
        body.push(digits[d] as char);
        magnitude /= radix as u64;
    }
    let mut body: String = body.chars().rev().collect();
    if format.uppercase {
        body = body.to_ascii_uppercase();
    }
    let sign = if negative { "-" } else { "" };
    let full_len = sign.len() + body.len();
    if full_len >= format.width {
        return format!("{sign}{body}");
    }
    let pad_len = format.width - full_len;
    if format.pad == '0' {
        format!("{sign}{}{body}", "0".repeat(pad_len))
    } else {
        format!("{}{sign}{body}", format.pad.to_string().repeat(pad_len))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapacityReport8 {
    pub estimated: usize,
    pub actual: usize,
    pub growth_events: usize,
}

/// A `StringInterpolation` builder: literal and
/// interpolated segments in order, with a capacity
/// estimate computed the way the standard library's
/// `reserveCapacity` hint works (literals exact,
/// interpolations estimated at their widest rendering).
pub struct Interpolation8 {
    segments: Vec<Segment8>,
}

impl Interpolation8 {
    pub fn new() -> Self {
        Self { segments: Vec::new() }
    }

    pub fn append_literal8(&mut self, text: &str) {
        self.segments.push(Segment8::Literal(text.to_string()));
    }

    pub fn append_int8(&mut self, value: i64, format: IntFormat8) {
        self.segments.push(Segment8::Int { value, format });
    }

    pub fn append_float8(&mut self, value: f64, precision: usize) {
        self.segments.push(Segment8::Float { value, precision });
    }

    pub fn append_bool8(&mut self, value: bool) {
        self.segments.push(Segment8::Bool(value));
    }

    pub fn append_optional_int8(&mut self, value: Option<i64>) {
        self.segments.push(Segment8::OptionalInt(value));
    }

    pub fn append_text8(&mut self, text: &str) {
        self.segments.push(Segment8::Text(text.to_string()));
    }

    pub fn segment_count8(&self) -> usize {
        self.segments.len()
    }

    fn estimate_segment(segment: &Segment8) -> usize {
        match segment {
            Segment8::Literal(s) | Segment8::Text(s) => s.len(),
            // Widest i64 rendering in the radix, plus sign.
            Segment8::Int { format, .. } => {
                let digits = match format.radix {
                    2 => 64,
                    8 => 22,
                    16 => 16,
                    _ => 19,
                };
                (digits + 1).max(format.width)
            }
            Segment8::Float { precision, .. } => precision + 8,
            Segment8::Bool(_) => 5,
            Segment8::OptionalInt(_) => 20,
        }
    }

    fn render_segment(segment: &Segment8) -> String {
        match segment {
            Segment8::Literal(s) | Segment8::Text(s) => s.clone(),
            Segment8::Int { value, format } => format_int8(*value, *format),
            Segment8::Float { value, precision } => format!("{value:.precision$}"),
            Segment8::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            Segment8::OptionalInt(v) => match v {
                Some(n) => n.to_string(),
                None => "nil".to_string(),
            },
        }
    }

    /// The capacity hint: literals exact, interpolations
    /// at their estimated widest.
    pub fn estimated_capacity8(&self) -> usize {
        self.segments.iter().map(Self::estimate_segment).sum()
    }

    /// Build the string. Growth events count how often the
    /// running length passed the running capacity (which
    /// starts at the estimate and doubles), the model's
    /// record of buffer reallocations.
    pub fn build8(&self) -> (String, CapacityReport8) {
        let estimated = self.estimated_capacity8();
        let mut out = String::new();
        let mut capacity = estimated;
        let mut growth_events = 0;
        for segment in &self.segments {
            let rendered = Self::render_segment(segment);
            if out.len() + rendered.len() > capacity {
                growth_events += 1;
                capacity = (out.len() + rendered.len()).max(capacity * 2).max(1);
            }
            out.push_str(&rendered);
        }
        (
            out.clone(),
            CapacityReport8 {
                estimated,
                actual: out.len(),
                growth_events,
            },
        )
    }
}

impl Default for Interpolation8 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iterator_desc() -> ProtocolDesc8 {
        ProtocolDesc8 {
            name: "IteratorProtocol".to_string(),
            requirements: vec![
                Requirement8::AssociatedType {
                    name: "Element".to_string(),
                },
                Requirement8::AssociatedConformance {
                    assoc_type: "Element".to_string(),
                    protocol: "Equatable".to_string(),
                },
                Requirement8::Method {
                    name: "next()".to_string(),
                },
                Requirement8::Method {
                    name: "underestimatedCount".to_string(),
                },
            ],
        }
    }

    fn full_provided() -> PwtProvided8 {
        let mut provided = PwtProvided8::default();
        provided.assoc_types.insert("Element".to_string(), 0xE1);
        provided.assoc_confs.insert(
            ("Element".to_string(), "Equatable".to_string()),
            0xE2,
        );
        provided.methods.insert("next()".to_string(), 0x1000);
        provided
            .methods
            .insert("underestimatedCount".to_string(), 0x1008);
        provided
    }

    #[test]
    fn pwt_layout_groups_witnesses_after_descriptor() {
        let desc = iterator_desc();
        let layout = pwt_layout8(&desc);
        assert_eq!(layout.assoc_type_base, 1);
        assert_eq!(layout.assoc_conf_base, 2);
        assert_eq!(layout.method_base, 3);
        assert_eq!(layout.word_count, 5);
        let pwt = build_pwt8(&desc, 0xD0, &full_provided()).unwrap();
        assert_eq!(pwt.words, vec![0xD0, 0xE1, 0xE2, 0x1000, 0x1008]);
        assert_eq!(pwt.witness8(0).unwrap(), (1, 0xE1));
        assert_eq!(pwt.witness8(2).unwrap(), (3, 0x1000));
        assert_eq!(pwt.method_witness8("next()"), Some(0x1000));
        assert_eq!(pwt.assoc_type8("Element"), Some(0xE1));
        assert_eq!(pwt.assoc_conf8("Element", "Equatable"), Some(0xE2));
        assert_eq!(pwt.assoc_conf8("Element", "Hashable"), None);
        assert_eq!(pwt.witness8(4), Err(PwtError8::UnknownRequirement(4)));
    }

    #[test]
    fn pwt_missing_witnesses_named_and_unmet_listed() {
        let desc = iterator_desc();
        let mut provided = full_provided();
        provided.methods.remove("next()");
        assert_eq!(
            build_pwt8(&desc, 0xD0, &provided),
            Err(PwtError8::MissingMethod("next()".to_string()))
        );
        provided.assoc_types.clear();
        provided.assoc_confs.clear();
        assert_eq!(
            unmet_requirements8(&desc, &provided),
            vec![
                "type Element".to_string(),
                "Element: Equatable".to_string(),
                "method next()".to_string()
            ]
        );
        assert_eq!(
            build_pwt8(&desc, 0xD0, &provided),
            Err(PwtError8::MissingAssociatedType("Element".to_string()))
        );
    }

    #[test]
    fn pwt_declaration_order_within_groups() {
        // Methods declared before an associated type still
        // land after the type witnesses: groups, not
        // declaration order, decide the offsets.
        let desc = ProtocolDesc8 {
            name: "Mixed".to_string(),
            requirements: vec![
                Requirement8::Method {
                    name: "a()".to_string(),
                },
                Requirement8::AssociatedType {
                    name: "T".to_string(),
                },
                Requirement8::Method {
                    name: "b()".to_string(),
                },
            ],
        };
        let mut provided = PwtProvided8::default();
        provided.assoc_types.insert("T".to_string(), 0x7);
        provided.methods.insert("a()".to_string(), 0xA);
        provided.methods.insert("b()".to_string(), 0xB);
        let pwt = build_pwt8(&desc, 0xD, &provided).unwrap();
        assert_eq!(pwt.words, vec![0xD, 0x7, 0xA, 0xB]);
        assert_eq!(pwt.witness8(0).unwrap(), (2, 0xA));
        assert_eq!(pwt.witness8(1).unwrap(), (1, 0x7));
        assert_eq!(pwt.witness8(2).unwrap(), (3, 0xB));
    }

    fn witness(size: u64, alignment: u32) -> ValueWitnessTable {
        ValueWitnessTable {
            size,
            stride: size,
            alignment,
            flags: 0,
            extra_inhabitant_count: 0,
        }
    }

    #[test]
    fn existential_small_value_promotes_inline() {
        let mut ledger = BoxLedger8::new();
        let layout = ExistentialLayout8 {
            witness: witness(16, 8),
            is_class_ref: false,
            protocol_count: 2,
        };
        assert!(layout.fits_inline8());
        assert_eq!(layout.container_words8(), 6);
        let bytes: Vec<u8> = (0..16u8).collect();
        let container =
            Existential8::promote8(&mut ledger, layout, 0xAA, vec![0x1, 0x2], &bytes)
                .unwrap();
        assert!(container.is_inline8());
        assert_eq!(container.project8(), Projection8::Inline);
        assert_eq!(container.value_bytes8(&ledger), bytes);
        assert_eq!(ledger.live_boxes(), 0);
        // Copy is independent: destroying the copy leaves
        // the original's bytes intact.
        let mut copy = container.copy8(&mut ledger);
        copy.destroy8(&mut ledger);
        assert_eq!(container.value_bytes8(&ledger), bytes);
        // Witness count mismatch is refused.
        assert!(Existential8::promote8(&mut ledger, layout, 0xAA, vec![0x1], &bytes)
            .is_err());
    }

    #[test]
    fn existential_large_value_boxes_and_copies_by_value() {
        let mut ledger = BoxLedger8::new();
        let layout = ExistentialLayout8 {
            witness: witness(40, 8),
            is_class_ref: false,
            protocol_count: 1,
        };
        assert!(!layout.fits_inline8());
        let bytes: Vec<u8> = (0..40u8).collect();
        let mut container =
            Existential8::promote8(&mut ledger, layout, 0xAA, vec![0x9], &bytes).unwrap();
        let Projection8::Boxed(box_id) = container.project8() else {
            panic!("expected boxed storage");
        };
        assert_eq!(ledger.refcount(box_id), Some(1));
        let mut copy = container.copy8(&mut ledger);
        let Projection8::Boxed(copy_box) = copy.project8() else {
            panic!("expected boxed copy");
        };
        assert_ne!(copy_box, box_id);
        assert_eq!(copy.value_bytes8(&ledger), bytes);
        container.destroy8(&mut ledger);
        assert_eq!(ledger.refcount(box_id), None);
        assert_eq!(copy.value_bytes8(&ledger), bytes);
        copy.destroy8(&mut ledger);
        copy.destroy8(&mut ledger);
        assert_eq!(ledger.live_boxes(), 0);
        assert_eq!(ledger.deallocated, 2);
    }

    #[test]
    fn existential_class_ref_retains_and_optional_spends_metadata() {
        let mut ledger = BoxLedger8::new();
        // Seed the ledger with an object box to retain.
        let object = ledger.alloc(vec![1, 2, 3]);
        let layout = ExistentialLayout8 {
            witness: witness(8, 8),
            is_class_ref: true,
            protocol_count: 1,
        };
        let bytes = object.to_le_bytes();
        let mut container =
            Existential8::promote8(&mut ledger, layout, 0xC, vec![0x5], &bytes).unwrap();
        assert_eq!(ledger.refcount(object), Some(2));
        let copy = container.copy8(&mut ledger);
        assert_eq!(ledger.refcount(object), Some(3));
        container.destroy8(&mut ledger);
        assert_eq!(ledger.refcount(object), Some(2));
        // Optional: none is the null metadata word at the
        // same width.
        let none = OptionalExistential8::none8(1);
        assert!(none.is_none8());
        assert_eq!(none.metadata_word8(), 0);
        assert_eq!(none.container_words8(), layout.container_words8());
        let some = OptionalExistential8::some8(copy);
        assert_eq!(some.metadata_word8(), 0xC);
        assert_eq!(some.container_words8(), layout.container_words8());
    }

    #[test]
    fn actor_reentrancy_interleaves_at_await() {
        let mut actor = Actor8::new();
        actor.submit8(
            1,
            vec![
                ActorStep8::Work(10),
                ActorStep8::Await(42),
                ActorStep8::Work(5),
            ],
        );
        actor.submit8(2, vec![ActorStep8::Work(3)]);
        actor.run8(10);
        // Job 2 ran while job 1 was suspended.
        assert_eq!(actor.job_state8(2), Some(ActorJobState8::Done));
        assert_eq!(actor.job_state8(1), Some(ActorJobState8::Suspended(42)));
        assert_eq!(actor.resume8(42), 1);
        actor.run8(10);
        assert!(actor.all_done8());
        assert_eq!(actor.stats().work_units, 18);
        assert_eq!(actor.stats().suspensions, 1);
        // Job 1's second work step ran after job 2 worked:
        // one reentrant interleaving.
        assert_eq!(actor.stats().reentrant_interleavings, 1);
        let worked: Vec<u64> = actor
            .journal8()
            .iter()
            .filter_map(|e| match e {
                ActorEvent8::Worked { job, .. } => Some(*job),
                _ => None,
            })
            .collect();
        assert_eq!(worked, vec![1, 2, 1]);
    }

    #[test]
    fn actor_hop_off_requeues_behind_waiting_jobs() {
        let mut actor = Actor8::new();
        actor.submit8(
            1,
            vec![
                ActorStep8::Work(1),
                ActorStep8::HopOff(100),
                ActorStep8::Work(2),
            ],
        );
        actor.submit8(2, vec![ActorStep8::Work(4)]);
        actor.run8(10);
        assert!(actor.all_done8());
        assert_eq!(actor.stats().hops_off, 1);
        assert_eq!(actor.stats().off_actor_units, 100);
        assert_eq!(actor.stats().work_units, 7);
        // Job 2 worked between job 1's two isolated steps.
        let worked: Vec<u64> = actor
            .journal8()
            .iter()
            .filter_map(|e| match e {
                ActorEvent8::Worked { job, .. } => Some(*job),
                _ => None,
            })
            .collect();
        assert_eq!(worked, vec![1, 2, 1]);
        assert_eq!(actor.stats().reentrant_interleavings, 1);
        assert_eq!(actor.stats().completed, 2);
    }

    #[test]
    fn actor_fifo_without_suspension_never_interleaves() {
        let mut actor = Actor8::new();
        actor.submit8(1, vec![ActorStep8::Work(1), ActorStep8::Work(1)]);
        actor.submit8(2, vec![ActorStep8::Work(1)]);
        let turns = actor.run8(10);
        assert_eq!(turns, 2);
        assert_eq!(actor.stats().reentrant_interleavings, 0);
        assert_eq!(actor.resume8(99), 0);
    }

    #[test]
    fn format_int_radix_sign_and_padding() {
        assert_eq!(format_int8(255, IntFormat8::default()), "255");
        assert_eq!(
            format_int8(
                -255,
                IntFormat8 {
                    radix: 16,
                    ..IntFormat8::default()
                }
            ),
            "-ff"
        );
        assert_eq!(
            format_int8(
                255,
                IntFormat8 {
                    radix: 16,
                    uppercase: true,
                    width: 6,
                    pad: '0',
                }
            ),
            "0000FF"
        );
        assert_eq!(
            format_int8(
                -42,
                IntFormat8 {
                    width: 6,
                    pad: '0',
                    ..IntFormat8::default()
                }
            ),
            "-00042"
        );
        assert_eq!(
            format_int8(
                7,
                IntFormat8 {
                    width: 4,
                    pad: ' ',
                    ..IntFormat8::default()
                }
            ),
            "   7"
        );
        assert_eq!(
            format_int8(
                5,
                IntFormat8 {
                    radix: 2,
                    ..IntFormat8::default()
                }
            ),
            "101"
        );
        assert_eq!(format_int8(0, IntFormat8::default()), "0");
        assert_eq!(format_int8(i64::MIN, IntFormat8::default()), "-9223372036854775808");
    }

    #[test]
    fn interpolation_builds_with_capacity_report() {
        let mut interp = Interpolation8::new();
        interp.append_literal8("user ");
        interp.append_int8(42, IntFormat8::default());
        interp.append_literal8(" score ");
        interp.append_float8(3.14159, 2);
        interp.append_literal8(" ok=");
        interp.append_bool8(true);
        interp.append_literal8(" nick=");
        interp.append_optional_int8(None);
        let (text, report) = interp.build8();
        assert_eq!(text, "user 42 score 3.14 ok=true nick=nil");
        assert_eq!(report.actual, text.len());
        assert!(report.estimated >= report.actual);
        assert_eq!(report.growth_events, 0);
        assert_eq!(interp.segment_count8(), 8);
    }

    #[test]
    fn interpolation_growth_when_estimate_is_exceeded() {
        let mut interp = Interpolation8::new();
        // A float with precision 2 estimates 10 bytes; a
        // huge integer part renders wider.
        interp.append_float8(123456789012345.0, 2);
        let (text, report) = interp.build8();
        assert_eq!(text, "123456789012345.00");
        assert_eq!(report.estimated, 10);
        assert_eq!(report.actual, 18);
        assert_eq!(report.growth_events, 1);
    }
}
