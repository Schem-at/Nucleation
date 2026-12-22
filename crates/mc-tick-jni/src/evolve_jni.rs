//! Lock-free in-game genetic circuit optimizer (`/nuc evolve`) for `mc-tick-jni`.
//!
//! Snapshots the live region under lock in ~1 ms, then runs `mc_lab::EvolutionEngine`
//! off-thread across all CPU cores using:
//! - **64-lane bit-sliced SIMD GA (`evolve_simd`)** automatically when the region
//!   compiles cleanly to [`mc_lab::SimdCircuit`] (pure logic circuits), or
//! - **Checkpoint-pooled `mc-tick` GA (`evolve`)** seamlessly for piston doors,
//!   observers, buttons, hoppers, and shulker/storage contraptions!

use std::collections::BTreeMap;

use mc_lab::{
    Action, Check, CheckSet, EvolutionConfig, EvolutionEngine, EvolutionReport, FnCheck,
    GeneSpace, ItemConservation, MustSettle, NoEscapedItems, NoLingeringItems, NoRefusal,
    ReturnToBaseline, Scenario, SimdCircuit, SimdEvalScenario, SimdOutputExpectation,
    SimdTimedInput, TimedAction,
};
use mc_tick::{Bounds, Pos, Simulation, StopReason};
use serde::{Deserialize, Serialize};

use crate::fuzz::FuzzSnapshot;

/// Self-contained immutable snapshot of a live region for off-thread genetic optimization.
#[derive(Clone)]
pub struct EvolveSnapshot {
    pub fuzz: FuzzSnapshot,
    pub probe_positions: Vec<Pos>,
}

/// Parameters controlling an in-game `/nuc evolve` optimization run.
#[derive(Debug, Clone)]
pub struct EvolveRequest {
    pub preset: String,
    pub generations: usize,
    pub population: usize,
    pub seed: u64,
    pub input_local: Option<[i32; 3]>,
}

/// One winning block-state edit emitted in [`EvolveReportDto::changed_blocks`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangedBlockDto {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub from: String,
    pub to: String,
}

/// JSON report serialized back over JNI to Fabric & Spigot.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvolveReportDto {
    pub gene_count: usize,
    pub generations: usize,
    pub total_evaluations: usize,
    pub elapsed_ms: f64,
    pub evals_per_sec: f64,
    pub backend: String,
    pub baseline_passed: bool,
    pub best_passed: bool,
    pub baseline_score: f64,
    pub best_score: f64,
    pub baseline_settle_ticks: u64,
    pub best_settle_ticks: u64,
    pub baseline_delay_sum: u32,
    pub best_delay_sum: u32,
    pub input_pos: Option<[i32; 3]>,
    pub changed_blocks: Vec<ChangedBlockDto>,
}

fn block_desc(sim: &Simulation, pos: Pos) -> &str {
    sim.registry()
        .descriptor(sim.world().get(pos))
        .unwrap_or("minecraft:air")
}

fn is_lever(desc: &str) -> bool {
    desc.starts_with("minecraft:lever")
}

fn lever_is_powered(desc: &str) -> bool {
    desc.contains("powered=true")
}

fn is_gene_or_wire(desc: &str) -> bool {
    desc.starts_with("minecraft:repeater")
        || desc.starts_with("minecraft:comparator")
        || desc.starts_with("minecraft:redstone_wire")
}

fn report_to_dto(
    report: EvolutionReport,
    backend: &str,
    input_pos: Option<[i32; 3]>,
) -> EvolveReportDto {
    let changed_blocks = report
        .changes
        .into_iter()
        .map(|c| ChangedBlockDto {
            x: c.pos[0],
            y: c.pos[1],
            z: c.pos[2],
            from: c.from,
            to: c.to,
        })
        .collect();
    EvolveReportDto {
        gene_count: report.gene_count,
        generations: report.generations_run,
        total_evaluations: report.total_evaluations,
        elapsed_ms: report.elapsed_ms,
        evals_per_sec: report.evals_per_sec,
        backend: backend.to_string(),
        baseline_passed: report.baseline.all_passed(),
        best_passed: report.best.all_passed(),
        baseline_score: report.baseline.fitness,
        best_score: report.best.fitness,
        baseline_settle_ticks: report.baseline.total_settle_ticks,
        best_settle_ticks: report.best.total_settle_ticks,
        baseline_delay_sum: report.baseline.delay_sum,
        best_delay_sum: report.best.delay_sum,
        input_pos,
        changed_blocks,
    }
}

