//! Round 8 additions (Milestone 89): tier-2 argument
//! buffers with schemas, nested argument buffers, encoded
//! round-trips, and residency sets with transitive resource
//! collection; render pipeline state validation against
//! attachment formats, blend rules, sample counts, vertex
//! descriptors, and tile-memory budgets; compute threadgroup
//! sizing that searches candidate shapes under execution
//! width, threadgroup memory, and register limits and
//! reports occupancy and waves; and texture views with
//! format-class reinterpretation, mip and slice ranges, and
//! swizzles with constant channels applied after filtering.

use crate::round3::PixelFormat;
use crate::round4::Texture2D;
use crate::round6::ArgumentTier6;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, PartialEq)]
pub enum Round8Error {
    Argument(String),
    Pipeline(String),
    Compute(String),
    View(String),
}

pub type Round8Result<T> = Result<T, Round8Error>;

// ---------- argument buffers ----------

/// One field of an argument-buffer schema.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldKind8 {
    /// A buffer field; `length` 0 means unbounded.
    Buffer { length: u64 },
    Texture,
    Sampler,
    /// A nested argument buffer (tier 2 only).
    ArgumentBuffer(Box<Schema8>),
}

/// A named argument-buffer schema.
#[derive(Debug, Clone, PartialEq)]
pub struct Schema8 {
    pub fields: Vec<(String, FieldKind8)>,
}

impl Schema8 {
    pub fn new(fields: Vec<(String, FieldKind8)>) -> Round8Result<Self> {
        let schema = Self { fields };
        schema.validate_names()?;
        Ok(schema)
    }

    fn validate_names(&self) -> Round8Result<()> {
        let mut seen = HashSet::new();
        for (name, kind) in &self.fields {
            if name.is_empty() {
                return Err(Round8Error::Argument("field name cannot be empty".into()));
            }
            if !seen.insert(name.clone()) {
                return Err(Round8Error::Argument(format!("duplicate field {name}")));
            }
            if let FieldKind8::ArgumentBuffer(child) = kind {
                child.validate_names()?;
            }
        }
        Ok(())
    }

    fn slot_size(kind: &FieldKind8) -> usize {
        match kind {
            FieldKind8::Buffer { .. } => 16,
            _ => 8,
        }
    }

    /// Byte offset of each field in the encoded buffer, in
    /// field order. Slots are 8-byte aligned.
    pub fn field_offsets8(&self) -> Vec<usize> {
        let mut offsets = Vec::with_capacity(self.fields.len());
        let mut cursor = 0usize;
        for (_, kind) in &self.fields {
            offsets.push(cursor);
            cursor += Self::slot_size(kind);
        }
        offsets
    }

    /// The encoded length of the header slots (nested buffers
    /// are appended after the header when encoding).
    pub fn encoded_len8(&self) -> usize {
        self.fields.iter().map(|(_, k)| Self::slot_size(k)).sum()
    }

    fn counts(&self) -> (usize, usize, usize) {
        let mut counts = (0, 0, 0);
        for (_, kind) in &self.fields {
            match kind {
                FieldKind8::Buffer { .. } => counts.0 += 1,
                FieldKind8::Texture => counts.1 += 1,
                FieldKind8::Sampler => counts.2 += 1,
                FieldKind8::ArgumentBuffer(child) => {
                    let inner = child.counts();
                    counts.0 += inner.0;
                    counts.1 += inner.1;
                    counts.2 += inner.2;
                }
            }
        }
        counts
    }

    fn has_nested(&self) -> bool {
        self.fields
            .iter()
            .any(|(_, k)| matches!(k, FieldKind8::ArgumentBuffer(_)))
    }
}

/// A value bound into an argument-buffer field.
#[derive(Debug, Clone, PartialEq)]
pub enum Value8 {
    Buffer { id: u64, offset: u64, length: u64 },
    Texture { id: u64 },
    Sampler { id: u64 },
    ArgumentBuffer(Box<ArgumentBuffer8>),
}

/// A tier-2 argument buffer: a schema plus bound values,
/// encodable to bytes and decodable back.
#[derive(Debug, Clone, PartialEq)]
pub struct ArgumentBuffer8 {
    pub tier: ArgumentTier6,
    pub schema: Schema8,
    values: BTreeMap<String, Value8>,
}

impl ArgumentBuffer8 {
    pub fn new(tier: ArgumentTier6, schema: Schema8) -> Round8Result<Self> {
        let bad = |m: String| Round8Error::Argument(m);
        if schema.has_nested() && tier == ArgumentTier6::Tier1 {
            return Err(bad("nested argument buffers require tier 2".into()));
        }
        let (buffers, textures, samplers) = schema.counts();
        let (max_b, max_t, max_s) = tier.limits();
        if buffers > max_b || textures > max_t || samplers > max_s {
            return Err(bad(format!(
                "schema exceeds tier limits: {buffers}/{max_b} buffers, {textures}/{max_t} textures, {samplers}/{max_s} samplers"
            )));
        }
        Ok(Self {
            tier,
            schema,
            values: BTreeMap::new(),
        })
    }

