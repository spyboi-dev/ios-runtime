//! Host bridge for the guest Metal dylib
//! (tools/guest-dylib/src/GuestMetal.m).
//!
//! One multiplexed C function, `_IOSGuestMetalBridge`,
//! at bridge index 1022 (1020 nib, 1021 media; the C_FN
//! table caps at 1024). The guest passes an op code in
//! x0; remaining arguments follow the usual bridge
//! convention (integer/pointer args in x1.., doubles in
//! v0...).
//!
//! Command submission follows the validated-block
//! discipline from docs/reference/silike-deep-re.md
//! adoption item 5: the guest encoder serializes a
//! command buffer into a fixed-header block in guest
//! memory; the host validates the header, every entry,
//! and every referenced registry object (buffers,
//! pipelines, textures, drawables) before executing
//! anything. A validation failure fails the whole
//! command buffer with an error status and presents
//! nothing. When no GPU bridge is available
//! (IOS_RUNTIME_METAL_GPU=off), device creation returns
//! 0 and MTLCreateSystemDefaultDevice returns nil, so
//! apps fall back instead of dying mid-frame.
//!
//! Execution: MSL programs parse through metal-compat's
//! MSL subset and compile to SPIR-V. Draws and compute
//! dispatches run through Vulkan when a device is
//! available (the real GPU on Android via the runtime
//! loader, lavapipe on x86_64 hosts); without one
//! (qemu-aarch64, or `IOS_RUNTIME_METAL_BACKEND=cpu`)
//! the CPU rasterizer runs the MSL interpreter.
//! Presentation copies the drawable texture into the
//! CAMetalLayer's host mirror layer contents.
//!
//! Argument buffers with physical-storage-buffer (PSB)
//! pointer slots ride the same validated block: an
//! `OP_ENCODE_PSB_SLOT` entry names an argument buffer, a
//! slot offset, a target buffer, and a target offset. The
//! host validates the entry against the registry and the
//! PSB capability gate before anything executes; a
//! malformed entry or a red gate fails the whole command
//! buffer typed, and no slot is written. On execution the
//! host mirrors the target into a device-address Vulkan
//! buffer and writes its real `vkGetBufferDeviceAddress`
//! value plus the offset into the guest argument buffer.
//! Encoding alone does not make the target resident: a
//! draw or dispatch that uses an argument buffer with PSB
//! slots requires an `OP_USE_RESOURCE` declaration for
//! every encoded target earlier in the block (Metal's
//! `useResource` rule).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use metal_compat::msl::{MslKernel, MslLibrary, MslProgram, SampledTexture, Uniforms};
use metal_compat::rasterizer::{BlendState, DepthState, Framebuffer, Triangle, Vertex};
use metal_compat::spirv::{compile_msl_to_spirv, push_constant_bytes, CompiledShaders};
use objc_runtime::bridge::BridgeError;
use objc_runtime::direct::{BridgeCore, DirectGate};

use crate::hle_dispatch::HleState;

pub const METAL_BRIDGE: u32 = 1022; // nib 1020, media 1021

pub fn metal_fn_for_symbol(symbol: &str) -> Option<u32> {
    match symbol {
        "_IOSGuestMetalBridge" => Some(METAL_BRIDGE),
        _ => None,
    }
}

// --- Caps (validated-block discipline) ----------------------

/// Command block total size cap.
const MAX_BLOCK_BYTES: usize = 1 << 20;
/// Command entries per block cap.
const MAX_ENTRIES: usize = 4096;
/// Guest buffer payload cap (64 MiB, matching the
/// silike bridge cap).
const MAX_BUFFER_BYTES: usize = 64 << 20;
/// Vertex count per draw cap.
const MAX_VERTICES: u32 = 1 << 20;
/// Texture dimension cap.
const MAX_TEXTURE_DIM: u32 = 8192;
/// MSL source cap.
const MAX_SOURCE_BYTES: usize = 1 << 20;

const BLOCK_MAGIC: u32 = 0x314C_544D; // "MTL1"
const BLOCK_VERSION: u32 = 1;

// Block entry opcodes.
const OP_BEGIN_PASS: u32 = 1;
const OP_SET_PIPELINE: u32 = 2;
const OP_SET_VERTEX_BUFFER: u32 = 3;
const OP_SET_VERTEX_BYTES: u32 = 4;
const OP_SET_FRAGMENT_BUFFER: u32 = 5;
const OP_SET_FRAGMENT_BYTES: u32 = 6;
const OP_DRAW: u32 = 7;
const OP_PRESENT: u32 = 8;
const OP_END_PASS: u32 = 9;
const OP_DRAW_INDEXED: u32 = 10;
const OP_SET_FRAGMENT_TEXTURE: u32 = 11;
const OP_BEGIN_COMPUTE: u32 = 12;
const OP_SET_COMPUTE_PIPELINE: u32 = 13;
const OP_SET_COMPUTE_BUFFER: u32 = 14;
const OP_DISPATCH: u32 = 15;
const OP_END_COMPUTE: u32 = 16;
const OP_SET_DEPTH_STATE: u32 = 17;
const OP_SET_FRAGMENT_SAMPLER: u32 = 18;
const OP_ENCODE_PSB_SLOT: u32 = 19;
const OP_USE_RESOURCE: u32 = 20;

/// PSB slot index cap per argument buffer (the tier 2
/// texture limit, applied to pointer slots).
const MAX_PSB_SLOTS: u32 = 128;

// Bridge ops (x0).
const B_DEVICE_CREATE: u64 = 1;
const B_QUEUE_CREATE: u64 = 2;
const B_LIBRARY_CREATE: u64 = 3;
const B_FUNCTION_LOOKUP: u64 = 4;
const B_PIPELINE_CREATE: u64 = 5;
const B_BUFFER_CREATE: u64 = 6;
const B_TEXTURE_CREATE: u64 = 7;
const B_NEXT_DRAWABLE: u64 = 8;
const B_COMMIT: u64 = 9;
const B_LAST_ERROR: u64 = 10;
const B_DEVICE_INFO: u64 = 11;
const B_TEXTURE_INFO: u64 = 12;
const B_DRAWABLE_TEXTURE: u64 = 13;
const B_TEXTURE_UPLOAD: u64 = 14;
const B_PIPELINE_BLEND: u64 = 15;
const B_COMPUTE_PIPELINE_CREATE: u64 = 16;
const B_BUFFER_DEVICE_ADDRESS: u64 = 17;

// Error codes returned to the guest (x0 on failure paths
// that report status; MTLCommandBuffer status error = 5
// guest-side when COMMIT returns nonzero).
pub const ERR_OK: u64 = 0;
pub const ERR_ENODEV: u64 = 1;
pub const ERR_BAD_BLOCK: u64 = 2;
pub const ERR_UNKNOWN_OBJECT: u64 = 3;
pub const ERR_OUT_OF_BOUNDS: u64 = 4;
pub const ERR_BAD_SHADER: u64 = 5;
pub const ERR_UNSUPPORTED: u64 = 6;
pub const ERR_FAULT: u64 = 7;

// --- Registry state -----------------------------------------

pub struct MetalLibrary {
    pub program: Option<MslProgram>,
    pub kernels: Vec<MslKernel>,
    pub shaders: Option<CompiledShaders>,
}

pub struct MetalPipeline {
    pub library: u64,
    pub vertex_name: String,
    pub fragment_name: String,
    pub blend: Option<BlendState>,
}

pub struct MetalComputePipeline {
    pub library: u64,
    pub kernel_name: String,
    /// Lazy compute state: creation compiles nothing, the
    /// first dispatch compiles and caches the SPIR-V module
    /// on the state, repeat dispatches reuse it.
    pub state: metal_compat::MTLComputePipelineState,
}

pub struct MetalBuffer {
    /// Guest address of the buffer's storage; contents
    /// are re-read at commit so guest writes through
    /// -contents are visible.
    pub guest_ptr: u64,
    pub length: usize,
}

pub struct MetalTexture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Stored depths when used as a depth attachment;
    /// persists across passes. Cleared to 1.0.
    pub depth: Vec<f32>,
    /// Guest CAMetalLayer address when this texture backs
    /// a drawable; 0 for standalone textures.
    pub layer_addr: u64,
}

pub struct MetalDrawable {
    pub texture: u64,
    pub layer_addr: u64,
    pub presented: bool,
}

#[derive(Default)]
pub struct MetalState {
    pub next_id: u64,
    pub devices: HashMap<u64, ()>,
    pub queues: HashMap<u64, u64>, // queue -> device
    pub libraries: HashMap<u64, MetalLibrary>,
    pub pipelines: HashMap<u64, MetalPipeline>,
    pub compute_pipelines: HashMap<u64, MetalComputePipeline>,
    pub buffers: HashMap<u64, MetalBuffer>,
    pub textures: HashMap<u64, MetalTexture>,
    pub drawables: HashMap<u64, MetalDrawable>,
    /// Current unpresented drawable per layer address.
    pub layer_drawable: HashMap<u64, u64>,
    /// Device-address mirrors of guest buffers encoded as
    /// PSB targets, kept alive so encoded addresses stay
    /// valid. Keyed by guest buffer id.
    #[cfg(any(target_arch = "x86_64", target_os = "android"))]
    pub psb_mirrors: HashMap<u64, metal_compat::vulkan::DeviceAddressBuffer>,
    /// Device address per guest buffer id, as last
    /// mirrored. `B_BUFFER_DEVICE_ADDRESS` reports it.
    pub psb_addresses: HashMap<u64, u64>,
    pub last_error: u64,
    pub last_error_message: String,
}

impl MetalState {
    fn alloc_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn fail(&mut self, code: u64, message: &str) -> u64 {
        eprintln!("guest-metal: fail code={code} {message}");
        self.last_error = code;
        self.last_error_message = message.to_string();
        code
    }
}

fn gpu_available() -> bool {
    !matches!(
        std::env::var("IOS_RUNTIME_METAL_GPU").as_deref(),
        Ok("off") | Ok("0") | Ok("no")
    )
}

