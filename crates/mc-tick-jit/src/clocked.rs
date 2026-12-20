//! A level-sensitive model of side-locked repeaters. Every call is a
//! separate settled phase. This deliberately has no sub-phase pulse model.
use super::*;

/// Portable traced circuit for a single clock phase (`clock = low` or `clock = high`).
#[derive(Clone)]
pub struct ClockedPhasePlan {
    /// Compiled combinational circuit taking `[data..., held_latches...]` and
    /// outputting `[probes..., all_next_latches...]`.
    pub circuit: Circuit,
    /// Indices into the latch state vector supplied as extra inputs after `data`.
    pub held: Vec<usize>,
}

/// Backend-neutral two-phase clocked plan usable by CPU ([`Clocked`]) and
/// GPU ([`crate::GpuClocked`]) executors.
#[derive(Clone)]
pub struct ClockedPlan {
    pub low: ClockedPhasePlan,
    pub high: ClockedPhasePlan,
    /// Initial powered state of every side-locked repeater captured at clock-low.
    pub initial: Vec<bool>,
    /// Number of external data lever inputs (excluding clock).
    pub inputs: usize,
    /// Number of user-requested probe outputs.
    pub probes: usize,
}

impl ClockedPlan {
    /// Capture a private copy of a settled, clock-low world and trace both phases.
    pub fn compile(
        sim: &Simulation,
        inputs: &[Pos],
        clock: Pos,
        probes: &[Pos],
    ) -> Result<Self, CompileError> {
        Snapshot::capture(sim)?.compile_clocked_plan(inputs, clock, probes)
    }

    /// Number of side-locked repeaters tracked across clock phases.
    pub fn storage_elements(&self) -> usize {
        self.initial.len()
    }

    /// Total primitive IR operations across both clock phases.
    pub fn operations(&self) -> usize {
        self.low.circuit.operations() + self.high.circuit.operations()
    }
}

#[cfg(feature = "native")]
struct Phase {
    machine: Native,
    held: Vec<usize>,
    ops: usize,
}

#[cfg(feature = "native")]
impl Phase {
    fn new(plan: ClockedPhasePlan) -> Result<Self, CompileError> {
        let ops = plan.circuit.operations();
        Ok(Self {
            machine: Native::compile(plan.circuit).map_err(CompileError::Codegen)?,
            held: plan.held,
            ops,
        })
    }
}

/// Two native circuits linked by the powered state of side-locked repeaters.
/// Assumes a single external clock, stable data and a long enough settling
/// interval per phase. Use mc-tick for hazards, timing and asynchronous logic.
#[cfg(feature = "native")]
pub struct Clocked {
    phases: [Phase; 2],
    initial: Vec<bool>,
    state: Vec<bool>,
    inputs: usize,
    probes: usize,
}

#[cfg(feature = "native")]
impl Snapshot {
    /// Compile both clock levels to native CPU code. Data inputs exclude the low clock lever.
    pub fn compile_clocked(
        self,
        inputs: &[Pos],
        clock: Pos,
        probes: &[Pos],
    ) -> Result<Clocked, CompileError> {
        let plan = self.compile_clocked_plan(inputs, clock, probes)?;
        Clocked::from_plan(plan)
    }
}

#[cfg(feature = "native")]
impl Clocked {
    /// Lower an already-traced [`ClockedPlan`] to native Cranelift CPU kernels.
    pub fn from_plan(plan: ClockedPlan) -> Result<Self, CompileError> {
        let low = Phase::new(plan.low)?;
        let high = Phase::new(plan.high)?;
        Ok(Self {
            phases: [low, high],
            state: plan.initial.clone(),
            initial: plan.initial,
            inputs: plan.inputs,
            probes: plan.probes,
        })
    }

    /// Capture a private copy of a settled, clock-low world and compile it.
    pub fn compile(
        sim: &Simulation,
        inputs: &[Pos],
        clock: Pos,
        probes: &[Pos],
    ) -> Result<Self, CompileError> {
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
    pub fn phase(&mut self, high: bool, data: &[bool], out: &mut [u8]) -> Result<(), CompileError> {
        if data.len() != self.inputs || out.len() != self.probes {
            return Err(CompileError::WidthMismatch {
                expected_inputs: self.inputs,
                got_inputs: data.len(),
                expected_outputs: self.probes,
                got_outputs: out.len(),
            });
        }
        let phase = &mut self.phases[usize::from(high)];
        phase
            .machine
            .eval_clocked_phase(data, &phase.held, &mut self.state, out)
            .map_err(CompileError::from)
    }
    /// Present data while low, then clock high. Returns the high-phase probes.
    pub fn cycle(&mut self, data: &[bool], out: &mut [u8]) -> Result<(), CompileError> {
        self.phase(false, data, out)?;
        self.phase(true, data, out)
    }
}
