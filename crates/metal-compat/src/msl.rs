//! Metal Shading Language subset interpreter on the CPU rasterizer.
//!
//! Milestone 23. This parses a small MSL subset and evaluates it:
//! one `vertex` function and one `fragment` function, each a
//! single `return` of an expression built from `float`/`float2`/
//! `float3`/`float4` constructors, identifiers, `.x`/`.y`/`.z`/`.w`
//! member access, and `+`, `-`, `*`, `/`. The vertex shader runs
//! once per triangle vertex (its `position` parameter is the NDC
//! x/y); the fragment shader runs once per covered pixel (its
//! `in` parameter is the barycentric-interpolated vertex color),
//! through `Framebuffer::draw_triangle_with_fragment`.
//!
//! This is an interpreter, not a compiled shader: no Metal
//! compiler runs here, and nothing touches a GPU. A uniform the
//! source names but the caller did not supply is an error, and so
//! is any syntax outside the subset.

use super::rasterizer::{test_triangle, Framebuffer};
use super::MetalError;
use std::collections::HashMap;
use std::fmt;

/// What can go wrong parsing or running an MSL subset shader.
#[derive(Debug)]
pub enum MslError {
    Parse(String),
    UnknownName(String),
    Type(String),
    Metal(MetalError),
    /// A framebuffer-fetch request the runtime cannot
    /// serve (no fetched value supplied, or an attachment
    /// index outside the implemented surface). Refused
    /// typed; never served stale or zero data.
    FramebufferFetch(String),
    /// A named work or depth bound refused the shader. Guest
    /// shader source is untrusted input, so every recursive
    /// walk over it runs under a bound and refuses typed,
    /// naming the bound and the structure that fired it,
    /// instead of overflowing the host stack. A refusal with
    /// no bound behind it keeps its bare variant above: no
    /// bound fired, so no bound is named.
    BoundExceeded {
        /// The bound that fired, e.g. `"parse depth"`.
        bound: &'static str,
        /// The structure being walked when it fired, e.g.
        /// `"parenthesized expression"`.
        structure: &'static str,
        /// The bound's limit.
        limit: usize,
        /// The value observed when the bound fired.
        observed: usize,
    },
}

impl fmt::Display for MslError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MslError::Parse(what) => write!(f, "MSL parse error: {what}"),
            MslError::UnknownName(name) => write!(f, "MSL unknown name: {name}"),
            MslError::Type(what) => write!(f, "MSL type error: {what}"),
            MslError::Metal(e) => write!(f, "MSL render error: {e}"),
            MslError::FramebufferFetch(what) => {
                write!(f, "MSL framebuffer fetch refused: {what}")
            }
            MslError::BoundExceeded {
                bound,
                structure,
                limit,
                observed,
            } => write!(
                f,
                "MSL bound exceeded: {structure} exceeds the {bound} bound of {limit} (observed {observed})"
            ),
        }
    }
}

// Bounds on untrusted shader source. The subset is one return
// expression per function, and real shaders in it nest a
// handful of levels (a constructor over binary operations over
// member accesses), so each bound sits far above real input
// and far below anything that strains the host stack: the
// parser spends three stack frames per nesting level, so
// MAX_PARSE_DEPTH caps parser recursion at 192 frames, and a
// tree at MAX_TREE_DEPTH costs the evaluator, the SPIR-V
// emitters, and the tree's own drop the same small number of
// frames. Node and step counts bound total work for wide,
// shallow expressions (a constructor argument flood) that
// depth bounds alone would pass.
pub const MAX_PARSE_DEPTH: usize = 64;
pub const MAX_TREE_DEPTH: usize = 256;
pub const MAX_EXPR_NODES: usize = 8192;
pub const MAX_EVAL_STEPS: usize = 8192;

/// The structure name a bound refusal reports for one node.
fn structure_name(expr: &Expr) -> &'static str {
    match expr {
        Expr::Number(_) => "number literal",
        Expr::Ident(_) => "identifier",
        Expr::Member(_, _) => "member access",
        Expr::Constructor(_, _) => "constructor",
        Expr::Binary(_, _, _) => "binary expression",
        Expr::Index(_, _) => "index expression",
        Expr::Sample(_, _) => "texture sample",
    }
}

fn bound_exceeded(
    bound: &'static str,
    structure: &'static str,
    limit: usize,
    observed: usize,
) -> MslError {
    MslError::BoundExceeded {
        bound,
        structure,
        limit,
        observed,
    }
}

/// Refuse a candidate tree depth past [`MAX_TREE_DEPTH`].
/// Returns the depth unchanged when it fits.
fn check_tree_depth(structure: &'static str, depth: usize) -> Result<usize, MslError> {
    if depth > MAX_TREE_DEPTH {
        return Err(bound_exceeded(
            "expression tree depth",
            structure,
            MAX_TREE_DEPTH,
            depth,
        ));
    }
    Ok(depth)
}

/// Walk a tree without recursion and refuse it past the tree
/// depth or node-count bounds. The SPIR-V emitters recurse
/// over the tree, so they run this first: a parsed tree
/// already fits by construction, and a hand-built one refuses
/// typed instead of overflowing emission.
pub(crate) fn check_expr_bounds(expr: &Expr) -> Result<(), MslError> {
    let mut nodes = 0usize;
    // Each entry carries the structure that placed the node
    // at its depth, so a depth refusal names the wrap that
    // crossed the bound (the binary chain), not the leaf
    // that happens to sit past it.
    let mut stack: Vec<(&Expr, usize, &'static str)> = vec![(expr, 1, structure_name(expr))];
    while let Some((node, depth, placed_by)) = stack.pop() {
        if depth > MAX_TREE_DEPTH {
            return Err(bound_exceeded(
                "expression tree depth",
                placed_by,
                MAX_TREE_DEPTH,
                depth,
            ));
        }
        nodes += 1;
        if nodes > MAX_EXPR_NODES {
            return Err(bound_exceeded(
                "expression node count",
                structure_name(node),
                MAX_EXPR_NODES,
                nodes,
            ));
        }
        let wrap = structure_name(node);
        match node {
            Expr::Number(_) | Expr::Ident(_) => {}
            Expr::Member(inner, _) => stack.push((inner, depth + 1, wrap)),
            Expr::Constructor(_, args) => {
                for arg in args {
                    stack.push((arg, depth + 1, wrap));
                }
            }
            Expr::Binary(_, left, right) => {
                stack.push((left, depth + 1, wrap));
                stack.push((right, depth + 1, wrap));
            }
            Expr::Index(inner, index) => {
                stack.push((inner, depth + 1, wrap));
                stack.push((index, depth + 1, wrap));
            }
            Expr::Sample(base, uv) => {
                stack.push((base, depth + 1, wrap));
                stack.push((uv, depth + 1, wrap));
            }
        }
    }
    Ok(())
}

impl std::error::Error for MslError {}

impl From<MetalError> for MslError {
    fn from(e: MetalError) -> Self {
        MslError::Metal(e)
    }
}

/// Vertex or fragment stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Vertex,
    Fragment,
}

/// A scalar or vector float type in the subset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MslType {
    Float,
    Float2,
    Float3,
    Float4,
    Uint,
    Int,
    /// `texture2d<float>` fragment parameter.
    Texture,
    /// `sampler` fragment parameter.
    Sampler,
}

impl MslType {
    fn components(&self) -> usize {
        match self {
            MslType::Float | MslType::Uint | MslType::Int => 1,
            MslType::Float2 => 2,
            MslType::Float3 => 3,
            MslType::Float4 => 4,
            MslType::Texture | MslType::Sampler => 0,
        }
    }

    fn parse(name: &str) -> Option<Self> {
        match name {
            "float" => Some(MslType::Float),
            "float2" => Some(MslType::Float2),
            "float3" => Some(MslType::Float3),
            "float4" => Some(MslType::Float4),
            "uint" => Some(MslType::Uint),
            "int" => Some(MslType::Int),
            "sampler" => Some(MslType::Sampler),
            _ => None,
        }
    }
}

/// One expression in the subset.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Number(f32),
    Ident(String),
    /// Component access / swizzle: `.x`, `.xy`, `.rgba`.
    Member(Box<Expr>, Vec<usize>),
    Constructor(MslType, Vec<Expr>),
    Binary(char, Box<Expr>, Box<Expr>),
    /// Buffer element access: `a[gid]`.
    Index(Box<Expr>, Box<Expr>),
    /// Texture sample: `tex.sample(sampler, uv)`; the
    /// sampler argument is parsed and ignored (nearest
    /// filtering, clamp-to-edge).
    Sample(Box<Expr>, Box<Expr>),
}

/// One function parameter: an optional `constant`, a type, an
/// optional `*`, and a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MslParam {
    pub name: String,
    pub ty: MslType,
    pub constant: bool,
    /// `[[color(N)]]` framebuffer-fetch parameter: the
    /// parameter reads color attachment N's current value
    /// at the fragment's pixel. Only attachment 0 is
    /// served (see `framebuffer_fetch`); other indices
    /// parse and are refused typed at run/compile time.
    pub color_attachment: Option<u32>,
}

