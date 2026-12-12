//! MSL subset to SPIR-V compiler, via rspirv.
//!
//! Milestone 27. Translates the same MSL subset the interpreter
//! runs (one `vertex` and one `fragment` function, each a single
//! `return` of an expression built from `float`/`float2`/`float3`/
//! `float4` constructors, identifiers, `.x`/`.y`/`.z`/`.w` member
//! access, and `+`, `-`, `*`, `/` with scalar broadcast) into real
//! SPIR-V modules. Uniforms travel as push constants: one block of
//! three `vec4`s, `scale` in `.xy` of member 0, `color` member 1,
//! `color2` member 2, 48 bytes at offsets 0/16/32. The vertex stage
//! writes `gl_Position` from the compiled expression and a constant
//! red varying, matching the interpreter, which shades from the
//! test triangle's red vertex colors; the fragment stage writes
//! the compiled expression to location 0.
//!
//! These are real modules, not records: they load into a Vulkan
//! shader module on lavapipe (`vulkan::render_with_spirv`), and
//! `validate_spirv` re-parses them with rspirv's own loader.

use super::framebuffer_fetch::FetchLowering;
use super::msl::{Expr, MslProgram, MslType, Uniforms};
use rspirv::binary::Assemble;
use rspirv::dr::{Builder, Operand};
use rspirv::spirv;
use std::collections::HashMap;
use std::fmt;

/// What can go wrong compiling MSL to SPIR-V.
#[derive(Debug)]
pub enum SpirvError {
    Build(String),
    Type(String),
    UnknownName(String),
    Invalid(String),
    /// A named expression bound refused the shader before
    /// emission recursed over it (see `msl::check_expr_bounds`).
    BoundExceeded {
        bound: &'static str,
        structure: &'static str,
        limit: usize,
        observed: usize,
    },
}

impl fmt::Display for SpirvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SpirvError::Build(what) => write!(f, "SPIR-V build error: {what}"),
            SpirvError::Type(what) => write!(f, "SPIR-V type error: {what}"),
            SpirvError::UnknownName(name) => write!(f, "SPIR-V unknown name: {name}"),
            SpirvError::Invalid(what) => write!(f, "invalid SPIR-V: {what}"),
            SpirvError::BoundExceeded {
                bound,
                structure,
                limit,
                observed,
            } => write!(
                f,
                "SPIR-V bound exceeded: {structure} exceeds the {bound} bound of {limit} (observed {observed})"
            ),
        }
    }
}

impl std::error::Error for SpirvError {}

type SpirvResult<T> = Result<T, SpirvError>;

fn build_err<T>(r: Result<T, rspirv::dr::Error>) -> SpirvResult<T> {
    r.map_err(|e| SpirvError::Build(format!("{e:?}")))
}

/// One compiled program: a vertex and a fragment SPIR-V module,
/// as words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledShaders {
    pub vertex: Vec<u32>,
    pub fragment: Vec<u32>,
    /// Color attachment the fragment shader fetches
    /// (`[[color(0)]]`), when it declares one. How the
    /// fragment module reads it is `fetch_lowering`:
    /// from the shadow image at descriptor set 0,
    /// binding `framebuffer_fetch::FETCH_BINDING` (the
    /// renderer must bind the refreshed shadow there),
    /// or in place through a `TileImageEXT` variable
    /// (no descriptor to bind).
    pub fetch_attachment: Option<u32>,
    /// Lowering of the fetch, when the program fetches
    /// (`Shadow` when it does not).
    pub fetch_lowering: FetchLowering,
}

/// Push constant layout: three vec4s, 48 bytes.
pub const PUSH_CONSTANT_SIZE: usize = 48;

/// Lay `uniforms` out as push-constant bytes: `scale` in the
/// first two floats of member 0, `color` in member 1, `color2` in
/// member 2. Members sit at offsets 0, 16, and 32.
pub fn push_constant_bytes(uniforms: &Uniforms) -> Vec<u8> {
    let mut floats = [0.0f32; 12];
    floats[0] = uniforms.scale[0];
    floats[1] = uniforms.scale[1];
    floats[4..8].copy_from_slice(&uniforms.color);
    floats[8..12].copy_from_slice(&uniforms.color2);
    floats.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Compile an MSL program to SPIR-V vertex and fragment modules.
/// Covers the full MSL subset the interpreter runs: float2/3/4
/// positions, an optional float4 vertex attribute carried
/// through the varying, and fragment texture sampling through
/// one combined image sampler at descriptor set 0, binding 0.
/// Programs outside that shape run on the CPU interpreter.
pub fn compile_msl_to_spirv(program: &MslProgram) -> SpirvResult<CompiledShaders> {
    compile_msl_to_spirv_with_lowering(program, FetchLowering::Shadow)
}

/// Compile with the framebuffer fetch lowered the
/// given way. Only a `[[color(n)]]` parameter takes
/// the lowering; ordinary texture sampling is
/// unchanged either way, so a non-fetching program
/// compiles identically under both.
pub fn compile_msl_to_spirv_with_lowering(
    program: &MslProgram,
    lowering: FetchLowering,
) -> SpirvResult<CompiledShaders> {
    // Emission recurses over the expression trees. A parsed
    // program fits the parse bounds by construction; check
    // anyway, without recursion, so a hand-built program past
    // the bounds refuses typed instead of overflowing here.
    for body in [&program.vertex.body, &program.fragment.body] {
        super::msl::check_expr_bounds(body).map_err(|e| match e {
            super::msl::MslError::BoundExceeded {
                bound,
                structure,
                limit,
                observed,
            } => SpirvError::BoundExceeded {
                bound,
                structure,
                limit,
                observed,
            },
            other => SpirvError::Type(other.to_string()),
        })?;
    }
    let (pos_comp, _) = program.vertex_layout();
    if !(2..=4).contains(&pos_comp) {
        return Err(SpirvError::Type(
            "program shape is not on the SPIR-V path".to_string(),
        ));
    }
    if let Some(index) = program.fragment_fetch_attachment() {
        if index != 0 {
            return Err(SpirvError::Type(format!(
                "framebuffer fetch refused: only color attachment 0 can be fetched, got {index}"
            )));
        }
    }
    Ok(CompiledShaders {
        vertex: compile_vertex(program)?,
        fragment: compile_fragment(program, lowering)?,
        fetch_attachment: program.fragment_fetch_attachment(),
        fetch_lowering: if program.fragment_fetch_attachment().is_some() {
            lowering
        } else {
            FetchLowering::Shadow
        },
    })
}

/// Check a module: the SPIR-V magic, then a full parse with
/// rspirv's own loader.
pub fn validate_spirv(words: &[u32]) -> SpirvResult<()> {
    if words.first() != Some(&0x0723_0203) {
        return Err(SpirvError::Invalid(format!(
            "bad SPIR-V magic: {:#x}",
            words.first().copied().unwrap_or(0)
        )));
    }
    rspirv::dr::load_words(words)
        .map_err(|e| SpirvError::Invalid(format!("SPIR-V parse failed: {e:?}")))?;
    Ok(())
}

/// SPIR-V opcodes and enum operands the tile-image
/// gate asserts on (SPV_EXT_shader_tile_image).
pub const OP_IMAGE_FETCH: u32 = 95;
pub const OP_COLOR_ATTACHMENT_READ_EXT: u32 = 4160;
pub const CAP_TILE_IMAGE_COLOR_READ_ACCESS_EXT: u32 = 4166;
pub const EXEC_MODE_NON_COHERENT_COLOR_ATTACHMENT_READ_EXT: u32 = 4169;
pub const STORAGE_CLASS_TILE_IMAGE_EXT: u32 = 4172;
pub const DIM_TILE_IMAGE_DATA_EXT: u32 = 4173;

/// Instruction-selection summary of a SPIR-V module:
/// every opcode, the declared capabilities and
/// execution modes, the storage classes of its
/// variables, and the dims of its image types. Walked
/// from the binary encoding (each instruction's first
/// word carries its length and opcode), so the
/// summary reflects exactly the words a driver would
/// receive.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SpirvSummary {
    pub opcodes: Vec<u32>,
    pub capabilities: Vec<u32>,
    pub execution_modes: Vec<u32>,
    pub variable_storage_classes: Vec<u32>,
    pub image_dims: Vec<u32>,
}

