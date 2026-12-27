//! Runs the wired computer in `mc-tick-jit`, touching nothing but its levers.
//!
//! `mc-tick` places the blocks and lets them settle, `mc-tick-jit` compiles the world it finds.
//! Registers, PC and memory are read from the blocks that hold them.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Deref, DerefMut};

use mc_tick::{Pos, Simulation};
use mc_tick_jit::{NativeTickGraph, TickGraph, NATIVE_JIT_NODE_THRESHOLD};

use crate::assembly::{flipped, Flip};
use crate::contract::{add, neg, BuiltTile, P3};
use crate::cpu::BuiltCpu;
use crate::gpu_link::{gpu::PHASE_GT, index::FB_CMD, CMD_SWAP};
use crate::parts;
use crate::verify::{load, resume, signals, with_levers, Levers};

/// The registers a program left behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub pc: u32,
    pub registers: [u32; 32],
}

fn lowest(blocks: &BTreeMap<P3, String>) -> Result<P3, String> {
    let first = *blocks.keys().next().ok_or("no blocks")?;
    let low = |a: P3, b: &P3| (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2));
    Ok(blocks.keys().fold(first, low))
}

/// Blocks running in `mc-tick-jit`.
pub struct Engine {
    sim: Simulation,
    jit: NativeTickGraph,
    origin: P3,
    /// When which lever was flipped, for [`Engine::replay`].
    flips: Vec<(u64, Pos)>,
}

impl Engine {
    /// Place the blocks and wait for them to settle.
    pub fn load(blocks: &BTreeMap<P3, String>) -> Result<Self, String> {
        let origin = lowest(blocks)?;
        Self::start(load(blocks, origin)?, origin)
    }

    /// Go on from the state the blocks are in. Only those in `changed` were touched since.
    pub fn resume(tile: &BuiltTile, changed: &BTreeSet<P3>) -> Result<Self, String> {
        let origin = lowest(&tile.blocks)?;
        Self::start(resume(tile, origin, changed)?, origin)
    }

    fn start(sim: Simulation, origin: P3) -> Result<Self, String> {
        if !sim.is_quiescent() {
            return Err("the blocks did not settle".into());
        }
        let graph = TickGraph::compile(&sim).map_err(|e| format!("jit graph: {e}"))?;
        // Only the hot gates are compiled ahead; the rest follow when they turn out to be busy.
        let jit = NativeTickGraph::compile(graph, NATIVE_JIT_NODE_THRESHOLD)
            .map_err(|e| format!("jit native: {e}"))?;
        Ok(Self {
            sim,
            jit,
            origin,
            flips: Vec::new(),
        })
    }

    pub fn gate_count(&self) -> usize {
        self.jit.total_gate_count()
    }

    /// Game ticks since the blocks were loaded.
    pub fn now(&self) -> u64 {
        self.jit.tick_count()
    }

    pub fn tick(&mut self, gt: u64) {
        self.jit.run(gt);
    }

    fn local(&self, p: P3) -> Pos {
        let (x, y, z) = add(p, neg(self.origin));
        Pos::new(x, y, z)
    }

    /// Flip a lever.
    pub fn flip(&mut self, lever: P3) -> Result<(), String> {
        let at = self.local(lever);
        self.flips.push((self.now(), at));
        self.jit
            .use_block(at)
            .map_err(|e| format!("lever {lever:?}: {e}"))
    }

    /// Whether the block carries a signal: a lit lamp or bulb, a powered repeater.
    pub fn is_on(&self, p: P3) -> bool {
        let at = self.local(p);
        self.jit
            .read_pos(at)
            .unwrap_or_else(|| panic!("no gate at {p:?}"))
            > 0
    }

    pub fn word(&self, bits: &[P3]) -> u32 {
        bits.iter()
            .enumerate()
            .fold(0, |w, (b, &p)| w | u32::from(self.is_on(p)) << b)
    }

    /// Repeat everything since the start in `mc-tick`, with the same levers at the same ticks, and
    /// compare all gates. Returns how many there are.
    pub fn replay(mut self) -> Result<usize, String> {
        let end = self.now();
        let mut now = 0;
        for (tick, lever) in std::mem::take(&mut self.flips) {
            for _ in now..tick {
                self.sim.step();
            }
            now = tick;
            self.sim.use_block(lever);
        }
        for _ in now..end {
            self.sim.step();
        }
        let gates = self.jit.all_gates().to_vec();
        for &(pos, gate) in &gates {
            let native = self.jit.read_gate(gate);
            let id = self.sim.world().get(pos);
            let state = self.sim.registry().descriptor(id).unwrap_or("nothing");
            let on = ["powered=true", "lit=true"]
                .iter()
                .any(|s| state.contains(s));
            if on != (native > 0) {
                return Err(format!("{state} at {pos:?} is {native} in mc-tick-jit"));
            }
        }
        Ok(gates.len())
    }

