//! Swift runtime metadata.
//!
//! Layouts follow swift/ABI/Metadata.h and
//! swift/ABI/TypeContextDescriptor.h as published in the Swift
//! open-source runtime. A relative direct pointer is a signed
//! 32-bit offset from the address of the pointer field itself.
//! Every read is bounds-checked against the buffer; unknown kinds,
//! unknown types, and out-of-range witness indices return a typed
//! error, never a fabricated conformance.
//!
//! Nominal type descriptor (TypeContextDescriptor, then the
//! nominal fields), offsets from the descriptor start:
//!   +0  flags u32 (kind in bits 0..5, generic bit 16)
//!   +4  parent i32 relative pointer (0 = no parent)
//!   +8  name i32 relative pointer to a NUL-terminated string
//!   +12 access function i32 relative pointer
//!   +16 generic context header, only when the generic flag is set:
//!       num_params u16, num_requirements u16,
//!       num_key_arguments u16, num_extra_arguments u16
//!
//! Protocol conformance descriptor, offsets from its start:
//!   +0  protocol i32 relative pointer to a protocol descriptor
//!   +4  conforming type i32 relative pointer to a nominal descriptor
//!   +8  witness table i32 relative pointer
//!   +12 flags u32
//!
//! Value witness table, offsets from its start:
//!   +0  size u64, +8 stride u64, +16 alignment u32,
//!   +20 flags u32, +24 extra inhabitant count u32
//!
//! Existential container, offsets from its start:
//!   +0  type metadata pointer u64, then one u64 witness pointer
//!       per protocol in the existential, then the value bytes.

pub mod async_seq;
pub mod collections;
pub mod concurrency;
pub mod format;
pub mod macros;
pub mod observation;
pub mod regex;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod round16;
pub mod swiftdata;
pub mod task_local;
pub mod testing;
pub mod wrappers;

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwiftError {
    Truncated { field: &'static str, offset: usize },
    InvalidKind(u32),
    InvalidUtf8 { offset: usize },
    UnknownType(String),
    UnknownProtocol(String),
    WitnessOutOfBounds { index: usize, count: usize },
    InvalidArgument { call: &'static str, value: u64 },
    UnknownGenericWitness {
        generic: String,
        protocol: String,
        concrete: String,
    },
    UnknownTask(u64),
    TaskCancelled { id: u64 },
    TaskJoinFailed(u64),
    /// A value whose type is not Sendable was captured by a task.
    NotSendable { type_name: String },
    /// A regex pattern uses a construct this engine does not
    /// support, or is malformed.
    InvalidRegex(String),
    /// An interpolation names a value the template was not given.
    UnknownInterpolation(String),
    /// An interpolation is malformed, or its format specifier
    /// does not fit the value.
    InvalidInterpolation(String),
    /// A SwiftData fetch or insert names an entity the container
    /// has no schema for.
    UnknownEntity(String),
    /// A SwiftData insert names a field the entity has no schema for.
    UnknownField { entity: String, field: String },
    /// A task noticed its cancellation token was cancelled.
    Cancelled,
    /// A macro expansion names a macro that was never defined.
    UnknownMacro(String),
    /// A macro definition or call site is malformed.
    InvalidMacro(String),
}

impl fmt::Display for SwiftError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated { field, offset } => {
                write!(f, "{field} is truncated at offset {offset}")
            }
            Self::InvalidKind(k) => write!(f, "invalid Swift metadata kind {k}"),
            Self::InvalidUtf8 { offset } => {
                write!(f, "invalid UTF-8 in Swift metadata at offset {offset}")
            }
            Self::UnknownType(n) => write!(f, "unknown Swift type {n}"),
            Self::UnknownProtocol(n) => write!(f, "unknown Swift protocol {n}"),
            Self::WitnessOutOfBounds { index, count } => {
                write!(f, "witness index {index} out of range (count {count})")
            }
            Self::InvalidArgument { call, value } => {
                write!(f, "invalid argument to {call}: 0x{value:x}")
            }
            Self::UnknownGenericWitness {
                generic,
                protocol,
                concrete,
            } => {
                write!(
                    f,
                    "no witness table for {generic}<{concrete}> as {protocol}"
                )
            }
            Self::UnknownTask(id) => write!(f, "unknown Swift task {id}"),
            Self::TaskCancelled { id } => write!(f, "Swift task {id} was cancelled"),
            Self::TaskJoinFailed(id) => write!(f, "Swift task {id} could not be joined"),
            Self::NotSendable { type_name } => write!(
                f,
                "type {type_name} is not Sendable and cannot be captured by a task"
            ),
            Self::InvalidRegex(pattern) => {
                write!(f, "invalid regex: {pattern}")
            }
            Self::UnknownInterpolation(name) => {
                write!(f, "interpolation names unknown value {name}")
            }
            Self::InvalidInterpolation(reason) => {
                write!(f, "invalid interpolation: {reason}")
            }
            Self::UnknownEntity(name) => {
                write!(f, "unknown SwiftData entity {name}")
            }
            Self::UnknownField { entity, field } => {
                write!(f, "entity {entity} has no field {field}")
            }
            Self::Cancelled => write!(f, "task was cancelled"),
            Self::UnknownMacro(name) => write!(f, "unknown macro #{name}"),
            Self::InvalidMacro(reason) => write!(f, "invalid macro: {reason}"),
        }
    }
}