impl SpirvSummary {
    pub fn has_opcode(&self, opcode: u32) -> bool {
        self.opcodes.contains(&opcode)
    }
}

pub fn summarize_spirv(words: &[u32]) -> SpirvSummary {
    let mut summary = SpirvSummary::default();
    let mut i = 5; // magic, version, generator, bound, schema
    while i < words.len() {
        let first = words[i];
        let opcode = first & 0xffff;
        let len = (first >> 16) as usize;
        if len == 0 || i + len > words.len() {
            break;
        }
        summary.opcodes.push(opcode);
        match opcode {
            17 => summary.capabilities.push(words[i + 1]), // OpCapability
            16 => summary.execution_modes.push(words[i + 2]), // OpExecutionMode
            59 => summary.variable_storage_classes.push(words[i + 3]), // OpVariable
            25 => summary.image_dims.push(words[i + 3]),    // OpTypeImage: result, sampled type, dim
            _ => {}
        }
        i += len;
    }
    summary
}

/// Workgroup size of the PSB probe kernel.
pub const PSB_PROBE_LOCAL_SIZE: u32 = 64;

/// Whether this SPIR-V writer can emit physical-storage-buffer
/// loads: the probe kernel builds and re-parses. Tier
/// reporting reads this, so tier 2 is never advertised on a
/// writer that cannot emit the dereference. Cached after the
/// first check.
pub fn psb_emission_supported() -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        compile_psb_probe()
            .map(|words| validate_spirv(&words).is_ok())
            .unwrap_or(false)
    })
}

/// Compile the physical-storage-buffer probe kernel: a
/// compute module that loads a 64-bit device address from an
/// argument buffer (descriptor set 0, binding 0: one `u64`
/// PSB slot at offset 0), converts it with `OpConvertUToPtr`
/// to a `PhysicalStorageBuffer` pointer, loads
/// `target[gid]`, and stores `target[gid] + gid` into the
/// output buffer (binding 1). This is the tier 2 shape: an
/// encoded GPU address the shader dereferences, with no
/// descriptor naming the target.
///
/// The module declares `PhysicalStorageBufferAddresses` and
/// `Int64`, uses the `PhysicalStorageBuffer64` addressing
/// model, and targets SPIR-V 1.5 (Vulkan 1.2+). It only
/// runs where the PSB capability gate passes
/// (`bufferDeviceAddress` enabled); elsewhere pipeline
/// creation is never attempted.
pub fn compile_psb_probe() -> SpirvResult<Vec<u32>> {
    let mut b = Builder::new();
    b.set_version(1, 5);
    b.capability(spirv::Capability::Shader);
    b.capability(spirv::Capability::Int64);
    b.capability(spirv::Capability::PhysicalStorageBufferAddresses);
    // No OpExtension: at SPIR-V 1.5 the capability is
    // declared directly (the shape glslang emits for
    // vulkan1.2 buffer references).
    b.memory_model(
        spirv::AddressingModel::PhysicalStorageBuffer64,
        spirv::MemoryModel::GLSL450,
    );

    // All types up front (see ModuleBuilder): no type may
    // be created while building the function.
    let void = b.type_void();
    let uint = b.type_int(32, 0);
    let ulong = b.type_int(64, 0);
    let uint3 = b.type_vector(uint, 3);
    let runtime_array = b.type_runtime_array(uint);
    b.decorate(
        runtime_array,
        spirv::Decoration::ArrayStride,
        vec![Operand::LiteralBit32(4)],
    );
    // The PSB pointee and the output buffer share one
    // Block struct shape (runtime array at offset 0);
    // rspirv deduplicates identical struct types, so one
    // type id serves both and is decorated once.
    let psb_struct = b.type_struct(vec![runtime_array]);
    b.decorate(psb_struct, spirv::Decoration::Block, vec![]);
    b.member_decorate(
        psb_struct,
        0,
        spirv::Decoration::Offset,
        vec![Operand::LiteralBit32(0)],
    );
    let out_struct = psb_struct;
    // The argument buffer: one u64 PSB slot at offset 0.
    let arg_struct = b.type_struct(vec![ulong]);
    b.decorate(arg_struct, spirv::Decoration::Block, vec![]);
    b.member_decorate(
        arg_struct,
        0,
        spirv::Decoration::Offset,
        vec![Operand::LiteralBit32(0)],
    );
    let ptr_input_uint3 = b.type_pointer(None, spirv::StorageClass::Input, uint3);
    let ptr_arg_struct = b.type_pointer(None, spirv::StorageClass::StorageBuffer, arg_struct);
    let ptr_arg_ulong = b.type_pointer(None, spirv::StorageClass::StorageBuffer, ulong);
    let ptr_out_struct = b.type_pointer(None, spirv::StorageClass::StorageBuffer, out_struct);
    let ptr_out_uint = b.type_pointer(None, spirv::StorageClass::StorageBuffer, uint);
    let ptr_psb_struct = b.type_pointer(
        None,
        spirv::StorageClass::PhysicalStorageBuffer,
        psb_struct,
    );
    let ptr_psb_uint = b.type_pointer(None, spirv::StorageClass::PhysicalStorageBuffer, uint);
    let fn_ty = b.type_function(void, vec![]);

    let global_id = b.variable(ptr_input_uint3, None, spirv::StorageClass::Input, None);
    b.decorate(
        global_id,
        spirv::Decoration::BuiltIn,
        vec![Operand::BuiltIn(spirv::BuiltIn::GlobalInvocationId)],
    );
    let argbuf = b.variable(
        ptr_arg_struct,
        None,
        spirv::StorageClass::StorageBuffer,
        None,
    );
    b.decorate(
        argbuf,
        spirv::Decoration::DescriptorSet,
        vec![Operand::LiteralBit32(0)],
    );
    b.decorate(
        argbuf,
        spirv::Decoration::Binding,
        vec![Operand::LiteralBit32(0)],
    );
    let outbuf = b.variable(
        ptr_out_struct,
        None,
        spirv::StorageClass::StorageBuffer,
        None,
    );
    b.decorate(
        outbuf,
        spirv::Decoration::DescriptorSet,
        vec![Operand::LiteralBit32(0)],
    );
    b.decorate(
        outbuf,
        spirv::Decoration::Binding,
        vec![Operand::LiteralBit32(1)],
    );

    let main = build_err(b.begin_function(
        void,
        None,
        spirv::FunctionControl::empty(),
        fn_ty,
    ))?;
    b.entry_point(
        spirv::ExecutionModel::GLCompute,
        main,
        "main",
        &[global_id, argbuf, outbuf],
    );
    b.execution_mode(
        main,
        spirv::ExecutionMode::LocalSize,
        &[PSB_PROBE_LOCAL_SIZE, 1, 1],
    );
    build_err(b.begin_block(None))?;

    let zero = b.constant_bit32(uint, 0);
    let gid3 = build_err(b.load(uint3, None, global_id, None, vec![]))?;
    let gid = build_err(b.composite_extract(uint, None, gid3, vec![0]))?;
    // Load the encoded device address from the argument
    // buffer's PSB slot and convert it to a physical
    // storage buffer pointer: the dereference tier 2
    // exists for.
    let addr_ptr = build_err(b.access_chain(ptr_arg_ulong, None, argbuf, vec![zero]))?;
    let addr = build_err(b.load(ulong, None, addr_ptr, None, vec![]))?;
    let psb_ptr = build_err(b.convert_u_to_ptr(ptr_psb_struct, None, addr))?;
    let elem_ptr = build_err(b.access_chain(ptr_psb_uint, None, psb_ptr, vec![zero, gid]))?;
    // Physical-storage-buffer accesses must carry the
    // Aligned memory operand (VUID-StandaloneSpirv-
    // PhysicalStorageBuffer64-04708): u32 elements at
    // 4-byte alignment.
    let value = build_err(b.load(
        uint,
        None,
        elem_ptr,
        Some(spirv::MemoryAccess::ALIGNED),
        vec![Operand::LiteralBit32(4)],
    ))?;
    let sum = build_err(b.i_add(uint, None, value, gid))?;
    let out_ptr = build_err(b.access_chain(ptr_out_uint, None, outbuf, vec![zero, gid]))?;
    build_err(b.store(out_ptr, sum, None, vec![]))?;
    build_err(b.ret())?;
    build_err(b.end_function())?;
    Ok(b.module().assemble())
}