    fn field_kind(&self, name: &str) -> Option<&FieldKind8> {
        self.schema
            .fields
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, k)| k)
    }

    /// Bind a value. The kind must match the schema, buffer
    /// offsets must be 16-byte aligned, and a bounded buffer
    /// field rejects longer bindings.
    pub fn set_field8(&mut self, name: &str, value: Value8) -> Round8Result<()> {
        let bad = |m: String| Round8Error::Argument(m);
        let kind = self
            .field_kind(name)
            .ok_or_else(|| bad(format!("no field named {name}")))?
            .clone();
        match (&kind, &value) {
            (FieldKind8::Buffer { length }, Value8::Buffer { offset, length: bound, .. }) => {
                if offset % 16 != 0 {
                    return Err(bad(format!("buffer field {name} offset {offset} is not 16-byte aligned")));
                }
                if *length > 0 && bound > length {
                    return Err(bad(format!("buffer field {name} binds {bound} bytes over its {length}-byte schema")));
                }
            }
            (FieldKind8::Texture, Value8::Texture { .. }) => {}
            (FieldKind8::Sampler, Value8::Sampler { .. }) => {}
            (FieldKind8::ArgumentBuffer(child_schema), Value8::ArgumentBuffer(child)) => {
                if child.schema != **child_schema {
                    return Err(bad(format!("nested field {name} schema does not match")));
                }
            }
            _ => return Err(bad(format!("value kind does not match field {name}"))),
        }
        self.values.insert(name.to_string(), value);
        Ok(())
    }

    pub fn get_field8(&self, name: &str) -> Option<&Value8> {
        self.values.get(name)
    }

    /// Bound entries, counting nested buffers' entries too.
    pub fn entry_count8(&self) -> usize {
        self.values
            .values()
            .map(|v| match v {
                Value8::ArgumentBuffer(child) => 1 + child.entry_count8(),
                _ => 1,
            })
            .sum()
    }

    /// Encode to bytes: header slots in field order (buffer =
    /// id + packed offset/length pair is 16 bytes: id, then
    /// offset; length in the high bits is not needed because
    /// the schema bounds it — the second word stores
    /// offset | length << 32), then nested encodings appended
    /// in field order, referenced by packed offset/length.
    pub fn encode8(&self) -> Round8Result<Vec<u8>> {
        let bad = |m: String| Round8Error::Argument(m);
        let mut bytes = vec![0u8; self.schema.encoded_len8()];
        let offsets = self.schema.field_offsets8();
        let mut nested: Vec<(usize, Vec<u8>)> = Vec::new();
        for (index, (name, kind)) in self.schema.fields.iter().enumerate() {
            let value = self
                .values
                .get(name)
                .ok_or_else(|| bad(format!("field {name} is not bound")))?;
            let at = offsets[index];
            match (kind, value) {
                (FieldKind8::Buffer { .. }, Value8::Buffer { id, offset, length }) => {
                    bytes[at..at + 8].copy_from_slice(&id.to_le_bytes());
                    let packed = (*offset & 0xffff_ffff) | (*length << 32);
                    bytes[at + 8..at + 16].copy_from_slice(&packed.to_le_bytes());
                }
                (FieldKind8::Texture, Value8::Texture { id })
                | (FieldKind8::Sampler, Value8::Sampler { id }) => {
                    bytes[at..at + 8].copy_from_slice(&id.to_le_bytes());
                }
                (FieldKind8::ArgumentBuffer(_), Value8::ArgumentBuffer(child)) => {
                    nested.push((at, child.encode8()?));
                }
                _ => return Err(bad(format!("field {name} kind mismatch at encode"))),
            }
        }
        for (at, child_bytes) in nested {
            let start = bytes.len();
            let packed = (start as u64 & 0xffff_ffff) | ((child_bytes.len() as u64) << 32);
            bytes[at..at + 8].copy_from_slice(&packed.to_le_bytes());
            bytes.extend_from_slice(&child_bytes);
        }
        Ok(bytes)
    }

    /// Decode bytes produced by `encode8` against `schema`.
    pub fn decode8(tier: ArgumentTier6, schema: Schema8, bytes: &[u8]) -> Round8Result<Self> {
        let bad = |m: String| Round8Error::Argument(m);
        let mut buffer = Self::new(tier, schema)?;
        let offsets = buffer.schema.field_offsets8();
        if bytes.len() < buffer.schema.encoded_len8() {
            return Err(bad("encoded buffer is truncated".into()));
        }
        let read_u64 = |at: usize| -> Round8Result<u64> {
            bytes
                .get(at..at + 8)
                .map(|s| u64::from_le_bytes(s.try_into().unwrap()))
                .ok_or_else(|| bad("encoded buffer is truncated".into()))
        };
        let fields = buffer.schema.fields.clone();
        for (index, (name, kind)) in fields.iter().enumerate() {
            let at = offsets[index];
            let value = match kind {
                FieldKind8::Buffer { .. } => {
                    let id = read_u64(at)?;
                    let packed = read_u64(at + 8)?;
                    Value8::Buffer {
                        id,
                        offset: packed & 0xffff_ffff,
                        length: packed >> 32,
                    }
                }
                FieldKind8::Texture => Value8::Texture { id: read_u64(at)? },
                FieldKind8::Sampler => Value8::Sampler { id: read_u64(at)? },
                FieldKind8::ArgumentBuffer(child_schema) => {
                    let packed = read_u64(at)?;
                    let start = (packed & 0xffff_ffff) as usize;
                    let len = (packed >> 32) as usize;
                    let child_bytes = bytes
                        .get(start..start + len)
                        .ok_or_else(|| bad(format!("nested field {name} points outside the buffer")))?;
                    Value8::ArgumentBuffer(Box::new(Self::decode8(
                        tier,
                        (**child_schema).clone(),
                        child_bytes,
                    )?))
                }
            };
            buffer.set_field8(name, value)?;
        }
        Ok(buffer)
    }

    /// Every resource this buffer references, transitively
    /// through nested buffers.
    pub fn collect_resources8(&self) -> Vec<ResourceRef8> {
        let mut out = Vec::new();
        for (name, value) in &self.values {
            match value {
                Value8::Buffer { id, length, .. } => out.push(ResourceRef8 {
                    id: *id,
                    kind: ResourceKind8::Buffer,
                    bytes: *length,
                    path: name.clone(),
                }),
                Value8::Texture { id } => out.push(ResourceRef8 {
                    id: *id,
                    kind: ResourceKind8::Texture,
                    bytes: 0,
                    path: name.clone(),
                }),
                Value8::Sampler { id } => out.push(ResourceRef8 {
                    id: *id,
                    kind: ResourceKind8::Sampler,
                    bytes: 0,
                    path: name.clone(),
                }),
                Value8::ArgumentBuffer(child) => {
                    for mut inner in child.collect_resources8() {
                        inner.path = format!("{name}.{}", inner.path);
                        out.push(inner);
                    }
                }
            }
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind8 {
    Buffer,
    Texture,
    Sampler,
}

/// A resource referenced by an argument buffer.
#[derive(Debug, Clone, PartialEq)]
pub struct ResourceRef8 {
    pub id: u64,
    pub kind: ResourceKind8,
    pub bytes: u64,
    pub path: String,
}

/// The outcome of a residency request.
#[derive(Debug, Clone, PartialEq)]
pub struct ResidencyReport8 {
    pub newly_resident: Vec<u64>,
    pub already_resident: Vec<u64>,
    pub missing: Vec<u64>,
    pub resident_bytes: u64,
}

/// A residency set: resources made resident stay resident
/// until removed. Requests resolve against an allocation
/// registry (resource id -> byte size); references with no
/// allocation are reported missing, never silently resident.
#[derive(Debug, Default)]
pub struct ResidencySet8 {
    resident: BTreeMap<u64, u64>,
}

impl ResidencySet8 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn request8(
        &mut self,
        buffer: &ArgumentBuffer8,
        allocations: &BTreeMap<u64, u64>,
    ) -> ResidencyReport8 {
        let mut report = ResidencyReport8 {
            newly_resident: Vec::new(),
            already_resident: Vec::new(),
            missing: Vec::new(),
            resident_bytes: 0,
        };
        for resource in buffer.collect_resources8() {
            if self.resident.contains_key(&resource.id) {
                report.already_resident.push(resource.id);
            } else if let Some(bytes) = allocations.get(&resource.id) {
                self.resident.insert(resource.id, *bytes);
                report.newly_resident.push(resource.id);
            } else {
                report.missing.push(resource.id);
            }
        }
        report.resident_bytes = self.resident.values().sum();
        report
    }

    pub fn remove8(&mut self, id: u64) -> bool {
        self.resident.remove(&id).is_some()
    }

    pub fn is_resident8(&self, id: u64) -> bool {
        self.resident.contains_key(&id)
    }

    pub fn resident_bytes8(&self) -> u64 {
        self.resident.values().sum()
    }
}

// ---------- render pipeline validation ----------

/// Attachment pixel formats with their render classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentFormat8 {
    R8Unorm,
    Rgba8Unorm,
    Bgra8Unorm,
    Rgba16Float,
    R32Float,
    Rgba32Float,
    Depth16Unorm,
    Depth32Float,
    Depth24UnormStencil8,
    Depth32FloatStencil8,
    Stencil8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatClass8 {
    Color,
    Depth,
    DepthStencil,
    Stencil,
}

impl AttachmentFormat8 {
    pub fn class8(&self) -> FormatClass8 {
        match self {
            AttachmentFormat8::R8Unorm
            | AttachmentFormat8::Rgba8Unorm
            | AttachmentFormat8::Bgra8Unorm
            | AttachmentFormat8::Rgba16Float
            | AttachmentFormat8::R32Float
            | AttachmentFormat8::Rgba32Float => FormatClass8::Color,
            AttachmentFormat8::Depth16Unorm | AttachmentFormat8::Depth32Float => FormatClass8::Depth,
            AttachmentFormat8::Depth24UnormStencil8 | AttachmentFormat8::Depth32FloatStencil8 => {
                FormatClass8::DepthStencil
            }
            AttachmentFormat8::Stencil8 => FormatClass8::Stencil,
        }
    }

    pub fn bytes_per_pixel8(&self) -> u64 {
        match self {
            AttachmentFormat8::R8Unorm | AttachmentFormat8::Stencil8 => 1,
            AttachmentFormat8::Depth16Unorm => 2,
            AttachmentFormat8::Rgba8Unorm
            | AttachmentFormat8::Bgra8Unorm
            | AttachmentFormat8::R32Float
            | AttachmentFormat8::Depth32Float
            | AttachmentFormat8::Depth24UnormStencil8 => 4,
            AttachmentFormat8::Rgba16Float | AttachmentFormat8::Depth32FloatStencil8 => 8,
            AttachmentFormat8::Rgba32Float => 16,
        }
    }

    /// 32-bit float color formats are not blendable on the
    /// modeled device family.
    pub fn blendable8(&self) -> bool {
        self.class8() == FormatClass8::Color
            && !matches!(self, AttachmentFormat8::R32Float | AttachmentFormat8::Rgba32Float)
    }

    pub fn has_stencil8(&self) -> bool {
        matches!(
            self.class8(),
            FormatClass8::DepthStencil | FormatClass8::Stencil
        )
    }
}

/// One color attachment of a render pipeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorAttachment8 {
    pub format: AttachmentFormat8,
    pub blending_enabled: bool,
    pub write_mask: u8,
}

