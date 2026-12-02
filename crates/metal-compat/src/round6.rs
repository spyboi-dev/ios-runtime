//! Round 6 additions (Milestone 81): render-pass load/store
//! actions over a tile-memory model (a pass loads or clears its
//! attachment into tile memory, draws mutate the tile, and the
//! store action decides what reaches the texture, with
//! multisample resolve averaging the samples), trilinear mip
//! sampling with derivative-based LOD, clamped bias, and
//! anisotropic taps along the major axis, argument buffers
//! with tier validation (binding limits per tier, aligned
//! encoding into a byte buffer, decode back), and a pipeline
//! state cache keyed by a hash of the canonical descriptor
//! with LRU eviction and hit/miss accounting.

use crate::round4::{RenderPipelineDesc, Texture2D};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Round6Error {
    InvalidPass(String),
    InvalidSampler(String),
    InvalidArgumentBuffer(String),
    InvalidPipeline(String),
}

pub type Round6Result<T> = Result<T, Round6Error>;

// ---------- render-pass load/store actions ----------

/// What happens to the attachment's previous contents when a
/// pass begins (MTLLoadAction).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadAction6 {
    /// Tile starts as a copy of the texture.
    Load,
    /// Tile starts as the clear color.
    Clear,
    /// Tile starts undefined (modeled as transparent black).
    DontCare,
}

/// What happens to the tile when a pass ends (MTLStoreAction).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreAction6 {
    /// Tile is written back to the texture.
    Store,
    /// Tile is discarded; the texture keeps its old contents.
    DontCare,
    /// Samples are averaged into the resolve texture; the
    /// multisample texture itself is not stored.
    StoreAndMultisampleResolve,
}

/// One render pass over a single color attachment with tile
/// memory. With `sample_count > 1` the tile holds that many
/// samples per pixel; draws write every sample.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderPass6 {
    pub width: u32,
    pub height: u32,
    pub sample_count: u32,
    tile: Vec<u8>,
    pub load_action: LoadAction6,
    pub store_action: StoreAction6,
    pub clear_color: [u8; 4],
    pub draws: u64,
}

impl RenderPass6 {
    /// Begin a pass on `texture`: the tile is seeded per the
    /// load action.
    pub fn begin6(
        texture: &Texture2D,
        sample_count: u32,
        load_action: LoadAction6,
        store_action: StoreAction6,
        clear_color: [u8; 4],
    ) -> Round6Result<Self> {
        if !matches!(sample_count, 1 | 2 | 4 | 8) {
            return Err(Round6Error::InvalidPass(
                "sample count must be 1, 2, 4, or 8".to_string(),
            ));
        }
        if store_action == StoreAction6::StoreAndMultisampleResolve && sample_count == 1 {
            return Err(Round6Error::InvalidPass(
                "multisample resolve needs more than one sample".to_string(),
            ));
        }
        let pixels = texture.width as usize * texture.height as usize;
        let mut tile = vec![0u8; pixels * sample_count as usize * 4];
        match load_action {
            LoadAction6::Load => {
                for p in 0..pixels {
                    let px = texture
                        .pixel((p as u32) % texture.width, (p as u32) / texture.width)
                        .unwrap_or([0, 0, 0, 0]);
                    for s in 0..sample_count as usize {
                        let off = (p * sample_count as usize + s) * 4;
                        tile[off..off + 4].copy_from_slice(&px);
                    }
                }
            }
            LoadAction6::Clear => {
                for chunk in tile.chunks_exact_mut(4) {
                    chunk.copy_from_slice(&clear_color);
                }
            }
            LoadAction6::DontCare => {}
        }
        Ok(Self {
            width: texture.width,
            height: texture.height,
            sample_count,
            tile,
            load_action,
            store_action,
            clear_color,
            draws: 0,
        })
    }

    fn sample_offset(&self, x: u32, y: u32, sample: u32) -> Option<usize> {
        if x >= self.width || y >= self.height || sample >= self.sample_count {
            return None;
        }
        let p = y as usize * self.width as usize + x as usize;
        Some((p * self.sample_count as usize + sample as usize) * 4)
    }