impl EvolveSnapshot {
    /// Discover output probe positions for SIMD evaluation: prefers attached
    /// logic-analyzer probes, falling back to redstone lamps inside the region.
    fn discover_simd_outputs(&self, sim: &Simulation, bounds: Bounds, input_pos: Pos) -> Vec<Pos> {
        let mut outputs: Vec<Pos> = self
            .probe_positions
            .iter()
            .copied()
            .filter(|&p| bounds.contains(p) && p != input_pos)
            .collect();
        outputs.sort_by_key(|p| (p.x, p.y, p.z));
        outputs.dedup();
        if !outputs.is_empty() {
            return outputs;
        }
        for (pos, sid) in sim.world().iter_non_air() {
            if !bounds.contains(pos) || pos == input_pos {
                continue;
            }
            let desc = sim.registry().descriptor(sid).unwrap_or("");
            if desc.starts_with("minecraft:redstone_lamp") {
                outputs.push(pos);
            }
        }
        outputs.sort_by_key(|p| (p.x, p.y, p.z));
        outputs
    }

    /// Run genetic optimization off-thread and return a structured [`EvolveReportDto`].
    pub fn run_evolve(&self, req: &EvolveRequest) -> EvolveReportDto {
        let preset_lower = req.preset.trim().to_ascii_lowercase();
        let preset = match preset_lower.as_str() {
            "storage" | "shulker" | "repair" | "door" | "fast" => preset_lower.as_str(),
            _ => "fast",
        };
        let is_storage = matches!(preset, "storage" | "shulker");
        let is_repair = preset == "repair";

        let base_origin = [self.fuzz.origin.x, self.fuzz.origin.y, self.fuzz.origin.z];
        let (mut probe_sim, region_bounds) = self.fuzz.build_sim(base_origin);

        // Discover genes: always include repeaters; include comparators for repair
        // or when no repeaters exist in the circuit.
        let mut include_comparators = is_repair;
        let mut space = GeneSpace::discover(&probe_sim, include_comparators);
        if space.is_empty() && !include_comparators {
            include_comparators = true;
            space = GeneSpace::discover(&probe_sim, true);
        }

        let input = req.input_local.or_else(|| self.fuzz.auto_detect_input());

        if space.is_empty() {
            return EvolveReportDto {
                gene_count: 0,
                generations: 0,
                total_evaluations: 0,
                elapsed_ms: 0.0,
                evals_per_sec: 0.0,
                backend: "Pooled-mc-tick".to_string(),
                baseline_passed: true,
                best_passed: true,
                baseline_score: 0.0,
                best_score: 0.0,
                baseline_settle_ticks: 0,
                best_settle_ticks: 0,
                baseline_delay_sum: 0,
                best_delay_sum: 0,
                input_pos: input,
                changed_blocks: Vec::new(),
            };
        }

        let cfg = EvolutionConfig {
            population: req.population.clamp(4, 256),
            generations: req.generations.clamp(1, 200),
            seed: if req.seed != 0 {
                req.seed
            } else {
                EvolutionConfig::default().seed
            },
            threads: 0,
            include_comparators,
            ..EvolutionConfig::default()
        };
        let engine = EvolutionEngine::new(cfg);

        // Fast path: try compiling pure logic regions to 64-lane bit-sliced SIMD GA!
        if !is_storage {
            if let Some(in_arr) = input {
                let in_pos = Pos::new(in_arr[0], in_arr[1], in_arr[2]);
                let in_desc = block_desc(&probe_sim, in_pos).to_string();
                if is_lever(&in_desc) {
                    let outputs = self.discover_simd_outputs(&probe_sim, region_bounds, in_pos);
                    if !outputs.is_empty() {
                        if let Ok(circuit) = SimdCircuit::compile(&probe_sim, &[in_pos], &outputs) {
                            let report = self.run_simd_evolve(
                                &engine,
                                &circuit,
                                &space,
                                lever_is_powered(&in_desc),
                                is_repair,
                            );
                            return report_to_dto(report, "SIMD-64", input);
                        }
                    }
                }
            }
        }

        // General path: checkpoint-pooled multi-core `mc-tick` GA (pistons, observers, doors, storage).
        let report = if is_storage {
            let mut actions = Vec::new();
            if let Some(pos) = input {
                actions.push(TimedAction {
                    tick: 0,
                    action: Action::UseBlock { pos },
                });
            }
            let scen = Scenario {
                schematic: None,
                origin: base_origin,
                rng_seed: Some(0),
                warmup_ticks: 4,
                actions,
                settle_ticks: 160,
                stop_on_quiescent: false,
                label: Some("storage".into()),
            };
            let checks = CheckSet::new()
                .with(NoRefusal)
                .with(ItemConservation)
                .with(NoEscapedItems {
                    allowed: Some(region_bounds),
                })
                .with(NoLingeringItems { max_allowed: 0 });
            engine.evolve(&[scen], &checks, |origin| self.fuzz.build_sim(origin))
        } else {
            self.run_pooled_circuit_evolve(
                &engine,
                &mut probe_sim,
                region_bounds,
                base_origin,
                input,
                is_repair,
            )
        };

        report_to_dto(report, "Pooled-mc-tick", input)
    }