/// One vertex attribute.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VertexAttribute8 {
    pub buffer_index: usize,
    pub offset: u32,
    pub components: u32,
}

/// A render pipeline descriptor to validate.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderPipelineDesc8 {
    pub label: String,
    pub vertex_function: String,
    pub fragment_function: Option<String>,
    pub color_attachments: Vec<ColorAttachment8>,
    pub depth_format: Option<AttachmentFormat8>,
    pub stencil_format: Option<AttachmentFormat8>,
    pub sample_count: u32,
    pub vertex_strides: Vec<u32>,
    pub vertex_attributes: Vec<VertexAttribute8>,
}

/// Device limits a pipeline validates against.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceLimits8 {
    pub max_color_attachments: usize,
    pub max_sample_count: u32,
    pub tile_memory_bytes: u64,
    pub max_vertex_attributes: usize,
    pub max_vertex_buffers: usize,
}

impl Default for DeviceLimits8 {
    fn default() -> Self {
        Self {
            max_color_attachments: 8,
            max_sample_count: 8,
            tile_memory_bytes: 64 * 1024,
            max_vertex_attributes: 31,
            max_vertex_buffers: 31,
        }
    }
}

/// A validated pipeline with its tile footprint.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedPipeline8 {
    pub label: String,
    pub bytes_per_pixel: u64,
    pub tile_bytes: u64,
    pub color_attachment_count: usize,
    pub sample_count: u32,
}