    /// Write the state of all blocks back.
    pub fn save(&mut self, tile: &mut BuiltTile) {
        self.jit.sync_to_sim(&mut self.sim);
        tile.signals = signals(&self.sim, self.origin);
        for (&p, block) in &mut tile.blocks {
            let id = self.sim.world().get(self.local(p));
            if let Some(d) = self.sim.registry().descriptor(id) {
                if block != d {
                    *block = d.to_string();
                }
            }
        }
    }
}

/// A tile on its own, with levers on its input pins.
pub struct TileRun {
    engine: Engine,
    levers: Levers,
    outputs: BTreeMap<String, Vec<P3>>,
}

impl TileRun {
    pub fn load(tile: &BuiltTile) -> Result<Self, String> {
        let (blocks, levers) = with_levers(tile, &[])?;
        Ok(Self {
            engine: Engine::load(&blocks)?,
            levers,
            outputs: tile.outputs.clone(),
        })
    }

    pub fn set(&mut self, port: &str, value: u32) -> Result<(), String> {
        let levers = self
            .levers
            .get_mut(port)
            .ok_or(format!("no input {port}"))?;
        for (b, (lever, on)) in levers.iter_mut().enumerate() {
            if *on != (value >> b & 1 == 1) {
                *on = !*on;
                self.engine.flip(*lever)?;
            }
        }
        Ok(())
    }

    pub fn read(&self, port: &str) -> u32 {
        self.engine.word(&self.outputs[port])
    }
}

impl Deref for TileRun {
    type Target = Engine;
    fn deref(&self) -> &Engine {
        &self.engine
    }
}

impl DerefMut for TileRun {
    fn deref_mut(&mut self) -> &mut Engine {
        &mut self.engine
    }
}

/// Give all blocks of a machine with GPU the state they have at rest.
///
/// Blocks that are pasted in some other state send pulses around until they agree. The CPU forgets
/// them at the first reset, but the GPU has none, and may have been clocked by then. And each pulse that
/// reaches a bulb of the wall turns it over, while the memory behind it stays as it was. So the GPU gets
/// the state of one on its own, as its builder drew it, that sees the same inputs and never saw a clock.
pub(crate) fn settle(cpu: &mut BuiltCpu, flip: Flip) -> Result<(), String> {
    let mut m = Machine {
        engine: Engine::load(&cpu.tile.blocks)?,
        run: false,
        reset: false,
    };
    m.save(cpu);
    // Which pulses there are depends on the order of the blocks, so it is turned only afterwards.
    let mut gpu = parts::gpu_with_levers();
    let mut alone = TileRun::load(&gpu)?;
    for (signal, port) in [
        ("gpu_addr", "addr"),
        ("gpu_wdata", "wdata"),
        ("gpu_we", "we"),
        ("gpu_re", "re"),
    ] {
        alone.set(port, m.word(&cpu.probes.signals[signal]))?;
    }
    if m.word(&cpu.probes.signals["gpu_clk"]) != 0 {
        return Err("the clock of the GPU does not rest low".into());
    }
    drop(m);
    alone.tick(2_000);
    alone.save(&mut gpu);
    drop(alone);
    let corner = cpu.placed["gpu"].0;
    let gpu = flipped(gpu, flip);
    for (p, block) in gpu.blocks {
        // Where the levers stood the wires of the machine end.
        if block.contains("lever") {
            continue;
        }
        let kind = |b: &str| b.split('[').next().map(str::to_string);
        let at = add(p, corner);
        match cpu.tile.blocks.get_mut(&at) {
            Some(b) if kind(b) == kind(&block) => *b = block,
            other => return Err(format!("{block} of the GPU at {p:?} is {other:?} here")),
        }
        match gpu.signals.get(&p) {
            Some(&n) => cpu.tile.signals.insert(at, n),
            None => cpu.tile.signals.remove(&at),
        };
    }
    let lit = |p: &&P3| cpu.tile.blocks[p].contains("lit=true");
    match cpu.probes.pixels.iter().filter(lit).count() {
        0 => Ok(()),
        lit => Err(format!(
            "{lit} pixels are lit on a wall that nothing was drawn on"
        )),
    }
}

/// The computer.
pub struct Machine {
    engine: Engine,
    run: bool,
    reset: bool,
}