    /// Write one sample of a pixel (a fragment covering that
    /// sample).
    pub fn write_sample6(&mut self, x: u32, y: u32, sample: u32, color: [u8; 4]) -> bool {
        match self.sample_offset(x, y, sample) {
            Some(off) => {
                self.tile[off..off + 4].copy_from_slice(&color);
                self.draws += 1;
                true
            }
            None => false,
        }
    }

    /// Fill a rect, writing every sample.
    pub fn fill_rect6(&mut self, x: u32, y: u32, w: u32, h: u32, color: [u8; 4]) {
        for yy in y..(y + h).min(self.height) {
            for xx in x..(x + w).min(self.width) {
                for s in 0..self.sample_count {
                    if let Some(off) = self.sample_offset(xx, yy, s) {
                        self.tile[off..off + 4].copy_from_slice(&color);
                    }
                }
            }
        }
        self.draws += 1;
    }

    /// The tile's sample 0 at a pixel.
    pub fn tile_pixel6(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        let off = self.sample_offset(x, y, 0)?;
        Some([
            self.tile[off],
            self.tile[off + 1],
            self.tile[off + 2],
            self.tile[off + 3],
        ])
    }

    /// The resolved pixel: the rounded average of the samples.
    pub fn resolved_pixel6(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let mut sum = [0u32; 4];
        for s in 0..self.sample_count {
            let off = self.sample_offset(x, y, s)?;
            for c in 0..4 {
                sum[c] += self.tile[off + c] as u32;
            }
        }
        let n = self.sample_count;
        Some([
            ((sum[0] + n / 2) / n) as u8,
            ((sum[1] + n / 2) / n) as u8,
            ((sum[2] + n / 2) / n) as u8,
            ((sum[3] + n / 2) / n) as u8,
        ])
    }

    /// End the pass: apply the store action and return the
    /// resulting texture. `Store` writes the tile (resolved
    /// when multisampled), `DontCare` returns the original
    /// texture untouched, and resolve returns the averaged
    /// texture.
    pub fn end6(self, original: &Texture2D) -> Round6Result<Texture2D> {
        match self.store_action {
            StoreAction6::DontCare => Ok(original.clone()),
            StoreAction6::Store | StoreAction6::StoreAndMultisampleResolve => {
                let mut pixels = Vec::with_capacity(self.tile.len());
                for y in 0..self.height {
                    for x in 0..self.width {
                        let px = self.resolved_pixel6(x, y).unwrap_or([0, 0, 0, 0]);
                        pixels.extend_from_slice(&px);
                    }
                }
                Texture2D::new(self.width, self.height, pixels)
                    .map_err(|e| Round6Error::InvalidPass(format!("{e:?}")))
            }
        }
    }
}

// ---------- trilinear mip sampling ----------

/// A mipmapped texture with trilinear sampling: the LOD comes
/// from screen-space derivatives, a bias shifts it (clamped
/// to the Metal range -16..=16), and anisotropy takes extra
/// taps along the major axis.
#[derive(Debug, Clone, PartialEq)]
pub struct MipSampler6 {
    levels: Vec<Texture2D>,
    pub lod_bias: f32,
    pub max_anisotropy: u32,
}

impl MipSampler6 {
    pub fn new(base: &Texture2D) -> Round6Result<Self> {
        let count = base.mip_count();
        let mut levels = Vec::with_capacity(count as usize);
        for level in 0..count {
            levels.push(
                base.mip_level(level)
                    .map_err(|e| Round6Error::InvalidSampler(format!("{e:?}")))?,
            );
        }
        Ok(Self {
            levels,
            lod_bias: 0.0,
            max_anisotropy: 1,
        })
    }

    pub fn with_bias(mut self, bias: f32) -> Self {
        self.lod_bias = bias.clamp(-16.0, 16.0);
        self
    }

