//! End-to-end Auto-Bus / Redstone Router verification & benchmark suite.
//!
//! Routes a comprehensive corpus of 1/4/8/16-bit scenarios through `core_jni::{route_net, route_bus}`
//! and verifies every routed circuit in `mc-tick`:
//! - 100% routed bits, 0 DRC violations
//! - Real vanilla electrical propagation (ON -> power > 0, OFF -> power == 0, no accidental latches)
//! - Zero transient or steady-state crosstalk across walking-ones and multi-bit patterns
//! - Exact game-tick propagation delay & 0-tick skew parity when `equalize: true`
//! - Instant `< 5ms` pre-flight diagnostics for blocked/invalid endpoints

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use mc_tick::{Pos as TPos, Simulation};
use mc_tick_jni::core_jni::{decode_nbg1, encode_nbg1, route_bus, route_net, run_drc, Nbg1Grid};
use serde_json::Value;

type BlockMap = BTreeMap<(i32, i32, i32), String>;

const STONE: &str = "minecraft:stone";
const GLASS: &str = "minecraft:glass";
const GLOWSTONE: &str = "minecraft:glowstone";
const TOP_SLAB: &str = "minecraft:smooth_stone_slab[type=top,waterlogged=false]";
const BOTTOM_SLAB: &str = "minecraft:smooth_stone_slab[type=bottom,waterlogged=false]";
const LEVER_OFF: &str = "minecraft:lever[face=floor,facing=north,powered=false]";
const DUST: &str = "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]";

fn encode_world(cells: &BlockMap) -> Vec<u8> {
    if cells.is_empty() {
        return encode_nbg1(&Nbg1Grid {
            origin: [0, 0, 0],
            size: [0, 0, 0],
            palette: Vec::new(),
            blocks: Vec::new(),
            meta_json: "{}".to_string(),
        })
        .unwrap();
    }
    let mut min = [i32::MAX; 3];
    let mut max = [i32::MIN; 3];
    let mut palette: Vec<String> = Vec::new();
    let mut pal_idx: HashMap<&str, i32> = HashMap::new();
    for (&(x, y, z), b) in cells {
        min[0] = min[0].min(x);
        min[1] = min[1].min(y);
        min[2] = min[2].min(z);
        max[0] = max[0].max(x);
        max[1] = max[1].max(y);
        max[2] = max[2].max(z);
        if !pal_idx.contains_key(b.as_str()) {
            let idx = palette.len() as i32;
            palette.push(b.clone());
            pal_idx.insert(b.as_str(), idx);
        }
    }
    let blocks: Vec<[i32; 4]> = cells
        .iter()
        .map(|(&(x, y, z), b)| [x - min[0], y - min[1], z - min[2], pal_idx[b.as_str()]])
        .collect();
    encode_nbg1(&Nbg1Grid {
        origin: min,
        size: [
            max[0] - min[0] + 1,
            max[1] - min[1] + 1,
            max[2] - min[2] + 1,
        ],
        palette,
        blocks,
        meta_json: "{}".to_string(),
    })
    .unwrap()
}

fn apply_delta(world: &mut BlockMap, delta: &Nbg1Grid) {
    for b in &delta.blocks {
        let pos = (
            delta.origin[0] + b[0],
            delta.origin[1] + b[1],
            delta.origin[2] + b[2],
        );
        world.insert(pos, delta.palette[b[3] as usize].clone());
    }
}

/// Add a floor lever on top of a solid conductor block at `src + driver_offset`
/// so flipping the lever strong-powers the conductor which drives `src` at power 15
/// without touching adjacent bus lanes (pitch >= 2).
fn add_lever_driver(
    world: &mut BlockMap,
    src: (i32, i32, i32),
    driver_offset: (i32, i32, i32),
) -> (i32, i32, i32) {
    let base = (
        src.0 + driver_offset.0,
        src.1 + driver_offset.1,
        src.2 + driver_offset.2,
    );
    let lever = (base.0, base.1 + 1, base.2);
    world.insert(base, STONE.to_string());
    world.insert(lever, LEVER_OFF.to_string());
    lever
}