/// Validate a render pipeline descriptor. Every problem is
/// collected and returned together; a clean descriptor
/// yields the pipeline's per-pixel and 32x32-tile footprints.
pub fn validate_render_pipeline8(
    desc: &RenderPipelineDesc8,
    functions: &HashSet<String>,
    limits: &DeviceLimits8,
) -> Round8Result<ValidatedPipeline8> {
    let mut issues: Vec<String> = Vec::new();
    if desc.vertex_function.is_empty() || !functions.contains(&desc.vertex_function) {
        issues.push(format!("vertex function {:?} is not registered", desc.vertex_function));
    }
    if let Some(fragment) = &desc.fragment_function {
        if !functions.contains(fragment) {
            issues.push(format!("fragment function {fragment:?} is not registered"));
        }
    }
    if desc.color_attachments.is_empty() && desc.fragment_function.is_some() {
        issues.push("a fragment function needs at least one color attachment".into());
    }
    if desc.color_attachments.len() > limits.max_color_attachments {
        issues.push(format!(
            "{} color attachments exceed the limit of {}",
            desc.color_attachments.len(),
            limits.max_color_attachments
        ));
    }
    for (index, attachment) in desc.color_attachments.iter().enumerate() {
        if attachment.format.class8() != FormatClass8::Color {
            issues.push(format!("color attachment {index} has a non-color format"));
        }
        if attachment.blending_enabled && !attachment.format.blendable8() {
            issues.push(format!("color attachment {index} enables blending on an unblendable format"));
        }
        if attachment.write_mask > 0x0f {
            issues.push(format!("color attachment {index} write mask has bits outside RGBA"));
        }
    }
    if let Some(depth) = desc.depth_format {
        if !matches!(depth.class8(), FormatClass8::Depth | FormatClass8::DepthStencil) {
            issues.push("depth format is not a depth format".into());
        }
        if depth.class8() == FormatClass8::DepthStencil {
            if let Some(stencil) = desc.stencil_format {
                if stencil != AttachmentFormat8::Stencil8 {
                    issues.push("a combined depth-stencil format needs Stencil8 or no stencil format".into());
                }
            }
        }
    }
    if let Some(stencil) = desc.stencil_format {
        if stencil.class8() != FormatClass8::Stencil {
            issues.push("stencil format is not a stencil format".into());
        }
        if desc.depth_format.is_none() && stencil == AttachmentFormat8::Stencil8 {
            // Stencil-only is legal; nothing to flag.
        }
    }
    if !matches!(desc.sample_count, 1 | 2 | 4 | 8) {
        issues.push(format!("sample count {} is not 1, 2, 4, or 8", desc.sample_count));
    } else if desc.sample_count > limits.max_sample_count {
        issues.push(format!(
            "sample count {} exceeds the device limit {}",
            desc.sample_count, limits.max_sample_count
        ));
    }
    if desc.vertex_strides.len() > limits.max_vertex_buffers {
        issues.push(format!("{} vertex buffers exceed the limit", desc.vertex_strides.len()));
    }
    for (index, stride) in desc.vertex_strides.iter().enumerate() {
        if stride % 4 != 0 {
            issues.push(format!("vertex buffer {index} stride {stride} is not 4-byte aligned"));
        }
    }
    if desc.vertex_attributes.len() > limits.max_vertex_attributes {
        issues.push(format!("{} vertex attributes exceed the limit", desc.vertex_attributes.len()));
    }
    for (index, attribute) in desc.vertex_attributes.iter().enumerate() {
        if attribute.buffer_index >= desc.vertex_strides.len() {
            issues.push(format!("vertex attribute {index} references a missing buffer"));
            continue;
        }
        if !(1..=4).contains(&attribute.components) {
            issues.push(format!("vertex attribute {index} has {} components", attribute.components));
        }
        let component_bytes = 4;
        if attribute.offset % component_bytes != 0 {
            issues.push(format!("vertex attribute {index} offset is not component-aligned"));
        }
        let end = attribute.offset + attribute.components * component_bytes;
        if end > desc.vertex_strides[attribute.buffer_index] {
            issues.push(format!("vertex attribute {index} overruns its buffer stride"));
        }
    }
    let mut bytes_per_pixel: u64 = desc
        .color_attachments
        .iter()
        .map(|a| a.format.bytes_per_pixel8())
        .sum();
    if let Some(depth) = desc.depth_format {
        bytes_per_pixel += depth.bytes_per_pixel8();
    }
    if let Some(stencil) = desc.stencil_format {
        if desc.depth_format.map(|d| !d.has_stencil8()).unwrap_or(true) {
            bytes_per_pixel += stencil.bytes_per_pixel8();
        }
    }
    let tile_bytes = bytes_per_pixel * desc.sample_count as u64 * 32 * 32;
    if tile_bytes > limits.tile_memory_bytes {
        issues.push(format!(
            "tile footprint {tile_bytes} bytes exceeds the {}-byte tile memory",
            limits.tile_memory_bytes
        ));
    }
    if issues.is_empty() {
        Ok(ValidatedPipeline8 {
            label: desc.label.clone(),
            bytes_per_pixel,
            tile_bytes,
            color_attachment_count: desc.color_attachments.len(),
            sample_count: desc.sample_count,
        })
    } else {
        Err(Round8Error::Pipeline(issues.join("; ")))
    }
}

// ---------- compute threadgroup sizing ----------

/// A compute kernel's resource profile.
#[derive(Debug, Clone, PartialEq)]
pub struct KernelDesc8 {
    pub name: String,
    pub thread_execution_width: u32,
    pub max_threads_per_threadgroup: u32,
    pub threadgroup_memory_bytes: u32,
    pub dynamic_memory_per_thread: u32,
    pub registers_per_thread: u32,
}

/// Compute limits of the modeled device.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ComputeLimits8 {
    pub max_threads_per_threadgroup: u32,
    pub max_threadgroup_memory: u32,
    pub max_threads_per_core: u32,
    pub registers_per_core: u32,
    pub core_count: u32,
}

impl Default for ComputeLimits8 {
    fn default() -> Self {
        Self {
            max_threads_per_threadgroup: 1024,
            max_threadgroup_memory: 32 * 1024,
            max_threads_per_core: 2048,
            registers_per_core: 65536,
            core_count: 8,
        }
    }
}

/// A chosen threadgroup shape with its occupancy accounting.
#[derive(Debug, Clone, PartialEq)]
pub struct ComputePlan8 {
    pub threadgroup_size: (u32, u32, u32),
    pub threads_per_group: u32,
    pub groups: (u32, u32, u32),
    pub total_groups: u64,
    pub total_threads: u64,
    pub wasted_threads: u64,
    pub active_groups_per_core: u32,
    pub occupancy: f64,
    pub waves: u64,
}

impl ComputePlan8 {
    /// Indirect dispatch arguments (three little-endian u32
    /// group counts), as an indirect buffer would hold.
    pub fn indirect_args8(&self) -> [u8; 12] {
        let mut out = [0u8; 12];
        out[0..4].copy_from_slice(&self.groups.0.to_le_bytes());
        out[4..8].copy_from_slice(&self.groups.1.to_le_bytes());
        out[8..12].copy_from_slice(&self.groups.2.to_le_bytes());
        out
    }
}