fn components(ty: MslType) -> usize {
    match ty {
        MslType::Float | MslType::Uint | MslType::Int => 1,
        MslType::Float2 => 2,
        MslType::Float3 => 3,
        MslType::Float4 => 4,
        MslType::Texture | MslType::Sampler => 0,
    }
}

/// Shared builder state for one module: the scalar and vector
/// types, the push-constant block, and its variable.
///
/// Every type is created up front in `new`. SPIR-V requires all
/// type declarations to precede constants and global variables in
/// the types section, so no type may be created while building a
/// function: a lazily created pointer type lands after the
/// variables and lavapipe rejects the module.
struct ModuleBuilder {
    b: Builder,
    void: spirv::Word,
    float: spirv::Word,
    vec2: spirv::Word,
    vec3: spirv::Word,
    vec4: spirv::Word,
    uint: spirv::Word,
    ptr_input_vec2: spirv::Word,
    ptr_input_vec3: spirv::Word,
    ptr_input_vec4: spirv::Word,
    ptr_output_vec4: spirv::Word,
    ptr_pc_vec4: spirv::Word,
    sampled_image_ty: spirv::Word,
    ptr_sampled_image: spirv::Word,
    /// Plain sampled-image type for framebuffer fetch
    /// (`OpImageFetch` reads an image, not a sampled
    /// image), plus its pointer and the integer types
    /// the fetch coordinate needs.
    image_ty: spirv::Word,
    ptr_image: spirv::Word,
    int: spirv::Word,
    ivec2: spirv::Word,
    fn_ty: spirv::Word,
    pc: spirv::Word,
    /// The fragment texture variable, when the program
    /// samples one; set by `compile_fragment`.
    tex_var: Option<spirv::Word>,
    tex_name: Option<String>,
    /// The shadow fetch image variable, when the program
    /// fetches the framebuffer; set by
    /// `compile_fragment`.
    fetch_var: Option<spirv::Word>,
    fetch_name: Option<String>,
    /// Tile-image types, present only when the module
    /// lowers a fetch to the tile-image path (the
    /// TileImageDataEXT dim needs its capability, so
    /// the types are created only then).
    tile_image_ty: Option<spirv::Word>,
    ptr_tile_image: Option<spirv::Word>,
}

impl ModuleBuilder {
    fn new(tile_fetch: bool) -> Self {
        let mut b = Builder::new();
        b.capability(spirv::Capability::Shader);
        if tile_fetch {
            b.capability(spirv::Capability::TileImageColorReadAccessEXT);
            b.extension("SPV_EXT_shader_tile_image");
        }
        b.memory_model(spirv::AddressingModel::Logical, spirv::MemoryModel::GLSL450);
        let void = b.type_void();
        let float = b.type_float(32, None);
        let vec2 = b.type_vector(float, 2);
        let vec3 = b.type_vector(float, 3);
        let vec4 = b.type_vector(float, 4);
        let uint = b.type_int(32, 0);
        // Push-constant block: { vec4 scale4; vec4 color; vec4 color2; }
        let pc_struct = b.type_struct(vec![vec4, vec4, vec4]);
        b.decorate(pc_struct, spirv::Decoration::Block, vec![]);
        b.member_decorate(
            pc_struct,
            0,
            spirv::Decoration::Offset,
            vec![Operand::LiteralBit32(0)],
        );
        b.member_decorate(
            pc_struct,
            1,
            spirv::Decoration::Offset,
            vec![Operand::LiteralBit32(16)],
        );
        b.member_decorate(
            pc_struct,
            2,
            spirv::Decoration::Offset,
            vec![Operand::LiteralBit32(32)],
        );
        let pc_ptr = b.type_pointer(None, spirv::StorageClass::PushConstant, pc_struct);
        let ptr_input_vec2 = b.type_pointer(None, spirv::StorageClass::Input, vec2);
        let ptr_input_vec3 = b.type_pointer(None, spirv::StorageClass::Input, vec3);
        let ptr_input_vec4 = b.type_pointer(None, spirv::StorageClass::Input, vec4);
        let ptr_output_vec4 = b.type_pointer(None, spirv::StorageClass::Output, vec4);
        let ptr_pc_vec4 = b.type_pointer(None, spirv::StorageClass::PushConstant, vec4);
        // Combined image sampler for fragment texture sampling:
        // a 2D sampled image of float texels.
        let image_ty = b.type_image(
            float,
            spirv::Dim::Dim2D,
            0,
            0,
            0,
            1,
            spirv::ImageFormat::Unknown,
            None,
        );
        let sampled_image_ty = b.type_sampled_image(image_ty);
        let ptr_sampled_image = b.type_pointer(
            None,
            spirv::StorageClass::UniformConstant,
            sampled_image_ty,
        );
        let ptr_image = b.type_pointer(None, spirv::StorageClass::UniformConstant, image_ty);
        let (tile_image_ty, ptr_tile_image) = if tile_fetch {
            let tile_image_ty = b.type_image(
                float,
                spirv::Dim::DimTileImageDataEXT,
                0,
                0,
                0,
                2,
                spirv::ImageFormat::Unknown,
                None,
            );
            let ptr_tile_image =
                b.type_pointer(None, spirv::StorageClass::TileImageEXT, tile_image_ty);
            (Some(tile_image_ty), Some(ptr_tile_image))
        } else {
            (None, None)
        };
        let int = b.type_int(32, 1);
        let ivec2 = b.type_vector(int, 2);
        let fn_ty = b.type_function(void, vec![]);
        let pc = b.variable(pc_ptr, None, spirv::StorageClass::PushConstant, None);
        Self {
            b,
            void,
            float,
            vec2,
            vec3,
            vec4,
            uint,
            ptr_input_vec2,
            ptr_input_vec3,
            ptr_input_vec4,
            ptr_output_vec4,
            ptr_pc_vec4,
            sampled_image_ty,
            ptr_sampled_image,
            image_ty,
            ptr_image,
            int,
            ivec2,
            fn_ty,
            pc,
            tex_var: None,
            tex_name: None,
            fetch_var: None,
            fetch_name: None,
            tile_image_ty,
            ptr_tile_image,
        }
    }

