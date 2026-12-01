//! Round 4 additions (Milestone 68): pipelines round 3 (a
//! render pipeline library with descriptor validation and
//! memory estimates), textures round 3 (RGBA textures with real
//! mip downsampling and bilinear sampling), compute round 3
//! (dispatch planning with waste accounting, planned kernel
//! runs on the CPU kernel runner), and shaders round 3
//! (kernel reflection, input validation, deterministic kernel
//! digests). No GPU work happens here; compute runs through the
//! existing CPU kernel interpreter.

use crate::msl::{MslError, MslKernel};
use crate::round3::PixelFormat;
use std::collections::{HashMap, HashSet};

#[derive(Debug)]
pub enum Round4Error {
    InvalidPipeline(String),
    UnknownFunction(String),
    DuplicatePipeline(String),
    InvalidTexture(String),
    InvalidDispatch(String),
    MissingInput(String),
    Kernel(MslError),
}

impl From<MslError> for Round4Error {
    fn from(e: MslError) -> Self {
        Round4Error::Kernel(e)
    }
}

pub type Round4Result<T> = Result<T, Round4Error>;

// ---------- pipelines round 3 ----------

/// A render pipeline descriptor: the two shader functions it
/// binds, how many color attachments it writes, its MSAA sample
/// count, and an optional depth format.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderPipelineDesc {
    pub name: String,
    pub vertex_fn: String,
    pub fragment_fn: String,
    pub color_attachments: u32,
    pub sample_count: u32,
    pub depth_format: Option<PixelFormat>,
}

/// Render pipeline states built against a set of registered
/// shader functions.
#[derive(Debug, Default)]
pub struct PipelineLibrary {
    functions: HashSet<String>,
    pipelines: HashMap<String, RenderPipelineDesc>,
}

impl PipelineLibrary {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_function(&mut self, name: &str) {
        self.functions.insert(name.to_string());
    }

    pub fn function_count(&self) -> usize {
        self.functions.len()
    }

    /// Validate and store a pipeline. Both functions must be
    /// registered, color attachments must be 1..=8, the sample
    /// count must be 1, 2, 4, or 8, and the name must be new.
    pub fn create_pipeline(&mut self, desc: RenderPipelineDesc) -> Round4Result<()> {
        if !self.functions.contains(&desc.vertex_fn) {
            return Err(Round4Error::UnknownFunction(desc.vertex_fn.clone()));
        }
        if !self.functions.contains(&desc.fragment_fn) {
            return Err(Round4Error::UnknownFunction(desc.fragment_fn.clone()));
        }
        if desc.color_attachments == 0 || desc.color_attachments > 8 {
            return Err(Round4Error::InvalidPipeline(
                "color attachments must be 1 to 8".to_string(),
            ));
        }
        if !matches!(desc.sample_count, 1 | 2 | 4 | 8) {
            return Err(Round4Error::InvalidPipeline(
                "sample count must be 1, 2, 4, or 8".to_string(),
            ));
        }
        if self.pipelines.contains_key(&desc.name) {
            return Err(Round4Error::DuplicatePipeline(desc.name.clone()));
        }
        self.pipelines.insert(desc.name.clone(), desc);
        Ok(())
    }

    pub fn pipeline_count(&self) -> usize {
        self.pipelines.len()
    }

    pub fn get(&self, name: &str) -> Option<&RenderPipelineDesc> {
        self.pipelines.get(name)
    }
}

/// Framebuffer memory for one frame of this pipeline at
/// `width` x `height`: every color attachment plus the depth
/// attachment when present, scaled by the sample count.
pub fn pipeline_memory_estimate(desc: &RenderPipelineDesc, width: u32, height: u32) -> u64 {
    let pixels = width as u64 * height as u64;
    let samples = desc.sample_count.max(1) as u64;
    let color = desc.color_attachments as u64 * pixels * 4 * samples;
    let depth = match desc.depth_format {
        Some(format) => pixels * format.bytes_per_pixel() as u64 * samples,
        None => 0,
    };
    color + depth
}

// ---------- textures round 3 ----------

/// An RGBA8 texture with real pixel data.
#[derive(Debug, Clone, PartialEq)]
pub struct Texture2D {
    pub width: u32,
    pub height: u32,
    pixels: Vec<u8>,
}

