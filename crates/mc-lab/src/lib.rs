//! Composable verification, fuzzing, and replay toolbox on top of [`mc_tick`].
//!
//! Built around four orthogonal primitives so every verification tool is a thin
//! composition rather than a bespoke simulation loop:
//!
//! 1. [`Scenario`] — self-contained serializable recipe (`origin`, `rng_seed`,
//!    timed [`Action`]s, settle horizon) that reproduces any run bit-for-bit.
//! 2. [`sweep`] — composable [`Perturbation`] generators (`seed_sweep`,
//!    `origin_sweep`, `spam_click_sweep`, `cartesian_product`).
//! 3. [`check`] — reusable invariants ([`NoRefusal`], [`MustSettle`],
//!    [`ItemConservation`], [`NoEscapedItems`], [`NoLingeringItems`],
//!    [`ReturnToBaseline`]) that emit deduplicated failure signatures.
//! 4. [`LabRunner`] — multi-core work-stealing runner with zero-allocation
//!    per-thread [`mc_tick::Checkpoint`] reuse and deterministic [`LabRunner::replay`].

#![cfg_attr(not(feature = "jit"), forbid(unsafe_code))]
#![cfg_attr(feature = "jit", deny(unsafe_code))]

pub mod check;
pub mod evolve;
#[cfg(feature = "gpu")]
pub mod gpu_batch;
#[cfg(feature = "jit")]
pub mod jit_simd;
pub mod mass_fuzz;
pub mod runner;
pub mod scenario;
pub mod simd_batch;
pub mod slimestone;
pub mod structural;
pub mod sweep;

/// The most worker threads a sweep or evolution starts, whatever it is asked for:
/// far beyond any machine's cores, far below where the system refuses to start more.
pub const MAX_THREADS: usize = 1024;

pub use check::{
    Baseline, Check, CheckFailure, CheckSet, FnCheck, ItemConservation, MustSettle,
    NoEscapedItems, NoLingeringItems, NoRefusal, ReturnToBaseline,
};
pub use evolve::{
    CandidateScore, EvolutionConfig, EvolutionEngine, EvolutionReport, Gene, GeneChange, GeneKind,
    GeneSpace, GenerationSummary, Genome, PooledBatchHandle, PooledPopulationEvaluator,
    SimdEvalScenario, SimdOutputExpectation, SimdTimedInput,
};
#[cfg(feature = "gpu")]
pub use gpu_batch::{
    evolve_gpu, gpu_bit_u4_extract_lane, GpuContext, GpuGaScore, GpuSimdEvaluator, GpuTimedInput,
    GpuVariantWord,
};
#[cfg(feature = "jit")]
pub use jit_simd::{
    eval_genomes_jit_simd256_parallel, eval_genomes_jit_simd_parallel, JitSeqState256,
    JitSeqState64, JitSimdCircuit,
};
pub use mass_fuzz::{
    MassFailureCluster, MassFuzzConfig, MassFuzzReport, MassFuzzer, MassStopPolicy, WilsonInterval,
};
pub use runner::{FailureCluster, LabReport, LabRunner, ReplayResult, StopPolicy};
pub use scenario::{apply_action, count_total_items, execute_scenario, Action, RunSummary, Scenario, TimedAction};
pub use simd_batch::{
    eval_genomes_simd_parallel, SimdCircuit, SimdCompileError, SimdEdge, SimdNode, SimdNodeKind,
    SimdSeqBatch256, SimdSeqState,
};
pub use structural::{
    count_active_blocks, extract_pareto_frontier, ParetoCandidate, ParetoObjective,
    StructuralAllele, StructuralConfig, StructuralEdit, StructuralEvolutionEngine,
    StructuralEvolutionReport, StructuralFacing, StructuralGene, StructuralGeneKind,
    StructuralGeneSpace, StructuralGenome,
};
pub use sweep::{cartesian_product, origin_sweep, seed_sweep, spam_click_sweep, Perturbation};

#[cfg(test)]
mod tests {
    use super::*;
    use mc_tick::inventory::{Inventory, ItemStack};
    use mc_tick::{intern_companions, register_all_at, Bounds, Pos, Simulation};

