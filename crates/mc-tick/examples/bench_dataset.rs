//! Comprehensive Minecraft redstone benchmark dataset covering all 5 major
//! redstone archetypes:
//!   1. Slimestone / Flying Machines (high-churn piston + slime/honey motion)
//!   2. Piston Doors (mixed pistons, QC, dust, observers, comparators, hoppers)
//!   3. Storage / Hoppers / Items / Minecarts (inventories, fluids, entities)
//!   4. Hybrid Logic + Piston (static computational islands driving pistons)
//!   5. Computational Logic (combinational / sequential digital redstone)
//!
//! Usage:
//!   cargo run --release -p mc-tick --example bench_dataset
//!   cargo run --release -p mc-tick --features live-wire-plans --example bench_dataset -- --json
//!   cargo run --release -p mc-tick --example bench_dataset -- --case bb_bomber

use mc_test::{build_sim, SettleMode};
use mc_tick::{
    intern_companions, register_all, Bounds, Pos, Simulation, StateId, Structure,
};
use serde_json::json;
use std::time::Instant;

#[allow(dead_code)]
#[path = "bench_circuits/logic.rs"]
mod logic;

#[derive(Clone, Copy)]
struct CaseSpec {
    id: &'static str,
    category: &'static str,
    description: &'static str,
    ticks: u64,
    default_iters: usize,
}

const DATASET: &[CaseSpec] = &[
    // 1. Slimestone / Flying Machines
    CaseSpec {
        id: "flyer_east",
        category: "slimestone",
        description: "6-block slime flying machine mid-flight",
        ticks: 200,
        default_iters: 40,
    },
    CaseSpec {
        id: "bb_bomber",
        category: "slimestone",
        description: "4,820-block slime/honey flying bomber mid-flight",
        ticks: 200,
        default_iters: 15,
    },
    CaseSpec {
        id: "piston_bank_12",
        category: "slimestone",
        description: "12-block slime/honey push-pull bank cycling",
        ticks: 120,
        default_iters: 40,
    },
    // 2. Piston Doors
    CaseSpec {
        id: "door_3x3_flush",
        category: "piston_door",
        description: "3x3 flush piston door close settle",
        ticks: 40,
        default_iters: 40,
    },
    CaseSpec {
        id: "door_4x4_vault",
        category: "piston_door",
        description: "4x4 vault piston door full close/open/close cycle",
        ticks: 120,
        default_iters: 25,
    },
    CaseSpec {
        id: "door_4x4_vault_stress",
        category: "piston_door",
        description: "4x4 vault door interrupted mid-stroke clicks (151-event peak)",
        ticks: 120,
        default_iters: 25,
    },
    CaseSpec {
        id: "door_4x4_sliding",
        category: "piston_door",
        description: "4x4 slime/honey sliding piston door cycle",
        ticks: 120,
        default_iters: 25,
    },
    CaseSpec {
        id: "door_6x6_inworld",
        category: "piston_door",
        description: "6x6 redstone-dense piston door close/open cycle",
        ticks: 100,
        default_iters: 20,
    },
    CaseSpec {
        id: "hipster_door",
        category: "piston_door",
        description: "Complex hipster piston door (dust + pistons + hoppers + comparators)",
        ticks: 320,
        default_iters: 15,
    },
    // 3. Storage / Hoppers / Entities / Minecarts
    CaseSpec {
        id: "comparator_drain",
        category: "storage_entities",
        description: "Hopper + comparator analog inventory drain",
        ticks: 40,
        default_iters: 80,
    },
    CaseSpec {
        id: "item_into_hopper",
        category: "storage_entities",
        description: "Falling item entity pickup into hopper",
        ticks: 40,
        default_iters: 80,
    },
    CaseSpec {
        id: "item_stream",
        category: "storage_entities",
        description: "Water/ice item stream transport",
        ticks: 80,
        default_iters: 80,
    },
    CaseSpec {
        id: "cart_loop",
        category: "storage_entities",
        description: "Minecart powered-rail circulation loop",
        ticks: 100,
        default_iters: 80,
    },
    CaseSpec {
        id: "cart_chain",
        category: "storage_entities",
        description: "5-cart collision chain physics",
        ticks: 80,
        default_iters: 80,
    },
    // 4. Hybrid Logic + Piston
    CaseSpec {
        id: "hybrid_logic_piston",
        category: "hybrid_logic_piston",
        description: "256-gate + dust computational pipeline driving 4 sticky pistons every 160t",
        ticks: 640,
        default_iters: 15,
    },
    // 5. Computational Logic
    CaseSpec {
        id: "adder32_active",
        category: "computational",
        description: "32-bit ripple-carry adder under active input cycling",
        ticks: 768,
        default_iters: 15,
    },
    CaseSpec {
        id: "logic_network",
        category: "computational",
        description: "Multi-lane repeater/comparator/torch/dust logic network",
        ticks: 384,
        default_iters: 25,
    },
];