/// One shader function: a stage, a name, parameters, and a single
/// return expression.
#[derive(Debug, Clone, PartialEq)]
pub struct MslFunction {
    pub name: String,
    pub stage: Stage,
    pub return_ty: MslType,
    pub params: Vec<MslParam>,
    pub body: Expr,
}

/// A parsed program: exactly one vertex and one fragment function.
#[derive(Debug, Clone, PartialEq)]
pub struct MslProgram {
    pub vertex: MslFunction,
    pub fragment: MslFunction,
}

/// Uniform values, by the name the shader uses. A shader that
/// references a uniform reads it from here.
#[derive(Debug, Clone, Copy)]
pub struct Uniforms {
    pub scale: [f32; 2],
    pub color: [f32; 4],
    pub color2: [f32; 4],
}

impl Default for Uniforms {
    fn default() -> Self {
        Self {
            scale: [1.0, 1.0],
            color: [1.0, 0.0, 0.0, 1.0],
            color2: [0.0, 0.0, 1.0, 1.0],
        }
    }
}

impl MslProgram {
    /// Parse MSL subset source into a program.
    pub fn parse(source: &str) -> Result<Self, MslError> {
        let stripped = strip_attributes(source);
        let tokens = tokenize(&stripped)?;
        let mut parser = Parser {
            tokens,
            pos: 0,
            depth: 0,
            nodes: 0,
        };
        let mut vertex = None;
        let mut fragment = None;
        while parser.peek().is_some() {
            let function = parser.parse_function()?;
            match function.stage {
                Stage::Vertex => {
                    if vertex.is_some() {
                        return Err(MslError::Parse(
                            "two vertex functions".to_string(),
                        ));
                    }
                    vertex = Some(function);
                }
                Stage::Fragment => {
                    if fragment.is_some() {
                        return Err(MslError::Parse(
                            "two fragment functions".to_string(),
                        ));
                    }
                    fragment = Some(function);
                }
            }
        }
        let vertex = vertex.ok_or_else(|| MslError::Parse("no vertex function".to_string()))?;
        let mut fragment =
            fragment.ok_or_else(|| MslError::Parse("no fragment function".to_string()))?;
        annotate_color_attachments(&mut fragment, source);
        Ok(Self { vertex, fragment })
    }

    /// Run the vertex shader for one position. `position` is the
    /// NDC x/y; the result is the clip-space float4.
    pub fn run_vertex(
        &self,
        position: [f32; 2],
        uniforms: &Uniforms,
    ) -> Result<[f32; 4], MslError> {
        let (clip, _) = self.run_vertex_full(
            [position[0], position[1], 0.0, 1.0],
            [1.0, 1.0, 1.0, 1.0],
            uniforms,
        )?;
        Ok(clip)
    }

    /// Run the vertex shader for one vertex with full
    /// attribute inputs. The first non-constant vertex
    /// parameter receives `position` (truncated to its
    /// component count: float2 xy, float3 xyz, float4
    /// xyzw); the optional second non-constant parameter
    /// receives `attribute` (the per-vertex float4
    /// varying input, color or uv). Returns the
    /// clip-space float4 and the varying passed to the
    /// fragment stage (the attribute, passed through).
    pub fn run_vertex_full(
        &self,
        position: [f32; 4],
        attribute: [f32; 4],
        uniforms: &Uniforms,
    ) -> Result<([f32; 4], [f32; 4]), MslError> {
        let mut env = HashMap::new();
        let mut attrs = self
            .vertex
            .params
            .iter()
            .filter(|p| !p.constant && p.ty.components() > 0);
        if let Some(first) = attrs.next() {
            let n = first.ty.components();
            env.insert(first.name.clone(), position[..n].to_vec());
        }
        // Legacy binding: shaders that name the position
        // parameter `position` keep working even when it
        // is not the first parameter.
        env.entry("position".to_string())
            .or_insert_with(|| position[..2].to_vec());
        if let Some(second) = attrs.next() {
            let n = second.ty.components();
            env.insert(second.name.clone(), attribute[..n].to_vec());
        }
        add_uniforms(&mut env, uniforms);
        let out = eval(&self.vertex.body, &env, &buffer_elements(&self.vertex), None)?;
        Ok((vec4(out)?, attribute))
    }

    /// Vertex attribute layout: (position components,
    /// has second attribute). The position parameter is
    /// the first non-constant vertex parameter.
    pub fn vertex_layout(&self) -> (usize, bool) {
        let mut attrs = self
            .vertex
            .params
            .iter()
            .filter(|p| !p.constant && p.ty.components() > 0);
        let pos = attrs.next().map(|p| p.ty.components()).unwrap_or(2);
        (pos, attrs.next().is_some())
    }

    /// The color attachment the fragment stage fetches
    /// (`[[color(N)]]`), when it declares one.
    pub fn fragment_fetch_attachment(&self) -> Option<u32> {
        self.fragment
            .params
            .iter()
            .find_map(|p| p.color_attachment)
    }

    /// Whether the fragment stage samples a texture.
    pub fn fragment_samples_texture(&self) -> bool {
        self.fragment
            .params
            .iter()
            .any(|p| p.ty == MslType::Texture)
    }

    /// Run the fragment shader for one pixel. `varying` is the
    /// interpolated vertex color; the result is the pixel color.
    pub fn run_fragment(
        &self,
        varying: [f32; 4],
        uniforms: &Uniforms,
    ) -> Result<[f32; 4], MslError> {
        self.run_fragment_tex(varying, uniforms, None)
    }

    /// Run the fragment shader with an optional bound
    /// texture for `tex.sample(sampler, uv)`. A program
    /// that fetches the framebuffer is refused here: use
    /// [`MslProgram::run_fragment_fetch`], which supplies
    /// the fetched value. Fetching programs never run
    /// with a substituted zero.
    pub fn run_fragment_tex(
        &self,
        varying: [f32; 4],
        uniforms: &Uniforms,
        texture: Option<&SampledTexture>,
    ) -> Result<[f32; 4], MslError> {
        self.run_fragment_fetch_inner(varying, uniforms, texture, None)
    }

    /// Run the fragment shader with the framebuffer value
    /// fetched at this pixel (`[[color(0)]]`). Only
    /// attachment 0 is served; any other index is refused
    /// typed.
    pub fn run_fragment_fetch(
        &self,
        varying: [f32; 4],
        uniforms: &Uniforms,
        texture: Option<&SampledTexture>,
        fetched: [f32; 4],
    ) -> Result<[f32; 4], MslError> {
        self.run_fragment_fetch_inner(varying, uniforms, texture, Some(fetched))
    }

    fn run_fragment_fetch_inner(
        &self,
        varying: [f32; 4],
        uniforms: &Uniforms,
        texture: Option<&SampledTexture>,
        fetched: Option<[f32; 4]>,
    ) -> Result<[f32; 4], MslError> {
        let fetch_param = self
            .fragment
            .params
            .iter()
            .find(|p| p.color_attachment.is_some());
        if let Some(param) = fetch_param {
            let index = param.color_attachment.unwrap_or(0);
            if index != 0 {
                return Err(MslError::FramebufferFetch(format!(
                    "only color attachment 0 can be fetched, got {index}"
                )));
            }
            if fetched.is_none() {
                return Err(MslError::FramebufferFetch(
                    "fragment fetches the framebuffer but no fetched value was supplied"
                        .to_string(),
                ));
            }
        }
        let mut env = HashMap::new();
        if let (Some(param), Some(value)) = (fetch_param, fetched) {
            env.insert(param.name.clone(), value.to_vec());
        }
        // Bind the varying to the first non-constant,
        // non-texture, non-fetch fragment parameter (any
        // name), and to the legacy name `in`.
        if let Some(first) = self.fragment.params.iter().find(|p| {
            !p.constant && p.ty.components() > 0 && p.color_attachment.is_none()
        }) {
            env.insert(first.name.clone(), varying.to_vec());
        }
        env.entry("in".to_string())
            .or_insert_with(|| varying.to_vec());
        add_uniforms(&mut env, uniforms);
        let tex_name = self
            .fragment
            .params
            .iter()
            .find(|p| p.ty == MslType::Texture)
            .map(|p| p.name.clone());
        let tex = match (&tex_name, texture) {
            (Some(name), Some(t)) => Some((name.as_str(), t)),
            _ => None,
        };
        let out = eval(
            &self.fragment.body,
            &env,
            &buffer_elements(&self.fragment),
            tex,
        )?;
        vec4(out)
    }
}

/// A texture bound for fragment sampling: RGBA8 pixels,
/// nearest filtering, clamp-to-edge addressing.
#[derive(Debug, Clone, Copy)]
pub struct SampledTexture<'a> {
    pub width: u32,
    pub height: u32,
    pub rgba: &'a [u8],
}