fn ceil_div8(a: u32, b: u32) -> u32 {
    a.div_ceil(b)
}

fn occupancy8(
    kernel: &KernelDesc8,
    limits: &ComputeLimits8,
    threads: u32,
) -> Option<(u32, f64)> {
    let by_threads = limits.max_threads_per_core / threads;
    let memory_per_group =
        kernel.threadgroup_memory_bytes + kernel.dynamic_memory_per_thread * threads;
    let by_memory = if memory_per_group == 0 {
        u32::MAX
    } else {
        limits.max_threadgroup_memory / memory_per_group
    };
    let registers_per_group = kernel.registers_per_thread.saturating_mul(threads);
    let by_registers = if registers_per_group == 0 {
        u32::MAX
    } else {
        limits.registers_per_core / registers_per_group
    };
    let active = by_threads.min(by_memory).min(by_registers);
    if active == 0 {
        return None;
    }
    let occupancy = (active * threads) as f64 / limits.max_threads_per_core as f64;
    Some((active, occupancy))
}

fn build_plan8(
    kernel: &KernelDesc8,
    limits: &ComputeLimits8,
    grid: (u32, u32, u32),
    size: (u32, u32, u32),
) -> Option<ComputePlan8> {
    let threads = size.0 * size.1 * size.2;
    let (active, occupancy) = occupancy8(kernel, limits, threads)?;
    let groups = (
        ceil_div8(grid.0, size.0),
        ceil_div8(grid.1, size.1),
        ceil_div8(grid.2, size.2),
    );
    let total_groups = groups.0 as u64 * groups.1 as u64 * groups.2 as u64;
    let total_threads = total_groups * threads as u64;
    let grid_threads = grid.0 as u64 * grid.1 as u64 * grid.2 as u64;
    let concurrent = (limits.core_count as u64 * active as u64).max(1);
    Some(ComputePlan8 {
        threadgroup_size: size,
        threads_per_group: threads,
        groups,
        total_groups,
        total_threads,
        wasted_threads: total_threads - grid_threads,
        active_groups_per_core: active,
        occupancy,
        waves: total_groups.div_ceil(concurrent),
    })
}

/// Validate a caller-chosen threadgroup size.
pub fn validate_threadgroup8(
    kernel: &KernelDesc8,
    limits: &ComputeLimits8,
    size: (u32, u32, u32),
) -> Round8Result<u32> {
    let bad = |m: String| Round8Error::Compute(m);
    let threads = size.0.checked_mul(size.1).and_then(|t| t.checked_mul(size.2));
    let threads = match threads {
        Some(t) if t > 0 => t,
        _ => return Err(bad("threadgroup size must be non-zero".into())),
    };
    let max = kernel.max_threads_per_threadgroup.min(limits.max_threads_per_threadgroup);
    if threads > max {
        return Err(bad(format!("{threads} threads exceed the limit of {max}")));
    }
    if size.0 % kernel.thread_execution_width != 0 {
        return Err(bad(format!(
            "threadgroup x {} is not a multiple of the execution width {}",
            size.0, kernel.thread_execution_width
        )));
    }
    let memory = kernel.threadgroup_memory_bytes + kernel.dynamic_memory_per_thread * threads;
    if memory > limits.max_threadgroup_memory {
        return Err(bad(format!(
            "threadgroup memory {memory} exceeds the limit {}",
            limits.max_threadgroup_memory
        )));
    }
    if occupancy8(kernel, limits, threads).is_none() {
        return Err(bad("the shape cannot run: zero occupancy under the register or memory limits".into()));
    }
    Ok(threads)
}

/// Choose a threadgroup shape for `grid`: search candidate
/// shapes (x in execution-width multiples, y and z in small
/// powers of two, bounded by the grid and the thread limit)
/// and keep the best by occupancy, then by fewest wasted
/// threads, then by largest x.
pub fn plan_threadgroups8(
    kernel: &KernelDesc8,
    limits: &ComputeLimits8,
    grid: (u32, u32, u32),
) -> Round8Result<ComputePlan8> {
    let bad = |m: String| Round8Error::Compute(m);
    if grid.0 == 0 || grid.1 == 0 || grid.2 == 0 {
        return Err(bad("grid dimensions must be positive".into()));
    }
    if !kernel.thread_execution_width.is_power_of_two() || kernel.thread_execution_width == 0 {
        return Err(bad("thread execution width must be a power of two".into()));
    }
    if kernel.threadgroup_memory_bytes > limits.max_threadgroup_memory {
        return Err(bad("static threadgroup memory exceeds the device limit".into()));
    }
    let max_threads = kernel
        .max_threads_per_threadgroup
        .min(limits.max_threads_per_threadgroup);
    let width = kernel.thread_execution_width;
    let mut best: Option<ComputePlan8> = None;
    let mut x = width;
    while x <= max_threads {
        for y in [1u32, 2, 4, 8, 16, 32] {
            for z in [1u32, 2, 4, 8] {
                let threads = x * y * z;
                if threads > max_threads {
                    continue;
                }
                if y > grid.1.max(1) && grid.1 > 1 {
                    continue;
                }
                if z > grid.2.max(1) && grid.2 > 1 {
                    continue;
                }
                let size = (x.min(grid.0.max(width)), y, z);
                if size.0 % width != 0 && size.0 != grid.0 {
                    continue;
                }
                let Some(plan) = build_plan8(kernel, limits, grid, size) else {
                    continue;
                };
                let better = match &best {
                    None => true,
                    Some(current) => {
                        plan.occupancy > current.occupancy + 1e-9
                            || ((plan.occupancy - current.occupancy).abs() <= 1e-9
                                && (plan.wasted_threads < current.wasted_threads
                                    || (plan.wasted_threads == current.wasted_threads
                                        && plan.threadgroup_size.0 > current.threadgroup_size.0)))
                    }
                };
                if better {
                    best = Some(plan);
                }
            }
        }
        x += width;
    }
    best.ok_or_else(|| bad("no threadgroup shape fits the kernel under the device limits".into()))
}

// ---------- texture views ----------

/// A swizzle channel source for a texture view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewChannel8 {
    R,
    G,
    B,
    A,
    Zero,
    One,
}

