//! Compile stable signal strengths on fixed redstone circuits. Clocked plans
//! retain their own register state. No live simulation state is mutated.
//! Recompile after editing the world.
mod clocked;
pub use clocked::{ClockedPhasePlan, ClockedPlan};
#[cfg(feature = "native")]
pub use clocked::Clocked;
mod error;
pub use error::CompileError;
#[cfg(feature = "gpu")]
mod gpu;
#[cfg(feature = "gpu")]
mod gpu_tick_graph;
#[cfg(feature = "gpu")]
pub use gpu::{Gpu, GpuClocked, GpuContext};
#[cfg(feature = "gpu")]
pub use gpu_tick_graph::{GpuTickGraph, GpuTickMode};
#[cfg(feature = "native")]
mod hybrid;
#[cfg(all(test, feature = "native"))]
mod kernel_tests;
#[cfg(feature = "native")]
mod native;
#[cfg(feature = "native")]
mod native_tick_graph;
mod trace;
pub mod tick_graph;
pub mod wgsl;
#[cfg(feature = "native")]
pub use hybrid::{HybridStats, HybridStepOutcome, HybridTickGraph, NATIVE_JIT_NODE_THRESHOLD};
#[cfg(feature = "native")]
pub use native::Native;
#[cfg(feature = "native")]
pub use native_tick_graph::NativeTickGraph;
pub use tick_graph::{
    ActivityReport, GateRef, SyncStateCache, TickEdge, TickGraph, TickGraphStats, TickNode,
    TickNodeKind,
};
pub use wgsl::{WgslKernel, WgslMode, WgslProgram};

use mc_tick::{Pos, Simulation};
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};

/// Fast zero-dependency Fx-style 64-bit hasher for `Pos` and `Op` tables.
#[derive(Default)]
pub(crate) struct FxHasher(u64);

