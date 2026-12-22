//! Lock-free in-game `mc-lab` fuzzing snapshot & multi-core runner for `mc-tick-jni`.
//!
//! Snapshots the live region's blocks, containers, and comparators under lock in ~1 ms,
//! then runs checkpoint-pooled `mc_lab::MassFuzzer` (for pure seed sweeps at 100k–800k
//! seeds/s) or `mc_lab::LabRunner` (for locationality & spam-click sweeps) across all CPU
//! cores completely lock-free so the Minecraft server stays at a steady 20 TPS.

use mc_lab::{
    cartesian_product, origin_sweep, seed_sweep, spam_click_sweep, Action, CheckSet,
    ItemConservation, LabRunner, MassFuzzer, MassStopPolicy, MustSettle, NoEscapedItems,
    NoLingeringItems, NoRefusal, Perturbation, ReturnToBaseline, Scenario, StopPolicy, TimedAction,
    WilsonInterval,
};
use mc_tick::inventory::{Inventory, ItemStack};
use mc_tick::structure::SpawnedEntity;
use mc_tick::{intern_companions, register_all_at, Bounds, Pos, Simulation};
use serde::Serialize;

/// Self-contained immutable snapshot of a live region for off-thread `mc-lab` fuzzing.
#[derive(Clone)]
pub struct FuzzSnapshot {
    pub origin: Pos,
    pub size: (i32, i32, i32),
    pub palette: Vec<String>,
    pub blocks: Vec<(Pos, usize)>,
    pub block_entities: Vec<Pos>,
    pub comparator_outputs: Vec<(Pos, u8)>,
    pub containers: Vec<(Pos, u32, Vec<ItemStack>, u16)>,
    pub entities: Vec<SpawnedEntity>,
}

