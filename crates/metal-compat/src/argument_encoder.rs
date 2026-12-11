//! `MTLArgumentEncoder` semantics: argument buffers encoded
//! from a descriptor array, the way Metal documents them.
//!
//! An argument buffer is a GPU-visible struct whose layout
//! reflection computes from the shader's argument table. This
//! module is the canonical encoder for that layout in
//! metal-compat: `MTLArgumentDescriptor` entries declare each
//! argument (index, data type, array length), the encoder
//! computes `encoded_length` and the per-index byte offsets,
//! and the `set_*` calls write GPU addresses and resource
//! handles at those offsets. An out-of-range index, a type
//! mismatch, or a tier violation is a typed refusal, never a
//! panic or a silent drop.
//!
//! Layout rules (Metal's documented argument-buffer layout on
//! 64-bit GPU address spaces):
//!
//! - A buffer argument (`Pointer`) occupies one GPU-address
//!   slot: 8 bytes holding the buffer's GPU address plus the
//!   byte offset bound with it.
//! - A physical-storage-buffer argument
//!   (`PhysicalStorageBuffer`) occupies one GPU-address
//!   slot: 8 bytes holding a real device address
//!   (`vkGetBufferDeviceAddress` plus the bound offset)
//!   that shader code dereferences through a
//!   `PhysicalStorageBuffer` pointer. It needs tier 2 and
//!   a green PSB capability gate
//!   ([`crate::driver_floor::evaluate_psb_gate`]); encoding
//!   one without either is a typed refusal. Residency
//!   follows the same `use_resource` / `use_heap` path as
//!   every other encoded buffer.
//! - A nested argument buffer occupies one GPU-address slot:
//!   8 bytes holding the nested buffer's GPU address. Nested
//!   argument buffers are a tier 2 capability.
//! - A texture or sampler argument occupies one 8-byte handle
//!   slot.
//! - Inline constant data occupies its natural size rounded up
//!   to its natural alignment, capped at 16 bytes.
//! - Arguments are laid out in index order, each slot aligned
//!   to its slot alignment (8 for resource slots); array
//!   elements are consecutive slots. The total encoded length
//!   rounds up to 16 bytes, the alignment argument buffers are
//!   allocated with.
//! - Per-stage binding limits follow the tier: tier 1 allows
//!   31 buffers, 31 textures, and 16 samplers; tier 2 raises
//!   textures to 128. Counts include array elements and, on
//!   tier 2, stay per argument buffer (nested buffers carry
//!   their own encoder).
//!
//! `Pointer` GPU addresses are synthetic: descriptor-set
//! lowering needs no real GPU virtual address space, so
//! `gpu_address` maps a buffer id into a stable synthetic
//! range and encoded bytes stay deterministic.
//! `PhysicalStorageBuffer` slots are the exception: they
//! hold real device addresses supplied at encode time
//! (`set_physical_storage_buffer`), because shader code
//! dereferences the value. The byte layout, offsets, and
//! refusal behavior are the same for both.
//!
//! Residency follows Metal's rule: encoding a resource into an
//! argument buffer does not make it resident. The command
//! encoder declares residency with `use_resource` / `use_heap`
//! (on `MTLRenderCommandEncoder` and `MTLBlitCommandEncoder`),
//! and `use_argument_buffer_resources` declares every resource
//! an encoder has bound. Declarations land on the command
//! buffer's residency set.
//!
//! Tier reporting is honest about the renderer: the device
//! reports tier 2 only when the PSB capability gate passes
//! and SPIR-V physical-storage-buffer emission is available
//! ([`reported_argument_buffers_tier`]); otherwise it stays
//! at tier 1 with the named reason. The encoder implements
//! the tier 2 layout (nested argument-buffer slots and PSB
//! pointer slots) and can be created at tier 2 explicitly,
//! but a PSB slot encodes only under a green gate.
//!
//! Oracle: `docs/reference/nullmoth-metal.md` (NullMoth's
//! shipping Metal 3 driver; translator LGPL-3.0, semantics and
//! architecture only, no code copied). Its reflection-driven
//! layout is the shape adopted here: layout comes from the
//! descriptor array, and the encoder writes into the layout
//! reflection computed.

use super::{MTLBuffer, MTLTexture};
use crate::driver_floor::PsbGateVerdict;
use std::collections::BTreeMap;
use std::fmt;

/// Argument-buffer support tier (`MTLArgumentBuffersTier`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MTLArgumentBuffersTier {
    Tier1,
    Tier2,
}

impl MTLArgumentBuffersTier {
    /// Per-stage binding limits: (buffers, textures, samplers).
    /// Counts include array elements.
    pub fn limits(&self) -> (usize, usize, usize) {
        match self {
            MTLArgumentBuffersTier::Tier1 => (31, 31, 16),
            MTLArgumentBuffersTier::Tier2 => (31, 128, 16),
        }
    }

    /// Nested argument buffers need tier 2's GPU-side pointer
    /// chasing.
    pub fn supports_nested_argument_buffers(&self) -> bool {
        matches!(self, MTLArgumentBuffersTier::Tier2)
    }

    /// Physical-storage-buffer pointer slots need tier 2's
    /// GPU-side pointer chasing (and a green PSB gate; the
    /// gate is checked separately).
    pub fn supports_physical_storage_buffers(&self) -> bool {
        matches!(self, MTLArgumentBuffersTier::Tier2)
    }
}

/// The argument-buffer tier a device reports, with the
/// reason when it is not tier 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierReport {
    pub tier: MTLArgumentBuffersTier,
    /// Why tier 2 is not reported; `None` at tier 2.
    pub reason: Option<String>,
}

/// The tier a device advertises (`argumentBuffersSupport`):
/// tier 2 only when the PSB capability gate passes and
/// SPIR-V physical-storage-buffer emission is available,
/// so encoded GPU addresses are dereferenced for real.
/// Otherwise tier 1, with every blocking cause named.
pub fn reported_argument_buffers_tier(gate: &PsbGateVerdict, psb_emission: bool) -> TierReport {
    if gate.supported() && psb_emission {
        return TierReport {
            tier: MTLArgumentBuffersTier::Tier2,
            reason: None,
        };
    }
    let mut causes = Vec::new();
    if !gate.supported() {
        causes.push(format!(
            "physical storage buffer gate missing {}",
            gate.missing_names()
        ));
    }
    if !psb_emission {
        causes.push("SPIR-V physical storage buffer emission unavailable".to_string());
    }
    TierReport {
        tier: MTLArgumentBuffersTier::Tier1,
        reason: Some(causes.join("; ")),
    }
}

impl fmt::Display for MTLArgumentBuffersTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MTLArgumentBuffersTier::Tier1 => write!(f, "tier 1"),
            MTLArgumentBuffersTier::Tier2 => write!(f, "tier 2"),
        }
    }
}