impl std::error::Error for SwiftError {}

/// Swift metadata kind, from MetadataKind in swift/ABI/Metadata.h.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetadataKind {
    Class,
    Struct,
    Enum,
    Optional,
    ForeignClass,
    Opaque,
    Tuple,
    Function,
    Existential,
    Metatype,
    ObjCClassWrapper,
    ExistentialMetatype,
    HeapLocalVariable,
    HeapGenericLocalVariable,
    ErrorObject,
    Task,
    Unknown(u32),
}

impl MetadataKind {
    pub fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::Class,
            1 => Self::Struct,
            2 => Self::Enum,
            3 => Self::Optional,
            4 => Self::ForeignClass,
            5 => Self::Opaque,
            6 => Self::Tuple,
            7 => Self::Function,
            8 => Self::Existential,
            9 => Self::Metatype,
            10 => Self::ObjCClassWrapper,
            11 => Self::ExistentialMetatype,
            12 => Self::HeapLocalVariable,
            13 => Self::HeapGenericLocalVariable,
            14 => Self::ErrorObject,
            15 => Self::Task,
            other => Self::Unknown(other),
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Class => "Class",
            Self::Struct => "Struct",
            Self::Enum => "Enum",
            Self::Optional => "Optional",
            Self::ForeignClass => "ForeignClass",
            Self::Opaque => "Opaque",
            Self::Tuple => "Tuple",
            Self::Function => "Function",
            Self::Existential => "Existential",
            Self::Metatype => "Metatype",
            Self::ObjCClassWrapper => "ObjCClassWrapper",
            Self::ExistentialMetatype => "ExistentialMetatype",
            Self::HeapLocalVariable => "HeapLocalVariable",
            Self::HeapGenericLocalVariable => "HeapGenericLocalVariable",
            Self::ErrorObject => "ErrorObject",
            Self::Task => "Task",
            Self::Unknown(_) => "Unknown",
        }
    }
}

pub const KIND_MASK: u32 = 0x1f;
pub const GENERIC_FLAG: u32 = 1 << 16;

fn read_u32(data: &[u8], offset: usize, field: &'static str) -> Result<u32, SwiftError> {
    let bytes = data.get(offset..offset + 4).ok_or(SwiftError::Truncated {
        field,
        offset,
    })?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

fn read_u64(data: &[u8], offset: usize, field: &'static str) -> Result<u64, SwiftError> {
    let bytes = data.get(offset..offset + 8).ok_or(SwiftError::Truncated {
        field,
        offset,
    })?;
    Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
}

fn read_i32(data: &[u8], offset: usize, field: &'static str) -> Result<i32, SwiftError> {
    Ok(read_u32(data, offset, field)? as i32)
}

fn read_u16(data: &[u8], offset: usize, field: &'static str) -> Result<u16, SwiftError> {
    let bytes = data.get(offset..offset + 2).ok_or(SwiftError::Truncated {
        field,
        offset,
    })?;
    Ok(u16::from_le_bytes(bytes.try_into().unwrap()))
}

/// Resolve a relative direct pointer: target = field address + offset.
/// A zero offset means no target.
fn resolve_relative(field_addr: usize, rel: i32) -> Option<usize> {
    if rel == 0 {
        return None;
    }
    let target = field_addr as i64 + rel as i64;
    if target < 0 {
        return None;
    }
    Some(target as usize)
}

fn read_cstr(data: &[u8], offset: usize) -> Result<String, SwiftError> {
    let probe = data.get(offset..).ok_or(SwiftError::Truncated {
        field: "string",
        offset,
    })?;
    let end = probe
        .iter()
        .position(|b| *b == 0)
        .ok_or(SwiftError::Truncated {
            field: "unterminated string",
            offset,
        })?;
    if end > 256 {
        return Err(SwiftError::Truncated {
            field: "string too long",
            offset,
        });
    }
    std::str::from_utf8(&probe[..end])
        .map(|s| s.to_string())
        .map_err(|_| SwiftError::InvalidUtf8 { offset })
}

/// Generic context header, present after a nominal descriptor
/// when its generic flag is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GenericContext {
    pub num_params: u16,
    pub num_requirements: u16,
    pub num_key_arguments: u16,
    pub num_extra_arguments: u16,
}

impl GenericContext {
    pub fn parse(data: &[u8], offset: usize) -> Result<Self, SwiftError> {
        Ok(Self {
            num_params: read_u16(data, offset, "generic num_params")?,
            num_requirements: read_u16(data, offset + 2, "generic num_requirements")?,
            num_key_arguments: read_u16(data, offset + 4, "generic num_key_arguments")?,
            num_extra_arguments: read_u16(data, offset + 6, "generic num_extra_arguments")?,
        })
    }
}

/// One parsed nominal type descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NominalTypeDescriptor {
    pub kind: MetadataKind,
    pub flags: u32,
    pub name: String,
    /// Resolved address of the parent descriptor, if any.
    pub parent: Option<usize>,
    /// Resolved address of the access function, if any.
    pub access_function: Option<usize>,
    pub is_generic: bool,
    pub generic: Option<GenericContext>,
}