    pub fn with_max_anisotropy(mut self, max: u32) -> Round6Result<Self> {
        if !matches!(max, 1 | 2 | 4 | 8 | 16) {
            return Err(Round6Error::InvalidSampler(
                "max anisotropy must be 1, 2, 4, 8, or 16".to_string(),
            ));
        }
        self.max_anisotropy = max;
        Ok(self)
    }

    pub fn level_count(&self) -> usize {
        self.levels.len()
    }

    /// The LOD for derivatives in texel units: log2 of the
    /// larger footprint axis, plus bias, clamped to the chain.
    pub fn lod6(&self, dudx: f32, dvdx: f32, dudy: f32, dvdy: f32) -> f32 {
        let base = &self.levels[0];
        let px = ((dudx * base.width as f32).powi(2) + (dvdx * base.height as f32).powi(2)).sqrt();
        let py = ((dudy * base.width as f32).powi(2) + (dvdy * base.height as f32).powi(2)).sqrt();
        let footprint = px.max(py);
        let lod = if footprint <= 1.0 {
            0.0
        } else {
            footprint.log2()
        };
        (lod + self.lod_bias).clamp(0.0, (self.levels.len() - 1) as f32)
    }

    /// The anisotropy ratio: major over minor footprint, at
    /// least 1.
    pub fn anisotropy_ratio6(&self, dudx: f32, dvdx: f32, dudy: f32, dvdy: f32) -> f32 {
        let base = &self.levels[0];
        let px = ((dudx * base.width as f32).powi(2) + (dvdx * base.height as f32).powi(2)).sqrt();
        let py = ((dudy * base.width as f32).powi(2) + (dvdy * base.height as f32).powi(2)).sqrt();
        let (major, minor) = (px.max(py), px.min(py));
        if minor <= 0.0 {
            1.0
        } else {
            (major / minor).max(1.0)
        }
    }

    /// Trilinear sample at an explicit LOD: bilinear on the two
    /// bracketing levels, blended by the LOD fraction.
    pub fn sample_trilinear6(&self, u: f32, v: f32, lod: f32) -> [u8; 4] {
        let lod = lod.clamp(0.0, (self.levels.len() - 1) as f32);
        let lo = lod.floor() as usize;
        let hi = (lo + 1).min(self.levels.len() - 1);
        let frac = lod - lo as f32;
        let a = self.levels[lo].sample_bilinear(u, v);
        if hi == lo || frac == 0.0 {
            return a;
        }
        let b = self.levels[hi].sample_bilinear(u, v);
        let mut out = [0u8; 4];
        for c in 0..4 {
            out[c] = (a[c] as f32 + (b[c] as f32 - a[c] as f32) * frac).round() as u8;
        }
        out
    }

    /// Sample with derivatives: LOD from the footprint (the
    /// minor axis sets the level under anisotropy), taps along
    /// the major axis averaged.
    pub fn sample6(&self, u: f32, v: f32, dudx: f32, dvdx: f32, dudy: f32, dvdy: f32) -> [u8; 4] {
        let base = &self.levels[0];
        let px = ((dudx * base.width as f32).powi(2) + (dvdx * base.height as f32).powi(2)).sqrt();
        let py = ((dudy * base.width as f32).powi(2) + (dvdy * base.height as f32).powi(2)).sqrt();
        let (major, minor) = (px.max(py), px.min(py));
        let ratio = if minor <= 0.0 {
            1.0
        } else {
            (major / minor).max(1.0)
        };
        let taps = (ratio.ceil() as u32).clamp(1, self.max_anisotropy);
        // Under anisotropy the LOD follows the minor axis.
        let lod = if minor <= 1.0 {
            0.0
        } else {
            minor.log2()
        };
        let lod = (lod + self.lod_bias).clamp(0.0, (self.levels.len() - 1) as f32);
        if taps == 1 {
            return self.sample_trilinear6(u, v, lod);
        }
        // Step along the major-axis direction in uv space.
        let (step_u, step_v) = if px >= py {
            (dudx, dvdx)
        } else {
            (dudy, dvdy)
        };
        let mut sum = [0u32; 4];
        for i in 0..taps {
            let offset = (i as f32 + 0.5) / taps as f32 - 0.5;
            let pxv = self.sample_trilinear6(u + step_u * offset, v + step_v * offset, lod);
            for c in 0..4 {
                sum[c] += pxv[c] as u32;
            }
        }
        let n = taps;
        [
            ((sum[0] + n / 2) / n) as u8,
            ((sum[1] + n / 2) / n) as u8,
            ((sum[2] + n / 2) / n) as u8,
            ((sum[3] + n / 2) / n) as u8,
        ]
    }
}