/// The data type of one argument (`MTLDataType` subset that
/// argument buffers encode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgumentDataType {
    /// A buffer pointer: one GPU-address slot.
    Pointer,
    /// A texture handle slot.
    Texture,
    /// A sampler handle slot.
    Sampler,
    /// A nested argument buffer: one GPU-address slot, tier 2.
    ArgumentBuffer,
    /// A physical-storage-buffer pointer: one 8-byte slot
    /// holding a real device address the shader
    /// dereferences. Tier 2, and only under a green PSB
    /// capability gate.
    PhysicalStorageBuffer,
    /// Inline constant data of `size` bytes (a struct member
    /// such as a float4).
    Constant { size: u32 },
}

impl ArgumentDataType {
    /// Bytes one element occupies in the encoded buffer.
    pub fn slot_size(&self) -> usize {
        match self {
            ArgumentDataType::Pointer
            | ArgumentDataType::Texture
            | ArgumentDataType::Sampler
            | ArgumentDataType::ArgumentBuffer
            | ArgumentDataType::PhysicalStorageBuffer => GPU_ADDRESS_SIZE,
            ArgumentDataType::Constant { size } => {
                align_up(*size as usize, self.alignment())
            }
        }
    }

    /// Alignment of one element in the encoded buffer.
    pub fn alignment(&self) -> usize {
        match self {
            ArgumentDataType::Pointer
            | ArgumentDataType::Texture
            | ArgumentDataType::Sampler
            | ArgumentDataType::ArgumentBuffer
            | ArgumentDataType::PhysicalStorageBuffer => GPU_ADDRESS_SIZE,
            ArgumentDataType::Constant { size } => {
                // Natural alignment, capped at 16 (a float4).
                (*size as usize).next_power_of_two().min(16).max(1)
            }
        }
    }

    fn name(&self) -> &'static str {
        match self {
            ArgumentDataType::Pointer => "buffer pointer",
            ArgumentDataType::Texture => "texture",
            ArgumentDataType::Sampler => "sampler",
            ArgumentDataType::ArgumentBuffer => "argument buffer",
            ArgumentDataType::PhysicalStorageBuffer => "physical storage buffer pointer",
            ArgumentDataType::Constant { .. } => "constant data",
        }
    }
}

/// Size of a GPU address (and of a resource handle slot).
pub const GPU_ADDRESS_SIZE: usize = 8;
/// Alignment argument buffers are allocated with; the encoded
/// length rounds up to it.
pub const ARGUMENT_BUFFER_ALIGNMENT: usize = 16;
/// Buffer offsets bound into argument buffers must be aligned
/// to this many bytes.
pub const ARGUMENT_BUFFER_OFFSET_ALIGNMENT: usize = 16;

fn align_up(value: usize, alignment: usize) -> usize {
    value.div_ceil(alignment) * alignment
}

/// The synthetic GPU address of a buffer. Deterministic per
/// buffer id so encoded bytes are stable and decodable; see
/// the module note on synthetic addresses.
pub fn gpu_address(buffer_id: u32) -> u64 {
    0x0000_0001_0000_0000 + (buffer_id as u64) * 0x1_0000
}

/// One argument declaration (`MTLArgumentDescriptor`): the
/// index reflection assigned, the data type, and how many
/// elements (1 for a non-array argument).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MTLArgumentDescriptor {
    pub index: u32,
    pub data_type: ArgumentDataType,
    pub array_length: u32,
}

impl MTLArgumentDescriptor {
    pub fn new(index: u32, data_type: ArgumentDataType) -> Self {
        Self {
            index,
            data_type,
            array_length: 1,
        }
    }

    pub fn array(index: u32, data_type: ArgumentDataType, array_length: u32) -> Self {
        Self {
            index,
            data_type,
            array_length,
        }
    }
}

/// A resource an argument buffer references, for residency
/// declarations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ArgumentResourceRef {
    Buffer { id: u32, offset: usize },
    Texture { id: u32 },
    Sampler { id: u32 },
    ArgumentBuffer { id: u32, offset: usize },
}

/// How a command encoder will use a resident resource
/// (`MTLResourceUsage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MTLResourceUsage {
    Read,
    Write,
    ReadWrite,
}

/// A typed refusal from the argument encoder. Every invalid
/// encode lands here; nothing panics and nothing is dropped
/// silently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgumentEncoderError {
    EmptyDescriptors,
    DuplicateIndex { index: u32 },
    ZeroArrayLength { index: u32 },
    ZeroConstantSize { index: u32 },
    NestedArgumentBufferOnTier1 { index: u32 },
    PhysicalStorageBufferOnTier1 { index: u32 },
    PhysicalStorageBufferUnsupported {
        index: u32,
        gate: PsbGateVerdict,
    },
    NullDeviceAddress { index: u32 },
    DeviceAddressUnaligned { address: u64 },
    DeviceAddressOverflow { index: u32 },
    TierLimitExceeded {
        kind: &'static str,
        count: usize,
        limit: usize,
        tier: MTLArgumentBuffersTier,
    },
    IndexOutOfRange { index: u32 },
    ElementOutOfRange {
        index: u32,
        element: u32,
        array_length: u32,
    },
    TypeMismatch {
        index: u32,
        expected: &'static str,
        actual: &'static str,
    },
    BufferOffsetUnaligned { offset: usize },
    BufferOffsetOutOfBounds { offset: usize, length: usize },
    DestinationTooSmall { needed: usize, available: usize },
    ConstantSizeMismatch {
        index: u32,
        expected: usize,
        actual: usize,
    },
}

impl fmt::Display for ArgumentEncoderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyDescriptors => write!(f, "argument encoder needs at least one descriptor"),
            Self::DuplicateIndex { index } => write!(f, "duplicate argument index {index}"),
            Self::ZeroArrayLength { index } => write!(f, "argument {index} has zero array length"),
            Self::ZeroConstantSize { index } => write!(f, "argument {index} has zero constant size"),
            Self::NestedArgumentBufferOnTier1 { index } => {
                write!(f, "argument {index} nests an argument buffer on tier 1")
            }
            Self::PhysicalStorageBufferOnTier1 { index } => {
                write!(
                    f,
                    "argument {index} is a physical storage buffer pointer on tier 1"
                )
            }
            Self::PhysicalStorageBufferUnsupported { index, gate } => {
                write!(
                    f,
                    "argument {index} needs physical storage buffers; device gate missing {}",
                    gate.missing_names()
                )
            }
            Self::NullDeviceAddress { index } => {
                write!(f, "argument {index} encodes a null device address")
            }
            Self::DeviceAddressUnaligned { address } => {
                write!(f, "device address {address:#x} is not 8-byte aligned")
            }
            Self::DeviceAddressOverflow { index } => {
                write!(f, "argument {index} device address plus offset overflows")
            }
            Self::TierLimitExceeded {
                kind,
                count,
                limit,
                tier,
            } => write!(f, "{count} {kind} arguments exceed the {tier} limit of {limit}"),
            Self::IndexOutOfRange { index } => write!(f, "no argument at index {index}"),
            Self::ElementOutOfRange {
                index,
                element,
                array_length,
            } => write!(
                f,
                "element {element} of argument {index} is past its array length {array_length}"
            ),
            Self::TypeMismatch {
                index,
                expected,
                actual,
            } => write!(f, "argument {index} is a {expected}, not a {actual}"),
            Self::BufferOffsetUnaligned { offset } => write!(
                f,
                "buffer offset {offset} is not {ARGUMENT_BUFFER_OFFSET_ALIGNMENT}-byte aligned"
            ),
            Self::BufferOffsetOutOfBounds { offset, length } => {
                write!(f, "buffer offset {offset} is past buffer length {length}")
            }
            Self::DestinationTooSmall { needed, available } => write!(
                f,
                "argument buffer needs {needed} bytes but the destination has {available}"
            ),
            Self::ConstantSizeMismatch {
                index,
                expected,
                actual,
            } => write!(
                f,
                "argument {index} holds {expected} constant bytes, got {actual}"
            ),
        }
    }
}