    fn fconst(&mut self, value: f32) -> spirv::Word {
        self.b.constant_bit32(self.float, value.to_bits())
    }

    fn uconst(&mut self, value: u32) -> spirv::Word {
        self.b.constant_bit32(self.uint, value)
    }

    /// Load push-constant member `index` as a vec4.
    fn uniform_vec4(&mut self, index: u32) -> SpirvResult<spirv::Word> {
        let ptr_ty = self.ptr_pc_vec4;
        let idx = self.uconst(index);
        let ptr = build_err(self.b.access_chain(ptr_ty, None, self.pc, vec![idx]))?;
        build_err(self.b.load(self.vec4, None, ptr, None, vec![]))
    }

    /// Load the `scale` uniform (member 0, `.xy`) as a vec2.
    fn uniform_scale(&mut self) -> SpirvResult<spirv::Word> {
        let scale4 = self.uniform_vec4(0)?;
        let x = build_err(self.b.composite_extract(self.float, None, scale4, vec![0]))?;
        let y = build_err(self.b.composite_extract(self.float, None, scale4, vec![1]))?;
        build_err(self.b.composite_construct(self.vec2, None, vec![x, y]))
    }

    /// Compile one expression to a value id and its type.
    fn expr(
        &mut self,
        expr: &Expr,
        env: &HashMap<String, (spirv::Word, MslType)>,
    ) -> SpirvResult<(spirv::Word, MslType)> {
        match expr {
            Expr::Number(value) => Ok((self.fconst(*value), MslType::Float)),
            Expr::Ident(name) => env.get(name).copied().ok_or_else(|| {
                SpirvError::UnknownName(name.clone())
            }),
            Expr::Member(inner, indices) => {
                let (id, ty) = self.expr(inner, env)?;
                for &index in indices {
                    if index >= components(ty) {
                        return Err(SpirvError::Type(format!(
                            "component {index} does not exist on a {}-vector",
                            components(ty)
                        )));
                    }
                }
                if indices.len() == 1 {
                    let out = build_err(self.b.composite_extract(
                        self.float,
                        None,
                        id,
                        vec![indices[0] as u32],
                    ))?;
                    return Ok((out, MslType::Float));
                }
                let out_ty = match indices.len() {
                    2 => MslType::Float2,
                    3 => MslType::Float3,
                    _ => MslType::Float4,
                };
                let ty_id = match out_ty {
                    MslType::Float2 => self.vec2,
                    MslType::Float3 => self.vec3,
                    _ => self.vec4,
                };
                let mut parts = Vec::new();
                for &index in indices {
                    parts.push(build_err(self.b.composite_extract(
                        self.float,
                        None,
                        id,
                        vec![index as u32],
                    ))?);
                }
                let out = build_err(self.b.composite_construct(ty_id, None, parts))?;
                Ok((out, out_ty))
            }
            Expr::Sample(base, uv) => {
                // `tex.sample(sampler, uv)`: the base names the
                // texture parameter, bound as the combined
                // image sampler at set 0, binding 0.
                let name = match &**base {
                    Expr::Ident(name) => name.clone(),
                    _ => {
                        return Err(SpirvError::Type(
                            "texture sample base must name the texture parameter"
                                .to_string(),
                        ))
                    }
                };
                if self.tex_name.as_deref() != Some(name.as_str()) {
                    return Err(SpirvError::UnknownName(name));
                }
                let tex_var = self.tex_var.ok_or_else(|| {
                    SpirvError::Type("texture sample with no texture variable".to_string())
                })?;
                let (uv_id, uv_ty) = self.expr(uv, env)?;
                let uv2 = match components(uv_ty) {
                    2 => uv_id,
                    3 | 4 => {
                        let x = build_err(
                            self.b.composite_extract(self.float, None, uv_id, vec![0]),
                        )?;
                        let y = build_err(
                            self.b.composite_extract(self.float, None, uv_id, vec![1]),
                        )?;
                        build_err(self.b.composite_construct(self.vec2, None, vec![x, y]))?
                    }
                    _ => {
                        return Err(SpirvError::Type(
                            "texture sample uv must be a vector".to_string(),
                        ))
                    }
                };
                let sampled = build_err(self.b.load(
                    self.sampled_image_ty,
                    None,
                    tex_var,
                    None,
                    vec![],
                ))?;
                let out = build_err(self.b.image_sample_implicit_lod(
                    self.vec4,
                    None,
                    sampled,
                    uv2,
                    None,
                    std::iter::empty(),
                ))?;
                Ok((out, MslType::Float4))
            }
            Expr::Constructor(ty, args) => {
                let want = components(*ty);
                let mut flat: Vec<spirv::Word> = Vec::new();
                for arg in args {
                    let (id, arg_ty) = self.expr(arg, env)?;
                    let count = components(arg_ty);
                    if count == 1 {
                        flat.push(id);
                    } else {
                        for i in 0..count {
                            flat.push(build_err(self.b.composite_extract(
                                self.float,
                                None,
                                id,
                                vec![i as u32],
                            ))?);
                        }
                    }
                }
                if args.len() == 1 && flat.len() == 1 && want > 1 {
                    let ty_id = match ty {
                        MslType::Float2 => self.vec2,
                        MslType::Float3 => self.vec3,
                        MslType::Float4 => self.vec4,
                        _ => self.float,
                    };
                    let replicated = vec![flat[0]; want];
                    let out = build_err(
                        self.b
                            .composite_construct(ty_id, None, replicated),
                    )?;
                    return Ok((out, *ty));
                }
                if flat.len() != want {
                    return Err(SpirvError::Type(format!(
                        "constructor takes {want} components, got {}",
                        flat.len()
                    )));
                }
                let ty_id = match ty {
                    MslType::Float => self.float,
                    MslType::Float2 => self.vec2,
                    MslType::Float3 => self.vec3,
                    MslType::Float4 => self.vec4,
                    _ => self.float,
                };
                let out = build_err(self.b.composite_construct(ty_id, None, flat))?;
                Ok((out, *ty))
            }
            Expr::Index(_, _) => Err(SpirvError::Type(
                "graphics shaders do not index buffers".to_string(),
            )),
            Expr::Binary(op, left, right) => {
                let (l_id, l_ty) = self.expr(left, env)?;
                let (r_id, r_ty) = self.expr(right, env)?;
                let (l_id, r_id, ty) = self.broadcast(l_id, l_ty, r_id, r_ty)?;
                let ty_id = match ty {
                    MslType::Float => self.float,
                    MslType::Float2 => self.vec2,
                    MslType::Float3 => self.vec3,
                    MslType::Float4 => self.vec4,
                    _ => self.float,
                };
                let out = match op {
                    '+' => build_err(self.b.f_add(ty_id, None, l_id, r_id))?,
                    '-' => build_err(self.b.f_sub(ty_id, None, l_id, r_id))?,
                    '*' => build_err(self.b.f_mul(ty_id, None, l_id, r_id))?,
                    '/' => build_err(self.b.f_div(ty_id, None, l_id, r_id))?,
                    _ => {
                        return Err(SpirvError::Type(format!(
                            "unsupported operator {op}"
                        )))
                    }
                };
                Ok((out, ty))
            }
        }
    }