// ---------- argument buffers ----------

/// Argument buffer support tier (MTLArgumentBuffersTier).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgumentTier6 {
    Tier1,
    Tier2,
}

impl ArgumentTier6 {
    /// Per-stage binding limits: (buffers, textures, samplers).
    pub fn limits(&self) -> (usize, usize, usize) {
        match self {
            ArgumentTier6::Tier1 => (31, 31, 16),
            ArgumentTier6::Tier2 => (31, 128, 16),
        }
    }
}

/// One argument-buffer binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgumentBinding6 {
    Buffer { index: usize, offset: u64, length: u64 },
    Texture { index: usize, texture_id: u64 },
    Sampler { index: usize, sampler_id: u64 },
}

/// An argument buffer: bindings encoded at 8-byte-aligned
/// slots in a byte buffer, validated against the tier limits.
#[derive(Debug, Clone, PartialEq)]
pub struct ArgumentBuffer6 {
    pub tier: ArgumentTier6,
    bytes: Vec<u8>,
    bindings: Vec<ArgumentBinding6>,
}

const SLOT: usize = 24; // kind u64 + two u64 payloads

impl ArgumentBuffer6 {
    pub fn new(tier: ArgumentTier6) -> Self {
        Self {
            tier,
            bytes: Vec::new(),
            bindings: Vec::new(),
        }
    }

    fn kind_count(&self, kind: u8) -> usize {
        self.bindings
            .iter()
            .filter(|b| match (b, kind) {
                (ArgumentBinding6::Buffer { .. }, 0) => true,
                (ArgumentBinding6::Texture { .. }, 1) => true,
                (ArgumentBinding6::Sampler { .. }, 2) => true,
                _ => false,
            })
            .count()
    }

    /// Add a binding. Indices must be unique per kind and
    /// inside the tier limit; buffer offsets must be
    /// 16-byte aligned (the Metal buffer alignment rule).
    pub fn add6(&mut self, binding: ArgumentBinding6) -> Round6Result<()> {
        let (max_buffers, max_textures, max_samplers) = self.tier.limits();
        let (kind, index, limit) = match binding {
            ArgumentBinding6::Buffer { index, offset, .. } => {
                if offset % 16 != 0 {
                    return Err(Round6Error::InvalidArgumentBuffer(
                        "buffer offset must be 16-byte aligned".to_string(),
                    ));
                }
                (0u8, index, max_buffers)
            }
            ArgumentBinding6::Texture { index, .. } => (1u8, index, max_textures),
            ArgumentBinding6::Sampler { index, .. } => (2u8, index, max_samplers),
        };
        if index >= limit {
            return Err(Round6Error::InvalidArgumentBuffer(format!(
                "index {index} exceeds the tier limit {limit}"
            )));
        }
        let duplicate = self.bindings.iter().any(|b| match (b, &binding) {
            (ArgumentBinding6::Buffer { index: i, .. }, ArgumentBinding6::Buffer { index: j, .. }) => i == j,
            (ArgumentBinding6::Texture { index: i, .. }, ArgumentBinding6::Texture { index: j, .. }) => i == j,
            (ArgumentBinding6::Sampler { index: i, .. }, ArgumentBinding6::Sampler { index: j, .. }) => i == j,
            _ => false,
        });
        if duplicate {
            return Err(Round6Error::InvalidArgumentBuffer(format!(
                "duplicate binding at index {index}"
            )));
        }
        let _ = self.kind_count(kind);
        // Encode: kind, index, payload a, payload b as u64s
        // (kind and index share the first slot's low bytes via
        // separate fields; the slot is 24 bytes: kind+index
        // packed, then two payloads).
        let (payload_a, payload_b) = match binding {
            ArgumentBinding6::Buffer { offset, length, .. } => (offset, length),
            ArgumentBinding6::Texture { texture_id, .. } => (texture_id, 0),
            ArgumentBinding6::Sampler { sampler_id, .. } => (sampler_id, 0),
        };
        let header = (kind as u64) | ((index as u64) << 8);
        self.bytes.extend_from_slice(&header.to_le_bytes());
        self.bytes.extend_from_slice(&payload_a.to_le_bytes());
        self.bytes.extend_from_slice(&payload_b.to_le_bytes());
        self.bindings.push(binding);
        Ok(())
    }