fn finish_sim(sim: &mut Simulation) {
    intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    let _ = register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;
    sim.set_rng_seed(0);
}

fn build_hybrid_logic_piston() -> Simulation {
    let mut sim = Simulation::new(Bounds::new(Pos::new(-4, -4, -4), Pos::new(60, 8, 42)));
    let floor = sim.registry_mut().intern("minecraft:stone").unwrap();
    let lever = sim
        .registry_mut()
        .intern("minecraft:lever[face=floor,facing=north,powered=false]")
        .unwrap();
    let rep4 = sim
        .registry_mut()
        .intern("minecraft:repeater[delay=4,facing=west,locked=false,powered=false]")
        .unwrap();
    let rep2 = sim
        .registry_mut()
        .intern("minecraft:repeater[delay=2,facing=west,locked=false,powered=false]")
        .unwrap();
    let wire = sim
        .registry_mut()
        .intern("minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]")
        .unwrap();
    let torch_on = sim
        .registry_mut()
        .intern("minecraft:redstone_wall_torch[facing=east,lit=true]")
        .unwrap();
    let piston = sim
        .registry_mut()
        .intern("minecraft:sticky_piston[extended=false,facing=east]")
        .unwrap();
    let slime = sim.registry_mut().intern("minecraft:slime_block").unwrap();
    let lamp = sim
        .registry_mut()
        .intern("minecraft:redstone_lamp[lit=false]")
        .unwrap();

    // Floor slab
    for x in 1..=54 {
        for z in 1..=36 {
            sim.world_mut().set(Pos::new(x, 0, z), floor);
        }
    }
    // 8 parallel computational lanes (256+ active repeaters/torches + 144 dust),
    // with 4 lanes terminating in lamps and 4 lanes driving sticky pistons.
    for lane in 0..8i32 {
        let z = 3 + lane * 4;
        sim.world_mut().set(Pos::new(2, 1, z), lever);
        for x in 3..=10 {
            sim.world_mut().set(Pos::new(x, 1, z), rep4);
        }
        for x in 11..=19 {
            sim.world_mut().set(Pos::new(x, 1, z), wire);
        }
        sim.world_mut().set(Pos::new(20, 1, z), floor);
        sim.world_mut().set(Pos::new(21, 1, z), torch_on);
        for x in 22..=30 {
            sim.world_mut().set(Pos::new(x, 1, z), wire);
        }
        for x in 31..=46 {
            sim.world_mut().set(Pos::new(x, 1, z), rep2);
        }
        if lane % 2 == 0 {
            sim.world_mut().set(Pos::new(47, 1, z), piston);
            sim.world_mut().set(Pos::new(48, 1, z), slime);
            sim.world_mut().set(Pos::new(49, 1, z), lamp);
        } else {
            sim.world_mut().set(Pos::new(47, 1, z), lamp);
        }
    }
    finish_sim(&mut sim);
    // Settle initial torch/wire power so no wires start artificially BUDded.
    sim.settle();
    sim.run(80);
    sim
}