impl std::error::Error for ArgumentEncoderError {}

pub type ArgumentEncoderResult<T> = Result<T, ArgumentEncoderError>;

/// The computed layout: per-index byte offsets plus the total
/// encoded length. Reflection produces this from the
/// descriptor array; the encoder writes into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgumentBufferLayout {
    offsets: BTreeMap<u32, usize>,
    pub encoded_length: usize,
    pub alignment: usize,
}

impl ArgumentBufferLayout {
    /// Byte offset of argument `index`, or `None` when the
    /// descriptor array has no such index.
    pub fn offset(&self, index: u32) -> Option<usize> {
        self.offsets.get(&index).copied()
    }
}

/// Compute the layout for a descriptor array at a tier,
/// validating duplicates, array lengths, tier capabilities,
/// and per-kind limits. Physical-storage-buffer descriptors
/// refuse here: without a gate verdict the device is
/// treated as PSB-unsupported. Use
/// [`layout_argument_buffer_with_gate`] when a gate verdict
/// is known.
pub fn layout_argument_buffer(
    tier: MTLArgumentBuffersTier,
    descriptors: &[MTLArgumentDescriptor],
) -> ArgumentEncoderResult<ArgumentBufferLayout> {
    layout_argument_buffer_with_gate(tier, descriptors, &PsbGateVerdict::unsupported())
}

/// Compute the layout for a descriptor array at a tier
/// under a PSB capability gate verdict. A
/// physical-storage-buffer descriptor needs tier 2 and a
/// supported gate; either missing is a typed refusal
/// naming the cause.
pub fn layout_argument_buffer_with_gate(
    tier: MTLArgumentBuffersTier,
    descriptors: &[MTLArgumentDescriptor],
    gate: &PsbGateVerdict,
) -> ArgumentEncoderResult<ArgumentBufferLayout> {
    if descriptors.is_empty() {
        return Err(ArgumentEncoderError::EmptyDescriptors);
    }
    let mut sorted: Vec<MTLArgumentDescriptor> = descriptors.to_vec();
    sorted.sort_by_key(|d| d.index);
    let (max_buffers, max_textures, max_samplers) = tier.limits();
    let (mut buffers, mut textures, mut samplers) = (0usize, 0usize, 0usize);
    let mut offsets = BTreeMap::new();
    let mut cursor = 0usize;
    let mut previous: Option<u32> = None;
    for d in &sorted {
        if previous == Some(d.index) {
            return Err(ArgumentEncoderError::DuplicateIndex { index: d.index });
        }
        previous = Some(d.index);
        if d.array_length == 0 {
            return Err(ArgumentEncoderError::ZeroArrayLength { index: d.index });
        }
        match d.data_type {
            ArgumentDataType::Pointer => buffers += d.array_length as usize,
            ArgumentDataType::Texture => textures += d.array_length as usize,
            ArgumentDataType::Sampler => samplers += d.array_length as usize,
            ArgumentDataType::ArgumentBuffer => {
                if !tier.supports_nested_argument_buffers() {
                    return Err(ArgumentEncoderError::NestedArgumentBufferOnTier1 {
                        index: d.index,
                    });
                }
                buffers += d.array_length as usize;
            }
            ArgumentDataType::PhysicalStorageBuffer => {
                if !tier.supports_physical_storage_buffers() {
                    return Err(ArgumentEncoderError::PhysicalStorageBufferOnTier1 {
                        index: d.index,
                    });
                }
                if !gate.supported() {
                    return Err(ArgumentEncoderError::PhysicalStorageBufferUnsupported {
                        index: d.index,
                        gate: gate.clone(),
                    });
                }
                buffers += d.array_length as usize;
            }
            ArgumentDataType::Constant { size } => {
                if size == 0 {
                    return Err(ArgumentEncoderError::ZeroConstantSize { index: d.index });
                }
            }
        }
        cursor = align_up(cursor, d.data_type.alignment());
        offsets.insert(d.index, cursor);
        cursor += d.data_type.slot_size() * d.array_length as usize;
    }
    for (kind, count, limit) in [
        ("buffer", buffers, max_buffers),
        ("texture", textures, max_textures),
        ("sampler", samplers, max_samplers),
    ] {
        if count > limit {
            return Err(ArgumentEncoderError::TierLimitExceeded {
                kind,
                count,
                limit,
                tier,
            });
        }
    }
    Ok(ArgumentBufferLayout {
        offsets,
        encoded_length: align_up(cursor, ARGUMENT_BUFFER_ALIGNMENT),
        alignment: ARGUMENT_BUFFER_ALIGNMENT,
    })
}

/// `MTLArgumentEncoder`: encodes resources into an argument
/// buffer at the offsets its descriptor array computed.
///
/// The encoder owns the encoded bytes. `set_argument_buffer`
/// binds a destination `MTLBuffer` and flushes the current
/// bytes into it at the bound offset; call it again after
/// further `set_*` calls to flush the update (Metal writes
/// through on each call; here the copy into the host buffer is
/// the explicit flush point, and `contents` always shows the
/// current encoding).
#[derive(Debug, Clone)]
pub struct MTLArgumentEncoder {
    tier: MTLArgumentBuffersTier,
    psb_gate: PsbGateVerdict,
    descriptors: Vec<MTLArgumentDescriptor>,
    layout: ArgumentBufferLayout,
    bytes: Vec<u8>,
    bound: BTreeMap<(u32, u32), ArgumentResourceRef>,
    destination: Option<(u32, usize)>,
}

impl MTLArgumentEncoder {
    /// Create an encoder for a descriptor array at a tier.
    /// The layout is computed and validated here, so an
    /// encoder that exists can encode every declared index.
    /// Physical-storage-buffer descriptors refuse: no gate
    /// verdict is known, so the device counts as
    /// PSB-unsupported.
    pub fn new(
        tier: MTLArgumentBuffersTier,
        descriptors: &[MTLArgumentDescriptor],
    ) -> ArgumentEncoderResult<Self> {
        Self::new_with_psb_gate(tier, descriptors, PsbGateVerdict::unsupported())
    }