    pub fn binding_count(&self) -> usize {
        self.bindings.len()
    }

    pub fn encoded_len(&self) -> usize {
        self.bytes.len()
    }

    /// Decode the byte buffer back into bindings; the round
    /// trip must reproduce the added bindings exactly.
    pub fn decode6(bytes: &[u8]) -> Round6Result<Vec<ArgumentBinding6>> {
        if bytes.len() % SLOT != 0 {
            return Err(Round6Error::InvalidArgumentBuffer(
                "encoded length is not a whole number of slots".to_string(),
            ));
        }
        let mut out = Vec::new();
        for slot in bytes.chunks_exact(SLOT) {
            let header = u64::from_le_bytes(slot[0..8].try_into().unwrap());
            let kind = (header & 0xff) as u8;
            let index = (header >> 8) as usize;
            let a = u64::from_le_bytes(slot[8..16].try_into().unwrap());
            let b = u64::from_le_bytes(slot[16..24].try_into().unwrap());
            out.push(match kind {
                0 => ArgumentBinding6::Buffer {
                    index,
                    offset: a,
                    length: b,
                },
                1 => ArgumentBinding6::Texture {
                    index,
                    texture_id: a,
                },
                2 => ArgumentBinding6::Sampler {
                    index,
                    sampler_id: a,
                },
                _ => {
                    return Err(Round6Error::InvalidArgumentBuffer(format!(
                        "unknown binding kind {kind}"
                    )))
                }
            });
        }
        Ok(out)
    }

    pub fn encoded(&self) -> &[u8] {
        &self.bytes
    }
}

// ---------- pipeline state cache ----------

