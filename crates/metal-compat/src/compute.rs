//! Metal compute kernels: MSL kernel source to real SPIR-V
//! compute modules, run on lavapipe through a real Vulkan compute
//! pipeline (`vulkan::dispatch_compute`, x86_64 host only), with
//! a CPU executor that runs the same kernel for targets without
//! Vulkan (qemu-aarch64).
//!
//! Milestone 28. A kernel is one `kernel void` function from
//! `msl::MslKernel`: `out[gid] = a[gid] + b[gid];`. The compiler
//! turns the assignment into a GLCompute module: one storage
//! buffer per kernel buffer (descriptor set 0, binding by
//! parameter order), `gl_GlobalInvocationID.x` as the thread
//! index, workgroup size 64. The modules are real: they load
//! into a Vulkan compute pipeline on lavapipe, and
//! `validate_spirv` re-parses them with rspirv's own loader.
//! lavapipe is a CPU Vulkan driver, so the compute pipeline runs
//! on software, not a GPU.

use super::advanced::FunctionConstantValues;
use super::msl::{Expr, MslKernel};
use super::spirv::SpirvError;
use rspirv::binary::Assemble;
use rspirv::dr::{Builder, Operand};
use rspirv::spirv;
use std::collections::HashMap;
use std::fmt;

/// Workgroup size for compute dispatches. `dispatch_compute`
/// rounds the element count up to a multiple of this and pads
/// the buffers, so threads past the count write into padding.
pub const COMPUTE_LOCAL_SIZE: u32 = 64;

/// What can go wrong running a kernel on the CPU.
#[derive(Debug)]
pub enum ComputeError {
    Msl(super::msl::MslError),
    Spirv(SpirvError),
    /// The compile pool never ran the compile (shutdown) or
    /// the compile panicked on its worker.
    Pool(super::compile_pool::CompilePoolError),
}

impl fmt::Display for ComputeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Msl(e) => write!(f, "compute kernel error: {e}"),
            Self::Spirv(e) => write!(f, "compute kernel error: {e}"),
            Self::Pool(e) => write!(f, "compute kernel error: {e}"),
        }
    }
}

impl std::error::Error for ComputeError {}

impl From<super::msl::MslError> for ComputeError {
    fn from(e: super::msl::MslError) -> Self {
        Self::Msl(e)
    }
}

impl From<SpirvError> for ComputeError {
    fn from(e: SpirvError) -> Self {
        Self::Spirv(e)
    }
}

impl From<super::compile_pool::CompilePoolError> for ComputeError {
    fn from(e: super::compile_pool::CompilePoolError) -> Self {
        Self::Pool(e)
    }
}

impl From<super::compile_pool::CompileJobError<ComputeError>> for ComputeError {
    fn from(e: super::compile_pool::CompileJobError<ComputeError>) -> Self {
        match e {
            super::compile_pool::CompileJobError::Job(e) => e,
            super::compile_pool::CompileJobError::Pool(e) => Self::Pool(e),
        }
    }
}

type SpirvResult<T> = Result<T, SpirvError>;

fn build_err<T>(r: Result<T, rspirv::dr::Error>) -> SpirvResult<T> {
    r.map_err(|e| SpirvError::Build(format!("{e:?}")))
}

/// Compile an MSL kernel to a SPIR-V compute module.
pub fn compile_kernel_to_spirv(kernel: &MslKernel) -> SpirvResult<Vec<u32>> {
    compile_kernel_to_spirv_with_constants(kernel, &FunctionConstantValues::new())
}