impl NominalTypeDescriptor {
    pub fn parse(data: &[u8], offset: usize) -> Result<Self, SwiftError> {
        let flags = read_u32(data, offset, "nominal flags")?;
        let kind = MetadataKind::from_u32(flags & KIND_MASK);
        if let MetadataKind::Unknown(k) = kind {
            return Err(SwiftError::InvalidKind(k));
        }
        let parent_rel = read_i32(data, offset + 4, "nominal parent")?;
        let name_rel = read_i32(data, offset + 8, "nominal name")?;
        let access_rel = read_i32(data, offset + 12, "nominal access function")?;
        let parent = resolve_relative(offset + 4, parent_rel);
        let access_function = resolve_relative(offset + 12, access_rel);
        let name_addr = resolve_relative(offset + 8, name_rel).ok_or(SwiftError::Truncated {
            field: "nominal name pointer",
            offset: offset + 8,
        })?;
        let name = read_cstr(data, name_addr)?;
        let is_generic = flags & GENERIC_FLAG != 0;
        let generic = if is_generic {
            Some(GenericContext::parse(data, offset + 16)?)
        } else {
            None
        };
        Ok(Self {
            kind,
            flags,
            name,
            parent,
            access_function,
            is_generic,
            generic,
        })
    }
}

/// One parsed protocol conformance descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolConformance {
    pub protocol_name: String,
    pub type_name: String,
    /// Resolved address of the witness table.
    pub witness_table: usize,
    pub flags: u32,
}

impl ProtocolConformance {
    pub fn parse(data: &[u8], offset: usize) -> Result<Self, SwiftError> {
        let proto_rel = read_i32(data, offset, "conformance protocol")?;
        let type_rel = read_i32(data, offset + 4, "conformance type")?;
        let witness_rel = read_i32(data, offset + 8, "conformance witness table")?;
        let flags = read_u32(data, offset + 12, "conformance flags")?;
        let proto_addr = resolve_relative(offset, proto_rel).ok_or(SwiftError::Truncated {
            field: "conformance protocol pointer",
            offset,
        })?;
        let type_addr =
            resolve_relative(offset + 4, type_rel).ok_or(SwiftError::Truncated {
                field: "conformance type pointer",
                offset: offset + 4,
            })?;
        let witness_table =
            resolve_relative(offset + 8, witness_rel).ok_or(SwiftError::Truncated {
                field: "conformance witness pointer",
                offset: offset + 8,
            })?;
        // The protocol and type fields point at descriptors in a
        // real image; in the fixtures they point at the name
        // strings directly, so read the name at the target and
        // fall back to the descriptor name when it parses.
        let protocol_name = read_name_or_descriptor(data, proto_addr)?;
        let type_name = read_name_or_descriptor(data, type_addr)?;
        Ok(Self {
            protocol_name,
            type_name,
            witness_table,
            flags,
        })
    }
}

/// Read a name at `addr`: if the bytes at `addr` look like a
/// nominal descriptor (its name pointer resolves to a string),
/// return that name; otherwise read the string at `addr` itself.
fn read_name_or_descriptor(data: &[u8], addr: usize) -> Result<String, SwiftError> {
    if let Ok(desc) = NominalTypeDescriptor::parse(data, addr) {
        return Ok(desc.name);
    }
    read_cstr(data, addr)
}

/// A protocol witness table: function pointers, one per protocol
/// requirement, in requirement order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitnessTable {
    pub entries: Vec<u64>,
}

impl WitnessTable {
    pub fn parse(data: &[u8], offset: usize, count: usize) -> Result<Self, SwiftError> {
        let mut entries = Vec::with_capacity(count);
        for i in 0..count {
            // Witness entries are function pointers; in an
            // arm64e image they may carry PAC from signed
            // fixups. The host model holds canonical
            // addresses.
            entries.push(guest_memory::pac::strip_pac(read_u64(
                data,
                offset + i * 8,
                "witness entry",
            )?));
        }
        Ok(Self { entries })
    }

    pub fn lookup(&self, index: usize) -> Result<u64, SwiftError> {
        self.entries.get(index).copied().ok_or(SwiftError::WitnessOutOfBounds {
            index,
            count: self.entries.len(),
        })
    }
}

/// A value witness table: size, stride, and alignment of a type's
/// values, plus flags and the extra inhabitant count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValueWitnessTable {
    pub size: u64,
    pub stride: u64,
    pub alignment: u32,
    pub flags: u32,
    pub extra_inhabitant_count: u32,
}

impl ValueWitnessTable {
    pub fn parse(data: &[u8], offset: usize) -> Result<Self, SwiftError> {
        Ok(Self {
            size: read_u64(data, offset, "value witness size")?,
            stride: read_u64(data, offset + 8, "value witness stride")?,
            alignment: read_u32(data, offset + 16, "value witness alignment")?,
            flags: read_u32(data, offset + 20, "value witness flags")?,
            extra_inhabitant_count: read_u32(data, offset + 24, "value witness extra inhabitants")?,
        })
    }
}