    /// Broadcast a scalar operand to a vector operand's length.
    /// Returns the two ids and the result type.
    fn broadcast(
        &mut self,
        l_id: spirv::Word,
        l_ty: MslType,
        r_id: spirv::Word,
        r_ty: MslType,
    ) -> SpirvResult<(spirv::Word, spirv::Word, MslType)> {
        let (l_len, r_len) = (components(l_ty), components(r_ty));
        if l_len == r_len {
            return Ok((l_id, r_id, l_ty));
        }
        if l_len == 1 {
            let ty_id = match r_ty {
                MslType::Float2 => self.vec2,
                MslType::Float3 => self.vec3,
                MslType::Float4 => self.vec4,
                _ => self.float,
            };
            let replicated = vec![l_id; r_len];
            let out = build_err(self.b.composite_construct(ty_id, None, replicated))?;
            return Ok((out, r_id, r_ty));
        }
        if r_len == 1 {
            let ty_id = match l_ty {
                MslType::Float2 => self.vec2,
                MslType::Float3 => self.vec3,
                MslType::Float4 => self.vec4,
                _ => self.float,
            };
            let replicated = vec![r_id; l_len];
            let out = build_err(self.b.composite_construct(ty_id, None, replicated))?;
            return Ok((l_id, out, l_ty));
        }
        Err(SpirvError::Type(format!(
            "cannot combine a {l_len}-vector with a {r_len}-vector"
        )))
    }
}

/// Truncate a vec4 value to `n` components as the matching
/// MSL type (n in 2..=4).
fn truncate_vec4(m: &mut ModuleBuilder, id: spirv::Word, n: usize) -> SpirvResult<(spirv::Word, MslType)> {
    match n {
        4 => Ok((id, MslType::Float4)),
        2 | 3 => {
            let mut parts = Vec::new();
            for i in 0..n {
                parts.push(build_err(
                    m.b.composite_extract(m.float, None, id, vec![i as u32]),
                )?);
            }
            let ty_id = if n == 2 { m.vec2 } else { m.vec3 };
            let out = build_err(m.b.composite_construct(ty_id, None, parts))?;
            Ok((out, if n == 2 { MslType::Float2 } else { MslType::Float3 }))
        }
        _ => Err(SpirvError::Type(format!("unsupported component count {n}"))),
    }
}

fn compile_vertex(program: &MslProgram) -> SpirvResult<Vec<u32>> {
    let mut m = ModuleBuilder::new(false);
    let (pos_comp, has_attr) = program.vertex_layout();
    let in_ptr = match pos_comp {
        2 => m.ptr_input_vec2,
        3 => m.ptr_input_vec3,
        _ => m.ptr_input_vec4,
    };
    let in_pos = m
        .b
        .variable(in_ptr, None, spirv::StorageClass::Input, None);
    m.b.decorate(
        in_pos,
        spirv::Decoration::Location,
        vec![Operand::LiteralBit32(0)],
    );
    let in_attr = if has_attr {
        let v = m.b.variable(
            m.ptr_input_vec4,
            None,
            spirv::StorageClass::Input,
            None,
        );
        m.b.decorate(
            v,
            spirv::Decoration::Location,
            vec![Operand::LiteralBit32(1)],
        );
        Some(v)
    } else {
        None
    };
    let out_ptr = m.ptr_output_vec4;
    let gl_pos = m
        .b
        .variable(out_ptr, None, spirv::StorageClass::Output, None);
    m.b.decorate(
        gl_pos,
        spirv::Decoration::BuiltIn,
        vec![Operand::BuiltIn(spirv::BuiltIn::Position)],
    );
    let varying = m
        .b
        .variable(out_ptr, None, spirv::StorageClass::Output, None);
    m.b.decorate(
        varying,
        spirv::Decoration::Location,
        vec![Operand::LiteralBit32(0)],
    );
    let fn_ty = m.fn_ty;
    let main = build_err(m.b.begin_function(
        m.void,
        None,
        spirv::FunctionControl::empty(),
        fn_ty,
    ))?;
    // The push-constant variable is used by the entry point, so
    // the validator requires it in the interface list.
    let mut interface = vec![in_pos, gl_pos, varying, m.pc];
    if let Some(v) = in_attr {
        interface.push(v);
    }
    m.b.entry_point(
        spirv::ExecutionModel::Vertex,
        main,
        "main",
        &interface,
    );
    build_err(m.b.begin_block(None))?;
    let pos_ty = match pos_comp {
        2 => m.vec2,
        3 => m.vec3,
        _ => m.vec4,
    };
    let pos = build_err(m.b.load(pos_ty, None, in_pos, None, vec![]))?;
    let pos_msl_ty = match pos_comp {
        2 => MslType::Float2,
        3 => MslType::Float3,
        _ => MslType::Float4,
    };
    let attr = match in_attr {
        Some(v) => Some(build_err(m.b.load(m.vec4, None, v, None, vec![]))?),
        None => None,
    };
    let scale = m.uniform_scale()?;
    let color = m.uniform_vec4(1)?;
    let color2 = m.uniform_vec4(2)?;
    // Bind parameters the way the interpreter does: the first
    // non-constant parameter receives the position, the second
    // the attribute; `position` stays bound as a legacy alias.
    let mut env = HashMap::new();
    let mut attrs = program
        .vertex
        .params
        .iter()
        .filter(|p| !p.constant && components(p.ty) > 0);
    if let Some(first) = attrs.next() {
        env.insert(first.name.clone(), (pos, pos_msl_ty));
    }
    if !env.contains_key("position") {
        let xy = if pos_comp == 2 {
            (pos, MslType::Float2)
        } else {
            let pos4 = match pos_comp {
                3 => {
                    let x = build_err(m.b.composite_extract(m.float, None, pos, vec![0]))?;
                    let y = build_err(m.b.composite_extract(m.float, None, pos, vec![1]))?;
                    let z = build_err(m.b.composite_extract(m.float, None, pos, vec![2]))?;
                    let one = m.fconst(1.0);
                    build_err(m.b.composite_construct(m.vec4, None, vec![x, y, z, one]))?
                }
                _ => pos,
            };
            truncate_vec4(&mut m, pos4, 2)?
        };
        env.insert("position".to_string(), xy);
    }
    if let (Some(second), Some(attr_id)) = (attrs.next(), attr) {
        let bound = truncate_vec4(&mut m, attr_id, components(second.ty))?;
        env.insert(second.name.clone(), bound);
    }
    env.insert("scale".to_string(), (scale, MslType::Float2));
    env.insert("color".to_string(), (color, MslType::Float4));
    env.insert("color2".to_string(), (color2, MslType::Float4));
    let (out, ty) = m.expr(&program.vertex.body, &env)?;
    if ty != MslType::Float4 {
        return Err(SpirvError::Type(format!(
            "vertex shader must return float4, got {ty:?}"
        )));
    }
    build_err(m.b.store(gl_pos, out, None, vec![]))?;
    // The varying is the attribute passed through, matching the
    // interpreter; without an attribute it is white.
    let varying_value = match attr {
        Some(id) => id,
        None => {
            let one = m.fconst(1.0);
            build_err(
                m.b
                    .composite_construct(m.vec4, None, vec![one, one, one, one]),
            )?
        }
    };
    build_err(m.b.store(varying, varying_value, None, vec![]))?;
    build_err(m.b.ret())?;
    build_err(m.b.end_function())?;
    Ok(m.b.module().assemble())
}

