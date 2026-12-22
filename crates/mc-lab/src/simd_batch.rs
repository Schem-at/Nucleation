//! Zero-dependency 64-lane `u64` bit-sliced SIMD (and 4×64 = 256-lane unrolled)
//! combinational & sequential redstone logic evaluator compiled directly from
//! an [`mc_tick::Simulation`].
//!
//! # Architecture
//!
//! - **Direct `mc-tick` compilation ([`SimdCircuit::compile`])**: eliminates
//!   all `redstone_wire` networks via vanilla-exact 14-step backward BFS using
//!   [`mc_tick::VanillaRules`] (solid conductors, one-way glass/top-slab
//!   staircases, attenuation `0..=14`, repeater side-locks, comparator
//!   rear/side/container inputs, floor/wall torches, lamps, levers).
//! - **Pure-digital 1-bit SIMD & 4×64 = 256-lane unrolled path**: when every
//!   signal is strictly `{0, 15}`, each node across 64 lanes is a single `u64`
//!   (or `[u64; 4]` for 256 lanes), auto-vectorizing cleanly to AArch64 NEON
//!   and x86_64 AVX2 with `#![forbid(unsafe_code)]`.
//! - **Full 4-bit analog bit-sliced SIMD (`[u64; 4]`)**: when circuits use
//!   attenuated analog strengths (`0..=15`) or container comparators, all 64
//!   lanes execute exact 4-bit `max`, `saturating_sub`, and `>=` compare in
//!   branchless bitwise arithmetic.
//! - **Dual 64-lane parallelism**:
//!   1. Evaluate **64 (or 256) distinct input vectors** simultaneously per core.
//!   2. Evaluate **64 (or 256) distinct mutated gate/delay variants**
//!      (per-lane repeater delays `1..=4` and comparator `compare`/`subtract`
//!      modes) simultaneously per core — directly accelerating GA/ML fitness
//!      loops in [`crate::evolve`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use mc_tick::behaviour::ComparatorOutputs;
use mc_tick::{
    Descriptor, Dir, Pos, PowerSource, Simulation, StateId, StateRegistry, VanillaRules, World,
    ALL_DIRS,
};
use Dir::*;

use crate::evolve::{GeneKind, GeneSpace, Genome};

const FLAT: [Dir; 4] = [North, South, West, East];
const RING_SLOTS: usize = 16;
const RING_MASK: usize = RING_SLOTS - 1;

const PRIO_EXTREMELY_HIGH: usize = 0;
const PRIO_VERY_HIGH: usize = 1;
const PRIO_HIGH: usize = 2;
const PRIO_NORMAL: usize = 3;

/// Error returned when a [`Simulation`] cannot be compiled into a [`SimdCircuit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SimdCompileError {
    /// The simulation contains dynamic entities (items, minecarts, etc.).
    DynamicEntities,
    /// Encountered a dynamic or unsupported block (e.g. piston, observer, hopper).
    UnsupportedBlock {
        /// World position of the block.
        pos: Pos,
        /// Minecraft block name.
        block: String,
    },
    /// One of the requested input pins is not a lever or is out of bounds.
    InvalidInput(Pos),
    /// One of the requested output probes is out of bounds or not a readable gate/wire.
    InvalidOutput(Pos),
    /// Internal registry or compilation error.
    Other(String),
}

impl fmt::Display for SimdCompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DynamicEntities => write!(f, "simulation contains dynamic entities"),
            Self::UnsupportedBlock { pos, block } => {
                write!(f, "unsupported block `{block}` at ({},{},{})", pos.x, pos.y, pos.z)
            }
            Self::InvalidInput(p) => {
                write!(f, "invalid input lever at ({},{},{})", p.x, p.y, p.z)
            }
            Self::InvalidOutput(p) => {
                write!(f, "invalid output probe at ({},{},{})", p.x, p.y, p.z)
            }
            Self::Other(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for SimdCompileError {}

/// Gate kind inside a compiled [`SimdCircuit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimdNodeKind {
    /// External lever input (or static lever).
    Lever,
    /// Redstone repeater (`delay_ticks` in `{2, 4, 6, 8}`).
    Repeater {
        /// Base delay in game ticks (`delay * 2`).
        delay_ticks: u8,
        /// `true` when outputting directly into another diode (`ExtremelyHigh` priority).
        prioritize: bool,
    },
    /// Redstone comparator (`2` game ticks).
    Comparator {
        /// `true` for subtract mode, `false` for compare mode.
        subtract: bool,
        /// `true` when outputting directly into another diode (`High` priority).
        prioritize: bool,
        /// Static container/composter signal directly behind the comparator.
        container_direct: Option<u8>,
        /// Static container/composter signal behind a solid rear conductor.
        container_through: Option<u8>,
    },
    /// Floor or wall redstone torch (`2` game ticks, `Normal` priority).
    Torch,
    /// Redstone lamp (`0` ticks ON, `4` ticks OFF, `Normal` priority).
    Lamp,
}

/// Directed attenuated input edge from another gate node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimdEdge {
    /// Source node index in [`SimdCircuit::nodes`].
    pub src: u32,
    /// Dust attenuation loss (`0..=14`).
    pub loss: u8,
}

/// Compiled static metadata for one active gate in [`SimdCircuit`].
#[derive(Debug, Clone)]
pub struct SimdNode {
    /// World coordinates of this gate.
    pub pos: Pos,
    /// Gate kind and timing properties.
    pub kind: SimdNodeKind,
    /// Initial analog output (`0..=15`).
    pub init_output: u8,
    /// Constant rear signal floor (`0..=15`).
    pub rear_const: u8,
    /// Constant side signal floor (`0..=15`).
    pub side_const: u8,
    /// Dynamic rear fan-in edges.
    pub rear_edges: Vec<SimdEdge>,
    /// Dynamic side fan-in edges (comparator side inputs or repeater side locks).
    pub side_edges: Vec<SimdEdge>,
    /// Deduplicated downstream nodes notified when this gate changes output.
    pub fanout: Vec<u32>,
}

/// How one output probe reads its signal from the circuit.
#[derive(Debug, Clone)]
pub(crate) enum OutputProbe {
    /// Direct gate output readout.
    Node(u32),
    /// Wire probe (combinational max over attenuated gate outputs + constant floor).
    Wire { floor: u8, edges: Vec<SimdEdge> },
    /// Constant signal (`0..=15`, e.g. probing a redstone block or air).
    Const(u8),
}

/// Flattened single-pass pure-digital combinational IR op (slots `0` = const 0,
/// `1` = const 1, `2..2+inputs` = levers, `2+inputs..` = ops).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CombOp {
    /// Logical OR (`a | b`).
    Or(usize, usize),
    /// Logical AND-NOT (`a & !b`, digital comparator subtract).
    AndNot(usize, usize),
    /// Logical NOT (`!a`, redstone torch).
    Not(usize),
    /// Identity copy (`a`, repeater / lamp / buffer).
    Copy(usize),
}

/// Pre-compiled combinational pure-digital IR for ultra-fast 64-lane & 256-lane
/// settled evaluation.
#[derive(Debug, Clone)]
pub(crate) struct CombProgram {
    pub(crate) inputs: usize,
    pub(crate) ops: Vec<CombOp>,
    pub(crate) outputs: Vec<usize>,
}

/// Compiled redstone circuit graph ready for 64-lane and 256-lane bit-sliced
/// SIMD evaluation (both combinational and tick-accurate sequential).
#[derive(Debug, Clone)]
pub struct SimdCircuit {
    nodes: Vec<SimdNode>,
    pos_to_node: HashMap<Pos, u32>,
    input_positions: Vec<Pos>,
    input_nodes: Vec<u32>,
    output_positions: Vec<Pos>,
    output_probes: Vec<OutputProbe>,
    pure_digital: bool,
    comb_program: Option<CombProgram>,
    topo_order: Option<Vec<u32>>,
}

impl SimdCircuit {
    /// Compile a [`SimdCircuit`] directly from a static-topology [`Simulation`]
    /// with explicit `inputs` (lever positions) and `outputs` (probe positions).
    pub fn compile(
        sim: &Simulation,
        inputs: &[Pos],
        outputs: &[Pos],
    ) -> Result<Self, SimdCompileError> {
        compile_from_sim(sim, inputs, outputs)
    }

    /// Auto-discover all levers (sorted by `(x, y, z)`) as inputs and all
    /// redstone lamps (or sink gates if no lamps exist) as outputs, then
    /// compile into a [`SimdCircuit`].
    pub fn compile_auto(sim: &Simulation) -> Result<Self, SimdCompileError> {
        let mut levers = Vec::new();
        let mut lamps = Vec::new();
        for (pos, sid) in sim.world().iter_non_air() {
            let desc = sim.registry().descriptor(sid).unwrap_or("");
            if desc.starts_with("minecraft:lever") {
                levers.push(pos);
            } else if desc.starts_with("minecraft:redstone_lamp") {
                lamps.push(pos);
            }
        }
        levers.sort_by_key(|p| (p.x, p.y, p.z));
        lamps.sort_by_key(|p| (p.x, p.y, p.z));
        Self::compile(sim, &levers, &lamps)
    }

    /// Number of active compiled gates.
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Read-only view of all compiled nodes.
    pub fn nodes(&self) -> &[SimdNode] {
        &self.nodes
    }

    /// Input lever world positions.
    pub fn input_positions(&self) -> &[Pos] {
        &self.input_positions
    }

    /// Output probe world positions.
    pub fn output_positions(&self) -> &[Pos] {
        &self.output_positions
    }

    /// Number of declared input levers.
    pub fn num_inputs(&self) -> usize {
        self.input_nodes.len()
    }

    /// Number of declared output probes.
    pub fn num_outputs(&self) -> usize {
        self.output_probes.len()
    }

    /// Look up the compiled node index for a world position.
    pub fn node_at(&self, pos: Pos) -> Option<u32> {
        self.pos_to_node.get(&pos).copied()
    }

    /// `true` iff every gate and signal in this circuit is strictly digital `{0, 15}`.
    pub fn is_pure_digital(&self) -> bool {
        self.pure_digital
    }

    /// `true` iff this circuit is acyclic with no side-locked repeaters,
    /// enabling single-pass combinational 64-lane & 256-lane SIMD evaluation.
    pub fn is_combinational(&self) -> bool {
        self.topo_order.is_some()
    }

    /// Number of flattened combinational bit-sliced operations (if combinational
    /// and pure digital).
    pub fn combinational_ops(&self) -> usize {
        self.comb_program.as_ref().map_or(0, |p| p.ops.len())
    }

    /// Compile this [`SimdCircuit`] directly to native host machine code via
    /// Cranelift JIT (256-lane combinational + 64-lane & 256-lane sequential
    /// bit-sliced SIMD kernels).
    #[cfg(feature = "jit")]
    pub fn compile_jit(&self) -> Result<crate::jit_simd::JitSimdCircuit, String> {
        crate::jit_simd::JitSimdCircuit::compile(self)
    }

    #[cfg(feature = "jit")]
    pub(crate) fn input_nodes(&self) -> &[u32] {
        &self.input_nodes
    }

    #[cfg(feature = "jit")]
    pub(crate) fn output_probes(&self) -> &[OutputProbe] {
        &self.output_probes
    }

    #[cfg(feature = "jit")]
    pub(crate) fn comb_program(&self) -> Option<&CombProgram> {
        self.comb_program.as_ref()
    }

    #[cfg(feature = "jit")]
    pub(crate) fn topo_order(&self) -> Option<&[u32]> {
        self.topo_order.as_deref()
    }

    /// Allocate a reusable 64-lane tick-accurate sequential simulation state.
    pub fn new_seq_state(&self) -> SimdSeqState {
        SimdSeqState::new(self)
    }

    /// Allocate a reusable 256-lane (4×64 unrolled) tick-accurate sequential
    /// simulation state.
    pub fn new_seq_batch_256(&self) -> SimdSeqBatch256 {
        SimdSeqBatch256::new(self)
    }

    /// Evaluate **64 distinct input vectors simultaneously** through a
    /// combinational circuit (settled logic, zero tick overhead).
    ///
    /// - `inputs[i]` is a `u64` whose bit `lane` (`0..64`) is input lever `i`
    ///   in lane `lane`.
    /// - `outputs[o]` receives a `u64` whose bit `lane` is `1` iff output probe
    ///   `o` has signal strength `> 0` in lane `lane`.
    ///
    /// Returns `Err` if the circuit is not combinational or slice lengths do
    /// not match.
    pub fn eval_combinational_64(
        &self,
        inputs: &[u64],
        outputs: &mut [u64],
    ) -> Result<(), &'static str> {
        if inputs.len() != self.input_nodes.len() || outputs.len() != self.output_probes.len() {
            return Err("input/output slice width mismatch");
        }
        if let Some(ref prog) = self.comb_program {
            let mut slots = vec![0u64; 2 + prog.inputs + prog.ops.len()];
            slots[1] = !0u64;
            slots[2..2 + prog.inputs].copy_from_slice(inputs);
            let base = 2 + prog.inputs;
            for (i, &op) in prog.ops.iter().enumerate() {
                slots[base + i] = match op {
                    CombOp::Or(a, b) => slots[a] | slots[b],
                    CombOp::AndNot(a, b) => slots[a] & !slots[b],
                    CombOp::Not(a) => !slots[a],
                    CombOp::Copy(a) => slots[a],
                };
            }
            for (dst, &slot) in outputs.iter_mut().zip(&prog.outputs) {
                *dst = slots[slot];
            }
            return Ok(());
        }

