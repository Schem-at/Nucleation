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
    seen: HashMap<Op, Id>,
    inputs: usize,
}
impl Builder {
    fn digital(&self, i: Id) -> bool {
        i == 0
            || i == 15
            || (i >= 16
                && (i < 16 + self.inputs
                    || matches!(self.ops[i - 16 - self.inputs], Bool(_) | Not(_))))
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
            Not(a) if a < 16 => return if a == 0 { 15 } else { 0 },
            Not(a) | Bool(a) if a >= 16 + self.inputs => {
                match (op, self.ops[a - 16 - self.inputs]) {
                    (Not(_), Not(x)) => return self.emit(Bool(x)),
                    (Not(_), Bool(x)) => return self.emit(Not(x)),
                    _ => op,
                }
            }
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