/// Backend code for DEVICE_INFO: 1 when the Vulkan path
/// is usable on this host (real GPU on Android, lavapipe
/// on x86_64), else 0 (CPU rasterizer). The device is
/// created once and cached by metal-compat.
fn backend_code() -> u64 {
    #[cfg(any(target_arch = "x86_64", target_os = "android"))]
    {
        if metal_backend() != MetalBackend::Cpu
            && metal_compat::vulkan::shared_device().is_some()
        {
            return 1;
        }
    }
    0
}

/// Execution backend selection. `IOS_RUNTIME_METAL_BACKEND`
/// accepts `cpu` (force the rasterizer) or `vulkan` (force
/// a Vulkan attempt); anything else is automatic: Vulkan
/// when a device is available, CPU otherwise. A Vulkan
/// failure always falls back to the CPU path for that draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MetalBackend {
    Auto,
    Cpu,
    Vulkan,
}

fn metal_backend() -> MetalBackend {
    match std::env::var("IOS_RUNTIME_METAL_BACKEND").as_deref() {
        Ok("cpu") => MetalBackend::Cpu,
        Ok("vulkan") => MetalBackend::Vulkan,
        _ => MetalBackend::Auto,
    }
}

/// PSB capability gate verdict for this host: the Vulkan
/// capability report's verdict, or every feature missing
/// on targets without the Vulkan module.
fn psb_gate_verdict() -> metal_compat::PsbGateVerdict {
    #[cfg(any(target_arch = "x86_64", target_os = "android"))]
    {
        metal_compat::vulkan::capability_report().psb
    }
    #[cfg(not(any(target_arch = "x86_64", target_os = "android")))]
    {
        metal_compat::PsbGateVerdict::unsupported()
    }
}

/// Whether PSB slot encoding can execute here: the
/// Vulkan backend is selected, a device is available,
/// and the PSB gate is green. The error names the
/// blocking cause for the typed refusal.
fn psb_usable() -> Result<(), String> {
    if metal_backend() == MetalBackend::Cpu {
        return Err(
            "physical storage buffers unavailable on the cpu backend".to_string(),
        );
    }
    let gate = psb_gate_verdict();
    if !gate.supported() {
        return Err(format!(
            "physical storage buffer gate missing {}",
            gate.missing_names()
        ));
    }
    if backend_code() == 0 {
        return Err("physical storage buffers need a Vulkan device".to_string());
    }
    Ok(())
}

/// The argument-buffer tier this host reports (1 or 2),
/// from the same gate + emission rule metal-compat's
/// `MTLDevice` uses.
fn argument_buffers_tier() -> u64 {
    match metal_compat::reported_argument_buffers_tier(
        &psb_gate_verdict(),
        metal_compat::psb_emission_supported(),
    )
    .tier
    {
        metal_compat::MTLArgumentBuffersTier::Tier2 => 2,
        metal_compat::MTLArgumentBuffersTier::Tier1 => 1,
    }
}

/// Compact GPU capability string for the launcher:
/// `name|apiVersion|depthFormat|verdict`. Reports the
/// hardware capability regardless of the backend override;
/// `IOS_RUNTIME_METAL_BACKEND=cpu` still forces CPU
/// execution at draw time.
pub fn gpu_capability_string() -> String {
    #[cfg(any(target_arch = "x86_64", target_os = "android"))]
    {
        metal_compat::vulkan::capability_report().compact()
    }
    #[cfg(not(any(target_arch = "x86_64", target_os = "android")))]
    {
        "device=;vulkan=none;d32=0;verdict=limited;depth=none;detail=unavailable".to_string()
    }
}

/// Log the GPU capability verdict once per process, at the
/// first Metal device creation.
fn log_gpu_capability_once() {
    static LOGGED: std::sync::Once = std::sync::Once::new();
    LOGGED.call_once(|| {
        eprintln!("guest-metal: gpu capability {}", gpu_capability_string());
    });
}

fn read_guest_string(core: &BridgeCore, ptr: u64, len: u64) -> String {
    if ptr == 0 || len == 0 || len > MAX_SOURCE_BYTES as u64 {
        return String::new();
    }
    match core.read_bytes(ptr, len as usize) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => String::new(),
    }
}

// --- Bridge entry -------------------------------------------