    /// Run `run_evolve` and serialize the report directly as JSON for JNI return.
    pub fn run_evolve_json(&self, req: &EvolveRequest) -> String {
        let dto = self.run_evolve(req);
        serde_json::to_string(&dto).unwrap_or_else(|_| "{}".to_string())
    }

    fn run_simd_evolve(
        &self,
        engine: &EvolutionEngine,
        circuit: &SimdCircuit,
        space: &GeneSpace,
        init_powered: bool,
        is_repair: bool,
    ) -> EvolutionReport {
        let target_on = !init_powered;
        let budget = 200u64;

        // Dry-run baseline activation on lane 0 to capture exact settle latency & output parity.
        let mut state = circuit.new_seq_state();
        state.set_input_mask(circuit, 0, if target_on { !0u64 } else { 0u64 });
        let mut on_ticks = 0u64;
        for _ in 0..budget {
            if state.is_all_quiescent() {
                break;
            }
            state.step(circuit);
            on_ticks += 1;
        }
        let settled_on = state.is_all_quiescent();
        let expected_on: Vec<SimdOutputExpectation> = (0..circuit.num_outputs())
            .map(|o| SimdOutputExpectation {
                output_index: o,
                expected_on: (state.output_mask(circuit, o) & 1) != 0,
            })
            .collect();

        if is_repair && !settled_on {
            let scen = SimdEvalScenario {
                inputs: vec![SimdTimedInput {
                    tick: 0,
                    input_index: 0,
                    powered: target_on,
                }],
                settle_ticks: 160,
                require_settle: true,
                expected_outputs: Vec::new(),
            };
            return engine.evolve_simd(circuit, space, &[scen]);
        }

        // Dry-run deactivation (full cycle) to preserve exact falling-edge return behavior.
        let dwell = on_ticks.max(4) + 2;
        state.reset(circuit);
        state.set_input_mask(circuit, 0, if target_on { !0u64 } else { 0u64 });
        for _ in 0..dwell {
            state.step(circuit);
        }
        state.set_input_mask(circuit, 0, if init_powered { !0u64 } else { 0u64 });
        for _ in 0..budget {
            if state.is_all_quiescent() {
                break;
            }
            state.step(circuit);
        }
        let expected_off: Vec<SimdOutputExpectation> = (0..circuit.num_outputs())
            .map(|o| SimdOutputExpectation {
                output_index: o,
                expected_on: (state.output_mask(circuit, o) & 1) != 0,
            })
            .collect();

        let scen_on = SimdEvalScenario {
            inputs: vec![SimdTimedInput {
                tick: 0,
                input_index: 0,
                powered: target_on,
            }],
            settle_ticks: budget,
            require_settle: true,
            expected_outputs: expected_on,
        };
        let scen_cycle = SimdEvalScenario {
            inputs: vec![
                SimdTimedInput {
                    tick: 0,
                    input_index: 0,
                    powered: target_on,
                },
                SimdTimedInput {
                    tick: dwell,
                    input_index: 0,
                    powered: init_powered,
                },
            ],
            settle_ticks: budget,
            require_settle: true,
            expected_outputs: expected_off,
        };
        engine.evolve_simd(circuit, space, &[scen_on, scen_cycle])
    }

