//! Runtime code generation. Only integer signal operations reach Cranelift.
//! No labels, addresses or machine instructions are accepted from the board.
use super::*;
use cranelift_codegen::ir::{
    condcodes::IntCC, types, AbiParam, InstBuilder, MemFlags, UserFuncName,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{default_libcall_names, Module};

type Kernel = unsafe extern "C" fn(*mut u8);
/// Owns the executable memory. No code pointer outlives this value.
pub struct Native {
    plan: Circuit,
    kernels: Vec<Kernel>,
    module: Option<JITModule>,
    bytes: usize,
    lanes: usize,
}
impl Drop for Native {
    fn drop(&mut self) {
        // SAFETY: kernels are private, synchronous, and evaluation holds an
        // exclusive borrow. No external references or outstanding calls exist.
        if let Some(m) = self.module.take() {
            unsafe { m.free_memory() }
        }
    }
}
impl Native {
    /// Lower a signal program to bounded straight-line kernels for the host CPU.
    pub fn compile(plan: Circuit) -> Result<Self, String> {
        Self::lower(plan, false)
    }
    /// Process 16 independent assignments at once with 128-bit SIMD.
    pub fn compile_simd(plan: Circuit) -> Result<Self, String> {
        Self::lower(plan, true)
    }
    fn lower(mut plan: Circuit, vector: bool) -> Result<Self, String> {
        let lanes = if vector { 16 } else { 1 };
        if plan.data.len() > i32::MAX as usize / lanes {
            return Err("signal storage exceeds address limit".into());
        }
        let slots = plan.data.len();
        plan.data.resize(slots * lanes, 0);
        for (k, chunk) in plan.data.chunks_mut(lanes).take(16).enumerate() {
            chunk.fill(k as u8);
        }
        let jit = JITBuilder::with_flags(&[("opt_level", "speed")], default_libcall_names())
            .map_err(|e| e.to_string())?;
        let mut code = Self {
            plan,
            kernels: vec![],
            module: Some(JITModule::new(jit)),
            bytes: 0,
            lanes,
        };
        let module = code.module.as_mut().unwrap();
        let mut ctx = module.make_context();
        let mut fctx = FunctionBuilderContext::new();
        let mut ids = vec![];
        const CHUNK: usize = 512;
        let mut live = vec![false; slots];
        let start = 16 + code.plan.inputs;
        for (i, &op) in code.plan.ops.iter().enumerate() {
            let mut cross = |k| {
                if k < start + (i / CHUNK) * CHUNK {
                    live[k] = true;
                }
            };
            match op {
                Bool(k) | Not(k) => cross(k),
                Max(a, b) | Sub(a, b) | Compare(a, b) => {
                    cross(a);
                    cross(b)
                }
            }
        }
        for &o in &code.plan.outputs {
            live[o] = true
        }
        for (i, ops) in code.plan.ops.chunks(CHUNK).enumerate() {
            ctx.func.signature = module.make_signature();
            ctx.func
                .signature
                .params
                .push(AbiParam::new(module.target_config().pointer_type()));
            let id = module
                .declare_anonymous_function(&ctx.func.signature)
                .map_err(|e| e.to_string())?;
            ctx.func.name = UserFuncName::user(0, id.as_u32());
            let mut f = FunctionBuilder::new(&mut ctx.func, &mut fctx);
            let block = f.create_block();
            f.append_block_params_for_function_params(block);
            f.switch_to_block(block);
            let ptr = f.block_params(block)[0];
            let constant = |f: &mut FunctionBuilder<'_>, n: i64| {
                if vector {
                    let byte = f.ins().iconst(types::I8, n);
                    f.ins().splat(types::I8X16, byte)
                } else {
                    f.ins().iconst(types::I32, n)
                }
            };
            let zero = constant(&mut f, 0);
            let full = constant(&mut f, 15);
            let mut values = HashMap::new();
            for (j, &op) in ops.iter().enumerate() {
                let dest = start + i * CHUNK + j;
                let mut load = |k: usize| {
                    assert!(k < dest);
                    *values.entry(k).or_insert_with(|| {
                        if k < 16 {
                            constant(&mut f, k as i64)
                        } else if vector {
                            f.ins()
                                .load(types::I8X16, MemFlags::new(), ptr, (k * lanes) as i32)
                        } else {
                            f.ins().uload8(types::I32, MemFlags::new(), ptr, k as i32)
                        }
                    })
                };
                let val = match op {
                    Max(x, y) => {
                        let (a, b) = (load(x), load(y));
                        f.ins().umax(a, b)
                    }
                    Sub(x, y) => {
                        let (a, b) = (load(x), load(y));
                        if vector {
                            f.ins().usub_sat(a, b)
                        } else {
                            let v = f.ins().isub(a, b);
                            f.ins().smax(v, zero)
                        }
                    }
                    Compare(x, y) => {
                        let (a, b) = (load(x), load(y));
                        let ok = f.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, a, b);
                        if vector {
                            f.ins().band(ok, a)
                        } else {
                            f.ins().select(ok, a, zero)
                        }
                    }
                    Bool(x) | Not(x) => {
                        let a = load(x);
                        let cond = if matches!(op, Bool(_)) {
                            IntCC::NotEqual
                        } else {
                            IntCC::Equal
                        };
                        let ok = f.ins().icmp(cond, a, zero);
                        if vector {
                            f.ins().band(ok, full)
                        } else {
                            f.ins().select(ok, full, zero)
                        }
                    }
                };
                values.insert(dest, val);
                if live[dest] {
                    if vector {
                        f.ins()
                            .store(MemFlags::new(), val, ptr, (dest * lanes) as i32);
                    } else {
                        f.ins().istore8(MemFlags::new(), val, ptr, dest as i32);
                    }
                }
            }
            f.ins().return_(&[]);
            f.seal_all_blocks();
            f.finalize();
            module
                .define_function(id, &mut ctx)
                .map_err(|e| e.to_string())?;
            code.bytes += ctx.compiled_code().unwrap().code_buffer().len();
            module.clear_context(&mut ctx);
            ids.push(id);
        }
        module.finalize_definitions().map_err(|e| e.to_string())?;
        for id in ids {
            let ptr = module.get_finalized_function(id);
            // SAFETY: a local function with the native ABI, one pointer argument,
            // no return, finalized in this same module.
            code.kernels
                .push(unsafe { std::mem::transmute::<*const u8, Kernel>(ptr) });
        }
        Ok(code)
    }
    /// Size of the generated instructions, excluding allocation padding.
    pub fn code_bytes(&self) -> usize {
        self.bytes
    }
    /// Run the compiled probes once for this complete lever assignment.
    pub fn evaluate(&mut self, values: &[bool], out: &mut [u8]) -> Result<(), String> {
        self.evaluate_many(1, values, out)
    }
    /// Evaluate a flat row-major batch. Partial vectors only return valid lanes.
    pub fn evaluate_many(
        &mut self,
        rows: usize,
        values: &[bool],
        out: &mut [u8],
    ) -> Result<(), String> {
        let width = self.plan.inputs;
        let probes = self.plan.outputs.len();
        if rows.checked_mul(width) != Some(values.len())
            || rows.checked_mul(probes) != Some(out.len())
        {
            return Err("wrong batch dimensions".into());
        }
        let lanes = self.lanes;
        for first in (0..rows).step_by(lanes) {
            let used = lanes.min(rows - first);
            for j in 0..used {
                let base = (first + j) * width;
                for (i, &b) in values[base..base + width].iter().enumerate() {
                    self.plan.data[(16 + i) * lanes + j] = u8::from(b) * 15;
                }
            }
            self.execute();
            for j in 0..used {
                let base = (first + j) * probes;
                for (v, &k) in out[base..base + probes].iter_mut().zip(&self.plan.outputs) {
                    *v = self.plan.data[k * lanes + j];
                }
            }
        }
        Ok(())
    }
    fn execute(&mut self) {
        for k in &self.kernels {
            // SAFETY: every slot has exactly lanes bytes in this private buffer.
            // The fixed loads and stores are the same width, at slot * lanes.
            unsafe { k(self.plan.data.as_mut_ptr()) }
        }
    }
}