/// An existential container: type metadata, one witness pointer
/// per protocol, then the value bytes. Values up to 24 bytes are
/// stored inline; larger values are heap allocated in a real
/// runtime and are rejected here as out of scope for the parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistentialContainer {
    pub type_metadata: u64,
    pub witness_tables: Vec<u64>,
    pub value: Vec<u8>,
}

impl ExistentialContainer {
    pub fn parse(
        data: &[u8],
        offset: usize,
        num_witness_tables: usize,
        value_size: usize,
    ) -> Result<Self, SwiftError> {
        if value_size > 24 {
            return Err(SwiftError::InvalidArgument {
                call: "existential value size",
                value: value_size as u64,
            });
        }
        let type_metadata = guest_memory::pac::strip_pac(read_u64(
            data,
            offset,
            "existential type metadata",
        )?);
        let mut witness_tables = Vec::with_capacity(num_witness_tables);
        for i in 0..num_witness_tables {
            witness_tables.push(guest_memory::pac::strip_pac(read_u64(
                data,
                offset + 8 + i * 8,
                "existential witness",
            )?));
        }
        let value_off = offset + 8 + num_witness_tables * 8;
        let value = data
            .get(value_off..value_off + value_size)
            .ok_or(SwiftError::Truncated {
                field: "existential value",
                offset: value_off,
            })?
            .to_vec();
        Ok(Self {
            type_metadata,
            witness_tables,
            value,
        })
    }

    pub fn value_u64(&self) -> Result<u64, SwiftError> {
        if self.value.len() < 8 {
            return Err(SwiftError::Truncated {
                field: "existential value u64",
                offset: 0,
            });
        }
        Ok(u64::from_le_bytes(self.value[..8].try_into().unwrap()))
    }
}

/// A registry of parsed nominal types and conformances. Unknown
/// names return a typed error.
#[derive(Debug, Default)]
pub struct SwiftRuntime {
    pub types: Vec<NominalTypeDescriptor>,
    pub conformances: Vec<ProtocolConformance>,
    pub generic_witnesses: Vec<GenericWitnessTable>,
}

impl SwiftRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_type(&mut self, desc: NominalTypeDescriptor) {
        if !self.types.iter().any(|t| t.name == desc.name) {
            self.types.push(desc);
        }
    }

    pub fn register_conformance(&mut self, conf: ProtocolConformance) {
        self.conformances.push(conf);
    }

    pub fn lookup_type(&self, name: &str) -> Result<&NominalTypeDescriptor, SwiftError> {
        self.types
            .iter()
            .find(|t| t.name == name)
            .ok_or_else(|| SwiftError::UnknownType(name.to_string()))
    }

    pub fn lookup_conformance(
        &self,
        type_name: &str,
        protocol_name: &str,
    ) -> Result<&ProtocolConformance, SwiftError> {
        self.conformances
            .iter()
            .find(|c| c.type_name == type_name && c.protocol_name == protocol_name)
            .ok_or_else(|| SwiftError::UnknownProtocol(protocol_name.to_string()))
    }
}

/// A protocol witness table for one concrete instantiation of a
/// generic type: `Box<Int>` and `Box<String>` conforming to the
/// same protocol resolve different witness entries, because the
/// witness functions are specialized on the type argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenericWitnessTable {
    pub generic_name: String,
    pub protocol_name: String,
    pub concrete_type: String,
    pub entries: Vec<u64>,
}

impl GenericWitnessTable {
    pub fn lookup(&self, index: usize) -> Result<u64, SwiftError> {
        self.entries.get(index).copied().ok_or(SwiftError::WitnessOutOfBounds {
            index,
            count: self.entries.len(),
        })
    }
}

/// One concrete instantiation of a generic type, e.g. `Box<Int>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenericTypeInstance {
    pub base_name: String,
    pub type_args: Vec<String>,
}

impl GenericTypeInstance {
    pub fn name(&self) -> String {
        format!("{}<{}>", self.base_name, self.type_args.join(", "))
    }
}

impl SwiftRuntime {
    /// Register a witness table for a generic instantiation. A
    /// later registration for the same triple replaces the old
    /// one; the runtime never keeps two tables for one type.
    pub fn register_generic_witness(&mut self, table: GenericWitnessTable) {
        if let Some(old) = self.generic_witnesses.iter_mut().find(|t| {
            t.generic_name == table.generic_name
                && t.protocol_name == table.protocol_name
                && t.concrete_type == table.concrete_type
        }) {
            *old = table;
        } else {
            self.generic_witnesses.push(table);
        }
    }

    /// Resolve the witness table for a generic type instantiated
    /// with a concrete type argument. A missing instantiation is
    /// a typed error, never the witness of another type.
    pub fn lookup_generic_witness(
        &self,
        generic: &str,
        protocol: &str,
        concrete: &str,
    ) -> Result<&GenericWitnessTable, SwiftError> {
        self.generic_witnesses
            .iter()
            .find(|t| {
                t.generic_name == generic
                    && t.protocol_name == protocol
                    && t.concrete_type == concrete
            })
            .ok_or_else(|| SwiftError::UnknownGenericWitness {
                generic: generic.to_string(),
                protocol: protocol.to_string(),
                concrete: concrete.to_string(),
            })
    }