impl Texture2D {
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Round4Result<Self> {
        if width == 0 || height == 0 {
            return Err(Round4Error::InvalidTexture(
                "texture dimensions must be positive".to_string(),
            ));
        }
        if pixels.len() != width as usize * height as usize * 4 {
            return Err(Round4Error::InvalidTexture(
                "pixel buffer must hold width*height RGBA pixels".to_string(),
            ));
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        Some([
            self.pixels[i],
            self.pixels[i + 1],
            self.pixels[i + 2],
            self.pixels[i + 3],
        ])
    }

    /// How many mip levels this texture can have, base level
    /// included: floor(log2(max(width, height))) + 1.
    pub fn mip_count(&self) -> u32 {
        let max_dim = self.width.max(self.height);
        32 - max_dim.leading_zeros()
    }

    /// The texture downsampled to mip `level` by repeated 2x2
    /// box averaging (edge texels clamp). Level 0 is the
    /// texture itself.
    pub fn mip_level(&self, level: u32) -> Round4Result<Texture2D> {
        if level >= self.mip_count() {
            return Err(Round4Error::InvalidTexture(
                "mip level out of range".to_string(),
            ));
        }
        let mut current = self.clone();
        for _ in 0..level {
            current = current.downsample_half();
        }
        Ok(current)
    }

    fn downsample_half(&self) -> Texture2D {
        let w = (self.width / 2).max(1);
        let h = (self.height / 2).max(1);
        let mut out = Vec::with_capacity(w as usize * h as usize * 4);
        for y in 0..h {
            for x in 0..w {
                let mut sum = [0u32; 4];
                for dy in 0..2u32 {
                    for dx in 0..2u32 {
                        let sx = (x * 2 + dx).min(self.width - 1);
                        let sy = (y * 2 + dy).min(self.height - 1);
                        let px = self.pixel(sx, sy).unwrap_or([0, 0, 0, 0]);
                        for c in 0..4 {
                            sum[c] += px[c] as u32;
                        }
                    }
                }
                out.extend_from_slice(&[
                    (sum[0] / 4) as u8,
                    (sum[1] / 4) as u8,
                    (sum[2] / 4) as u8,
                    (sum[3] / 4) as u8,
                ]);
            }
        }
        Texture2D {
            width: w,
            height: h,
            pixels: out,
        }
    }

    /// Bilinear sample at normalized (u, v), clamped to the
    /// edges. Texel centers sit at (i + 0.5) / size.
    pub fn sample_bilinear(&self, u: f32, v: f32) -> [u8; 4] {
        let fx = (u.clamp(0.0, 1.0) * self.width as f32 - 0.5).max(0.0);
        let fy = (v.clamp(0.0, 1.0) * self.height as f32 - 0.5).max(0.0);
        let x0 = (fx.floor() as u32).min(self.width - 1);
        let y0 = (fy.floor() as u32).min(self.height - 1);
        let x1 = (x0 + 1).min(self.width - 1);
        let y1 = (y0 + 1).min(self.height - 1);
        let tx = fx - x0 as f32;
        let ty = fy - y0 as f32;
        let p00 = self.pixel(x0, y0).unwrap_or([0, 0, 0, 0]);
        let p10 = self.pixel(x1, y0).unwrap_or([0, 0, 0, 0]);
        let p01 = self.pixel(x0, y1).unwrap_or([0, 0, 0, 0]);
        let p11 = self.pixel(x1, y1).unwrap_or([0, 0, 0, 0]);
        let mut out = [0u8; 4];
        for c in 0..4 {
            let top = p00[c] as f32 + (p10[c] as f32 - p00[c] as f32) * tx;
            let bottom = p01[c] as f32 + (p11[c] as f32 - p01[c] as f32) * tx;
            out[c] = (top + (bottom - top) * ty).round() as u8;
        }
        out
    }

    /// The per-channel average over every texel.
    pub fn average_color(&self) -> [u8; 4] {
        let mut sum = [0u64; 4];
        for px in self.pixels.chunks_exact(4) {
            for c in 0..4 {
                sum[c] += px[c] as u64;
            }
        }
        let n = (self.width as u64 * self.height as u64).max(1);
        [
            (sum[0] / n) as u8,
            (sum[1] / n) as u8,
            (sum[2] / n) as u8,
            (sum[3] / n) as u8,
        ]
    }
}

// ---------- compute round 3 ----------

/// A dispatch plan for `elements` work items at a fixed
/// threadgroup size: how many groups run, how many threads that
/// launches, and how many of them have no element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComputePlan {
    pub elements: u32,
    pub threadgroup: u32,
    pub groups: u32,
    pub capacity: u32,
    pub wasted: u32,
}

pub fn plan_compute(elements: u32, threadgroup: u32) -> Round4Result<ComputePlan> {
    if threadgroup == 0 || threadgroup > 1024 {
        return Err(Round4Error::InvalidDispatch(
            "threadgroup must hold 1 to 1024 threads".to_string(),
        ));
    }
    let groups = elements.div_ceil(threadgroup);
    let capacity = groups * threadgroup;
    Ok(ComputePlan {
        elements,
        threadgroup,
        groups,
        capacity,
        wasted: capacity - elements,
    })
}