fn compile_fragment(program: &MslProgram, lowering: FetchLowering) -> SpirvResult<Vec<u32>> {
    let tile_fetch = lowering == FetchLowering::TileImage
        && program.fragment_fetch_attachment().is_some();
    let mut m = ModuleBuilder::new(tile_fetch);
    let in_ptr = m.ptr_input_vec4;
    let in_color = m
        .b
        .variable(in_ptr, None, spirv::StorageClass::Input, None);
    m.b.decorate(
        in_color,
        spirv::Decoration::Location,
        vec![Operand::LiteralBit32(0)],
    );
    let out_ptr = m.ptr_output_vec4;
    let out_color = m
        .b
        .variable(out_ptr, None, spirv::StorageClass::Output, None);
    m.b.decorate(
        out_color,
        spirv::Decoration::Location,
        vec![Operand::LiteralBit32(0)],
    );
    // Texture parameter, when present: one combined image
    // sampler at descriptor set 0, binding 0.
    if let Some(tex_param) = program
        .fragment
        .params
        .iter()
        .find(|p| p.ty == MslType::Texture)
    {
        let tex_var = m.b.variable(
            m.ptr_sampled_image,
            None,
            spirv::StorageClass::UniformConstant,
            None,
        );
        m.b.decorate(
            tex_var,
            spirv::Decoration::DescriptorSet,
            vec![Operand::LiteralBit32(0)],
        );
        m.b.decorate(
            tex_var,
            spirv::Decoration::Binding,
            vec![Operand::LiteralBit32(0)],
        );
        m.tex_var = Some(tex_var);
        m.tex_name = Some(tex_param.name.clone());
    }
    // Framebuffer-fetch parameter (`[[color(0)]]`), when
    // present. Shadow lowering: the shadow image at
    // set 0, binding FETCH_BINDING, plus a gl_FragCoord
    // input to address the fragment's own texel. Tile
    // lowering: a TileImageEXT variable decorated with
    // Location 0 (the attachment it aliases), read in
    // place with OpColorAttachmentReadEXT; no
    // descriptor and no fetch coordinate. Ordinary
    // texture parameters above are untouched by the
    // lowering either way.
    let mut frag_coord_var = None;
    if let Some(fetch_param) = program
        .fragment
        .params
        .iter()
        .find(|p| p.color_attachment.is_some())
    {
        if tile_fetch {
            let ptr = m.ptr_tile_image.expect("tile types built for tile fetch");
            let fetch_var = m.b.variable(ptr, None, spirv::StorageClass::TileImageEXT, None);
            m.b.decorate(
                fetch_var,
                spirv::Decoration::Location,
                vec![Operand::LiteralBit32(0)],
            );
            m.fetch_var = Some(fetch_var);
        } else {
            let fetch_var = m.b.variable(
                m.ptr_image,
                None,
                spirv::StorageClass::UniformConstant,
                None,
            );
            m.b.decorate(
                fetch_var,
                spirv::Decoration::DescriptorSet,
                vec![Operand::LiteralBit32(0)],
            );
            m.b.decorate(
                fetch_var,
                spirv::Decoration::Binding,
                vec![Operand::LiteralBit32(crate::framebuffer_fetch::FETCH_BINDING)],
            );
            m.fetch_var = Some(fetch_var);
            let fc = m.b.variable(
                m.ptr_input_vec4,
                None,
                spirv::StorageClass::Input,
                None,
            );
            m.b.decorate(
                fc,
                spirv::Decoration::BuiltIn,
                vec![Operand::BuiltIn(spirv::BuiltIn::FragCoord)],
            );
            frag_coord_var = Some(fc);
        }
        m.fetch_name = Some(fetch_param.name.clone());
    }
    let fn_ty = m.fn_ty;
    let main = build_err(m.b.begin_function(
        m.void,
        None,
        spirv::FunctionControl::empty(),
        fn_ty,
    ))?;
    // The push-constant variable is used by the entry point, so
    // the validator requires it in the interface list.
    let mut interface = vec![in_color, out_color, m.pc];
    if let Some(v) = m.tex_var {
        interface.push(v);
    }
    if let Some(v) = m.fetch_var {
        interface.push(v);
    }
    if let Some(v) = frag_coord_var {
        interface.push(v);
    }
    m.b.entry_point(
        spirv::ExecutionModel::Fragment,
        main,
        "main",
        &interface,
    );
    m.b.execution_mode(
        main,
        spirv::ExecutionMode::OriginUpperLeft,
        &[],
    );
    build_err(m.b.begin_block(None))?;
    let varying = build_err(m.b.load(m.vec4, None, in_color, None, vec![]))?;
    let scale = m.uniform_scale()?;
    let color = m.uniform_vec4(1)?;
    let color2 = m.uniform_vec4(2)?;
    let mut env = HashMap::new();
    // Framebuffer fetch: read this fragment's own
    // attachment value and bind it to the
    // `[[color(0)]]` parameter. Shadow: OpImageFetch
    // of the shadow at gl_FragCoord. Tile:
    // OpColorAttachmentReadEXT on the tile image,
    // coherent in rasterization order (the module
    // declares no NonCoherentColorAttachmentReadEXT
    // execution mode).
    if let (Some(fetch_var), Some(fetch_name)) = (m.fetch_var, m.fetch_name.clone()) {
        let fetched = if tile_fetch {
            let tile_ty = m.tile_image_ty.expect("tile types built for tile fetch");
            let img = build_err(m.b.load(tile_ty, None, fetch_var, None, vec![]))?;
            build_err(m.b.color_attachment_read_ext(m.vec4, None, img, None))?
        } else {
            let fc_var = frag_coord_var.expect("shadow fetch declares FragCoord");
            let fc = build_err(m.b.load(m.vec4, None, fc_var, None, vec![]))?;
            let fx = build_err(m.b.composite_extract(m.float, None, fc, vec![0]))?;
            let fy = build_err(m.b.composite_extract(m.float, None, fc, vec![1]))?;
            let ix = build_err(m.b.convert_f_to_s(m.int, None, fx))?;
            let iy = build_err(m.b.convert_f_to_s(m.int, None, fy))?;
            let coord = build_err(m.b.composite_construct(m.ivec2, None, vec![ix, iy]))?;
            let img = build_err(m.b.load(m.image_ty, None, fetch_var, None, vec![]))?;
            build_err(m.b.image_fetch(
                m.vec4,
                None,
                img,
                coord,
                None,
                std::iter::empty(),
            ))?
        };
        env.insert(fetch_name, (fetched, MslType::Float4));
    }
    // Bind the varying to the first non-constant, non-texture,
    // non-fetch parameter (any name), and to the legacy
    // name `in`.
    if let Some(first) = program.fragment.params.iter().find(|p| {
        !p.constant && components(p.ty) > 0 && p.color_attachment.is_none()
    }) {
        env.insert(first.name.clone(), (varying, MslType::Float4));
    }
    env.entry("in".to_string())
        .or_insert((varying, MslType::Float4));
    env.insert("scale".to_string(), (scale, MslType::Float2));
    env.insert("color".to_string(), (color, MslType::Float4));
    env.insert("color2".to_string(), (color2, MslType::Float4));
    let (out, ty) = m.expr(&program.fragment.body, &env)?;
    if ty != MslType::Float4 {
        return Err(SpirvError::Type(format!(
            "fragment shader must return float4, got {ty:?}"
        )));
    }
    build_err(m.b.store(out_color, out, None, vec![]))?;
    build_err(m.b.ret())?;
    build_err(m.b.end_function())?;
    Ok(m.b.module().assemble())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rspirv::binary::Disassemble;

    const PROGRAM: &str = r#"
        vertex float4 vmain(float2 position [[position]], constant float2 *scale [[buffer(0)]]) {
            return float4(position.x * scale.x, position.y * scale.y, 0.0, 1.0);
        }
        fragment float4 fmain(float4 in [[stage_in]], constant float4 *color [[buffer(0)]], constant float4 *color2 [[buffer(1)]]) {
            return color;
        }
    "#;

    #[test]
    fn compiles_to_valid_spirv_modules() {
        let program = MslProgram::parse(PROGRAM).unwrap();
        let compiled = compile_msl_to_spirv(&program).unwrap();
        validate_spirv(&compiled.vertex).unwrap();
        validate_spirv(&compiled.fragment).unwrap();
        let vert = rspirv::dr::load_words(&compiled.vertex).unwrap();
        let text = vert.disassemble();
        assert!(text.contains("OpEntryPoint Vertex"), "{text}");
        assert!(text.contains("Position"), "{text}");
        let frag = rspirv::dr::load_words(&compiled.fragment).unwrap();
        let text = frag.disassemble();
        assert!(text.contains("OpEntryPoint Fragment"), "{text}");
        assert!(text.contains("OriginUpperLeft"), "{text}");
    }

    #[test]
    fn psb_probe_emits_convert_u_to_ptr_load() {
        let words = compile_psb_probe().unwrap();
        validate_spirv(&words).unwrap();
        assert!(psb_emission_supported());
        let module = rspirv::dr::load_words(&words).unwrap();
        // Addressing model is PhysicalStorageBuffer64.
        let memory_model = module.memory_model.as_ref().unwrap();
        assert_eq!(
            memory_model.operands[0],
            Operand::AddressingModel(spirv::AddressingModel::PhysicalStorageBuffer64)
        );
        let text = module.disassemble();
        assert!(
            text.contains("OpCapability PhysicalStorageBufferAddresses"),
            "{text}"
        );
        assert!(text.contains("OpConvertUToPtr"), "{text}");
        assert!(text.contains("PhysicalStorageBuffer"), "{text}");
        assert!(text.contains("OpEntryPoint GLCompute"), "{text}");
    }

    #[test]
    fn push_constants_lay_out_at_0_16_32() {
        let uniforms = Uniforms {
            scale: [2.0, 3.0],
            color: [1.0, 0.0, 0.0, 1.0],
            color2: [0.0, 0.0, 1.0, 1.0],
        };
        let bytes = push_constant_bytes(&uniforms);
        assert_eq!(bytes.len(), PUSH_CONSTANT_SIZE);
        let floats: Vec<f32> = bytes
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        assert_eq!(floats[0], 2.0);
        assert_eq!(floats[1], 3.0);
        assert_eq!(floats[4..8], [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(floats[8..12], [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn fragment_building_a_color_from_two_uniforms_compiles() {
        let source = "vertex float4 vmain(float2 position [[position]]) { \
            return float4(position.x, position.y, 0.0, 1.0); } \
            fragment float4 fmain(float4 in [[stage_in]], constant float4 *color [[buffer(0)]], constant float4 *color2 [[buffer(1)]]) { \
            return float4(color.x, color2.y, color.z, 1.0); }";
        let program = MslProgram::parse(source).unwrap();
        let compiled = compile_msl_to_spirv(&program).unwrap();
        validate_spirv(&compiled.vertex).unwrap();
        validate_spirv(&compiled.fragment).unwrap();
    }

    #[test]
    fn unknown_uniform_is_an_error() {
        let source = "vertex float4 vmain(float2 position [[position]]) { \
            return float4(position.x * missing.x, position.y, 0.0, 1.0); } \
            fragment float4 fmain(float4 in [[stage_in]]) { return in; }";
        let program = MslProgram::parse(source).unwrap();
        assert!(matches!(
            compile_msl_to_spirv(&program),
            Err(SpirvError::UnknownName(_))
        ));
    }

    #[test]
    fn attribute_and_float3_position_compile() {
        let source = "vertex float4 vmain(float3 position [[position]], float4 tint [[attribute(0)]]) { \
            return float4(position.x, position.y, position.z, 1.0); } \
            fragment float4 fmain(float4 in [[stage_in]]) { return in; }";
        let program = MslProgram::parse(source).unwrap();
        assert_eq!(program.vertex_layout(), (3, true));
        let compiled = compile_msl_to_spirv(&program).unwrap();
        validate_spirv(&compiled.vertex).unwrap();
        validate_spirv(&compiled.fragment).unwrap();
        let text = rspirv::dr::load_words(&compiled.vertex)
            .unwrap()
            .disassemble();
        assert!(text.contains("Location 1"), "{text}");
    }

    #[test]
    fn texture_sampling_compiles_with_binding() {
        let source = "vertex float4 vmain(float2 position [[position]], float4 uv [[attribute(0)]]) { \
            return float4(position.x, position.y, 0.0, 1.0); } \
            fragment float4 fmain(float4 in [[stage_in]], texture2d<float> tex [[texture(0)]], sampler s [[sampler(0)]]) { \
            return tex.sample(s, in.xy); }";
        let program = MslProgram::parse(source).unwrap();
        assert!(program.fragment_samples_texture());
        let compiled = compile_msl_to_spirv(&program).unwrap();
        validate_spirv(&compiled.vertex).unwrap();
        validate_spirv(&compiled.fragment).unwrap();
        let text = rspirv::dr::load_words(&compiled.fragment)
            .unwrap()
            .disassemble();
        assert!(text.contains("OpImageSampleImplicitLod"), "{text}");
        assert!(text.contains("DescriptorSet 0"), "{text}");
        assert!(text.contains("Binding 0"), "{text}");
    }

    const FETCH_PROGRAM: &str = r#"
        vertex float4 vmain(float2 position [[position]]) {
            return float4(position.x, position.y, 0.0, 1.0);
        }
        fragment float4 fmain(float4 in [[stage_in]], float4 bg [[color(0)]], constant float4 *color [[buffer(0)]]) {
            return bg * 0.5 + color * 0.5;
        }
    "#;

    #[test]
    fn tile_lowering_selects_color_attachment_read() {
        let program = MslProgram::parse(FETCH_PROGRAM).unwrap();
        let tile = compile_msl_to_spirv_with_lowering(&program, FetchLowering::TileImage).unwrap();
        assert_eq!(tile.fetch_attachment, Some(0));
        assert_eq!(tile.fetch_lowering, FetchLowering::TileImage);
        validate_spirv(&tile.fragment).unwrap();
        let summary = summarize_spirv(&tile.fragment);
        assert!(summary.has_opcode(OP_COLOR_ATTACHMENT_READ_EXT), "{summary:?}");
        assert!(!summary.has_opcode(OP_IMAGE_FETCH), "{summary:?}");
        assert!(summary.capabilities.contains(&CAP_TILE_IMAGE_COLOR_READ_ACCESS_EXT));
        assert!(summary.variable_storage_classes.contains(&STORAGE_CLASS_TILE_IMAGE_EXT));
        assert!(summary.image_dims.contains(&DIM_TILE_IMAGE_DATA_EXT));
        // Coherent: no NonCoherent execution mode.
        assert!(!summary.execution_modes.contains(&EXEC_MODE_NON_COHERENT_COLOR_ATTACHMENT_READ_EXT));
        let text = rspirv::dr::load_words(&tile.fragment).unwrap().disassemble();
        assert!(text.contains("OpColorAttachmentReadEXT"), "{text}");
        assert!(text.contains("TileImageEXT"), "{text}");
        assert!(!text.contains("OpImageFetch"), "{text}");
        assert!(!text.contains("FragCoord"), "{text}");

        let shadow = compile_msl_to_spirv(&program).unwrap();
        assert_eq!(shadow.fetch_lowering, FetchLowering::Shadow);
        let summary = summarize_spirv(&shadow.fragment);
        assert!(summary.has_opcode(OP_IMAGE_FETCH));
        assert!(!summary.has_opcode(OP_COLOR_ATTACHMENT_READ_EXT));
        assert!(!summary.capabilities.contains(&CAP_TILE_IMAGE_COLOR_READ_ACCESS_EXT));
        assert!(!summary.variable_storage_classes.contains(&STORAGE_CLASS_TILE_IMAGE_EXT));
    }

    #[test]
    fn ordinary_texture_read_stays_off_tile_path() {
        let source = "vertex float4 vmain(float2 position [[position]], float4 uv [[attribute(0)]]) { \
            return float4(position.x, position.y, 0.0, 1.0); } \
            fragment float4 fmain(float4 in [[stage_in]], texture2d<float> tex [[texture(0)]], sampler s [[sampler(0)]]) { \
            return tex.sample(s, in.xy); }";
        let program = MslProgram::parse(source).unwrap();
        // Even compiled under the tile lowering, a
        // program with no [[color(n)]] parameter emits
        // no tile-image instruction: its own-pixel
        // texture read stays a sampled read.
        let compiled =
            compile_msl_to_spirv_with_lowering(&program, FetchLowering::TileImage).unwrap();
        assert_eq!(compiled.fetch_attachment, None);
        assert_eq!(compiled.fetch_lowering, FetchLowering::Shadow);
        let summary = summarize_spirv(&compiled.fragment);
        assert!(!summary.has_opcode(OP_COLOR_ATTACHMENT_READ_EXT));
        assert!(!summary.capabilities.contains(&CAP_TILE_IMAGE_COLOR_READ_ACCESS_EXT));
        let text = rspirv::dr::load_words(&compiled.fragment)
            .unwrap()
            .disassemble();
        assert!(text.contains("OpImageSampleImplicitLod"), "{text}");
    }

    #[test]
    fn bad_magic_is_rejected() {
        assert!(validate_spirv(&[0x1234_5678, 0, 0, 0]).is_err());
        assert!(validate_spirv(&[]).is_err());
    }

    #[test]
    fn deep_hand_built_program_refuses_before_emission() {
        // Emission recurses over the tree, so a program past
        // the expression bounds refuses typed at the gate
        // instead of overflowing the emitter. A parsed
        // program cannot be this deep; build one by hand.
        let mut program = MslProgram::parse(PROGRAM).unwrap();
        let mut deep = Expr::Number(1.0);
        for _ in 0..300 {
            deep = Expr::Binary('+', Box::new(deep), Box::new(Expr::Number(1.0)));
        }
        program.fragment.body = deep;
        match compile_msl_to_spirv(&program) {
            Err(SpirvError::BoundExceeded {
                bound,
                structure,
                limit,
                observed,
            }) => {
                assert_eq!(bound, "expression tree depth");
                assert_eq!(structure, "binary expression");
                assert!(observed > limit);
            }
            other => panic!("expected BoundExceeded, got {other:?}"),
        }
    }
}