/// A source texture's shape for view creation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SourceTexture8 {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub mip_levels: u32,
    pub array_length: u32,
}

/// A texture view: a format reinterpretation within the
/// source's format class, a mip range, a slice range, and a
/// swizzle with constant channels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextureView8 {
    pub format: PixelFormat,
    pub mip_start: u32,
    pub mip_count: u32,
    pub slice_start: u32,
    pub slice_count: u32,
    pub swizzle: [ViewChannel8; 4],
}

fn format_class8(format: PixelFormat) -> u8 {
    match format {
        PixelFormat::Rgba8Unorm | PixelFormat::Bgra8Unorm => 0,
        PixelFormat::R32Float => 1,
        PixelFormat::Depth32Float => 2,
    }
}

/// Create a texture view, validating the format class and
/// the mip and slice ranges against the source.
pub fn make_texture_view8(
    source: &SourceTexture8,
    view: TextureView8,
) -> Round8Result<TextureView8> {
    let bad = |m: String| Round8Error::View(m);
    if format_class8(view.format) != format_class8(source.format) {
        return Err(bad("view format is outside the source format class".into()));
    }
    if view.mip_count == 0 || view.mip_start + view.mip_count > source.mip_levels {
        return Err(bad("view mip range is outside the source".into()));
    }
    if view.slice_count == 0 || view.slice_start + view.slice_count > source.array_length {
        return Err(bad("view slice range is outside the source".into()));
    }
    Ok(view)
}

impl TextureView8 {
    pub fn view_width8(&self, source: &SourceTexture8) -> u32 {
        (source.width >> self.mip_start).max(1)
    }

    pub fn view_height8(&self, source: &SourceTexture8) -> u32 {
        (source.height >> self.mip_start).max(1)
    }

    fn apply_swizzle8(&self, texel: [u8; 4]) -> [u8; 4] {
        let channel = |c: ViewChannel8| match c {
            ViewChannel8::R => texel[0],
            ViewChannel8::G => texel[1],
            ViewChannel8::B => texel[2],
            ViewChannel8::A => texel[3],
            ViewChannel8::Zero => 0,
            ViewChannel8::One => 255,
        };
        [
            channel(self.swizzle[0]),
            channel(self.swizzle[1]),
            channel(self.swizzle[2]),
            channel(self.swizzle[3]),
        ]
    }

    /// Read a texel through the view at view-local `mip`
    /// (0 = the view's first mip). A Bgra8 view of an Rgba8
    /// source swaps the red and blue channels as part of
    /// the reinterpretation, before the swizzle applies.
    pub fn texel8(&self, source: &Texture2D, x: u32, y: u32, mip: u32) -> Option<[u8; 4]> {
        if mip >= self.mip_count {
            return None;
        }
        let level = source.mip_level(self.mip_start + mip).ok()?;
        let mut texel = level.pixel(x, y)?;
        if self.format == PixelFormat::Bgra8Unorm {
            texel.swap(0, 2);
        }
        Some(self.apply_swizzle8(texel))
    }

    /// Bilinear sample through the view. The swizzle (and
    /// its constant channels) applies after filtering.
    pub fn sample8(&self, source: &Texture2D, u: f32, v: f32, mip: u32) -> [u8; 4] {
        if mip >= self.mip_count {
            return [0, 0, 0, 0];
        }
        let level = match source.mip_level(self.mip_start + mip) {
            Ok(level) => level,
            Err(_) => return [0, 0, 0, 0],
        };
        let mut texel = level.sample_bilinear(u, v);
        if self.format == PixelFormat::Bgra8Unorm {
            texel.swap(0, 2);
        }
        self.apply_swizzle8(texel)
    }