/// Compile an MSL kernel to a SPIR-V compute module with
/// function constants. A kernel identifier that is not a buffer
/// or the thread index resolves to a specialization constant
/// (`OpSpecConstant` with the SpecId from `constants`); the
/// value is applied at pipeline creation, not baked into the
/// module. An identifier with no constant is an error.
pub fn compile_kernel_to_spirv_with_constants(
    kernel: &MslKernel,
    constants: &FunctionConstantValues,
) -> SpirvResult<Vec<u32>> {
    let mut b = Builder::new();
    b.capability(spirv::Capability::Shader);
    b.memory_model(spirv::AddressingModel::Logical, spirv::MemoryModel::GLSL450);

    // All types up front: SPIR-V requires type declarations to
    // precede constants and global variables.
    let void = b.type_void();
    let float = b.type_float(32, None);
    let uint = b.type_int(32, 0);
    let uint3 = b.type_vector(uint, 3);
    let runtime_array = b.type_runtime_array(float);
    // The stride is required: without it the element size is
    // unspecified, and lavapipe treats every `out[gid]` as the
    // same address, so all threads write element 0.
    b.decorate(
        runtime_array,
        spirv::Decoration::ArrayStride,
        vec![Operand::LiteralBit32(4)],
    );
    let buffer_struct = b.type_struct(vec![runtime_array]);
    b.decorate(buffer_struct, spirv::Decoration::Block, vec![]);
    b.member_decorate(
        buffer_struct,
        0,
        spirv::Decoration::Offset,
        vec![Operand::LiteralBit32(0)],
    );
    let ptr_input_uint3 = b.type_pointer(None, spirv::StorageClass::Input, uint3);
    let ptr_buffer_struct =
        b.type_pointer(None, spirv::StorageClass::StorageBuffer, buffer_struct);
    let ptr_buffer_float =
        b.type_pointer(None, spirv::StorageClass::StorageBuffer, float);
    let fn_ty = b.type_function(void, vec![]);

    let global_id = b.variable(
        ptr_input_uint3,
        None,
        spirv::StorageClass::Input,
        None,
    );
    b.decorate(
        global_id,
        spirv::Decoration::BuiltIn,
        vec![Operand::BuiltIn(spirv::BuiltIn::GlobalInvocationId)],
    );

    let mut buffers = Vec::new();
    for (binding, buffer) in kernel.buffers.iter().enumerate() {
        let var = b.variable(
            ptr_buffer_struct,
            None,
            spirv::StorageClass::StorageBuffer,
            None,
        );
        b.decorate(
            var,
            spirv::Decoration::DescriptorSet,
            vec![Operand::LiteralBit32(0)],
        );
        b.decorate(
            var,
            spirv::Decoration::Binding,
            vec![Operand::LiteralBit32(binding as u32)],
        );
        buffers.push((buffer.name.clone(), var));
    }

    let main = build_err(b.begin_function(
        void,
        None,
        spirv::FunctionControl::empty(),
        fn_ty,
    ))?;
    let mut interface = vec![global_id];
    interface.extend(buffers.iter().map(|(_, var)| *var));
    b.entry_point(
        spirv::ExecutionModel::GLCompute,
        main,
        "main",
        &interface,
    );
    b.execution_mode(
        main,
        spirv::ExecutionMode::LocalSize,
        &[COMPUTE_LOCAL_SIZE, 1, 1],
    );
    build_err(b.begin_block(None))?;

    let mut compiler = KernelCompiler {
        b: &mut b,
        float,
        uint,
        uint3,
        ptr_buffer_float,
        buffers: &buffers,
        global_id,
        index_param: &kernel.index_param,
        constants,
        spec_consts: HashMap::new(),
        zero: 0,
        gid: 0,
    };
    compiler.init_gid()?;
    compiler.emit_assignment(&kernel.assignment)?;
    drop(compiler);
    build_err(b.ret())?;
    build_err(b.end_function())?;
    Ok(b.module().assemble())
}

/// Expression compiler for one compute module. It owns the
/// builder for the whole function body, so no other code touches
/// the builder while it lives.
struct KernelCompiler<'a> {
    b: &'a mut Builder,
    float: spirv::Word,
    uint: spirv::Word,
    uint3: spirv::Word,
    ptr_buffer_float: spirv::Word,
    buffers: &'a [(String, spirv::Word)],
    global_id: spirv::Word,
    index_param: &'a str,
    constants: &'a FunctionConstantValues,
    spec_consts: HashMap<String, spirv::Word>,
    zero: spirv::Word,
    gid: spirv::Word,
}