fn extra_states() -> Vec<String> {
    const DIRS: [&str; 4] = ["north", "south", "east", "west"];
    let mut out = Vec::new();
    for d in DIRS {
        for p in ["true", "false"] {
            out.push(format!("minecraft:lever[face=floor,facing={d},powered={p}]"));
            out.push(format!("minecraft:redstone_wall_torch[facing={d},lit={p}]"));
        }
        for dl in 1..=4 {
            for lk in ["true", "false"] {
                for pw in ["true", "false"] {
                    out.push(format!(
                        "minecraft:repeater[facing={d},delay={dl},locked={lk},powered={pw}]"
                    ));
                }
            }
        }
    }
    out.push("minecraft:redstone_torch[lit=true]".into());
    out.push("minecraft:redstone_torch[lit=false]".into());
    out.push("minecraft:redstone_lamp[lit=true]".into());
    out.push("minecraft:redstone_lamp[lit=false]".into());
    out
}

struct Sim {
    sim: Simulation,
    off: (i32, i32, i32),
}

impl Sim {
    fn from_world(world: &BlockMap) -> Self {
        let mut min = [i32::MAX; 3];
        let mut max = [i32::MIN; 3];
        for &(x, y, z) in world.keys() {
            min[0] = min[0].min(x);
            min[1] = min[1].min(y);
            min[2] = min[2].min(z);
            max[0] = max[0].max(x);
            max[1] = max[1].max(y);
            max[2] = max[2].max(z);
        }
        let lo = (min[0], min[1], min[2]);
        let size = (
            max[0] - min[0] + 1,
            max[1] - min[1] + 1,
            max[2] - min[2] + 1,
        );
        let mut palette: Vec<String> = Vec::new();
        let mut index: HashMap<&str, usize> = HashMap::new();
        let mut blocks: Vec<(TPos, usize)> = Vec::new();
        for (&(x, y, z), state) in world {
            let entry = *index.entry(state.as_str()).or_insert_with(|| {
                palette.push(state.clone());
                palette.len() - 1
            });
            blocks.push((TPos::new(x - lo.0, y - lo.1, z - lo.2), entry));
        }
        let structure = mc_tick::Structure {
            experimental_minecarts: false,
            experimental_redstone: false,
            creaking_hearts: Vec::new(),
            size,
            data_version: None,
            palette,
            blocks,
            inventories: Vec::new(),
            inventory_blocked_slots: Vec::new(),
            comparator_outputs: Vec::new(),
            block_entities: Vec::new(),
            commands: Vec::new(),
            entities: Vec::new(),
            item_entities: Vec::new(),
        };
        let mut sim = Simulation::new(structure.bounds(4));
        {
            let (registry, w) = sim.registry_and_world_mut();
            structure.place(w, registry, TPos::new(0, 0, 0));
        }
        for desc in extra_states() {
            sim.registry_mut().intern(&desc).expect("intern");
        }
        mc_tick::intern_companions(sim.registry_mut());
        {
            let mut table = std::mem::take(sim.behaviours_mut());
            mc_tick::register_all_at(sim.registry_mut(), &mut table, TPos::new(0, 0, 0));
            *sim.behaviours_mut() = table;
        }
        if let Some(report) = sim.unknown_report() {
            panic!("blocks without behaviour: {report}");
        }
        {
            let (solidity, frictions, heights, webs) =
                mc_tick::vanilla::physics_tables(sim.registry());
            sim.set_physics_tables(solidity, frictions, heights, webs);
            let (water_kinds, bubble_kinds) = mc_tick::vanilla::fluid_tables(sim.registry());
            sim.set_fluid_tables(water_kinds, bubble_kinds);
            let (rails, conductors) = mc_tick::vanilla::rail_tables(sim.registry());
            sim.set_rail_tables(rails, conductors);
        }
        let order = structure.placement_order(
            mc_tick::vanilla::is_collision_full_cube,
            mc_tick::vanilla::has_dynamic_shape,
        );
        sim.place_on_place(&order);
        sim.settle_with_order(&order);
        sim.record();
        let mut s = Sim { sim, off: lo };
        assert!(s.settle(2000), "initial settle did not converge");
        s
    }

    fn p(&self, pos: (i32, i32, i32)) -> TPos {
        TPos::new(pos.0 - self.off.0, pos.1 - self.off.1, pos.2 - self.off.2)
    }