fn build_piston_bank_12() -> Simulation {
    let mut sim = Simulation::new(Bounds::new(Pos::new(-4, -4, -4), Pos::new(16, 10, 22)));
    let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
    let lever = sim
        .registry_mut()
        .intern("minecraft:lever[face=floor,facing=north,powered=false]")
        .unwrap();
    let wire_z = sim
        .registry_mut()
        .intern("minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]")
        .unwrap();
    let piston = sim
        .registry_mut()
        .intern("minecraft:sticky_piston[extended=false,facing=east]")
        .unwrap();
    let slime = sim.registry_mut().intern("minecraft:slime_block").unwrap();
    let honey = sim.registry_mut().intern("minecraft:honey_block").unwrap();
    let observer = sim
        .registry_mut()
        .intern("minecraft:observer[facing=west,powered=false]")
        .unwrap();
    for x in 1..=10 {
        for z in 1..=16 {
            sim.world_mut().set(Pos::new(x, 0, z), stone);
        }
    }
    // Single lever driving alternating slime/honey 12-block columns + observers.
    sim.world_mut().set(Pos::new(2, 1, 2), lever);
    for z in 3..=14 {
        sim.world_mut().set(Pos::new(2, 1, z), wire_z);
    }
    for &z in &[3, 7, 11, 14] {
        sim.world_mut().set(Pos::new(3, 1, z), piston);
        let sticky = if (z / 4) % 2 == 0 { slime } else { honey };
        for dx in 4..=6 {
            sim.world_mut().set(Pos::new(dx, 1, z), sticky);
            sim.world_mut().set(Pos::new(dx, 2, z), sticky);
        }
        sim.world_mut().set(Pos::new(7, 1, z), observer);
    }
    finish_sim(&mut sim);
    sim.run(10);
    sim
}

fn load_snbt(source: &str, settle: SettleMode, dv: Option<i32>, label: &str) -> Simulation {
    let structure = Structure::parse(source).expect("parse structure");
    let extra = [
        "minecraft:redstone_block".to_owned(),
        "minecraft:air".to_owned(),
    ];
    let mut sim = build_sim(&structure, Pos::default(), settle, &extra, &[], dv, label);
    sim.set_rng_seed(0);
    assert!(
        sim.unknown_report().is_none(),
        "{label}: {:?}",
        sim.unknown_report()
    );
    sim
}

fn prepare(id: &str) -> Simulation {
    match id {
        "flyer_east" => {
            let mut sim = load_snbt(
                include_str!("../tests/corpus/structures/flying_machine_east.snbt"),
                SettleMode::Quiet,
                None,
                id,
            );
            let rs = sim.registry().get("minecraft:redstone_block").unwrap();
            sim.run(2);
            sim.place_block(Pos::new(2, 1, 1), rs);
            sim.run(2);
            sim.place_block(Pos::new(2, 1, 1), StateId::AIR);
            sim.run(40);
            sim
        }
        "bb_bomber" => {
            let mut sim = load_snbt(
                include_str!("../tests/corpus/structures/bb.snbt"),
                SettleMode::InWorld,
                None,
                id,
            );
            sim.place_block(Pos::new(31, 7, 13), StateId::AIR);
            sim.run(30);
            sim
        }
        "piston_bank_12" => build_piston_bank_12(),
        "door_3x3_flush" => load_snbt(
            include_str!("../tests/corpus/structures/door_3x3_flush.snbt"),
            SettleMode::Quiet,
            None,
            id,
        ),
        "door_4x4_vault" | "door_4x4_vault_stress" => load_snbt(
            include_str!("../tests/corpus/structures/door_4x4_vault_inworld.snbt"),
            SettleMode::InWorld,
            None,
            id,
        ),
        "door_4x4_sliding" => load_snbt(
            include_str!("../tests/corpus/structures/door_4x4_sliding.snbt"),
            SettleMode::Placement,
            None,
            id,
        ),
        "door_6x6_inworld" => load_snbt(
            include_str!("../tests/corpus/structures/door_6x6_inworld.snbt"),
            SettleMode::InWorld,
            None,
            id,
        ),
        "hipster_door" => load_snbt(
            include_str!("../tests/corpus/structures/hipster_door.snbt"),
            SettleMode::InWorld,
            Some(2730),
            id,
        ),
        "comparator_drain" => load_snbt(
            include_str!("../tests/corpus/structures/comparator_drain.snbt"),
            SettleMode::Placement,
            None,
            id,
        ),
        "item_into_hopper" => load_snbt(
            include_str!("../tests/corpus/structures/item_into_hopper.snbt"),
            SettleMode::Placement,
            None,
            id,
        ),
        "item_stream" => load_snbt(
            include_str!("../tests/corpus/structures/item_stream.snbt"),
            SettleMode::Quiet,
            None,
            id,
        ),
        "cart_loop" => load_snbt(
            include_str!("../tests/corpus/structures/cart_loop.snbt"),
            SettleMode::Quiet,
            None,
            id,
        ),
        "cart_chain" => load_snbt(
            include_str!("../tests/corpus/structures/cart_chain.snbt"),
            SettleMode::Quiet,
            None,
            id,
        ),
        "hybrid_logic_piston" => build_hybrid_logic_piston(),
        "adder32_active" => {
            let mut sim = load_snbt(
                include_str!("../tests/corpus/structures/adder32.snbt"),
                SettleMode::Placement,
                None,
                id,
            );
            logic::prepare_adder(&mut sim);
            sim
        }
        "logic_network" => {
            let src = logic::network_fixture();
            let mut sim = load_snbt(&src, SettleMode::Placement, None, id);
            logic::prepare_network(&mut sim);
            sim
        }
        other => panic!("unknown case {other}"),
    }
}