impl SampledTexture<'_> {
    pub fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        if self.width == 0 || self.height == 0 || self.rgba.len() < 4 {
            return [0.0, 0.0, 0.0, 1.0];
        }
        let x = ((u.clamp(0.0, 1.0) * self.width as f32) as u32).min(self.width - 1);
        let y = ((v.clamp(0.0, 1.0) * self.height as f32) as u32).min(self.height - 1);
        let off = ((y * self.width + x) * 4) as usize;
        if off + 4 > self.rgba.len() {
            return [0.0, 0.0, 0.0, 1.0];
        }
        [
            self.rgba[off] as f32 / 255.0,
            self.rgba[off + 1] as f32 / 255.0,
            self.rgba[off + 2] as f32 / 255.0,
            self.rgba[off + 3] as f32 / 255.0,
        ]
    }
}

/// A parsed MSL library: an optional render program
/// (vertex + fragment) plus any compute kernels.
#[derive(Debug, Clone, PartialEq)]
pub struct MslLibrary {
    pub program: Option<MslProgram>,
    pub kernels: Vec<MslKernel>,
}

impl MslLibrary {
    /// Parse library source mixing render functions and
    /// kernels. A render program requires both a vertex
    /// and a fragment function.
    pub fn parse(source: &str) -> Result<Self, MslError> {
        let stripped = strip_attributes(source);
        let tokens = tokenize(&stripped)?;
        let mut parser = Parser {
            tokens,
            pos: 0,
            depth: 0,
            nodes: 0,
        };
        let mut vertex = None;
        let mut fragment = None;
        let mut kernels = Vec::new();
        while parser.peek().is_some() {
            if matches!(parser.peek(), Some(Token::Ident(n)) if n == "kernel") {
                kernels.push(parser.parse_kernel()?);
                continue;
            }
            let function = parser.parse_function()?;
            match function.stage {
                Stage::Vertex => {
                    if vertex.is_some() {
                        return Err(MslError::Parse("two vertex functions".to_string()));
                    }
                    vertex = Some(function);
                }
                Stage::Fragment => {
                    if fragment.is_some() {
                        return Err(MslError::Parse("two fragment functions".to_string()));
                    }
                    fragment = Some(function);
                }
            }
        }
        let program = match (vertex, fragment) {
            (Some(vertex), Some(mut fragment)) => {
                annotate_color_attachments(&mut fragment, source);
                Some(MslProgram { vertex, fragment })
            }
            (None, None) => None,
            _ => {
                return Err(MslError::Parse(
                    "render program needs vertex and fragment".to_string(),
                ))
            }
        };
        if program.is_none() && kernels.is_empty() {
            return Err(MslError::Parse("empty library".to_string()));
        }
        Ok(Self { program, kernels })
    }
}

fn add_uniforms(env: &mut HashMap<String, Vec<f32>>, uniforms: &Uniforms) {
    env.insert("scale".to_string(), uniforms.scale.to_vec());
    env.insert("color".to_string(), uniforms.color.to_vec());
    env.insert("color2".to_string(), uniforms.color2.to_vec());
}

// ---------------------------------------------------------------
// Compute kernels. A kernel is one `kernel void` function whose
// body is a single assignment to one element of a writable
// buffer: `out[gid] = a[gid] + b[gid];`. Buffers are `device
// float *` parameters (writable) or `device const float *`
// (read-only); the thread index is a `uint` parameter. Bindings
// follow parameter order: the first buffer parameter is binding
// 0, the second binding 1, and so on, because attribute blocks
// are stripped before parsing and the buffer index is not kept.
// ---------------------------------------------------------------

/// One kernel buffer parameter, in binding order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MslKernelBuffer {
    pub name: String,
    pub writable: bool,
}

/// The assignment a kernel performs for each thread.
#[derive(Debug, Clone, PartialEq)]
pub struct KernelAssignment {
    pub target_buffer: String,
    pub target_index: Expr,
    pub value: Expr,
}

/// A parsed compute kernel.
#[derive(Debug, Clone, PartialEq)]
pub struct MslKernel {
    pub name: String,
    pub buffers: Vec<MslKernelBuffer>,
    pub index_param: String,
    pub assignment: KernelAssignment,
}

impl MslKernel {
    /// Parse one kernel function. Anything after the closing
    /// brace is an error.
    pub fn parse(source: &str) -> Result<Self, MslError> {
        let stripped = strip_attributes(source);
        let tokens = tokenize(&stripped)?;
        let mut parser = Parser {
            tokens,
            pos: 0,
            depth: 0,
            nodes: 0,
        };
        let kernel = parser.parse_kernel()?;
        if parser.peek().is_some() {
            return Err(MslError::Parse(
                "extra input after kernel".to_string(),
            ));
        }
        Ok(kernel)
    }

    /// Run the kernel on the CPU for `count` threads. `inputs`
    /// maps buffer names to their contents; the writable target
    /// buffer is produced, not read.
    pub fn run(
        &self,
        inputs: &HashMap<String, Vec<f32>>,
        count: usize,
    ) -> Result<Vec<f32>, MslError> {
        self.run_with_constants(inputs, count, &HashMap::new())
    }

    /// Run the kernel with function constants: each constant is
    /// a scalar value the kernel body can reference by name.
    /// A scalar broadcasts across a vector in a binary operation,
    /// so `out[gid] = a[gid] * kScale` works with `kScale` set.
    pub fn run_with_constants(
        &self,
        inputs: &HashMap<String, Vec<f32>>,
        count: usize,
        constants: &HashMap<String, f32>,
    ) -> Result<Vec<f32>, MslError> {
        let mut env: HashMap<String, Vec<f32>> = HashMap::new();
        for (name, data) in inputs {
            env.insert(name.clone(), data.clone());
        }
        for (name, value) in constants {
            env.insert(name.clone(), vec![*value]);
        }
        let mut out = Vec::with_capacity(count);
        for gid in 0..count {
            env.insert(self.index_param.clone(), vec![gid as f32]);
            let value = eval(&self.assignment.value, &env, &HashMap::new(), None)?;
            if value.len() != 1 {
                return Err(MslError::Type(format!(
                    "kernel body must produce one float, got {} values",
                    value.len()
                )));
            }
            out.push(value[0]);
        }
        Ok(out)
    }
}

fn vec4(value: Vec<f32>) -> Result<[f32; 4], MslError> {
    if value.len() != 4 {
        return Err(MslError::Type(format!(
            "shader returned {} components, expected 4",
            value.len()
        )));
    }
    Ok([value[0], value[1], value[2], value[3]])
}

/// Render the standard test triangle through an MSL program:
/// the vertex shader transforms each vertex, the fragment shader
/// shades each covered pixel. The vertex colors of the test
/// triangle (red) feed the fragment shader's `in` parameter.
pub fn render_msl_triangle(
    width: u32,
    height: u32,
    program: &MslProgram,
    uniforms: &Uniforms,
    clear_color: [f32; 4],
) -> Result<Framebuffer, MslError> {
    let mut triangle = test_triangle();
    for v in &mut triangle.0 {
        let out = program.run_vertex([v.x, v.y], uniforms)?;
        v.x = out[0];
        v.y = out[1];
        v.z = out[2];
    }
    // Validate the fragment shader once, so a bad uniform name
    // fails here instead of blacking out every pixel.
    program.run_fragment([0.0; 4], uniforms)?;
    let mut fb = Framebuffer::new(width, height)?;
    fb.clear(clear_color);
    fb.draw_triangle_with_fragment(&triangle, &|varying| {
        program
            .run_fragment(varying, uniforms)
            .unwrap_or([0.0, 0.0, 0.0, 1.0])
    });
    Ok(fb)
}

// ---------------------------------------------------------------
// Lexer and parser. Attribute blocks `[[...]]` are stripped
// before tokenizing: the subset ignores them.
// ---------------------------------------------------------------

/// Remove every `[[...]]` span, replacing it with a space.
/// Recover `[[color(N)]]` framebuffer-fetch attributes
/// from the raw source (attributes are stripped before
/// tokenizing) and stamp them onto the fragment
/// parameters they follow. The parameter name is the
/// last identifier before the attribute block.
fn annotate_color_attachments(fragment: &mut MslFunction, source: &str) {
    let mut rest = source;
    let mut offset = 0usize;
    while let Some(start) = rest.find("[[") {
        let abs = offset + start;
        let Some(end) = rest[start + 2..].find("]]") else {
            return;
        };
        let inner = rest[start + 2..start + 2 + end].trim();
        if let Some(index) = inner
            .strip_prefix("color(")
            .and_then(|s| s.strip_suffix(')'))
            .and_then(|s| s.trim().parse::<u32>().ok())
        {
            let before = source[..abs].trim_end();
            let name_start = before
                .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .map(|i| i + 1)
                .unwrap_or(0);
            let name = &before[name_start..];
            if let Some(param) = fragment.params.iter_mut().find(|p| p.name == name) {
                param.color_attachment = Some(index);
            }
        }
        offset = abs + 2 + end + 2;
        rest = &source[offset..];
    }
}