impl Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        let mut h = self.0;
        let (chunks, rem) = bytes.as_chunks::<8>();
        for &c in chunks {
            let w = u64::from_ne_bytes(c);
            h = (h.rotate_left(5) ^ w).wrapping_mul(K);
        }
        if !rem.is_empty() {
            let mut tail = 0u64;
            for (i, &b) in rem.iter().enumerate() {
                tail |= u64::from(b) << (i * 8);
            }
            h = (h.rotate_left(5) ^ tail).wrapping_mul(K);
        }
        self.0 = h;
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.write_u32(i as u32);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.0 = (self.0.rotate_left(5) ^ (i as u64)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct FxBuildHasher;

impl BuildHasher for FxBuildHasher {
    type Hasher = FxHasher;

    #[inline]
    fn build_hasher(&self) -> FxHasher {
        FxHasher(0)
    }
}

pub(crate) type FxHashMap<K, V> = HashMap<K, V, FxBuildHasher>;
pub(crate) type FxHashSet<K> = std::collections::HashSet<K, FxBuildHasher>;

/// Private copy of the settled geometry. Can be compiled outside a workspace lock.
pub struct Snapshot {
    world: mc_tick::World,
    registry: mc_tick::StateRegistry,
}
impl Snapshot {
    /// Copy the topology only. A live tick scheduler is never transferred, so nothing may be
    /// about to switch; comparators changing strength while they stay on are fine.
    pub fn capture(sim: &Simulation) -> Result<Self, CompileError> {
        if !sim.is_settled() {
            return Err(CompileError::NotQuiescent);
        }
        if !sim.minecarts().is_empty()
            || !sim.entity_bodies().is_empty()
            || !sim.item_entities().is_empty()
        {
            return Err(CompileError::DynamicEntities);
        }
        Ok(Self {
            world: sim.world().clone(),
            registry: sim.registry().clone(),
        })
    }
    /// Trace a fixed selection of lever inputs and output probes.
    pub fn compile(self, inputs: &[Pos], probes: &[Pos]) -> Result<Circuit, CompileError> {
        trace::compile(self, inputs, probes).map_err(CompileError::from)
    }
    /// Trace both clock levels into a backend-neutral [`ClockedPlan`] (usable
    /// by both CPU [`Clocked`] and GPU [`GpuClocked`] backends).
    pub fn compile_clocked_plan(
        self,
        inputs: &[Pos],
        clock: Pos,
        probes: &[Pos],
    ) -> Result<ClockedPlan, CompileError> {
        trace::clocked_plan(self, inputs, clock, probes).map_err(CompileError::from)
    }
}

/// Slot index inside a compiled [`Circuit`] signal program:
/// - `0..16`: constant redstone strengths `0..=15`
/// - `16..(16 + inputs)`: external lever inputs (`0` or `15`)
/// - `(16 + inputs)..`: outputs of each [`IrOp`] in topological order
pub type SlotId = usize;

/// Primitive branchless integer redstone operation in the compiled IR.
#[derive(Clone, Copy, Hash, Eq, PartialEq, Debug)]
pub enum IrOp {
    /// `max(a, b)` (logical OR for digital `{0, 15}` signals).
    Max(SlotId, SlotId),
    /// Saturating subtraction `a.saturating_sub(b)` (`a & !b` for digital signals).
    Sub(SlotId, SlotId),
    /// Comparator compare mode: `if a >= b { a } else { 0 }`.
    Compare(SlotId, SlotId),
    /// Boolean restoration (repeater / lamp threshold): `if a != 0 { 15 } else { 0 }`.
    Bool(SlotId),
    /// Redstone torch inverter: `if a == 0 { 15 } else { 0 }`.
    Not(SlotId),
}

type Id = SlotId;
type Op = IrOp;
use IrOp::*;

impl Op {
    fn eval(self, data: &[u8]) -> u8 {
        match self {
            Max(a, b) => data[a].max(data[b]),
            Sub(a, b) => data[a].saturating_sub(data[b]),
            Compare(a, b) => {
                if data[a] >= data[b] {
                    data[a]
                } else {
                    0
                }
            }
            Bool(a) => 15 * u8::from(data[a] != 0),
            Not(a) => 15 * u8::from(data[a] == 0),
        }
    }
}

/// Constants 0..15 have the same slot as their value. Levers come next.
#[derive(Default)]
struct Builder {
    ops: Vec<Op>,
    /// Memoized per-op `digital` flag (avoids exponential DAG traversal).
    is_digital: Vec<bool>,
    /// Memoized per-op `can_fold_bool` flag (avoids exponential DAG traversal).
    foldable_bool: Vec<bool>,
    /// Memoized `fold_bool(id) -> folded_id` map.
    folded_bool: FxHashMap<Id, Id>,
    seen: FxHashMap<Op, Id>,
    inputs: usize,
}
impl Builder {
    #[cfg(test)]
    pub(crate) fn new_for_test(inputs: usize) -> Self {
        Self {
            inputs,
            ..Default::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn finish_for_test(self, outputs: Vec<SlotId>) -> Circuit {
        let mut data: Vec<u8> = (0..16).collect();
        data.resize(16 + self.inputs + self.ops.len(), 0);
        let mut c = Circuit {
            inputs: self.inputs,
            ops: self.ops,
            outputs,
            data,
        };
        c.compact_dce();
        c
    }

    #[inline]
    fn digital(&self, i: Id) -> bool {
        if i == 0 || i == 15 {
            return true;
        }
        if i < 16 {
            return false;
        }
        let base = 16 + self.inputs;
        if i < base {
            return true;
        }
        self.is_digital[i - base]
    }

    /// Whether `Bool(i)` can be pushed inside `i` without introducing extra analog ops
    /// (collapsing wire attenuation `Sub(digital, <15)` inside `Max` trees to pure Boolean ops).
    #[inline]
    fn can_fold_bool(&self, i: Id) -> bool {
        if i < 16 + self.inputs {
            return true;
        }
        self.foldable_bool[i - 16 - self.inputs]
    }

    fn fold_bool(&mut self, i: Id) -> Id {
        if self.digital(i) {
            return i;
        }
        if i < 16 {
            return if i == 0 { 0 } else { 15 };
        }
        if let Some(&cached) = self.folded_bool.get(&i) {
            return cached;
        }
        let res = match self.ops[i - 16 - self.inputs] {
            Sub(x, c) if c < 15 && self.digital(x) => x,
            Max(a, b) => {
                let fa = self.fold_bool(a);
                let fb = self.fold_bool(b);
                self.emit(Max(fa, fb))
            }
            _ => unreachable!(),
        };
        self.folded_bool.insert(i, res);
        res
    }

    fn emit(&mut self, op: Op) -> Id {
        let op = match op {
            Max(a, b) if a == b || b == 0 || a == 15 => return a,
            Max(a, b) if a == 0 || b == 15 => return b,
            Max(a, b) if a < 16 && b < 16 => return a.max(b),
            Max(a, b) if a > b => Max(b, a),
            Sub(a, b) if a == b || a == 0 || b == 15 => return 0,
            Sub(a, 0) => return a,
            Sub(a, b) if a < 16 && b < 16 => return a.saturating_sub(b),
            Compare(a, b) if a == b || b == 0 || a == 15 || self.digital(a) => return a,
            Compare(a, b) if a < 16 && b < 16 => return if a >= b { a } else { 0 },
            Bool(a) if self.digital(a) => return a,
            Bool(a) if a < 16 => return 15,
            Bool(a) if self.can_fold_bool(a) => return self.fold_bool(a),
            Not(a) if a < 16 => return if a == 0 { 15 } else { 0 },
            Not(a) if a >= 16 + self.inputs => {
                if self.can_fold_bool(a) && !self.digital(a) {
                    let folded = self.fold_bool(a);
                    return self.emit(Not(folded));
                }
                match self.ops[a - 16 - self.inputs] {
                    Not(x) => return self.emit(Bool(x)),
                    Bool(x) => return self.emit(Not(x)),
                    _ => op,
                }
            }
            Bool(a) if a >= 16 + self.inputs => match self.ops[a - 16 - self.inputs] {
                Not(x) => return self.emit(Not(x)),
                Bool(x) => return self.emit(Bool(x)),
                _ => op,
            },
            _ => op,
        };
        if let Some(id) = self.seen.get(&op) {
            return *id;
        }
        let dig = match op {
            Bool(_) | Not(_) => true,
            Max(a, b) | Sub(a, b) | Compare(a, b) => self.digital(a) && self.digital(b),
        };
        let fold = dig
            || match op {
                Sub(x, c) if c < 15 && self.digital(x) => true,
                Max(a, b) => self.can_fold_bool(a) && self.can_fold_bool(b),
                _ => false,
            };
        let id = 16 + self.inputs + self.ops.len();
        self.ops.push(op);
        self.is_digital.push(dig);
        self.foldable_bool.push(fold);
        self.seen.insert(op, id);
        id
    }
}

/// A compact, reusable signal program. Outputs are strengths, 0 through 15.
#[derive(Clone)]
pub struct Circuit {
    inputs: usize,
    ops: Vec<Op>,
    outputs: Vec<Id>,
    data: Vec<u8>,
}
impl Circuit {
    /// Compile the logic feeding the requested probes. All levers must be declared.
    /// Unsupported components, locking and cycles fail closed. Use mc-tick for
    /// stateful machines, transient behavior, timing and world updates.
    pub fn compile(sim: &Simulation, inputs: &[Pos], probes: &[Pos]) -> Result<Self, CompileError> {
        Snapshot::capture(sim)?.compile(inputs, probes)
    }
    /// Number of external lever inputs.
    pub fn inputs(&self) -> usize {
        self.inputs
    }
    /// Output probe slot references (each in `0..16 + inputs + ops.len()`).
    pub fn outputs(&self) -> &[SlotId] {
        &self.outputs
    }
    /// Read-only view of the lowered, CSE/DCE-compacted IR operations.
    pub fn ops(&self) -> &[IrOp] {
        &self.ops
    }
    /// Number of primitive operations after propagation and deduplication.
    pub fn operations(&self) -> usize {
        self.ops.len()
    }
    /// Lower this circuit to portable WGSL compute shader stage(s).
    pub fn to_wgsl(&self) -> WgslProgram {
        WgslProgram::lower(self)
    }

    /// Return a new [`Circuit`] with every output probe projected to Boolean
    /// `{0, 15}` (`Bool(output)`), folding away trailing dust attenuation and
    /// dead analog ops. Unlocking `is_pure_digital() == true` enables 128-wide
    /// bit-sliced execution on both CPU SIMD ([`Native`]) and GPU ([`Gpu`]).
    pub fn into_boolean_outputs(&self) -> Self {
        let base = 16 + self.inputs;
        let mut ir = Builder {
            inputs: self.inputs,
            ..Default::default()
        };
        let mut map = Vec::with_capacity(base + self.ops.len());
        for i in 0..base {
            map.push(i);
        }
        for &op in &self.ops {
            let mapped = match op {
                Max(a, b) => Max(map[a], map[b]),
                Sub(a, b) => Sub(map[a], map[b]),
                Compare(a, b) => Compare(map[a], map[b]),
                Bool(a) => Bool(map[a]),
                Not(a) => Not(map[a]),
            };
            let id = ir.emit(mapped);
            map.push(id);
        }
        let outputs = self
            .outputs
            .iter()
            .map(|&o| ir.emit(Bool(map[o])))
            .collect();
        let mut data: Vec<u8> = (0..16).collect();
        data.resize(base + ir.ops.len(), 0);
        let mut out = Circuit {
            inputs: self.inputs,
            ops: ir.ops,
            outputs,
            data,
        };
        out.compact_dce();
        out
    }

    /// Eliminate dead operations unreachable from `outputs` (e.g. wire attenuation
    /// `Sub` ops orphaned by digital Boolean folding) and compact `ops`/`data`.
    pub(crate) fn compact_dce(&mut self) {
        let base = 16 + self.inputs;
        let n = self.ops.len();
        if n == 0 {
            return;
        }
        let mut used = vec![false; n];
        for &o in &self.outputs {
            if o >= base {
                used[o - base] = true;
            }
        }
        for i in (0..n).rev() {
            if !used[i] {
                continue;
            }
            let mut mark = |k: Id| {
                if k >= base {
                    used[k - base] = true;
                }
            };
            match self.ops[i] {
                Bool(a) | Not(a) => mark(a),
                Max(a, b) | Sub(a, b) | Compare(a, b) => {
                    mark(a);
                    mark(b);
                }
            }
        }
        let kept = used.iter().filter(|&&u| u).count();
        if kept == n {
            return;
        }
        let mut remap = vec![0usize; n];
        let mut new_ops = Vec::with_capacity(kept);
        for i in 0..n {
            if !used[i] {
                continue;
            }
            let map = |k: Id| if k >= base { remap[k - base] } else { k };
            let op = match self.ops[i] {
                Max(a, b) => Max(map(a), map(b)),
                Sub(a, b) => Sub(map(a), map(b)),
                Compare(a, b) => Compare(map(a), map(b)),
                Bool(a) => Bool(map(a)),
                Not(a) => Not(map(a)),
            };
            remap[i] = base + new_ops.len();
            new_ops.push(op);
        }
        for o in &mut self.outputs {
            if *o >= base {
                *o = remap[*o - base];
            }
        }
        self.ops = new_ops;
        self.data.truncate(base + self.ops.len());
    }

    /// True iff every value computed or output by this circuit is strictly in `{0, 15}`.
    pub fn is_pure_digital(&self) -> bool {
        let base = 16 + self.inputs;
        let mut dig = vec![false; base + self.ops.len()];
        dig[0] = true;
        dig[15] = true;
        for d in &mut dig[16..base] {
            *d = true;
        }
        for (i, &op) in self.ops.iter().enumerate() {
            let ok = match op {
                Bool(a) | Not(a) => dig[a],
                Max(a, b) | Sub(a, b) | Compare(a, b) => dig[a] && dig[b],
            };
            if !ok {
                return false;
            }
            dig[base + i] = true;
        }
        self.outputs.iter().all(|&o| dig[o])
    }
    fn prepare(&mut self, values: &[bool], out: &[u8]) -> Result<(), CompileError> {
        if self.inputs != values.len() || self.outputs.len() != out.len() {
            return Err(CompileError::WidthMismatch {
                expected_inputs: self.inputs,
                got_inputs: values.len(),
                expected_outputs: self.outputs.len(),
                got_outputs: out.len(),
            });
        }
        for (x, b) in self.data[16..].iter_mut().zip(values) {
            *x = u8::from(*b) * 15;
        }
        Ok(())
    }
    fn gather(&self, out: &mut [u8]) {
        for (v, i) in out.iter_mut().zip(&self.outputs) {
            *v = self.data[*i];
        }
    }
    /// Evaluate the portable plan, without executing the tick scheduler.
    pub fn evaluate(&mut self, values: &[bool], out: &mut [u8]) -> Result<(), CompileError> {
        self.prepare(values, out)?;
        for (i, op) in self.ops.iter().enumerate() {
            self.data[16 + self.inputs + i] = op.eval(&self.data);
        }
        self.gather(out);
        Ok(())
    }
}