        let Some(ref order) = self.topo_order else {
            return Err("circuit has cycles or side-locked repeaters; use SimdSeqState");
        };
        let mut analog_out = vec![[0u64; 4]; self.output_probes.len()];
        self.eval_combinational_analog_inner(order, inputs, &mut analog_out);
        for (dst, a) in outputs.iter_mut().zip(&analog_out) {
            *dst = bit_u4_nonzero(*a);
        }
        Ok(())
    }

    /// Evaluate **64 distinct input vectors simultaneously** returning exact
    /// 4-bit bit-sliced analog signal strengths (`0..=15`) per output probe.
    ///
    /// For output `o` and lane `lane`, signal strength is
    /// `((outputs[o][0] >> lane) & 1) | (((outputs[o][1] >> lane) & 1) << 1) | ...`.
    pub fn eval_combinational_analog_64(
        &self,
        inputs: &[u64],
        outputs: &mut [[u64; 4]],
    ) -> Result<(), &'static str> {
        if inputs.len() != self.input_nodes.len() || outputs.len() != self.output_probes.len() {
            return Err("input/output slice width mismatch");
        }
        let Some(ref order) = self.topo_order else {
            return Err("circuit has cycles or side-locked repeaters; use SimdSeqState");
        };
        self.eval_combinational_analog_inner(order, inputs, outputs);
        Ok(())
    }

    fn eval_combinational_analog_inner(
        &self,
        order: &[u32],
        inputs: &[u64],
        outputs: &mut [[u64; 4]],
    ) {
        let mut vals = vec![[0u64; 4]; self.nodes.len()];
        for (i, node) in self.nodes.iter().enumerate() {
            if matches!(node.kind, SimdNodeKind::Lever) {
                vals[i] = bit_u4_splat(node.init_output);
            }
        }
        for (&nid, &mask) in self.input_nodes.iter().zip(inputs) {
            vals[nid as usize] = bit_u4_from_bool(mask);
        }
        for &nid in order {
            let node = &self.nodes[nid as usize];
            let v = match node.kind {
                SimdNodeKind::Lever => vals[nid as usize],
                SimdNodeKind::Repeater { .. } | SimdNodeKind::Lamp => {
                    let r = eval_edges_analog(node.rear_const, &node.rear_edges, &vals);
                    bit_u4_from_bool(bit_u4_nonzero(r))
                }
                SimdNodeKind::Torch => {
                    let r = eval_edges_analog(node.rear_const, &node.rear_edges, &vals);
                    bit_u4_from_bool(!bit_u4_nonzero(r))
                }
                SimdNodeKind::Comparator {
                    subtract,
                    container_direct,
                    container_through,
                    ..
                } => {
                    let rear = eval_comparator_rear_analog(
                        node.rear_const,
                        &node.rear_edges,
                        container_direct,
                        container_through,
                        &vals,
                    );
                    let side = eval_edges_analog(node.side_const, &node.side_edges, &vals);
                    if subtract {
                        bit_u4_sub(rear, side)
                    } else {
                        bit_u4_compare(rear, side)
                    }
                }
            };
            vals[nid as usize] = v;
        }
        for (dst, probe) in outputs.iter_mut().zip(&self.output_probes) {
            *dst = match probe {
                OutputProbe::Node(nid) => vals[*nid as usize],
                OutputProbe::Const(c) => bit_u4_splat(*c),
                OutputProbe::Wire { floor, edges } => eval_edges_analog(*floor, edges, &vals),
            };
        }
    }

    /// Evaluate **256 distinct input vectors simultaneously (4×64 unrolled)**
    /// in a single branchless SIMD pass that auto-vectorizes cleanly on Apple
    /// Silicon NEON and x86_64 AVX2.
    ///
    /// - `inputs[i][w]` holds 64 lanes for input `i`, word `w` (`0..4`).
    /// - `outputs[o][w]` receives 64 output bits for probe `o`, word `w`.
    pub fn eval_combinational_256(
        &self,
        inputs: &[[u64; 4]],
        outputs: &mut [[u64; 4]],
    ) -> Result<(), &'static str> {
        if inputs.len() != self.input_nodes.len() || outputs.len() != self.output_probes.len() {
            return Err("input/output slice width mismatch");
        }
        let mut scratch = Vec::new();
        self.eval_combinational_256_with_scratch(inputs, outputs, &mut scratch)
    }

    /// Zero-allocation version of [`Self::eval_combinational_256`] using a
    /// caller-owned scratch buffer (ideal for inner benchmark/fuzz loops).
    pub fn eval_combinational_256_with_scratch(
        &self,
        inputs: &[[u64; 4]],
        outputs: &mut [[u64; 4]],
        scratch: &mut Vec<[u64; 4]>,
    ) -> Result<(), &'static str> {
        if inputs.len() != self.input_nodes.len() || outputs.len() != self.output_probes.len() {
            return Err("input/output slice width mismatch");
        }
        if let Some(ref prog) = self.comb_program {
            let need = 2 + prog.inputs + prog.ops.len();
            if scratch.len() < need {
                scratch.resize(need, [0u64; 4]);
            }
            let slots = &mut scratch[..need];
            slots[0] = [0u64; 4];
            slots[1] = [!0u64; 4];
            slots[2..2 + prog.inputs].copy_from_slice(inputs);
            let base = 2 + prog.inputs;
            for (i, &op) in prog.ops.iter().enumerate() {
                slots[base + i] = match op {
                    CombOp::Or(a, b) => {
                        let va = slots[a];
                        let vb = slots[b];
                        [va[0] | vb[0], va[1] | vb[1], va[2] | vb[2], va[3] | vb[3]]
                    }
                    CombOp::AndNot(a, b) => {
                        let va = slots[a];
                        let vb = slots[b];
                        [
                            va[0] & !vb[0],
                            va[1] & !vb[1],
                            va[2] & !vb[2],
                            va[3] & !vb[3],
                        ]
                    }
                    CombOp::Not(a) => {
                        let va = slots[a];
                        [!va[0], !va[1], !va[2], !va[3]]
                    }
                    CombOp::Copy(a) => slots[a],
                };
            }
            for (dst, &slot) in outputs.iter_mut().zip(&prog.outputs) {
                *dst = slots[slot];
            }
            return Ok(());
        }

        // Analog fallback: evaluate 4 independent 64-lane passes cleanly.
        let mut in64 = vec![0u64; self.input_nodes.len()];
        let mut out64 = vec![0u64; self.output_probes.len()];
        for w in 0..4 {
            for (i, lane_w) in inputs.iter().enumerate() {
                in64[i] = lane_w[w];
            }
            self.eval_combinational_64(&in64, &mut out64)?;
            for (o, &val) in out64.iter().enumerate() {
                outputs[o][w] = val;
            }
        }
        Ok(())
    }

    /// Evaluate `batches.len()` 256-lane combinational input packs in parallel
    /// across `threads` CPU cores (`0` = all available hardware cores).
    ///
    /// Each element of `batches` has shape `Vec<[u64; 4]>` of length `num_inputs()`.
    /// Returns `Vec<Vec<[u64; 4]>>` with one `num_outputs()` result per batch.
    pub fn eval_combinational_256_parallel(
        &self,
        batches: &[Vec<[u64; 4]>],
        threads: usize,
    ) -> Result<Vec<Vec<[u64; 4]>>, &'static str> {
        if !self.is_combinational() {
            return Err("circuit is not combinational");
        }
        let n = batches.len();
        if n == 0 {
            return Ok(Vec::new());
        }
        for b in batches {
            if b.len() != self.input_nodes.len() {
                return Err("batch input width mismatch");
            }
        }
        let n_out = self.output_probes.len();
        let hw = std::thread::available_parallelism()
            .map(|x| x.get())
            .unwrap_or(1);
        let workers = if threads == 0 { hw } else { threads }.min(n).max(1);
        let chunk = (n / (workers * 4)).max(1);
        let next = AtomicUsize::new(0);
        let slots: Vec<Mutex<Vec<[u64; 4]>>> = (0..n).map(|_| Mutex::new(Vec::new())).collect();

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let mut scratch = Vec::new();
                    let mut out_buf = vec![[0u64; 4]; n_out];
                    loop {
                        let start = next.fetch_add(chunk, Ordering::Relaxed);
                        if start >= n {
                            break;
                        }
                        let end = (start + chunk).min(n);
                        for idx in start..end {
                            let _ = self.eval_combinational_256_with_scratch(
                                &batches[idx],
                                &mut out_buf,
                                &mut scratch,
                            );
                            *slots[idx].lock().expect("simd batch lock poisoned") = out_buf.clone();
                        }
                    }
                });
            }
        });

        Ok(slots
            .into_iter()
            .map(|m| m.into_inner().expect("simd batch lock poisoned"))
            .collect())
    }
}

/// Reusable 64-lane bit-sliced tick-accurate sequential redstone state.
///
/// Executes **64 independent simulation lanes simultaneously** per CPU core
/// using a 16-slot × 4-priority bit-sliced timing wheel (`u64` per node/slot).
/// Each of the 64 lanes can carry:
/// - its own lever input waveform, AND/OR
/// - its own per-repeater delay (`1..=4` => `2, 4, 6, 8` ticks), AND/OR
/// - its own per-comparator mode (`compare` vs `subtract`).
#[derive(Debug, Clone)]
pub struct SimdSeqState {
    tick: u64,
    /// Pure-digital output mask per node (`bit lane = 1` iff output == 15).
    dig_out: Vec<u64>,
    /// Full 4-bit analog output per node (`[b0, b1, b2, b3]`).
    ana_out: Vec<[u64; 4]>,
    /// Per-repeater lane delay masks: `delay_masks[node][d]` has bit `lane` set
    /// iff `lane` uses repeater delay `(d + 1) * 2` game ticks (`d in 0..4`).
    delay_masks: Vec<[u64; 4]>,
    /// Per-comparator subtract-mode mask (`bit lane = 1` iff subtract mode).
    subtract_masks: Vec<u64>,
    /// Pending scheduled ticks: `pending[slot][prio][node]` has bit `lane` set
    /// iff `node` in `lane` is scheduled to execute at `(tick & 15) == slot`
    /// with priority `prio`.
    pending: Box<[[Vec<u64>; 4]; RING_SLOTS]>,
    /// Union across all `(slot, prio)` of pending masks for each node
    /// (matches vanilla `TickQueue::is_pending_or_running`).
    pending_any: Vec<u64>,
    /// Bit `slot` is 1 iff any node has pending ticks in `slot`.
    slot_occupied: u16,
    /// Reusable scratch list of nodes with nonzero pending ticks in the current priority.
    fire_scratch: Vec<(usize, u64)>,
}

impl SimdSeqState {
    /// Allocate a fresh 64-lane state initialized to `circuit`'s starting world state.
    pub fn new(circuit: &SimdCircuit) -> Self {
        let n = circuit.nodes.len();
        let pending = Box::new(std::array::from_fn(|_| {
            std::array::from_fn(|_| vec![0u64; n])
        }));
        let mut s = Self {
            tick: 0,
            dig_out: vec![0u64; n],
            ana_out: vec![[0u64; 4]; n],
            delay_masks: vec![[0u64; 4]; n],
            subtract_masks: vec![0u64; n],
            pending,
            pending_any: vec![0u64; n],
            slot_occupied: 0,
            fire_scratch: Vec::with_capacity(n.min(64)),
        };
        s.reset(circuit);
        s
    }

    /// Reset all 64 lanes back to `circuit`'s initial state and default
    /// repeater delays / comparator modes (zero heap allocations).
    pub fn reset(&mut self, circuit: &SimdCircuit) {
        self.tick = 0;
        self.slot_occupied = 0;
        self.pending_any.fill(0);
        for slot in self.pending.iter_mut() {
            for prio in slot.iter_mut() {
                prio.fill(0);
            }
        }
        for (i, node) in circuit.nodes.iter().enumerate() {
            let on_mask = if node.init_output > 0 { !0u64 } else { 0u64 };
            self.dig_out[i] = on_mask;
            self.ana_out[i] = bit_u4_splat(node.init_output);
            self.delay_masks[i] = [0u64; 4];
            self.subtract_masks[i] = 0u64;
            match node.kind {
                SimdNodeKind::Repeater { delay_ticks, .. } => {
                    let idx = ((delay_ticks / 2).clamp(1, 4) - 1) as usize;
                    self.delay_masks[i][idx] = !0u64;
                }
                SimdNodeKind::Comparator { subtract, .. } => {
                    self.subtract_masks[i] = if subtract { !0u64 } else { 0u64 };
                }
                _ => {}
            }
        }
    }

    /// Reset all 64 lanes back to `circuit`'s initial outputs and clear the
    /// timing wheel while **preserving** the currently loaded per-lane
    /// repeater delays and comparator modes (useful for multi-scenario GA evals).
    pub fn reset_keep_mutations(&mut self, circuit: &SimdCircuit) {
        self.tick = 0;
        self.slot_occupied = 0;
        self.pending_any.fill(0);
        for slot in self.pending.iter_mut() {
            for prio in slot.iter_mut() {
                prio.fill(0);
            }
        }
        for (i, node) in circuit.nodes.iter().enumerate() {
            let on_mask = if node.init_output > 0 { !0u64 } else { 0u64 };
            self.dig_out[i] = on_mask;
            self.ana_out[i] = bit_u4_splat(node.init_output);
        }
    }

    /// Return a 64-lane bitmask where bit `lane` is `1` iff that lane still has
    /// at least one pending scheduled tick in the timing wheel (not yet settled).
    pub fn pending_lanes(&self) -> u64 {
        if self.slot_occupied == 0 {
            return 0;
        }
        let mut mask = 0u64;
        for &w in &self.pending_any {
            mask |= w;
        }
        mask
    }