pub fn call_metal_fn(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    gate: &mut DirectGate,
) -> Result<(), BridgeError> {
    let op = gate.x[0];
    let x = gate.x;
    gate.x[0] = 0;
    match op {
        // 1 device create -> device id, 0 = ENODEV.
        B_DEVICE_CREATE => {
            let mut state = cell.borrow_mut();
            if !gpu_available() {
                state.metal.fail(ERR_ENODEV, "no Metal device (GPU bridge unavailable)");
                return Ok(());
            }
            log_gpu_capability_once();
            let id = state.metal.alloc_id();
            state.metal.devices.insert(id, ());
            state.metal.last_error = ERR_OK;
            gate.x[0] = id;
        }
        // 2 queue create: x1 device -> queue id.
        B_QUEUE_CREATE => {
            let mut state = cell.borrow_mut();
            if !state.metal.devices.contains_key(&x[1]) {
                state.metal.fail(ERR_UNKNOWN_OBJECT, "queue for unknown device");
                return Ok(());
            }
            let id = state.metal.alloc_id();
            state.metal.queues.insert(id, x[1]);
            gate.x[0] = id;
        }
        // 3 library create: x1 device, x2 source ptr,
        // x3 source len -> library id, 0 on parse error.
        B_LIBRARY_CREATE => {
            let source = read_guest_string(core, x[2], x[3]);
            let mut state = cell.borrow_mut();
            if !state.metal.devices.contains_key(&x[1]) {
                state.metal.fail(ERR_UNKNOWN_OBJECT, "library for unknown device");
                return Ok(());
            }
            match MslLibrary::parse(&source) {
                Ok(lib) => {
                    let shaders = lib
                        .program
                        .as_ref()
                        .and_then(|p| compile_msl_to_spirv(p).ok());
                    let id = state.metal.alloc_id();
                    state.metal.libraries.insert(
                        id,
                        MetalLibrary {
                            program: lib.program,
                            kernels: lib.kernels,
                            shaders,
                        },
                    );
                    state.metal.last_error = ERR_OK;
                    gate.x[0] = id;
                }
                Err(e) => {
                    state.metal.fail(ERR_BAD_SHADER, &format!("MSL parse: {e:?}"));
                }
            }
        }
        // 4 function lookup: x1 library, x2 name ptr,
        // x3 name len -> 1 exists (x1 out = stage:
        // 0 vertex, 1 fragment, 2 kernel), 0 missing.
        B_FUNCTION_LOOKUP => {
            let name = read_guest_string(core, x[2], x[3]);
            let state = cell.borrow();
            if let Some(lib) = state.metal.libraries.get(&x[1]) {
                if let Some(program) = &lib.program {
                    if program.vertex.name == name {
                        gate.x[0] = 1;
                        gate.x[1] = 0;
                    } else if program.fragment.name == name {
                        gate.x[0] = 1;
                        gate.x[1] = 1;
                    }
                }
                if gate.x[0] == 0 && lib.kernels.iter().any(|k| k.name == name) {
                    gate.x[0] = 1;
                    gate.x[1] = 2;
                }
            }
        }
        // 5 pipeline create: x1 device, x2 library,
        // x3 vertex name ptr, x4 vertex name len,
        // x5 fragment name ptr, x6 fragment name len
        // -> pipeline id, 0 on error.
        B_PIPELINE_CREATE => {
            let vname = read_guest_string(core, x[3], x[4]);
            let fname = read_guest_string(core, x[5], x[6]);
            let mut state = cell.borrow_mut();
            let ok = state.metal.devices.contains_key(&x[1])
                && state
                    .metal
                    .libraries
                    .get(&x[2])
                    .and_then(|lib| lib.program.as_ref())
                    .map(|program| {
                        program.vertex.name == vname && program.fragment.name == fname
                    })
                    .unwrap_or(false);
            if !ok {
                state.metal.fail(ERR_BAD_SHADER, "pipeline functions not in library");
                return Ok(());
            }
            let id = state.metal.alloc_id();
            state.metal.pipelines.insert(
                id,
                MetalPipeline {
                    library: x[2],
                    vertex_name: vname,
                    fragment_name: fname,
                    blend: None,
                },
            );
            gate.x[0] = id;
        }
        // 6 buffer create: x1 device, x2 guest ptr,
        // x3 length -> buffer id, 0 on error. Bytes are
        // validated readable now; contents re-read at
        // commit from the same guest address.
        B_BUFFER_CREATE => {
            let len = x[3] as usize;
            let mut state = cell.borrow_mut();
            if !state.metal.devices.contains_key(&x[1]) {
                state.metal.fail(ERR_UNKNOWN_OBJECT, "buffer for unknown device");
                return Ok(());
            }
            if len > MAX_BUFFER_BYTES {
                state.metal.fail(ERR_OUT_OF_BOUNDS, "buffer length over cap");
                return Ok(());
            }
            if len > 0 && core.read_bytes(x[2], len.min(4096)).is_err() {
                state.metal.fail(ERR_FAULT, "buffer bytes unreadable");
                return Ok(());
            }
            let id = state.metal.alloc_id();
            state.metal.buffers.insert(
                id,
                MetalBuffer {
                    guest_ptr: x[2],
                    length: len,
                },
            );
            gate.x[0] = id;
        }
        // 7 texture create: x1 device, x2 width,
        // x3 height -> texture id, 0 on error.
        B_TEXTURE_CREATE => {
            let (w, h) = (x[2] as u32, x[3] as u32);
            let mut state = cell.borrow_mut();
            if !state.metal.devices.contains_key(&x[1]) {
                state.metal.fail(ERR_UNKNOWN_OBJECT, "texture for unknown device");
                return Ok(());
            }
            if w == 0 || h == 0 || w > MAX_TEXTURE_DIM || h > MAX_TEXTURE_DIM {
                state.metal.fail(ERR_OUT_OF_BOUNDS, "texture dimensions out of range");
                return Ok(());
            }
            let id = state.metal.alloc_id();
            state.metal.textures.insert(
                id,
                MetalTexture {
                    width: w,
                    height: h,
                    rgba: vec![0; (w as usize) * (h as usize) * 4],
                    depth: vec![1.0; (w as usize) * (h as usize)],
                    layer_addr: 0,
                },
            );
            gate.x[0] = id;
        }
        // 8 next drawable: x1 layer guest address,
        // x2 width, x3 height -> drawable id
        // (x1 out = texture id), 0 when no device.
        B_NEXT_DRAWABLE => {
            let (layer_addr, w, h) = (x[1], x[2] as u32, x[3] as u32);
            let mut state = cell.borrow_mut();
            if state.metal.devices.is_empty() || !gpu_available() {
                state.metal.fail(ERR_ENODEV, "nextDrawable with no device");
                return Ok(());
            }
            if w == 0 || h == 0 || w > MAX_TEXTURE_DIM || h > MAX_TEXTURE_DIM {
                state.metal.fail(ERR_OUT_OF_BOUNDS, "drawable size out of range");
                return Ok(());
            }
            // Reuse the layer's unpresented drawable when
            // the size still matches.
            if let Some(&did) = state.metal.layer_drawable.get(&layer_addr) {
                let reuse = state
                    .metal
                    .drawables
                    .get(&did)
                    .map(|d| {
                        !d.presented
                            && state
                                .metal
                                .textures
                                .get(&d.texture)
                                .map(|t| t.width == w && t.height == h)
                                .unwrap_or(false)
                    })
                    .unwrap_or(false);
                if reuse {
                    let tex = state.metal.drawables[&did].texture;
                    gate.x[0] = did;
                    gate.x[1] = tex;
                    return Ok(());
                }
            }
            let tex_id = state.metal.alloc_id();
            state.metal.textures.insert(
                tex_id,
                MetalTexture {
                    width: w,
                    height: h,
                    rgba: vec![0; (w as usize) * (h as usize) * 4],
                    depth: vec![1.0; (w as usize) * (h as usize)],
                    layer_addr,
                },
            );
            let did = state.metal.alloc_id();
            state.metal.drawables.insert(
                did,
                MetalDrawable {
                    texture: tex_id,
                    layer_addr,
                    presented: false,
                },
            );
            state.metal.layer_drawable.insert(layer_addr, did);
            gate.x[0] = did;
            gate.x[1] = tex_id;
        }
        // 9 commit: x1 queue, x2 block ptr, x3 block
        // len -> error code (0 = completed).
        B_COMMIT => {
            let code = commit_block(cell, core, x[1], x[2], x[3]);
            gate.x[0] = code;
        }
        // 10 last error: returns the code; the message
        // is copied NUL-terminated into the x1 buffer
        // with capacity x2.
        B_LAST_ERROR => {
            let state = cell.borrow();
            let msg = state.metal.last_error_message.clone();
            let code = state.metal.last_error;
            drop(state);
            let cap = (x[2] as usize).min(512);
            let n = msg.len().min(cap.saturating_sub(1));
            if x[1] != 0 && cap > 0 {
                let mut buf = msg.as_bytes()[..n].to_vec();
                buf.push(0);
                let _ = core.write_bytes(x[1], &buf);
            }
            gate.x[0] = code;
            gate.x[1] = n as u64;
        }
        // 13 drawable texture: x1 drawable id ->
        // texture id.
        B_DRAWABLE_TEXTURE => {
            let state = cell.borrow();
            if let Some(d) = state.metal.drawables.get(&x[1]) {
                gate.x[0] = d.texture;
            }
        }
        // 14 texture upload (replaceRegion): x1 texture,
        // x2 guest ptr, x3 bytesPerRow,
        // x4 = originX | originY<<32,
        // x5 = width | height<<32 -> error code.
        B_TEXTURE_UPLOAD => {
            let (ox, oy) = ((x[4] & 0xFFFF_FFFF) as u32, (x[4] >> 32) as u32);
            let (w, h) = ((x[5] & 0xFFFF_FFFF) as u32, (x[5] >> 32) as u32);
            let row_bytes = x[3] as usize;
            let mut state = cell.borrow_mut();
            let tex = match state.metal.textures.get_mut(&x[1]) {
                Some(t) => t,
                None => {
                    state.metal.fail(ERR_UNKNOWN_OBJECT, "upload to unknown texture");
                    return Ok(());
                }
            };
            if w == 0
                || h == 0
                || ox + w > tex.width
                || oy + h > tex.height
                || row_bytes < (w as usize) * 4
            {
                state.metal.fail(ERR_OUT_OF_BOUNDS, "upload region out of range");
                return Ok(());
            }
            let total = row_bytes * (h as usize);
            if total > MAX_BUFFER_BYTES {
                state.metal.fail(ERR_OUT_OF_BOUNDS, "upload over cap");
                return Ok(());
            }
            match core.read_bytes(x[2], total) {
                Ok(bytes) => {
                    let tw = tex.width as usize;
                    for row in 0..h as usize {
                        let src = &bytes[row * row_bytes..row * row_bytes + (w as usize) * 4];
                        let dst_off = ((oy as usize + row) * tw + ox as usize) * 4;
                        tex.rgba[dst_off..dst_off + src.len()].copy_from_slice(src);
                    }
                    state.metal.last_error = ERR_OK;
                    gate.x[0] = ERR_OK;
                }
                Err(_) => {
                    state.metal.fail(ERR_FAULT, "upload bytes unreadable");
                }
            }
        }
        // 15 pipeline blend: x1 pipeline, x2 packed
        // (enabled | srcRGB<<8 | dstRGB<<16 |
        // srcA<<24 | dstA<<32 | rgbOp<<40 |
        // alphaOp<<48) -> error code. Only the Add
        // blend operation (0) is supported.
        B_PIPELINE_BLEND => {
            let packed = x[2];
            let mut state = cell.borrow_mut();
            let pipe = match state.metal.pipelines.get_mut(&x[1]) {
                Some(p) => p,
                None => {
                    state.metal.fail(ERR_UNKNOWN_OBJECT, "blend for unknown pipeline");
                    return Ok(());
                }
            };
            let enabled = packed & 0xFF != 0;
            let src_rgb = ((packed >> 8) & 0xFF) as u32;
            let dst_rgb = ((packed >> 16) & 0xFF) as u32;
            let src_a = ((packed >> 24) & 0xFF) as u32;
            let dst_a = ((packed >> 32) & 0xFF) as u32;
            let rgb_op = (packed >> 40) & 0xFF;
            let alpha_op = (packed >> 48) & 0xFF;
            if rgb_op != 0 || alpha_op != 0 {
                state.metal.fail(ERR_UNSUPPORTED, "only Add blend operation");
                return Ok(());
            }
            if [src_rgb, dst_rgb, src_a, dst_a].iter().any(|f| *f > 9) {
                state.metal.fail(ERR_UNSUPPORTED, "blend factor out of range");
                return Ok(());
            }
            pipe.blend = if enabled {
                Some(BlendState {
                    src_rgb,
                    dst_rgb,
                    src_alpha: src_a,
                    dst_alpha: dst_a,
                })
            } else {
                None
            };
            state.metal.last_error = ERR_OK;
            gate.x[0] = ERR_OK;
        }
        // 16 compute pipeline create: x1 device,
        // x2 library, x3 kernel name ptr, x4 len ->
        // compute pipeline id, 0 on error.
        B_COMPUTE_PIPELINE_CREATE => {
            let name = read_guest_string(core, x[3], x[4]);
            let mut state = cell.borrow_mut();
            let kernel = if state.metal.devices.contains_key(&x[1]) {
                state
                    .metal
                    .libraries
                    .get(&x[2])
                    .and_then(|lib| lib.kernels.iter().find(|k| k.name == name).cloned())
            } else {
                None
            };
            let kernel = match kernel {
                Some(kernel) => kernel,
                None => {
                    state.metal.fail(ERR_BAD_SHADER, "kernel not in library");
                    return Ok(());
                }
            };
            let id = state.metal.alloc_id();
            // No compile at creation: a state the guest never
            // dispatches costs no MSL-to-SPIR-V work. Compile
            // errors surface at first dispatch instead.
            let pipeline_state =
                metal_compat::MTLComputePipelineState::new(id as u32, &name, &kernel)
                    .expect("lazy compute state creation does not compile");
            state.metal.compute_pipelines.insert(
                id,
                MetalComputePipeline {
                    library: x[2],
                    kernel_name: name,
                    state: pipeline_state,
                },
            );
            gate.x[0] = id;
        }
        // 11 device info: x1 device, x2 selector ->
        // selector 0: backend code (0 CPU rasterizer, 1
        // Vulkan/lavapipe); 1: argument-buffer tier (1 or
        // 2); 2: PSB gate missing mask (bit 0
        // bufferDeviceAddress, bit 1 physicalStorageBuffer);
        // 3: tier reason length, with x3 buffer ptr and x4
        // capacity receiving the reason text (empty at
        // tier 2).
        B_DEVICE_INFO => {
            match x[2] {
                1 => gate.x[0] = argument_buffers_tier(),
                2 => {
                    let verdict = psb_gate_verdict();
                    let mut mask = 0u64;
                    if verdict
                        .missing
                        .contains(&metal_compat::PsbFeature::BufferDeviceAddress)
                    {
                        mask |= 1;
                    }
                    if verdict
                        .missing
                        .contains(&metal_compat::PsbFeature::PhysicalStorageBuffer)
                    {
                        mask |= 2;
                    }
                    gate.x[0] = mask;
                }
                3 => {
                    let reason = metal_compat::reported_argument_buffers_tier(
                        &psb_gate_verdict(),
                        metal_compat::psb_emission_supported(),
                    )
                    .reason
                    .unwrap_or_default();
                    let cap = (x[4] as usize).min(511);
                    let bytes = reason.as_bytes();
                    let n = bytes.len().min(cap);
                    if x[3] != 0 && n > 0 {
                        let _ = core.write_bytes(x[3], &bytes[..n]);
                    }
                    gate.x[0] = n as u64;
                }
                _ => gate.x[0] = backend_code(),
            }
        }
        // 17 buffer device address: x1 buffer -> device
        // address, 0 on error (unknown buffer, or PSB gate
        // red with the missing features named). Creates the
        // device-address mirror on first use.
        B_BUFFER_DEVICE_ADDRESS => {
            match buffer_device_address(cell, core, x[1]) {
                Ok(address) => gate.x[0] = address,
                Err((code, msg)) => {
                    let mut state = cell.borrow_mut();
                    state.metal.fail(code, &msg);
                }
            }
        }
        // 12 texture info: x1 texture -> width in x0,
        // height in x1.
        B_TEXTURE_INFO => {
            let state = cell.borrow();
            if let Some(t) = state.metal.textures.get(&x[1]) {
                gate.x[0] = t.width as u64;
                gate.x[1] = t.height as u64;
            }
        }
        _ => {}
    }
    Ok(())
}

