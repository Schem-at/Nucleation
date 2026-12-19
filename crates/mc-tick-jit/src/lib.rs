//! Compile stable signal strengths on fixed redstone circuits. Clocked plans
//! retain their own register state. No live simulation state is mutated.
//! Recompile after editing the world.
#[cfg(feature = "native")]
mod clocked;
#[cfg(feature = "native")]
pub use clocked::Clocked;
#[cfg(all(test, feature = "native"))]
mod kernel_tests;
#[cfg(feature = "native")]
mod native;
mod trace;
#[cfg(feature = "native")]
pub use native::Native;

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
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            let w = u64::from_ne_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
            h = (h.rotate_left(5) ^ w).wrapping_mul(K);
        }
        let rem = chunks.remainder();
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
    /// Copy the topology only. A live tick scheduler is never transferred.
    pub fn capture(sim: &Simulation) -> Result<Self, String> {
        if !sim.is_quiescent() {
            return Err("settle the simulation before compilation".into());
        }
        if !sim.minecarts().is_empty()
            || !sim.entity_bodies().is_empty()
            || !sim.item_entities().is_empty()
        {
            return Err("dynamic entities require tick simulation".into());
        }
        Ok(Self {
            world: sim.world().clone(),
            registry: sim.registry().clone(),
        })
    }
    /// Trace a fixed selection of lever inputs and output probes.
    pub fn compile(self, inputs: &[Pos], probes: &[Pos]) -> Result<Circuit, String> {
        trace::compile(self, inputs, probes)
    }
}

type Id = usize;
#[derive(Clone, Copy, Hash, Eq, PartialEq, Debug)]
enum Op {
    Max(Id, Id),
    Sub(Id, Id),
    Compare(Id, Id),
    Bool(Id),
    Not(Id),
}
use Op::*;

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
    seen: FxHashMap<Op, Id>,
    inputs: usize,
}
impl Builder {
    fn digital(&self, i: Id) -> bool {
        if i == 0 || i == 15 {
            return true;
        }
        if i < 16 {
            return false;
        }
        if i < 16 + self.inputs {
            return true;
        }
        match self.ops[i - 16 - self.inputs] {
            Bool(_) | Not(_) => true,
            // Max/Sub/Compare of digital inputs stay in {0, 15}.
            Max(a, b) | Sub(a, b) | Compare(a, b) => self.digital(a) && self.digital(b),
        }
    }

    /// Whether `Bool(i)` can be pushed inside `i` without introducing extra analog ops
    /// (collapsing wire attenuation `Sub(digital, <15)` inside `Max` trees to pure Boolean ops).
    fn can_fold_bool(&self, i: Id) -> bool {
        if self.digital(i) || i < 16 {
            return true;
        }
        match self.ops[i - 16 - self.inputs] {
            Sub(x, c) if c < 15 && self.digital(x) => true,
            Max(a, b) => self.can_fold_bool(a) && self.can_fold_bool(b),
            _ => false,
        }
    }

    fn fold_bool(&mut self, i: Id) -> Id {
        if self.digital(i) {
            return i;
        }
        if i < 16 {
            return if i == 0 { 0 } else { 15 };
        }
        match self.ops[i - 16 - self.inputs] {
            Sub(x, c) if c < 15 && self.digital(x) => x,
            Max(a, b) => {
                let fa = self.fold_bool(a);
                let fb = self.fold_bool(b);
                self.emit(Max(fa, fb))
            }
            _ => unreachable!(),
        }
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
        let id = 16 + self.inputs + self.ops.len();
        self.ops.push(op);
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
    pub fn compile(sim: &Simulation, inputs: &[Pos], probes: &[Pos]) -> Result<Self, String> {
        Snapshot::capture(sim)?.compile(inputs, probes)
    }
    /// Number of primitive operations after propagation and deduplication.
    pub fn operations(&self) -> usize {
        self.ops.len()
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
    #[cfg(feature = "native")]
    pub(crate) fn is_pure_digital(&self) -> bool {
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
    fn prepare(&mut self, values: &[bool], out: &[u8]) -> Result<(), String> {
        if self.inputs != values.len() || self.outputs.len() != out.len() {
            return Err("wrong input or output width".into());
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
    pub fn evaluate(&mut self, values: &[bool], out: &mut [u8]) -> Result<(), String> {
        self.prepare(values, out)?;
        for (i, op) in self.ops.iter().enumerate() {
            self.data[16 + self.inputs + i] = op.eval(&self.data);
        }
        self.gather(out);
        Ok(())
    }
}