    /// Current simulation tick counter.
    pub fn tick_count(&self) -> u64 {
        self.tick
    }

    /// `true` iff no lane has any pending scheduled ticks in the timing wheel.
    pub fn is_all_quiescent(&self) -> bool {
        self.slot_occupied == 0
    }

    /// Override per-lane repeater delays (`1..=4` redstone ticks = `2..=8` game
    /// ticks) for gate node `node_idx` across all 64 lanes simultaneously.
    pub fn set_repeater_delays(&mut self, node_idx: usize, delays_1_to_4: &[u8; 64]) {
        let mut masks = [0u64; 4];
        for (lane, &d) in delays_1_to_4.iter().enumerate() {
            let idx = (d.clamp(1, 4) - 1) as usize;
            masks[idx] |= 1u64 << lane;
        }
        self.delay_masks[node_idx] = masks;
    }

    /// Override per-lane comparator subtract mode (`bit lane = 1` => subtract,
    /// `0` => compare) for gate node `node_idx`.
    pub fn set_comparator_subtract_mask(&mut self, node_idx: usize, subtract_mask: u64) {
        self.subtract_masks[node_idx] = subtract_mask;
    }

    /// Load up to 64 [`Genome`]s from a [`GeneSpace`] directly into the 64 SIMD
    /// lanes so all `genomes.len()` mutated circuit variants simulate in lockstep!
    ///
    /// Lanes `genomes.len()..64` inherit the base circuit parameters cleanly.
    pub fn load_genomes(&mut self, circuit: &SimdCircuit, space: &GeneSpace, genomes: &[Genome]) {
        let active = genomes.len().min(64);
        let unused_mask = if active == 64 {
            0u64
        } else {
            !((1u64 << active) - 1)
        };
        for (g_idx, gene) in space.genes.iter().enumerate() {
            let Some(nid) = circuit.node_at(Pos::new(gene.pos[0], gene.pos[1], gene.pos[2])) else {
                continue;
            };
            let n = nid as usize;
            match gene.kind {
                GeneKind::RepeaterDelay => {
                    let mut masks = [0u64; 4];
                    let base_allele = gene.original.min(3);
                    masks[base_allele] |= unused_mask;
                    for (lane, genome) in genomes.iter().take(active).enumerate() {
                        let a = usize::from(
                            genome
                                .alleles
                                .get(g_idx)
                                .copied()
                                .unwrap_or(base_allele as u8),
                        )
                        .min(3);
                        masks[a] |= 1u64 << lane;
                    }
                    self.delay_masks[n] = masks;
                }
                GeneKind::ComparatorMode => {
                    let base_sub = gene.original != 0;
                    let mut sub_mask = if base_sub { unused_mask } else { 0u64 };
                    for (lane, genome) in genomes.iter().take(active).enumerate() {
                        let a = genome
                            .alleles
                            .get(g_idx)
                            .copied()
                            .unwrap_or(gene.original as u8);
                        if a != 0 {
                            sub_mask |= 1u64 << lane;
                        }
                    }
                    self.subtract_masks[n] = sub_mask;
                }
            }
        }
    }

    /// Set input lever `input_idx` across all 64 lanes (`bit lane = 1` => ON,
    /// `0` => OFF), triggering vanilla-exact boundary neighbor notifications.
    pub fn set_input_mask(&mut self, circuit: &SimdCircuit, input_idx: usize, new_mask: u64) {
        let nid = circuit.input_nodes[input_idx] as usize;
        let old = self.dig_out[nid];
        let changed = old ^ new_mask;
        if changed == 0 {
            return;
        }
        self.dig_out[nid] = new_mask;
        if !circuit.pure_digital {
            self.ana_out[nid] = bit_u4_from_bool(new_mask);
        }
        self.notify_fanout(circuit, nid, changed, true);
    }

    /// Toggle input lever `input_idx` on lanes where `toggle_mask` has bit `1`
    /// (equivalent to `sim.use_block(lever_pos)` in `mc-tick`).
    pub fn toggle_input_mask(&mut self, circuit: &SimdCircuit, input_idx: usize, toggle_mask: u64) {
        let nid = circuit.input_nodes[input_idx] as usize;
        let new_mask = self.dig_out[nid] ^ toggle_mask;
        self.set_input_mask(circuit, input_idx, new_mask);
    }

    /// Toggle a lever at `pos` on all 64 lanes (or a lane subset `toggle_mask`).
    pub fn toggle_lever_at(&mut self, circuit: &SimdCircuit, pos: Pos, toggle_mask: u64) -> bool {
        let Some(nid) = circuit.node_at(pos) else {
            return false;
        };
        if !matches!(circuit.nodes[nid as usize].kind, SimdNodeKind::Lever) {
            return false;
        }
        let n = nid as usize;
        let new_mask = self.dig_out[n] ^ toggle_mask;
        let changed = self.dig_out[n] ^ new_mask;
        if changed != 0 {
            self.dig_out[n] = new_mask;
            if !circuit.pure_digital {
                self.ana_out[n] = bit_u4_from_bool(new_mask);
            }
            self.notify_fanout(circuit, n, changed, true);
        }
        true
    }

    /// Advance all 64 lanes by exactly 1 game tick, preserving vanilla tick
    /// priority order (`ExtremelyHigh` -> `VeryHigh` -> `High` -> `Normal`).
    ///
    /// Returns a `u64` bitmask of which lanes executed any gate update on this
    /// tick.
    pub fn step(&mut self, circuit: &SimdCircuit) -> u64 {
        let slot = (self.tick as usize) & RING_MASK;
        let mut active_lanes = 0u64;

        if (self.slot_occupied & (1u16 << slot)) != 0 {
            // Clear occupancy bit before firing (new schedules land on future slots).
            self.slot_occupied &= !(1u16 << slot);

            for prio in 0..4 {
                self.fire_scratch.clear();
                let bucket = &mut self.pending[slot][prio];
                for (nid, word) in bucket.iter_mut().enumerate() {
                    let m = *word;
                    if m != 0 {
                        *word = 0;
                        self.fire_scratch.push((nid, m));
                    }
                }
                if self.fire_scratch.is_empty() {
                    continue;
                }

                // Process fired nodes in deterministic index order (matches BFS
                // cascade insertion order).
                let count = self.fire_scratch.len();
                for k in 0..count {
                    let (nid, fire) = self.fire_scratch[k];
                    active_lanes |= fire;
                    // Clear running lanes from `pending_any` as this node fires
                    // (matching `TickQueue::is_pending_or_running` in mc-tick).
                    self.pending_any[nid] &= !fire;
                    self.fire_node(circuit, nid, fire);
                }
            }
        }

        self.tick += 1;
        active_lanes
    }

    /// Advance all 64 lanes up to `max_ticks` game ticks (stopping early when
    /// all 64 lanes become quiescent).
    ///
    /// Returns `[u64; 64]` recording the per-lane tick count when each lane
    /// became quiescent (i.e. ticks elapsed up to and including its last active
    /// tick, or `0` if already quiescent).
    pub fn run_until_quiescent(&mut self, circuit: &SimdCircuit, max_ticks: u64) -> [u64; 64] {
        let start = self.tick;
        let mut last_active = [0u64; 64];
        for _ in 0..max_ticks {
            if self.slot_occupied == 0 {
                break;
            }
            let active = self.step(circuit);
            if active != 0 {
                let elapsed = self.tick - start;
                let mut bits = active;
                while bits != 0 {
                    let lane = bits.trailing_zeros() as usize;
                    last_active[lane] = elapsed;
                    bits &= bits - 1;
                }
            }
        }
        last_active
    }

    /// Run exactly `ticks` game ticks across all 64 lanes (without early stop).
    pub fn run(&mut self, circuit: &SimdCircuit, ticks: u64) {
        for _ in 0..ticks {
            self.step(circuit);
        }
    }

    /// Read output probe `out_idx` as a 64-lane Boolean bitmask (`bit lane = 1`
    /// iff signal strength `> 0` in `lane`).
    pub fn output_mask(&self, circuit: &SimdCircuit, out_idx: usize) -> u64 {
        match &circuit.output_probes[out_idx] {
            OutputProbe::Node(nid) => {
                if circuit.pure_digital {
                    self.dig_out[*nid as usize]
                } else {
                    bit_u4_nonzero(self.ana_out[*nid as usize])
                }
            }
            OutputProbe::Const(c) => {
                if *c > 0 {
                    !0u64
                } else {
                    0u64
                }
            }
            OutputProbe::Wire { floor, edges } => {
                if circuit.pure_digital {
                    eval_edges_digital(*floor, edges, &self.dig_out)
                } else {
                    bit_u4_nonzero(eval_edges_analog(*floor, edges, &self.ana_out))
                }
            }
        }
    }

    /// Read exact `0..=15` analog signal strength of output probe `out_idx` in
    /// `lane` (`0..64`).
    pub fn output_analog(&self, circuit: &SimdCircuit, out_idx: usize, lane: usize) -> u8 {
        debug_assert!(lane < 64);
        match &circuit.output_probes[out_idx] {
            OutputProbe::Node(nid) => self.node_analog_lane(circuit, *nid as usize, lane),
            OutputProbe::Const(c) => *c,
            OutputProbe::Wire { floor, edges } => {
                if circuit.pure_digital {
                    let mut best = *floor;
                    for e in edges {
                        if ((self.dig_out[e.src as usize] >> lane) & 1) != 0 {
                            best = best.max(15u8.saturating_sub(e.loss));
                        }
                    }
                    best
                } else {
                    let a = eval_edges_analog(*floor, edges, &self.ana_out);
                    bit_u4_extract_lane(a, lane)
                }
            }
        }
    }

    /// Read exact `0..=15` output strength of gate at `pos` in `lane`.
    pub fn pos_analog(&self, circuit: &SimdCircuit, pos: Pos, lane: usize) -> Option<u8> {
        let nid = circuit.node_at(pos)? as usize;
        Some(self.node_analog_lane(circuit, nid, lane))
    }

    #[inline]
    fn node_analog_lane(&self, circuit: &SimdCircuit, nid: usize, lane: usize) -> u8 {
        if circuit.pure_digital {
            if ((self.dig_out[nid] >> lane) & 1) != 0 {
                15
            } else {
                0
            }
        } else {
            bit_u4_extract_lane(self.ana_out[nid], lane)
        }
    }

    #[inline]
    fn schedule_lanes(&mut self, nid: usize, delay: u64, prio: usize, mask: u64) {
        if mask == 0 {
            return;
        }
        let due_slot = (self.tick.wrapping_add(delay) as usize) & RING_MASK;
        self.pending[due_slot][prio][nid] |= mask;
        self.pending_any[nid] |= mask;
        self.slot_occupied |= 1u16 << due_slot;
    }

    fn fire_node(&mut self, circuit: &SimdCircuit, nid: usize, fire: u64) {
        let node = &circuit.nodes[nid];
        match node.kind {
            SimdNodeKind::Repeater { .. } => {
                let locked = if circuit.pure_digital {
                    eval_edges_digital(node.side_const, &node.side_edges, &self.dig_out)
                } else {
                    bit_u4_nonzero(eval_edges_analog(
                        node.side_const,
                        &node.side_edges,
                        &self.ana_out,
                    ))
                };
                // Locked lanes ignore their scheduled tick and drop it.
                let active = fire & !locked;
                if active == 0 {
                    return;
                }
                let input = if circuit.pure_digital {
                    eval_edges_digital(node.rear_const, &node.rear_edges, &self.dig_out)
                } else {
                    bit_u4_nonzero(eval_edges_analog(
                        node.rear_const,
                        &node.rear_edges,
                        &self.ana_out,
                    ))
                };
                let cur = self.dig_out[nid];
                // Turning OFF: powered && !input
                let turn_off = active & cur & !input;
                // Turning ON: !powered (always turns on; if !input, stretches pulse!)
                let turn_on = active & !cur;
                let changed = turn_off | turn_on;
                if changed != 0 {
                    let next = (cur & !turn_off) | turn_on;
                    self.dig_out[nid] = next;
                    if !circuit.pure_digital {
                        self.ana_out[nid] = bit_u4_from_bool(next);
                    }
                    self.notify_fanout(circuit, nid, changed, false);
                }
                // Pulse stretching: lanes that just turned ON while input already went LOW
                // immediately book their turn-off at `tick + delay` with `VeryHigh`.
                let stretch = turn_on & !input;
                if stretch != 0 {
                    let dmasks = self.delay_masks[nid];
                    for (d, &dm) in dmasks.iter().enumerate() {
                        let m = stretch & dm;
                        if m != 0 {
                            let delay = ((d + 1) * 2) as u64;
                            self.schedule_lanes(nid, delay, PRIO_VERY_HIGH, m);
                        }
                    }
                }
            }
            SimdNodeKind::Torch => {
                let powered = if circuit.pure_digital {
                    eval_edges_digital(node.rear_const, &node.rear_edges, &self.dig_out)
                } else {
                    bit_u4_nonzero(eval_edges_analog(
                        node.rear_const,
                        &node.rear_edges,
                        &self.ana_out,
                    ))
                };
                let cur_lit = self.dig_out[nid];
                // Torch flips when `lit == powered`.
                let flip = fire & !(cur_lit ^ powered);
                if flip != 0 {
                    let next = cur_lit ^ flip;
                    self.dig_out[nid] = next;
                    if !circuit.pure_digital {
                        self.ana_out[nid] = bit_u4_from_bool(next);
                    }
                    self.notify_fanout(circuit, nid, flip, false);
                }
            }
            SimdNodeKind::Comparator {
                container_direct,
                container_through,
                ..
            } => {
                let sub_mask = self.subtract_masks[nid];
                if circuit.pure_digital {
                    let rear = eval_edges_digital(node.rear_const, &node.rear_edges, &self.dig_out);
                    let side = eval_edges_digital(node.side_const, &node.side_edges, &self.dig_out);
                    // Digital compare = rear; digital subtract = rear & !side.
                    let desired = rear & !(side & sub_mask);
                    let cur = self.dig_out[nid];
                    let changed = fire & (cur ^ desired);
                    if changed != 0 {
                        self.dig_out[nid] = (cur & !fire) | (desired & fire);
                        self.notify_fanout(circuit, nid, changed, false);
                    }
                } else {
                    let rear = eval_comparator_rear_analog(
                        node.rear_const,
                        &node.rear_edges,
                        container_direct,
                        container_through,
                        &self.ana_out,
                    );
                    let side = eval_edges_analog(node.side_const, &node.side_edges, &self.ana_out);
                    let cmp_out = bit_u4_compare(rear, side);
                    let sub_out = bit_u4_sub(rear, side);
                    let desired = bit_u4_select(sub_mask, sub_out, cmp_out);
                    let cur = self.ana_out[nid];
                    let diff = bit_u4_ne(cur, desired) & fire;
                    if diff != 0 {
                        let next = bit_u4_select(fire, desired, cur);
                        self.ana_out[nid] = next;
                        self.dig_out[nid] = bit_u4_nonzero(next);
                        self.notify_fanout(circuit, nid, diff, false);
                    }
                }
            }
            SimdNodeKind::Lamp => {
                let signal = if circuit.pure_digital {
                    eval_edges_digital(node.rear_const, &node.rear_edges, &self.dig_out)
                } else {
                    bit_u4_nonzero(eval_edges_analog(
                        node.rear_const,
                        &node.rear_edges,
                        &self.ana_out,
                    ))
                };
                let cur_lit = self.dig_out[nid];
                let turn_off = fire & cur_lit & !signal;
                if turn_off != 0 {
                    let next = cur_lit & !turn_off;
                    self.dig_out[nid] = next;
                    if !circuit.pure_digital {
                        self.ana_out[nid] = bit_u4_from_bool(next);
                    }
                    // Vanilla lamps write with flag 2 (no neighbor redstone updates).
                }
            }
            SimdNodeKind::Lever => {}
        }
    }