fn strip_attributes(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(start) = rest.find("[[") {
        out.push_str(&rest[..start]);
        out.push(' ');
        match rest[start + 2..].find("]]") {
            Some(end) => rest = &rest[start + 2 + end + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Ident(String),
    Number(f32),
    Sym(char),
}

fn tokenize(source: &str) -> Result<Vec<Token>, MslError> {
    let mut tokens = Vec::new();
    let mut chars = source.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c.is_ascii_alphabetic() || c == '_' {
            let mut name = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_alphanumeric() || c == '_' {
                    name.push(c);
                    chars.next();
                } else {
                    break;
                }
            }
            tokens.push(Token::Ident(name));
        } else if c.is_ascii_digit()
            || (c == '.'
                && chars.clone().nth(1).is_some_and(|n| n.is_ascii_digit()))
        {
            let mut text = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_digit() || c == '.' {
                    text.push(c);
                    chars.next();
                } else {
                    break;
                }
            }
            let value: f32 = text
                .parse()
                .map_err(|_| MslError::Parse(format!("bad number {text}")))?;
            tokens.push(Token::Number(value));
        } else if "(){};,*+-/.=[]<>".contains(c) {
            tokens.push(Token::Sym(c));
            chars.next();
        } else {
            return Err(MslError::Parse(format!("unexpected character {c}")));
        }
    }
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    /// Current recursive-descent nesting (parentheses, unary
    /// minus, constructor/sample/index arguments).
    depth: usize,
    /// Expression nodes built for the current top-level
    /// expression.
    nodes: usize,
}