impl Deref for Machine {
    type Target = Engine;
    fn deref(&self) -> &Engine {
        &self.engine
    }
}

impl DerefMut for Machine {
    fn deref_mut(&mut self) -> &mut Engine {
        &mut self.engine
    }
}

impl Machine {
    /// Paste the schematic and wait for it to settle.
    ///
    /// The core takes any paste. The machine with GPU is at rest already and has to be pasted without
    /// block updates, or the wall would show its pulses; only what was flashed is updated.
    pub fn load(cpu: &BuiltCpu) -> Result<Self, String> {
        Ok(Self {
            engine: if cpu.config.include_gpu {
                Engine::resume(&cpu.tile, &cpu.flashed)?
            } else {
                Engine::load(&cpu.tile.blocks)?
            },
            run: false,
            reset: false,
        })
    }

    /// See [`Engine::replay`].
    pub fn replay(self) -> Result<usize, String> {
        self.engine.replay()
    }

    pub fn set_run(&mut self, cpu: &BuiltCpu, on: bool) -> Result<(), String> {
        if self.run != on {
            self.run = on;
            self.flip(cpu.probes.run_lever)?;
        }
        Ok(())
    }

    pub fn set_reset(&mut self, cpu: &BuiltCpu, on: bool) -> Result<(), String> {
        if self.reset != on {
            self.reset = on;
            self.flip(cpu.probes.reset_lever)?;
        }
        Ok(())
    }

    /// Press and release RESET, and let the reset cycle finish.
    pub fn tap_reset(&mut self, cpu: &BuiltCpu) -> Result<(), String> {
        self.set_reset(cpu, true)?;
        self.tick(20);
        self.set_reset(cpu, false)?;
        self.tick(2 * u64::from(cpu.config.clock.period()));
        Ok(())
    }

    pub fn state(&self, cpu: &BuiltCpu) -> State {
        let mut registers = [0; 32];
        for (r, bits) in cpu.probes.registers.iter().enumerate() {
            registers[r] = self.word(bits);
        }
        State {
            pc: self.word(&cpu.probes.pc),
            registers,
        }
    }

    pub fn dmem_word(&self, cpu: &BuiltCpu, word: usize) -> u32 {
        let bits: Vec<P3> = (0..32).map(|b| cpu.dmem_cell(word, b)).collect();
        self.word(&bits)
    }

    /// Tick until the HALT lamp lights. Returns the game ticks that took.
    pub fn run_until_halt(&mut self, cpu: &BuiltCpu, budget: u64) -> Result<u64, String> {
        let start = self.now();
        let step = u64::from(cpu.config.clock.period()) / 4;
        while !self.is_on(cpu.probes.halt_lamp) {
            if self.now() - start > budget {
                return Err(format!(
                    "no HALT after {budget} gt, PC is {:08x}",
                    self.word(&cpu.probes.pc)
                ));
            }
            self.tick(step);
        }
        Ok(self.now() - start)
    }

    /// Whether each pixel of the wall is lit, row by row from the top left.
    pub fn screen(&self, cpu: &BuiltCpu) -> Vec<bool> {
        cpu.probes.pixels.iter().map(|&p| self.is_on(p)).collect()
    }

    /// Tick until the GPU is clocked with the command to show the next frame, which is when this one
    /// is complete. Returns every store it was clocked with, as register and value.
    pub fn run_until_swap(
        &mut self,
        cpu: &BuiltCpu,
        budget: u64,
    ) -> Result<Vec<(u32, u32)>, String> {
        let pins = |name: &str| &cpu.probes.signals[name][..];
        let (clk, we) = (pins("gpu_clk"), pins("gpu_we"));
        let (addr, wdata) = (pins("gpu_addr"), pins("gpu_wdata"));
        let start = self.now();
        let mut stores = Vec::new();
        let mut was = self.word(clk) == 1;
        while self.now() - start < budget {
            // A fraction of a phase of the clock.
            self.tick(u64::from(PHASE_GT) / 4);
            let up = self.word(clk) == 1;
            if up && !was && self.word(we) == 1 {
                stores.push((self.word(addr), self.word(wdata)));
                if stores.last() == Some(&(FB_CMD, CMD_SWAP)) {
                    return Ok(stores);
                }
            }
            was = up;
        }
        Err(format!("no frame after {budget} gt"))
    }

    /// Write the state of all blocks back into the schematic.
    pub fn save(&mut self, cpu: &mut BuiltCpu) {
        self.engine.save(&mut cpu.tile);
        cpu.flashed.clear();
    }
}
