//! A level-sensitive model of side-locked repeaters. Every call is a
//! separate settled phase. This deliberately has no sub-phase pulse model.
use super::*;

pub(crate) struct Phase {
    machine: Native,
    held: Vec<usize>,
    ops: usize,
}
impl Phase {
    pub(crate) fn new(plan: Circuit, held: Vec<usize>) -> Result<Self, String> {
        let ops = plan.operations();
        Ok(Self {
            machine: Native::compile(plan)?,
            held,
            ops,
        })
    }
}

/// Two native circuits linked by the powered state of side-locked repeaters.
/// Assumes a single external clock, stable data and a long enough settling
/// interval per phase. Use mc-tick for hazards, timing and asynchronous logic.
pub struct Clocked {
    phases: [Phase; 2],
    initial: Vec<bool>,
    state: Vec<bool>,
    inputs: usize,
    probes: usize,
}
impl Snapshot {
    /// Compile both clock levels. Data inputs exclude the low clock lever.
    pub fn compile_clocked(
        self,
        inputs: &[Pos],
        clock: Pos,
        probes: &[Pos],
    ) -> Result<Clocked, String> {
        trace::clocked(self, inputs, clock, probes)
    }
}
impl Clocked {
    pub(crate) fn new(
        low: Phase,
        high: Phase,
        initial: Vec<bool>,
        inputs: usize,
        probes: usize,
    ) -> Self {
        Self {
            phases: [low, high],
            state: initial.clone(),
            initial,
            inputs,
            probes,
        }
    }
    /// Capture a private copy of a settled, clock-low world and compile it.
    pub fn compile(
        sim: &Simulation,
        inputs: &[Pos],
        clock: Pos,
        probes: &[Pos],
    ) -> Result<Self, String> {
        Snapshot::capture(sim)?.compile_clocked(inputs, clock, probes)
    }
    /// Restore the initial repeater state without recompiling.
    pub fn reset(&mut self) {
        self.state.copy_from_slice(&self.initial)
    }
    /// Number of potentially lockable repeaters, including both halves of a DFF.
    pub fn storage_elements(&self) -> usize {
        self.state.len()
    }
    /// Number of primitive operations in the low and high programs combined.
    pub fn operations(&self) -> usize {
        self.phases.iter().map(|p| p.ops).sum()
    }
    /// Size of the generated machine instructions for both phases.
    pub fn code_bytes(&self) -> usize {
        self.phases.iter().map(|p| p.machine.code_bytes()).sum()
    }
    /// Settle the selected clock level and update every latch atomically.
    /// Repeated calls at the same level let data change while a latch holds.
    pub fn phase(&mut self, high: bool, data: &[bool], out: &mut [u8]) -> Result<(), String> {
        if data.len() != self.inputs || out.len() != self.probes {
            return Err("wrong clocked pin width".into());
        }
        let phase = &mut self.phases[usize::from(high)];
        phase
            .machine
            .eval_clocked_phase(data, &phase.held, &mut self.state, out)
    }
    /// Present data while low, then clock high. Returns the high-phase probes.
    pub fn cycle(&mut self, data: &[bool], out: &mut [u8]) -> Result<(), String> {
        self.phase(false, data, out)?;
        self.phase(true, data, out)
    }
}