    fn notify_fanout(&mut self, circuit: &SimdCircuit, src: usize, changed: u64, boundary: bool) {
        let fanout = &circuit.nodes[src].fanout;
        for &dst_u32 in fanout {
            let dst = dst_u32 as usize;
            let node = &circuit.nodes[dst];
            match node.kind {
                SimdNodeKind::Repeater { prioritize, .. } => {
                    let eligible = changed & !self.pending_any[dst];
                    if eligible == 0 {
                        continue;
                    }
                    let locked = if circuit.pure_digital {
                        eval_edges_digital(node.side_const, &node.side_edges, &self.dig_out)
                    } else {
                        bit_u4_nonzero(eval_edges_analog(
                            node.side_const,
                            &node.side_edges,
                            &self.ana_out,
                        ))
                    };
                    let input = if circuit.pure_digital {
                        eval_edges_digital(node.rear_const, &node.rear_edges, &self.dig_out)
                    } else {
                        bit_u4_nonzero(eval_edges_analog(
                            node.rear_const,
                            &node.rear_edges,
                            &self.ana_out,
                        ))
                    };
                    let cur = self.dig_out[dst];
                    let want = eligible & !locked & (cur ^ input);
                    if want == 0 {
                        continue;
                    }
                    let dmasks = self.delay_masks[dst];
                    for (d, &dm) in dmasks.iter().enumerate() {
                        let m = want & dm;
                        if m != 0 {
                            let base_delay = ((d + 1) * 2) as u64;
                            let delay = if boundary {
                                base_delay.saturating_sub(1)
                            } else {
                                base_delay
                            };
                            if prioritize {
                                self.schedule_lanes(dst, delay, PRIO_EXTREMELY_HIGH, m);
                            } else {
                                let off = m & cur;
                                let on = m & !cur;
                                if off != 0 {
                                    self.schedule_lanes(dst, delay, PRIO_VERY_HIGH, off);
                                }
                                if on != 0 {
                                    self.schedule_lanes(dst, delay, PRIO_HIGH, on);
                                }
                            }
                        }
                    }
                }
                SimdNodeKind::Torch => {
                    let eligible = changed & !self.pending_any[dst];
                    if eligible == 0 {
                        continue;
                    }
                    let powered = if circuit.pure_digital {
                        eval_edges_digital(node.rear_const, &node.rear_edges, &self.dig_out)
                    } else {
                        bit_u4_nonzero(eval_edges_analog(
                            node.rear_const,
                            &node.rear_edges,
                            &self.ana_out,
                        ))
                    };
                    let cur_lit = self.dig_out[dst];
                    // Schedule when `lit == powered`
                    let want = eligible & !(cur_lit ^ powered);
                    if want != 0 {
                        let delay = if boundary { 1 } else { 2 };
                        self.schedule_lanes(dst, delay, PRIO_NORMAL, want);
                    }
                }
                SimdNodeKind::Comparator {
                    prioritize,
                    container_direct,
                    container_through,
                    ..
                } => {
                    let eligible = changed & !self.pending_any[dst];
                    if eligible == 0 {
                        continue;
                    }
                    let sub_mask = self.subtract_masks[dst];
                    let want = if circuit.pure_digital {
                        let rear =
                            eval_edges_digital(node.rear_const, &node.rear_edges, &self.dig_out);
                        let side =
                            eval_edges_digital(node.side_const, &node.side_edges, &self.dig_out);
                        let desired = rear & !(side & sub_mask);
                        eligible & (self.dig_out[dst] ^ desired)
                    } else {
                        let rear = eval_comparator_rear_analog(
                            node.rear_const,
                            &node.rear_edges,
                            container_direct,
                            container_through,
                            &self.ana_out,
                        );
                        let side =
                            eval_edges_analog(node.side_const, &node.side_edges, &self.ana_out);
                        let cmp_out = bit_u4_compare(rear, side);
                        let sub_out = bit_u4_sub(rear, side);
                        let desired = bit_u4_select(sub_mask, sub_out, cmp_out);
                        eligible & bit_u4_ne(self.ana_out[dst], desired)
                    };
                    if want != 0 {
                        let delay = if boundary { 1 } else { 2 };
                        let prio = if prioritize { PRIO_HIGH } else { PRIO_NORMAL };
                        self.schedule_lanes(dst, delay, prio, want);
                    }
                }
                SimdNodeKind::Lamp => {
                    let signal = if circuit.pure_digital {
                        eval_edges_digital(node.rear_const, &node.rear_edges, &self.dig_out)
                    } else {
                        bit_u4_nonzero(eval_edges_analog(
                            node.rear_const,
                            &node.rear_edges,
                            &self.ana_out,
                        ))
                    };
                    let cur_lit = self.dig_out[dst];
                    // Turning ON is immediate (0 ticks)!
                    let turn_on = changed & !cur_lit & signal;
                    if turn_on != 0 {
                        let next = cur_lit | turn_on;
                        self.dig_out[dst] = next;
                        if !circuit.pure_digital {
                            self.ana_out[dst] = bit_u4_from_bool(next);
                        }
                    }
                    // Turning OFF waits 4 game ticks (3 on boundary).
                    let turn_off = changed & cur_lit & !signal & !self.pending_any[dst];
                    if turn_off != 0 {
                        let delay = if boundary { 3 } else { 4 };
                        self.schedule_lanes(dst, delay, PRIO_NORMAL, turn_off);
                    }
                }
                SimdNodeKind::Lever => {}
            }
        }
    }
}

/// 4×64 = 256-lane unrolled sequential batch state executing four 64-lane
/// [`SimdSeqState`] banks in lockstep on a single CPU core.
#[derive(Debug, Clone)]
pub struct SimdSeqBatch256 {
    banks: [SimdSeqState; 4],
}

impl SimdSeqBatch256 {
    /// Allocate a 256-lane sequential batch state.
    pub fn new(circuit: &SimdCircuit) -> Self {
        Self {
            banks: std::array::from_fn(|_| SimdSeqState::new(circuit)),
        }
    }

    /// Reset all 256 lanes back to `circuit`'s initial state.
    pub fn reset(&mut self, circuit: &SimdCircuit) {
        for b in &mut self.banks {
            b.reset(circuit);
        }
    }

    /// Access one of the four 64-lane banks (`0..4`).
    pub fn bank(&self, idx: usize) -> &SimdSeqState {
        &self.banks[idx]
    }

    /// Mutably access one of the four 64-lane banks (`0..4`).
    pub fn bank_mut(&mut self, idx: usize) -> &mut SimdSeqState {
        &mut self.banks[idx]
    }

    /// Set input lever `input_idx` across all 256 lanes (`masks[0..4]`).
    pub fn set_input_256(&mut self, circuit: &SimdCircuit, input_idx: usize, masks: [u64; 4]) {
        for (bank, mask) in self.banks.iter_mut().zip(masks) {
            bank.set_input_mask(circuit, input_idx, mask);
        }
    }

    /// Load up to 256 [`Genome`]s across the four 64-lane banks.
    pub fn load_genomes_256(
        &mut self,
        circuit: &SimdCircuit,
        space: &GeneSpace,
        genomes: &[Genome],
    ) {
        for (w, bank) in self.banks.iter_mut().enumerate() {
            let start = w * 64;
            if start < genomes.len() {
                let end = (start + 64).min(genomes.len());
                bank.load_genomes(circuit, space, &genomes[start..end]);
            }
        }
    }

    /// Step all 256 lanes by 1 game tick.
    pub fn step(&mut self, circuit: &SimdCircuit) -> [u64; 4] {
        [
            self.banks[0].step(circuit),
            self.banks[1].step(circuit),
            self.banks[2].step(circuit),
            self.banks[3].step(circuit),
        ]
    }

    /// Run all 256 lanes up to `max_ticks` game ticks, returning per-lane settle
    /// ticks across all 4 banks (`[bank][lane]`).
    pub fn run_until_quiescent(
        &mut self,
        circuit: &SimdCircuit,
        max_ticks: u64,
    ) -> [[u64; 64]; 4] {
        [
            self.banks[0].run_until_quiescent(circuit, max_ticks),
            self.banks[1].run_until_quiescent(circuit, max_ticks),
            self.banks[2].run_until_quiescent(circuit, max_ticks),
            self.banks[3].run_until_quiescent(circuit, max_ticks),
        ]
    }

    /// Read output probe `out_idx` across all 256 lanes (`[u64; 4]`).
    pub fn output_256(&self, circuit: &SimdCircuit, out_idx: usize) -> [u64; 4] {
        [
            self.banks[0].output_mask(circuit, out_idx),
            self.banks[1].output_mask(circuit, out_idx),
            self.banks[2].output_mask(circuit, out_idx),
            self.banks[3].output_mask(circuit, out_idx),
        ]
    }
}

/// Evaluate a slice of arbitrary `genomes` in parallel across CPU cores,
/// packing **64 distinct mutated genomes per SIMD lane batch** per worker!
///
/// The caller provides `eval_chunk(&SimdCircuit, &mut SimdSeqState, active_lanes)`
/// which injects timed inputs / ticks and returns `Vec<T>` of length
/// `active_lanes` (`1..=64`).
pub fn eval_genomes_simd_parallel<T, F>(
    circuit: &SimdCircuit,
    space: &GeneSpace,
    genomes: &[Genome],
    threads: usize,
    eval_chunk: F,
) -> Vec<T>
where
    T: Send,
    F: Fn(&SimdCircuit, &mut SimdSeqState, usize) -> Vec<T> + Sync,
{
    let n = genomes.len();
    if n == 0 {
        return Vec::new();
    }
    let num_chunks = n.div_ceil(64);
    let hw = std::thread::available_parallelism()
        .map(|x| x.get())
        .unwrap_or(1);
    let workers = if threads == 0 { hw } else { threads }
        .min(num_chunks)
        .max(1);
    let next = AtomicUsize::new(0);
    let chunk_results: Vec<Mutex<Vec<T>>> =
        (0..num_chunks).map(|_| Mutex::new(Vec::new())).collect();

    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let mut state = circuit.new_seq_state();
                loop {
                    let cidx = next.fetch_add(1, Ordering::Relaxed);
                    if cidx >= num_chunks {
                        break;
                    }
                    let start = cidx * 64;
                    let end = (start + 64).min(n);
                    let active = end - start;
                    state.reset(circuit);
                    state.load_genomes(circuit, space, &genomes[start..end]);
                    let res = eval_chunk(circuit, &mut state, active);
                    debug_assert_eq!(res.len(), active);
                    *chunk_results[cidx].lock().expect("simd chunk lock poisoned") = res;
                }
            });
        }
    });

    let mut out = Vec::with_capacity(n);
    for slot in chunk_results {
        out.extend(slot.into_inner().expect("simd chunk lock poisoned"));
    }
    out
}

/* =========================== Bit-Sliced Helpers =========================== */

#[inline]
fn eval_edges_digital(floor: u8, edges: &[SimdEdge], state: &[u64]) -> u64 {
    if floor > 0 {
        return !0u64;
    }
    let mut acc = 0u64;
    for e in edges {
        acc |= state[e.src as usize];
    }
    acc
}

