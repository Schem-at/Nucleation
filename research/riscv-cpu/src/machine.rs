//! Runs the wired computer in `mc-tick-jit`, touching nothing but its levers.
//!
//! `mc-tick` places the blocks and lets them settle, `mc-tick-jit` compiles the world it finds.
//! Registers, PC and memory are read from the blocks that hold them.

use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};

use mc_tick::{Pos, Simulation};
use mc_tick_jit::{NativeTickGraph, TickGraph, NATIVE_JIT_NODE_THRESHOLD};

use crate::contract::{add, neg, BuiltTile, P3};
use crate::cpu::BuiltCpu;
use crate::verify::{load, with_levers, Levers};

/// The registers a program left behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub pc: u32,
    pub registers: [u32; 32],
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
        let first = *blocks.keys().next().ok_or("no blocks")?;
        let low = |a: P3, b: &P3| (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2));
        let origin = blocks.keys().fold(first, low);
        let sim = load(blocks, origin)?;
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
    pub fn save(&mut self, blocks: &mut BTreeMap<P3, String>) {
        self.jit.sync_to_sim(&mut self.sim);
        for (&p, block) in blocks {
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
    pub fn load(cpu: &BuiltCpu) -> Result<Self, String> {
        Ok(Self {
            engine: Engine::load(&cpu.tile.blocks)?,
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

    /// Write the state of all blocks back into the schematic.
    pub fn save(&mut self, cpu: &mut BuiltCpu) {
        self.engine.save(&mut cpu.tile.blocks);
    }
}