    /// Create an encoder for a descriptor array at a tier
    /// under a PSB capability gate verdict. A
    /// physical-storage-buffer descriptor is accepted only
    /// at tier 2 with a supported gate.
    pub fn new_with_psb_gate(
        tier: MTLArgumentBuffersTier,
        descriptors: &[MTLArgumentDescriptor],
        psb_gate: PsbGateVerdict,
    ) -> ArgumentEncoderResult<Self> {
        let layout = layout_argument_buffer_with_gate(tier, descriptors, &psb_gate)?;
        let mut sorted = descriptors.to_vec();
        sorted.sort_by_key(|d| d.index);
        Ok(Self {
            tier,
            psb_gate,
            descriptors: sorted,
            bytes: vec![0; layout.encoded_length],
            layout,
            bound: BTreeMap::new(),
            destination: None,
        })
    }

    pub fn tier(&self) -> MTLArgumentBuffersTier {
        self.tier
    }

    /// The PSB capability gate verdict this encoder was
    /// created under.
    pub fn psb_gate(&self) -> &PsbGateVerdict {
        &self.psb_gate
    }

    /// The descriptor array this encoder was created with, in
    /// index order.
    pub fn descriptors(&self) -> &[MTLArgumentDescriptor] {
        &self.descriptors
    }

    /// Bytes the encoded argument buffer occupies
    /// (`encodedLength`).
    pub fn encoded_length(&self) -> usize {
        self.layout.encoded_length
    }

    /// Alignment the encoded buffer must be allocated with.
    pub fn alignment(&self) -> usize {
        self.layout.alignment
    }

    /// Byte offset of argument `index` in the encoded buffer.
    pub fn offset(&self, index: u32) -> ArgumentEncoderResult<usize> {
        self.layout
            .offset(index)
            .ok_or(ArgumentEncoderError::IndexOutOfRange { index })
    }

    /// Byte offset of array element `element` of argument
    /// `index`.
    pub fn element_offset(&self, index: u32, element: u32) -> ArgumentEncoderResult<usize> {
        let d = self.descriptor(index)?;
        if element >= d.array_length {
            return Err(ArgumentEncoderError::ElementOutOfRange {
                index,
                element,
                array_length: d.array_length,
            });
        }
        Ok(self.layout.offsets[&index] + d.data_type.slot_size() * element as usize)
    }

    /// The current encoded bytes.
    pub fn contents(&self) -> &[u8] {
        &self.bytes
    }

    /// The destination bound by `set_argument_buffer`, as
    /// (buffer id, byte offset).
    pub fn destination(&self) -> Option<(u32, usize)> {
        self.destination
    }

    /// Every resource currently encoded, in (index, element)
    /// order: the set a command encoder must declare resident
    /// before the argument buffer is used.
    pub fn encoded_resources(&self) -> Vec<ArgumentResourceRef> {
        self.bound.values().copied().collect()
    }

    fn descriptor(&self, index: u32) -> ArgumentEncoderResult<&MTLArgumentDescriptor> {
        self.descriptors
            .iter()
            .find(|d| d.index == index)
            .ok_or(ArgumentEncoderError::IndexOutOfRange { index })
    }

    fn slot(
        &self,
        index: u32,
        element: u32,
        actual: ArgumentDataType,
    ) -> ArgumentEncoderResult<usize> {
        let d = self.descriptor(index)?;
        let matches = match (d.data_type, actual) {
            (ArgumentDataType::Constant { .. }, ArgumentDataType::Constant { .. }) => true,
            (expected, actual) => expected == actual,
        };
        if !matches {
            return Err(ArgumentEncoderError::TypeMismatch {
                index,
                expected: d.data_type.name(),
                actual: actual.name(),
            });
        }
        self.element_offset(index, element)
    }

    fn write_u64(&mut self, offset: usize, value: u64) {
        self.bytes[offset..offset + GPU_ADDRESS_SIZE].copy_from_slice(&value.to_le_bytes());
    }

    fn check_buffer_offset(&self, buffer: &MTLBuffer, offset: usize) -> ArgumentEncoderResult<()> {
        if offset % ARGUMENT_BUFFER_OFFSET_ALIGNMENT != 0 {
            return Err(ArgumentEncoderError::BufferOffsetUnaligned { offset });
        }
        if offset >= buffer.length {
            return Err(ArgumentEncoderError::BufferOffsetOutOfBounds {
                offset,
                length: buffer.length,
            });
        }
        Ok(())
    }

    /// Bind the destination argument buffer and flush the
    /// current encoding into it at `offset`
    /// (`setArgumentBuffer:offset:`). The destination must
    /// hold `offset + encoded_length` bytes.
    pub fn set_argument_buffer(
        &mut self,
        destination: &mut MTLBuffer,
        offset: usize,
    ) -> ArgumentEncoderResult<()> {
        let needed = offset
            .checked_add(self.layout.encoded_length)
            .ok_or(ArgumentEncoderError::DestinationTooSmall {
                needed: usize::MAX,
                available: destination.length,
            })?;
        if needed > destination.length {
            return Err(ArgumentEncoderError::DestinationTooSmall {
                needed,
                available: destination.length,
            });
        }
        destination
            .write(offset, &self.bytes)
            .map_err(|_| ArgumentEncoderError::DestinationTooSmall {
                needed,
                available: destination.length,
            })?;
        self.destination = Some((destination.id, offset));
        Ok(())
    }

    /// Encode a buffer at `index` (`setBuffer:offset:atIndex:`):
    /// writes the buffer's GPU address plus `offset`.
    pub fn set_buffer(
        &mut self,
        buffer: &MTLBuffer,
        offset: usize,
        index: u32,
    ) -> ArgumentEncoderResult<()> {
        self.set_buffer_element(buffer, offset, index, 0)
    }

    pub fn set_buffer_element(
        &mut self,
        buffer: &MTLBuffer,
        offset: usize,
        index: u32,
        element: u32,
    ) -> ArgumentEncoderResult<()> {
        let slot = self.slot(index, element, ArgumentDataType::Pointer)?;
        self.check_buffer_offset(buffer, offset)?;
        self.write_u64(slot, gpu_address(buffer.id) + offset as u64);
        self.bound.insert(
            (index, element),
            ArgumentResourceRef::Buffer {
                id: buffer.id,
                offset,
            },
        );
        Ok(())
    }

    /// Encode a texture at `index` (`setTexture:atIndex:`):
    /// writes the texture's handle.
    pub fn set_texture(&mut self, texture: &MTLTexture, index: u32) -> ArgumentEncoderResult<()> {
        self.set_texture_element(texture, index, 0)
    }

    pub fn set_texture_element(
        &mut self,
        texture: &MTLTexture,
        index: u32,
        element: u32,
    ) -> ArgumentEncoderResult<()> {
        let slot = self.slot(index, element, ArgumentDataType::Texture)?;
        self.write_u64(slot, texture.id as u64);
        self.bound
            .insert((index, element), ArgumentResourceRef::Texture { id: texture.id });
        Ok(())
    }