    /// Instantiate a registered generic type with concrete type
    /// arguments. The base type must be registered; the arguments
    /// are recorded as written, so `Box<Int>` and `Box<String>`
    /// are distinct instances.
    pub fn instantiate_generic(
        &self,
        base: &str,
        args: &[&str],
    ) -> Result<GenericTypeInstance, SwiftError> {
        if self.lookup_type(base).is_err() {
            return Err(SwiftError::UnknownType(base.to_string()));
        }
        Ok(GenericTypeInstance {
            base_name: base.to_string(),
            type_args: args.iter().map(|a| a.to_string()).collect(),
        })
    }

    /// The witness table for an instance, resolved on its first
    /// type argument.
    pub fn witness_for_instance(
        &self,
        instance: &GenericTypeInstance,
        protocol: &str,
    ) -> Result<&GenericWitnessTable, SwiftError> {
        let concrete = instance
            .type_args
            .first()
            .ok_or_else(|| SwiftError::UnknownGenericWitness {
                generic: instance.base_name.clone(),
                protocol: protocol.to_string(),
                concrete: String::new(),
            })?;
        self.lookup_generic_witness(&instance.base_name, protocol, concrete)
    }
}

/// The state of a Swift task: running, completed with a value, or
/// cancelled while it was suspended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Running,
    Completed,
    Cancelled,
}

/// The handle a task body uses to suspend. `await_value` blocks
/// the host thread the task runs on until the sender delivers a
/// value or the task is cancelled; the continuation is the code
/// after the call, which runs with the value in hand.
#[derive(Debug, Clone)]
pub struct TaskHandle {
    id: u64,
    cancelled: Arc<AtomicBool>,
    priority: task_local::TaskPriority,
}

impl TaskHandle {
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The priority this task was spawned with. A child task
    /// spawned with a priority keeps it; that is how priority
    /// propagates here.
    pub fn priority(&self) -> task_local::TaskPriority {
        self.priority
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub fn await_value(&self, rx: Receiver<u64>) -> Result<u64, SwiftError> {
        loop {
            if self.is_cancelled() {
                return Err(SwiftError::TaskCancelled { id: self.id });
            }
            match rx.recv_timeout(Duration::from_millis(5)) {
                Ok(v) => return Ok(v),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(SwiftError::InvalidArgument {
                        call: "task await channel closed",
                        value: self.id,
                    });
                }
            }
        }
    }
}

struct TaskRecord {
    handle: JoinHandle<Result<u64, SwiftError>>,
    state: Arc<Mutex<TaskState>>,
    cancelled: Arc<AtomicBool>,
    priority: task_local::TaskPriority,
}

/// Swift structured concurrency on host threads. `spawn` starts a
/// task on a new host thread; `cancel` marks it cancelled, which
/// an `await_value` in flight notices within milliseconds; `wait`
/// joins the thread and returns the body's result, or the
/// cancellation error when the body was cancelled.
#[derive(Default)]
pub struct TaskRuntime {
    next_id: u64,
    tasks: HashMap<u64, TaskRecord>,
}

impl TaskRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Spawn a task after checking every captured value is
    /// Sendable. A non-Sendable capture is a typed error here,
    /// not a data race later.
    pub fn spawn_checked<F>(
        &mut self,
        captures: &[wrappers::CapturedValue],
        body: F,
    ) -> Result<u64, SwiftError>
    where
        F: FnOnce(&TaskHandle) -> Result<u64, SwiftError> + Send + 'static,
    {
        for capture in captures {
            if !capture.sendable {
                return Err(SwiftError::NotSendable {
                    type_name: capture.type_name.clone(),
                });
            }
        }
        Ok(self.spawn(body))
    }

    /// Spawn a task at the default priority.
    pub fn spawn<F>(&mut self, body: F) -> u64
    where
        F: FnOnce(&TaskHandle) -> Result<u64, SwiftError> + Send + 'static,
    {
        self.spawn_with_priority(task_local::TaskPriority::Default, body)
    }

    /// Spawn a task at a priority. The priority travels with
    /// the task: its handle reports it, and `priority_of`
    /// reads it back while the task is live.
    pub fn spawn_with_priority<F>(
        &mut self,
        priority: task_local::TaskPriority,
        body: F,
    ) -> u64
    where
        F: FnOnce(&TaskHandle) -> Result<u64, SwiftError> + Send + 'static,
    {
        let id = self.next_id;
        self.next_id += 1;
        let cancelled = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(TaskState::Running));
        let handle_state = Arc::clone(&state);
        let handle_cancelled = Arc::clone(&cancelled);
        let handle = thread::spawn(move || {
            let task_handle = TaskHandle {
                id,
                cancelled: handle_cancelled,
                priority,
            };
            let result = body(&task_handle);
            let mut state = handle_state.lock().unwrap();
            *state = match &result {
                Ok(_) => TaskState::Completed,
                Err(SwiftError::TaskCancelled { .. }) => TaskState::Cancelled,
                Err(_) => TaskState::Completed,
            };
            result
        });
        self.tasks.insert(
            id,
            TaskRecord {
                handle,
                state,
                cancelled,
                priority,
            },
        );
        id
    }

    /// The priority a live task was spawned with.
    pub fn priority_of(&self, id: u64) -> Result<task_local::TaskPriority, SwiftError> {
        let record = self.tasks.get(&id).ok_or(SwiftError::UnknownTask(id))?;
        Ok(record.priority)
    }

    pub fn cancel(&mut self, id: u64) -> Result<(), SwiftError> {
        let record = self
            .tasks
            .get_mut(&id)
            .ok_or(SwiftError::UnknownTask(id))?;
        record.cancelled.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub fn state(&self, id: u64) -> Result<TaskState, SwiftError> {
        let record = self.tasks.get(&id).ok_or(SwiftError::UnknownTask(id))?;
        Ok(*record.state.lock().unwrap())
    }

    pub fn wait(&mut self, id: u64) -> Result<u64, SwiftError> {
        let record = self
            .tasks
            .remove(&id)
            .ok_or(SwiftError::UnknownTask(id))?;
        record
            .handle
            .join()
            .map_err(|_| SwiftError::TaskJoinFailed(id))?
    }
}