#[inline]
fn eval_edges_analog(floor: u8, edges: &[SimdEdge], state: &[[u64; 4]]) -> [u64; 4] {
    let mut acc = bit_u4_splat(floor);
    if floor == 15 {
        return acc;
    }
    for e in edges {
        let mut src = state[e.src as usize];
        if e.loss > 0 {
            src = bit_u4_sub(src, bit_u4_splat(e.loss));
        }
        acc = bit_u4_max(acc, src);
    }
    acc
}

#[inline]
fn eval_comparator_rear_analog(
    floor: u8,
    edges: &[SimdEdge],
    container_direct: Option<u8>,
    container_through: Option<u8>,
    state: &[[u64; 4]],
) -> [u64; 4] {
    if let Some(c) = container_direct {
        return bit_u4_splat(c);
    }
    let rear = eval_edges_analog(floor, edges, state);
    if let Some(c) = container_through {
        let is_15 = rear[0] & rear[1] & rear[2] & rear[3];
        bit_u4_select(is_15, bit_u4_splat(15), bit_u4_splat(c))
    } else {
        rear
    }
}

/// Broadcast a 4-bit constant `v` (`0..=15`) across all 64 SIMD lanes.
#[inline]
pub fn bit_u4_splat(v: u8) -> [u64; 4] {
    [
        if (v & 1) != 0 { !0u64 } else { 0u64 },
        if (v & 2) != 0 { !0u64 } else { 0u64 },
        if (v & 4) != 0 { !0u64 } else { 0u64 },
        if (v & 8) != 0 { !0u64 } else { 0u64 },
    ]
}

/// Convert a 64-lane boolean mask into `{0, 15}` 4-bit bit-sliced values.
#[inline]
pub fn bit_u4_from_bool(mask: u64) -> [u64; 4] {
    [mask, mask, mask, mask]
}

/// Bitmask of lanes where a 4-bit bit-sliced value is non-zero.
#[inline]
pub fn bit_u4_nonzero(a: [u64; 4]) -> u64 {
    a[0] | a[1] | a[2] | a[3]
}

/// Bitmask of lanes where `a != b` across 64 4-bit lanes.
#[inline]
pub fn bit_u4_ne(a: [u64; 4], b: [u64; 4]) -> u64 {
    (a[0] ^ b[0]) | (a[1] ^ b[1]) | (a[2] ^ b[2]) | (a[3] ^ b[3])
}

/// Bitmask of lanes where `a >= b` across 64 4-bit unsigned lanes.
#[inline]
pub fn bit_u4_ge(a: [u64; 4], b: [u64; 4]) -> u64 {
    let gt3 = a[3] & !b[3];
    let eq3 = !(a[3] ^ b[3]);
    let gt2 = a[2] & !b[2];
    let eq2 = !(a[2] ^ b[2]);
    let gt1 = a[1] & !b[1];
    let eq1 = !(a[1] ^ b[1]);
    let ge0 = a[0] | !b[0];
    gt3 | (eq3 & (gt2 | (eq2 & (gt1 | (eq1 & ge0)))))
}

/// Element-wise `max(a, b)` across 64 4-bit lanes in branchless bitwise logic.
#[inline]
pub fn bit_u4_max(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
    let m = bit_u4_ge(a, b);
    let nm = !m;
    [
        (a[0] & m) | (b[0] & nm),
        (a[1] & m) | (b[1] & nm),
        (a[2] & m) | (b[2] & nm),
        (a[3] & m) | (b[3] & nm),
    ]
}

/// Element-wise saturating subtraction `a.saturating_sub(b)` across 64 4-bit lanes.
#[inline]
pub fn bit_u4_sub(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
    let d0 = a[0] ^ b[0];
    let br0 = !a[0] & b[0];

    let x1 = a[1] ^ b[1];
    let d1 = x1 ^ br0;
    let br1 = (!a[1] & b[1]) | (!x1 & br0);

    let x2 = a[2] ^ b[2];
    let d2 = x2 ^ br1;
    let br2 = (!a[2] & b[2]) | (!x2 & br1);

    let x3 = a[3] ^ b[3];
    let d3 = x3 ^ br2;
    let br3 = (!a[3] & b[3]) | (!x3 & br2);

    let keep = !br3;
    [d0 & keep, d1 & keep, d2 & keep, d3 & keep]
}

/// Element-wise comparator `compare` mode (`if a >= b { a } else { 0 }`) across 64 lanes.
#[inline]
pub fn bit_u4_compare(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
    let m = bit_u4_ge(a, b);
    [a[0] & m, a[1] & m, a[2] & m, a[3] & m]
}

/// Element-wise mux (`if mask { when_one } else { when_zero }`) across 64 lanes.
#[inline]
pub fn bit_u4_select(mask: u64, when_one: [u64; 4], when_zero: [u64; 4]) -> [u64; 4] {
    let nm = !mask;
    [
        (when_one[0] & mask) | (when_zero[0] & nm),
        (when_one[1] & mask) | (when_zero[1] & nm),
        (when_one[2] & mask) | (when_zero[2] & nm),
        (when_one[3] & mask) | (when_zero[3] & nm),
    ]
}

/// Extract the `0..=15` analog value of a single `lane` (`0..64`) from a `BitU4`.
#[inline]
pub fn bit_u4_extract_lane(a: [u64; 4], lane: usize) -> u8 {
    let b0 = ((a[0] >> lane) & 1) as u8;
    let b1 = ((a[1] >> lane) & 1) as u8;
    let b2 = ((a[2] >> lane) & 1) as u8;
    let b3 = ((a[3] >> lane) & 1) as u8;
    b0 | (b1 << 1) | (b2 << 2) | (b3 << 3)
}

/* =========================== Circuit Compiler ============================= */

#[derive(Clone, Copy, Debug)]
enum BlockKind {
    Passive,
    Wire,
    Lever,
    Torch(Dir),
    Repeater(Dir, u8),
    Comparator(Dir, bool),
    Lamp,
    RedstoneBlock,
    Container,
}

#[derive(Clone, Copy)]
struct Part {
    kind: BlockKind,
    off: StateId,
    on: StateId,
}

fn sides(d: Dir) -> [Dir; 2] {
    if d == North || d == South {
        [West, East]
    } else {
        [North, South]
    }
}

fn classify_block(
    pos: Pos,
    sid: StateId,
    reg: &mut StateRegistry,
) -> Result<Part, SimdCompileError> {
    let desc_str = reg
        .descriptor(sid)
        .ok_or_else(|| SimdCompileError::Other(format!("unknown state id {sid:?}")))?
        .to_string();
    let desc = Descriptor::parse(&desc_str);
    let name = desc.name.strip_prefix("minecraft:").unwrap_or(&desc.name);

    let horiz = || {
        desc.facing()
            .filter(|d| matches!(d, North | South | East | West))
            .ok_or_else(|| SimdCompileError::Other(format!("expected horizontal facing at {pos:?}")))
    };

    let (kind, prop, low, high) = match name {
        "redstone_wire" => (BlockKind::Wire, "power", "0", "15"),
        "lever" => (BlockKind::Lever, "powered", "false", "true"),
        "redstone_torch" => (BlockKind::Torch(Down), "lit", "false", "true"),
        "redstone_wall_torch" => (BlockKind::Torch(horiz()?.opposite()), "lit", "false", "true"),
        "repeater" => {
            let d: u8 = desc
                .get("delay")
                .and_then(|s| s.parse::<u8>().ok())
                .unwrap_or(1)
                .clamp(1, 4);
            (BlockKind::Repeater(horiz()?, d * 2), "powered", "false", "true")
        }
        "comparator" => (
            BlockKind::Comparator(horiz()?, desc.get("mode") == Some("subtract")),
            "powered",
            "false",
            "true",
        ),
        "redstone_lamp" => (BlockKind::Lamp, "lit", "false", "true"),
        "redstone_block" => (BlockKind::RedstoneBlock, "", "", ""),
        "composter" | "barrel" | "chest" | "trapped_chest" | "shulker_box" => {
            (BlockKind::Container, "", "", "")
        }
        "piston"
        | "sticky_piston"
        | "piston_head"
        | "moving_piston"
        | "observer"
        | "dispenser"
        | "dropper"
        | "hopper"
        | "crafter"
        | "tnt"
        | "copper_bulb"
        | "exposed_copper_bulb"
        | "weathered_copper_bulb"
        | "oxidized_copper_bulb"
        | "waxed_copper_bulb"
        | "waxed_exposed_copper_bulb"
        | "waxed_weathered_copper_bulb"
        | "waxed_oxidized_copper_bulb" => {
            return Err(SimdCompileError::UnsupportedBlock {
                pos,
                block: name.to_string(),
            });
        }
        n if n.ends_with("_button") || n.ends_with("_pressure_plate") => {
            return Err(SimdCompileError::UnsupportedBlock {
                pos,
                block: name.to_string(),
            });
        }
        _ => (BlockKind::Passive, "", "", ""),
    };

    if prop.is_empty() {
        return Ok(Part {
            kind,
            off: sid,
            on: sid,
        });
    }

    let base_desc = if matches!(kind, BlockKind::Repeater(..)) {
        Descriptor::parse(&desc.with("locked", "false"))
    } else {
        desc
    };
    let off = reg
        .intern(&base_desc.with(prop, low))
        .map_err(|e| SimdCompileError::Other(e.to_string()))?;
    let on = reg
        .intern(&base_desc.with(prop, high))
        .map_err(|e| SimdCompileError::Other(e.to_string()))?;
    Ok(Part { kind, off, on })
}

#[derive(Default, Clone)]
struct Terms {
    floor: u8,
    edges: Vec<(u32, u8)>,
}

impl Terms {
    fn add_edge(&mut self, src: u32, loss: u8) {
        if loss >= 15 || 15u8.saturating_sub(loss) <= self.floor {
            return;
        }
        if let Some(existing) = self.edges.iter_mut().find(|e| e.0 == src) {
            if loss < existing.1 {
                existing.1 = loss;
            }
        } else {
            self.edges.push((src, loss));
        }
    }

    fn normalize(&mut self) {
        if self.floor == 15 {
            self.edges.clear();
            return;
        }
        let fl = self.floor;
        self.edges.retain(|&(_, loss)| 15u8.saturating_sub(loss) > fl);
        self.edges.sort_unstable();
    }
}

struct Extractor {
    world: World,
    parts: Vec<Part>,
    is_solid: Vec<bool>,
    rules: VanillaRules,
    outputs: ComparatorOutputs,
    pos_to_id: HashMap<Pos, u32>,
    feeds: HashMap<Pos, Terms>,
    paths: HashMap<Pos, Terms>,
    dust_visited: HashSet<Pos>,
    dust_q: VecDeque<(Pos, u8)>,
}

impl Extractor {
    #[inline]
    fn part(&self, p: Pos) -> Part {
        let raw = self.world.get(p).raw() as usize;
        self.parts.get(raw).copied().unwrap_or(Part {
            kind: BlockKind::Passive,
            off: StateId::AIR,
            on: StateId::AIR,
        })
    }

    #[inline]
    fn kind(&self, p: Pos) -> BlockKind {
        self.part(p).kind
    }

    #[inline]
    fn solid(&self, p: Pos) -> bool {
        let raw = self.world.get(p).raw() as usize;
        self.is_solid.get(raw).copied().unwrap_or(false)
    }

    #[inline]
    fn power(&self, p: Pos, toward: Dir, side: bool) -> u8 {
        if side {
            self.rules
                .control_input_signal(&self.world, &self.outputs, p, toward)
        } else {
            self.rules
                .signal_strength(&self.world, &self.outputs, p, toward)
        }
    }

    fn sense_direct(&mut self, p: Pos, toward: Dir, side: bool, terms: &mut Terms) {
        terms.floor = terms.floor.max(self.power(p, toward, side));
        if terms.floor == 15 {
            terms.edges.clear();
            return;
        }
        let probe_one = |ex: &mut Self, s: Pos, part: Part, terms: &mut Terms| {
            let Some(&src_id) = ex.pos_to_id.get(&s) else {
                return;
            };
            let cmp = matches!(part.kind, BlockKind::Comparator(..));
            ex.world.set(s, part.on);
            if cmp {
                ex.outputs.insert(s, 15);
            }
            let val = ex.power(p, toward, side);
            ex.world.set(s, part.off);
            if cmp {
                ex.outputs.remove(&s);
            }
            if val == 15 {
                terms.add_edge(src_id, 0);
            }
        };

        let p_part = self.part(p);
        let direct_possible = match p_part.kind {
            BlockKind::Lever => true,
            BlockKind::Torch(att) => att != toward,
            BlockKind::Repeater(f, _) | BlockKind::Comparator(f, _) => f.opposite() == toward,
            _ => false,
        };
        if direct_possible {
            probe_one(self, p, p_part, terms);
        }

        if !side && self.solid(p) {
            for d in ALL_DIRS {
                let s = p.offset(d);
                let sp = self.part(s);
                let strong_possible = match sp.kind {
                    BlockKind::Lever => true,
                    BlockKind::Torch(_) => d == Down,
                    BlockKind::Repeater(f, _) | BlockKind::Comparator(f, _) => f == d,
                    _ => false,
                };
                if strong_possible {
                    probe_one(self, s, sp, terms);
                }
            }
        }
    }

    fn dust_source(&mut self, p: Pos) -> Terms {
        if let Some(t) = self.feeds.get(&p) {
            return t.clone();
        }
        let mut t = Terms::default();
        for d in ALL_DIRS {
            self.sense_direct(p.offset(d), d.opposite(), false, &mut t);
        }
        t.normalize();
        self.feeds.insert(p, t.clone());
        t
    }

