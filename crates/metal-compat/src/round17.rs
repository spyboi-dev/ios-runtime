//! Round 17: indirect command buffers, texture compression
//! formats, pipeline state caching, and heap aliasing rules.

use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round17Error {
    CommandBuffer(String),
    Texture(String),
    Pipeline(String),
    Heap(String),
}

impl fmt::Display for Round17Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round17Error::CommandBuffer(m) => write!(f, "indirect command buffer: {m}"),
            Round17Error::Texture(m) => write!(f, "texture format: {m}"),
            Round17Error::Pipeline(m) => write!(f, "pipeline cache: {m}"),
            Round17Error::Heap(m) => write!(f, "heap: {m}"),
        }
    }
}

impl std::error::Error for Round17Error {}

pub type Round17Result<T> = Result<T, Round17Error>;

fn err_icb(msg: &str) -> Round17Error {
    Round17Error::CommandBuffer(msg.to_string())
}
fn err_texture(msg: &str) -> Round17Error {
    Round17Error::Texture(msg.to_string())
}
fn err_pipeline(msg: &str) -> Round17Error {
    Round17Error::Pipeline(msg.to_string())
}
fn err_heap(msg: &str) -> Round17Error {
    Round17Error::Heap(msg.to_string())
}

// ---------------------------------------------------------------------
// Indirect command buffers (MTLIndirectCommandBuffer)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndirectCommandType17 {
    Draw,
    DrawIndexed,
    Dispatch,
    DispatchThreads,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndirectCommand17 {
    pub command_type: IndirectCommandType17,
    pub vertex_or_thread_count: u32,
    pub instance_count: u32,
    pub base_offset: u32,
    pub resource_addresses: Vec<u64>,
}

