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

#[derive(Clone, Copy)]
enum OutSrc {
    Const(u8),
    Slot(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    AnalogScalar,
    AnalogSimd16,
    DigitalScalar,
    DigitalBitSliced128,
}

/// Owns the executable memory. No code pointer outlives this value.
pub struct Native {
    inputs: usize,
    out_sources: Vec<OutSrc>,
    /// 16-byte aligned backing storage (`num_slots * slot_bytes` bytes).
    storage: Vec<u128>,
    kernels: Vec<Kernel>,
    module: Option<JITModule>,
    bytes: usize,
    mode: Mode,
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

    /// Process 16 (analog) or 128 (pure-Boolean bit-sliced) independent
    /// assignments at once with 128-bit SIMD.
    pub fn compile_simd(plan: Circuit) -> Result<Self, String> {
        Self::lower(plan, true)
    }

    fn lower(plan: Circuit, vector: bool) -> Result<Self, String> {
        let digital = plan.is_pure_digital();
        let mode = match (digital, vector) {
            (false, false) => Mode::AnalogScalar,
            (false, true) => Mode::AnalogSimd16,
            (true, false) => Mode::DigitalScalar,
            (true, true) => Mode::DigitalBitSliced128,
        };
        let slot_bytes = if vector { 16usize } else { 1usize };

        const CHUNK: usize = 1024;
        let inputs = plan.inputs;
        let start = 16 + inputs;
        let total_logical = start + plan.ops.len();
        let num_chunks = plan.ops.len().div_ceil(CHUNK);

        // Liveness analysis across chunks: compute the last chunk index that reads
        // each logical slot (`usize::MAX` for outputs so they are never reused).
        let mut last_use_chunk = vec![0usize; total_logical];
        let mut read_cross_chunk = vec![false; total_logical];
        for (i, &op) in plan.ops.iter().enumerate() {
            let ci = i / CHUNK;
            let mut touch = |k: usize| {
                if k >= 16 {
                    if ci > last_use_chunk[k] {
                        last_use_chunk[k] = ci;
                    }
                    if k < start + ci * CHUNK {
                        read_cross_chunk[k] = true;
                    }
                }
            };
            match op {
                Bool(a) | Not(a) => touch(a),
                Max(a, b) | Sub(a, b) | Compare(a, b) => {
                    touch(a);
                    touch(b);
                }
            }
        }
        for &o in &plan.outputs {
            if o >= 16 {
                last_use_chunk[o] = usize::MAX;
                read_cross_chunk[o] = true;
            }
        }

        // Linear-scan memory slot compaction: inputs stay pinned at `0..inputs`;
        // cross-chunk op results share a compact pool of reusable slots so even
        // 33k-op circuits stay L1-cache resident.
        const NO_SLOT: usize = usize::MAX;
        let mut mem_slot = vec![NO_SLOT; total_logical];
        for i in 0..inputs {
            mem_slot[16 + i] = i;
        }
        let mut next_slot = inputs;
        let mut free_slots: Vec<usize> = Vec::new();
        let mut expires_at_chunk: Vec<Vec<usize>> = vec![Vec::new(); num_chunks];

        for ci in 0..num_chunks {
            let chunk_begin = ci * CHUNK;
            let chunk_end = (chunk_begin + CHUNK).min(plan.ops.len());
            for j in chunk_begin..chunk_end {
                let dest = start + j;
                if read_cross_chunk[dest] {
                    let s = free_slots.pop().unwrap_or_else(|| {
                        let id = next_slot;
                        next_slot += 1;
                        id
                    });
                    mem_slot[dest] = s;
                    let last = last_use_chunk[dest];
                    if last < num_chunks {
                        expires_at_chunk[last].push(s);
                    }
                }
            }
            for freed in expires_at_chunk[ci].drain(..) {
                free_slots.push(freed);
            }
        }

        let num_slots = next_slot.max(1);
        if num_slots > (i32::MAX as usize) / slot_bytes {
            return Err("signal storage exceeds address limit".into());
        }

        let out_sources: Vec<OutSrc> = plan
            .outputs
            .iter()
            .map(|&o| {
                if o < 16 {
                    OutSrc::Const(o as u8)
                } else {
                    OutSrc::Slot(mem_slot[o])
                }
            })
            .collect();

        let storage_u128s = (num_slots * slot_bytes).div_ceil(16).max(1);
        let storage = vec![0u128; storage_u128s];

        let jit = JITBuilder::with_flags(&[("opt_level", "speed")], default_libcall_names())
            .map_err(|e| e.to_string())?;
        let mut code = Self {
            inputs,
            out_sources,
            storage,
            kernels: Vec::with_capacity(num_chunks),
            module: Some(JITModule::new(jit)),
            bytes: 0,
            mode,
        };
        let module = code.module.as_mut().unwrap();
        let mut ctx = module.make_context();
        let mut fctx = FunctionBuilderContext::new();
        let mut ids = Vec::with_capacity(num_chunks);
        let mut values: FxHashMap<usize, cranelift_codegen::ir::Value> =
            FxHashMap::with_capacity_and_hasher(CHUNK * 2, FxBuildHasher);

        for (ci, ops) in plan.ops.chunks(CHUNK).enumerate() {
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
            values.clear();

            match mode {
                Mode::AnalogScalar => {
                    let zero = f.ins().iconst(types::I32, 0);
                    let full = f.ins().iconst(types::I32, 15);
                    for (j, &op) in ops.iter().enumerate() {
                        let dest = start + ci * CHUNK + j;
                        let mut load = |k: usize| {
                            *values.entry(k).or_insert_with(|| {
                                if k < 16 {
                                    f.ins().iconst(types::I32, k as i64)
                                } else {
                                    let off = mem_slot[k] as i32;
                                    f.ins().uload8(types::I32, MemFlags::new(), ptr, off)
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
                                let v = f.ins().isub(a, b);
                                f.ins().smax(v, zero)
                            }
                            Compare(x, y) => {
                                let (a, b) = (load(x), load(y));
                                let ok = f.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, a, b);
                                f.ins().select(ok, a, zero)
                            }
                            Bool(x) | Not(x) => {
                                let a = load(x);
                                let cond = if matches!(op, Bool(_)) {
                                    IntCC::NotEqual
                                } else {
                                    IntCC::Equal
                                };
                                let ok = f.ins().icmp(cond, a, zero);
                                f.ins().select(ok, full, zero)
                            }
                        };
                        values.insert(dest, val);
                        let ms = mem_slot[dest];
                        if ms != NO_SLOT {
                            f.ins().istore8(MemFlags::new(), val, ptr, ms as i32);
                        }
                    }
                }
                Mode::AnalogSimd16 => {
                    let z8 = f.ins().iconst(types::I8, 0);
                    let zero = f.ins().splat(types::I8X16, z8);
                    let f8 = f.ins().iconst(types::I8, 15);
                    let full = f.ins().splat(types::I8X16, f8);
                    for (j, &op) in ops.iter().enumerate() {
                        let dest = start + ci * CHUNK + j;
                        let mut load = |k: usize| {
                            *values.entry(k).or_insert_with(|| {
                                if k < 16 {
                                    let byte = f.ins().iconst(types::I8, k as i64);
                                    f.ins().splat(types::I8X16, byte)
                                } else {
                                    let off = (mem_slot[k] * 16) as i32;
                                    f.ins().load(types::I8X16, MemFlags::new(), ptr, off)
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
                                f.ins().usub_sat(a, b)
                            }
                            Compare(x, y) => {
                                let (a, b) = (load(x), load(y));
                                let ok = f.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, a, b);
                                f.ins().band(ok, a)
                            }
                            Bool(x) | Not(x) => {
                                let a = load(x);
                                let cond = if matches!(op, Bool(_)) {
                                    IntCC::NotEqual
                                } else {
                                    IntCC::Equal
                                };
                                let ok = f.ins().icmp(cond, a, zero);
                                f.ins().band(ok, full)
                            }
                        };
                        values.insert(dest, val);
                        let ms = mem_slot[dest];
                        if ms != NO_SLOT {
                            f.ins()
                                .store(MemFlags::new(), val, ptr, (ms * 16) as i32);
                        }
                    }
                }
                Mode::DigitalScalar => {
                    let zero = f.ins().iconst(types::I32, 0);
                    let one = f.ins().iconst(types::I32, 1);
                    for (j, &op) in ops.iter().enumerate() {
                        let dest = start + ci * CHUNK + j;
                        let mut load = |k: usize| {
                            *values.entry(k).or_insert_with(|| {
                                if k == 0 {
                                    zero
                                } else if k < 16 {
                                    one
                                } else {
                                    let off = mem_slot[k] as i32;
                                    f.ins().uload8(types::I32, MemFlags::new(), ptr, off)
                                }
                            })
                        };
                        let val = match op {
                            Max(x, y) => {
                                let (a, b) = (load(x), load(y));
                                f.ins().bor(a, b)
                            }
                            Sub(x, y) => {
                                let (a, b) = (load(x), load(y));
                                f.ins().band_not(a, b)
                            }
                            Compare(x, _) | Bool(x) => load(x),
                            Not(x) => {
                                let a = load(x);
                                f.ins().bxor_imm(a, 1)
                            }
                        };
                        values.insert(dest, val);
                        let ms = mem_slot[dest];
                        if ms != NO_SLOT {
                            f.ins().istore8(MemFlags::new(), val, ptr, ms as i32);
                        }
                    }
                }
                Mode::DigitalBitSliced128 => {
                    let z64 = f.ins().iconst(types::I64, 0);
                    let zero = f.ins().splat(types::I64X2, z64);
                    let ones64 = f.ins().iconst(types::I64, -1);
                    let ones = f.ins().splat(types::I64X2, ones64);
                    for (j, &op) in ops.iter().enumerate() {
                        let dest = start + ci * CHUNK + j;
                        let mut load = |k: usize| {
                            *values.entry(k).or_insert_with(|| {
                                if k == 0 {
                                    zero
                                } else if k < 16 {
                                    ones
                                } else {
                                    let off = (mem_slot[k] * 16) as i32;
                                    f.ins().load(types::I64X2, MemFlags::new(), ptr, off)
                                }
                            })
                        };
                        let val = match op {
                            Max(x, y) => {
                                let (a, b) = (load(x), load(y));
                                f.ins().bor(a, b)
                            }
                            Sub(x, y) => {
                                let (a, b) = (load(x), load(y));
                                f.ins().band_not(a, b)
                            }
                            Compare(x, _) | Bool(x) => load(x),
                            Not(x) => {
                                let a = load(x);
                                f.ins().bnot(a)
                            }
                        };
                        values.insert(dest, val);
                        let ms = mem_slot[dest];
                        if ms != NO_SLOT {
                            f.ins()
                                .store(MemFlags::new(), val, ptr, (ms * 16) as i32);
                        }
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

    #[inline]
    fn bytes_mut(&mut self) -> &mut [u8] {
        let len = self.storage.len() * 16;
        // SAFETY: `self.storage` is owned `Vec<u128>`, valid for `len` initialized bytes.
        unsafe { std::slice::from_raw_parts_mut(self.storage.as_mut_ptr().cast::<u8>(), len) }
    }

    #[inline]
    fn bytes_ref(&self) -> &[u8] {
        let len = self.storage.len() * 16;
        // SAFETY: `self.storage` is owned `Vec<u128>`, valid for `len` initialized bytes.
        unsafe { std::slice::from_raw_parts(self.storage.as_ptr().cast::<u8>(), len) }
    }

    /// Run the compiled probes once for this complete lever assignment.
    pub fn evaluate(&mut self, values: &[bool], out: &mut [u8]) -> Result<(), String> {
        if self.inputs != values.len() || self.out_sources.len() != out.len() {
            return Err("wrong batch dimensions".into());
        }
        match self.mode {
            Mode::AnalogScalar => {
                let buf = self.bytes_mut();
                for (i, &b) in values.iter().enumerate() {
                    buf[i] = u8::from(b) * 15;
                }
                self.execute();
                let buf = self.bytes_ref();
                for (v, &src) in out.iter_mut().zip(&self.out_sources) {
                    *v = match src {
                        OutSrc::Const(c) => c,
                        OutSrc::Slot(s) => buf[s],
                    };
                }
                Ok(())
            }
            Mode::DigitalScalar => {
                let buf = self.bytes_mut();
                for (i, &b) in values.iter().enumerate() {
                    buf[i] = u8::from(b);
                }
                self.execute();
                let buf = self.bytes_ref();
                for (v, &src) in out.iter_mut().zip(&self.out_sources) {
                    *v = match src {
                        OutSrc::Const(c) => c,
                        OutSrc::Slot(s) => buf[s] * 15,
                    };
                }
                Ok(())
            }
            _ => self.evaluate_many(1, values, out),
        }
    }

    /// Zero-copy evaluation path for `Clocked::phase`: loads external `data`
    /// plus `held` latch bits directly into input slots, executes kernels, and
    /// splits outputs directly into `out` (probes) and `state` (latches).
    pub(crate) fn eval_clocked_phase(
        &mut self,
        data: &[bool],
        held: &[usize],
        state: &mut [bool],
        out: &mut [u8],
    ) -> Result<(), String> {
        let probes = out.len();
        debug_assert_eq!(self.inputs, data.len() + held.len());
        debug_assert_eq!(self.out_sources.len(), probes + state.len());
        match self.mode {
            Mode::AnalogScalar => {
                let buf = self.bytes_mut();
                let n = data.len();
                for (i, &b) in data.iter().enumerate() {
                    buf[i] = u8::from(b) * 15;
                }
                for (k, &idx) in held.iter().enumerate() {
                    buf[n + k] = u8::from(state[idx]) * 15;
                }
                self.execute();
                let buf = self.bytes_ref();
                for (v, &src) in out.iter_mut().zip(&self.out_sources[..probes]) {
                    *v = match src {
                        OutSrc::Const(c) => c,
                        OutSrc::Slot(s) => buf[s],
                    };
                }
                for (st, &src) in state.iter_mut().zip(&self.out_sources[probes..]) {
                    *st = match src {
                        OutSrc::Const(c) => c != 0,
                        OutSrc::Slot(s) => buf[s] != 0,
                    };
                }
                Ok(())
            }
            Mode::DigitalScalar => {
                let buf = self.bytes_mut();
                let n = data.len();
                for (i, &b) in data.iter().enumerate() {
                    buf[i] = u8::from(b);
                }
                for (k, &idx) in held.iter().enumerate() {
                    buf[n + k] = u8::from(state[idx]);
                }
                self.execute();
                let buf = self.bytes_ref();
                for (v, &src) in out.iter_mut().zip(&self.out_sources[..probes]) {
                    *v = match src {
                        OutSrc::Const(c) => c,
                        OutSrc::Slot(s) => buf[s] * 15,
                    };
                }
                for (st, &src) in state.iter_mut().zip(&self.out_sources[probes..]) {
                    *st = match src {
                        OutSrc::Const(c) => c != 0,
                        OutSrc::Slot(s) => buf[s] != 0,
                    };
                }
                Ok(())
            }
            _ => unreachable!("Clocked compiles scalar phases"),
        }
    }

    /// Evaluate a flat row-major batch. Partial vectors only return valid lanes.
    pub fn evaluate_many(
        &mut self,
        rows: usize,
        values: &[bool],
        out: &mut [u8],
    ) -> Result<(), String> {
        let width = self.inputs;
        let probes = self.out_sources.len();
        if rows.checked_mul(width) != Some(values.len())
            || rows.checked_mul(probes) != Some(out.len())
        {
            return Err("wrong batch dimensions".into());
        }
        match self.mode {
            Mode::AnalogScalar => {
                for row in 0..rows {
                    let vbase = row * width;
                    let obase = row * probes;
                    let buf = self.bytes_mut();
                    for (i, &b) in values[vbase..vbase + width].iter().enumerate() {
                        buf[i] = u8::from(b) * 15;
                    }
                    self.execute();
                    let buf = self.bytes_ref();
                    for (v, &src) in out[obase..obase + probes]
                        .iter_mut()
                        .zip(&self.out_sources)
                    {
                        *v = match src {
                            OutSrc::Const(c) => c,
                            OutSrc::Slot(s) => buf[s],
                        };
                    }
                }
            }
            Mode::DigitalScalar => {
                for row in 0..rows {
                    let vbase = row * width;
                    let obase = row * probes;
                    let buf = self.bytes_mut();
                    for (i, &b) in values[vbase..vbase + width].iter().enumerate() {
                        buf[i] = u8::from(b);
                    }
                    self.execute();
                    let buf = self.bytes_ref();
                    for (v, &src) in out[obase..obase + probes]
                        .iter_mut()
                        .zip(&self.out_sources)
                    {
                        *v = match src {
                            OutSrc::Const(c) => c,
                            OutSrc::Slot(s) => buf[s] * 15,
                        };
                    }
                }
            }
            Mode::AnalogSimd16 => {
                for first in (0..rows).step_by(16) {
                    let used = 16.min(rows - first);
                    {
                        let buf = self.bytes_mut();
                        for i in 0..width {
                            let dst = &mut buf[i * 16..i * 16 + used];
                            for j in 0..used {
                                dst[j] = u8::from(values[(first + j) * width + i]) * 15;
                            }
                        }
                    }
                    self.execute();
                    let buf = self.bytes_ref();
                    let out_base = first * probes;
                    for (p, &src) in self.out_sources.iter().enumerate() {
                        match src {
                            OutSrc::Const(c) => {
                                for j in 0..used {
                                    out[out_base + j * probes + p] = c;
                                }
                            }
                            OutSrc::Slot(s) => {
                                let lane = &buf[s * 16..s * 16 + used];
                                for j in 0..used {
                                    out[out_base + j * probes + p] = lane[j];
                                }
                            }
                        }
                    }
                }
            }
            Mode::DigitalBitSliced128 => {
                for first in (0..rows).step_by(128) {
                    let used = 128.min(rows - first);
                    self.storage[..width].fill(0);
                    for j in 0..used {
                        let bit = 1u128 << j;
                        let base = (first + j) * width;
                        for (i, &b) in values[base..base + width].iter().enumerate() {
                            if b {
                                self.storage[i] |= bit;
                            }
                        }
                    }
                    self.execute();
                    let out_base = first * probes;
                    for (p, &src) in self.out_sources.iter().enumerate() {
                        match src {
                            OutSrc::Const(c) => {
                                for j in 0..used {
                                    out[out_base + j * probes + p] = c;
                                }
                            }
                            OutSrc::Slot(s) => {
                                let word = self.storage[s];
                                for j in 0..used {
                                    out[out_base + j * probes + p] =
                                        15 * (((word >> j) & 1) as u8);
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[inline]
    fn execute(&mut self) {
        let ptr = self.storage.as_mut_ptr().cast::<u8>();
        for &k in &self.kernels {
            // SAFETY: every compacted slot has `slot_bytes` bytes in `self.storage`,
            // aligned to 16 bytes. All generated loads/stores target valid slots.
            unsafe { k(ptr) }
        }
    }
}