    /// Encode a sampler at `index` (`setSamplerState:atIndex:`):
    /// writes the sampler's handle. Samplers carry no id in
    /// this crate's `MTLSamplerState`, so the handle is the
    /// caller's sampler id.
    pub fn set_sampler_state(&mut self, sampler_id: u32, index: u32) -> ArgumentEncoderResult<()> {
        self.set_sampler_state_element(sampler_id, index, 0)
    }

    pub fn set_sampler_state_element(
        &mut self,
        sampler_id: u32,
        index: u32,
        element: u32,
    ) -> ArgumentEncoderResult<()> {
        let slot = self.slot(index, element, ArgumentDataType::Sampler)?;
        self.write_u64(slot, sampler_id as u64);
        self.bound.insert(
            (index, element),
            ArgumentResourceRef::Sampler { id: sampler_id },
        );
        Ok(())
    }

    /// Encode a nested argument buffer at `index`
    /// (`setArgumentBuffer:atIndex:`): writes the nested
    /// buffer's GPU address plus `offset`. Tier 2 only; a
    /// tier 1 encoder cannot declare the index at all.
    pub fn set_argument_buffer_at_index(
        &mut self,
        nested: &MTLBuffer,
        offset: usize,
        index: u32,
    ) -> ArgumentEncoderResult<()> {
        self.set_argument_buffer_element(nested, offset, index, 0)
    }

    pub fn set_argument_buffer_element(
        &mut self,
        nested: &MTLBuffer,
        offset: usize,
        index: u32,
        element: u32,
    ) -> ArgumentEncoderResult<()> {
        let slot = self.slot(index, element, ArgumentDataType::ArgumentBuffer)?;
        self.check_buffer_offset(nested, offset)?;
        self.write_u64(slot, gpu_address(nested.id) + offset as u64);
        self.bound.insert(
            (index, element),
            ArgumentResourceRef::ArgumentBuffer {
                id: nested.id,
                offset,
            },
        );
        Ok(())
    }

    /// Encode a physical-storage-buffer pointer at `index`:
    /// writes `device_address + offset` (the buffer's real
    /// `vkGetBufferDeviceAddress` value plus the bound byte
    /// offset) into the 8-byte slot, for shader code to
    /// dereference. The buffer is recorded for residency
    /// exactly like a `Pointer` encode, so
    /// `use_argument_buffer_resources` declares it. A null
    /// or unaligned device address, an overflowing
    /// address-plus-offset, or an unsupported gate refuses
    /// typed and writes nothing.
    pub fn set_physical_storage_buffer(
        &mut self,
        buffer: &MTLBuffer,
        device_address: u64,
        offset: usize,
        index: u32,
    ) -> ArgumentEncoderResult<()> {
        self.set_physical_storage_buffer_element(buffer, device_address, offset, index, 0)
    }

    pub fn set_physical_storage_buffer_element(
        &mut self,
        buffer: &MTLBuffer,
        device_address: u64,
        offset: usize,
        index: u32,
        element: u32,
    ) -> ArgumentEncoderResult<()> {
        let slot = self.slot(index, element, ArgumentDataType::PhysicalStorageBuffer)?;
        if !self.psb_gate.supported() {
            return Err(ArgumentEncoderError::PhysicalStorageBufferUnsupported {
                index,
                gate: self.psb_gate.clone(),
            });
        }
        if device_address == 0 {
            return Err(ArgumentEncoderError::NullDeviceAddress { index });
        }
        if device_address % GPU_ADDRESS_SIZE as u64 != 0 {
            return Err(ArgumentEncoderError::DeviceAddressUnaligned {
                address: device_address,
            });
        }
        self.check_buffer_offset(buffer, offset)?;
        let value = device_address
            .checked_add(offset as u64)
            .ok_or(ArgumentEncoderError::DeviceAddressOverflow { index })?;
        self.write_u64(slot, value);
        self.bound.insert(
            (index, element),
            ArgumentResourceRef::Buffer {
                id: buffer.id,
                offset,
            },
        );
        Ok(())
    }

    /// Encode inline constant data at `index`
    /// (`setConstantValue:atIndex:` shape): `bytes` must be
    /// exactly the declared constant size; the slot's padding
    /// stays zero.
    pub fn set_constant(&mut self, bytes: &[u8], index: u32) -> ArgumentEncoderResult<()> {
        self.set_constant_element(bytes, index, 0)
    }

    pub fn set_constant_element(
        &mut self,
        bytes: &[u8],
        index: u32,
        element: u32,
    ) -> ArgumentEncoderResult<()> {
        let d = *self.descriptor(index)?;
        let ArgumentDataType::Constant { size } = d.data_type else {
            return Err(ArgumentEncoderError::TypeMismatch {
                index,
                expected: d.data_type.name(),
                actual: "constant data",
            });
        };
        if bytes.len() != size as usize {
            return Err(ArgumentEncoderError::ConstantSizeMismatch {
                index,
                expected: size as usize,
                actual: bytes.len(),
            });
        }
        let slot = self.element_offset(index, element)?;
        self.bytes[slot..slot + bytes.len()].copy_from_slice(bytes);
        Ok(())
    }
}