impl IndirectCommand17 {
    pub fn validate17(&self) -> Round17Result<()> {
        if self.vertex_or_thread_count == 0 {
            return Err(err_icb("command has zero work"));
        }
        if self.instance_count == 0 {
            return Err(err_icb("command has zero instances"));
        }
        for address in &self.resource_addresses {
            if address % 16 != 0 {
                return Err(err_icb("resource address is not 16-byte aligned"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndirectCommandBuffer17 {
    pub command_types: Vec<IndirectCommandType17>,
    pub max_command_count: usize,
    pub inherit_pipeline: bool,
    commands: BTreeMap<usize, IndirectCommand17>,
}

impl IndirectCommandBuffer17 {
    pub fn new(
        command_types: Vec<IndirectCommandType17>,
        max_command_count: usize,
        inherit_pipeline: bool,
    ) -> Round17Result<Self> {
        if command_types.is_empty() {
            return Err(err_icb("no command types enabled"));
        }
        if max_command_count == 0 {
            return Err(err_icb("max command count must be positive"));
        }
        Ok(Self {
            command_types,
            max_command_count,
            inherit_pipeline,
            commands: BTreeMap::new(),
        })
    }

    pub fn set_command17(&mut self, index: usize, command: IndirectCommand17) -> Round17Result<()> {
        if index >= self.max_command_count {
            return Err(err_icb("command index out of range"));
        }
        if !self.command_types.contains(&command.command_type) {
            return Err(err_icb("command type not enabled for this buffer"));
        }
        command.validate17()?;
        self.commands.insert(index, command);
        Ok(())
    }

    pub fn reset_range17(&mut self, start: usize, count: usize) -> Round17Result<()> {
        if start + count > self.max_command_count {
            return Err(err_icb("reset range out of bounds"));
        }
        for index in start..start + count {
            self.commands.remove(&index);
        }
        Ok(())
    }

    pub fn recorded_count17(&self) -> usize {
        self.commands.len()
    }

    pub fn execute_range17(&self, start: usize, count: usize) -> Round17Result<Vec<usize>> {
        if start + count > self.max_command_count {
            return Err(err_icb("execution range out of bounds"));
        }
        let mut executed = Vec::new();
        for index in start..start + count {
            let command = self
                .commands
                .get(&index)
                .ok_or_else(|| err_icb("executing an empty command slot"))?;
            command.validate17()?;
            executed.push(index);
        }
        Ok(executed)
    }

    pub fn total_work17(&self) -> u64 {
        self.commands
            .values()
            .map(|c| c.vertex_or_thread_count as u64 * c.instance_count as u64)
            .sum()
    }
}

// ---------------------------------------------------------------------
// Texture compression formats (BC1/BC3, ASTC block sizes)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextureFormat17 {
    R8Unorm,
    Rgba8Unorm,
    Bc1Rgb,
    Bc3Rgba,
    Astc4x4,
    Astc8x8,
    Astc12x12,
}

impl TextureFormat17 {
    pub fn block_width17(&self) -> u32 {
        match self {
            TextureFormat17::R8Unorm | TextureFormat17::Rgba8Unorm => 1,
            TextureFormat17::Bc1Rgb | TextureFormat17::Bc3Rgba => 4,
            TextureFormat17::Astc4x4 => 4,
            TextureFormat17::Astc8x8 => 8,
            TextureFormat17::Astc12x12 => 12,
        }
    }

    pub fn block_height17(&self) -> u32 {
        self.block_width17()
    }

    pub fn bytes_per_block17(&self) -> u32 {
        match self {
            TextureFormat17::R8Unorm => 1,
            TextureFormat17::Rgba8Unorm => 4,
            TextureFormat17::Bc1Rgb => 8,
            TextureFormat17::Bc3Rgba => 16,
            TextureFormat17::Astc4x4 | TextureFormat17::Astc8x8 | TextureFormat17::Astc12x12 => 16,
        }
    }

    pub fn is_compressed17(&self) -> bool {
        !matches!(
            self,
            TextureFormat17::R8Unorm | TextureFormat17::Rgba8Unorm
        )
    }

    pub fn level_size17(&self, width: u32, height: u32, level: u32) -> Round17Result<u64> {
        if width == 0 || height == 0 {
            return Err(err_texture("texture dimensions must be nonzero"));
        }
        let level_width = (width >> level).max(1);
        let level_height = (height >> level).max(1);
        let blocks_x = level_width.div_ceil(self.block_width17()) as u64;
        let blocks_y = level_height.div_ceil(self.block_height17()) as u64;
        Ok(blocks_x * blocks_y * self.bytes_per_block17() as u64)
    }

    pub fn mip_chain_size17(&self, width: u32, height: u32) -> Round17Result<u64> {
        if width == 0 || height == 0 {
            return Err(err_texture("texture dimensions must be nonzero"));
        }
        let levels = 32 - width.max(height).leading_zeros();
        let mut total = 0u64;
        for level in 0..levels {
            total += self.level_size17(width, height, level)?;
        }
        Ok(total)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BcColor17 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

fn pack_rgb565_17(color: BcColor17) -> u16 {
    let r = (color.r as u16 >> 3) << 11;
    let g = (color.g as u16 >> 2) << 5;
    let b = color.b as u16 >> 3;
    r | g | b
}

fn unpack_rgb565_17(value: u16) -> BcColor17 {
    let r5 = ((value >> 11) & 0x1f) as u8;
    let g6 = ((value >> 5) & 0x3f) as u8;
    let b5 = (value & 0x1f) as u8;
    BcColor17 {
        r: (r5 << 3) | (r5 >> 2),
        g: (g6 << 2) | (g6 >> 4),
        b: (b5 << 3) | (b5 >> 2),
    }
}

fn lerp_channel17(a: u8, b: u8, num: u32, den: u32) -> u8 {
    ((a as u32 * (den - num) + b as u32 * num) / den) as u8
}

fn bc_palette17(c0: u16, c1: u16) -> [BcColor17; 4] {
    let a = unpack_rgb565_17(c0);
    let b = unpack_rgb565_17(c1);
    if c0 > c1 {
        [
            a,
            b,
            BcColor17 {
                r: lerp_channel17(a.r, b.r, 1, 3),
                g: lerp_channel17(a.g, b.g, 1, 3),
                b: lerp_channel17(a.b, b.b, 1, 3),
            },
            BcColor17 {
                r: lerp_channel17(a.r, b.r, 2, 3),
                g: lerp_channel17(a.g, b.g, 2, 3),
                b: lerp_channel17(a.b, b.b, 2, 3),
            },
        ]
    } else {
        [
            a,
            b,
            BcColor17 {
                r: lerp_channel17(a.r, b.r, 1, 2),
                g: lerp_channel17(a.g, b.g, 1, 2),
                b: lerp_channel17(a.b, b.b, 1, 2),
            },
            BcColor17 { r: 0, g: 0, b: 0 },
        ]
    }
}

fn color_distance17(a: BcColor17, b: BcColor17) -> u32 {
    let dr = a.r as i32 - b.r as i32;
    let dg = a.g as i32 - b.g as i32;
    let db = a.b as i32 - b.b as i32;
    (dr * dr + dg * dg + db * db) as u32
}

pub fn encode_bc1_block17(pixels: &[BcColor17; 16]) -> [u8; 8] {
    let mut min = pixels[0];
    let mut max = pixels[0];
    for p in pixels {
        if color_distance17(*p, BcColor17 { r: 0, g: 0, b: 0 })
            < color_distance17(min, BcColor17 { r: 0, g: 0, b: 0 })
        {
            min = *p;
        }
        if color_distance17(*p, BcColor17 { r: 0, g: 0, b: 0 })
            > color_distance17(max, BcColor17 { r: 0, g: 0, b: 0 })
        {
            max = *p;
        }
    }
    let mut c0 = pack_rgb565_17(max);
    let mut c1 = pack_rgb565_17(min);
    if c0 < c1 {
        std::mem::swap(&mut c0, &mut c1);
    }
    let palette = bc_palette17(c0, c1);
    let mut indices: u32 = 0;
    for (i, p) in pixels.iter().enumerate() {
        let mut best = 0usize;
        let mut best_dist = u32::MAX;
        for (j, entry) in palette.iter().enumerate() {
            let d = color_distance17(*p, *entry);
            if d < best_dist {
                best_dist = d;
                best = j;
            }
        }
        indices |= (best as u32) << (2 * i);
    }
    let mut out = [0u8; 8];
    out[0..2].copy_from_slice(&c0.to_le_bytes());
    out[2..4].copy_from_slice(&c1.to_le_bytes());
    out[4..8].copy_from_slice(&indices.to_le_bytes());
    out
}

pub fn decode_bc1_block17(block: &[u8; 8]) -> [BcColor17; 16] {
    let c0 = u16::from_le_bytes([block[0], block[1]]);
    let c1 = u16::from_le_bytes([block[2], block[3]]);
    let indices = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
    let palette = bc_palette17(c0, c1);
    let mut out = [BcColor17 { r: 0, g: 0, b: 0 }; 16];
    for (i, pixel) in out.iter_mut().enumerate() {
        *pixel = palette[((indices >> (2 * i)) & 0x3) as usize];
    }
    out
}

pub fn bc1_round_trip_error17(pixels: &[BcColor17; 16]) -> u32 {
    let decoded = decode_bc1_block17(&encode_bc1_block17(pixels));
    pixels
        .iter()
        .zip(decoded.iter())
        .map(|(a, b)| color_distance17(*a, *b))
        .sum()
}

// ---------------------------------------------------------------------
// Pipeline state caching (MTLPipelineLibrary style)

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PipelineDescriptor17 {
    pub vertex_function: String,
    pub fragment_function: String,
    pub color_format: String,
    pub depth_format: String,
    pub sample_count: u32,
    pub blend_enabled: bool,
}

impl PipelineDescriptor17 {
    pub fn cache_key17(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}",
            self.vertex_function,
            self.fragment_function,
            self.color_format,
            self.depth_format,
            self.sample_count,
            self.blend_enabled
        )
    }

    pub fn validate17(&self) -> Round17Result<()> {
        if self.vertex_function.is_empty() {
            return Err(err_pipeline("vertex function name is empty"));
        }
        if self.sample_count == 0 || !self.sample_count.is_power_of_two() {
            return Err(err_pipeline("sample count must be a power of two"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompiledPipeline17 {
    pub id: u64,
    pub descriptor: PipelineDescriptor17,
    pub byte_size: usize,
}

#[derive(Debug, Clone)]
pub struct PipelineCache17 {
    capacity: usize,
    entries: BTreeMap<String, CompiledPipeline17>,
    lru: Vec<String>,
    next_id: u64,
    hits: u64,
    misses: u64,
}

impl PipelineCache17 {
    pub fn new(capacity: usize) -> Round17Result<Self> {
        if capacity == 0 {
            return Err(err_pipeline("cache capacity must be positive"));
        }
        Ok(Self {
            capacity,
            entries: BTreeMap::new(),
            lru: Vec::new(),
            next_id: 1,
            hits: 0,
            misses: 0,
        })
    }

    fn touch17(&mut self, key: &str) {
        self.lru.retain(|k| k != key);
        self.lru.push(key.to_string());
    }

    pub fn get_or_compile17(
        &mut self,
        descriptor: PipelineDescriptor17,
    ) -> Round17Result<(CompiledPipeline17, bool)> {
        descriptor.validate17()?;
        let key = descriptor.cache_key17();
        if let Some(existing) = self.entries.get(&key).cloned() {
            self.hits += 1;
            self.touch17(&key);
            return Ok((existing, true));
        }
        self.misses += 1;
        let compiled = CompiledPipeline17 {
            id: self.next_id,
            byte_size: 256 + descriptor.vertex_function.len() * 16
                + descriptor.fragment_function.len() * 16,
            descriptor,
        };
        self.next_id += 1;
        self.entries.insert(key.clone(), compiled.clone());
        self.touch17(&key);
        while self.entries.len() > self.capacity {
            let victim = self.lru.remove(0);
            self.entries.remove(&victim);
        }
        Ok((compiled, false))
    }

    pub fn stats17(&self) -> (u64, u64) {
        (self.hits, self.misses)
    }

    pub fn len17(&self) -> usize {
        self.entries.len()
    }

    pub fn serialize17(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    pub fn restore17(&mut self, keys: &[String]) -> Round17Result<usize> {
        let mut restored = 0;
        for key in keys {
            let parts: Vec<&str> = key.split('|').collect();
            if parts.len() != 6 {
                return Err(err_pipeline("serialized key has wrong field count"));
            }
            let descriptor = PipelineDescriptor17 {
                vertex_function: parts[0].into(),
                fragment_function: parts[1].into(),
                color_format: parts[2].into(),
                depth_format: parts[3].into(),
                sample_count: parts[4]
                    .parse()
                    .map_err(|_| err_pipeline("bad sample count in key"))?,
                blend_enabled: parts[5] == "true",
            };
            self.get_or_compile17(descriptor)?;
            restored += 1;
        }
        Ok(restored)
    }
}

// ---------------------------------------------------------------------
// Heap aliasing rules (MTLHeap)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeapType17 {
    Automatic,
    Placement,
    Sparse,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HeapResource17 {
    pub id: String,
    pub offset: u64,
    pub size: u64,
    pub aliasable: bool,
    pub aliased_with: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Heap17 {
    pub heap_type: HeapType17,
    pub size: u64,
    resources: BTreeMap<String, HeapResource17>,
    high_water: u64,
}

const HEAP_ALIGNMENT17: u64 = 256;

fn align_up17(value: u64, alignment: u64) -> u64 {
    value.div_ceil(alignment) * alignment
}

impl Heap17 {
    pub fn new(heap_type: HeapType17, size: u64) -> Round17Result<Self> {
        if size == 0 {
            return Err(err_heap("heap size must be positive"));
        }
        Ok(Self {
            heap_type,
            size,
            resources: BTreeMap::new(),
            high_water: 0,
        })
    }

    pub fn allocate17(&mut self, id: &str, size: u64, aliasable: bool) -> Round17Result<u64> {
        if size == 0 {
            return Err(err_heap("resource size must be positive"));
        }
        if self.resources.contains_key(id) {
            return Err(err_heap("duplicate resource id"));
        }
        let offset = align_up17(self.high_water, HEAP_ALIGNMENT17);
        if offset + size > self.size {
            return Err(err_heap("heap out of space"));
        }
        self.resources.insert(
            id.to_string(),
            HeapResource17 {
                id: id.to_string(),
                offset,
                size,
                aliasable,
                aliased_with: Vec::new(),
            },
        );
        self.high_water = offset + size;
        Ok(offset)
    }

    pub fn allocate_at17(
        &mut self,
        id: &str,
        offset: u64,
        size: u64,
    ) -> Round17Result<()> {
        if self.heap_type != HeapType17::Placement {
            return Err(err_heap("explicit placement requires a placement heap"));
        }
        if offset % HEAP_ALIGNMENT17 != 0 {
            return Err(err_heap("placement offset is not aligned"));
        }
        if offset + size > self.size {
            return Err(err_heap("placement exceeds heap size"));
        }
        if self.resources.contains_key(id) {
            return Err(err_heap("duplicate resource id"));
        }
        for existing in self.resources.values() {
            let overlaps =
                offset < existing.offset + existing.size && existing.offset < offset + size;
            if overlaps && !existing.aliasable {
                return Err(err_heap("placement overlaps a non-aliasable resource"));
            }
        }
        self.resources.insert(
            id.to_string(),
            HeapResource17 {
                id: id.to_string(),
                offset,
                size,
                aliasable: false,
                aliased_with: Vec::new(),
            },
        );
        self.high_water = self.high_water.max(offset + size);
        Ok(())
    }

    pub fn make_aliasable17(&mut self, id: &str) -> Round17Result<()> {
        let resource = self
            .resources
            .get_mut(id)
            .ok_or_else(|| err_heap("unknown resource"))?;
        resource.aliasable = true;
        Ok(())
    }

    pub fn alias17(&mut self, a: &str, b: &str) -> Round17Result<()> {
        let ra = self
            .resources
            .get(a)
            .ok_or_else(|| err_heap("unknown resource"))?
            .clone();
        let rb = self
            .resources
            .get(b)
            .ok_or_else(|| err_heap("unknown resource"))?
            .clone();
        if !ra.aliasable || !rb.aliasable {
            return Err(err_heap("both resources must be aliasable to alias"));
        }
        let overlaps = ra.offset < rb.offset + rb.size && rb.offset < ra.offset + ra.size;
        if !overlaps {
            return Err(err_heap("resources do not overlap"));
        }
        self.resources
            .get_mut(a)
            .unwrap()
            .aliased_with
            .push(b.to_string());
        self.resources
            .get_mut(b)
            .unwrap()
            .aliased_with
            .push(a.to_string());
        Ok(())
    }

    pub fn needs_fence17(&self, a: &str, b: &str) -> Round17Result<bool> {
        let ra = self
            .resources
            .get(a)
            .ok_or_else(|| err_heap("unknown resource"))?;
        let rb = self
            .resources
            .get(b)
            .ok_or_else(|| err_heap("unknown resource"))?;
        Ok(ra.aliased_with.iter().any(|id| id == b)
            || rb.aliased_with.iter().any(|id| id == a))
    }

    pub fn used_bytes17(&self) -> u64 {
        self.high_water
    }

    pub fn resource_count17(&self) -> usize {
        self.resources.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw() -> IndirectCommand17 {
        IndirectCommand17 {
            command_type: IndirectCommandType17::Draw,
            vertex_or_thread_count: 3,
            instance_count: 2,
            base_offset: 0,
            resource_addresses: vec![0x1000],
        }
    }

    #[test]
    fn icb_record_and_execute() {
        let mut buffer = IndirectCommandBuffer17::new(
            vec![IndirectCommandType17::Draw, IndirectCommandType17::Dispatch],
            4,
            true,
        )
        .unwrap();
        buffer.set_command17(0, draw()).unwrap();
        buffer.set_command17(1, draw()).unwrap();
        assert_eq!(buffer.recorded_count17(), 2);
        assert_eq!(buffer.execute_range17(0, 2).unwrap(), [0, 1]);
        assert_eq!(buffer.total_work17(), 12);
        assert!(buffer.execute_range17(0, 3).is_err());
        buffer.reset_range17(0, 1).unwrap();
        assert_eq!(buffer.recorded_count17(), 1);
    }

    #[test]
    fn icb_validation_refusals() {
        let mut buffer =
            IndirectCommandBuffer17::new(vec![IndirectCommandType17::Draw], 2, false).unwrap();
        let mut dispatch = draw();
        dispatch.command_type = IndirectCommandType17::Dispatch;
        assert!(buffer.set_command17(0, dispatch).is_err());
        assert!(buffer.set_command17(2, draw()).is_err());
        let mut bad = draw();
        bad.resource_addresses = vec![0x1001];
        assert!(buffer.set_command17(0, bad).is_err());
        assert!(IndirectCommandBuffer17::new(vec![], 4, false).is_err());
        assert!(buffer.reset_range17(1, 2).is_err());
    }

    #[test]
    fn texture_level_sizes() {
        assert_eq!(
            TextureFormat17::Bc1Rgb.level_size17(64, 64, 0).unwrap(),
            16 * 16 * 8
        );
        assert_eq!(
            TextureFormat17::Bc1Rgb.level_size17(64, 64, 1).unwrap(),
            8 * 8 * 8
        );
        assert_eq!(
            TextureFormat17::Rgba8Unorm.level_size17(10, 10, 0).unwrap(),
            400
        );
        assert_eq!(
            TextureFormat17::Astc8x8.level_size17(64, 64, 0).unwrap(),
            8 * 8 * 16
        );
        assert!(TextureFormat17::Bc3Rgba.is_compressed17());
        assert!(!TextureFormat17::R8Unorm.is_compressed17());
        assert!(TextureFormat17::Bc1Rgb.level_size17(0, 8, 0).is_err());
    }

    #[test]
    fn texture_mip_chain() {
        let total = TextureFormat17::Rgba8Unorm.mip_chain_size17(4, 4).unwrap();
        assert_eq!(total, 64 + 16 + 4);
        let bc = TextureFormat17::Bc1Rgb.mip_chain_size17(4, 4).unwrap();
        assert_eq!(bc, 8 + 8 + 8);
    }

    #[test]
    fn bc1_solid_block_round_trips() {
        let pixels = [BcColor17 { r: 255, g: 0, b: 0 }; 16];
        assert_eq!(bc1_round_trip_error17(&pixels), 0);
        let decoded = decode_bc1_block17(&encode_bc1_block17(&pixels));
        assert!(decoded.iter().all(|p| *p == BcColor17 { r: 255, g: 0, b: 0 }));
    }

    #[test]
    fn bc1_two_color_block() {
        let mut pixels = [BcColor17 { r: 0, g: 0, b: 0 }; 16];
        for pixel in pixels.iter_mut().take(8) {
            *pixel = BcColor17 { r: 255, g: 255, b: 255 };
        }
        let decoded = decode_bc1_block17(&encode_bc1_block17(&pixels));
        assert_eq!(decoded[0], BcColor17 { r: 255, g: 255, b: 255 });
        assert_eq!(decoded[15], BcColor17 { r: 0, g: 0, b: 0 });
        assert_eq!(bc1_round_trip_error17(&pixels), 0);
    }

    fn descriptor(vertex: &str) -> PipelineDescriptor17 {
        PipelineDescriptor17 {
            vertex_function: vertex.into(),
            fragment_function: "frag".into(),
            color_format: "bgra8".into(),
            depth_format: "depth32".into(),
            sample_count: 1,
            blend_enabled: true,
        }
    }

    #[test]
    fn pipeline_cache_hit_miss_and_eviction() {
        let mut cache = PipelineCache17::new(2).unwrap();
        let (first, hit) = cache.get_or_compile17(descriptor("v1")).unwrap();
        assert!(!hit);
        let (again, hit) = cache.get_or_compile17(descriptor("v1")).unwrap();
        assert!(hit);
        assert_eq!(first.id, again.id);
        cache.get_or_compile17(descriptor("v2")).unwrap();
        cache.get_or_compile17(descriptor("v3")).unwrap();
        assert_eq!(cache.len17(), 2);
        assert_eq!(cache.stats17(), (1, 3));
        let (_, hit) = cache.get_or_compile17(descriptor("v1")).unwrap();
        assert!(!hit);
    }

    #[test]
    fn pipeline_cache_serialize_restore() {
        let mut cache = PipelineCache17::new(4).unwrap();
        cache.get_or_compile17(descriptor("v1")).unwrap();
        cache.get_or_compile17(descriptor("v2")).unwrap();
        let keys = cache.serialize17();
        assert_eq!(keys.len(), 2);
        let mut restored = PipelineCache17::new(4).unwrap();
        assert_eq!(restored.restore17(&keys).unwrap(), 2);
        assert_eq!(restored.len17(), 2);
        assert!(restored.restore17(&["bad|key".into()]).is_err());
        assert!(PipelineDescriptor17 {
            sample_count: 3,
            ..descriptor("v")
        }
        .validate17()
        .is_err());
    }

    #[test]
    fn heap_allocation_and_space() {
        let mut heap = Heap17::new(HeapType17::Automatic, 4096).unwrap();
        assert_eq!(heap.allocate17("a", 100, false).unwrap(), 0);
        assert_eq!(heap.allocate17("b", 100, false).unwrap(), 256);
        assert_eq!(heap.used_bytes17(), 356);
        assert!(heap.allocate17("a", 10, false).is_err());
        assert!(heap.allocate17("big", 100_000, false).is_err());
        assert_eq!(heap.resource_count17(), 2);
    }

    #[test]
    fn heap_placement_and_aliasing() {
        let mut heap = Heap17::new(HeapType17::Placement, 8192).unwrap();
        heap.allocate_at17("tex", 0, 2048).unwrap();
        assert!(heap.allocate_at17("overlap", 1024, 512).is_err());
        heap.make_aliasable17("tex").unwrap();
        heap.allocate_at17("buf", 1024, 512).unwrap();
        heap.make_aliasable17("buf").unwrap();
        heap.alias17("tex", "buf").unwrap();
        assert!(heap.needs_fence17("tex", "buf").unwrap());
        assert!(heap.allocate_at17("bad", 100, 256).is_err());
    }

    #[test]
    fn heap_aliasing_refusals() {
        let mut heap = Heap17::new(HeapType17::Placement, 8192).unwrap();
        heap.allocate_at17("a", 0, 1024).unwrap();
        heap.allocate_at17("b", 4096, 1024).unwrap();
        assert!(heap.alias17("a", "b").is_err());
        heap.make_aliasable17("a").unwrap();
        heap.make_aliasable17("b").unwrap();
        assert!(heap.alias17("a", "b").is_err());
        assert!(!heap.needs_fence17("a", "b").unwrap());
        let mut automatic = Heap17::new(HeapType17::Automatic, 1024).unwrap();
        assert!(automatic.allocate_at17("x", 0, 256).is_err());
    }
}