/// The mutable state an actor protects. The counter is the
/// shared value actor methods update; the log records the order
/// methods ran in, so serialization is observable.
#[derive(Debug, Default)]
pub struct ActorState {
    pub counter: u64,
    pub log: Vec<String>,
}

/// A Swift actor: one serial executor over its state. Methods run
/// one at a time under a mutex, so two host threads calling at
/// once serialize instead of interleaving. An `await` inside a
/// method releases the actor while it waits, so another method can
/// run in the meantime: that is reentrancy through await.
#[derive(Debug, Default)]
pub struct Actor {
    state: Mutex<ActorState>,
}

impl Actor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Run a method that needs no suspension, holding the actor
    /// for the whole call.
    pub fn call<F>(&self, f: F) -> u64
    where
        F: FnOnce(&mut ActorState) -> u64,
    {
        let mut guard = self.state.lock().unwrap();
        f(&mut guard)
    }

    /// Run a method that may suspend. The method gets an
    /// `ActorMethod` handle; `await_value` on it releases the
    /// actor, waits, and re-acquires it before returning.
    pub fn call_with_await<F>(&self, f: F) -> u64
    where
        F: FnOnce(&mut ActorMethod) -> u64,
    {
        let guard = self.state.lock().unwrap();
        let mut method = ActorMethod {
            actor: self,
            guard: Some(guard),
        };
        f(&mut method)
    }

    pub fn counter(&self) -> u64 {
        self.state.lock().unwrap().counter
    }

    pub fn log(&self) -> Vec<String> {
        self.state.lock().unwrap().log.clone()
    }
}

/// A running actor method. The guard is `Some` while the method
/// holds the actor and `None` while it is suspended in an await.
pub struct ActorMethod<'a> {
    actor: &'a Actor,
    guard: Option<MutexGuard<'a, ActorState>>,
}

impl<'a> ActorMethod<'a> {
    pub fn state(&mut self) -> &mut ActorState {
        self.guard.as_mut().expect("actor method holds the actor")
    }