    fn dust_path(&mut self, p: Pos) -> Terms {
        if let Some(t) = self.paths.get(&p) {
            return t.clone();
        }
        let mut result = Terms::default();
        self.dust_visited.clear();
        self.dust_visited.insert(p);
        self.dust_q.clear();
        self.dust_q.push_back((p, 0u8));

        while let Some((v, dist)) = self.dust_q.pop_front() {
            let t = self.dust_source(v);
            result.floor = result.floor.max(t.floor.saturating_sub(dist));
            for &(src, _) in &t.edges {
                result.add_edge(src, dist);
            }
            if dist == 14 {
                continue;
            }
            let covered = self.solid(v.offset(Up));
            for dir in FLAT {
                let n = v.offset(dir);
                let stair = if !self.solid(n) {
                    Some(n.offset(Down))
                } else if !covered {
                    Some(n.offset(Up))
                } else {
                    None
                };
                for cand in std::iter::once(n).chain(stair) {
                    if matches!(self.kind(cand), BlockKind::Wire) && self.dust_visited.insert(cand)
                    {
                        self.dust_q.push_back((cand, dist + 1));
                    }
                }
            }
        }
        result.normalize();
        self.paths.insert(p, result.clone());
        result
    }

    fn sense_with_wires(&mut self, p: Pos, toward: Dir, side: bool, terms: &mut Terms) {
        self.sense_direct(p, toward, side, terms);
        if terms.floor == 15 {
            return;
        }
        if matches!(self.kind(p), BlockKind::Wire) {
            let wp = self.part(p);
            self.world.set(p, wp.on);
            let val = self.power(p, toward, side);
            self.world.set(p, wp.off);
            if val == 15 {
                let dt = self.dust_path(p);
                terms.floor = terms.floor.max(dt.floor);
                for &(src, loss) in &dt.edges {
                    terms.add_edge(src, loss);
                }
            }
        } else if !side && self.solid(p) {
            for d in ALL_DIRS {
                let w = p.offset(d);
                if matches!(self.kind(w), BlockKind::Wire) {
                    let wp = self.part(w);
                    self.world.set(w, wp.on);
                    let val = self.power(p, toward, false);
                    self.world.set(w, wp.off);
                    if val == 15 {
                        let dt = self.dust_path(w);
                        terms.floor = terms.floor.max(dt.floor);
                        for &(src, loss) in &dt.edges {
                            terms.add_edge(src, loss);
                        }
                    }
                }
            }
        }
    }
}

fn container_signal_at(sim: &Simulation, pos: Pos) -> Option<u8> {
    if let Some(inv) = sim.inventory(pos) {
        return Some(inv.analog_signal());
    }
    let sid = sim.world().get(pos);
    let desc_str = sim.registry().descriptor(sid)?;
    let desc = Descriptor::parse(desc_str);
    let name = desc.name.strip_prefix("minecraft:").unwrap_or(&desc.name);
    if name == "composter" {
        return desc.get("level").and_then(|s| s.parse::<u8>().ok());
    }
    None
}

fn compile_from_sim(
    sim: &Simulation,
    inputs: &[Pos],
    outputs: &[Pos],
) -> Result<SimdCircuit, SimdCompileError> {
    if !sim.minecarts().is_empty()
        || !sim.entity_bodies().is_empty()
        || !sim.item_entities().is_empty()
    {
        return Err(SimdCompileError::DynamicEntities);
    }

    let mut world = sim.world().clone();
    let mut reg = sim.registry().clone();

    let mut raw_parts: Vec<Option<Part>> = vec![None; reg.len()];
    let mut node_list: Vec<(Pos, BlockKind, u8)> = Vec::new();
    let mut pos_to_id: HashMap<Pos, u32> = HashMap::new();

    // Deterministic coordinate scan order.
    let mut non_air: Vec<(Pos, StateId)> = sim.world().iter_non_air().collect();
    non_air.sort_by_key(|&(p, _)| (p.x, p.y, p.z));

    for (pos, sid) in non_air {
        let sidx = sid.raw() as usize;
        if raw_parts.len() <= sidx {
            raw_parts.resize(sidx + 1, None);
        }
        if raw_parts[sidx].is_none() {
            raw_parts[sidx] = Some(classify_block(pos, sid, &mut reg)?);
        }
        let part = raw_parts[sidx].unwrap();
        let desc = sim.registry().descriptor(sid).unwrap_or("");
        match part.kind {
            BlockKind::Repeater(..) => {
                let id = node_list.len() as u32;
                pos_to_id.insert(pos, id);
                let init = if desc.contains("powered=true") { 15 } else { 0 };
                node_list.push((pos, part.kind, init));
                world.set(pos, part.off);
            }
            BlockKind::Comparator(..) => {
                let id = node_list.len() as u32;
                pos_to_id.insert(pos, id);
                let init = sim
                    .comparator_outputs()
                    .get(&pos)
                    .copied()
                    .unwrap_or_else(|| if desc.contains("powered=true") { 15 } else { 0 });
                node_list.push((pos, part.kind, init));
                world.set(pos, part.off);
            }
            BlockKind::Torch(_) => {
                let id = node_list.len() as u32;
                pos_to_id.insert(pos, id);
                let init = if desc.contains("lit=true") { 15 } else { 0 };
                node_list.push((pos, part.kind, init));
                world.set(pos, part.off);
            }
            BlockKind::Lamp => {
                let id = node_list.len() as u32;
                pos_to_id.insert(pos, id);
                let init = if desc.contains("lit=true") { 15 } else { 0 };
                node_list.push((pos, part.kind, init));
                world.set(pos, part.off);
            }
            BlockKind::Lever => {
                let id = node_list.len() as u32;
                pos_to_id.insert(pos, id);
                let init = if desc.contains("powered=true") { 15 } else { 0 };
                node_list.push((pos, part.kind, init));
                world.set(pos, part.off);
            }
            BlockKind::Wire => {
                world.set(pos, part.off);
            }
            BlockKind::Passive | BlockKind::RedstoneBlock | BlockKind::Container => {}
        }
    }

    // Validate declared inputs are levers.
    let mut input_nodes = Vec::with_capacity(inputs.len());
    for &p in inputs {
        let Some(&nid) = pos_to_id.get(&p) else {
            return Err(SimdCompileError::InvalidInput(p));
        };
        if !matches!(node_list[nid as usize].1, BlockKind::Lever) {
            return Err(SimdCompileError::InvalidInput(p));
        }
        input_nodes.push(nid);
    }

    let rules = mc_tick::register_all(&mut reg, &mut Default::default());
    let mut parts = vec![
        Part {
            kind: BlockKind::Passive,
            off: StateId::AIR,
            on: StateId::AIR,
        };
        reg.len()
    ];
    for p in raw_parts.into_iter().flatten() {
        parts[p.off.raw() as usize] = p;
        parts[p.on.raw() as usize] = p;
    }

    let mut is_solid = vec![false; reg.len()];
    let mut probe_w = World::new(mc_tick::Bounds::new(Pos::new(0, 0, 0), Pos::new(0, 0, 0)));
    for (raw, slot) in is_solid.iter_mut().enumerate().skip(1) {
        let sid = StateId(raw as u16);
        probe_w.set(Pos::new(0, 0, 0), sid);
        *slot = rules.is_conductor(&probe_w, Pos::new(0, 0, 0));
    }

    let mut ex = Extractor {
        world,
        parts,
        is_solid,
        rules,
        outputs: ComparatorOutputs::default(),
        pos_to_id,
        feeds: HashMap::new(),
        paths: HashMap::new(),
        dust_visited: HashSet::new(),
        dust_q: VecDeque::new(),
    };

    let n = node_list.len();
    let mut nodes: Vec<SimdNode> = Vec::with_capacity(n);
    let mut fanout: Vec<Vec<u32>> = vec![Vec::new(); n];

    for (idx, &(pos, kind, init_output)) in node_list.iter().enumerate() {
        let id = idx as u32;
        let mut rear = Terms::default();
        let mut side = Terms::default();

        let node_kind = match kind {
            BlockKind::Lever => SimdNodeKind::Lever,
            BlockKind::Repeater(facing, delay_ticks) => {
                ex.sense_with_wires(pos.offset(facing), facing.opposite(), false, &mut rear);
                for sd in sides(facing) {
                    let sp = pos.offset(sd);
                    match ex.kind(sp) {
                        BlockKind::Repeater(f, _) | BlockKind::Comparator(f, _) if f == sd => {
                            if let Some(&src_id) = ex.pos_to_id.get(&sp) {
                                side.add_edge(src_id, 0);
                            }
                        }
                        _ => {}
                    }
                }
                let front = pos.offset(facing.opposite());
                let prioritize = match ex.kind(front) {
                    BlockKind::Repeater(f, _) | BlockKind::Comparator(f, _) => {
                        f != facing.opposite()
                    }
                    _ => false,
                };
                SimdNodeKind::Repeater {
                    delay_ticks,
                    prioritize,
                }
            }
            BlockKind::Comparator(facing, subtract) => {
                let rear_pos = pos.offset(facing);
                let container_direct = container_signal_at(sim, rear_pos);
                let container_through = if container_direct.is_none() && ex.solid(rear_pos) {
                    container_signal_at(sim, rear_pos.offset(facing))
                } else {
                    None
                };
                if container_direct.is_none() {
                    ex.sense_with_wires(rear_pos, facing.opposite(), false, &mut rear);
                }
                for sd in sides(facing) {
                    ex.sense_with_wires(pos.offset(sd), sd.opposite(), true, &mut side);
                }
                let front = pos.offset(facing.opposite());
                let prioritize = match ex.kind(front) {
                    BlockKind::Repeater(f, _) | BlockKind::Comparator(f, _) => {
                        f != facing.opposite()
                    }
                    _ => false,
                };
                SimdNodeKind::Comparator {
                    subtract,
                    prioritize,
                    container_direct,
                    container_through,
                }
            }
            BlockKind::Torch(att) => {
                ex.sense_with_wires(pos.offset(att), att.opposite(), false, &mut rear);
                SimdNodeKind::Torch
            }
            BlockKind::Lamp => {
                for d in ALL_DIRS {
                    ex.sense_with_wires(pos.offset(d), d.opposite(), false, &mut rear);
                }
                SimdNodeKind::Lamp
            }
            _ => unreachable!(),
        };

        rear.normalize();
        side.normalize();
        for &(src, _) in &rear.edges {
            fanout[src as usize].push(id);
        }
        for &(src, _) in &side.edges {
            fanout[src as usize].push(id);
        }

        nodes.push(SimdNode {
            pos,
            kind: node_kind,
            init_output,
            rear_const: rear.floor,
            side_const: side.floor,
            rear_edges: rear
                .edges
                .into_iter()
                .map(|(src, loss)| SimdEdge { src, loss })
                .collect(),
            side_edges: side
                .edges
                .into_iter()
                .map(|(src, loss)| SimdEdge { src, loss })
                .collect(),
            fanout: Vec::new(),
        });
    }

    for (i, mut f) in fanout.into_iter().enumerate() {
        f.sort_unstable();
        f.dedup();
        nodes[i].fanout = f;
    }

    // Reorder nodes in BFS order from levers outward so causal cascades fire
    // in topological order within shared `(tick, prio)` buckets.
    let mut order = Vec::with_capacity(n);
    let mut visited = vec![false; n];
    let mut q = VecDeque::new();
    for &nid in &input_nodes {
        if !visited[nid as usize] {
            visited[nid as usize] = true;
            q.push_back(nid);
        }
    }
    for i in 0..n {
        if !visited[i] && matches!(nodes[i].kind, SimdNodeKind::Lever) {
            visited[i] = true;
            q.push_back(i as u32);
        }
    }
    while let Some(u) = q.pop_front() {
        order.push(u);
        for &v in &nodes[u as usize].fanout {
            if !visited[v as usize] {
                visited[v as usize] = true;
                q.push_back(v);
            }
        }
    }
    for (i, &vis) in visited.iter().enumerate() {
        if !vis {
            order.push(i as u32);
        }
    }

    let mut old_to_new = vec![0u32; n];
    for (new_id, &old_id) in order.iter().enumerate() {
        old_to_new[old_id as usize] = new_id as u32;
    }

    let mut remapped_nodes = Vec::with_capacity(n);
    for &old_id in &order {
        let mut node = nodes[old_id as usize].clone();
        for e in &mut node.rear_edges {
            e.src = old_to_new[e.src as usize];
        }
        for e in &mut node.side_edges {
            e.src = old_to_new[e.src as usize];
        }
        for f in &mut node.fanout {
            *f = old_to_new[*f as usize];
        }
        node.fanout.sort_unstable();
        remapped_nodes.push(node);
    }

    let pos_to_node: HashMap<Pos, u32> = remapped_nodes
        .iter()
        .enumerate()
        .map(|(i, nd)| (nd.pos, i as u32))
        .collect();
    let remapped_inputs: Vec<u32> = input_nodes
        .iter()
        .map(|&old| old_to_new[old as usize])
        .collect();

    // Resolve output probes (gates, wires, or constant blocks).
    let mut output_probes = Vec::with_capacity(outputs.len());
    for &p in outputs {
        if !sim.world().contains(p) {
            return Err(SimdCompileError::InvalidOutput(p));
        }
        if let Some(&nid) = pos_to_node.get(&p) {
            output_probes.push(OutputProbe::Node(nid));
        } else {
            match ex.kind(p) {
                BlockKind::Wire => {
                    let dt = ex.dust_path(p);
                    let edges = dt
                        .edges
                        .into_iter()
                        .map(|(old_src, loss)| SimdEdge {
                            src: old_to_new[old_src as usize],
                            loss,
                        })
                        .collect();
                    output_probes.push(OutputProbe::Wire {
                        floor: dt.floor,
                        edges,
                    });
                }
                BlockKind::RedstoneBlock => output_probes.push(OutputProbe::Const(15)),
                _ => return Err(SimdCompileError::InvalidOutput(p)),
            }
        }
    }

    // Determine whether every signal is strictly digital `{0, 15}`.
    let pure_digital = is_circuit_pure_digital(&remapped_nodes, &output_probes);

    // Check if the circuit is an acyclic combinational DAG (no cycles, no locked repeaters).
    let topo_order = compute_combinational_topo(&remapped_nodes);
    let comb_program = if pure_digital {
        topo_order
            .as_ref()
            .map(|topo| lower_comb_program(&remapped_nodes, &remapped_inputs, &output_probes, topo))
    } else {
        None
    };

    Ok(SimdCircuit {
        nodes: remapped_nodes,
        pos_to_node,
        input_positions: inputs.to_vec(),
        input_nodes: remapped_inputs,
        output_positions: outputs.to_vec(),
        output_probes,
        pure_digital,
        comb_program,
        topo_order,
    })
}