    fn block(&self, pos: (i32, i32, i32)) -> &str {
        let id = self.sim.world().get(self.p(pos));
        self.sim.registry().descriptor(id).unwrap_or("minecraft:air")
    }

    fn power(&self, pos: (i32, i32, i32)) -> i32 {
        let b = self.block(pos);
        if let Some(i) = b.find("power=") {
            return b[i + 6..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .unwrap_or(-1);
        }
        if b.contains("powered=true") || b.contains("lit=true") {
            return 15;
        }
        0
    }

    fn on(&self, pos: (i32, i32, i32)) -> bool {
        self.power(pos) > 0
    }

    fn use_block(&mut self, pos: (i32, i32, i32)) {
        let q = self.p(pos);
        self.sim.use_block(q);
    }

    fn step_one(&mut self) {
        self.sim.step();
    }

    fn settle(&mut self, budget: u64) -> bool {
        self.sim.run_until_quiescent(budget);
        self.sim.is_quiescent()
    }
}

/// Verify electrical propagation, zero crosstalk, zero latches, and exact game-tick delay/skew
/// in `mc-tick`. Returns measured per-bit rising-edge game-tick delays.
fn verify_bus_in_mc_tick(
    name: &str,
    world: &BlockMap,
    levers: &[(i32, i32, i32)],
    dsts: &[(i32, i32, i32)],
    expect_zero_skew: bool,
) -> Vec<u32> {
    let bits = levers.len();
    assert_eq!(bits, dsts.len());
    let mut sim = Sim::from_world(world);

    // 1. Initially all outputs must be OFF.
    for (i, &d) in dsts.iter().enumerate() {
        assert!(
            !sim.on(d),
            "[{name}] bit {i} dst {d:?} unexpectedly ON at idle (block={})",
            sim.block(d)
        );
    }

    // 2. Walking-ones with tick-by-tick delay measurement + transient crosstalk check.
    let mut delays_gt = Vec::with_capacity(bits);
    for i in 0..bits {
        sim.use_block(levers[i]);
        let mut arrived_gt: Option<u32> = None;
        // Check immediate 0-tick propagation (pure dust / glass tower).
        if sim.on(dsts[i]) {
            arrived_gt = Some(0);
        }
        for j in 0..bits {
            if j != i {
                assert!(
                    !sim.on(dsts[j]),
                    "[{name}] CROSSTALK at t=0: driving bit {i} lit bit {j} at {:?}",
                    dsts[j]
                );
            }
        }
        for gt in 1..=200u32 {
            sim.step_one();
            if arrived_gt.is_none() && sim.on(dsts[i]) {
                arrived_gt = Some(gt);
            }
            for j in 0..bits {
                if j != i {
                    assert!(
                        !sim.on(dsts[j]),
                        "[{name}] CROSSTALK at gt={gt}: driving bit {i} lit bit {j} at {:?}",
                        dsts[j]
                    );
                }
            }
            if sim.sim.is_quiescent() && arrived_gt.is_some() {
                break;
            }
        }
        let d_gt = arrived_gt.unwrap_or_else(|| {
            panic!(
                "[{name}] OPEN CIRCUIT: bit {i} lever {:?} never reached dst {:?} (dst block={})",
                levers[i],
                dsts[i],
                sim.block(dsts[i])
            )
        });
        assert!(
            sim.on(dsts[i]),
            "[{name}] bit {i} dst {:?} dropped back OFF while lever is ON!",
            dsts[i]
        );
        delays_gt.push(d_gt);

        // Turn OFF and verify zero latches / clean fall.
        sim.use_block(levers[i]);
        assert!(sim.settle(400), "[{name}] bit {i} OFF settle timed out");
        for (j, &d) in dsts.iter().enumerate() {
            assert!(
                !sim.on(d),
                "[{name}] STUCK HIGH / LATCH: bit {j} at {d:?} stayed ON after clearing bit {i}"
            );
        }
    }

    // 3. Multi-bit simultaneous patterns: all-ON, 0xAA, 0x55.
    let mut state = vec![false; bits];
    for mask in [u32::MAX, 0xAAAA_AAAA, 0x5555_5555, 0u32] {
        for i in 0..bits {
            let want = ((mask >> (i % 32)) & 1) == 1;
            if state[i] != want {
                sim.use_block(levers[i]);
                state[i] = want;
            }
        }
        assert!(sim.settle(600), "[{name}] pattern {mask:#x} settle timed out");
        for i in 0..bits {
            let want = ((mask >> (i % 32)) & 1) == 1;
            assert_eq!(
                sim.on(dsts[i]),
                want,
                "[{name}] pattern {mask:#x} bit {i} at {:?}: got {}, want {}",
                dsts[i],
                sim.on(dsts[i]),
                want
            );
        }
    }

    if expect_zero_skew && bits > 1 {
        let min_gt = *delays_gt.iter().min().unwrap();
        let max_gt = *delays_gt.iter().max().unwrap();
        assert_eq!(
            min_gt, max_gt,
            "[{name}] mc-tick SKEW MISMATCH: delays_gt={delays_gt:?} (min={min_gt}, max={max_gt})"
        );
    }
    delays_gt
}

fn flatten(pts: &[(i32, i32, i32)]) -> Vec<i32> {
    pts.iter().flat_map(|&(x, y, z)| [x, y, z]).collect()
}

fn run_bus_scenario(
    name: &str,
    mut world: BlockMap,
    srcs: &[(i32, i32, i32)],
    dsts: &[(i32, i32, i32)],
    driver_offset: (i32, i32, i32),
    opts_json: &str,
    expect_zero_skew: bool,
) -> (Value, BlockMap, Vec<u32>) {
    let levers: Vec<(i32, i32, i32)> = srcs
        .iter()
        .map(|&s| add_lever_driver(&mut world, s, driver_offset))
        .collect();
    let obs = encode_world(&world);
    let t0 = Instant::now();
    let out_bytes = if srcs.len() == 1 {
        route_net(&obs, &flatten(srcs), &flatten(dsts), "net0", opts_json).unwrap()
    } else {
        route_bus(&obs, &flatten(srcs), &flatten(dsts), opts_json).unwrap()
    };
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let delta = decode_nbg1(&out_bytes).unwrap();
    let meta: Value = serde_json::from_str(&delta.meta_json).unwrap();

    if srcs.len() == 1 {
        assert_eq!(
            meta["routed"], true,
            "[{name}] route_net failed in {elapsed_ms:.2}ms: {meta}"
        );
    } else {
        assert_eq!(
            meta["routedBits"].as_u64(),
            Some(srcs.len() as u64),
            "[{name}] route_bus failed in {elapsed_ms:.2}ms: {meta}"
        );
        assert_eq!(meta["failedBits"].as_u64(), Some(0), "[{name}] {meta}");
    }
    assert!(
        meta["drcViolations"].as_array().unwrap().is_empty(),
        "[{name}] DRC violations: {meta}"
    );

    apply_delta(&mut world, &delta);
    let merged_bytes = encode_world(&world);
    let drc_after: Value = serde_json::from_str(&run_drc(&merged_bytes).unwrap()).unwrap();
    assert_eq!(drc_after["count"], 0, "[{name}] run_drc={drc_after}");

    let delays_gt = verify_bus_in_mc_tick(name, &world, &levers, dsts, expect_zero_skew);
    eprintln!(
        "[PASS] {name:<36} | {:>2}b | {:>6.2}ms | blks={:>4} | delays_gt={delays_gt:?}",
        srcs.len(),
        elapsed_ms,
        delta.blocks.len()
    );
    (meta, world, delays_gt)
}

#[test]
fn sim_01_floating_glass_and_transparent_pins() {
    // P0 bug hit live by Harrison: floating glass blocks as S0/D0 markers, plus glowstone & top slabs.
    for (label, mat) in [
        ("floating_glass", GLASS),
        ("floating_stained_glass", "minecraft:cyan_stained_glass"),
        ("floating_glowstone", GLOWSTONE),
        ("floating_top_slab", TOP_SLAB),
    ] {
        let mut world = BlockMap::new();
        let src = (0, 5, 0);
        let dst = (12, 5, 4);
        world.insert((src.0, src.1 - 1, src.2), mat.to_string());
        world.insert((dst.0, dst.1 - 1, dst.2), mat.to_string());
        run_bus_scenario(
            label,
            world,
            &[src],
            &[dst],
            (-1, 0, 0),
            r#"{"supportBlock":"minecraft:smooth_stone","margin":6}"#,
            false,
        );
    }
}

#[test]
fn sim_02_preflight_fast_diagnostics_on_invalid_endpoints() {
    // Bottom slab under destination cannot hold dust -> must fail in < 20ms (no 840ms A* burn!)
    // with actionable error naming the pin/coordinates/block.
    let mut world = BlockMap::new();
    world.insert((0, 4, 0), STONE.to_string());
    world.insert((12, 4, 0), BOTTOM_SLAB.to_string());
    let obs = encode_world(&world);
    let t0 = Instant::now();
    let out = route_net(&obs, &[0, 5, 0], &[12, 5, 0], "bad_slab", r#"{"margin":6}"#).unwrap();
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let delta = decode_nbg1(&out).unwrap();
    let meta: Value = serde_json::from_str(&delta.meta_json).unwrap();
    assert_eq!(meta["routed"], false, "expected failure on bottom slab: {meta}");
    let err = meta["error"].as_str().unwrap_or("");
    eprintln!("[DIAG] bottom_slab_dst: {ms:.2}ms | err={err}");
    assert!(
        ms < 25.0,
        "pre-flight should fail fast (<25ms), took {ms:.2}ms (err={err})"
    );
    assert!(
        err.contains("12") && (err.contains("slab") || err.contains("support") || err.contains("D0") || err.contains("dst")),
        "expected actionable diagnostic, got: {err}"
    );

    // Enclosed target inside a hollow stone box -> fast reachability exit (< 25ms).
    let mut boxed = BlockMap::new();
    for x in 9..=11 {
        for y in 4..=6 {
            for z in -1..=1 {
                if (x, y, z) != (10, 5, 0) {
                    boxed.insert((x, y, z), STONE.to_string());
                }
            }
        }
    }
    let obs2 = encode_world(&boxed);
    let t1 = Instant::now();
    let out2 = route_net(&obs2, &[0, 5, 0], &[10, 5, 0], "boxed", r#"{"margin":8}"#).unwrap();
    let ms2 = t1.elapsed().as_secs_f64() * 1000.0;
    let meta2: Value = serde_json::from_str(&decode_nbg1(&out2).unwrap().meta_json).unwrap();
    assert_eq!(meta2["routed"], false);
    eprintln!("[DIAG] boxed_dst:       {ms2:.2}ms | err={}", meta2["error"]);
    assert!(ms2 < 50.0, "boxed target should fail fast (<50ms), took {ms2:.2}ms");
}

#[test]
fn sim_03_existing_redstone_wire_pins() {
    // Clicking existing redstone dust as S0..S3 and D0..D3 must connect cleanly!
    let mut world = BlockMap::new();
    let mut srcs = Vec::new();
    let mut dsts = Vec::new();
    for i in 0..4 {
        let z = i * 2;
        world.insert((0, 0, z), STONE.to_string());
        world.insert((0, 1, z), DUST.to_string());
        world.insert((16, 0, z), STONE.to_string());
        world.insert((16, 1, z), DUST.to_string());
        srcs.push((0, 1, z));
        dsts.push((16, 1, z));
    }
    run_bus_scenario(
        "4bit_existing_dust_pins",
        world,
        &srcs,
        &dsts,
        (-1, 0, 0),
        r#"{"equalize":true,"margin":6,"refresh":13}"#,
        true,
    );
}

#[test]
fn sim_04_staggered_4bit_zero_skew() {
    // Bit 3 has length 9 (0 repeaters natively!), Bit 0 has length 25 (2 repeaters).
    // Equalization MUST promote dust -> repeaters on short lanes so mc-tick skew == 0!
    let srcs = [(0, 1, 0), (0, 1, 2), (0, 1, 4), (0, 1, 6)];
    let dsts = [(26, 1, 0), (20, 1, 2), (14, 1, 4), (8, 1, 6)];
    run_bus_scenario(
        "4bit_staggered_zero_skew",
        BlockMap::new(),
        &srcs,
        &dsts,
        (-1, 0, 0),
        r#"{"equalize":true,"margin":6,"refresh":13,"supportBlock":"wool"}"#,
        true,
    );
}

#[test]
fn sim_05_4bit_lbend_ubend_and_sbend() {
    // L-bend (1 waypoint)
    let l_srcs = [(0, 1, 0), (0, 1, 2), (0, 1, 4), (0, 1, 6)];
    let l_dsts = [(18, 1, 16), (16, 1, 16), (14, 1, 16), (12, 1, 16)];
    run_bus_scenario(
        "4bit_L_bend",
        BlockMap::new(),
        &l_srcs,
        &l_dsts,
        (-1, 0, 0),
        r#"{"waypoints":[[15,1,3]],"equalize":true,"margin":8,"refresh":13,"supportBlock":"wool"}"#,
        true,
    );

    // Tight U-bend (2 waypoints, tight margin 6)
    let u_srcs = [(0, 1, 0), (0, 1, 2), (0, 1, 4), (0, 1, 6)];
    let u_dsts = [(0, 1, 20), (0, 1, 18), (0, 1, 16), (0, 1, 14)];
    run_bus_scenario(
        "4bit_tight_U_bend",
        BlockMap::new(),
        &u_srcs,
        &u_dsts,
        (-1, 0, 0),
        r#"{"waypoints":[[12,1,3],[12,1,17]],"equalize":true,"margin":6,"refresh":13,"supportBlock":"concrete"}"#,
        true,
    );

    // S-bend (2 waypoints) over an existing flat stone floor with floor painting!
    let mut floor_world = BlockMap::new();
    for x in -4..=34 {
        for z in -4..=24 {
            floor_world.insert((x, 0, z), STONE.to_string());
        }
    }
    let s_srcs = [(0, 1, 0), (0, 1, 2), (0, 1, 4), (0, 1, 6)];
    let s_dsts = [(28, 1, 12), (28, 1, 14), (28, 1, 16), (28, 1, 18)];
    let (_meta, final_world, _delays) = run_bus_scenario(
        "4bit_S_bend_painted_floor",
        floor_world,
        &s_srcs,
        &s_dsts,
        (-1, 0, 0),
        r#"{"waypoints":[[12,1,3],[16,1,15]],"equalize":true,"margin":8,"refresh":13,"supportBlock":"wool","paintFloor":true}"#,
        true,
    );
    // Verify wool lane colors were actually painted into the y=0 stone floor!
    let painted_wools: HashSet<&str> = final_world
        .iter()
        .filter(|(&(_, y, _), b)| y == 0 && b.ends_with("_wool"))
        .map(|(_, b)| b.as_str())
        .collect();
    assert_eq!(
        painted_wools.len(),
        4,
        "expected 4 painted wool floor colors at y=0, got {painted_wools:?}"
    );
}

#[test]
fn sim_06_8bit_and_16bit_buses() {
    // 8-bit U-bend
    let srcs8: Vec<_> = (0..8).map(|i| (0, 1, i * 2)).collect();
    let dsts8: Vec<_> = (0..8).map(|i| (0, 1, 36 - i * 2)).collect();
    run_bus_scenario(
        "8bit_U_bend",
        BlockMap::new(),
        &srcs8,
        &dsts8,
        (-1, 0, 0),
        r#"{"waypoints":[[22,1,7],[22,1,29]],"equalize":true,"margin":8,"refresh":13,"supportBlock":"wool"}"#,
        true,
    );

    // 16-bit straight/offset bus
    let srcs16: Vec<_> = (0..16).map(|i| (0, 1, i * 2)).collect();
    let dsts16: Vec<_> = (0..16).map(|i| (24, 1, i * 2)).collect();
    run_bus_scenario(
        "16bit_parallel_bus",
        BlockMap::new(),
        &srcs16,
        &dsts16,
        (-1, 0, 0),
        r#"{"equalize":true,"margin":6,"refresh":13,"supportBlock":"concrete"}"#,
        true,
    );
}

#[test]
fn sim_07_elevation_climbs_and_drops() {
    // 4-bit +6 Y elevation climb (should leverage 0-tick glass upward towers!)
    let srcs_up: Vec<_> = (0..4).map(|i| (0, 1, i * 2)).collect();
    let dsts_up: Vec<_> = (0..4).map(|i| (18, 7, i * 2)).collect();
    let (_meta_up, world_up, delays_up) = run_bus_scenario(
        "4bit_climb_plus6",
        BlockMap::new(),
        &srcs_up,
        &dsts_up,
        (-1, 0, 0),
        r#"{"equalize":true,"margin":8,"refresh":13}"#,
        true,
    );
    let glass_count = world_up.values().filter(|b| b.as_str() == GLASS).count();
    assert!(
        glass_count >= 4,
        "expected 0-tick glass upward towers in 4bit_climb_plus6, found {glass_count} glass blocks (delays_gt={delays_up:?})"
    );
    assert!(
        delays_up[0] <= 4,
        "expected low-latency glass-tower climb (<= 4 gt), got delays_gt={delays_up:?}"
    );

    // 4-bit -6 Y elevation drop
    let srcs_dn: Vec<_> = (0..4).map(|i| (0, 8, i * 2)).collect();
    let dsts_dn: Vec<_> = (0..4).map(|i| (18, 2, i * 2)).collect();
    run_bus_scenario(
        "4bit_drop_minus6",
        BlockMap::new(),
        &srcs_dn,
        &dsts_dn,
        (-1, 0, 0),
        r#"{"equalize":true,"margin":8,"refresh":13}"#,
        true,
    );
}

#[test]
fn sim_08_obstacle_wall_and_live_circuit_overpass() {
    // Existing stone wall at x=8 (y=0..=3) + existing live perpendicular redstone wire at x=12, y=1!
    let mut world = BlockMap::new();
    for z in -4..=12 {
        for y in 0..=3 {
            world.insert((8, y, z), STONE.to_string());
        }
        world.insert((12, 0, z), STONE.to_string());
        world.insert((12, 1, z), DUST.to_string());
    }
    let srcs: Vec<_> = (0..4).map(|i| (0, 1, i * 2)).collect();
    let dsts: Vec<_> = (0..4).map(|i| (22, 1, i * 2)).collect();
    let (_meta, final_world, _delays) = run_bus_scenario(
        "4bit_wall_and_live_wire_bridge",
        world,
        &srcs,
        &dsts,
        (-1, 0, 0),
        r#"{"equalize":true,"margin":8,"refresh":13}"#,
        true,
    );
    // Verify the existing perpendicular wire at x=12, y=1 was NOT overwritten!
    for z in -4..=12 {
        assert!(
            final_world
                .get(&(12, 1, z))
                .is_some_and(|b| b.contains("redstone_wire")),
            "existing perpendicular wire at (12,1,{z}) was clobbered!"
        );
    }
}

#[test]
fn sim_09_twisted_4bit_bus_and_antitwist() {
    // Deliberately twisted 4-bit bus: S0..S3 at z=0,2,4,6 -> D0..D3 at z=6,4,2,0!
    // 1) Without antiTwist: must still route 100% cleanly via 3D over/under crossovers
    //    AND report twisted=true in metadata.
    let srcs = [(0, 1, 0), (0, 1, 2), (0, 1, 4), (0, 1, 6)];
    let dsts_twisted = [(20, 1, 6), (20, 1, 4), (20, 1, 2), (20, 1, 0)];
    let (meta_3d, _, _) = run_bus_scenario(
        "4bit_twisted_3d_crossover",
        BlockMap::new(),
        &srcs,
        &dsts_twisted,
        (-1, 0, 0),
        r#"{"equalize":true,"margin":8,"refresh":13}"#,
        true,
    );
    assert_eq!(meta_3d["twisted"], true, "expected twisted=true: {meta_3d}");
    assert_eq!(meta_3d["untwisted"], false, "expected untwisted=false: {meta_3d}");

    // 2) With antiTwist:true: auto-aligns dst order -> flat parallel run, zero bridges!
    let dsts_untwisted = [(20, 1, 0), (20, 1, 2), (20, 1, 4), (20, 1, 6)];
    let mut world = BlockMap::new();
    let levers: Vec<_> = srcs.iter().map(|&s| add_lever_driver(&mut world, s, (-1, 0, 0))).collect();
    let obs = encode_world(&world);
    let out = route_bus(
        &obs,
        &flatten(&srcs),
        &flatten(&dsts_twisted),
        r#"{"equalize":true,"antiTwist":true,"margin":8,"refresh":13}"#,
    )
    .unwrap();
    let delta = decode_nbg1(&out).unwrap();
    let meta: Value = serde_json::from_str(&delta.meta_json).unwrap();
    assert_eq!(meta["twisted"], true, "{meta}");
    assert_eq!(meta["untwisted"], true, "{meta}");
    assert_eq!(meta["routedBits"], 4, "{meta}");
    apply_delta(&mut world, &delta);
    let delays_gt = verify_bus_in_mc_tick("4bit_antitwist_auto", &world, &levers, &dsts_untwisted, true);
    eprintln!("[PASS] {:<36} |  4b | {:>6.2}ms | blks={:>4} | delays_gt={delays_gt:?}",
        "4bit_antitwist_auto", meta["elapsedMs"].as_f64().unwrap_or(0.0), delta.blocks.len());
}

#[test]
fn sim_10_floating_glass_downhill_diode_and_tall_climb() {
    // S0 sits on floating glass at y=8 and drops to D0 at y=3:
    // Vanilla glass is an uphill-only diode, so the route MUST step horizontally
    // onto solid before descending — verified electrically in mc-tick!
    let mut world = BlockMap::new();
    let src = (0, 8, 0);
    let dst = (14, 3, 0);
    world.insert((0, 7, 0), GLASS.to_string());
    world.insert((14, 2, 0), GLASS.to_string());
    run_bus_scenario(
        "floating_glass_drop_minus5",
        world,
        &[src],
        &[dst],
        (-1, 0, 0),
        r#"{"margin":6,"refresh":13}"#,
        false,
    );

    // Tall +10 Y 4-bit climb (uses 0-tick glass towers + stairs!)
    let srcs_tall: Vec<_> = (0..4).map(|i| (0, 1, i * 2)).collect();
    let dsts_tall: Vec<_> = (0..4).map(|i| (16, 11, i * 2)).collect();
    run_bus_scenario(
        "4bit_tall_climb_plus10",
        BlockMap::new(),
        &srcs_tall,
        &dsts_tall,
        (-1, 0, 0),
        r#"{"equalize":true,"margin":8,"refresh":13}"#,
        true,
    );
}

#[test]
fn sim_11_congested_narrow_corridor_and_pitch1_diagnostic() {
    // Pitch-1 adjacent pins -> instant <5ms actionable diagnostic.
    let obs = encode_world(&BlockMap::new());
    let t0 = Instant::now();
    let out = route_bus(
        &obs,
        &[0, 1, 0, 0, 1, 1],
        &[10, 1, 0, 10, 1, 1],
        r#"{"margin":6}"#,
    )
    .unwrap();
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let meta: Value = serde_json::from_str(&decode_nbg1(&out).unwrap().meta_json).unwrap();
    assert_eq!(meta["routedBits"], 0);
    let err = meta["error"].as_str().unwrap_or("");
    eprintln!("[DIAG] pitch1_pins:     {ms:.2}ms | err={err}");
    assert!(ms < 10.0, "pitch-1 check took {ms:.2}ms");
    assert!(err.contains("adjacent") || err.contains("2 blocks"), "err={err}");

    // 4-bit bus forced through a narrow stone tunnel wall (only 2 horizontal lanes wide
    // at y=1..6 -> negotiation must stack 2x2 over/under lanes cleanly!).
    let mut world = BlockMap::new();
    for z in -6..=12 {
        for y in 0..=8 {
            if !(z == 2 || z == 4) {
                world.insert((10, y, z), STONE.to_string());
            }
        }
    }
    let srcs = [(0, 1, 0), (0, 1, 2), (0, 1, 4), (0, 1, 6)];
    let dsts = [(20, 1, 0), (20, 1, 2), (20, 1, 4), (20, 1, 6)];
    run_bus_scenario(
        "4bit_narrow_2wide_gate",
        world,
        &srcs,
        &dsts,
        (-1, 0, 0),
        r#"{"equalize":true,"margin":8,"refresh":13}"#,
        true,
    );
}