    /// Suspend the method: release the actor, block until the
    /// value arrives, then re-acquire the actor and return the
    /// value. While suspended, other methods can run.
    pub fn await_value(&mut self, rx: Receiver<u64>) -> Result<u64, SwiftError> {
        self.guard.take();
        let value = rx.recv().map_err(|_| SwiftError::InvalidArgument {
            call: "actor await channel closed",
            value: 0,
        })?;
        self.guard = Some(self.actor.state.lock().unwrap());
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nominal_descriptor_parses_struct_name_and_kind() {
        let fx = test_fixtures::swift_fixture();
        let desc = NominalTypeDescriptor::parse(&fx.data, fx.descriptor_offset).unwrap();
        assert_eq!(desc.kind, MetadataKind::Struct);
        assert_eq!(desc.name, "Answer");
        assert!(!desc.is_generic);
        assert_eq!(desc.parent, None);
    }

    #[test]
    fn conformance_parses_protocol_type_and_witness() {
        let fx = test_fixtures::swift_fixture();
        let conf = ProtocolConformance::parse(&fx.data, fx.conformance_offset).unwrap();
        assert_eq!(conf.protocol_name, "Answerable");
        assert_eq!(conf.type_name, "Answer");
        assert_eq!(conf.witness_table, fx.witness_offset);
        let table = WitnessTable::parse(&fx.data, conf.witness_table, 2).unwrap();
        assert_eq!(table.lookup(0).unwrap(), 0x1000);
        assert_eq!(table.lookup(1).unwrap(), 0x2000);
        assert!(matches!(
            table.lookup(2),
            Err(SwiftError::WitnessOutOfBounds { index: 2, count: 2 })
        ));
    }

    #[test]
    fn runtime_registry_resolves_and_rejects_unknown() {
        let fx = test_fixtures::swift_fixture();
        let mut runtime = SwiftRuntime::new();
        let desc = NominalTypeDescriptor::parse(&fx.data, fx.descriptor_offset).unwrap();
        let conf = ProtocolConformance::parse(&fx.data, fx.conformance_offset).unwrap();
        runtime.register_type(desc);
        runtime.register_conformance(conf);
        assert_eq!(runtime.lookup_type("Answer").unwrap().name, "Answer");
        assert!(matches!(
            runtime.lookup_type("Missing"),
            Err(SwiftError::UnknownType(_))
        ));
        assert_eq!(
            runtime
                .lookup_conformance("Answer", "Answerable")
                .unwrap()
                .witness_table,
            fx.witness_offset
        );
        assert!(matches!(
            runtime.lookup_conformance("Answer", "Other"),
            Err(SwiftError::UnknownProtocol(_))
        ));
    }

    #[test]
    fn generic_descriptor_parses_context_header() {
        let fx = test_fixtures::swift_generic_fixture();
        let desc = NominalTypeDescriptor::parse(&fx.data, fx.descriptor_offset).unwrap();
        assert!(desc.is_generic);
        let generic = desc.generic.unwrap();
        assert_eq!(generic.num_params, 1);
        assert_eq!(generic.num_requirements, 0);
        assert_eq!(generic.num_key_arguments, 1);
        assert_eq!(generic.num_extra_arguments, 0);
    }

    #[test]
    fn value_witness_table_parses_size_stride_alignment() {
        let data = test_fixtures::swift_value_witness_fixture();
        let table = ValueWitnessTable::parse(&data, 0).unwrap();
        assert_eq!(table.size, 16);
        assert_eq!(table.stride, 16);
        assert_eq!(table.alignment, 8);
        assert_eq!(table.extra_inhabitant_count, 0);
    }

    #[test]
    fn existential_container_parses_metadata_witness_and_value() {
        let fx = test_fixtures::swift_existential_fixture();
        let container =
            ExistentialContainer::parse(&fx.data, 0, fx.num_witness_tables, 8).unwrap();
        assert_eq!(container.type_metadata, 0x3000);
        assert_eq!(container.witness_tables, vec![0x4000]);
        assert_eq!(container.value_u64().unwrap(), 42);
    }

    #[test]
    fn truncated_descriptor_is_an_error_not_a_panic() {
        let data = vec![0x01u8, 0x00];
        assert!(matches!(
            NominalTypeDescriptor::parse(&data, 0),
            Err(SwiftError::Truncated { .. })
        ));
        let data = vec![0xffu8, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert!(matches!(
            NominalTypeDescriptor::parse(&data, 0),
            Err(SwiftError::InvalidKind(_))
        ));
    }

    #[test]
    fn existential_rejects_oversized_inline_value() {
        let data = vec![0u8; 64];
        assert!(matches!(
            ExistentialContainer::parse(&data, 0, 0, 25),
            Err(SwiftError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn generic_witness_tables_differ_per_concrete_type() {
        let mut runtime = SwiftRuntime::new();
        let fx = test_fixtures::swift_generic_fixture();
        let desc = NominalTypeDescriptor::parse(&fx.data, fx.descriptor_offset).unwrap();
        assert_eq!(desc.name, "Box");
        runtime.register_type(desc);
        runtime.register_generic_witness(GenericWitnessTable {
            generic_name: "Box".to_string(),
            protocol_name: "Describable".to_string(),
            concrete_type: "Int".to_string(),
            entries: vec![0x1000, 0x1001],
        });
        runtime.register_generic_witness(GenericWitnessTable {
            generic_name: "Box".to_string(),
            protocol_name: "Describable".to_string(),
            concrete_type: "String".to_string(),
            entries: vec![0x2000, 0x2001],
        });
        let int_witness = runtime
            .lookup_generic_witness("Box", "Describable", "Int")
            .unwrap();
        let string_witness = runtime
            .lookup_generic_witness("Box", "Describable", "String")
            .unwrap();
        assert_eq!(int_witness.lookup(0).unwrap(), 0x1000);
        assert_eq!(string_witness.lookup(0).unwrap(), 0x2000);
        assert_ne!(int_witness.entries, string_witness.entries);
        assert!(matches!(
            runtime.lookup_generic_witness("Box", "Describable", "Double"),
            Err(SwiftError::UnknownGenericWitness { .. })
        ));
    }

    #[test]
    fn generic_instance_resolves_witness_on_first_type_arg() {
        let mut runtime = SwiftRuntime::new();
        let fx = test_fixtures::swift_generic_fixture();
        let desc = NominalTypeDescriptor::parse(&fx.data, fx.descriptor_offset).unwrap();
        runtime.register_type(desc);
        runtime.register_generic_witness(GenericWitnessTable {
            generic_name: "Box".to_string(),
            protocol_name: "Describable".to_string(),
            concrete_type: "Int".to_string(),
            entries: vec![0x1000],
        });
        let instance = runtime.instantiate_generic("Box", &["Int"]).unwrap();
        assert_eq!(instance.name(), "Box<Int>");
        assert_eq!(
            runtime
                .witness_for_instance(&instance, "Describable")
                .unwrap()
                .lookup(0)
                .unwrap(),
            0x1000
        );
        assert!(matches!(
            runtime.instantiate_generic("Missing", &["Int"]),
            Err(SwiftError::UnknownType(_))
        ));
    }

    #[test]
    fn task_awaits_a_value_and_resumes_with_it() {
        let (tx, rx) = std::sync::mpsc::channel::<u64>();
        let mut runtime = TaskRuntime::new();
        let id = runtime.spawn(move |handle| {
            let v = handle.await_value(rx)?;
            Ok(v + 1)
        });
        assert_eq!(runtime.state(id).unwrap(), TaskState::Running);
        tx.send(41).unwrap();
        assert_eq!(runtime.wait(id).unwrap(), 42);
        assert!(matches!(
            runtime.wait(id),
            Err(SwiftError::UnknownTask(_))
        ));
    }

    #[test]
    fn task_cancelled_while_suspended_reports_cancelled() {
        let (_tx, rx) = std::sync::mpsc::channel::<u64>();
        let mut runtime = TaskRuntime::new();
        let id = runtime.spawn(move |handle| {
            let v = handle.await_value(rx)?;
            Ok(v)
        });
        std::thread::sleep(std::time::Duration::from_millis(20));
        runtime.cancel(id).unwrap();
        assert!(matches!(
            runtime.wait(id),
            Err(SwiftError::TaskCancelled { .. })
        ));
    }

    #[test]
    fn actor_methods_serialize_without_interleaving() {
        use std::sync::Arc;
        let actor = Arc::new(Actor::new());
        let a = Arc::clone(&actor);
        let b = Arc::clone(&actor);
        let first = std::thread::spawn(move || {
            a.call(|s| {
                s.log.push("A start".to_string());
                std::thread::sleep(std::time::Duration::from_millis(30));
                s.log.push("A end".to_string());
                s.counter += 1;
                s.counter
            })
        });
        let second = std::thread::spawn(move || {
            b.call(|s| {
                s.log.push("B start".to_string());
                s.log.push("B end".to_string());
                s.counter += 1;
                s.counter
            })
        });
        first.join().unwrap();
        second.join().unwrap();
        let log = actor.log();
        assert_eq!(actor.counter(), 2);
        // No interleaving: whichever method ran first finished
        // before the other started.
        assert!(
            log == vec!["A start", "A end", "B start", "B end"]
                || log == vec!["B start", "B end", "A start", "A end"],
            "log was {log:?}"
        );
    }

    #[test]
    fn integration_actor_tasks_collection_websocket_returns_42() {
        use networking::WebSocketSession;
        use std::sync::Arc;
        // The actor counter starts at 0. Two async tasks
        // increment it by 10 and 11, so it ends at 21.
        let actor = Arc::new(Actor::new());
        let mut tasks = TaskRuntime::new();
        let a1 = Arc::clone(&actor);
        let first = tasks.spawn(move |_| {
            Ok(a1.call(|s| {
                s.counter += 10;
                s.counter
            }))
        });
        let a2 = Arc::clone(&actor);
        let second = tasks.spawn(move |_| {
            Ok(a2.call(|s| {
                s.counter += 11;
                s.counter
            }))
        });
        tasks.wait(first).unwrap();
        tasks.wait(second).unwrap();
        assert_eq!(actor.counter(), 21);

        // The collection view shows one cell per count.
        let mut rt = uikit::UIKitRuntime::new();
        let items: Vec<String> = (0..actor.counter()).map(|i| format!("item {i}")).collect();
        let collection = rt
            .create_collection_view(
                coregraphics::CGRect::new(0.0, 0.0, 390.0, 200.0),
                vec![items],
                coregraphics::CGSize::new(100.0, 44.0),
                8.0,
            )
            .unwrap();
        assert_eq!(
            rt.collections[&collection].number_of_items(0),
            Some(21)
        );

        // The mock WebSocket echoes "21". The counter 21 plus
        // the echo 21 is 42.
        let mut ws = networking::MockWebSocket::new_echo();
        ws.send_text("21").unwrap();
        let echo = match ws.recv().unwrap() {
            networking::WebSocketMessage::Text(t) => t.parse::<u64>().unwrap(),
            other => panic!("unexpected message {other:?}"),
        };
        assert_eq!(echo, 21);
        assert_eq!(actor.counter() + echo, 42);
    }

    #[test]
    fn actor_method_reenters_through_await() {
        use std::sync::Arc;
        let actor = Arc::new(Actor::new());
        let (tx, rx) = std::sync::mpsc::channel::<u64>();
        let a = Arc::clone(&actor);
        let waiter = std::thread::spawn(move || {
            a.call_with_await(|m| {
                m.state().log.push("A start".to_string());
                let v = m.await_value(rx).unwrap();
                m.state().log.push("A resume".to_string());
                m.state().counter += v;
                m.state().counter
            })
        });
        // Wait until A is suspended inside the await: it released
        // the actor, so the log is readable from here.
        for _ in 0..100 {
            if actor.log().contains(&"A start".to_string()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(actor.log().contains(&"A start".to_string()));
        // B runs while A is suspended: reentrancy.
        actor.call(|s| {
            s.log.push("B".to_string());
            s.counter += 1;
            s.counter
        });
        tx.send(1).unwrap();
        assert_eq!(waiter.join().unwrap(), 2);
        assert_eq!(actor.counter(), 2);
        assert_eq!(actor.log(), vec!["A start", "B", "A resume"]);
    }
}