#[derive(Debug, Clone)]
pub struct FuzzRequest {
    pub preset: String,
    pub seeds: usize,
    pub seed_start: i64,
    pub origin_span: [i32; 3],
    pub spam_delays: Vec<u64>,
    pub input_local: Option<[i32; 3]>,
    pub uses: usize,
    pub dwell: u64,
    pub ticks: u64,
    pub stop_first: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FuzzClusterDto {
    signature: String,
    count: usize,
    seed: Option<i64>,
    origin: [i32; 3],
    message: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FuzzReportDto {
    total_runs: usize,
    passed: usize,
    failed: usize,
    failure_rate: f64,
    wilson_low: f64,
    wilson_high: f64,
    elapsed_ms: f64,
    runs_per_sec: f64,
    input_pos: Option<[i32; 3]>,
    clusters: Vec<FuzzClusterDto>,
}

impl FuzzSnapshot {
    /// Auto-detect the first interactive control block (lever, button, note_block) inside the region.
    pub fn auto_detect_input(&self) -> Option<[i32; 3]> {
        for &(pos, pidx) in &self.blocks {
            if pos.x < 0
                || pos.x >= self.size.0
                || pos.y < 0
                || pos.y >= self.size.1
                || pos.z < 0
                || pos.z >= self.size.2
            {
                continue;
            }
            if let Some(desc) = self.palette.get(pidx) {
                let name = desc.split('[').next().unwrap_or(desc);
                let bare = name.strip_prefix("minecraft:").unwrap_or(name);
                if bare == "lever" || bare.ends_with("_button") || bare == "note_block" {
                    return Some([pos.x, pos.y, pos.z]);
                }
            }
        }
        None
    }

    pub(crate) fn build_sim(&self, origin: [i32; 3]) -> (Simulation, Bounds) {
        let (sx, sy, sz) = self.size;
        let region_bounds = Bounds::new(Pos::new(0, 0, 0), Pos::new(sx - 1, sy - 1, sz - 1));
        let sim_bounds = Bounds::new(Pos::new(-2, -2, -2), Pos::new(sx + 1, sy + 1, sz + 1));
        let mut sim = Simulation::new(sim_bounds);

        let mut map = Vec::with_capacity(self.palette.len());
        for desc in &self.palette {
            let sid = sim
                .registry_mut()
                .intern(desc)
                .unwrap_or(mc_tick::StateId::AIR);
            map.push(sid);
        }
        intern_companions(sim.registry_mut());
        {
            let mut table = std::mem::take(sim.behaviours_mut());
            register_all_at(
                sim.registry_mut(),
                &mut table,
                Pos::new(origin[0], origin[1], origin[2]),
            );
            *sim.behaviours_mut() = table;
        }
        let (solidity, frictions, heights, webs) =
            mc_tick::vanilla::physics_tables(sim.registry());
        sim.set_physics_tables(solidity, frictions, heights, webs);
        let (water_kinds, bubble_kinds) = mc_tick::vanilla::fluid_tables(sim.registry());
        sim.set_fluid_tables(water_kinds, bubble_kinds);
        let lava = mc_tick::vanilla::lava_table(sim.registry());
        sim.set_lava_table(lava);
        let (rails, conductors) = mc_tick::vanilla::rail_tables(sim.registry());
        sim.set_rail_tables(rails, conductors);

        for &(pos, pidx) in &self.blocks {
            if let Some(&sid) = map.get(pidx) {
                sim.world_mut().set(pos, sid);
            }
        }
        for &pos in &self.block_entities {
            sim.mark_block_entity(pos);
        }
        for &(pos, sig) in &self.comparator_outputs {
            sim.set_comparator_output(pos, sig);
        }
        for (pos, slots, stacks, blocked) in &self.containers {
            sim.mark_block_entity(*pos);
            sim.set_inventory(
                *pos,
                Inventory {
                    slots: *slots,
                    stacks: stacks.clone(),
                    blocked_slots: *blocked,
                },
            );
        }
        for &(pos, _) in &self.blocks {
            if pos.x < 0 || pos.x >= sx || pos.y < 0 || pos.y >= sy || pos.z < 0 || pos.z >= sz {
                continue;
            }
            let sid = sim.world().get(pos);
            if sim
                .behaviours()
                .get(sid)
                .is_some_and(|b| b.ticks_as_block_entity())
            {
                sim.add_block_entity_ticker(pos);
            }
        }
        for ent in &self.entities {
            match ent {
                SpawnedEntity::Item(item) => {
                    let _ = sim.spawn_authored_item(item);
                }
                SpawnedEntity::Minecart(cart) => {
                    let veh = sim.spawn_authored_minecart(cart, None);
                    for rider in &cart.passengers {
                        let _ = sim.spawn_authored_rider(veh, rider);
                    }
                }
                SpawnedEntity::FurnaceMinecart(cart) => {
                    let _ = sim.spawn_authored_furnace_minecart(cart, None);
                }
                SpawnedEntity::Body(body) => {
                    if let Ok(veh) = sim.spawn_authored_body(body) {
                        for rider in &body.passengers {
                            let _ = sim.spawn_authored_rider(veh, rider);
                        }
                    }
                }
                SpawnedEntity::Arrow(arrow) => {
                    let _ = sim.spawn_authored_arrow(arrow);
                }
                SpawnedEntity::WindCharge(wc) => {
                    let _ = sim.spawn_authored_wind_charge(wc);
                }
            }
        }
        sim.set_sim_bounds(Some(region_bounds));
        sim.discard_recording();
        (sim, region_bounds)
    }

    pub fn run_fuzz_json(&self, req: &FuzzRequest) -> String {
        let input = req.input_local.or_else(|| self.auto_detect_input());
        let mut actions = Vec::new();
        if let Some(pos) = input {
            let uses = req.uses.max(1);
            for i in 0..uses {
                actions.push(TimedAction {
                    tick: (i as u64) * req.dwell.max(1),
                    action: Action::UseBlock { pos },
                });
            }
        }

        let base_origin = [self.origin.x, self.origin.y, self.origin.z];
        let is_storage = matches!(req.preset.as_str(), "storage" | "shulker");
        let base = Scenario {
            schematic: None,
            origin: base_origin,
            rng_seed: None,
            warmup_ticks: 4,
            actions,
            settle_ticks: req.ticks.max(1),
            stop_on_quiescent: !is_storage,
            label: None,
        };

        let mut checks = CheckSet::new().with(NoRefusal);
        let region_bounds = Bounds::new(
            Pos::new(0, 0, 0),
            Pos::new(self.size.0 - 1, self.size.1 - 1, self.size.2 - 1),
        );
        match req.preset.as_str() {
            "storage" | "shulker" => {
                checks = checks
                    .with(ItemConservation)
                    .with(NoEscapedItems { allowed: Some(region_bounds) })
                    .with(NoLingeringItems { max_allowed: 0 });
            }
            "farm" => {
                checks = checks.with(MustSettle);
            }
            _ => {
                checks = checks.with(MustSettle).with(ReturnToBaseline);
            }
        }

        // Fast path: pure RNG seed sweep -> checkpoint-pooled zero-allocation MassFuzzer!
        if req.origin_span == [1, 1, 1] && req.spam_delays.is_empty() {
            let seed_count = if req.seeds > 0 { req.seeds } else { 64 };
            let stop_policy = if req.stop_first {
                MassStopPolicy::StopAfterTotalFailures(1)
            } else {
                MassStopPolicy::RunAll
            };
            let fuzzer = MassFuzzer::new().with_stop_policy(stop_policy);
            let report = fuzzer.fuzz_seed_range(
                &base,
                req.seed_start,
                seed_count,
                &checks,
                |origin| self.build_sim(origin),
            );
            let clusters = report
                .clusters
                .into_iter()
                .take(8)
                .map(|c| FuzzClusterDto {
                    signature: c.signature,
                    count: c.count,
                    seed: Some(c.first_seed),
                    origin: c.first_scenario.origin,
                    message: c.message,
                })
                .collect();
            let ci = report.failure_rate_ci_95;
            let dto = FuzzReportDto {
                total_runs: report.total_runs,
                passed: report.passed,
                failed: report.failed,
                failure_rate: ci.point_estimate,
                wilson_low: ci.lower,
                wilson_high: ci.upper,
                elapsed_ms: report.elapsed_ms,
                runs_per_sec: report.seeds_per_sec,
                input_pos: input,
                clusters,
            };
            return serde_json::to_string(&dto).unwrap_or_else(|_| "{}".to_string());
        }

        // General path: locationality (`origin_span > 1`) and/or spam-click sweeps via LabRunner.
        let mut axes: Vec<Vec<Perturbation>> = Vec::new();
        if req.seeds > 0 {
            axes.push(seed_sweep(req.seed_start, req.seeds));
        }
        let [ox, oy, oz] = req.origin_span;
        if ox > 1 || oy > 1 || oz > 1 {
            axes.push(origin_sweep(
                base_origin,
                ox.max(1),
                oy.max(1),
                oz.max(1),
            ));
        }
        if !req.spam_delays.is_empty() {
            if let Some(pos) = input {
                axes.push(spam_click_sweep(pos, &req.spam_delays, None));
            }
        }
        let perturbations = if axes.is_empty() {
            seed_sweep(req.seed_start, 64)
        } else {
            let mut acc = axes.remove(0);
            for ax in axes {
                acc = cartesian_product(&acc, &ax);
            }
            acc
        };

        let runner = LabRunner::new().with_stop_policy(if req.stop_first {
            StopPolicy::StopAfterTotalFailures(1)
        } else {
            StopPolicy::RunAll
        });

        let report = runner.run_sweep(&base, &perturbations, &checks, |origin| {
            self.build_sim(origin)
        });

        let elapsed_ms = report.elapsed_ms as f64;
        let runs_per_sec = if elapsed_ms > 0.0 {
            (report.total_runs as f64) * 1000.0 / elapsed_ms
        } else {
            0.0
        };
        let ci = WilsonInterval::from_counts(report.failed, report.total_runs);
        let clusters = report
            .clusters
            .into_iter()
            .take(8)
            .map(|c| FuzzClusterDto {
                signature: c.signature,
                count: c.count,
                seed: c.first_scenario.rng_seed,
                origin: c.first_scenario.origin,
                message: c.message,
            })
            .collect();

        let dto = FuzzReportDto {
            total_runs: report.total_runs,
            passed: report.passed,
            failed: report.failed,
            failure_rate: ci.point_estimate,
            wilson_low: ci.lower,
            wilson_high: ci.upper,
            elapsed_ms,
            runs_per_sec,
            input_pos: input,
            clusters,
        };
        serde_json::to_string(&dto).unwrap_or_else(|_| "{}".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{FabricRegionEngine, RegionSnapshot};

    #[test]
    fn mass_fuzzer_1000_seeds_populates_wilson_ci() {
        // Simple deterministic lever -> repeater -> lamp circuit: 1,000 seeds via MassFuzzer.
        let snap = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (5, 2, 3),
            data_version: 4435,
            palette: vec![
                "minecraft:air".into(),
                "minecraft:stone".into(),
                "minecraft:lever[face=floor,facing=east,powered=false]".into(),
                "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]".into(),
                "minecraft:redstone_lamp[lit=false]".into(),
            ],
            blocks: vec![
                (Pos::new(1, 0, 1), 1),
                (Pos::new(2, 0, 1), 1),
                (Pos::new(3, 0, 1), 1),
                (Pos::new(1, 1, 1), 2),
                (Pos::new(2, 1, 1), 3),
                (Pos::new(3, 1, 1), 4),
            ],
            block_entities: Vec::new(),
            comparator_outputs: Vec::new(),
            containers: Vec::new(),
            pending_ticks: Vec::new(),
            entities: Vec::new(),
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("bind");
        let fuzz_snap = engine.export_fuzz_snapshot();
        let json = fuzz_snap.run_fuzz_json(&FuzzRequest {
            preset: "door".into(),
            seeds: 1_000,
            seed_start: 0,
            origin_span: [1, 1, 1],
            spam_delays: Vec::new(),
            input_local: None,
            uses: 2,
            dwell: 12,
            ticks: 30,
            stop_first: false,
        });
        let val: serde_json::Value = serde_json::from_str(&json).expect("valid json");
        assert_eq!(val["totalRuns"].as_u64(), Some(1_000));
        assert_eq!(val["passed"].as_u64(), Some(1_000));
        assert_eq!(val["failed"].as_u64(), Some(0));
        assert_eq!(val["failureRate"].as_f64(), Some(0.0));
        let lo = val["wilsonLow"].as_f64().expect("wilsonLow present");
        assert!(lo < 1e-12, "expected ~0.0 Wilson lower bound, got {lo}");
        let hi = val["wilsonHigh"].as_f64().expect("wilsonHigh present");
        // Exact 95% Wilson upper bound for 0/1000 is ~0.003827 (0.38%).
        assert!(
            (0.003..0.005).contains(&hi),
            "expected ~0.00383 Wilson 95% upper bound for 0/1000, got {hi}"
        );
    }
}