    /// Build a dropper shooting a shulker box out into open air above a single
    /// hopper 2 blocks away — depending on `JavaRandom`'s Gaussian velocity spread
    /// on ejection, some seeds land cleanly in the hopper while rare edge seeds
    /// overshoot or bounce off!
    fn make_dropper_catch_rig(origin: [i32; 3]) -> (Simulation, Bounds) {
        let bounds = Bounds::new(Pos::new(0, 0, 0), Pos::new(5, 4, 4));
        let mut sim = Simulation::new(Bounds::new(Pos::new(-2, -2, -2), Pos::new(7, 6, 6)));
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let dropper = sim
            .registry_mut()
            .intern("minecraft:dropper[facing=east,triggered=false]")
            .unwrap();
        let hopper = sim
            .registry_mut()
            .intern("minecraft:hopper[enabled=true,facing=down]")
            .unwrap();
        intern_companions(sim.registry_mut());
        {
            let mut table = std::mem::take(sim.behaviours_mut());
            register_all_at(sim.registry_mut(), &mut table, Pos::new(origin[0], origin[1], origin[2]));
            *sim.behaviours_mut() = table;
        }
        let (solidity, frictions, heights, webs) =
            mc_tick::vanilla::physics_tables(sim.registry());
        sim.set_physics_tables(solidity, frictions, heights, webs);

        // Floor slab at y=0, dropper at (1, 2, 2) shooting east toward hopper at (3, 1, 2)
        for x in 0..=5 {
            for z in 0..=4 {
                sim.world_mut().set(Pos::new(x, 0, z), stone);
            }
        }
        sim.world_mut().set(Pos::new(0, 1, 2), stone);
        sim.world_mut().set(Pos::new(0, 2, 2), lever);
        sim.world_mut().set(Pos::new(1, 2, 2), dropper);
        sim.mark_block_entity(Pos::new(1, 2, 2));
        sim.set_inventory(
            Pos::new(1, 2, 2),
            Inventory {
                slots: 9,
                stacks: vec![ItemStack {
                    slot: 0,
                    id: "minecraft:white_shulker_box".into(),
                    count: 1,
                    contents: None,
                }],
                blocked_slots: 0,
            },
        );

        sim.world_mut().set(Pos::new(3, 1, 2), hopper);
        sim.mark_block_entity(Pos::new(3, 1, 2));
        sim.add_block_entity_ticker(Pos::new(3, 1, 2));
        sim.set_inventory(Pos::new(3, 1, 2), Inventory::empty(5));

        sim.discard_recording();
        (sim, bounds)
    }

    #[test]
    fn seed_fuzzer_catches_missed_shulker_trajectory_and_replays_bit_identically() {
        let base = Scenario {
            schematic: Some("dropper_catch_rig".into()),
            origin: [0, 0, 0],
            rng_seed: None,
            warmup_ticks: 2,
            actions: vec![TimedAction {
                tick: 0,
                action: Action::UseBlock { pos: [0, 2, 2] },
            }],
            settle_ticks: 60,
            stop_on_quiescent: false,
            label: None,
        };
        let checks = CheckSet::new()
            .with(NoRefusal)
            .with(ItemConservation)
            .with(NoLingeringItems { max_allowed: 0 });

        let sweep = seed_sweep(0, 256);
        let report = LabRunner::new()
            .with_threads(4)
            .run_sweep(&base, &sweep, &checks, make_dropper_catch_rig);

        assert_eq!(report.total_runs, 256);
        assert_eq!(report.passed + report.failed, 256);
        // Some seeds should succeed and some should miss the 1x1 hopper 2 blocks away!
        assert!(
            report.passed > 0 && report.failed > 0,
            "expected mixed pass/fail across 256 Gaussian ejection seeds, got passed={} failed={}",
            report.passed,
            report.failed
        );
        assert!(!report.clusters.is_empty());

        // Round-trip the failing Scenario through JSON and verify 100% deterministic replay!
        let failing_scenario = &report.clusters[0].first_scenario;
        let json = failing_scenario.to_json_pretty().unwrap();
        let loaded = Scenario::from_json(&json).unwrap();
        let replay = LabRunner::replay(&loaded, &checks, make_dropper_catch_rig);
        assert!(
            replay.failure.is_some(),
            "replaying saved failing seed {:?} must reproduce the exact failure",
            loaded.rng_seed
        );
        assert_eq!(
            replay.failure.as_ref().unwrap().signature,
            report.clusters[0].signature
        );
    }

    #[test]
    fn origin_sweep_runs_independently_across_world_coordinates() {
        let base = Scenario {
            origin: [0, 0, 0],
            rng_seed: Some(42),
            warmup_ticks: 0,
            actions: vec![TimedAction {
                tick: 0,
                action: Action::UseBlock { pos: [0, 2, 2] },
            }],
            settle_ticks: 40,
            stop_on_quiescent: false,
            ..Scenario::default()
        };
        let checks = CheckSet::new().with(NoRefusal).with(ItemConservation);
        let origins = origin_sweep([10, 0, -20], 3, 1, 3);
        let report = LabRunner::new()
            .with_threads(4)
            .run_sweep(&base, &origins, &checks, make_dropper_catch_rig);
        assert_eq!(report.total_runs, 9);
        assert_eq!(report.passed, 9);
        assert_eq!(report.failed, 0);
    }
}
