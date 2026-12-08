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
//! MSL subset and compile to SPIR-V. On x86_64 hosts
//! with a working lavapipe device, single-triangle
//! draws run through Vulkan; everything else (and all
//! aarch64/qemu runs) uses the CPU rasterizer with the
//! MSL interpreter shading pixels. Presentation copies
//! the drawable texture into the CAMetalLayer's host
//! mirror layer contents.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use metal_compat::msl::{MslProgram, Uniforms};
use metal_compat::rasterizer::{Framebuffer, Triangle, Vertex};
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
    pub program: MslProgram,
    pub shaders: Option<CompiledShaders>,
}

pub struct MetalPipeline {
    pub library: u64,
    pub vertex_name: String,
    pub fragment_name: String,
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
    pub buffers: HashMap<u64, MetalBuffer>,
    pub textures: HashMap<u64, MetalTexture>,
    pub drawables: HashMap<u64, MetalDrawable>,
    /// Current unpresented drawable per layer address.
    pub layer_drawable: HashMap<u64, u64>,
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

/// Backend code for DEVICE_INFO: 1 when the Vulkan
/// (lavapipe) path is usable on this host, else 0 (CPU
/// rasterizer). Probed once per call; device creation
/// itself is cheap to attempt.
fn backend_code() -> u64 {
    #[cfg(target_arch = "x86_64")]
    {
        if metal_compat::vulkan::VulkanSoftwareDevice::new().is_ok() {
            return 1;
        }
    }
    0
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
            match MslProgram::parse(&source) {
                Ok(program) => {
                    let shaders = compile_msl_to_spirv(&program).ok();
                    let id = state.metal.alloc_id();
                    state.metal.libraries.insert(id, MetalLibrary { program, shaders });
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
        // 0 vertex, 1 fragment), 0 missing.
        B_FUNCTION_LOOKUP => {
            let name = read_guest_string(core, x[2], x[3]);
            let state = cell.borrow();
            if let Some(lib) = state.metal.libraries.get(&x[1]) {
                if lib.program.vertex.name == name {
                    gate.x[0] = 1;
                    gate.x[1] = 0;
                } else if lib.program.fragment.name == name {
                    gate.x[0] = 1;
                    gate.x[1] = 1;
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
                    .map(|lib| {
                        lib.program.vertex.name == vname
                            && lib.program.fragment.name == fname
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
        // 11 device info: x1 device -> backend code
        // (0 CPU rasterizer, 1 Vulkan/lavapipe).
        B_DEVICE_INFO => {
            gate.x[0] = backend_code();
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
    vertex_start: u32,
    vertex_count: u32,
}

enum Job {
    Draw(DrawJob),
    Present(u64),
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
    let mut jobs = Vec::new();
    let mut pass_texture: Option<u64> = None;
    let mut pass_clear: Option<[f32; 4]> = None;
    let mut pipeline: Option<u64> = None;
    let mut vbuf: Option<(u64, u64)> = None;
    let mut vbytes: Option<Vec<u8>> = None;
    let mut vscale_buf: Option<(u64, u64)> = None;
    let mut vscale_bytes: Option<Vec<u8>> = None;
    let mut fbuf: Option<(u64, u64)> = None;
    let mut fbytes: Option<Vec<u8>> = None;
    let mut pass_has_draw = false;

    for e in entries {
        match e.opcode {
            OP_BEGIN_PASS => {
                if pass_texture.is_some() {
                    return Err(bad("nested render pass"));
                }
                let tex = payload_u64(&e.payload, 0).ok_or_else(|| bad("begin pass payload"))?;
                let load = payload_u32(&e.payload, 8).ok_or_else(|| bad("begin pass payload"))?;
                if !metal.textures.contains_key(&tex) {
                    return Err(unknown("render pass texture not registered"));
                }
                pass_clear = match load {
                    // MTLLoadActionClear = 2.
                    2 => Some([
                        payload_f32(&e.payload, 12).unwrap_or(0.0),
                        payload_f32(&e.payload, 16).unwrap_or(0.0),
                        payload_f32(&e.payload, 20).unwrap_or(0.0),
                        payload_f32(&e.payload, 24).unwrap_or(1.0),
                    ]),
                    // Load = 0 keeps contents; DontCare
                    // = 1 clears to transparent black for
                    // determinism.
                    0 => None,
                    1 => Some([0.0, 0.0, 0.0, 0.0]),
                    _ => return Err(bad("unknown load action")),
                };
                pass_texture = Some(tex);
                pass_has_draw = false;
            }
            OP_SET_PIPELINE => {
                let id = payload_u64(&e.payload, 0).ok_or_else(|| bad("pipeline payload"))?;
                if !metal.pipelines.contains_key(&id) {
                    return Err(unknown("pipeline not registered"));
                }
                pipeline = Some(id);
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
                    return Err((ERR_UNSUPPORTED, "vertex buffer index > 1".to_string()));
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
                    return Err((ERR_UNSUPPORTED, "vertex bytes index > 1".to_string()));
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
                    return Err((ERR_UNSUPPORTED, "fragment buffer index > 0".to_string()));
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
                    return Err((ERR_UNSUPPORTED, "fragment bytes index > 0".to_string()));
                }
                fbytes = Some(e.payload[8..8 + len].to_vec());
                fbuf = None;
            }
            OP_DRAW => {
                let prim = payload_u32(&e.payload, 0).ok_or_else(|| bad("draw payload"))?;
                let start = payload_u32(&e.payload, 4).ok_or_else(|| bad("draw payload"))?;
                let count = payload_u32(&e.payload, 8).ok_or_else(|| bad("draw payload"))?;
                // MTLPrimitiveTypeTriangle = 3.
                if prim != 3 {
                    return Err((ERR_UNSUPPORTED, "only triangle primitives".to_string()));
                }
                if count > MAX_VERTICES {
                    return Err(oob("vertex count over cap"));
                }
                let tex = pass_texture.ok_or_else(|| bad("draw outside render pass"))?;
                let pipe = pipeline.ok_or_else(|| bad("draw with no pipeline"))?;
                if vbuf.is_none() && vbytes.is_none() {
                    return Err(bad("draw with no vertex data"));
                }
                // Bounds: float2 positions, 8 bytes each.
                let need = (start as usize + count as usize) * 8;
                if let Some((id, offset)) = vbuf {
                    let buf = &metal.buffers[&id];
                    if offset as usize + need > buf.length {
                        return Err(oob("vertex range past buffer end"));
                    }
                    // The guest bytes must be readable.
                    if core
                        .read_bytes(buf.guest_ptr + offset, need.min(4096))
                        .is_err()
                    {
                        return Err((ERR_FAULT, "vertex buffer unreadable".to_string()));
                    }
                }
                if let Some(bytes) = &vbytes {
                    if need > bytes.len() {
                        return Err(oob("vertex range past bytes end"));
                    }
                }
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
                    vertex_start: start,
                    vertex_count: count,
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
                            vertex_start: 0,
                            vertex_count: 0,
                        }));
                    }
                }
                pass_texture = None;
                pass_clear = None;
            }
            other => {
                return Err(bad(&format!("unknown opcode {other}")));
            }
        }
    }
    if pass_texture.is_some() {
        return Err(bad("unterminated render pass"));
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
            Job::Present(did) => present_drawable(cell, did),
        }
    }
    let mut state = cell.borrow_mut();
    state.metal.last_error = ERR_OK;
    ERR_OK
}

fn execute_draw(
    cell: &Rc<RefCell<HleState>>,
    core: &BridgeCore,
    draw: &DrawJob,
) -> Result<(), (u64, String)> {
    // Resolve uniforms + positions.
    let (positions, uniforms, program_shaders) = {
        let state = cell.borrow();
        let metal = &state.metal;
        // Positions: float2 per vertex.
        let raw: Vec<u8> = if let Some((id, offset)) = draw.vertex_buffer {
            let buf = &metal.buffers[&id];
            let need = (draw.vertex_start as usize + draw.vertex_count as usize) * 8;
            core.read_bytes(buf.guest_ptr + offset, need)
                .map_err(|_| (ERR_FAULT, "vertex buffer read fault".to_string()))?
        } else if let Some(bytes) = &draw.vertex_bytes {
            bytes.clone()
        } else {
            Vec::new()
        };
        let mut positions = Vec::new();
        let start = draw.vertex_start as usize;
        for i in start..start + draw.vertex_count as usize {
            let off = i * 8;
            if off + 8 > raw.len() {
                return Err((ERR_OUT_OF_BOUNDS, "vertex read past data".to_string()));
            }
            let x = f32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
            let y = f32::from_le_bytes([raw[off + 4], raw[off + 5], raw[off + 6], raw[off + 7]]);
            positions.push([x, y]);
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
        let shaders = if draw.pipeline != 0 {
            let pipe = &metal.pipelines[&draw.pipeline];
            let lib = &metal.libraries[&pipe.library];
            Some((lib.program.clone(), lib.shaders.clone()))
        } else {
            None
        };
        (positions, uniforms, shaders)
    };

    let mut state = cell.borrow_mut();
    let tex = state
        .metal
        .textures
        .get_mut(&draw.texture)
        .ok_or((ERR_UNKNOWN_OBJECT, "texture vanished".to_string()))?;
    let (w, h) = (tex.width, tex.height);
    let mut fb = Framebuffer::from_rgba(w, h, tex.rgba.clone())
        .map_err(|e| (ERR_BAD_BLOCK, format!("framebuffer: {e:?}")))?;
    if let Some(clear) = draw.clear {
        fb.clear(clear);
    }
    if draw.vertex_count > 0 {
        let (program, shaders) = program_shaders
            .ok_or((ERR_BAD_BLOCK, "draw with no program".to_string()))?;
        // Vulkan path: x86_64 + SPIR-V + single triangle.
        let mut rendered = false;
        #[cfg(target_arch = "x86_64")]
        {
            if positions.len() == 3 {
                if let Some(shaders) = &shaders {
                    if let Ok(device) = metal_compat::vulkan::VulkanSoftwareDevice::new() {
                        let verts = [positions[0], positions[1], positions[2]];
                        let clear = draw.clear.unwrap_or([0.0, 0.0, 0.0, 0.0]);
                        if let Ok(rgba) = device.render_with_spirv(
                            w,
                            h,
                            clear,
                            &verts,
                            &shaders.vertex,
                            &shaders.fragment,
                            &push_constant_bytes(&uniforms),
                        ) {
                            if rgba.len() == (w as usize) * (h as usize) * 4 {
                                fb = Framebuffer::from_rgba(w, h, rgba).unwrap_or(fb);
                                rendered = true;
                            }
                        }
                    }
                }
            }
        }
        if !rendered {
            // CPU path: vertex shader per vertex, then
            // rasterize with the fragment interpreter.
            program
                .run_fragment([0.0; 4], &uniforms)
                .map_err(|e| (ERR_BAD_SHADER, format!("fragment: {e:?}")))?;
            for tri in positions.chunks_exact(3) {
                let mut verts = [Vertex::new(0.0, 0.0, 0.0, [1.0; 4]); 3];
                for (i, p) in tri.iter().enumerate() {
                    let out = program
                        .run_vertex(*p, &uniforms)
                        .map_err(|e| (ERR_BAD_SHADER, format!("vertex: {e:?}")))?;
                    verts[i] = Vertex::new(out[0], out[1], out[2], [1.0; 4]);
                }
                fb.draw_triangle_with_fragment(&Triangle(verts), &|varying| {
                    program
                        .run_fragment(varying, &uniforms)
                        .unwrap_or([0.0, 0.0, 0.0, 1.0])
                });
            }
        }
    }
    tex.rgba = fb.pixels().to_vec();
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