/// Validate the kernel's inputs, run it on the CPU kernel
/// runner for `elements` threads, and return the outputs with
/// the dispatch plan.
pub fn run_kernel_planned(
    kernel: &MslKernel,
    inputs: &HashMap<String, Vec<f32>>,
    elements: u32,
    threadgroup: u32,
) -> Round4Result<(Vec<f32>, ComputePlan)> {
    let plan = plan_compute(elements, threadgroup)?;
    validate_inputs(kernel, inputs)?;
    let outputs = kernel.run(inputs, elements as usize)?;
    Ok((outputs, plan))
}

/// Running totals over planned dispatches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KernelStats {
    pub runs: u64,
    pub total_elements: u64,
    pub total_wasted: u64,
}

impl KernelStats {
    pub fn record(&mut self, plan: &ComputePlan) {
        self.runs += 1;
        self.total_elements += plan.elements as u64;
        self.total_wasted += plan.wasted as u64;
    }

    /// Wasted threads as a fraction of launched threads.
    pub fn waste_fraction(&self) -> f64 {
        let launched = self.total_elements + self.total_wasted;
        if launched == 0 {
            0.0
        } else {
            self.total_wasted as f64 / launched as f64
        }
    }
}

// ---------- shaders round 3 ----------

/// What a kernel declares: its buffers with writable flags and
/// the name of its thread-index parameter.
#[derive(Debug, Clone, PartialEq)]
pub struct ShaderReflection {
    pub name: String,
    pub buffers: Vec<(String, bool)>,
    pub index_param: String,
    pub read_count: usize,
    pub writable_count: usize,
}

pub fn reflect_kernel(kernel: &MslKernel) -> ShaderReflection {
    let buffers: Vec<(String, bool)> = kernel
        .buffers
        .iter()
        .map(|b| (b.name.clone(), b.writable))
        .collect();
    let writable_count = buffers.iter().filter(|(_, w)| *w).count();
    ShaderReflection {
        name: kernel.name.clone(),
        read_count: buffers.len() - writable_count,
        writable_count,
        buffers,
        index_param: kernel.index_param.clone(),
    }
}

/// Every buffer the kernel reads must be provided, and all
/// provided buffers must have the same length. Writable buffers
/// are produced by the kernel and need no input.
pub fn validate_inputs(
    kernel: &MslKernel,
    inputs: &HashMap<String, Vec<f32>>,
) -> Round4Result<()> {
    let mut expected_len: Option<usize> = None;
    for buffer in &kernel.buffers {
        if buffer.writable {
            continue;
        }
        let Some(values) = inputs.get(&buffer.name) else {
            return Err(Round4Error::MissingInput(buffer.name.clone()));
        };
        match expected_len {
            None => expected_len = Some(values.len()),
            Some(len) if len != values.len() => {
                return Err(Round4Error::InvalidDispatch(format!(
                    "input {} has {} elements, expected {}",
                    buffer.name,
                    values.len(),
                    len
                )));
            }
            _ => {}
        }
    }
    Ok(())
}

/// The same kernel under a new name.
pub fn rename_kernel(kernel: &MslKernel, new_name: &str) -> MslKernel {
    let mut renamed = kernel.clone();
    renamed.name = new_name.to_string();
    renamed
}