// --- Command block validation + execution -------------------

struct Entry {
    opcode: u32,
    payload: Vec<u8>,
}

fn parse_block(bytes: &[u8]) -> Result<Vec<Entry>, (u64, String)> {
    let bad = |m: &str| (ERR_BAD_BLOCK, m.to_string());
    if bytes.len() < 16 {
        return Err(bad("block shorter than header"));
    }
    let u32_at = |off: usize| -> u32 {
        u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
    };
    if u32_at(0) != BLOCK_MAGIC {
        return Err(bad("bad block magic"));
    }
    if u32_at(4) != BLOCK_VERSION {
        return Err(bad("unsupported block version"));
    }
    let entry_count = u32_at(8) as usize;
    let total = u32_at(12) as usize;
    if entry_count > MAX_ENTRIES {
        return Err(bad("entry count over cap"));
    }
    if total > MAX_BLOCK_BYTES || total > bytes.len() || total < 16 {
        return Err(bad("total size out of range"));
    }
    let mut entries = Vec::with_capacity(entry_count);
    let mut off = 16usize;
    for _ in 0..entry_count {
        if off + 8 > total {
            return Err(bad("entry header past block end"));
        }
        let opcode = u32_at(off);
        let plen = u32_at(off + 4) as usize;
        off += 8;
        if plen > total - off {
            return Err(bad("entry payload past block end"));
        }
        let payload = bytes[off..off + plen].to_vec();
        off += plen;
        // Entries are 8-byte aligned.
        off = (off + 7) & !7;
        if off > total {
            return Err(bad("entry alignment past block end"));
        }
        entries.push(Entry { opcode, payload });
    }
    Ok(entries)
}