fn step_case(sim: &mut Simulation, id: &str, tick: u64) {
    match id {
        "piston_bank_12" => {
            if tick.is_multiple_of(12) {
                sim.use_block(Pos::new(2, 1, 2));
            }
        }
        "door_4x4_vault" => {
            if matches!(tick, 10 | 40 | 70) {
                sim.use_block(Pos::new(7, 5, 1));
            }
        }
        "door_4x4_vault_stress" => {
            if matches!(tick, 10 | 15 | 30 | 45 | 47 | 80) {
                sim.use_block(Pos::new(7, 5, 1));
            }
        }
        "door_4x4_sliding" => {
            if matches!(tick, 10 | 60) {
                sim.use_block(Pos::new(7, 3, 0));
            }
        }
        "door_6x6_inworld" => {
            if matches!(tick, 10 | 60) {
                sim.use_block(Pos::new(10, 4, 1));
            }
        }
        "hipster_door" => {
            if matches!(tick % 320, 10 | 170) {
                sim.use_block(Pos::new(12, 7, 13));
            }
        }
        "hybrid_logic_piston" => {
            // Static-only lanes toggle every 20 ticks; piston-driving lanes
            // actuate every 160 ticks so adaptive compiled re-entry pays off.
            if tick.is_multiple_of(20) {
                for lane in [1i32, 3, 5, 7] {
                    sim.use_block(Pos::new(2, 1, 3 + lane * 4));
                }
            }
            if tick.is_multiple_of(160) {
                for lane in [0i32, 2, 4, 6] {
                    sim.use_block(Pos::new(2, 1, 3 + lane * 4));
                }
            }
        }
        "adder32_active" => logic::inputs(sim, "adder_active", tick),
        "logic_network" => logic::inputs(sim, "logic_network", tick),
        _ => {}
    }
    sim.step();
}

#[derive(Default)]
struct ComponentCounts {
    non_air: usize,
    pistons: usize,
    observers: usize,
    wires: usize,
    diodes: usize,
    hoppers: usize,
}