impl KernelCompiler<'_> {
    fn uconst(&mut self, value: u32) -> spirv::Word {
        self.b.constant_bit32(self.uint, value)
    }

    fn fconst(&mut self, value: f32) -> spirv::Word {
        self.b.constant_bit32(self.float, value.to_bits())
    }

    /// Load `gl_GlobalInvocationID.x` into `self.gid`.
    fn init_gid(&mut self) -> SpirvResult<()> {
        let gid3 = build_err(self.b.load(self.uint3, None, self.global_id, None, vec![]))?;
        self.gid = build_err(self.b.composite_extract(self.uint, None, gid3, vec![0]))?;
        self.zero = self.uconst(0);
        Ok(())
    }

    /// Emit the kernel assignment: compile the value, then store
    /// it into the target buffer at `gid`.
    fn emit_assignment(&mut self, assignment: &super::msl::KernelAssignment) -> SpirvResult<()> {
        let target_var = self
            .buffers
            .iter()
            .find(|(name, _)| name == &assignment.target_buffer)
            .map(|(_, var)| *var)
            .ok_or_else(|| SpirvError::UnknownName(assignment.target_buffer.clone()))?;
        let (value, _) = self.expr(&assignment.value)?;
        let ptr = build_err(self.b.access_chain(
            self.ptr_buffer_float,
            None,
            target_var,
            vec![self.zero, self.gid],
        ))?;
        build_err(self.b.store(ptr, value, None, vec![]))?;
        Ok(())
    }

    /// Load one element of a buffer at `gid`.
    fn load_element(&mut self, var: spirv::Word) -> SpirvResult<spirv::Word> {
        let ptr = build_err(self.b.access_chain(
            self.ptr_buffer_float,
            None,
            var,
            vec![self.zero, self.gid],
        ))?;
        build_err(self.b.load(self.float, None, ptr, None, vec![]))
    }

    /// Compile an expression to a scalar float value id.
    fn expr(&mut self, expr: &Expr) -> SpirvResult<(spirv::Word, ())> {
        match expr {
            Expr::Number(value) => Ok((self.fconst(*value), ())),
            Expr::Ident(name) => {
                if name == self.index_param {
                    // The thread index as a float.
                    let as_float = build_err(
                        self.b.convert_u_to_f(self.float, None, self.gid),
                    )?;
                    Ok((as_float, ()))
                } else if let Some((_, var)) =
                    self.buffers.iter().find(|(n, _)| n == name)
                {
                    let var = *var;
                    Ok((self.load_element(var)?, ()))
                } else if let Some((spec_id, default)) = self.constants.get(name) {
                    // A function constant: one OpSpecConstant per
                    // name, decorated with its SpecId. The
                    // pipeline applies the real value; the
                    // default is what the module carries.
                    if let Some(id) = self.spec_consts.get(name) {
                        return Ok((*id, ()));
                    }
                    let id = self
                        .b
                        .spec_constant_bit32(self.float, default.to_bits());
                    self.b.decorate(
                        id,
                        spirv::Decoration::SpecId,
                        vec![Operand::LiteralBit32(spec_id)],
                    );
                    self.spec_consts.insert(name.clone(), id);
                    Ok((id, ()))
                } else {
                    Err(SpirvError::UnknownName(name.clone()))
                }
            }
            Expr::Index(inner, index) => {
                let var = match inner.as_ref() {
                    Expr::Ident(name) => self
                        .buffers
                        .iter()
                        .find(|(n, _)| n == name)
                        .map(|(_, var)| *var)
                        .ok_or_else(|| SpirvError::UnknownName(name.clone()))?,
                    _ => {
                        return Err(SpirvError::Type(
                            "kernel indexes a buffer by name only".to_string(),
                        ))
                    }
                };
                // The common case is `a[gid]`: the index is the
                // thread index, already a uint. Any other index
                // is a float in the MSL subset, so convert it.
                let idx = match index.as_ref() {
                    Expr::Ident(name) if name == self.index_param => self.gid,
                    _ => {
                        let (f, _) = self.expr(index)?;
                        build_err(self.b.convert_f_to_u(self.uint, None, f))?
                    }
                };
                let ptr = build_err(self.b.access_chain(
                    self.ptr_buffer_float,
                    None,
                    var,
                    vec![self.zero, idx],
                ))?;
                let value =
                    build_err(self.b.load(self.float, None, ptr, None, vec![]))?;
                Ok((value, ()))
            }
            Expr::Member(_, _) | Expr::Constructor(_, _) | Expr::Sample(_, _) => {
                Err(SpirvError::Type(
                    "kernel expressions are scalar floats and buffer elements".to_string(),
                ))
            }
            Expr::Binary(op, left, right) => {
                let (l, _) = self.expr(left)?;
                let (r, _) = self.expr(right)?;
                let out = match op {
                    '+' => build_err(self.b.f_add(self.float, None, l, r))?,
                    '-' => build_err(self.b.f_sub(self.float, None, l, r))?,
                    '*' => build_err(self.b.f_mul(self.float, None, l, r))?,
                    '/' => build_err(self.b.f_div(self.float, None, l, r))?,
                    _ => {
                        return Err(SpirvError::Type(format!(
                            "unsupported operator {op}"
                        )))
                    }
                };
                Ok((out, ()))
            }
        }
    }
}

/// Run a kernel on the CPU for `count` threads. `inputs` maps
/// buffer names to their contents, in any order.
pub fn run_kernel_cpu(
    kernel: &MslKernel,
    inputs: &[(&str, &[f32])],
    count: usize,
) -> Result<Vec<f32>, ComputeError> {
    run_kernel_cpu_with_constants(kernel, inputs, count, &FunctionConstantValues::new())
}