fn is_circuit_pure_digital(nodes: &[SimdNode], probes: &[OutputProbe]) -> bool {
    for node in nodes {
        if node.init_output != 0 && node.init_output != 15 {
            return false;
        }
        if let SimdNodeKind::Comparator {
            container_direct,
            container_through,
            ..
        } = node.kind
        {
            if container_direct.is_some_and(|v| v != 0 && v != 15)
                || container_through.is_some_and(|v| v != 0 && v != 15)
            {
                return false;
            }
            if (1..15).contains(&node.rear_const) || (1..15).contains(&node.side_const) {
                return false;
            }
            if node.rear_edges.iter().any(|e| e.loss > 0)
                || node.side_edges.iter().any(|e| e.loss > 0)
            {
                return false;
            }
        }
    }
    for probe in probes {
        if let OutputProbe::Wire { floor, edges } = probe {
            if (1..15).contains(floor) || edges.iter().any(|e| e.loss > 0) {
                return false;
            }
        }
    }
    true
}

fn compute_combinational_topo(nodes: &[SimdNode]) -> Option<Vec<u32>> {
    // Reject side-locked repeaters (sequential state elements).
    for node in nodes {
        if matches!(node.kind, SimdNodeKind::Repeater { .. })
            && (!node.side_edges.is_empty() || node.side_const > 0)
        {
            return None;
        }
    }
    let n = nodes.len();
    let mut indeg = vec![0usize; n];
    for (i, node) in nodes.iter().enumerate() {
        let mut deps: Vec<u32> = node
            .rear_edges
            .iter()
            .chain(&node.side_edges)
            .map(|e| e.src)
            .collect();
        deps.sort_unstable();
        deps.dedup();
        indeg[i] = deps.len();
    }
    let mut q = VecDeque::new();
    for (i, &deg) in indeg.iter().enumerate() {
        if deg == 0 {
            q.push_back(i as u32);
        }
    }
    let mut topo = Vec::with_capacity(n);
    while let Some(u) = q.pop_front() {
        topo.push(u);
        for &v in &nodes[u as usize].fanout {
            indeg[v as usize] -= 1;
            if indeg[v as usize] == 0 {
                q.push_back(v);
            }
        }
    }
    if topo.len() == n {
        Some(topo)
    } else {
        None
    }
}