fn count_components(sim: &Simulation) -> ComponentCounts {
    let mut c = ComponentCounts::default();
    for (_, state) in sim.world().iter_non_air() {
        c.non_air += 1;
        let desc = sim.registry().descriptor(state).unwrap_or("");
        if desc.starts_with("minecraft:piston") || desc.starts_with("minecraft:sticky_piston") {
            c.pistons += 1;
        } else if desc.starts_with("minecraft:observer") {
            c.observers += 1;
        } else if desc.starts_with("minecraft:redstone_wire") {
            c.wires += 1;
        } else if desc.starts_with("minecraft:repeater")
            || desc.starts_with("minecraft:comparator")
            || desc.starts_with("minecraft:redstone_torch")
            || desc.starts_with("minecraft:redstone_wall_torch")
        {
            c.diodes += 1;
        } else if desc.starts_with("minecraft:hopper") {
            c.hoppers += 1;
        }
    }
    c
}

fn world_fingerprint(sim: &Simulation) -> String {
    let mut h = blake3::Hasher::new();
    h.update(&sim.tick_count().to_le_bytes());
    for (pos, state) in sim.world().iter_non_air() {
        h.update(&pos.x.to_le_bytes());
        h.update(&pos.y.to_le_bytes());
        h.update(&pos.z.to_le_bytes());
        let d = sim.registry().descriptor(state).unwrap_or("").as_bytes();
        h.update(&(d.len() as u64).to_le_bytes());
        h.update(d);
    }
    h.finalize().to_hex().to_string()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let json_out = args.iter().any(|a| a == "--json");
    let filter_case = args
        .windows(2)
        .find(|w| w[0] == "--case")
        .map(|w| w[1].as_str());
    let samples: usize = args
        .windows(2)
        .find(|w| w[0] == "--samples")
        .and_then(|w| w[1].parse().ok())
        .unwrap_or(5);

    let engine_label = if cfg!(feature = "live-wire-plans") {
        "mc-tick+live-wire-plans"
    } else {
        "mc-tick"
    };

    if !json_out {
        println!(
            "{:<22} {:<18} {:>6} {:>5} {:>8} {:>10} {:>7} | {:>9} {:>9} {:>8}",
            "Case",
            "Category",
            "Blocks",
            "Actv",
            "us/tick",
            "TPS",
            "Chg/t",
            "BlkEff*",
            "ActEff*",
            "WorkEff*"
        );
        println!(
            "  (* Higher = better: BlkEff = M blk*t/s, ActEff = M act*t/s, WorkEff = M chg/s)"
        );
        println!("{}", "-".repeat(114));
    }

    let mut rows = Vec::new();
    let mut efficiency_summary: Vec<(String, f64, f64, f64, f64)> = Vec::new();
    for spec in DATASET {
        if let Some(want) = filter_case {
            if spec.id != want && spec.category != want {
                continue;
            }
        }
        let mut sim = prepare(spec.id);
        let counts = count_components(&sim);
        let ckpt = sim.checkpoint();

        // Measure changes + deterministic end-state fingerprint on one recorded pass.
        {
            let mut rec_sim = prepare(spec.id);
            rec_sim.set_rng_seed(0);
            rec_sim.record();
            for t in 0..spec.ticks {
                step_case(&mut rec_sim, spec.id, t);
            }
            let total_changes = rec_sim.recorded().len();
            let fp = world_fingerprint(&rec_sim);
            drop(rec_sim);

            // Timed unrecorded samples (1 untimed warmup + `samples` measured).
            let iters = spec.default_iters;
            let mut sample_ns = Vec::with_capacity(samples);
            #[allow(unused_mut)]
            let mut compiled_compiles = 0u64;
            for s in 0..=samples {
                let mut elapsed_ns = 0u128;
                for _ in 0..iters {
                    sim.restore(&ckpt);
                    sim.discard_recording();
                    sim.set_rng_seed(0);
                    let start = Instant::now();
                    for t in 0..spec.ticks {
                        step_case(&mut sim, spec.id, t);
                    }
                    elapsed_ns += start.elapsed().as_nanos();
                    #[cfg(feature = "live-wire-plans")]
                    {
                        compiled_compiles = sim.compiled_tick_compiles();
                    }
                }
                if s > 0 {
                    sample_ns.push(elapsed_ns);
                }
            }
            // Verify unrecorded end-state fingerprint matches recorded pass bit-for-bit.
            assert_eq!(
                world_fingerprint(&sim),
                fp,
                "{}: unrecorded fingerprint diverged from recorded!",
                spec.id
            );
            sample_ns.sort_unstable();
            let median_ns = sample_ns[sample_ns.len() / 2];
            let total_ticks = spec.ticks as f64 * iters as f64;
            let us_per_tick = (median_ns as f64 / 1000.0) / total_ticks;
            let tps = 1_000_000.0 / us_per_tick;
            let realtime = tps / 20.0;
            let chg_per_tick = total_changes as f64 / spec.ticks as f64;
            let active_components =
                counts.pistons + counts.observers + counts.wires + counts.diodes + counts.hoppers;
            // Efficiency scores (higher = better):
            // - BlkEff  = M (non_air_blocks * ticks) / s   [scale efficiency]
            // - ActEff  = M (active_components * ticks) / s [redstone-component efficiency]
            // - WorkEff = M (block_changes) / s             [dynamic work efficiency; inverse of ns/change]
            let blk_eff = (tps * counts.non_air as f64) / 1_000_000.0;
            let act_eff = (tps * active_components as f64) / 1_000_000.0;
            let work_eff = (tps * chg_per_tick) / 1_000_000.0;

            if !json_out {
                println!(
                    "{:<22} {:<18} {:>6} {:>5} {:>8.3} {:>10.0} {:>7.1} | {:>9.2} {:>9.2} {:>8.3}",
                    spec.id,
                    spec.category,
                    counts.non_air,
                    active_components,
                    us_per_tick,
                    tps,
                    chg_per_tick,
                    blk_eff,
                    act_eff,
                    work_eff,
                );
            }
            efficiency_summary.push((
                spec.id.to_string(),
                blk_eff,
                act_eff,
                work_eff,
                chg_per_tick,
            ));

            rows.push(json!({
                "id": spec.id,
                "category": spec.category,
                "description": spec.description,
                "engine": engine_label,
                "ticks": spec.ticks,
                "iterations": iters,
                "non_air_blocks": counts.non_air,
                "active_components": active_components,
                "pistons": counts.pistons,
                "observers": counts.observers,
                "wires": counts.wires,
                "diodes": counts.diodes,
                "hoppers": counts.hoppers,
                "changes_per_tick": (chg_per_tick * 100.0).round() / 100.0,
                "us_per_tick": (us_per_tick * 1000.0).round() / 1000.0,
                "single_world_tps": tps.round() as u64,
                "realtime_multiple": (realtime * 10.0).round() / 10.0,
                "blk_eff_m_block_ticks_per_s": (blk_eff * 100.0).round() / 100.0,
                "act_eff_m_active_ticks_per_s": (act_eff * 100.0).round() / 100.0,
                "work_eff_m_changes_per_s": (work_eff * 1000.0).round() / 1000.0,
                "compiled_compiles": compiled_compiles,
                "fingerprint_prefix": &fp[..16],
            }));
        }
    }

    if !json_out && efficiency_summary.len() > 1 {
        println!();
        let mut by_work: Vec<_> = efficiency_summary
            .iter()
            .filter(|(_, _, _, _, chg)| *chg >= 1.0)
            .collect();
        by_work.sort_by(|a, b| a.3.partial_cmp(&b.3).unwrap());
        println!("Lowest WorkEff (M block-changes/s, active circuits >= 1 chg/t — top optimization targets):");
        for (id, blk_e, act_e, work_e, chg) in by_work.iter().take(5) {
            let ns_per_chg = 1000.0 / work_e;
            println!(
                "  {:<22} WorkEff={:>6.3} M chg/s ({:>5.0} ns/chg) | ActEff={:>6.2} | BlkEff={:>7.2} | Chg/t={:.1}",
                id, work_e, ns_per_chg, act_e, blk_e, chg
            );
        }
    }

    if json_out {
        println!("{}", serde_json::to_string_pretty(&json!({
            "engine": engine_label,
            "cases": rows,
        })).unwrap());
    }
}