/// A deterministic FNV-1a digest over the kernel's name, buffer
/// declarations, and index parameter. Two kernels with the same
/// declarations digest the same.
pub fn kernel_digest(kernel: &MslKernel) -> u64 {
    const OFFSET: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x100000001b3;
    let mut hash = OFFSET;
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            hash ^= *b as u64;
            hash = hash.wrapping_mul(PRIME);
        }
    };
    feed(kernel.name.as_bytes());
    feed(&[0]);
    for buffer in &kernel.buffers {
        feed(buffer.name.as_bytes());
        feed(&[buffer.writable as u8]);
    }
    feed(&[0]);
    feed(kernel.index_param.as_bytes());
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    const SQUARE_KERNEL: &str = r#"
        kernel void square(device const float *a [[buffer(0)]], device float *out [[buffer(1)]], uint gid [[thread_position_in_grid]]) {
            out[gid] = a[gid] * a[gid];
        }
    "#;

    fn square_kernel() -> MslKernel {
        MslKernel::parse(SQUARE_KERNEL).unwrap()
    }

    #[test]
    fn pipeline_library_validates_descriptors() {
        let mut lib = PipelineLibrary::new();
        lib.register_function("vertex_main");
        lib.register_function("fragment_main");
        let desc = RenderPipelineDesc {
            name: "main".to_string(),
            vertex_fn: "vertex_main".to_string(),
            fragment_fn: "fragment_main".to_string(),
            color_attachments: 1,
            sample_count: 4,
            depth_format: Some(PixelFormat::Depth32Float),
        };
        lib.create_pipeline(desc.clone()).unwrap();
        assert_eq!(lib.pipeline_count(), 1);
        // Duplicate name.
        assert!(matches!(
            lib.create_pipeline(desc.clone()),
            Err(Round4Error::DuplicatePipeline(_))
        ));
        // Unknown function.
        let mut bad = desc.clone();
        bad.name = "other".to_string();
        bad.fragment_fn = "missing".to_string();
        assert!(matches!(
            lib.create_pipeline(bad),
            Err(Round4Error::UnknownFunction(_))
        ));
        // Bad sample count.
        let mut bad = desc.clone();
        bad.name = "other".to_string();
        bad.sample_count = 3;
        assert!(matches!(
            lib.create_pipeline(bad),
            Err(Round4Error::InvalidPipeline(_))
        ));
        // 100x50, 1 attachment, 4 samples, depth: (100*50*4*4)*2.
        assert_eq!(pipeline_memory_estimate(&desc, 100, 50), 160_000);
    }

    #[test]
    fn texture_mips_and_sampling_are_exact() {
        // 2x2: red, green / blue, white.
        let tex = Texture2D::new(
            2,
            2,
            vec![
                255, 0, 0, 255, //
                0, 255, 0, 255, //
                0, 0, 255, 255, //
                255, 255, 255, 255,
            ],
        )
        .unwrap();
        assert_eq!(tex.mip_count(), 2);
        let mip1 = tex.mip_level(1).unwrap();
        assert_eq!((mip1.width, mip1.height), (1, 1));
        // Each channel sums to 510 over 4 texels: 127.
        assert_eq!(mip1.pixel(0, 0), Some([127, 127, 127, 255]));
        assert_eq!(tex.average_color(), [127, 127, 127, 255]);
        // Center of the 2x2 blends all four equally.
        assert_eq!(tex.sample_bilinear(0.5, 0.5), [128, 128, 128, 255]);
        // Corner sample clamps to the first texel.
        assert_eq!(tex.sample_bilinear(0.0, 0.0), [255, 0, 0, 255]);
        assert!(tex.mip_level(2).is_err());
        assert!(Texture2D::new(2, 2, vec![0u8; 8]).is_err());
    }

    #[test]
    fn compute_plans_count_waste() {
        let plan = plan_compute(100, 32).unwrap();
        assert_eq!(plan.groups, 4);
        assert_eq!(plan.capacity, 128);
        assert_eq!(plan.wasted, 28);
        assert!(plan_compute(100, 0).is_err());
        assert!(plan_compute(100, 2048).is_err());

        let mut stats = KernelStats::default();
        stats.record(&plan);
        stats.record(&plan_compute(64, 64).unwrap());
        assert_eq!(stats.runs, 2);
        assert_eq!(stats.total_elements, 164);
        assert_eq!(stats.total_wasted, 28);
        assert!((stats.waste_fraction() - 28.0 / 192.0).abs() < 1e-9);
    }

    #[test]
    fn planned_kernel_run_produces_squares() {
        let kernel = square_kernel();
        let mut inputs = HashMap::new();
        inputs.insert("a".to_string(), vec![1.0f32, 2.0, 3.0, 4.0]);
        let (outputs, plan) = run_kernel_planned(&kernel, &inputs, 4, 2).unwrap();
        assert_eq!(outputs, vec![1.0, 4.0, 9.0, 16.0]);
        assert_eq!(plan.wasted, 0);
        // Missing input is a typed error.
        let empty = HashMap::new();
        assert!(matches!(
            run_kernel_planned(&kernel, &empty, 4, 2),
            Err(Round4Error::MissingInput(_))
        ));
    }

    #[test]
    fn reflection_validation_and_digest() {
        let kernel = square_kernel();
        let reflection = reflect_kernel(&kernel);
        assert_eq!(reflection.name, "square");
        assert_eq!(reflection.read_count, 1);
        assert_eq!(reflection.writable_count, 1);
        assert_eq!(reflection.index_param, "gid");

        let renamed = rename_kernel(&kernel, "square2");
        assert_eq!(renamed.name, "square2");
        assert_ne!(kernel_digest(&kernel), kernel_digest(&renamed));
        assert_eq!(kernel_digest(&kernel), kernel_digest(&square_kernel()));

        // Unequal input lengths are rejected.
        let add = MslKernel::parse(
            r#"
            kernel void add_arrays(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]], device float *out [[buffer(2)]], uint gid [[thread_position_in_grid]]) {
                out[gid] = a[gid] + b[gid];
            }
            "#,
        )
        .unwrap();
        let mut inputs = HashMap::new();
        inputs.insert("a".to_string(), vec![1.0f32, 2.0]);
        inputs.insert("b".to_string(), vec![1.0f32]);
        assert!(matches!(
            validate_inputs(&add, &inputs),
            Err(Round4Error::InvalidDispatch(_))
        ));
    }
}