fn lower_comb_program(
    nodes: &[SimdNode],
    input_nodes: &[u32],
    probes: &[OutputProbe],
    topo: &[u32],
) -> CombProgram {
    let inputs = input_nodes.len();
    let mut ops: Vec<CombOp> = Vec::new();
    let mut node_slot = vec![0usize; nodes.len()];

    // Slot 0 = const 0, Slot 1 = const 1, Slots 2..2+inputs = declared levers.
    for (i, node) in nodes.iter().enumerate() {
        if matches!(node.kind, SimdNodeKind::Lever) {
            node_slot[i] = if node.init_output > 0 { 1 } else { 0 };
        }
    }
    for (i, &nid) in input_nodes.iter().enumerate() {
        node_slot[nid as usize] = 2 + i;
    }

    let mut emit = |op: CombOp| -> usize {
        let slot = 2 + inputs + ops.len();
        ops.push(op);
        slot
    };

    let reduce_or = |floor: u8,
                     edges: &[SimdEdge],
                     node_slot: &[usize],
                     emit: &mut dyn FnMut(CombOp) -> usize|
     -> usize {
        if floor > 0 {
            return 1;
        }
        let mut acc = 0usize;
        for e in edges {
            let s = node_slot[e.src as usize];
            if s == 1 {
                return 1;
            }
            if s == 0 {
                continue;
            }
            acc = if acc == 0 {
                s
            } else if acc == s {
                acc
            } else {
                emit(CombOp::Or(acc, s))
            };
        }
        acc
    };

    for &nid in topo {
        let node = &nodes[nid as usize];
        let slot = match node.kind {
            SimdNodeKind::Lever => node_slot[nid as usize],
            SimdNodeKind::Repeater { .. } | SimdNodeKind::Lamp => {
                reduce_or(node.rear_const, &node.rear_edges, &node_slot, &mut emit)
            }
            SimdNodeKind::Torch => {
                let r = reduce_or(node.rear_const, &node.rear_edges, &node_slot, &mut emit);
                if r == 0 {
                    1
                } else if r == 1 {
                    0
                } else {
                    emit(CombOp::Not(r))
                }
            }
            SimdNodeKind::Comparator {
                subtract,
                container_direct,
                ..
            } => {
                let rear = if let Some(c) = container_direct {
                    usize::from(c > 0)
                } else {
                    reduce_or(node.rear_const, &node.rear_edges, &node_slot, &mut emit)
                };
                if !subtract {
                    rear
                } else {
                    let side = reduce_or(node.side_const, &node.side_edges, &node_slot, &mut emit);
                    if rear == 0 || side == 1 {
                        0
                    } else if side == 0 {
                        rear
                    } else {
                        emit(CombOp::AndNot(rear, side))
                    }
                }
            }
        };
        node_slot[nid as usize] = slot;
    }

    let outputs = probes
        .iter()
        .map(|p| match p {
            OutputProbe::Node(nid) => node_slot[*nid as usize],
            OutputProbe::Const(c) => usize::from(*c > 0),
            OutputProbe::Wire { floor, edges } => {
                reduce_or(*floor, edges, &node_slot, &mut emit)
            }
        })
        .collect();

    // Ensure at least one op if needed is unnecessary; empty ops works directly!
    let _ = CombOp::Copy(0);
    CombProgram {
        inputs,
        ops,
        outputs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evolve::GeneSpace;
    use mc_tick::{intern_companions, register_all, Bounds, Simulation};

    fn make_sim(max_x: i32, max_y: i32, max_z: i32) -> Simulation {
        Simulation::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(max_x, max_y, max_z)))
    }

    fn finalize_sim(sim: &mut Simulation) {
        intern_companions(sim.registry_mut());
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
        sim.discard_recording();
    }

    /// Build a 6-input combinational redstone circuit with AND (De Morgan via
    /// two torches + dust + torch), OR (repeaters merging), and NOT stages
    /// driving 3 redstone lamps.
    fn make_combinational_logic_rig() -> (Simulation, Vec<Pos>, Vec<Pos>) {
        let mut sim = make_sim(14, 3, 12);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let rep = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
            .unwrap();
        let torch = sim
            .registry_mut()
            .intern("minecraft:redstone_wall_torch[facing=east,lit=true]")
            .unwrap();
        let wire = sim
            .registry_mut()
            .intern("minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]")
            .unwrap();
        let lamp = sim
            .registry_mut()
            .intern("minecraft:redstone_lamp[lit=false]")
            .unwrap();
        finalize_sim(&mut sim);

        for x in 0..=13 {
            for z in 0..=11 {
                sim.world_mut().set(Pos::new(x, 0, z), stone);
            }
        }

        // Inputs A=(1,1,1), B=(1,1,3), C=(1,1,5), D=(1,1,7), E=(1,1,9), F=(1,1,11)
        let inputs = vec![
            Pos::new(1, 1, 1),
            Pos::new(1, 1, 3),
            Pos::new(1, 1, 5),
            Pos::new(1, 1, 7),
            Pos::new(1, 1, 9),
            Pos::new(1, 1, 11),
        ];
        for &p in &inputs {
            sim.world_mut().set(p, lever);
        }

        // Output 0: AND(A, B) = NOR(NOT(A), NOT(B))
        // A -> rep(2,1,1) -> stone(3,1,1) -> wall_torch(4,1,1) -> wire(5,1,1..=3) -> rep(6,1,2) -> stone(7,1,2) -> wall_torch(8,1,2) -> lamp(9,1,2)
        sim.place_block(Pos::new(2, 1, 1), rep);
        sim.place_block(Pos::new(3, 1, 1), stone);
        sim.place_block(Pos::new(4, 1, 1), torch);
        sim.place_block(Pos::new(2, 1, 3), rep);
        sim.place_block(Pos::new(3, 1, 3), stone);
        sim.place_block(Pos::new(4, 1, 3), torch);
        for z in 1..=3 {
            sim.place_block(Pos::new(5, 1, z), wire);
        }
        sim.place_block(Pos::new(6, 1, 2), rep);
        sim.place_block(Pos::new(7, 1, 2), stone);
        sim.place_block(Pos::new(8, 1, 2), torch);
        sim.place_block(Pos::new(9, 1, 2), lamp);

        // Output 1: OR(C, D) via repeaters feeding common wire into lamp
        sim.place_block(Pos::new(2, 1, 5), rep);
        sim.place_block(Pos::new(2, 1, 7), rep);
        for z in 5..=7 {
            sim.place_block(Pos::new(3, 1, z), wire);
        }
        sim.place_block(Pos::new(4, 1, 6), rep);
        sim.place_block(Pos::new(5, 1, 6), lamp);

        // Output 2: NOT(E) OR F
        sim.place_block(Pos::new(2, 1, 9), rep);
        sim.place_block(Pos::new(3, 1, 9), stone);
        sim.place_block(Pos::new(4, 1, 9), torch);
        sim.place_block(Pos::new(2, 1, 11), rep);
        sim.place_block(Pos::new(3, 1, 11), rep);
        sim.place_block(Pos::new(4, 1, 11), rep);
        for z in 9..=11 {
            sim.place_block(Pos::new(5, 1, z), wire);
        }
        sim.place_block(Pos::new(6, 1, 10), rep);
        sim.place_block(Pos::new(7, 1, 10), lamp);

        // Settle initial wire shapes & torch outputs.
        sim.run_until_quiescent(40);
        let outputs = vec![Pos::new(9, 1, 2), Pos::new(5, 1, 6), Pos::new(7, 1, 10)];
        (sim, inputs, outputs)
    }

    #[test]
    fn bit_u4_arithmetic_exhaustive_256_pairs() {
        for a in 0u8..16 {
            for b in 0u8..16 {
                let va = bit_u4_splat(a);
                let vb = bit_u4_splat(b);
                let mx = bit_u4_extract_lane(bit_u4_max(va, vb), 0);
                let sb = bit_u4_extract_lane(bit_u4_sub(va, vb), 0);
                let cp = bit_u4_extract_lane(bit_u4_compare(va, vb), 0);
                let ge = (bit_u4_ge(va, vb) & 1) != 0;
                assert_eq!(mx, a.max(b), "max({a}, {b})");
                assert_eq!(sb, a.saturating_sub(b), "sub({a}, {b})");
                assert_eq!(cp, if a >= b { a } else { 0 }, "compare({a}, {b})");
                assert_eq!(ge, a >= b, "ge({a}, {b})");
            }
        }
    }

    #[test]
    fn combinational_64_and_256_match_mc_tick_bit_exact() {
        let (base_sim, inputs, outputs) = make_combinational_logic_rig();
        let circuit = SimdCircuit::compile(&base_sim, &inputs, &outputs).unwrap();
        assert!(circuit.is_pure_digital());
        assert!(circuit.is_combinational());

        // Pack all 64 truth-table combinations of the 6 inputs into 6 u64 lanes!
        let mut in64 = [0u64; 6];
        for vec_idx in 0..64usize {
            for (bit, slot) in in64.iter_mut().enumerate() {
                if ((vec_idx >> bit) & 1) != 0 {
                    *slot |= 1u64 << vec_idx;
                }
            }
        }
        let mut out64 = [0u64; 3];
        circuit.eval_combinational_64(&in64, &mut out64).unwrap();

        // Also test 256-lane unrolled path with 4 distinct permutations of the 64 vectors!
        let mut in256 = [[0u64; 4]; 6];
        for i in 0..6 {
            in256[i] = [in64[i], !in64[i], in64[i].rotate_left(13), in64[i].reverse_bits()];
        }
        let mut out256 = [[0u64; 4]; 3];
        circuit.eval_combinational_256(&in256, &mut out256).unwrap();

        // Verify all 64 truth-table vectors against real mc-tick Simulation!
        let cp = base_sim.checkpoint();
        let mut sim = base_sim;
        for vec_idx in 0..64usize {
            sim.restore(&cp);
            for (bit, &pos) in inputs.iter().enumerate() {
                if ((vec_idx >> bit) & 1) != 0 {
                    sim.use_block(pos);
                }
            }
            sim.run_until_quiescent(40);
            for (o, &pos) in outputs.iter().enumerate() {
                let desc = sim.registry().descriptor(sim.world().get(pos)).unwrap();
                let mc_lit = desc.contains("lit=true");
                let simd_lit = ((out64[o] >> vec_idx) & 1) != 0;
                assert_eq!(
                    simd_lit, mc_lit,
                    "64-lane mismatch at input={vec_idx:06b} output={o}"
                );
                let simd256_w0 = ((out256[o][0] >> vec_idx) & 1) != 0;
                assert_eq!(simd256_w0, mc_lit, "256-lane word0 mismatch");
            }
        }

        // Verify word 1 of 256-lane equals bit-inverted input truth table!
        for vec_idx in 0..64usize {
            let inv_idx = (!vec_idx) & 63;
            for o in 0..3 {
                assert_eq!(
                    ((out256[o][1] >> vec_idx) & 1),
                    ((out64[o] >> inv_idx) & 1),
                    "256-lane word1 mismatch at vec={vec_idx} out={o}"
                );
            }
        }
    }

    #[test]
    fn sequential_64_lane_mutated_repeater_delays_match_mc_tick_every_tick() {
        // 4-repeater chain: lever(1,1,1) -> rep(2,1,1)..rep(5,1,1) -> lamp(6,1,1)
        let mut sim = make_sim(8, 2, 2);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let rep = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
            .unwrap();
        let lamp = sim
            .registry_mut()
            .intern("minecraft:redstone_lamp[lit=false]")
            .unwrap();
        finalize_sim(&mut sim);
        for x in 1..=6 {
            sim.world_mut().set(Pos::new(x, 0, 1), stone);
        }
        sim.world_mut().set(Pos::new(1, 1, 1), lever);
        for x in 2..=5 {
            sim.world_mut().set(Pos::new(x, 1, 1), rep);
        }
        sim.world_mut().set(Pos::new(6, 1, 1), lamp);
        sim.run_until_quiescent(10);

        let space = GeneSpace::discover(&sim, false);
        assert_eq!(space.len(), 4);
        let resolved = space.prepare_simulation(&mut sim, [0, 0, 0]);
        let circuit =
            SimdCircuit::compile(&sim, &[Pos::new(1, 1, 1)], &[Pos::new(6, 1, 1)]).unwrap();

        // Generate 64 distinct repeater-delay genomes (4^3 = 64 combinations of first 3 repeaters, varying 4th).
        let genomes: Vec<Genome> = (0..64)
            .map(|k| Genome {
                alleles: vec![
                    (k & 3) as u8,
                    ((k >> 2) & 3) as u8,
                    ((k >> 4) & 3) as u8,
                    ((k + 1) & 3) as u8,
                ],
            })
            .collect();

        let mut simd = circuit.new_seq_state();
        simd.load_genomes(&circuit, &space, &genomes);
        // Flip lever ON at tick 0 across all 64 lanes, then OFF at tick 5 (tests pulse stretching & lamp 4-tick off delay!).
        simd.set_input_mask(&circuit, 0, !0u64);

        let mut simd_trace = vec![0u64; 45];
        for (t, slot) in simd_trace.iter_mut().enumerate() {
            if t == 5 {
                simd.set_input_mask(&circuit, 0, 0u64);
            }
            simd.step(&circuit);
            *slot = simd.output_mask(&circuit, 0);
        }

        // Verify ALL 64 mutated genomes at EVERY SINGLE TICK 0..45 against mc-tick!
        let base_cp = sim.checkpoint();
        for (lane, genome) in genomes.iter().enumerate() {
            sim.restore(&base_cp);
            space.apply_resolved(&mut sim, &resolved, genome);
            sim.use_block(Pos::new(1, 1, 1));
            for (t, &trace_mask) in simd_trace.iter().enumerate() {
                if t == 5 {
                    sim.use_block(Pos::new(1, 1, 1));
                }
                sim.step();
                let desc = sim
                    .registry()
                    .descriptor(sim.world().get(Pos::new(6, 1, 1)))
                    .unwrap();
                let mc_lit = desc.contains("lit=true");
                let simd_lit = ((trace_mask >> lane) & 1) != 0;
                assert_eq!(
                    simd_lit, mc_lit,
                    "tick-exact mismatch at lane={lane} alleles={:?} tick={t}",
                    genome.alleles
                );
            }
        }
    }

    #[test]
    fn sequential_repeater_lock_latch_matches_mc_tick_every_tick() {
        // Data lever(1,1,2) -> data_rep(2,1,2, facing=west) -> lamp(3,1,2)
        // Lock lever(2,1,0) -> lock_rep(2,1,1, facing=north) pointing south into side of data_rep(2,1,2)!
        let mut sim = make_sim(5, 2, 4);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let data_rep = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
            .unwrap();
        let lock_rep = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=1,facing=north,locked=false,powered=false]")
            .unwrap();
        let lamp = sim
            .registry_mut()
            .intern("minecraft:redstone_lamp[lit=false]")
            .unwrap();
        finalize_sim(&mut sim);
        for x in 0..=4 {
            for z in 0..=3 {
                sim.world_mut().set(Pos::new(x, 0, z), stone);
            }
        }
        let data_lever = Pos::new(1, 1, 2);
        let lock_lever = Pos::new(2, 1, 0);
        let lamp_pos = Pos::new(3, 1, 2);
        sim.world_mut().set(data_lever, lever);
        sim.world_mut().set(Pos::new(2, 1, 2), data_rep);
        sim.world_mut().set(lamp_pos, lamp);
        sim.world_mut().set(lock_lever, lever);
        sim.world_mut().set(Pos::new(2, 1, 1), lock_rep);
        sim.run_until_quiescent(10);

        let circuit = SimdCircuit::compile(&sim, &[data_lever, lock_lever], &[lamp_pos]).unwrap();
        assert!(!circuit.is_combinational(), "locked repeater must be sequential");

        // Run a multi-phase lock sequence:
        // t=0: data=1; t=4: lock=1; t=8: data=0 (must HOLD 1 while locked!); t=14: lock=0 (must drop!)
        let mut simd = circuit.new_seq_state();
        for t in 0..24 {
            match t {
                0 => {
                    sim.use_block(data_lever);
                    simd.set_input_mask(&circuit, 0, !0u64);
                }
                4 => {
                    sim.use_block(lock_lever);
                    simd.set_input_mask(&circuit, 1, !0u64);
                }
                8 => {
                    sim.use_block(data_lever);
                    simd.set_input_mask(&circuit, 0, 0u64);
                }
                14 => {
                    sim.use_block(lock_lever);
                    simd.set_input_mask(&circuit, 1, 0u64);
                }
                _ => {}
            }
            sim.step();
            simd.step(&circuit);

            let mc_lit = sim
                .registry()
                .descriptor(sim.world().get(lamp_pos))
                .unwrap()
                .contains("lit=true");
            let simd_lit = (simd.output_mask(&circuit, 0) & 1) != 0;
            assert_eq!(simd_lit, mc_lit, "lock latch mismatch at tick={t}");
        }
    }

    #[test]
    fn analog_comparator_compare_and_subtract_match_mc_tick() {
        // Rear lever(1,1,2) -> wire(2,1,2)..wire(4,1,2) (strength 13 at (4,1,2)) -> comparator(5,1,2, facing=west) -> wire(6,1,2)
        // Side lever(5,1,0) -> wire(5,1,1) (strength 14) -> side of comparator(5,1,2)
        // Also test a weaker side signal: side lever(5,1,5) -> wire(5,1,4)..wire(5,1,3) (strength 12)
        let mut sim = make_sim(8, 2, 7);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let wire = sim
            .registry_mut()
            .intern("minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]")
            .unwrap();
        let cmp = sim
            .registry_mut()
            .intern("minecraft:comparator[facing=west,mode=compare,powered=false]")
            .unwrap();
        finalize_sim(&mut sim);
        for x in 0..=7 {
            for z in 0..=6 {
                sim.world_mut().set(Pos::new(x, 0, z), stone);
            }
        }
        let rear_lever = Pos::new(1, 1, 2);
        let side_hi = Pos::new(5, 1, 0);
        let side_lo = Pos::new(5, 1, 6);
        let cmp_pos = Pos::new(5, 1, 2);

        sim.world_mut().set(rear_lever, lever);
        for x in 2..=4 {
            sim.world_mut().set(Pos::new(x, 1, 2), wire);
        }
        sim.world_mut().set(cmp_pos, cmp);
        sim.world_mut().set(Pos::new(6, 1, 2), wire);
        sim.world_mut().set(side_hi, lever);
        sim.world_mut().set(Pos::new(5, 1, 1), wire);
        sim.world_mut().set(side_lo, lever);
        for z in 3..=5 {
            sim.world_mut().set(Pos::new(5, 1, z), wire);
        }
        sim.run_until_quiescent(10);

        let space = GeneSpace::discover(&sim, true);
        assert_eq!(space.len(), 1);
        let resolved = space.prepare_simulation(&mut sim, [0, 0, 0]);

        let circuit =
            SimdCircuit::compile(&sim, &[rear_lever, side_hi, side_lo], &[cmp_pos]).unwrap();
        assert!(!circuit.is_pure_digital(), "attenuated comparator must use 4-bit analog path");

        // Evaluate 16 lanes = 8 input combinations × 2 comparator modes (compare vs subtract)!
        let mut simd = circuit.new_seq_state();
        let mut sub_mask = 0u64;
        let mut in_masks = [0u64; 3];
        for lane in 0..16usize {
            let mode_sub = (lane >> 3) & 1 != 0;
            if mode_sub {
                sub_mask |= 1u64 << lane;
            }
            for (bit, mask_slot) in in_masks.iter_mut().enumerate() {
                if ((lane >> bit) & 1) != 0 {
                    *mask_slot |= 1u64 << lane;
                }
            }
        }
        let cmp_nid = circuit.node_at(cmp_pos).unwrap() as usize;
        simd.set_comparator_subtract_mask(cmp_nid, sub_mask);
        for (i, &mask) in in_masks.iter().enumerate() {
            simd.set_input_mask(&circuit, i, mask);
        }
        simd.run_until_quiescent(&circuit, 20);

        let base_cp = sim.checkpoint();
        for lane in 0..16usize {
            let mode_sub = (lane >> 3) & 1 != 0;
            sim.restore(&base_cp);
            let genome = Genome {
                alleles: vec![u8::from(mode_sub)],
            };
            space.apply_resolved(&mut sim, &resolved, &genome);
            for (bit, &lp) in [rear_lever, side_hi, side_lo].iter().enumerate() {
                if ((lane >> bit) & 1) != 0 {
                    sim.use_block(lp);
                }
            }
            sim.run_until_quiescent(20);
            let mc_out = sim.comparator_outputs().get(&cmp_pos).copied().unwrap_or(0);
            let simd_out = simd.output_analog(&circuit, 0, lane);
            assert_eq!(
                simd_out, mc_out,
                "analog comparator mismatch at lane={lane} sub={mode_sub}"
            );
        }
    }

    #[test]
    fn parallel_256_combinational_and_seq_batch_256_match_64_lane_exact() {
        let (base_sim, inputs, outputs) = make_combinational_logic_rig();
        let circuit = SimdCircuit::compile(&base_sim, &inputs, &outputs).unwrap();
        let auto = SimdCircuit::compile_auto(&base_sim).unwrap();
        assert_eq!(auto.num_inputs(), inputs.len());
        assert_eq!(auto.num_outputs(), outputs.len());

        // Build 32 batches × 256 lanes = 8,192 distinct pseudo-random input vectors.
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next_u64 = || {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            x
        };
        let batches: Vec<Vec<[u64; 4]>> = (0..32)
            .map(|_| {
                (0..inputs.len())
                    .map(|_| [next_u64(), next_u64(), next_u64(), next_u64()])
                    .collect()
            })
            .collect();

        let par_out = circuit
            .eval_combinational_256_parallel(&batches, 4)
            .unwrap();
        assert_eq!(par_out.len(), 32);

        let mut seq_out = vec![[0u64; 4]; outputs.len()];
        for (b_idx, batch) in batches.iter().enumerate() {
            circuit.eval_combinational_256(batch, &mut seq_out).unwrap();
            assert_eq!(par_out[b_idx], seq_out, "parallel 256-lane mismatch at batch {b_idx}");
        }

        // Verify SimdSeqBatch256 produces identical outputs to settled combinational_256!
        let mut seq256 = circuit.new_seq_batch_256();
        for (i, &w) in batches[0].iter().enumerate() {
            seq256.set_input_256(&circuit, i, w);
        }
        seq256.run_until_quiescent(&circuit, 40);
        for (o, &expected_word) in par_out[0].iter().enumerate() {
            assert_eq!(
                seq256.output_256(&circuit, o),
                expected_word,
                "SimdSeqBatch256 vs combinational_256 mismatch at output {o}"
            );
        }
    }

    #[test]
    fn compile_rejects_dynamic_piston_blocks_cleanly() {
        let mut sim = make_sim(4, 2, 4);
        let piston = sim
            .registry_mut()
            .intern("minecraft:sticky_piston[extended=false,facing=east]")
            .unwrap();
        finalize_sim(&mut sim);
        sim.world_mut().set(Pos::new(1, 1, 1), piston);
        let err = SimdCircuit::compile_auto(&sim).unwrap_err();
        assert!(matches!(
            err,
            SimdCompileError::UnsupportedBlock { ref block, .. } if block == "sticky_piston"
        ));
    }
}