    /// Materialize the view's first mip as a texture.
    pub fn materialize8(&self, source: &Texture2D) -> Round8Result<Texture2D> {
        let level = source
            .mip_level(self.mip_start)
            .map_err(|e| Round8Error::View(format!("mip level: {e:?}")))?;
        let mut pixels = Vec::with_capacity((level.width * level.height * 4) as usize);
        for y in 0..level.height {
            for x in 0..level.width {
                let texel = self.texel8(source, x, y, 0).unwrap_or([0, 0, 0, 0]);
                pixels.extend_from_slice(&texel);
            }
        }
        Texture2D::new(level.width, level.height, pixels)
            .map_err(|e| Round8Error::View(format!("materialize: {e:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema21() -> Schema8 {
        let mut fields = Vec::new();
        for i in 0..10 {
            fields.push((format!("buf{i}"), FieldKind8::Buffer { length: 256 }));
        }
        for i in 0..8 {
            fields.push((format!("tex{i}"), FieldKind8::Texture));
        }
        for i in 0..3 {
            fields.push((format!("sam{i}"), FieldKind8::Sampler));
        }
        Schema8::new(fields).unwrap()
    }

    #[test]
    fn argument_buffer_layout_and_round_trip() {
        let schema = schema21();
        assert_eq!(schema.encoded_len8(), 10 * 16 + 11 * 8);
        let offsets = schema.field_offsets8();
        assert_eq!(offsets[0], 0);
        assert_eq!(offsets[1], 16);
        assert_eq!(offsets[10], 160);
        let mut buffer = ArgumentBuffer8::new(ArgumentTier6::Tier2, schema.clone()).unwrap();
        for i in 0..10 {
            buffer
                .set_field8(&format!("buf{i}"), Value8::Buffer { id: 100 + i, offset: 16 * i, length: 64 })
                .unwrap();
        }
        for i in 0..8 {
            buffer.set_field8(&format!("tex{i}"), Value8::Texture { id: 200 + i }).unwrap();
        }
        for i in 0..3 {
            buffer.set_field8(&format!("sam{i}"), Value8::Sampler { id: 300 + i }).unwrap();
        }
        assert_eq!(buffer.entry_count8(), 21);
        let bytes = buffer.encode8().unwrap();
        let decoded = ArgumentBuffer8::decode8(ArgumentTier6::Tier2, schema, &bytes).unwrap();
        assert_eq!(decoded, buffer);
    }

    #[test]
    fn argument_buffer_validation() {
        let schema = Schema8::new(vec![
            ("buf".into(), FieldKind8::Buffer { length: 64 }),
            ("tex".into(), FieldKind8::Texture),
        ])
        .unwrap();
        let mut buffer = ArgumentBuffer8::new(ArgumentTier6::Tier1, schema).unwrap();
        assert!(buffer.set_field8("buf", Value8::Buffer { id: 1, offset: 8, length: 16 }).is_err());
        assert!(buffer.set_field8("buf", Value8::Buffer { id: 1, offset: 0, length: 128 }).is_err());
        assert!(buffer.set_field8("tex", Value8::Sampler { id: 1 }).is_err());
        assert!(buffer.set_field8("nope", Value8::Texture { id: 1 }).is_err());
        // Encoding with an unbound field fails.
        buffer.set_field8("buf", Value8::Buffer { id: 1, offset: 0, length: 16 }).unwrap();
        assert!(buffer.encode8().is_err());
        // Nested schemas need tier 2.
        let nested = Schema8::new(vec![(
            "child".into(),
            FieldKind8::ArgumentBuffer(Box::new(Schema8::new(vec![("t".into(), FieldKind8::Texture)]).unwrap())),
        )])
        .unwrap();
        assert!(ArgumentBuffer8::new(ArgumentTier6::Tier1, nested.clone()).is_err());
        assert!(ArgumentBuffer8::new(ArgumentTier6::Tier2, nested).is_ok());
        // Duplicate names are refused at schema creation.
        assert!(Schema8::new(vec![
            ("a".into(), FieldKind8::Texture),
            ("a".into(), FieldKind8::Texture),
        ])
        .is_err());
    }

    #[test]
    fn nested_buffers_and_residency() {
        let child_schema = Schema8::new(vec![
            ("inner_buf".into(), FieldKind8::Buffer { length: 0 }),
            ("inner_tex".into(), FieldKind8::Texture),
        ])
        .unwrap();
        let mut child = ArgumentBuffer8::new(ArgumentTier6::Tier2, child_schema.clone()).unwrap();
        child.set_field8("inner_buf", Value8::Buffer { id: 7, offset: 0, length: 512 }).unwrap();
        child.set_field8("inner_tex", Value8::Texture { id: 8 }).unwrap();
        let schema = Schema8::new(vec![
            ("child".into(), FieldKind8::ArgumentBuffer(Box::new(child_schema))),
            ("outer_tex".into(), FieldKind8::Texture),
        ])
        .unwrap();
        let mut buffer = ArgumentBuffer8::new(ArgumentTier6::Tier2, schema.clone()).unwrap();
        buffer.set_field8("child", Value8::ArgumentBuffer(Box::new(child))).unwrap();
        buffer.set_field8("outer_tex", Value8::Texture { id: 9 }).unwrap();
        assert_eq!(buffer.entry_count8(), 4);
        let resources = buffer.collect_resources8();
        assert_eq!(resources.len(), 3);
        assert!(resources.iter().any(|r| r.path == "child.inner_buf" && r.bytes == 512));
        // Encode/decode through the nested reference.
        let bytes = buffer.encode8().unwrap();
        let decoded = ArgumentBuffer8::decode8(ArgumentTier6::Tier2, schema, &bytes).unwrap();
        assert_eq!(decoded, buffer);
        // Residency: id 9 has no allocation and is missing.
        let allocations: BTreeMap<u64, u64> = [(7, 512), (8, 4096)].into_iter().collect();
        let mut set = ResidencySet8::new();
        let report = set.request8(&buffer, &allocations);
        assert_eq!(report.newly_resident.len(), 2);
        assert_eq!(report.missing, vec![9]);
        assert_eq!(report.resident_bytes, 4608);
        let report = set.request8(&buffer, &allocations);
        assert_eq!(report.already_resident.len(), 2);
        assert!(set.is_resident8(7));
        assert!(set.remove8(7));
        assert_eq!(set.resident_bytes8(), 4096);
    }

    fn functions() -> HashSet<String> {
        ["v_main".to_string(), "f_main".to_string()].into_iter().collect()
    }

    fn good_desc() -> RenderPipelineDesc8 {
        RenderPipelineDesc8 {
            label: "good".into(),
            vertex_function: "v_main".into(),
            fragment_function: Some("f_main".into()),
            color_attachments: vec![ColorAttachment8 {
                format: AttachmentFormat8::Rgba8Unorm,
                blending_enabled: true,
                write_mask: 0x0f,
            }],
            depth_format: Some(AttachmentFormat8::Depth32Float),
            stencil_format: None,
            sample_count: 4,
            vertex_strides: vec![32],
            vertex_attributes: vec![
                VertexAttribute8 { buffer_index: 0, offset: 0, components: 3 },
                VertexAttribute8 { buffer_index: 0, offset: 16, components: 2 },
            ],
        }
    }

    #[test]
    fn pipeline_validation_accepts_and_measures() {
        let validated = validate_render_pipeline8(&good_desc(), &functions(), &DeviceLimits8::default()).unwrap();
        assert_eq!(validated.bytes_per_pixel, 8);
        assert_eq!(validated.tile_bytes, 8 * 4 * 32 * 32);
        // Combined depth-stencil with Stencil8 is fine and the
        // stencil bytes are not double counted.
        let mut desc = good_desc();
        desc.depth_format = Some(AttachmentFormat8::Depth32FloatStencil8);
        desc.stencil_format = Some(AttachmentFormat8::Stencil8);
        let validated = validate_render_pipeline8(&desc, &functions(), &DeviceLimits8::default()).unwrap();
        assert_eq!(validated.bytes_per_pixel, 4 + 8);
    }

    #[test]
    fn pipeline_validation_collects_issues() {
        let mut desc = good_desc();
        desc.vertex_function = "missing".into();
        desc.color_attachments[0].format = AttachmentFormat8::Rgba32Float;
        desc.color_attachments[0].write_mask = 0x1f;
        desc.depth_format = Some(AttachmentFormat8::Rgba8Unorm);
        desc.sample_count = 3;
        desc.vertex_attributes.push(VertexAttribute8 { buffer_index: 0, offset: 28, components: 2 });
        let err = validate_render_pipeline8(&desc, &functions(), &DeviceLimits8::default()).unwrap_err();
        let Round8Error::Pipeline(message) = err else { panic!("wrong error") };
        for needle in ["not registered", "unblendable", "write mask", "not a depth format", "sample count 3", "overruns"] {
            assert!(message.contains(needle), "missing {needle:?} in {message}");
        }
        // Tile memory overflow is reported on its own.
        let mut desc = good_desc();
        desc.color_attachments = (0..8)
            .map(|_| ColorAttachment8 { format: AttachmentFormat8::Rgba32Float, blending_enabled: false, write_mask: 0x0f })
            .collect();
        desc.sample_count = 8;
        let err = validate_render_pipeline8(&desc, &functions(), &DeviceLimits8::default()).unwrap_err();
        let Round8Error::Pipeline(message) = err else { panic!("wrong error") };
        assert!(message.contains("tile footprint"), "{message}");
    }

    fn kernel() -> KernelDesc8 {
        KernelDesc8 {
            name: "k".into(),
            thread_execution_width: 32,
            max_threads_per_threadgroup: 1024,
            threadgroup_memory_bytes: 1024,
            dynamic_memory_per_thread: 0,
            registers_per_thread: 32,
        }
    }

    #[test]
    fn threadgroup_search_and_occupancy() {
        let limits = ComputeLimits8::default();
        let plan = plan_threadgroups8(&kernel(), &limits, (1024, 1024, 1)).unwrap();
        assert_eq!(plan.threadgroup_size.0 % 32, 0);
        assert_eq!(plan.wasted_threads, 0);
        assert_eq!(plan.groups.0 * plan.threadgroup_size.0, 1024);
        assert_eq!(plan.groups.1 * plan.threadgroup_size.1, 1024);
        assert!(plan.occupancy > 0.0 && plan.occupancy <= 1.0);
        // Registers: 65536 / (32 regs * threads) groups.
        let expected_active = (limits.max_threads_per_core / plan.threads_per_group)
            .min(limits.max_threadgroup_memory / 1024)
            .min(limits.registers_per_core / (32 * plan.threads_per_group));
        assert_eq!(plan.active_groups_per_core, expected_active);
        let args = plan.indirect_args8();
        assert_eq!(u32::from_le_bytes(args[0..4].try_into().unwrap()), plan.groups.0);
    }

    #[test]
    fn threadgroup_waste_and_limits() {
        let limits = ComputeLimits8::default();
        // A grid that no shape divides evenly wastes threads.
        let plan = plan_threadgroups8(&kernel(), &limits, (100, 100, 1)).unwrap();
        assert_eq!(plan.total_threads - plan.wasted_threads, 10_000);
        assert!(plan.wasted_threads > 0);
        // Validation rejects bad shapes.
        assert!(validate_threadgroup8(&kernel(), &limits, (48, 1, 1)).is_err());
        assert!(validate_threadgroup8(&kernel(), &limits, (1024, 2, 1)).is_err());
        assert_eq!(validate_threadgroup8(&kernel(), &limits, (64, 4, 1)).unwrap(), 256);
        // Dynamic memory per thread bounds the shape.
        let mut heavy = kernel();
        heavy.dynamic_memory_per_thread = 64;
        assert!(validate_threadgroup8(&heavy, &limits, (1024, 1, 1)).is_err());
        let plan = plan_threadgroups8(&heavy, &limits, (4096, 1, 1)).unwrap();
        assert!(1024 + 64 * plan.threads_per_group <= limits.max_threadgroup_memory);
        // Zero grid is refused.
        assert!(plan_threadgroups8(&kernel(), &limits, (0, 1, 1)).is_err());
    }

    fn source_texture() -> (SourceTexture8, Texture2D) {
        let mut pixels = Vec::new();
        for y in 0..4u32 {
            for x in 0..4u32 {
                pixels.extend_from_slice(&[(x * 60) as u8, (y * 60) as u8, 100, 255]);
            }
        }
        let texture = Texture2D::new(4, 4, pixels).unwrap();
        (
            SourceTexture8 {
                width: 4,
                height: 4,
                format: PixelFormat::Rgba8Unorm,
                mip_levels: 3,
                array_length: 2,
            },
            texture,
        )
    }

    #[test]
    fn texture_view_swizzle_and_constants() {
        let (source_desc, texture) = source_texture();
        let view = make_texture_view8(
            &source_desc,
            TextureView8 {
                format: PixelFormat::Rgba8Unorm,
                mip_start: 0,
                mip_count: 2,
                slice_start: 0,
                slice_count: 1,
                swizzle: [ViewChannel8::B, ViewChannel8::G, ViewChannel8::Zero, ViewChannel8::One],
            },
        )
        .unwrap();
        assert_eq!(view.texel8(&texture, 1, 2, 0), Some([100, 120, 0, 255]));
        // Mip 1 averages 2x2 blocks: x=0 covers source x 0,1.
        let texel = view.texel8(&texture, 0, 0, 1).unwrap();
        assert_eq!(texel[1], 30);
        assert_eq!(texel[3], 255);
        assert_eq!(view.view_width8(&source_desc), 4);
        // Out-of-range mip reads nothing.
        assert_eq!(view.texel8(&texture, 0, 0, 2), None);
        assert_eq!(view.sample8(&texture, 0.5, 0.5, 2), [0, 0, 0, 0]);
        let materialized = view.materialize8(&texture).unwrap();
        assert_eq!(materialized.pixel(1, 2), Some([100, 120, 0, 255]));
    }

    #[test]
    fn texture_view_format_reinterpretation() {
        let (source_desc, texture) = source_texture();
        // Bgra8 view swaps R and B before the swizzle.
        let view = make_texture_view8(
            &source_desc,
            TextureView8 {
                format: PixelFormat::Bgra8Unorm,
                mip_start: 0,
                mip_count: 1,
                slice_start: 1,
                slice_count: 1,
                swizzle: [ViewChannel8::R, ViewChannel8::G, ViewChannel8::B, ViewChannel8::A],
            },
        )
        .unwrap();
        assert_eq!(view.texel8(&texture, 1, 0, 0), Some([100, 0, 60, 255]));
        // Cross-class and out-of-range views are refused.
        let bad = TextureView8 { format: PixelFormat::R32Float, ..view };
        assert!(make_texture_view8(&source_desc, bad).is_err());
        let bad = TextureView8 { mip_start: 2, mip_count: 2, ..view };
        assert!(make_texture_view8(&source_desc, bad).is_err());
        let bad = TextureView8 { slice_start: 2, slice_count: 1, ..view };
        assert!(make_texture_view8(&source_desc, bad).is_err());
    }
}