    fn run_pooled_circuit_evolve(
        &self,
        engine: &EvolutionEngine,
        probe_sim: &mut Simulation,
        region_bounds: Bounds,
        base_origin: [i32; 3],
        input: Option<[i32; 3]>,
        is_repair: bool,
    ) -> EvolutionReport {
        let Some(in_arr) = input else {
            let scen = Scenario {
                schematic: None,
                origin: base_origin,
                rng_seed: Some(0),
                warmup_ticks: 0,
                actions: Vec::new(),
                settle_ticks: 160,
                stop_on_quiescent: true,
                label: Some("settle".into()),
            };
            let checks = CheckSet::new().with(NoRefusal).with(MustSettle);
            return engine.evolve(&[scen], &checks, |origin| self.fuzz.build_sim(origin));
        };

        let in_pos = Pos::new(in_arr[0], in_arr[1], in_arr[2]);
        let _ = probe_sim.run_until_quiescent(4);
        let before: BTreeMap<Pos, String> = probe_sim
            .world()
            .iter_non_air()
            .filter(|&(p, _)| region_bounds.contains(p))
            .map(|(p, sid)| {
                (
                    p,
                    probe_sim
                        .registry()
                        .descriptor(sid)
                        .unwrap_or("minecraft:air")
                        .to_string(),
                )
            })
            .collect();

        let in_desc = block_desc(probe_sim, in_pos).to_string();
        let lever = is_lever(&in_desc);
        let init_powered = lever_is_powered(&in_desc);

        // Dry-run single activation to discover baseline settle time & output parity targets.
        probe_sim.use_block(in_pos);
        let t0 = probe_sim.tick_count();
        let stop_on = probe_sim.run_until_quiescent(160);
        let open_ticks = probe_sim.tick_count().saturating_sub(t0);

        let expected_outputs = self.collect_expected_outputs(probe_sim, region_bounds, in_pos, &before);

        if lever {
            let dwell = open_ticks.max(10) + 4;
            let scen_on = Scenario {
                schematic: None,
                origin: base_origin,
                rng_seed: Some(0),
                warmup_ticks: 4,
                actions: vec![TimedAction {
                    tick: 0,
                    action: Action::UseBlock { pos: in_arr },
                }],
                settle_ticks: 160,
                stop_on_quiescent: true,
                label: Some("activate".into()),
            };
            let scen_cycle = Scenario {
                schematic: None,
                origin: base_origin,
                rng_seed: Some(0),
                warmup_ticks: 4,
                actions: vec![
                    TimedAction {
                        tick: 0,
                        action: Action::UseBlock { pos: in_arr },
                    },
                    TimedAction {
                        tick: dwell,
                        action: Action::UseBlock { pos: in_arr },
                    },
                ],
                settle_ticks: 160,
                stop_on_quiescent: true,
                label: Some("cycle".into()),
            };

            if is_repair && stop_on != StopReason::Quiescent {
                let checks = CheckSet::new()
                    .with(NoRefusal)
                    .with(MustSettle)
                    .with(ReturnToBaseline);
                return engine.evolve(&[scen_cycle], &checks, |origin| self.fuzz.build_sim(origin));
            }

            let parity_check = FnCheck::new("output_parity_and_return", move |sim, base, sum| {
                let cur_powered = lever_is_powered(block_desc(sim, in_pos));
                if cur_powered != init_powered {
                    for (pos, exp_desc) in &expected_outputs {
                        let actual = block_desc(sim, *pos);
                        if actual != exp_desc {
                            return Err(format!(
                                "output at ({},{},{}) was `{actual}`, expected `{exp_desc}`",
                                pos.x, pos.y, pos.z
                            ));
                        }
                    }
                    Ok(())
                } else {
                    ReturnToBaseline
                        .check(sim, base, sum)
                        .map_err(|f| f.message)
                }
            });
            let checks = CheckSet::new()
                .with(NoRefusal)
                .with(MustSettle)
                .with(parity_check);
            return engine.evolve(&[scen_on, scen_cycle], &checks, |origin| {
                self.fuzz.build_sim(origin)
            });
        }

        // Button / note block: single activation.
        let scen = Scenario {
            schematic: None,
            origin: base_origin,
            rng_seed: Some(0),
            warmup_ticks: 4,
            actions: vec![TimedAction {
                tick: 0,
                action: Action::UseBlock { pos: in_arr },
            }],
            settle_ticks: 160,
            stop_on_quiescent: true,
            label: Some("pulse".into()),
        };
        if is_repair || expected_outputs.is_empty() || stop_on != StopReason::Quiescent {
            let checks = CheckSet::new()
                .with(NoRefusal)
                .with(MustSettle)
                .with(ReturnToBaseline);
            engine.evolve(&[scen], &checks, |origin| self.fuzz.build_sim(origin))
        } else {
            let parity_check = FnCheck::new("output_parity", move |sim, _base, _sum| {
                for (pos, exp_desc) in &expected_outputs {
                    let actual = block_desc(sim, *pos);
                    if actual != exp_desc {
                        return Err(format!(
                            "output at ({},{},{}) was `{actual}`, expected `{exp_desc}`",
                            pos.x, pos.y, pos.z
                        ));
                    }
                }
                Ok(())
            });
            let checks = CheckSet::new()
                .with(NoRefusal)
                .with(MustSettle)
                .with(parity_check);
            engine.evolve(&[scen], &checks, |origin| self.fuzz.build_sim(origin))
        }
    }