impl Parser {
    /// Enter one recursive-descent level, refusing past
    /// [`MAX_PARSE_DEPTH`] with the structure that nested.
    fn enter(&mut self, structure: &'static str) -> Result<(), MslError> {
        self.depth += 1;
        if self.depth > MAX_PARSE_DEPTH {
            let observed = self.depth;
            self.depth -= 1;
            return Err(bound_exceeded(
                "parse depth",
                structure,
                MAX_PARSE_DEPTH,
                observed,
            ));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    /// Count one built node, refusing past [`MAX_EXPR_NODES`].
    fn count_node(&mut self, structure: &'static str) -> Result<(), MslError> {
        self.nodes += 1;
        if self.nodes > MAX_EXPR_NODES {
            return Err(bound_exceeded(
                "expression node count",
                structure,
                MAX_EXPR_NODES,
                self.nodes,
            ));
        }
        Ok(())
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.pos).cloned();
        if token.is_some() {
            self.pos += 1;
        }
        token
    }

    fn expect_ident(&mut self, what: &str) -> Result<String, MslError> {
        match self.next() {
            Some(Token::Ident(name)) => Ok(name),
            other => Err(MslError::Parse(format!(
                "expected {what}, got {other:?}"
            ))),
        }
    }

    fn expect_sym(&mut self, want: char) -> Result<(), MslError> {
        match self.next() {
            Some(Token::Sym(c)) if c == want => Ok(()),
            other => Err(MslError::Parse(format!(
                "expected '{want}', got {other:?}"
            ))),
        }
    }

    fn peek_sym(&self, want: char) -> bool {
        matches!(self.peek(), Some(Token::Sym(c)) if *c == want)
    }

    fn parse_function(&mut self) -> Result<MslFunction, MslError> {
        let stage_name = self.expect_ident("a stage (vertex or fragment)")?;
        let stage = match stage_name.as_str() {
            "vertex" => Stage::Vertex,
            "fragment" => Stage::Fragment,
            _ => {
                return Err(MslError::Parse(format!(
                    "expected a stage, got {stage_name}"
                )))
            }
        };
        let return_name = self.expect_ident("a return type")?;
        let return_ty = MslType::parse(&return_name)
            .ok_or_else(|| MslError::Parse(format!("unknown type {return_name}")))?;
        if return_ty != MslType::Float4 {
            return Err(MslError::Parse(
                "shader functions must return float4".to_string(),
            ));
        }
        let name = self.expect_ident("a function name")?;
        self.expect_sym('(')?;
        let mut params = Vec::new();
        if !self.peek_sym(')') {
            loop {
                let mut constant = false;
                if matches!(self.peek(), Some(Token::Ident(n)) if n == "constant") {
                    self.next();
                    constant = true;
                }
                let ty_name = self.expect_ident("a parameter type")?;
                let ty = if ty_name == "texture2d" {
                    self.expect_sym('<')?;
                    let inner = self.expect_ident("a texture element type")?;
                    if inner != "float" {
                        return Err(MslError::Parse(format!(
                            "unsupported texture element type {inner}"
                        )));
                    }
                    self.expect_sym('>')?;
                    MslType::Texture
                } else {
                    MslType::parse(&ty_name)
                        .ok_or_else(|| MslError::Parse(format!("unknown type {ty_name}")))?
                };
                if self.peek_sym('*') {
                    self.next();
                }
                let param_name = self.expect_ident("a parameter name")?;
                params.push(MslParam {
                    name: param_name,
                    ty,
                    constant,
                    color_attachment: None,
                });
                if self.peek_sym(',') {
                    self.next();
                } else {
                    break;
                }
            }
        }
        self.expect_sym(')')?;
        self.expect_sym('{')?;
        let keyword = self.expect_ident("return")?;
        if keyword != "return" {
            return Err(MslError::Parse(format!(
                "expected return, got {keyword}"
            )));
        }
        self.nodes = 0;
        let (body, _) = self.parse_expr()?;
        self.expect_sym(';')?;
        self.expect_sym('}')?;
        Ok(MslFunction {
            name,
            stage,
            return_ty,
            params,
            body,
        })
    }

    fn parse_kernel(&mut self) -> Result<MslKernel, MslError> {
        let keyword = self.expect_ident("kernel")?;
        if keyword != "kernel" {
            return Err(MslError::Parse(format!(
                "expected kernel, got {keyword}"
            )));
        }
        let ret = self.expect_ident("a return type")?;
        if ret != "void" {
            return Err(MslError::Parse(format!(
                "kernels must return void, got {ret}"
            )));
        }
        let name = self.expect_ident("a kernel name")?;
        self.expect_sym('(')?;
        let mut buffers = Vec::new();
        let mut index_param = None;
        if !self.peek_sym(')') {
            loop {
                if matches!(self.peek(), Some(Token::Ident(n)) if n == "device") {
                    self.next();
                }
                let mut constant = false;
                if matches!(self.peek(), Some(Token::Ident(n)) if n == "constant" || n == "const")
                {
                    self.next();
                    constant = true;
                }
                let ty_name = self.expect_ident("a parameter type")?;
                let ty = MslType::parse(&ty_name)
                    .ok_or_else(|| MslError::Parse(format!("unknown type {ty_name}")))?;
                let is_pointer = if self.peek_sym('*') {
                    self.next();
                    true
                } else {
                    false
                };
                let param_name = self.expect_ident("a parameter name")?;
                if is_pointer {
                    if ty != MslType::Float {
                        return Err(MslError::Parse(
                            "kernel buffers are float arrays".to_string(),
                        ));
                    }
                    buffers.push(MslKernelBuffer {
                        name: param_name,
                        writable: !constant,
                    });
                } else {
                    if ty != MslType::Uint {
                        return Err(MslError::Parse(
                            "the kernel index parameter is uint".to_string(),
                        ));
                    }
                    if index_param.is_some() {
                        return Err(MslError::Parse(
                            "kernel has two index parameters".to_string(),
                        ));
                    }
                    index_param = Some(param_name);
                }
                if self.peek_sym(',') {
                    self.next();
                } else {
                    break;
                }
            }
        }
        self.expect_sym(')')?;
        self.expect_sym('{')?;
        self.nodes = 0;
        let (target, _) = self.parse_expr()?;
        let (target_buffer, target_index) = match target {
            Expr::Index(buffer, index) => match *buffer {
                Expr::Ident(name) => (name, *index),
                _ => {
                    return Err(MslError::Parse(
                        "kernel body must assign to a buffer element".to_string(),
                    ))
                }
            },
            _ => {
                return Err(MslError::Parse(
                    "kernel body must assign to a buffer element".to_string(),
                ))
            }
        };
        self.expect_sym('=')?;
        self.nodes = 0;
        let (value, _) = self.parse_expr()?;
        self.expect_sym(';')?;
        self.expect_sym('}')?;
        let index_param = index_param
            .ok_or_else(|| MslError::Parse("kernel has no index parameter".to_string()))?;
        if !matches!(&target_index, Expr::Ident(n) if n == &index_param) {
            return Err(MslError::Parse(
                "kernel must write to out[gid]".to_string(),
            ));
        }
        let target_is_writable = buffers
            .iter()
            .any(|b| b.name == target_buffer && b.writable);
        if !target_is_writable {
            return Err(MslError::Parse(format!(
                "kernel target {target_buffer} is not a writable buffer"
            )));
        }
        Ok(MslKernel {
            name,
            buffers,
            index_param,
            assignment: KernelAssignment {
                target_buffer,
                target_index,
                value,
            },
        })
    }

    // The expression parsers return the tree with its depth
    // (a leaf is depth 1). Depth is tracked as the tree is
    // built and refused past MAX_TREE_DEPTH at the wrap that
    // crosses it, so no tree the parser hands back — or drops
    // on an error path — is deeper than the bound. The
    // iterative operator, member, and index loops build
    // left-deep trees one wrap at a time; each wrap is
    // checked, which is what bounds a long binary chain.

    fn parse_expr(&mut self) -> Result<(Expr, usize), MslError> {
        let (mut left, mut depth) = self.parse_term()?;
        while let Some(Token::Sym(op)) = self.peek() {
            let op = *op;
            if op != '+' && op != '-' {
                break;
            }
            self.next();
            let (right, right_depth) = self.parse_term()?;
            depth = check_tree_depth("binary expression", depth.max(right_depth) + 1)?;
            self.count_node("binary expression")?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok((left, depth))
    }

    fn parse_term(&mut self) -> Result<(Expr, usize), MslError> {
        let (mut left, mut depth) = self.parse_factor()?;
        while let Some(Token::Sym(op)) = self.peek() {
            let op = *op;
            if op != '*' && op != '/' {
                break;
            }
            self.next();
            let (right, right_depth) = self.parse_factor()?;
            depth = check_tree_depth("binary expression", depth.max(right_depth) + 1)?;
            self.count_node("binary expression")?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok((left, depth))
    }

    fn parse_factor(&mut self) -> Result<(Expr, usize), MslError> {
        match self.next() {
            Some(Token::Number(value)) => {
                self.count_node("number literal")?;
                Ok((Expr::Number(value), 1))
            }
            Some(Token::Sym('-')) => {
                self.enter("unary minus")?;
                let inner = self.parse_factor();
                self.leave();
                let (inner, depth) = inner?;
                let depth = check_tree_depth("unary minus", depth + 1)?;
                self.count_node("number literal")?;
                self.count_node("binary expression")?;
                Ok((
                    Expr::Binary('-', Box::new(Expr::Number(0.0)), Box::new(inner)),
                    depth,
                ))
            }
            Some(Token::Sym('(')) => {
                self.enter("parenthesized expression")?;
                let inner = self.parse_expr();
                self.leave();
                let (inner, depth) = inner?;
                self.expect_sym(')')?;
                Ok((inner, depth))
            }
            Some(Token::Ident(name)) => {
                let (mut expr, mut depth) = if self.peek_sym('(') {
                    let ty = MslType::parse(&name).ok_or_else(|| {
                        MslError::Parse(format!("{name} is not a constructor"))
                    })?;
                    self.next();
                    self.enter("constructor argument")?;
                    let mut args = Vec::new();
                    let mut depth = 0;
                    let mut parsed = Ok(());
                    if !self.peek_sym(')') {
                        loop {
                            match self.parse_expr() {
                                Ok((arg, arg_depth)) => {
                                    depth = depth.max(arg_depth);
                                    args.push(arg);
                                }
                                Err(e) => {
                                    parsed = Err(e);
                                    break;
                                }
                            }
                            if self.peek_sym(',') {
                                self.next();
                            } else {
                                break;
                            }
                        }
                    }
                    self.leave();
                    parsed?;
                    self.expect_sym(')')?;
                    let depth = check_tree_depth("constructor", depth + 1)?;
                    self.count_node("constructor")?;
                    (Expr::Constructor(ty, args), depth)
                } else {
                    self.count_node("identifier")?;
                    let mut expr = Expr::Ident(name);
                    let mut depth = 1;
                    while self.peek_sym('.') {
                        self.next();
                        let member = self.expect_ident("a component (.x/.y/.z/.w)")?;
                        if member == "sample" && self.peek_sym('(') {
                            self.next();
                            self.enter("texture sample argument")?;
                            let sampler = self.parse_expr();
                            let sampled = sampler.and_then(|_| {
                                self.expect_sym(',')?;
                                self.parse_expr()
                            });
                            self.leave();
                            let (uv, uv_depth) = sampled?;
                            self.expect_sym(')')?;
                            depth = check_tree_depth(
                                "texture sample",
                                depth.max(uv_depth) + 1,
                            )?;
                            self.count_node("texture sample")?;
                            expr = Expr::Sample(Box::new(expr), Box::new(uv));
                            continue;
                        }
                        if member.is_empty()
                            || member.len() > 4
                            || !member.chars().all(|c| "xyzwrgba".contains(c))
                        {
                            return Err(MslError::Parse(format!(
                                "bad component .{member}"
                            )));
                        }
                        let indices: Vec<usize> =
                            member.chars().map(component_index).collect();
                        depth = check_tree_depth("member access", depth + 1)?;
                        self.count_node("member access")?;
                        expr = Expr::Member(Box::new(expr), indices);
                    }
                    (expr, depth)
                };
                // Indexing: `a[gid]`. A constructor never indexes.
                while self.peek_sym('[') {
                    self.next();
                    self.enter("index expression")?;
                    let index = self.parse_expr();
                    self.leave();
                    let (index, index_depth) = index?;
                    self.expect_sym(']')?;
                    depth = check_tree_depth(
                        "index expression",
                        depth.max(index_depth) + 1,
                    )?;
                    self.count_node("index expression")?;
                    expr = Expr::Index(Box::new(expr), Box::new(index));
                }
                Ok((expr, depth))
            }
            other => Err(MslError::Parse(format!(
                "expected an expression, got {other:?}"
            ))),
        }
    }
}

// ---------------------------------------------------------------
// Evaluation. Every value is a Vec<f32> of length 1-4; a scalar
// broadcasts across a vector in a binary operation.
// ---------------------------------------------------------------

fn component_index(member: char) -> usize {
    match member {
        'x' | 'r' => 0,
        'y' | 'g' => 1,
        'z' | 'b' => 2,
        'w' | 'a' => 3,
        _ => 0,
    }
}

/// Buffer parameters (`constant float4 *color`) index by
/// element, not by component: `color[0]` is the float4 at
/// element 0. Maps each constant parameter name to its
/// element's component count.
fn buffer_elements(function: &MslFunction) -> HashMap<String, usize> {
    function
        .params
        .iter()
        .filter(|param| param.constant)
        .map(|param| (param.name.clone(), param.ty.components()))
        .collect()
}

fn eval(
    expr: &Expr,
    env: &HashMap<String, Vec<f32>>,
    buffers: &HashMap<String, usize>,
    texture: Option<(&str, &SampledTexture)>,
) -> Result<Vec<f32>, MslError> {
    // A parsed tree already fits the parse bounds; the eval
    // budget is the same discipline at this layer, so a
    // hand-built tree past the bounds refuses typed here
    // instead of recursing until the stack gives out. Depth
    // is checked on entry, before recursing deeper, and
    // steps count every node visited.
    let mut steps = 0usize;
    eval_budgeted(expr, env, buffers, texture, 1, &mut steps)
}

fn eval_budgeted(
    expr: &Expr,
    env: &HashMap<String, Vec<f32>>,
    buffers: &HashMap<String, usize>,
    texture: Option<(&str, &SampledTexture)>,
    depth: usize,
    steps: &mut usize,
) -> Result<Vec<f32>, MslError> {
    if depth > MAX_TREE_DEPTH {
        return Err(bound_exceeded(
            "eval depth",
            structure_name(expr),
            MAX_TREE_DEPTH,
            depth,
        ));
    }
    *steps += 1;
    if *steps > MAX_EVAL_STEPS {
        return Err(bound_exceeded(
            "eval work",
            structure_name(expr),
            MAX_EVAL_STEPS,
            *steps,
        ));
    }
    match expr {
        Expr::Number(value) => Ok(vec![*value]),
        Expr::Ident(name) => env
            .get(name)
            .cloned()
            .ok_or_else(|| MslError::UnknownName(name.clone())),
        Expr::Member(inner, indices) => {
            let value = eval_budgeted(inner, env, buffers, texture, depth + 1, steps)?;
            let mut out = Vec::with_capacity(indices.len());
            for &index in indices {
                out.push(value.get(index).copied().ok_or_else(|| {
                    MslError::Type(format!(
                        "component {index} does not exist on a {}-vector",
                        value.len()
                    ))
                })?);
            }
            Ok(out)
        }
        Expr::Sample(base, uv) => {
            let (name, tex) = texture.ok_or_else(|| {
                MslError::Type("texture sample with no bound texture".to_string())
            })?;
            match base.as_ref() {
                Expr::Ident(n) if n == name => {}
                _ => {
                    return Err(MslError::Type(
                        "sample base is not the bound texture parameter".to_string(),
                    ))
                }
            }
            let uv = eval_budgeted(uv, env, buffers, texture, depth + 1, steps)?;
            if uv.len() < 2 {
                return Err(MslError::Type(
                    "texture sample needs a float2 uv".to_string(),
                ));
            }
            Ok(tex.sample(uv[0], uv[1]).to_vec())
        }
        Expr::Index(inner, index) => {
            let values = eval_budgeted(inner, env, buffers, texture, depth + 1, steps)?;
            let at = eval_budgeted(index, env, buffers, texture, depth + 1, steps)?;
            let i = at.first().copied().ok_or_else(|| {
                MslError::Type("empty index".to_string())
            })? as usize;
            // A buffer parameter indexes by element: the
            // element is the parameter type's component count.
            if let Expr::Ident(name) = inner.as_ref() {
                if let Some(size) = buffers.get(name) {
                    // The index comes from guest arithmetic
                    // and can saturate at usize::MAX; checked
                    // arithmetic keeps it an out-of-bounds
                    // error instead of an overflow panic.
                    let range = i
                        .checked_mul(*size)
                        .and_then(|start| start.checked_add(*size).map(|end| start..end));
                    return range
                        .and_then(|range| values.get(range))
                        .map(|chunk| chunk.to_vec())
                        .ok_or_else(|| {
                            MslError::Type(format!(
                                "index {i} is out of bounds for buffer {name}"
                            ))
                        });
                }
            }
            values.get(i).copied().map(|v| vec![v]).ok_or_else(|| {
                MslError::Type(format!(
                    "index {i} is out of bounds for a {}-element array",
                    values.len()
                ))
            })
        }
        Expr::Constructor(ty, args) => {
            let mut flat = Vec::new();
            for arg in args {
                flat.extend(eval_budgeted(arg, env, buffers, texture, depth + 1, steps)?);
            }
            let want = ty.components();
            if args.len() == 1 && flat.len() == 1 && want > 1 {
                return Ok(vec![flat[0]; want]);
            }
            if flat.len() != want {
                return Err(MslError::Type(format!(
                    "constructor takes {want} components, got {}",
                    flat.len()
                )));
            }
            Ok(flat)
        }
        Expr::Binary(op, left, right) => {
            let l = eval_budgeted(left, env, buffers, texture, depth + 1, steps)?;
            let r = eval_budgeted(right, env, buffers, texture, depth + 1, steps)?;
            let len = if l.len() == 1 {
                r.len()
            } else if r.len() == 1 {
                l.len()
            } else if l.len() == r.len() {
                l.len()
            } else {
                return Err(MslError::Type(format!(
                    "cannot combine a {}-vector with a {}-vector",
                    l.len(),
                    r.len()
                )));
            };
            let at = |v: &[f32], i: usize| -> f32 { v[if v.len() == 1 { 0 } else { i }] };
            let mut out = Vec::with_capacity(len);
            for i in 0..len {
                let (a, b) = (at(&l, i), at(&r, i));
                out.push(match op {
                    '+' => a + b,
                    '-' => a - b,
                    '*' => a * b,
                    '/' => a / b,
                    // The parser only builds the four
                    // operators above; anything else is an
                    // inconsistency to report, not a panic.
                    other => {
                        return Err(MslError::Type(format!(
                            "unsupported operator {other}"
                        )))
                    }
                });
            }
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROGRAM: &str = r#"
        vertex float4 vmain(float2 position [[position]], constant float2 *scale [[buffer(0)]]) {
            return float4(position.x * scale.x, position.y * scale.y, 0.0, 1.0);
        }
        fragment float4 fmain(float4 in [[stage_in]], constant float4 *color [[buffer(0)]], constant float4 *color2 [[buffer(1)]]) {
            return color;
        }
    "#;

    fn program_with_fragment(body: &str) -> MslProgram {
        let source = format!(
            "vertex float4 vmain(float2 position [[position]]) {{ \
                return float4(position.x, position.y, 0.0, 1.0); }} \
             fragment float4 fmain(float4 in [[stage_in]], constant float4 *color [[buffer(0)]], constant float4 *color2 [[buffer(1)]]) {{ {body} }}"
        );
        MslProgram::parse(&source).unwrap()
    }

    #[test]
    fn vertex_float3_position_and_color_attribute() {
        let source = "vertex float4 vmain(float3 position [[position]], float4 color [[attribute(1)]]) { \
            return float4(position, 1.0); } \
            fragment float4 fmain(float4 in [[stage_in]]) { return in; }";
        let program = MslProgram::parse(source).unwrap();
        assert_eq!(program.vertex_layout(), (3, true));
        let (clip, varying) = program
            .run_vertex_full([0.5, -0.5, 0.25, 9.0], [1.0, 0.0, 0.0, 1.0], &Uniforms::default())
            .unwrap();
        assert_eq!(clip, [0.5, -0.5, 0.25, 1.0]);
        assert_eq!(varying, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(
            program.run_fragment(varying, &Uniforms::default()).unwrap(),
            [1.0, 0.0, 0.0, 1.0]
        );
    }

    #[test]
    fn fragment_samples_bound_texture() {
        let source = "vertex float4 vmain(float2 position [[position]], float4 uv [[attribute(1)]]) { \
            return float4(position, 0.0, 1.0); } \
            fragment float4 fmain(float4 in [[stage_in]], texture2d<float> tex [[texture(0)]], sampler s [[sampler(0)]]) { \
            return tex.sample(s, in.xy); }";
        let program = MslProgram::parse(source).unwrap();
        assert!(program.fragment_samples_texture());
        // 2x1 texture: red, green.
        let rgba = [255u8, 0, 0, 255, 0, 255, 0, 255];
        let tex = SampledTexture {
            width: 2,
            height: 1,
            rgba: &rgba,
        };
        assert_eq!(
            program
                .run_fragment_tex([0.25, 0.5, 0.0, 0.0], &Uniforms::default(), Some(&tex))
                .unwrap(),
            [1.0, 0.0, 0.0, 1.0]
        );
        assert_eq!(
            program
                .run_fragment_tex([0.75, 0.5, 0.0, 0.0], &Uniforms::default(), Some(&tex))
                .unwrap(),
            [0.0, 1.0, 0.0, 1.0]
        );
        // No texture bound: sampling errors.
        assert!(program
            .run_fragment_tex([0.25, 0.5, 0.0, 0.0], &Uniforms::default(), None)
            .is_err());
    }

    #[test]
    fn library_parses_mixed_render_and_kernel() {
        let source = "vertex float4 vmain(float2 position [[position]]) { \
            return float4(position, 0.0, 1.0); } \
            fragment float4 fmain(float4 in [[stage_in]]) { return in; } \
            kernel void add(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]], device float *out [[buffer(2)]], uint gid [[thread_position_in_grid]]) { \
            out[gid] = a[gid] + b[gid]; }";
        let lib = MslLibrary::parse(source).unwrap();
        assert!(lib.program.is_some());
        assert_eq!(lib.kernels.len(), 1);
        assert_eq!(lib.kernels[0].name, "add");
        let mut inputs = HashMap::new();
        inputs.insert("a".to_string(), vec![1.0, 2.0, 3.0]);
        inputs.insert("b".to_string(), vec![10.0, 20.0, 30.0]);
        assert_eq!(
            lib.kernels[0].run(&inputs, 3).unwrap(),
            vec![11.0, 22.0, 33.0]
        );
        let kernel_only = MslLibrary::parse(
            "kernel void k(device float *out [[buffer(0)]], uint gid [[thread_position_in_grid]]) { out[gid] = 1.0; }",
        )
        .unwrap();
        assert!(kernel_only.program.is_none());
    }

    #[test]
    fn fragment_buffer_index_reads_the_element() {
        let program = program_with_fragment("return color[0];");
        let uniforms = Uniforms {
            color: [0.25, 0.5, 0.75, 1.0],
            ..Uniforms::default()
        };
        assert_eq!(
            program.run_fragment([0.0; 4], &uniforms).unwrap(),
            [0.25, 0.5, 0.75, 1.0]
        );
        let oob = program_with_fragment("return color[1];");
        assert!(oob.run_fragment([0.0; 4], &uniforms).is_err());
    }

    #[test]
    fn vertex_scales_position_by_the_uniform() {
        let program = MslProgram::parse(PROGRAM).unwrap();
        assert_eq!(program.vertex.name, "vmain");
        assert_eq!(program.fragment.name, "fmain");
        let uniforms = Uniforms {
            scale: [2.0, 2.0],
            ..Uniforms::default()
        };
        assert_eq!(
            program.run_vertex([0.5, -0.5], &uniforms).unwrap(),
            [1.0, -1.0, 0.0, 1.0]
        );
        let unit = Uniforms::default();
        assert_eq!(
            program.run_vertex([0.5, -0.5], &unit).unwrap(),
            [0.5, -0.5, 0.0, 1.0]
        );
    }

    #[test]
    fn fragment_returns_the_uniform_color() {
        let program = MslProgram::parse(PROGRAM).unwrap();
        let uniforms = Uniforms {
            color: [1.0, 0.0, 0.0, 1.0],
            ..Uniforms::default()
        };
        assert_eq!(
            program
                .run_fragment([0.2, 0.4, 0.6, 1.0], &uniforms)
                .unwrap(),
            [1.0, 0.0, 0.0, 1.0]
        );
    }

    #[test]
    fn fragment_builds_a_color_from_two_uniforms() {
        let program = program_with_fragment(
            "return float4(color.x, color2.y, color.z, 1.0);",
        );
        let uniforms = Uniforms {
            color: [1.0, 0.0, 0.0, 1.0],
            color2: [0.0, 0.5, 0.0, 1.0],
            ..Uniforms::default()
        };
        assert_eq!(
            program
                .run_fragment([0.0; 4], &uniforms)
                .unwrap(),
            [1.0, 0.5, 0.0, 1.0]
        );
    }

    #[test]
    fn fragment_passes_the_varying_through() {
        let program = program_with_fragment("return in;");
        assert_eq!(
            program
                .run_fragment([0.2, 0.4, 0.6, 1.0], &Uniforms::default())
                .unwrap(),
            [0.2, 0.4, 0.6, 1.0]
        );
    }

    #[test]
    fn fragment_multiplies_the_varying_by_the_uniform() {
        let program = program_with_fragment(
            "return float4(in.x * color.x, in.y * color.y, in.z * color.z, 1.0);",
        );
        let uniforms = Uniforms {
            color: [1.0, 0.5, 0.25, 1.0],
            ..Uniforms::default()
        };
        assert_eq!(
            program
                .run_fragment([0.5, 0.5, 0.5, 1.0], &uniforms)
                .unwrap(),
            [0.5, 0.25, 0.125, 1.0]
        );
    }

    #[test]
    fn render_scales_the_triangle_and_colors_it_with_the_uniform() {
        let program = MslProgram::parse(PROGRAM).unwrap();
        let uniforms = Uniforms {
            scale: [2.0, 2.0],
            color: [1.0, 0.0, 0.0, 1.0],
            ..Uniforms::default()
        };
        let fb = render_msl_triangle(64, 64, &program, &uniforms, [0.0, 0.0, 1.0, 1.0])
            .unwrap();
        assert_eq!(fb.pixel(32, 32), Some([255, 0, 0, 255]));
        assert_eq!(fb.pixel(0, 0), Some([0, 0, 255, 255]));
        // Unscaled, the triangle covers the center but not the corner.
        let unit = Uniforms::default();
        let fb = render_msl_triangle(64, 64, &program, &unit, [0.0, 0.0, 1.0, 1.0]).unwrap();
        assert_eq!(fb.pixel(32, 32), Some([255, 0, 0, 255]));
        assert_eq!(fb.pixel(0, 0), Some([0, 0, 255, 255]));
        assert_eq!(fb.pixel(63, 63), Some([0, 0, 255, 255]));
    }

    #[test]
    fn errors_are_typed() {
        // No return statement.
        let bad = "vertex float4 vmain(float2 position [[position]]) { float4(position.x, position.y, 0.0, 1.0); } fragment float4 fmain(float4 in [[stage_in]]) { return in; }";
        assert!(MslProgram::parse(bad).is_err());
        // No fragment function.
        let bad = "vertex float4 vmain(float2 position [[position]]) { return float4(position.x, position.y, 0.0, 1.0); }";
        assert!(MslProgram::parse(bad).is_err());
        // Unknown uniform in the vertex shader.
        let mut source = String::new();
        source.push_str("vertex float4 vmain(float2 position [[position]]) { return float4(position.x * missing.x, position.y, 0.0, 1.0); } ");
        source.push_str("fragment float4 fmain(float4 in [[stage_in]]) { return in; }");
        let program = MslProgram::parse(&source).unwrap();
        assert!(matches!(
            program.run_vertex([0.5, 0.5], &Uniforms::default()),
            Err(MslError::UnknownName(_))
        ));
        // A constructor with the wrong component count.
        let bad = program_with_fragment("return float4(in.x, in.y);");
        assert!(matches!(
            bad.run_fragment([0.5; 4], &Uniforms::default()),
            Err(MslError::Type(_))
        ));
    }

    const ADD_KERNEL: &str = r#"
        kernel void add_arrays(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]], device float *out [[buffer(2)]], uint gid [[thread_position_in_grid]]) {
            out[gid] = a[gid] + b[gid];
        }
    "#;

    const SQUARE_KERNEL: &str = r#"
        kernel void square(device const float *a [[buffer(0)]], device float *out [[buffer(1)]], uint gid [[thread_position_in_grid]]) {
            out[gid] = a[gid] * a[gid];
        }
    "#;

    #[test]
    fn kernel_parses_with_buffers_in_binding_order() {
        let kernel = MslKernel::parse(ADD_KERNEL).unwrap();
        assert_eq!(kernel.name, "add_arrays");
        assert_eq!(kernel.index_param, "gid");
        assert_eq!(
            kernel.buffers,
            vec![
                MslKernelBuffer {
                    name: "a".to_string(),
                    writable: false,
                },
                MslKernelBuffer {
                    name: "b".to_string(),
                    writable: false,
                },
                MslKernelBuffer {
                    name: "out".to_string(),
                    writable: true,
                },
            ]
        );
        assert_eq!(kernel.assignment.target_buffer, "out");
    }

    #[test]
    fn kernel_add_runs_on_the_cpu() {
        let kernel = MslKernel::parse(ADD_KERNEL).unwrap();
        let mut inputs = HashMap::new();
        inputs.insert("a".to_string(), vec![1.0, 2.0, 3.0, 4.0]);
        inputs.insert("b".to_string(), vec![10.0, 20.0, 30.0, 40.0]);
        assert_eq!(kernel.run(&inputs, 4).unwrap(), vec![11.0, 22.0, 33.0, 44.0]);
    }

    #[test]
    fn kernel_square_runs_on_the_cpu() {
        let kernel = MslKernel::parse(SQUARE_KERNEL).unwrap();
        let mut inputs = HashMap::new();
        inputs.insert("a".to_string(), vec![1.0, 2.0, 3.0, 4.0]);
        assert_eq!(kernel.run(&inputs, 4).unwrap(), vec![1.0, 4.0, 9.0, 16.0]);
    }

    #[test]
    fn kernel_rejects_a_read_only_target() {
        let bad = r#"
            kernel void bad(device const float *a [[buffer(0)]], uint gid [[thread_position_in_grid]]) {
                a[gid] = a[gid] + 1.0;
            }
        "#;
        assert!(MslKernel::parse(bad).is_err());
    }

    #[test]
    fn kernel_rejects_a_wrong_index() {
        let bad = r#"
            kernel void bad(device const float *a [[buffer(0)]], device float *out [[buffer(1)]], uint gid [[thread_position_in_grid]]) {
                out[0] = a[gid];
            }
        "#;
        assert!(MslKernel::parse(bad).is_err());
    }

    // Bound probes: guest shader source is untrusted, so
    // deep or wide expressions refuse typed, naming the
    // bound and the structure that fired it, instead of
    // overflowing the host stack.

    fn expect_bound(
        result: Result<MslProgram, MslError>,
        bound: &str,
        structure: &str,
    ) -> MslError {
        match result {
            Err(e @ MslError::BoundExceeded { .. }) => {
                let MslError::BoundExceeded {
                    bound: got_bound,
                    structure: got_structure,
                    limit,
                    observed,
                } = &e
                else {
                    unreachable!()
                };
                assert_eq!(*got_bound, bound);
                assert_eq!(*got_structure, structure);
                assert!(observed > limit, "observed {observed} <= limit {limit}");
                let text = e.to_string();
                assert!(text.contains(bound), "display names the bound: {text}");
                assert!(
                    text.contains(structure),
                    "display names the structure: {text}"
                );
                e
            }
            Err(other) => panic!("expected BoundExceeded, got {other:?}"),
            Ok(_) => panic!("expected BoundExceeded, parsed fine"),
        }
    }

    fn fragment_source(body: &str) -> String {
        format!(
            "vertex float4 vmain(float2 position [[position]]) {{ \
                return float4(position.x, position.y, 0.0, 1.0); }} \
             fragment float4 fmain(float4 in [[stage_in]], constant float4 *color [[buffer(0)]], constant float4 *color2 [[buffer(1)]]) {{ {body} }}"
        )
    }

    #[test]
    fn deeply_nested_parens_refuse_typed() {
        let body = format!(
            "return float4({}in.x{}, 0.0, 0.0, 1.0);",
            "(".repeat(5000),
            ")".repeat(5000)
        );
        expect_bound(
            MslProgram::parse(&fragment_source(&body)),
            "parse depth",
            "parenthesized expression",
        );
        // Shallow nesting still parses and evaluates.
        let body = format!(
            "return float4({}in.x{}, 0.0, 0.0, 1.0);",
            "(".repeat(32),
            ")".repeat(32)
        );
        let program = MslProgram::parse(&fragment_source(&body)).unwrap();
        assert_eq!(
            program
                .run_fragment([0.25, 0.0, 0.0, 0.0], &Uniforms::default())
                .unwrap(),
            [0.25, 0.0, 0.0, 1.0]
        );
    }

    #[test]
    fn deep_unary_minus_chain_refuses_typed() {
        let body = format!("return float4({}in.x, 0.0, 0.0, 1.0);", "-".repeat(5000));
        expect_bound(
            MslProgram::parse(&fragment_source(&body)),
            "parse depth",
            "unary minus",
        );
        // An even, shallow chain evaluates to the value.
        let body = format!("return float4({}in.x, 0.0, 0.0, 1.0);", "-".repeat(10));
        let program = MslProgram::parse(&fragment_source(&body)).unwrap();
        assert_eq!(
            program
                .run_fragment([0.5, 0.0, 0.0, 0.0], &Uniforms::default())
                .unwrap(),
            [0.5, 0.0, 0.0, 1.0]
        );
    }

    #[test]
    fn deep_constructor_nesting_refuses_typed() {
        let body = format!(
            "return {}1.0{};",
            "float4(".repeat(2000),
            ")".repeat(2000)
        );
        expect_bound(
            MslProgram::parse(&fragment_source(&body)),
            "parse depth",
            "constructor argument",
        );
    }

    #[test]
    fn long_binary_chain_refuses_at_the_tree_depth_bound() {
        // A left-deep chain builds tree depth one wrap at a
        // time: a 256-term chain is depth 256 and fits
        // exactly (a kernel value has no constructor wrap
        // above it); the 257th term refuses at the binary
        // wrap that crosses the bound.
        let kernel = |terms: usize| {
            format!(
                "kernel void k(device float *out [[buffer(0)]], uint gid [[thread_position_in_grid]]) {{ out[gid] = {}1.0; }}",
                "1.0 + ".repeat(terms - 1)
            )
        };
        let fits = MslKernel::parse(&kernel(256)).unwrap();
        assert_eq!(fits.run(&HashMap::new(), 1).unwrap(), vec![256.0]);
        match MslKernel::parse(&kernel(257)) {
            Err(MslError::BoundExceeded {
                bound,
                structure,
                limit,
                observed,
            }) => {
                assert_eq!(bound, "expression tree depth");
                assert_eq!(structure, "binary expression");
                assert_eq!(limit, MAX_TREE_DEPTH);
                assert_eq!(observed, MAX_TREE_DEPTH + 1);
            }
            other => panic!("expected BoundExceeded, got {other:?}"),
        }
        // Inside a constructor the same chain sits one level
        // deeper: 255 terms fit under float4, the 256th term
        // makes the constructor wrap cross the bound, and a
        // 5000-term chain crosses it at a binary wrap long
        // before the constructor closes.
        let fits = format!("return float4({}1.0, 0.0, 0.0, 1.0);", "1.0 + ".repeat(254));
        let program = MslProgram::parse(&fragment_source(&fits)).unwrap();
        assert_eq!(
            program
                .run_fragment([0.0; 4], &Uniforms::default())
                .unwrap(),
            [255.0, 0.0, 0.0, 1.0]
        );
        let over = format!("return float4({}1.0, 0.0, 0.0, 1.0);", "1.0 + ".repeat(255));
        expect_bound(
            MslProgram::parse(&fragment_source(&over)),
            "expression tree depth",
            "constructor",
        );
        let huge = format!("return float4({}1.0, 0.0, 0.0, 1.0);", "1.0 + ".repeat(5000));
        expect_bound(
            MslProgram::parse(&fragment_source(&huge)),
            "expression tree depth",
            "binary expression",
        );
        // A moderate chain evaluates without overflow.
        let body = format!("return float4({}in.x, 0.0, 0.0, 1.0);", "in.x + ".repeat(99));
        let program = MslProgram::parse(&fragment_source(&body)).unwrap();
        assert_eq!(
            program
                .run_fragment([0.5, 0.0, 0.0, 0.0], &Uniforms::default())
                .unwrap(),
            [50.0, 0.0, 0.0, 1.0]
        );
    }

    #[test]
    fn long_member_and_index_chains_refuse_typed() {
        let body = format!("return float4(in{}, 0.0, 0.0, 1.0);", ".x".repeat(5000));
        expect_bound(
            MslProgram::parse(&fragment_source(&body)),
            "expression tree depth",
            "member access",
        );
        let kernel = format!(
            "kernel void k(device const float *a [[buffer(0)]], device float *out [[buffer(1)]], uint gid [[thread_position_in_grid]]) {{ out[gid] = a[gid]{}; }}",
            "[gid]".repeat(5000)
        );
        match MslKernel::parse(&kernel) {
            Err(MslError::BoundExceeded {
                bound,
                structure,
                ..
            }) => {
                assert_eq!(bound, "expression tree depth");
                assert_eq!(structure, "index expression");
            }
            other => panic!("expected BoundExceeded, got {other:?}"),
        }
    }

    #[test]
    fn constructor_argument_flood_refuses_at_the_node_bound() {
        let body = format!("return float4({}1.0);", "1.0, ".repeat(9000));
        expect_bound(
            MslProgram::parse(&fragment_source(&body)),
            "expression node count",
            "number literal",
        );
    }

    #[test]
    fn eval_refuses_hand_built_trees_past_the_bounds() {
        // A 300-deep left-deep tree built without the parser:
        // eval refuses at its depth bound before recursing
        // deeper, and the SPIR-V pre-check refuses it too.
        let mut deep = Expr::Number(1.0);
        for _ in 0..300 {
            deep = Expr::Binary('+', Box::new(deep), Box::new(Expr::Number(1.0)));
        }
        let env = HashMap::new();
        let buffers = HashMap::new();
        match eval(&deep, &env, &buffers, None) {
            Err(MslError::BoundExceeded {
                bound,
                structure,
                limit,
                observed,
            }) => {
                assert_eq!(bound, "eval depth");
                assert_eq!(structure, "binary expression");
                assert_eq!(limit, MAX_TREE_DEPTH);
                assert_eq!(observed, MAX_TREE_DEPTH + 1);
            }
            other => panic!("expected eval depth refusal, got {other:?}"),
        }
        match check_expr_bounds(&deep) {
            Err(MslError::BoundExceeded {
                bound,
                structure,
                ..
            }) => {
                assert_eq!(bound, "expression tree depth");
                assert_eq!(structure, "binary expression");
            }
            other => panic!("expected tree depth refusal, got {other:?}"),
        }
        // A wide, shallow tree past the work bound: eval
        // refuses on steps, the pre-check on node count.
        let wide = Expr::Constructor(
            MslType::Float4,
            vec![Expr::Number(1.0); MAX_EVAL_STEPS + 100],
        );
        match eval(&wide, &env, &buffers, None) {
            Err(MslError::BoundExceeded { bound, .. }) => {
                assert_eq!(bound, "eval work");
            }
            other => panic!("expected eval work refusal, got {other:?}"),
        }
        match check_expr_bounds(&wide) {
            Err(MslError::BoundExceeded { bound, .. }) => {
                assert_eq!(bound, "expression node count");
            }
            other => panic!("expected node count refusal, got {other:?}"),
        }
        // A hand-built tree inside the bounds evaluates.
        let small = Expr::Binary(
            '+',
            Box::new(Expr::Number(1.5)),
            Box::new(Expr::Number(2.5)),
        );
        assert_eq!(eval(&small, &env, &buffers, None).unwrap(), vec![4.0]);
        check_expr_bounds(&small).unwrap();
    }

    #[test]
    fn eval_reports_inconsistencies_as_errors() {
        let env = HashMap::new();
        let buffers = HashMap::new();
        // An operator the parser never builds.
        let bad_op = Expr::Binary(
            '%',
            Box::new(Expr::Number(1.0)),
            Box::new(Expr::Number(2.0)),
        );
        assert!(matches!(
            eval(&bad_op, &env, &buffers, None),
            Err(MslError::Type(_))
        ));
        // A saturating buffer index is out of bounds, not
        // an arithmetic overflow.
        let program = program_with_fragment(
            "return color[999999999999999999999999999999999999999];",
        );
        assert!(matches!(
            program.run_fragment([0.0; 4], &Uniforms::default()),
            Err(MslError::Type(_))
        ));
    }
}