/// Run a kernel on the CPU with function constants applied.
pub fn run_kernel_cpu_with_constants(
    kernel: &MslKernel,
    inputs: &[(&str, &[f32])],
    count: usize,
    constants: &FunctionConstantValues,
) -> Result<Vec<f32>, ComputeError> {
    let mut map = HashMap::new();
    for (name, data) in inputs {
        map.insert(name.to_string(), data.to_vec());
    }
    let values: HashMap<String, f32> = constants
        .values
        .iter()
        .map(|(name, (_, value))| (name.clone(), *value))
        .collect();
    Ok(kernel.run_with_constants(&map, count, &values)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::msl::MslKernel;
    use crate::spirv::validate_spirv;
    use rspirv::binary::Disassemble;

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
    fn add_kernel_compiles_to_a_valid_compute_module() {
        let kernel = MslKernel::parse(ADD_KERNEL).unwrap();
        let words = compile_kernel_to_spirv(&kernel).unwrap();
        validate_spirv(&words).unwrap();
        let module = rspirv::dr::load_words(&words).unwrap();
        let text = module.disassemble();
        assert!(text.contains("OpEntryPoint GLCompute"), "{text}");
        assert!(text.contains("GlobalInvocationId"), "{text}");
        assert!(text.contains("LocalSize 64 1 1"), "{text}");
        assert!(text.contains("DescriptorSet 0"), "{text}");
        assert!(text.contains("Binding 2"), "{text}");
    }

    #[test]
    fn square_kernel_compiles_to_a_valid_compute_module() {
        let kernel = MslKernel::parse(SQUARE_KERNEL).unwrap();
        let words = compile_kernel_to_spirv(&kernel).unwrap();
        validate_spirv(&words).unwrap();
        let module = rspirv::dr::load_words(&words).unwrap();
        assert!(module.disassemble().contains("OpEntryPoint GLCompute"));
    }

    #[test]
    fn cpu_add_matches_the_expected_values() {
        let kernel = MslKernel::parse(ADD_KERNEL).unwrap();
        let a = [1.0f32, 2.0, 3.0, 4.0];
        let b = [10.0f32, 20.0, 30.0, 40.0];
        let out = run_kernel_cpu(&kernel, &[("a", &a), ("b", &b)], 4).unwrap();
        assert_eq!(out, vec![11.0, 22.0, 33.0, 44.0]);
    }

    #[test]
    fn cpu_square_matches_the_expected_values() {
        let kernel = MslKernel::parse(SQUARE_KERNEL).unwrap();
        let a = [1.0f32, 2.0, 3.0, 4.0];
        let out = run_kernel_cpu(&kernel, &[("a", &a)], 4).unwrap();
        assert_eq!(out, vec![1.0, 4.0, 9.0, 16.0]);
    }

    const SCALE_KERNEL: &str = r#"
        kernel void scale(device const float *a [[buffer(0)]], device float *out [[buffer(1)]], uint gid [[thread_position_in_grid]]) {
            out[gid] = a[gid] * kScale;
        }
    "#;

    #[test]
    fn function_constant_scales_on_the_cpu() {
        let kernel = MslKernel::parse(SCALE_KERNEL).unwrap();
        let mut constants = FunctionConstantValues::new();
        constants.set_float("kScale", 0, 2.0);
        let a = [1.0f32, 2.0, 3.0, 4.0];
        let out =
            run_kernel_cpu_with_constants(&kernel, &[("a", &a)], 4, &constants).unwrap();
        assert_eq!(out, vec![2.0, 4.0, 6.0, 8.0]);
        constants.set_float("kScale", 0, 3.0);
        let out =
            run_kernel_cpu_with_constants(&kernel, &[("a", &a)], 4, &constants).unwrap();
        assert_eq!(out, vec![3.0, 6.0, 9.0, 12.0]);
    }

    #[test]
    fn function_constant_compiles_to_a_spec_constant() {
        let kernel = MslKernel::parse(SCALE_KERNEL).unwrap();
        let mut constants = FunctionConstantValues::new();
        constants.set_float("kScale", 0, 2.0);
        let words = compile_kernel_to_spirv_with_constants(&kernel, &constants).unwrap();
        validate_spirv(&words).unwrap();
        let module = rspirv::dr::load_words(&words).unwrap();
        let text = module.disassemble();
        assert!(text.contains("OpSpecConstant"), "{text}");
        assert!(text.contains("SpecId 0"), "{text}");
        // Without the constant, the same kernel is an error.
        assert!(compile_kernel_to_spirv(&kernel).is_err());
    }
}
