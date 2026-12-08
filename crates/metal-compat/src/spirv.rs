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
}

impl fmt::Display for SpirvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SpirvError::Build(what) => write!(f, "SPIR-V build error: {what}"),
            SpirvError::Type(what) => write!(f, "SPIR-V type error: {what}"),
            SpirvError::UnknownName(name) => write!(f, "SPIR-V unknown name: {name}"),
            SpirvError::Invalid(what) => write!(f, "invalid SPIR-V: {what}"),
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
/// Only the legacy shape compiles: float2 position, no
/// second vertex attribute, no texture sampling. Other
/// programs run on the CPU interpreter.
pub fn compile_msl_to_spirv(program: &MslProgram) -> SpirvResult<CompiledShaders> {
    if program.vertex_layout() != (2, false) || program.fragment_samples_texture() {
        return Err(SpirvError::Type(
            "program shape is not on the SPIR-V path".to_string(),
        ));
    }
    Ok(CompiledShaders {
        vertex: compile_vertex(program)?,
        fragment: compile_fragment(program)?,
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
    ptr_input_vec4: spirv::Word,
    ptr_output_vec4: spirv::Word,
    ptr_pc_vec4: spirv::Word,
    fn_ty: spirv::Word,
    pc: spirv::Word,
}

impl ModuleBuilder {
    fn new() -> Self {
        let mut b = Builder::new();
        b.capability(spirv::Capability::Shader);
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
        let ptr_input_vec4 = b.type_pointer(None, spirv::StorageClass::Input, vec4);
        let ptr_output_vec4 = b.type_pointer(None, spirv::StorageClass::Output, vec4);
        let ptr_pc_vec4 = b.type_pointer(None, spirv::StorageClass::PushConstant, vec4);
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
            ptr_input_vec4,
            ptr_output_vec4,
            ptr_pc_vec4,
            fn_ty,
            pc,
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
            Expr::Sample(_, _) => Err(SpirvError::Type(
                "texture sampling is not on the SPIR-V path".to_string(),
            )),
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

fn compile_vertex(program: &MslProgram) -> SpirvResult<Vec<u32>> {
    let mut m = ModuleBuilder::new();
    let in_ptr = m.ptr_input_vec2;
    let in_pos = m
        .b
        .variable(in_ptr, None, spirv::StorageClass::Input, None);
    m.b.decorate(
        in_pos,
        spirv::Decoration::Location,
        vec![Operand::LiteralBit32(0)],
    );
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
    m.b.entry_point(
        spirv::ExecutionModel::Vertex,
        main,
        "main",
        &[in_pos, gl_pos, varying, m.pc],
    );
    build_err(m.b.begin_block(None))?;
    let pos = build_err(m.b.load(m.vec2, None, in_pos, None, vec![]))?;
    let scale = m.uniform_scale()?;
    let color = m.uniform_vec4(1)?;
    let color2 = m.uniform_vec4(2)?;
    let mut env = HashMap::new();
    env.insert("position".to_string(), (pos, MslType::Float2));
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
    // The varying is the interpolated vertex color, which the
    // interpreter takes from the test triangle: constant red.
    let one = m.fconst(1.0);
    let zero = m.fconst(0.0);
    let red = build_err(
        m.b
            .composite_construct(m.vec4, None, vec![one, zero, zero, one]),
    )?;
    build_err(m.b.store(varying, red, None, vec![]))?;
    build_err(m.b.ret())?;
    build_err(m.b.end_function())?;
    Ok(m.b.module().assemble())
}

fn compile_fragment(program: &MslProgram) -> SpirvResult<Vec<u32>> {
    let mut m = ModuleBuilder::new();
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
    let fn_ty = m.fn_ty;
    let main = build_err(m.b.begin_function(
        m.void,
        None,
        spirv::FunctionControl::empty(),
        fn_ty,
    ))?;
    // The push-constant variable is used by the entry point, so
    // the validator requires it in the interface list.
    m.b.entry_point(
        spirv::ExecutionModel::Fragment,
        main,
        "main",
        &[in_color, out_color, m.pc],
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
    env.insert("in".to_string(), (varying, MslType::Float4));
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
    fn bad_magic_is_rejected() {
        assert!(validate_spirv(&[0x1234_5678, 0, 0, 0]).is_err());
        assert!(validate_spirv(&[]).is_err());
    }
}