/// The canonical cache key of a pipeline descriptor: FNV-1a
/// over its fields in a fixed order (the name is not part of
/// the key; two names with equal state share an entry).
pub fn pipeline_key6(desc: &RenderPipelineDesc) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |bytes: &[u8]| {
        for &byte in bytes {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    mix(desc.vertex_fn.as_bytes());
    mix(&[0xff]);
    mix(desc.fragment_fn.as_bytes());
    mix(&[0xff]);
    mix(&desc.color_attachments.to_le_bytes());
    mix(&desc.sample_count.to_le_bytes());
    match desc.depth_format {
        Some(format) => mix(&[1, format.bytes_per_pixel() as u8]),
        None => mix(&[0]),
    }
    hash
}

/// A bounded LRU cache of compiled pipeline states keyed by
/// descriptor hash, with hit/miss accounting.
#[derive(Debug, Clone, PartialEq)]
pub struct PipelineCache6 {
    capacity: usize,
    entries: HashMap<u64, RenderPipelineDesc>,
    order: Vec<u64>,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

impl PipelineCache6 {
    pub fn new(capacity: usize) -> Round6Result<Self> {
        if capacity == 0 {
            return Err(Round6Error::InvalidPipeline(
                "cache capacity must be positive".to_string(),
            ));
        }
        Ok(Self {
            capacity,
            entries: HashMap::new(),
            order: Vec::new(),
            hits: 0,
            misses: 0,
            evictions: 0,
        })
    }

    /// Look up a descriptor; on a miss, compile (store) it,
    /// evicting the least recently used entry when full.
    /// Returns true on a hit.
    pub fn get_or_create6(&mut self, desc: &RenderPipelineDesc) -> bool {
        let key = pipeline_key6(desc);
        if self.entries.contains_key(&key) {
            self.hits += 1;
            self.order.retain(|k| *k != key);
            self.order.push(key);
            return true;
        }
        self.misses += 1;
        if self.entries.len() >= self.capacity {
            let evict = self.order.remove(0);
            self.entries.remove(&evict);
            self.evictions += 1;
        }
        self.entries.insert(key, desc.clone());
        self.order.push(key);
        false
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn hit_rate6(&self) -> f64 {
        let total = self.hits + self.misses;
        if total == 0 {
            0.0
        } else {
            self.hits as f64 / total as f64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texture_2x2() -> Texture2D {
        Texture2D::new(
            2,
            2,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, //
                0, 0, 255, 255, 255, 255, 255, 255,
            ],
        )
        .unwrap()
    }

    #[test]
    fn load_and_clear_seed_the_tile() {
        let tex = texture_2x2();
        let pass = RenderPass6::begin6(
            &tex,
            1,
            LoadAction6::Load,
            StoreAction6::Store,
            [0, 0, 0, 255],
        )
        .unwrap();
        assert_eq!(pass.tile_pixel6(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(pass.tile_pixel6(1, 1), Some([255, 255, 255, 255]));

        let cleared = RenderPass6::begin6(
            &tex,
            1,
            LoadAction6::Clear,
            StoreAction6::Store,
            [10, 20, 30, 255],
        )
        .unwrap();
        assert_eq!(cleared.tile_pixel6(1, 0), Some([10, 20, 30, 255]));
    }

    #[test]
    fn store_actions_decide_what_survives() {
        let tex = texture_2x2();
        // Store: the draw lands.
        let mut pass = RenderPass6::begin6(
            &tex,
            1,
            LoadAction6::Load,
            StoreAction6::Store,
            [0, 0, 0, 255],
        )
        .unwrap();
        pass.fill_rect6(0, 0, 1, 1, [1, 2, 3, 255]);
        let out = pass.end6(&tex).unwrap();
        assert_eq!(out.pixel(0, 0), Some([1, 2, 3, 255]));
        assert_eq!(out.pixel(1, 0), Some([0, 255, 0, 255]));

        // DontCare store: the texture is untouched.
        let mut pass = RenderPass6::begin6(
            &tex,
            1,
            LoadAction6::Clear,
            StoreAction6::DontCare,
            [9, 9, 9, 255],
        )
        .unwrap();
        pass.fill_rect6(0, 0, 2, 2, [5, 5, 5, 255]);
        let out = pass.end6(&tex).unwrap();
        assert_eq!(out.pixel(0, 0), Some([255, 0, 0, 255]));
    }

    #[test]
    fn multisample_resolve_averages_samples() {
        let tex = texture_2x2();
        let mut pass = RenderPass6::begin6(
            &tex,
            4,
            LoadAction6::Clear,
            StoreAction6::StoreAndMultisampleResolve,
            [0, 0, 0, 255],
        )
        .unwrap();
        // Two of four samples red at pixel (0,0).
        pass.write_sample6(0, 0, 0, [255, 0, 0, 255]);
        pass.write_sample6(0, 0, 1, [255, 0, 0, 255]);
        // Resolved: r = (255+255+0+0 + 2) / 4 = 128.
        assert_eq!(pass.resolved_pixel6(0, 0), Some([128, 0, 0, 255]));
        let out = pass.end6(&tex).unwrap();
        assert_eq!(out.pixel(0, 0), Some([128, 0, 0, 255]));
        assert_eq!(out.pixel(1, 1), Some([0, 0, 0, 255]));
        // Resolve with one sample is refused.
        assert!(RenderPass6::begin6(
            &tex,
            1,
            LoadAction6::Load,
            StoreAction6::StoreAndMultisampleResolve,
            [0, 0, 0, 255],
        )
        .is_err());
    }

    #[test]
    fn lod_from_derivatives_and_bias() {
        // 8x8 texture: red left half, blue right half.
        let mut pixels = Vec::new();
        for _y in 0..8 {
            for x in 0..8 {
                if x < 4 {
                    pixels.extend_from_slice(&[255, 0, 0, 255]);
                } else {
                    pixels.extend_from_slice(&[0, 0, 255, 255]);
                }
            }
        }
        let tex = Texture2D::new(8, 8, pixels).unwrap();
        let sampler = MipSampler6::new(&tex).unwrap();
        assert_eq!(sampler.level_count(), 4);
        // One texel per pixel: LOD 0.
        assert_eq!(sampler.lod6(1.0 / 8.0, 0.0, 0.0, 1.0 / 8.0), 0.0);
        // Four texels per pixel: LOD 2.
        assert!((sampler.lod6(0.5, 0.0, 0.0, 0.5) - 2.0).abs() < 1e-6);
        // Bias shifts and clamps.
        let biased = MipSampler6::new(&tex).unwrap().with_bias(1.5);
        assert!((biased.lod6(1.0 / 8.0, 0.0, 0.0, 1.0 / 8.0) - 1.5).abs() < 1e-6);
        let clamped = MipSampler6::new(&tex).unwrap().with_bias(100.0);
        assert_eq!(clamped.lod_bias, 16.0);
        assert_eq!(clamped.lod6(0.5, 0.0, 0.0, 0.5), 3.0);
    }

    #[test]
    fn trilinear_blends_levels() {
        let mut pixels = Vec::new();
        for _y in 0..8 {
            for x in 0..8 {
                if x < 4 {
                    pixels.extend_from_slice(&[255, 0, 0, 255]);
                } else {
                    pixels.extend_from_slice(&[0, 0, 255, 255]);
                }
            }
        }
        let tex = Texture2D::new(8, 8, pixels).unwrap();
        let sampler = MipSampler6::new(&tex).unwrap();
        // Deep in the red half at LOD 0: pure red.
        assert_eq!(sampler.sample_trilinear6(0.25, 0.5, 0.0), [255, 0, 0, 255]);
        // At the coarsest level (1x1) the box-filter average
        // truncates: (255+255+0+0)/4 = 127 per mixed channel.
        assert_eq!(sampler.sample_trilinear6(0.25, 0.5, 3.0), [127, 0, 127, 255]);
        // LOD 2.5 blends level 2 (2x2: red, blue columns) with
        // level 3: red side gives 255 + (127-255)/2 = 191,
        // blue 0 + 127/2 = 64 after rounding.
        assert_eq!(sampler.sample_trilinear6(0.25, 0.5, 2.5), [191, 0, 64, 255]);
    }

    #[test]
    fn anisotropic_sampling_uses_minor_axis_lod() {
        let mut pixels = Vec::new();
        for _y in 0..8 {
            for x in 0..8 {
                if x < 4 {
                    pixels.extend_from_slice(&[255, 0, 0, 255]);
                } else {
                    pixels.extend_from_slice(&[0, 0, 255, 255]);
                }
            }
        }
        let tex = Texture2D::new(8, 8, pixels).unwrap();
        let sampler = MipSampler6::new(&tex)
            .unwrap()
            .with_max_anisotropy(4)
            .unwrap();
        // Stretch 8x along u, 1x along v: ratio 8, capped to
        // 4 taps, LOD from the minor axis = 0.
        assert!((sampler.anisotropy_ratio6(1.0, 0.0, 0.0, 0.125) - 8.0).abs() < 1e-6);
        // Sampling at u=0.5 (the red/blue boundary): taps spread
        // across the boundary and average red and blue.
        let c = sampler.sample6(0.5, 0.5, 1.0, 0.0, 0.0, 0.125);
        assert!(c[0] > 0 && c[2] > 0, "expected a blend, got {c:?}");
        // Bad anisotropy errors.
        assert!(MipSampler6::new(&tex).unwrap().with_max_anisotropy(3).is_err());
    }

    #[test]
    fn argument_buffer_validates_and_round_trips() {
        let mut ab = ArgumentBuffer6::new(ArgumentTier6::Tier1);
        ab.add6(ArgumentBinding6::Buffer {
            index: 0,
            offset: 256,
            length: 1024,
        })
        .unwrap();
        ab.add6(ArgumentBinding6::Texture {
            index: 3,
            texture_id: 42,
        })
        .unwrap();
        ab.add6(ArgumentBinding6::Sampler {
            index: 0,
            sampler_id: 7,
        })
        .unwrap();
        assert_eq!(ab.encoded_len(), 72);
        let decoded = ArgumentBuffer6::decode6(ab.encoded()).unwrap();
        assert_eq!(decoded.len(), 3);
        assert_eq!(
            decoded[0],
            ArgumentBinding6::Buffer {
                index: 0,
                offset: 256,
                length: 1024
            }
        );
        assert_eq!(
            decoded[1],
            ArgumentBinding6::Texture {
                index: 3,
                texture_id: 42
            }
        );
        // Unaligned buffer offset refused.
        assert!(ab
            .add6(ArgumentBinding6::Buffer {
                index: 1,
                offset: 8,
                length: 16,
            })
            .is_err());
        // Duplicate index refused.
        assert!(ab
            .add6(ArgumentBinding6::Texture {
                index: 3,
                texture_id: 1,
            })
            .is_err());
        // Tier 1 texture limit is 31: index 31 refused, and
        // Tier 2 allows it.
        assert!(ab
            .add6(ArgumentBinding6::Texture {
                index: 31,
                texture_id: 1,
            })
            .is_err());
        let mut ab2 = ArgumentBuffer6::new(ArgumentTier6::Tier2);
        assert!(ab2
            .add6(ArgumentBinding6::Texture {
                index: 31,
                texture_id: 1,
            })
            .is_ok());
        // Truncated bytes refused.
        assert!(ArgumentBuffer6::decode6(&[0u8; 10]).is_err());
    }

    #[test]
    fn pipeline_cache_hits_and_evicts() {
        let desc = |name: &str, samples: u32| RenderPipelineDesc {
            name: name.to_string(),
            vertex_fn: "vs".to_string(),
            fragment_fn: "fs".to_string(),
            color_attachments: 1,
            sample_count: samples,
            depth_format: None,
        };
        let mut cache = PipelineCache6::new(2).unwrap();
        assert!(!cache.get_or_create6(&desc("a", 1)));
        // Same state under another name hits (name is not keyed).
        assert!(cache.get_or_create6(&desc("b", 1)));
        assert_eq!(cache.hits, 1);
        assert_eq!(cache.misses, 1);
        // A different sample count is a different pipeline.
        assert!(!cache.get_or_create6(&desc("c", 4)));
        assert_eq!(cache.len(), 2);
        // Inserting a third distinct state evicts the LRU (the
        // sample-1 pipeline was touched by the hit, so the
        // sample-4 one is older... order: key1 (touched), key4;
        // inserting key2 evicts key1).
        let mut desc2 = desc("d", 1);
        desc2.color_attachments = 2;
        assert!(!cache.get_or_create6(&desc2));
        assert_eq!(cache.evictions, 1);
        assert_eq!(cache.len(), 2);
        // The evicted pipeline misses again.
        assert!(!cache.get_or_create6(&desc("a", 1)));
        assert!((cache.hit_rate6() - 1.0 / 5.0).abs() < 1e-9);
        assert!(PipelineCache6::new(0).is_err());
    }
}