    fn collect_expected_outputs(
        &self,
        sim: &Simulation,
        bounds: Bounds,
        in_pos: Pos,
        before: &BTreeMap<Pos, String>,
    ) -> Vec<(Pos, String)> {
        // 1. Prefer explicit attached logic-analyzer probes if present.
        let probes: Vec<Pos> = self
            .probe_positions
            .iter()
            .copied()
            .filter(|&p| bounds.contains(p) && p != in_pos)
            .collect();
        if !probes.is_empty() {
            return probes
                .into_iter()
                .map(|p| (p, block_desc(sim, p).to_string()))
                .collect();
        }

        // 2. Otherwise track every non-gene, non-wire block inside bounds that
        //    changed state during baseline activation (lamps, pistons, doors, bulbs, etc.).
        let mut primary = Vec::new();
        let mut fallback = Vec::new();
        for y in bounds.min.y..=bounds.max.y {
            for z in bounds.min.z..=bounds.max.z {
                for x in bounds.min.x..=bounds.max.x {
                    let p = Pos::new(x, y, z);
                    if p == in_pos {
                        continue;
                    }
                    let after_desc = block_desc(sim, p);
                    let before_desc = before.get(&p).map(String::as_str).unwrap_or("minecraft:air");
                    if after_desc != before_desc {
                        if !is_gene_or_wire(after_desc) && !is_gene_or_wire(before_desc) {
                            primary.push((p, after_desc.to_string()));
                        } else if !after_desc.starts_with("minecraft:repeater")
                            && !after_desc.starts_with("minecraft:comparator")
                        {
                            fallback.push((p, after_desc.to_string()));
                        }
                    }
                }
            }
        }
        if !primary.is_empty() {
            primary
        } else {
            fallback
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{FabricRegionEngine, RegionSnapshot};

    #[test]
    fn evolve_snapshot_tightens_over_delayed_repeater_chain_and_applies_to_engine() {
        // Deliberately over-delayed chain: lever -> repeater(delay=4) x3 -> redstone_lamp!
        let snap = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (7, 2, 3),
            data_version: 4435,
            palette: vec![
                "minecraft:air".into(),
                "minecraft:stone".into(),
                "minecraft:lever[face=floor,facing=east,powered=false]".into(),
                "minecraft:repeater[delay=4,facing=west,locked=false,powered=false]".into(),
                "minecraft:redstone_lamp[lit=false]".into(),
            ],
            blocks: vec![
                (Pos::new(1, 0, 1), 1),
                (Pos::new(2, 0, 1), 1),
                (Pos::new(3, 0, 1), 1),
                (Pos::new(4, 0, 1), 1),
                (Pos::new(5, 0, 1), 1),
                (Pos::new(1, 1, 1), 2),
                (Pos::new(2, 1, 1), 3),
                (Pos::new(3, 1, 1), 3),
                (Pos::new(4, 1, 1), 3),
                (Pos::new(5, 1, 1), 4),
            ],
            block_entities: Vec::new(),
            comparator_outputs: Vec::new(),
            containers: Vec::new(),
            pending_ticks: Vec::new(),
            entities: Vec::new(),
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("bind");
        let evolve_snap = engine.export_evolve_snapshot();
        let json = evolve_snap.run_evolve_json(&EvolveRequest {
            preset: "fast".into(),
            generations: 12,
            population: 32,
            seed: 42,
            input_local: None,
        });
        let dto: EvolveReportDto = serde_json::from_str(&json).expect("valid evolve report json");

        assert_eq!(dto.backend, "SIMD-64", "pure logic chain must compile to 64-lane SIMD");
        assert_eq!(dto.gene_count, 3);
        assert!(dto.baseline_passed);
        assert!(dto.best_passed);
        assert_eq!(dto.baseline_delay_sum, 12, "3 repeaters at delay=4 => sum 12");
        assert_eq!(dto.best_delay_sum, 3, "3 repeaters tightened to delay=1 => sum 3");
        assert!(
            dto.best_settle_ticks < dto.baseline_settle_ticks,
            "expected faster settle ticks: best={} vs baseline={}",
            dto.best_settle_ticks,
            dto.baseline_settle_ticks
        );
        assert_eq!(dto.changed_blocks.len(), 3);
        for cb in &dto.changed_blocks {
            assert!(cb.from.contains("delay=4"), "from={}", cb.from);
            assert!(cb.to.contains("delay=1"), "to={}", cb.to);
        }

        // Save checkpoint, apply winning mutations into FabricRegionEngine, and verify
        // both world state + live full-sync delta drain + clean checkpoint rewind!
        let _cp = engine.save_checkpoint();
        let mut coords = Vec::with_capacity(dto.changed_blocks.len() * 3);
        let mut descs = Vec::with_capacity(dto.changed_blocks.len());
        for cb in &dto.changed_blocks {
            coords.push(cb.x);
            coords.push(cb.y);
            coords.push(cb.z);
            descs.push(cb.to.clone());
        }
        let applied = engine
            .apply_block_mutations(&coords, &descs)
            .expect("apply_block_mutations");
        assert_eq!(applied, 3);

        // Full-sync drain must emit all 3 mutated repeater blocks for ServerLevel flush!
        // Header slot [9] (bytes 72..80) carries block delta count.
        let mut buf = vec![0u8; 4096];
        let needed = engine.step_and_write_buffer(0, false, true, true, &mut buf);
        assert_eq!(needed, 0);
        let blk_count = i64::from_ne_bytes(buf[72..80].try_into().unwrap());
        assert_eq!(blk_count, 3, "expected 3 flushed repeater deltas to ServerLevel");

        // Verify the applied fast chain lights the lamp in <= 8 game ticks!
        engine.use_block(Pos::new(1, 1, 1)).expect("flip lever");
        engine.step(8, true);
        let lamp_desc = engine.block_descriptor_at(Pos::new(5, 1, 1));
        assert!(
            lamp_desc.contains("lit=true"),
            "tightened chain must light lamp within 8 ticks, got `{lamp_desc}`"
        );

        // Rewinding checkpoint must cleanly restore original delay=4 repeaters!
        engine.restore_checkpoint().expect("restore checkpoint");
        let rep_desc = engine.block_descriptor_at(Pos::new(2, 1, 1));
        assert!(
            rep_desc.contains("delay=4"),
            "rewind must restore original delay=4, got `{rep_desc}`"
        );
    }

    #[test]
    fn evolve_snapshot_falls_back_to_pooled_mc_tick_for_piston_circuits() {
        // Piston circuit (cannot compile to SimdCircuit): lever -> repeater(delay=4) x2 -> sticky_piston.
        let snap = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (7, 2, 3),
            data_version: 4435,
            palette: vec![
                "minecraft:air".into(),
                "minecraft:stone".into(),
                "minecraft:lever[face=floor,facing=east,powered=false]".into(),
                "minecraft:repeater[delay=4,facing=west,locked=false,powered=false]".into(),
                "minecraft:sticky_piston[extended=false,facing=east]".into(),
            ],
            blocks: vec![
                (Pos::new(1, 0, 1), 1),
                (Pos::new(2, 0, 1), 1),
                (Pos::new(3, 0, 1), 1),
                (Pos::new(4, 0, 1), 1),
                (Pos::new(1, 1, 1), 2),
                (Pos::new(2, 1, 1), 3),
                (Pos::new(3, 1, 1), 3),
                (Pos::new(4, 1, 1), 4),
            ],
            block_entities: Vec::new(),
            comparator_outputs: Vec::new(),
            containers: Vec::new(),
            pending_ticks: Vec::new(),
            entities: Vec::new(),
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("bind");
        let evolve_snap = engine.export_evolve_snapshot();
        let dto = evolve_snap.run_evolve(&EvolveRequest {
            preset: "door".into(),
            generations: 8,
            population: 24,
            seed: 7,
            input_local: None,
        });
        assert_eq!(dto.backend, "Pooled-mc-tick");
        assert_eq!(dto.gene_count, 2);
        assert!(dto.baseline_passed);
        assert!(dto.best_passed);
        assert_eq!(dto.baseline_delay_sum, 8);
        assert_eq!(dto.best_delay_sum, 2);
        assert!(dto.best_settle_ticks < dto.baseline_settle_ticks);
        assert_eq!(dto.changed_blocks.len(), 2);
    }
}