fn payload_u64(p: &[u8], off: usize) -> Option<u64> {
    let s = p.get(off..off + 8)?;
    Some(u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

fn payload_u32(p: &[u8], off: usize) -> Option<u32> {
    let s = p.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn payload_f32(p: &[u8], off: usize) -> Option<f32> {
    payload_u32(p, off).map(f32::from_bits)
}

/// One validated draw, resolved against the registry.
struct DrawJob {
    texture: u64,
    clear: Option<[f32; 4]>,
    pipeline: u64,
    vertex_buffer: Option<(u64, u64)>, // id, offset
    vertex_bytes: Option<Vec<u8>>,
    /// Vertex scale uniform (float2) from vertex
    /// buffer/bytes index 1.
    vertex_scale_buffer: Option<(u64, u64)>,
    vertex_scale_bytes: Option<Vec<u8>>,
    fragment_buffer: Option<(u64, u64)>,
    fragment_bytes: Option<Vec<u8>>,
    fragment_texture: Option<u64>,
    vertex_start: u32,
    vertex_count: u32,
    /// Resolved indices for an indexed draw.
    indices: Option<Vec<u32>>,
    depth_texture: Option<u64>,
    depth_clear: Option<f32>,
    depth_state: Option<DepthState>,
}

struct ComputeJob {
    pipeline: u64,
    /// Bound buffers by binding index: (id, offset).
    buffers: Vec<Option<(u64, u64)>>,
    count: usize,
}

/// One validated PSB slot encode, resolved against the
/// registry.
struct PsbJob {
    /// Argument buffer receiving the slot.
    argbuf: u64,
    /// Byte offset of the 8-byte slot in the argument
    /// buffer.
    slot_offset: u64,
    /// Target buffer whose device address is encoded.
    target: u64,
    /// Byte offset bound with the target.
    target_offset: u64,
    /// Argument index the slot belongs to (layout order).
    slot_index: u32,
}

enum Job {
    Draw(DrawJob),
    Compute(ComputeJob),
    Present(u64),
    EncodePsb(PsbJob),
}

/// Vertex stride in bytes for a pipeline's program:
/// position components (2/3/4 floats) plus an optional
/// float4 second attribute, interleaved per vertex.
fn vertex_stride(metal: &MetalState, pipeline: u64) -> usize {
    let layout = metal
        .pipelines
        .get(&pipeline)
        .and_then(|p| metal.libraries.get(&p.library))
        .and_then(|l| l.program.as_ref())
        .map(|prog| prog.vertex_layout())
        .unwrap_or((2, false));
    (layout.0 + if layout.1 { 4 } else { 0 }) * 4
}

/// Validate the whole block against the registry and
/// resolve it into jobs. Nothing executes when this
/// fails: the command buffer errors as a unit.
fn validate(
    metal: &MetalState,
    core: &BridgeCore,
    entries: &[Entry],
) -> Result<Vec<Job>, (u64, String)> {
    let unknown = |m: &str| (ERR_UNKNOWN_OBJECT, m.to_string());
    let oob = |m: &str| (ERR_OUT_OF_BOUNDS, m.to_string());
    let bad = |m: &str| (ERR_BAD_BLOCK, m.to_string());
    let unsupported = |m: &str| (ERR_UNSUPPORTED, m.to_string());
    let mut jobs = Vec::new();
    let mut pass_texture: Option<u64> = None;
    let mut pass_clear: Option<[f32; 4]> = None;
    let mut pass_depth_texture: Option<u64> = None;
    let mut pass_depth_clear: Option<f32> = None;
    let mut pipeline: Option<u64> = None;
    let mut vbuf: Option<(u64, u64)> = None;
    let mut vbytes: Option<Vec<u8>> = None;
    let mut vscale_buf: Option<(u64, u64)> = None;
    let mut vscale_bytes: Option<Vec<u8>> = None;
    let mut fbuf: Option<(u64, u64)> = None;
    let mut fbytes: Option<Vec<u8>> = None;
    let mut ftex: Option<u64> = None;
    let mut depth_state: Option<DepthState> = None;
    let mut pass_has_draw = false;
    // Compute encoder state.
    let mut in_compute = false;
    let mut compute_pipeline: Option<u64> = None;
    let mut compute_buffers: Vec<Option<(u64, u64)>> = vec![None; 8];
    // PSB residency state: targets encoded in this block
    // and resources declared resident in this block. A
    // draw or dispatch requires every encoded PSB target
    // declared (Metal's useResource rule).
    let mut psb_targets: Vec<u64> = Vec::new();
    let mut resident_declared: Vec<u64> = Vec::new();
    let check_psb_residency = |psb_targets: &[u64],
                               resident_declared: &[u64]|
     -> Result<(), (u64, String)> {
        for target in psb_targets {
            if !resident_declared.contains(target) {
                return Err(bad(
                    "psb target not declared resident (useResource)",
                ));
            }
        }
        Ok(())
    };

    // Vertex capacity (vertices addressable from the
    // bound vertex data at the pipeline's stride).
    let vertex_capacity = |pipeline: u64,
                           vbuf: &Option<(u64, u64)>,
                           vbytes: &Option<Vec<u8>>|
     -> usize {
        let stride = vertex_stride(metal, pipeline);
        if let Some((id, offset)) = vbuf {
            let len = metal.buffers.get(id).map(|b| b.length).unwrap_or(0);
            len.saturating_sub(*offset as usize) / stride
        } else if let Some(bytes) = vbytes {
            bytes.len() / stride
        } else {
            0
        }
    };

    for e in entries {
        match e.opcode {
            OP_BEGIN_PASS => {
                if pass_texture.is_some() || in_compute {
                    return Err(bad("nested render pass"));
                }
                let tex = payload_u64(&e.payload, 0).ok_or_else(|| bad("begin pass payload"))?;
                let load = payload_u32(&e.payload, 8).ok_or_else(|| bad("begin pass payload"))?;
                if !metal.textures.contains_key(&tex) {
                    return Err(unknown("render pass texture not registered"));
                }
                // MTLLoadAction: DontCare 0, Load 1,
                // Clear 2. DontCare clears to transparent
                // black for determinism.
                pass_clear = match load {
                    2 => Some([
                        payload_f32(&e.payload, 12).unwrap_or(0.0),
                        payload_f32(&e.payload, 16).unwrap_or(0.0),
                        payload_f32(&e.payload, 20).unwrap_or(0.0),
                        payload_f32(&e.payload, 24).unwrap_or(1.0),
                    ]),
                    1 => None,
                    0 => Some([0.0, 0.0, 0.0, 0.0]),
                    _ => return Err(bad("unknown load action")),
                };
                // Depth attachment (payload 44 bytes;
                // legacy 28-byte payloads have none).
                pass_depth_texture = None;
                pass_depth_clear = None;
                if e.payload.len() >= 44 {
                    let dtex = payload_u64(&e.payload, 28).unwrap_or(0);
                    if dtex != 0 {
                        if !metal.textures.contains_key(&dtex) {
                            return Err(unknown("depth attachment not registered"));
                        }
                        let dload = payload_u32(&e.payload, 36).unwrap_or(0);
                        pass_depth_clear = match dload {
                            2 => Some(payload_f32(&e.payload, 40).unwrap_or(1.0)),
                            1 => None,
                            0 => Some(1.0),
                            _ => return Err(bad("unknown depth load action")),
                        };
                        pass_depth_texture = Some(dtex);
                    }
                }
                pass_texture = Some(tex);
                pass_has_draw = false;
                depth_state = None;
                ftex = None;
            }
            OP_SET_PIPELINE => {
                let id = payload_u64(&e.payload, 0).ok_or_else(|| bad("pipeline payload"))?;
                if !metal.pipelines.contains_key(&id) {
                    return Err(unknown("pipeline not registered"));
                }
                pipeline = Some(id);
            }
            OP_SET_DEPTH_STATE => {
                let compare =
                    payload_u32(&e.payload, 0).ok_or_else(|| bad("depth state payload"))?;
                let write =
                    payload_u32(&e.payload, 4).ok_or_else(|| bad("depth state payload"))?;
                if compare > 7 {
                    return Err(unsupported("depth compare function out of range"));
                }
                depth_state = Some(DepthState {
                    compare,
                    write: write != 0,
                });
            }
            OP_SET_VERTEX_BUFFER => {
                let id = payload_u64(&e.payload, 0).ok_or_else(|| bad("vertex buffer payload"))?;
                let offset =
                    payload_u64(&e.payload, 8).ok_or_else(|| bad("vertex buffer payload"))?;
                let index =
                    payload_u32(&e.payload, 16).ok_or_else(|| bad("vertex buffer payload"))?;
                let buf = metal
                    .buffers
                    .get(&id)
                    .ok_or_else(|| unknown("vertex buffer not registered"))?;
                if offset as usize > buf.length {
                    return Err(oob("vertex buffer offset past end"));
                }
                if index == 0 {
                    vbuf = Some((id, offset));
                    vbytes = None;
                } else if index == 1 {
                    vscale_buf = Some((id, offset));
                    vscale_bytes = None;
                } else {
                    return Err(unsupported("vertex buffer index > 1"));
                }
            }
            OP_SET_VERTEX_BYTES => {
                let index =
                    payload_u32(&e.payload, 0).ok_or_else(|| bad("vertex bytes payload"))?;
                let len = payload_u32(&e.payload, 4).ok_or_else(|| bad("vertex bytes payload"))?
                    as usize;
                if len > MAX_BUFFER_BYTES || 8 + len > e.payload.len() {
                    return Err(oob("vertex bytes length out of range"));
                }
                if index == 0 {
                    vbytes = Some(e.payload[8..8 + len].to_vec());
                    vbuf = None;
                } else if index == 1 {
                    vscale_bytes = Some(e.payload[8..8 + len].to_vec());
                    vscale_buf = None;
                } else {
                    return Err(unsupported("vertex bytes index > 1"));
                }
            }
            OP_SET_FRAGMENT_BUFFER => {
                let id =
                    payload_u64(&e.payload, 0).ok_or_else(|| bad("fragment buffer payload"))?;
                let offset =
                    payload_u64(&e.payload, 8).ok_or_else(|| bad("fragment buffer payload"))?;
                let index =
                    payload_u32(&e.payload, 16).ok_or_else(|| bad("fragment buffer payload"))?;
                let buf = metal
                    .buffers
                    .get(&id)
                    .ok_or_else(|| unknown("fragment buffer not registered"))?;
                if offset as usize > buf.length {
                    return Err(oob("fragment buffer offset past end"));
                }
                if index != 0 {
                    return Err(unsupported("fragment buffer index > 0"));
                }
                fbuf = Some((id, offset));
                fbytes = None;
            }
            OP_SET_FRAGMENT_BYTES => {
                let index =
                    payload_u32(&e.payload, 0).ok_or_else(|| bad("fragment bytes payload"))?;
                let len =
                    payload_u32(&e.payload, 4).ok_or_else(|| bad("fragment bytes payload"))?
                        as usize;
                if len > MAX_BUFFER_BYTES || 8 + len > e.payload.len() {
                    return Err(oob("fragment bytes length out of range"));
                }
                if index != 0 {
                    return Err(unsupported("fragment bytes index > 0"));
                }
                fbytes = Some(e.payload[8..8 + len].to_vec());
                fbuf = None;
            }
            OP_SET_FRAGMENT_TEXTURE => {
                let id =
                    payload_u64(&e.payload, 0).ok_or_else(|| bad("fragment texture payload"))?;
                let index =
                    payload_u32(&e.payload, 8).ok_or_else(|| bad("fragment texture payload"))?;
                if index != 0 {
                    return Err(unsupported("fragment texture index > 0"));
                }
                if id != 0 && !metal.textures.contains_key(&id) {
                    return Err(unknown("fragment texture not registered"));
                }
                ftex = if id == 0 { None } else { Some(id) };
            }
            OP_SET_FRAGMENT_SAMPLER => {
                let index =
                    payload_u32(&e.payload, 0).ok_or_else(|| bad("fragment sampler payload"))?;
                if index != 0 {
                    return Err(unsupported("fragment sampler index > 0"));
                }
                // Sampler state is fixed (nearest,
                // clamp-to-edge) in this subset.
            }
            OP_DRAW | OP_DRAW_INDEXED => {
                let prim = payload_u32(&e.payload, 0).ok_or_else(|| bad("draw payload"))?;
                // MTLPrimitiveTypeTriangle = 3.
                if prim != 3 {
                    return Err(unsupported("only triangle primitives"));
                }
                let tex = pass_texture.ok_or_else(|| bad("draw outside render pass"))?;
                let pipe = pipeline.ok_or_else(|| bad("draw with no pipeline"))?;
                if vbuf.is_none() && vbytes.is_none() {
                    return Err(bad("draw with no vertex data"));
                }
                let capacity = vertex_capacity(pipe, &vbuf, &vbytes);
                let (start, count, indices) = if e.opcode == OP_DRAW {
                    let start =
                        payload_u32(&e.payload, 4).ok_or_else(|| bad("draw payload"))?;
                    let count =
                        payload_u32(&e.payload, 8).ok_or_else(|| bad("draw payload"))?;
                    if count > MAX_VERTICES {
                        return Err(oob("vertex count over cap"));
                    }
                    if start as usize + count as usize > capacity {
                        return Err(oob("vertex range past buffer end"));
                    }
                    (start, count, None)
                } else {
                    let count =
                        payload_u32(&e.payload, 4).ok_or_else(|| bad("draw payload"))?;
                    let itype =
                        payload_u32(&e.payload, 8).ok_or_else(|| bad("draw payload"))?;
                    let ibuf_id =
                        payload_u64(&e.payload, 16).ok_or_else(|| bad("draw payload"))?;
                    let ioffset =
                        payload_u64(&e.payload, 24).ok_or_else(|| bad("draw payload"))?;
                    if count > MAX_VERTICES {
                        return Err(oob("index count over cap"));
                    }
                    let ibuf = metal
                        .buffers
                        .get(&ibuf_id)
                        .ok_or_else(|| unknown("index buffer not registered"))?;
                    let isize = match itype {
                        0 => 2usize, // MTLIndexTypeUInt16
                        1 => 4usize, // MTLIndexTypeUInt32
                        _ => return Err(unsupported("unknown index type")),
                    };
                    let need = (count as usize) * isize;
                    if ioffset as usize + need > ibuf.length {
                        return Err(oob("index range past buffer end"));
                    }
                    let raw = core
                        .read_bytes(ibuf.guest_ptr + ioffset, need)
                        .map_err(|_| (ERR_FAULT, "index buffer unreadable".to_string()))?;
                    let mut indices = Vec::with_capacity(count as usize);
                    for i in 0..count as usize {
                        let v = if isize == 2 {
                            u16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]) as u32
                        } else {
                            u32::from_le_bytes([
                                raw[i * 4],
                                raw[i * 4 + 1],
                                raw[i * 4 + 2],
                                raw[i * 4 + 3],
                            ])
                        };
                        if v as usize >= capacity {
                            return Err(oob("index past vertex capacity"));
                        }
                        indices.push(v);
                    }
                    (0, count, Some(indices))
                };
                // The vertex bytes must be readable.
                if let Some((id, offset)) = vbuf {
                    let buf = &metal.buffers[&id];
                    let stride = vertex_stride(metal, pipe);
                    let need = (capacity * stride).min(4096);
                    if need > 0 && core.read_bytes(buf.guest_ptr + offset, need).is_err() {
                        return Err((ERR_FAULT, "vertex buffer unreadable".to_string()));
                    }
                }
                // A sampling fragment needs a bound texture.
                let samples = metal
                    .pipelines
                    .get(&pipe)
                    .and_then(|p| metal.libraries.get(&p.library))
                    .and_then(|l| l.program.as_ref())
                    .map(|prog| prog.fragment_samples_texture())
                    .unwrap_or(false);
                if samples && ftex.is_none() {
                    return Err(bad("sampling fragment with no texture bound"));
                }
                check_psb_residency(&psb_targets, &resident_declared)?;
                jobs.push(Job::Draw(DrawJob {
                    texture: tex,
                    clear: if pass_has_draw { None } else { pass_clear },
                    pipeline: pipe,
                    vertex_buffer: vbuf,
                    vertex_bytes: vbytes.clone(),
                    vertex_scale_buffer: vscale_buf,
                    vertex_scale_bytes: vscale_bytes.clone(),
                    fragment_buffer: fbuf,
                    fragment_bytes: fbytes.clone(),
                    fragment_texture: ftex,
                    vertex_start: start,
                    vertex_count: count,
                    indices,
                    depth_texture: pass_depth_texture,
                    depth_clear: if pass_has_draw { None } else { pass_depth_clear },
                    depth_state,
                }));
                pass_has_draw = true;
            }
            OP_PRESENT => {
                let did = payload_u64(&e.payload, 0).ok_or_else(|| bad("present payload"))?;
                if !metal.drawables.contains_key(&did) {
                    return Err(unknown("drawable not registered"));
                }
                jobs.push(Job::Present(did));
            }
            OP_END_PASS => {
                if pass_texture.is_none() {
                    return Err(bad("end pass with no pass"));
                }
                // A pass with a clear but no draw still
                // applies its clear.
                if !pass_has_draw {
                    if let (Some(tex), Some(clear)) = (pass_texture, pass_clear) {
                        jobs.push(Job::Draw(DrawJob {
                            texture: tex,
                            clear: Some(clear),
                            pipeline: 0,
                            vertex_buffer: None,
                            vertex_bytes: None,
                            vertex_scale_buffer: None,
                            vertex_scale_bytes: None,
                            fragment_buffer: None,
                            fragment_bytes: None,
                            fragment_texture: None,
                            vertex_start: 0,
                            vertex_count: 0,
                            indices: None,
                            depth_texture: pass_depth_texture,
                            depth_clear: pass_depth_clear,
                            depth_state: None,
                        }));
                    }
                }
                pass_texture = None;
                pass_clear = None;
                pass_depth_texture = None;
                pass_depth_clear = None;
            }
            OP_BEGIN_COMPUTE => {
                if in_compute || pass_texture.is_some() {
                    return Err(bad("nested compute encoder"));
                }
                in_compute = true;
                compute_pipeline = None;
                compute_buffers = vec![None; 8];
            }
            OP_SET_COMPUTE_PIPELINE => {
                if !in_compute {
                    return Err(bad("compute pipeline outside compute encoder"));
                }
                let id =
                    payload_u64(&e.payload, 0).ok_or_else(|| bad("compute pipeline payload"))?;
                if !metal.compute_pipelines.contains_key(&id) {
                    return Err(unknown("compute pipeline not registered"));
                }
                compute_pipeline = Some(id);
            }
            OP_SET_COMPUTE_BUFFER => {
                if !in_compute {
                    return Err(bad("compute buffer outside compute encoder"));
                }
                let id =
                    payload_u64(&e.payload, 0).ok_or_else(|| bad("compute buffer payload"))?;
                let offset =
                    payload_u64(&e.payload, 8).ok_or_else(|| bad("compute buffer payload"))?;
                let index =
                    payload_u32(&e.payload, 16).ok_or_else(|| bad("compute buffer payload"))?
                        as usize;
                if index >= compute_buffers.len() {
                    return Err(unsupported("compute buffer index > 7"));
                }
                let buf = metal
                    .buffers
                    .get(&id)
                    .ok_or_else(|| unknown("compute buffer not registered"))?;
                if offset as usize > buf.length {
                    return Err(oob("compute buffer offset past end"));
                }
                compute_buffers[index] = Some((id, offset));
            }
            OP_DISPATCH => {
                if !in_compute {
                    return Err(bad("dispatch outside compute encoder"));
                }
                let pipe = compute_pipeline.ok_or_else(|| bad("dispatch with no pipeline"))?;
                let mut dims = [0u32; 6];
                for (i, d) in dims.iter_mut().enumerate() {
                    *d = payload_u32(&e.payload, i * 4)
                        .ok_or_else(|| bad("dispatch payload"))?;
                }
                if dims.iter().any(|d| *d == 0) {
                    return Err(bad("dispatch with a zero dimension"));
                }
                let count: u64 = dims.iter().map(|d| *d as u64).product();
                if count > (1 << 24) {
                    return Err(oob("dispatch thread count over cap"));
                }
                // Every kernel buffer binding must be
                // bound; the target must fit the count.
                let kernel = metal
                    .compute_pipelines
                    .get(&pipe)
                    .and_then(|cp| {
                        metal
                            .libraries
                            .get(&cp.library)
                            .and_then(|l| l.kernels.iter().find(|k| k.name == cp.kernel_name))
                    })
                    .ok_or_else(|| unknown("compute kernel vanished"))?;
                for (binding, kb) in kernel.buffers.iter().enumerate() {
                    let bound = compute_buffers
                        .get(binding)
                        .copied()
                        .flatten()
                        .ok_or_else(|| bad("kernel buffer binding unbound"))?;
                    let buf = &metal.buffers[&bound.0];
                    let floats = (buf.length - bound.1 as usize) / 4;
                    if kb.writable && (count as usize) > floats {
                        return Err(oob("dispatch writes past target buffer"));
                    }
                }
                check_psb_residency(&psb_targets, &resident_declared)?;
                jobs.push(Job::Compute(ComputeJob {
                    pipeline: pipe,
                    buffers: compute_buffers.clone(),
                    count: count as usize,
                }));
            }
            OP_END_COMPUTE => {
                if !in_compute {
                    return Err(bad("end compute with no encoder"));
                }
                in_compute = false;
            }
            OP_ENCODE_PSB_SLOT => {
                // Payload (40 bytes): argbuf u64, slot
                // offset u64, target u64, target offset
                // u64, slot index u32, pad u32. Argument
                // encoding is encoder-independent in Metal,
                // so the entry is legal at top level and
                // inside either encoder kind; jobs execute
                // in block order.
                if e.payload.len() < 40 {
                    return Err(bad("psb slot payload"));
                }
                let argbuf_id =
                    payload_u64(&e.payload, 0).ok_or_else(|| bad("psb slot payload"))?;
                let slot_offset =
                    payload_u64(&e.payload, 8).ok_or_else(|| bad("psb slot payload"))?;
                let target_id =
                    payload_u64(&e.payload, 16).ok_or_else(|| bad("psb slot payload"))?;
                let target_offset =
                    payload_u64(&e.payload, 24).ok_or_else(|| bad("psb slot payload"))?;
                let slot_index =
                    payload_u32(&e.payload, 32).ok_or_else(|| bad("psb slot payload"))?;
                if slot_index > MAX_PSB_SLOTS {
                    return Err(unsupported("psb slot index over cap"));
                }
                let argbuf = metal
                    .buffers
                    .get(&argbuf_id)
                    .ok_or_else(|| unknown("psb argument buffer not registered"))?;
                let target = metal
                    .buffers
                    .get(&target_id)
                    .ok_or_else(|| unknown("psb target buffer not registered"))?;
                if slot_offset % 8 != 0 {
                    return Err(bad("psb slot offset unaligned"));
                }
                if slot_offset.checked_add(8).map_or(true, |end| end as usize > argbuf.length) {
                    return Err(oob("psb slot past argument buffer end"));
                }
                if target_offset % 16 != 0 {
                    return Err(bad("psb target offset unaligned"));
                }
                if target_offset as usize >= target.length {
                    return Err(oob("psb target offset past end"));
                }
                if let Err(reason) = psb_usable() {
                    return Err(unsupported(&reason));
                }
                // The slot range must be writable guest
                // memory and the target readable: execution
                // mirrors the target and writes the slot.
                if core.read_bytes(argbuf.guest_ptr + slot_offset, 8).is_err() {
                    return Err((ERR_FAULT, "psb argument buffer unreadable".to_string()));
                }
                if core
                    .read_bytes(target.guest_ptr + target_offset, 8)
                    .is_err()
                {
                    return Err((ERR_FAULT, "psb target unreadable".to_string()));
                }
                if !psb_targets.contains(&target_id) {
                    psb_targets.push(target_id);
                }
                jobs.push(Job::EncodePsb(PsbJob {
                    argbuf: argbuf_id,
                    slot_offset,
                    target: target_id,
                    target_offset,
                    slot_index,
                }));
            }
            OP_USE_RESOURCE => {
                // Payload (16 bytes): resource id u64,
                // usage u32 (0 read, 1 write, 2 read-write),
                // kind u32 (0 buffer, 1 texture).
                let id =
                    payload_u64(&e.payload, 0).ok_or_else(|| bad("use resource payload"))?;
                let usage =
                    payload_u32(&e.payload, 8).ok_or_else(|| bad("use resource payload"))?;
                let kind =
                    payload_u32(&e.payload, 12).ok_or_else(|| bad("use resource payload"))?;
                if usage > 2 {
                    return Err(bad("use resource usage out of range"));
                }
                match kind {
                    0 => {
                        if !metal.buffers.contains_key(&id) {
                            return Err(unknown("use resource buffer not registered"));
                        }
                    }
                    1 => {
                        if !metal.textures.contains_key(&id) {
                            return Err(unknown("use resource texture not registered"));
                        }
                    }
                    _ => return Err(unsupported("use resource kind out of range")),
                }
                if !resident_declared.contains(&id) {
                    resident_declared.push(id);
                }
            }
            other => {
                return Err(bad(&format!("unknown opcode {other}")));
            }
        }
    }
    if pass_texture.is_some() {
        return Err(bad("unterminated render pass"));
    }
    if in_compute {
        return Err(bad("unterminated compute encoder"));
    }
    Ok(jobs)
}


fn commit_block(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    queue: u64,
    block_ptr: u64,
    block_len: u64,
) -> u64 {
    if block_len as usize > MAX_BLOCK_BYTES || block_ptr == 0 {
        let mut state = cell.borrow_mut();
        return state.metal.fail(ERR_BAD_BLOCK, "block size out of range");
    }
    let bytes = match core.read_bytes(block_ptr, block_len as usize) {
        Ok(b) => b,
        Err(_) => {
            let mut state = cell.borrow_mut();
            return state.metal.fail(ERR_FAULT, "command block unreadable");
        }
    };
    let entries = match parse_block(&bytes) {
        Ok(e) => e,
        Err((code, msg)) => {
            let mut state = cell.borrow_mut();
            return state.metal.fail(code, &msg);
        }
    };
    // Validate against the registry first.
    let jobs = {
        let state = cell.borrow();
        if !state.metal.queues.contains_key(&queue) {
            drop(state);
            let mut state = cell.borrow_mut();
            return state.metal.fail(ERR_UNKNOWN_OBJECT, "commit on unknown queue");
        }
        match validate(&state.metal, core, &entries) {
            Ok(j) => j,
            Err((code, msg)) => {
                drop(state);
                let mut state = cell.borrow_mut();
                return state.metal.fail(code, &msg);
            }
        }
    };
    // Execute.
    for job in jobs {
        match job {
            Job::Draw(draw) => {
                if let Err((code, msg)) = execute_draw(cell, core, &draw) {
                    let mut state = cell.borrow_mut();
                    return state.metal.fail(code, &msg);
                }
            }
            Job::Compute(compute) => {
                if let Err((code, msg)) = execute_compute(cell, core, &compute) {
                    let mut state = cell.borrow_mut();
                    return state.metal.fail(code, &msg);
                }
            }
            Job::EncodePsb(psb) => {
                if let Err((code, msg)) = execute_psb(cell, core, &psb) {
                    let mut state = cell.borrow_mut();
                    return state.metal.fail(code, &msg);
                }
            }
            Job::Present(did) => present_drawable(cell, did),
        }
    }
    let mut state = cell.borrow_mut();
    state.metal.last_error = ERR_OK;
    ERR_OK
}

/// The device address of a guest buffer, mirroring it
/// into a device-address Vulkan buffer on first use. The
/// mirror snapshots the guest bytes at mirror time;
/// later guest writes refresh it at the next encode.
/// Refuses typed when the buffer is unknown or the PSB
/// gate is red.
fn buffer_device_address(
    cell: &Rc<RefCell<HleState>>,
    core: &BridgeCore,
    buffer_id: u64,
) -> Result<u64, (u64, String)> {
    let (guest_ptr, length) = {
        let state = cell.borrow();
        let buf = state
            .metal
            .buffers
            .get(&buffer_id)
            .ok_or((ERR_UNKNOWN_OBJECT, "buffer not registered".to_string()))?;
        (buf.guest_ptr, buf.length)
    };
    if let Err(reason) = psb_usable() {
        return Err((ERR_UNSUPPORTED, reason));
    }
    let bytes = core
        .read_bytes(guest_ptr, length)
        .map_err(|_| (ERR_FAULT, "psb target unreadable".to_string()))?;
    mirror_device_address(cell, buffer_id, &bytes)
}

/// Create or refresh the device-address mirror for a
/// guest buffer and return its device address. The
/// mirror lives in the registry so encoded addresses
/// stay valid across command buffers.
#[cfg(any(target_arch = "x86_64", target_os = "android"))]
fn mirror_device_address(
    cell: &Rc<RefCell<HleState>>,
    buffer_id: u64,
    bytes: &[u8],
) -> Result<u64, (u64, String)> {
    let device = metal_compat::vulkan::shared_device()
        .ok_or((ERR_UNSUPPORTED, "no Vulkan device".to_string()))?;
    let mut state = cell.borrow_mut();
    if let Some(mirror) = state.metal.psb_mirrors.get(&buffer_id) {
        if mirror.len >= bytes.len() {
            mirror
                .write(bytes)
                .map_err(|e| (ERR_FAULT, format!("psb mirror write: {e}")))?;
            return Ok(mirror.address);
        }
    }
    let mirror = device
        .create_device_address_buffer(bytes)
        .map_err(|e| (ERR_FAULT, format!("psb mirror create: {e}")))?;
    let address = mirror.address;
    state.metal.psb_mirrors.insert(buffer_id, mirror);
    state.metal.psb_addresses.insert(buffer_id, address);
    Ok(address)
}

#[cfg(not(any(target_arch = "x86_64", target_os = "android")))]
fn mirror_device_address(
    _cell: &Rc<RefCell<HleState>>,
    _buffer_id: u64,
    _bytes: &[u8],
) -> Result<u64, (u64, String)> {
    Err((
        ERR_UNSUPPORTED,
        "physical storage buffers need a Vulkan device".to_string(),
    ))
}

/// Execute one validated PSB slot encode: mirror the
/// target, then write `address + target_offset` into the
/// guest argument buffer at the slot offset. Validation
/// already ran for the whole block, so a failure here is
/// a host fault, never a partial validation.
fn execute_psb(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    job: &PsbJob,
) -> Result<(), (u64, String)> {
    let address = buffer_device_address(cell, core, job.target)?;
    let encoded = address
        .checked_add(job.target_offset)
        .ok_or((ERR_OUT_OF_BOUNDS, "psb address overflow".to_string()))?;
    let argbuf_ptr = {
        let state = cell.borrow();
        state
            .metal
            .buffers
            .get(&job.argbuf)
            .map(|b| b.guest_ptr)
            .ok_or((ERR_UNKNOWN_OBJECT, "psb argument buffer vanished".to_string()))?
    };
    core.write_bytes(argbuf_ptr + job.slot_offset, &encoded.to_le_bytes())
        .map_err(|_| (ERR_FAULT, "psb slot write fault".to_string()))?;
    Ok(())
}

fn execute_draw(
    cell: &Rc<RefCell<HleState>>,
    core: &BridgeCore,
    draw: &DrawJob,
) -> Result<(), (u64, String)> {
    // Resolve vertices (position + attribute), uniforms,
    // program, blend, and the bound texture.
    let (vertices, uniforms, program_shaders, blend, tex_data, pos_comp, has_attr) = {
        let state = cell.borrow();
        let metal = &state.metal;
        let (program, shaders, blend) = if draw.pipeline != 0 {
            let pipe = &metal.pipelines[&draw.pipeline];
            let lib = &metal.libraries[&pipe.library];
            let program = lib
                .program
                .clone()
                .ok_or((ERR_BAD_SHADER, "pipeline library has no render program".to_string()))?;
            (Some(program), lib.shaders.clone(), pipe.blend)
        } else {
            (None, None, None)
        };
        let (pos_comp, has_attr) = program
            .as_ref()
            .map(|p| p.vertex_layout())
            .unwrap_or((2, false));
        let stride = (pos_comp + if has_attr { 4 } else { 0 }) * 4;
        // Vertex data: the whole addressable range.
        let raw: Vec<u8> = if let Some((id, offset)) = draw.vertex_buffer {
            let buf = &metal.buffers[&id];
            let avail = buf.length - offset as usize;
            core.read_bytes(buf.guest_ptr + offset, avail)
                .map_err(|_| (ERR_FAULT, "vertex buffer read fault".to_string()))?
        } else if let Some(bytes) = &draw.vertex_bytes {
            bytes.clone()
        } else {
            Vec::new()
        };
        let fetch = |index: usize| -> Result<([f32; 4], [f32; 4]), (u64, String)> {
            let off = index * stride;
            if off + stride > raw.len() {
                return Err((ERR_OUT_OF_BOUNDS, "vertex read past data".to_string()));
            }
            let f = |o: usize| {
                f32::from_le_bytes([raw[o], raw[o + 1], raw[o + 2], raw[o + 3]])
            };
            let mut pos = [0.0f32, 0.0, 0.0, 1.0];
            for i in 0..pos_comp {
                pos[i] = f(off + i * 4);
            }
            let mut attr = [1.0f32, 1.0, 1.0, 1.0];
            if has_attr {
                for i in 0..4 {
                    attr[i] = f(off + (pos_comp + i) * 4);
                }
            }
            Ok((pos, attr))
        };
        let order: Vec<usize> = if let Some(indices) = &draw.indices {
            indices.iter().map(|i| *i as usize).collect()
        } else {
            (draw.vertex_start as usize..draw.vertex_start as usize + draw.vertex_count as usize)
                .collect()
        };
        let mut vertices = Vec::with_capacity(order.len());
        for &i in &order {
            vertices.push(fetch(i)?);
        }
        // Uniforms: fragment color (float4) from
        // fragment buffer/bytes 0; vertex scale
        // (float2) from vertex buffer/bytes 1.
        let mut uniforms = Uniforms::default();
        let frag_raw: Option<Vec<u8>> = if let Some((id, offset)) = draw.fragment_buffer {
            let buf = &metal.buffers[&id];
            core.read_bytes(buf.guest_ptr + offset, 16.min(buf.length)).ok()
        } else {
            draw.fragment_bytes.clone()
        };
        if let Some(bytes) = frag_raw {
            if bytes.len() >= 16 {
                for i in 0..4 {
                    uniforms.color[i] = f32::from_le_bytes([
                        bytes[i * 4],
                        bytes[i * 4 + 1],
                        bytes[i * 4 + 2],
                        bytes[i * 4 + 3],
                    ]);
                }
            }
        }
        let scale_raw: Option<Vec<u8>> = if let Some((id, offset)) = draw.vertex_scale_buffer {
            let buf = &metal.buffers[&id];
            core.read_bytes(buf.guest_ptr + offset, 8.min(buf.length)).ok()
        } else {
            draw.vertex_scale_bytes.clone()
        };
        if let Some(bytes) = scale_raw {
            if bytes.len() >= 8 {
                uniforms.scale = [
                    f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
                    f32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
                ];
            }
        }
        let tex_data = draw.fragment_texture.and_then(|id| {
            metal
                .textures
                .get(&id)
                .map(|t| (t.width, t.height, t.rgba.clone()))
        });
        let program_shaders = program.map(|p| (p, shaders));
        (vertices, uniforms, program_shaders, blend, tex_data, pos_comp, has_attr)
    };

    // Depth state resolution: with a depth attachment,
    // the set state applies (absent state = test
    // disabled); without one, the legacy per-draw
    // nearer-wins test applies.
    let depth_state = if draw.depth_texture.is_some() {
        draw.depth_state.unwrap_or(DepthState {
            compare: 7,
            write: false,
        })
    } else {
        DepthState::LEGACY
    };

    let mut state = cell.borrow_mut();
    let (w, h, rgba, depth) = {
        let tex = state
            .metal
            .textures
            .get(&draw.texture)
            .ok_or((ERR_UNKNOWN_OBJECT, "texture vanished".to_string()))?;
        let depth = match draw.depth_texture {
            Some(did) => state
                .metal
                .textures
                .get(&did)
                .map(|t| t.depth.clone())
                .unwrap_or_else(|| vec![1.0; (tex.width * tex.height) as usize]),
            None => vec![f32::INFINITY; (tex.width * tex.height) as usize],
        };
        (tex.width, tex.height, tex.rgba.clone(), depth)
    };
    // Vulkan path: every draw shape runs on the device when
    // one is available (real GPU on Android, lavapipe on
    // x86_64); any failure falls back to the CPU rasterizer
    // below. The scene carries the pre-clear framebuffer, so
    // load/clear semantics match the CPU path.
    let mut vulkan_fb: Option<Framebuffer> = None;
    if draw.vertex_count > 0 {
        let (program, shaders) = program_shaders
            .clone()
            .ok_or((ERR_BAD_BLOCK, "draw with no program".to_string()))?;
        let _ = program;
        #[cfg(any(target_arch = "x86_64", target_os = "android"))]
        {
            if metal_backend() != MetalBackend::Cpu {
                if let (Some(shaders), Some(device)) =
                    (&shaders, metal_compat::vulkan::shared_device())
                {
                    let mut vertex_bytes =
                        Vec::with_capacity(vertices.len() * (pos_comp + 4) * 4);
                    for (pos, attr) in &vertices {
                        for i in 0..pos_comp {
                            vertex_bytes.extend_from_slice(&pos[i].to_le_bytes());
                        }
                        if has_attr {
                            for v in attr {
                                vertex_bytes.extend_from_slice(&v.to_le_bytes());
                            }
                        }
                    }
                    let scene = metal_compat::vulkan::VulkanScene {
                        width: w,
                        height: h,
                        initial_rgba: &rgba,
                        clear: draw.clear,
                        initial_depth: &depth,
                        depth_clear: draw.depth_clear,
                        depth_state,
                        blend,
                        vertex_bytes: &vertex_bytes,
                        vertex_count: vertices.len() as u32,
                        pos_components: pos_comp as u32,
                        has_attr,
                        vert_spv: &shaders.vertex,
                        frag_spv: &shaders.fragment,
                        push_constants: &push_constant_bytes(&uniforms),
                        texture: tex_data
                            .as_ref()
                            .map(|(tw, th, rgba)| (*tw, *th, rgba.as_slice())),
                    };
                    if let Ok(out) = device.render_scene(&scene) {
                        vulkan_fb =
                            Framebuffer::from_rgba_depth(w, h, out.rgba, out.depth).ok();
                    }
                }
            }
        }
    }
    let mut fb = match vulkan_fb {
        Some(fb) => fb,
        None => {
            let mut fb = Framebuffer::from_rgba_depth(w, h, rgba, depth)
                .map_err(|e| (ERR_BAD_BLOCK, format!("framebuffer: {e:?}")))?;
            if let Some(clear) = draw.clear {
        // clear() also resets depth; restore attachment
        // depth semantics below via depth_clear.
        let saved_depth = fb.depth().to_vec();
        fb.clear(clear);
        if draw.depth_texture.is_some() {
            let mut restored = Framebuffer::from_rgba_depth(w, h, fb.pixels().to_vec(), saved_depth)
                .map_err(|e| (ERR_BAD_BLOCK, format!("framebuffer: {e:?}")))?;
            std::mem::swap(&mut fb, &mut restored);
        }
    }
    if let Some(dc) = draw.depth_clear {
        fb.clear_depth(dc);
    }
    if draw.vertex_count > 0 {
        let (program, _shaders) = program_shaders
            .ok_or((ERR_BAD_BLOCK, "draw with no program".to_string()))?;
        {
            // CPU path: vertex shader per vertex, then
            // rasterize with the fragment interpreter.
            let sampled = tex_data.as_ref().map(|(tw, th, rgba)| SampledTexture {
                width: *tw,
                height: *th,
                rgba,
            });
            program
                .run_fragment_tex([0.0; 4], &uniforms, sampled.as_ref())
                .map_err(|e| (ERR_BAD_SHADER, format!("fragment: {e:?}")))?;
            for tri in vertices.chunks_exact(3) {
                let mut verts = [Vertex::new(0.0, 0.0, 0.0, [1.0; 4]); 3];
                for (i, (pos, attr)) in tri.iter().enumerate() {
                    let (clip, varying) = program
                        .run_vertex_full(*pos, *attr, &uniforms)
                        .map_err(|e| (ERR_BAD_SHADER, format!("vertex: {e:?}")))?;
                    let wgt = if clip[3] == 0.0 { 1.0 } else { clip[3] };
                    verts[i] = Vertex::new(clip[0] / wgt, clip[1] / wgt, clip[2] / wgt, varying);
                }
                fb.draw_triangle_with_state(
                    &Triangle(verts),
                    &|varying| {
                        program
                            .run_fragment_tex(varying, &uniforms, sampled.as_ref())
                            .unwrap_or([0.0, 0.0, 0.0, 1.0])
                    },
                    blend,
                    depth_state,
                );
            }
        }
    }
            fb
        }
    };
    let pixels = fb.pixels().to_vec();
    let depths = fb.depth().to_vec();
    if let Some(tex) = state.metal.textures.get_mut(&draw.texture) {
        tex.rgba = pixels;
    }
    if let Some(did) = draw.depth_texture {
        if let Some(dtex) = state.metal.textures.get_mut(&did) {
            dtex.depth = depths;
        }
    }
    Ok(())
}

fn execute_compute(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    job: &ComputeJob,
) -> Result<(), (u64, String)> {
    let (kernel, bindings, pipeline_state) = {
        let state = cell.borrow();
        let metal = &state.metal;
        let cp = metal
            .compute_pipelines
            .get(&job.pipeline)
            .ok_or((ERR_UNKNOWN_OBJECT, "compute pipeline vanished".to_string()))?;
        // Cloned handle, shared cache: the first dispatch
        // compiles into it, later dispatches reuse it.
        let pipeline_state = cp.state.clone();
        let lib = metal
            .libraries
            .get(&cp.library)
            .ok_or((ERR_UNKNOWN_OBJECT, "compute library vanished".to_string()))?;
        let kernel = lib
            .kernels
            .iter()
            .find(|k| k.name == cp.kernel_name)
            .cloned()
            .ok_or((ERR_UNKNOWN_OBJECT, "kernel vanished".to_string()))?;
        let mut bindings = Vec::new();
        for (binding, kb) in kernel.buffers.iter().enumerate() {
            let (id, offset) = job.buffers[binding]
                .ok_or((ERR_BAD_BLOCK, "kernel binding unbound".to_string()))?;
            let buf = &metal.buffers[&id];
            bindings.push((kb.name.clone(), kb.writable, buf.guest_ptr, offset, buf.length));
        }
        (kernel, bindings, pipeline_state)
    };
    let mut inputs: std::collections::HashMap<String, Vec<f32>> = std::collections::HashMap::new();
    for (name, _writable, ptr, offset, length) in &bindings {
        let floats = (length - *offset as usize) / 4;
        let raw = core
            .read_bytes(ptr + offset, floats * 4)
            .map_err(|_| (ERR_FAULT, "compute buffer read fault".to_string()))?;
        let mut values = Vec::with_capacity(floats);
        for i in 0..floats {
            values.push(f32::from_le_bytes([
                raw[i * 4],
                raw[i * 4 + 1],
                raw[i * 4 + 2],
                raw[i * 4 + 3],
            ]));
        }
        inputs.insert(name.clone(), values);
    }
    // Vulkan compute when a device is available; any
    // failure falls back to the CPU kernel interpreter.
    let mut vulkan_out: Option<Vec<f32>> = None;
    #[cfg(any(target_arch = "x86_64", target_os = "android"))]
    {
        if metal_backend() != MetalBackend::Cpu {
            if let (Ok(spv), Some(device)) = (
                pipeline_state.prepare_dispatch(),
                metal_compat::vulkan::shared_device(),
            ) {
                let ordered: Vec<&[f32]> = bindings
                    .iter()
                    .map(|(name, ..)| inputs[name].as_slice())
                    .collect();
                let output_index = bindings
                    .iter()
                    .position(|(name, writable, ..)| {
                        *writable && *name == kernel.assignment.target_buffer
                    })
                    .unwrap_or(usize::MAX);
                if output_index != usize::MAX {
                    vulkan_out = device
                        .dispatch_compute_buffers(&spv, &ordered, output_index, job.count)
                        .ok();
                }
            }
        }
    }
    let _ = &pipeline_state;
    let out = match vulkan_out {
        Some(out) => out,
        None => kernel
            .run(&inputs, job.count)
            .map_err(|e| (ERR_BAD_SHADER, format!("kernel: {e:?}")))?,
    };
    // Write the target buffer back to guest memory.
    for (name, writable, ptr, offset, _length) in &bindings {
        if *writable && *name == kernel.assignment.target_buffer {
            let mut bytes = Vec::with_capacity(out.len() * 4);
            for v in &out {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
            core.write_bytes(ptr + offset, &bytes)
                .map_err(|_| (ERR_FAULT, "compute buffer write fault".to_string()))?;
        }
    }
    Ok(())
}


fn present_drawable(cell: &Rc<RefCell<HleState>>, did: u64) {
    let mut state = cell.borrow_mut();
    let (layer_addr, w, h, rgba) = {
        let Some(drawable) = state.metal.drawables.get_mut(&did) else {
            return;
        };
        drawable.presented = true;
        let tex_id = drawable.texture;
        let layer_addr = drawable.layer_addr;
        let Some(tex) = state.metal.textures.get(&tex_id) else {
            return;
        };
        (layer_addr, tex.width, tex.height, tex.rgba.clone())
    };
    state.metal.layer_drawable.remove(&layer_addr);
    let Some(&layer_id) = state.guest_layers.get(&layer_addr) else {
        return;
    };
    let Some(root) = state.uikit.guest_layer_root_of(layer_id) else {
        return;
    };
    if let Some(layer) = state.uikit.guest_layer_mut(root, layer_id) {
        layer.contents = coregraphics::CGImage::new(w as usize, h as usize, rgba).ok();
        layer.contents_gravity = "resize".to_string();
        layer.contents_scale = 1.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(entries: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (op, payload) in entries {
            body.extend_from_slice(&op.to_le_bytes());
            body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            body.extend_from_slice(payload);
            while body.len() % 8 != 0 {
                body.push(0);
            }
        }
        let total = 16 + body.len();
        let mut out = Vec::new();
        out.extend_from_slice(&BLOCK_MAGIC.to_le_bytes());
        out.extend_from_slice(&BLOCK_VERSION.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn block_validation_rejects_bad_magic_and_overrun() {
        assert!(parse_block(&[0u8; 16]).is_err());
        let mut b = block(&[(OP_END_PASS, vec![])]);
        b[12] = 0xFF; // total past buffer
        assert!(parse_block(&b).is_err());
        let good = block(&[(OP_END_PASS, vec![])]);
        assert_eq!(parse_block(&good).unwrap().len(), 1);
    }

    #[test]
    fn block_validation_caps_entries() {
        let many: Vec<(u32, Vec<u8>)> = (0..MAX_ENTRIES + 1).map(|_| (OP_END_PASS, vec![])).collect();
        assert!(parse_block(&block(&many)).is_err());
    }
}