/// One residency declaration recorded on a command buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResidentResource {
    pub resource: ArgumentResourceRef,
    pub usage: MTLResourceUsage,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{HeapAllocationKind, MTLHeap};
    use crate::{MTLDevice, MTLRenderPassDescriptor};

    fn mixed_descriptors() -> Vec<MTLArgumentDescriptor> {
        vec![
            MTLArgumentDescriptor::new(0, ArgumentDataType::Pointer),
            MTLArgumentDescriptor::new(1, ArgumentDataType::Texture),
            MTLArgumentDescriptor::new(2, ArgumentDataType::Sampler),
            MTLArgumentDescriptor::new(3, ArgumentDataType::ArgumentBuffer),
        ]
    }

    fn read_u64(bytes: &[u8], offset: usize) -> u64 {
        u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
    }

    #[test]
    fn probe_mixed_argument_buffer_encodes_at_reflection_offsets() {
        let device = MTLDevice::default_device();
        let mut encoder =
            MTLArgumentEncoder::new(MTLArgumentBuffersTier::Tier2, &mixed_descriptors()).unwrap();

        // Four 8-byte slots in index order; total rounds to 16.
        assert_eq!(encoder.offset(0).unwrap(), 0);
        assert_eq!(encoder.offset(1).unwrap(), 8);
        assert_eq!(encoder.offset(2).unwrap(), 16);
        assert_eq!(encoder.offset(3).unwrap(), 24);
        assert_eq!(encoder.encoded_length(), 32);
        assert_eq!(encoder.alignment(), 16);

        let data = device.new_buffer(7, 256).unwrap();
        let texture = device.new_texture(9, 2, 2, "bgra8Unorm").unwrap();
        let nested = device.new_buffer(11, 64).unwrap();
        encoder.set_buffer(&data, 16, 0).unwrap();
        encoder.set_texture(&texture, 1).unwrap();
        encoder.set_sampler_state(3, 2).unwrap();
        encoder.set_argument_buffer_at_index(&nested, 0, 3).unwrap();

        let bytes = encoder.contents().to_vec();
        assert_eq!(bytes.len(), 32);
        assert_eq!(read_u64(&bytes, 0), gpu_address(7) + 16);
        assert_eq!(read_u64(&bytes, 8), 9);
        assert_eq!(read_u64(&bytes, 16), 3);
        assert_eq!(read_u64(&bytes, 24), gpu_address(11));

        // The flush lands the same bytes in the destination
        // buffer at the bound offset.
        let mut destination = device.new_buffer(20, 64).unwrap();
        encoder.set_argument_buffer(&mut destination, 16).unwrap();
        assert_eq!(encoder.destination(), Some((20, 16)));
        assert_eq!(&destination.contents()[16..48], &bytes[..]);
        assert_eq!(&destination.contents()[..16], &[0u8; 16]);

        assert_eq!(
            encoder.encoded_resources(),
            vec![
                ArgumentResourceRef::Buffer { id: 7, offset: 16 },
                ArgumentResourceRef::Texture { id: 9 },
                ArgumentResourceRef::Sampler { id: 3 },
                ArgumentResourceRef::ArgumentBuffer { id: 11, offset: 0 },
            ]
        );
    }

    #[test]
    fn probe_out_of_range_index_is_a_typed_refusal() {
        let device = MTLDevice::default_device();
        let mut encoder =
            MTLArgumentEncoder::new(MTLArgumentBuffersTier::Tier2, &mixed_descriptors()).unwrap();
        let texture = device.new_texture(9, 2, 2, "bgra8Unorm").unwrap();

        assert_eq!(
            encoder.set_texture(&texture, 99),
            Err(ArgumentEncoderError::IndexOutOfRange { index: 99 })
        );
        assert_eq!(
            encoder.offset(4),
            Err(ArgumentEncoderError::IndexOutOfRange { index: 4 })
        );
        // A refused encode writes nothing.
        assert_eq!(encoder.contents(), &[0u8; 32]);
        assert!(encoder.encoded_resources().is_empty());

        // Type mismatch and unaligned buffer offsets refuse too.
        assert_eq!(
            encoder.set_texture(&texture, 0),
            Err(ArgumentEncoderError::TypeMismatch {
                index: 0,
                expected: "buffer pointer",
                actual: "texture",
            })
        );
        let data = device.new_buffer(7, 256).unwrap();
        assert_eq!(
            encoder.set_buffer(&data, 8, 0),
            Err(ArgumentEncoderError::BufferOffsetUnaligned { offset: 8 })
        );
        assert_eq!(
            encoder.set_buffer(&data, 256, 0),
            Err(ArgumentEncoderError::BufferOffsetOutOfBounds {
                offset: 256,
                length: 256,
            })
        );
    }

    #[test]
    fn layout_orders_by_index_and_pads_constants() {
        // Declared out of order; layout follows index order. A
        // 12-byte constant takes a 16-aligned 16-byte slot, so
        // the pointer after it lands at 16, not 12.
        let descriptors = vec![
            MTLArgumentDescriptor::new(5, ArgumentDataType::Pointer),
            MTLArgumentDescriptor::new(2, ArgumentDataType::Constant { size: 12 }),
        ];
        let layout = layout_argument_buffer(MTLArgumentBuffersTier::Tier1, &descriptors).unwrap();
        assert_eq!(layout.offset(2), Some(0));
        assert_eq!(layout.offset(5), Some(16));
        assert_eq!(layout.encoded_length, 32);
        assert_eq!(layout.offset(3), None);

        let mut encoder = MTLArgumentEncoder::new(MTLArgumentBuffersTier::Tier1, &descriptors).unwrap();
        encoder.set_constant(&[1u8; 12], 2).unwrap();
        assert_eq!(&encoder.contents()[..12], &[1u8; 12]);
        assert_eq!(&encoder.contents()[12..16], &[0u8; 4]);
        assert_eq!(
            encoder.set_constant(&[1u8; 8], 2),
            Err(ArgumentEncoderError::ConstantSizeMismatch {
                index: 2,
                expected: 12,
                actual: 8,
            })
        );
    }

    #[test]
    fn array_elements_are_consecutive_slots() {
        let descriptors = vec![
            MTLArgumentDescriptor::new(0, ArgumentDataType::Pointer),
            MTLArgumentDescriptor::array(1, ArgumentDataType::Texture, 3),
        ];
        let mut encoder = MTLArgumentEncoder::new(MTLArgumentBuffersTier::Tier1, &descriptors).unwrap();
        assert_eq!(encoder.element_offset(1, 0).unwrap(), 8);
        assert_eq!(encoder.element_offset(1, 1).unwrap(), 16);
        assert_eq!(encoder.element_offset(1, 2).unwrap(), 24);
        assert_eq!(encoder.encoded_length(), 32);
        assert_eq!(
            encoder.element_offset(1, 3),
            Err(ArgumentEncoderError::ElementOutOfRange {
                index: 1,
                element: 3,
                array_length: 3,
            })
        );

        let device = MTLDevice::default_device();
        let tex = device.new_texture(4, 1, 1, "bgra8Unorm").unwrap();
        encoder.set_texture_element(&tex, 1, 2).unwrap();
        assert_eq!(read_u64(encoder.contents(), 24), 4);
        assert_eq!(read_u64(encoder.contents(), 8), 0);
    }

    #[test]
    fn tier_rules_refuse_nested_on_tier1_and_enforce_limits() {
        assert_eq!(
            MTLArgumentEncoder::new(MTLArgumentBuffersTier::Tier1, &mixed_descriptors()).unwrap_err(),
            ArgumentEncoderError::NestedArgumentBufferOnTier1 { index: 3 }
        );

        // 32 textures: past tier 1's 31, inside tier 2's 128.
        let many = vec![MTLArgumentDescriptor::array(0, ArgumentDataType::Texture, 32)];
        assert_eq!(
            MTLArgumentEncoder::new(MTLArgumentBuffersTier::Tier1, &many).unwrap_err(),
            ArgumentEncoderError::TierLimitExceeded {
                kind: "texture",
                count: 32,
                limit: 31,
                tier: MTLArgumentBuffersTier::Tier1,
            }
        );
        assert!(MTLArgumentEncoder::new(MTLArgumentBuffersTier::Tier2, &many).is_ok());

        assert_eq!(
            MTLArgumentEncoder::new(MTLArgumentBuffersTier::Tier1, &[]).unwrap_err(),
            ArgumentEncoderError::EmptyDescriptors
        );
        let dup = vec![
            MTLArgumentDescriptor::new(0, ArgumentDataType::Pointer),
            MTLArgumentDescriptor::new(0, ArgumentDataType::Texture),
        ];
        assert_eq!(
            MTLArgumentEncoder::new(MTLArgumentBuffersTier::Tier1, &dup).unwrap_err(),
            ArgumentEncoderError::DuplicateIndex { index: 0 }
        );
    }

    #[test]
    fn destination_too_small_refuses() {
        let device = MTLDevice::default_device();
        let mut encoder =
            MTLArgumentEncoder::new(MTLArgumentBuffersTier::Tier2, &mixed_descriptors()).unwrap();
        let mut small = device.new_buffer(1, 16).unwrap();
        assert_eq!(
            encoder.set_argument_buffer(&mut small, 0),
            Err(ArgumentEncoderError::DestinationTooSmall {
                needed: 32,
                available: 16,
            })
        );
        assert_eq!(encoder.destination(), None);
    }

    #[test]
    fn device_tier_is_consistent_with_its_encoders() {
        // A device description without bufferDeviceAddress:
        // tier 1, the report names the missing gate feature,
        // nested and PSB descriptors refuse, flat encodes.
        let features = crate::driver_floor::DriverFeatures {
            physical_storage_buffer: true,
            ..crate::driver_floor::DriverFeatures::full_floor()
        };
        let device = MTLDevice::with_psb_gate(crate::driver_floor::evaluate_psb_gate(&features));
        assert_eq!(device.argument_buffers_support(), MTLArgumentBuffersTier::Tier1);
        assert_eq!(
            device.argument_buffers_tier_report().reason.as_deref(),
            Some("physical storage buffer gate missing bufferDeviceAddress")
        );
        assert_eq!(
            device.new_argument_encoder(&mixed_descriptors()).unwrap_err(),
            ArgumentEncoderError::NestedArgumentBufferOnTier1 { index: 3 }
        );
        assert_eq!(
            device.new_argument_encoder(&psb_descriptors()).unwrap_err(),
            ArgumentEncoderError::PhysicalStorageBufferOnTier1 { index: 1 }
        );
        let flat = vec![
            MTLArgumentDescriptor::new(0, ArgumentDataType::Pointer),
            MTLArgumentDescriptor::new(1, ArgumentDataType::Texture),
        ];
        let encoder = device.new_argument_encoder(&flat).unwrap();
        assert_eq!(encoder.tier(), MTLArgumentBuffersTier::Tier1);
        assert_eq!(encoder.encoded_length(), 16);

        // A device description with the gate green: tier 2
        // (emission is proven by the SPIR-V writer), nested
        // and PSB descriptors encode.
        let device = MTLDevice::with_psb_gate(crate::driver_floor::evaluate_psb_gate(
            &crate::driver_floor::DriverFeatures::full_psb(),
        ));
        assert_eq!(device.argument_buffers_support(), MTLArgumentBuffersTier::Tier2);
        assert_eq!(device.argument_buffers_tier_report().reason, None);
        let encoder = device.new_argument_encoder(&mixed_descriptors()).unwrap();
        assert_eq!(encoder.tier(), MTLArgumentBuffersTier::Tier2);
        let mut encoder = device.new_argument_encoder(&psb_descriptors()).unwrap();
        let target = device.new_buffer(7, 256).unwrap();
        encoder
            .set_physical_storage_buffer(&target, 0x0000_7f00_0000_1000, 16, 1)
            .unwrap();
        assert_eq!(read_u64(encoder.contents(), 8), 0x0000_7f00_0000_1010);

        // The default device reports the tier its own gate
        // verdict and the emission fact produce, whatever
        // the host GPU is.
        let device = MTLDevice::default_device();
        let expected = reported_argument_buffers_tier(
            &device.psb_gate,
            crate::spirv::psb_emission_supported(),
        );
        assert_eq!(device.argument_buffers_tier_report(), expected);
        let encoder = device.new_argument_encoder(&flat).unwrap();
        assert_eq!(encoder.tier(), expected.tier);
    }

    fn psb_descriptors() -> Vec<MTLArgumentDescriptor> {
        vec![
            MTLArgumentDescriptor::new(0, ArgumentDataType::Pointer),
            MTLArgumentDescriptor::new(1, ArgumentDataType::PhysicalStorageBuffer),
            MTLArgumentDescriptor::array(2, ArgumentDataType::PhysicalStorageBuffer, 2),
            MTLArgumentDescriptor::new(3, ArgumentDataType::Texture),
        ]
    }

    #[test]
    fn psb_slots_lay_out_as_8_byte_addresses() {
        let gate = crate::driver_floor::evaluate_psb_gate(
            &crate::driver_floor::DriverFeatures::full_psb(),
        );
        let layout = layout_argument_buffer_with_gate(
            MTLArgumentBuffersTier::Tier2,
            &psb_descriptors(),
            &gate,
        )
        .unwrap();
        // Pointer 0, PSB 8, PSB array 16+24, texture 32;
        // total 40 rounds up to 48.
        assert_eq!(layout.offset(0), Some(0));
        assert_eq!(layout.offset(1), Some(8));
        assert_eq!(layout.offset(2), Some(16));
        assert_eq!(layout.offset(3), Some(32));
        assert_eq!(layout.encoded_length, 48);
        assert_eq!(layout.alignment, 16);

        let device = MTLDevice::default_device();
        let target = device.new_buffer(7, 256).unwrap();
        let mut encoder = MTLArgumentEncoder::new_with_psb_gate(
            MTLArgumentBuffersTier::Tier2,
            &psb_descriptors(),
            gate,
        )
        .unwrap();
        assert_eq!(encoder.element_offset(2, 1).unwrap(), 24);
        // Real device addresses land verbatim (+ offset).
        encoder
            .set_physical_storage_buffer(&target, 0x0000_7f00_0000_1000, 16, 1)
            .unwrap();
        encoder
            .set_physical_storage_buffer_element(&target, 0x0000_7f00_0000_2000, 0, 2, 1)
            .unwrap();
        assert_eq!(read_u64(encoder.contents(), 8), 0x0000_7f00_0000_1010);
        assert_eq!(read_u64(encoder.contents(), 24), 0x0000_7f00_0000_2000);
        assert_eq!(read_u64(encoder.contents(), 16), 0);
        // Residency records the PSB target like any buffer.
        assert_eq!(
            encoder.encoded_resources(),
            vec![
                ArgumentResourceRef::Buffer { id: 7, offset: 16 },
                ArgumentResourceRef::Buffer { id: 7, offset: 0 },
            ]
        );
    }

    #[test]
    fn psb_gate_refuses_on_device_without_buffer_device_address() {
        // Device description with the floor met but no
        // bufferDeviceAddress: the gate names it, layout
        // refuses, and nothing encodes.
        let features = crate::driver_floor::DriverFeatures {
            physical_storage_buffer: true,
            ..crate::driver_floor::DriverFeatures::full_floor()
        };
        let gate = crate::driver_floor::evaluate_psb_gate(&features);
        assert_eq!(
            gate.missing,
            vec![crate::driver_floor::PsbFeature::BufferDeviceAddress]
        );
        assert_eq!(
            MTLArgumentEncoder::new_with_psb_gate(
                MTLArgumentBuffersTier::Tier2,
                &psb_descriptors(),
                gate.clone(),
            )
            .unwrap_err(),
            ArgumentEncoderError::PhysicalStorageBufferUnsupported { index: 1, gate }
        );
        // The gateless constructor refuses too, naming both
        // gate features.
        assert_eq!(
            MTLArgumentEncoder::new(MTLArgumentBuffersTier::Tier2, &psb_descriptors())
                .unwrap_err(),
            ArgumentEncoderError::PhysicalStorageBufferUnsupported {
                index: 1,
                gate: PsbGateVerdict::unsupported(),
            }
        );
        // Tier 1 refuses before the gate is even read.
        let full_gate = crate::driver_floor::evaluate_psb_gate(
            &crate::driver_floor::DriverFeatures::full_psb(),
        );
        assert_eq!(
            MTLArgumentEncoder::new_with_psb_gate(
                MTLArgumentBuffersTier::Tier1,
                &psb_descriptors(),
                full_gate,
            )
            .unwrap_err(),
            ArgumentEncoderError::PhysicalStorageBufferOnTier1 { index: 1 }
        );
    }

    #[test]
    fn psb_encode_refusals_write_nothing() {
        let gate = crate::driver_floor::evaluate_psb_gate(
            &crate::driver_floor::DriverFeatures::full_psb(),
        );
        let device = MTLDevice::default_device();
        let target = device.new_buffer(7, 256).unwrap();
        let mut encoder = MTLArgumentEncoder::new_with_psb_gate(
            MTLArgumentBuffersTier::Tier2,
            &psb_descriptors(),
            gate,
        )
        .unwrap();
        assert_eq!(
            encoder.set_physical_storage_buffer(&target, 0, 0, 1),
            Err(ArgumentEncoderError::NullDeviceAddress { index: 1 })
        );
        assert_eq!(
            encoder.set_physical_storage_buffer(&target, 0x1004, 0, 1),
            Err(ArgumentEncoderError::DeviceAddressUnaligned { address: 0x1004 })
        );
        assert_eq!(
            encoder.set_physical_storage_buffer(&target, u64::MAX - 7, 16, 1),
            Err(ArgumentEncoderError::DeviceAddressOverflow { index: 1 })
        );
        assert_eq!(
            encoder.set_physical_storage_buffer(&target, 0x1000, 8, 1),
            Err(ArgumentEncoderError::BufferOffsetUnaligned { offset: 8 })
        );
        // A PSB encode into a Pointer slot is a type mismatch.
        assert_eq!(
            encoder.set_physical_storage_buffer(&target, 0x1000, 0, 0),
            Err(ArgumentEncoderError::TypeMismatch {
                index: 0,
                expected: "buffer pointer",
                actual: "physical storage buffer pointer",
            })
        );
        assert_eq!(encoder.contents(), &[0u8; 48]);
        assert!(encoder.encoded_resources().is_empty());
    }

    #[test]
    fn tier_reporting_needs_gate_and_emission() {
        let green = crate::driver_floor::evaluate_psb_gate(
            &crate::driver_floor::DriverFeatures::full_psb(),
        );
        let report = reported_argument_buffers_tier(&green, true);
        assert_eq!(report.tier, MTLArgumentBuffersTier::Tier2);
        assert_eq!(report.reason, None);

        // Gate green, emission missing: tier 1, emission named.
        let report = reported_argument_buffers_tier(&green, false);
        assert_eq!(report.tier, MTLArgumentBuffersTier::Tier1);
        assert_eq!(
            report.reason.as_deref(),
            Some("SPIR-V physical storage buffer emission unavailable")
        );

        // Gate missing bufferDeviceAddress: tier 1, gate named.
        let features = crate::driver_floor::DriverFeatures {
            physical_storage_buffer: true,
            ..crate::driver_floor::DriverFeatures::full_floor()
        };
        let red = crate::driver_floor::evaluate_psb_gate(&features);
        let report = reported_argument_buffers_tier(&red, true);
        assert_eq!(report.tier, MTLArgumentBuffersTier::Tier1);
        assert_eq!(
            report.reason.as_deref(),
            Some("physical storage buffer gate missing bufferDeviceAddress")
        );

        // Both missing: both causes named.
        let report = reported_argument_buffers_tier(&PsbGateVerdict::unsupported(), false);
        assert_eq!(report.tier, MTLArgumentBuffersTier::Tier1);
        assert_eq!(
            report.reason.as_deref(),
            Some(
                "physical storage buffer gate missing \
                 bufferDeviceAddress,physicalStorageBuffer; \
                 SPIR-V physical storage buffer emission unavailable"
            )
        );
    }

    #[test]
    fn use_resource_and_use_heap_mark_residency() {
        let device = MTLDevice::default_device();
        let mut queue = device.new_command_queue();
        let mut cmd = queue.make_command_buffer();

        let mut encoder =
            MTLArgumentEncoder::new(MTLArgumentBuffersTier::Tier2, &mixed_descriptors()).unwrap();
        let data = device.new_buffer(7, 256).unwrap();
        let texture = device.new_texture(9, 2, 2, "bgra8Unorm").unwrap();
        let nested = device.new_buffer(11, 64).unwrap();
        encoder.set_buffer(&data, 0, 0).unwrap();
        encoder.set_texture(&texture, 1).unwrap();
        encoder.set_argument_buffer_at_index(&nested, 0, 3).unwrap();

        let mut heap = MTLHeap::new(4096).unwrap();
        heap.new_buffer(30, 128).unwrap();
        heap.new_texture(31, 4, 4).unwrap();
        assert_eq!(heap.allocations()[1].kind, HeapAllocationKind::Texture);

        let descriptor = MTLRenderPassDescriptor::new([0.0, 0.0, 0.0, 1.0]);
        {
            let mut enc = cmd.render_command_encoder(&descriptor);
            enc.use_argument_buffer_resources(&encoder, MTLResourceUsage::Read);
            enc.use_resource(
                ArgumentResourceRef::Sampler { id: 3 },
                MTLResourceUsage::Read,
            );
            enc.use_heap(&heap, MTLResourceUsage::ReadWrite);
            enc.end_encoding();
        }

        let resident = cmd.resident_resources();
        assert_eq!(resident.len(), 6);
        assert!(cmd.is_resident(ArgumentResourceRef::Buffer { id: 7, offset: 0 }));
        assert!(cmd.is_resident(ArgumentResourceRef::Texture { id: 9 }));
        assert!(cmd.is_resident(ArgumentResourceRef::ArgumentBuffer { id: 11, offset: 0 }));
        assert!(cmd.is_resident(ArgumentResourceRef::Sampler { id: 3 }));
        assert!(cmd.is_resident(ArgumentResourceRef::Buffer { id: 30, offset: 0 }));
        assert!(cmd.is_resident(ArgumentResourceRef::Texture { id: 31 }));
        assert!(!cmd.is_resident(ArgumentResourceRef::Texture { id: 99 }));
        let heap_use = resident
            .iter()
            .find(|r| r.resource == ArgumentResourceRef::Texture { id: 31 })
            .unwrap();
        assert_eq!(heap_use.usage, MTLResourceUsage::ReadWrite);
    }
}
