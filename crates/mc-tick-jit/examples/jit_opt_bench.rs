//! Before/After benchmark & tick-exact parity suite for Cranelift JIT optimizations:
//! 1. Static-geometry redstone blocks (Copper Bulbs, Note Blocks, Trapdoors, Static Observers)
//! 2. Native Cranelift outer tick-wheel loop (`run_ticks`), inline `DelayChain`, inline `I8X16` `LockBank`
//! 3. Tiered lazy hot-chunk compilation above `DEFAULT_MAX_JIT_NODES` (4,096 gates)
//! 4. Real-world `PurplersSudokuGenerator.schem` (1.51M cells, `HybridTickGraph`, `diff = 0`)
//!
//! Usage:
//!   cargo run --release --locked -p mc-tick-jit --example jit_opt_bench -- [/tmp/PurplersSudokuGenerator.schem]

use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::time::Instant;

use mc_tick::{
    intern_companions, register_all, Bounds, Inventory, ItemStack, Pos, Simulation, StateId,
};
use mc_tick_jit::{HybridStepOutcome, HybridTickGraph, NativeTickGraph, TickGraph};
use quartz_nbt::io::{read_nbt, Flavor};
use quartz_nbt::{NbtCompound, NbtList, NbtTag};

type BoxErr = Box<dyn std::error::Error>;

const DEFAULT_MAX_JIT: usize = 4096;

fn build_sim(bounds: Bounds, blocks: &[(Pos, &str)]) -> Simulation {
    let mut sim = Simulation::new(bounds);
    let mut ids = Vec::with_capacity(blocks.len());
    for &(_, desc) in blocks {
        let sid = sim.registry_mut().intern(desc).expect("intern");
        ids.push(sid);
    }
    intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
    }
    for (&(pos, _), sid) in blocks.iter().zip(ids) {
        sim.world_mut().set(pos, sid);
    }
    sim
}

fn step_n(sim: &mut Simulation, n: u64) {
    for _ in 0..n {
        sim.step();
    }
}

/// Compare every non-air block state (optionally skipping `redstone_wire` when
/// comparing `NativeTickGraph::sync_to_sim`, which updates gates directly).
fn diff_worlds(a: &Simulation, b: &Simulation, include_wires: bool) -> usize {
    let mut diffs = 0usize;
    let mut seen: HashMap<Pos, StateId> = HashMap::new();
    for (p, s) in a.world().iter_non_air() {
        seen.insert(p, s);
    }
    for (p, s) in b.world().iter_non_air() {
        let sa = seen.remove(&p).unwrap_or(StateId::AIR);
        let da = a.registry().descriptor(sa).unwrap_or("minecraft:air");
        let db = b.registry().descriptor(s).unwrap_or("minecraft:air");
        if !include_wires
            && (da.starts_with("minecraft:redstone_wire")
                || db.starts_with("minecraft:redstone_wire"))
        {
            continue;
        }
        if da != db {
            diffs += 1;
        }
    }
    for (_, sa) in seen {
        if sa != StateId::AIR {
            let da = a.registry().descriptor(sa).unwrap_or("minecraft:air");
            if !include_wires && da.starts_with("minecraft:redstone_wire") {
                continue;
            }
            diffs += 1;
        }
    }
    diffs
}

/// 1. Modern 26.3 circuit: 32 lanes of Lever -> Repeater -> NoteBlock -> Observer -> CopperBulb -> Comparator -> Repeater -> IronTrapdoor -> Observer -> CopperBulb -> Comparator -> Lamp.
fn bench_modern_static_blocks() {
    let lanes = 32i32;
    let bounds = Bounds::new(Pos::new(-2, -1, -2), Pos::new(16, 4, lanes * 3 + 2));
    let mut qblocks: Vec<(Pos, &str)> = Vec::new();
    for lane in 0..lanes {
        let z = lane * 3;
        for x in 0..=11 {
            qblocks.push((Pos::new(x, 0, z), "minecraft:stone"));
        }
        qblocks.push((Pos::new(0, 1, z), "minecraft:lever[face=floor,facing=east,powered=false]"));
        qblocks.push((Pos::new(1, 1, z), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"));
        qblocks.push((Pos::new(2, 1, z), "minecraft:note_block[instrument=harp,note=0,powered=false]"));
        qblocks.push((Pos::new(3, 1, z), "minecraft:observer[facing=west,powered=false]"));
        qblocks.push((Pos::new(4, 1, z), "minecraft:copper_bulb[lit=false,powered=false]"));
        qblocks.push((Pos::new(5, 1, z), "minecraft:comparator[facing=west,mode=compare,powered=false]"));
        qblocks.push((Pos::new(6, 1, z), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"));
        qblocks.push((Pos::new(7, 1, z), "minecraft:iron_trapdoor[facing=east,half=bottom,open=false,powered=false,waterlogged=false]"));
        qblocks.push((Pos::new(8, 1, z), "minecraft:observer[facing=west,powered=false]"));
        qblocks.push((Pos::new(9, 1, z), "minecraft:copper_bulb[lit=false,powered=false]"));
        qblocks.push((Pos::new(10, 1, z), "minecraft:comparator[facing=west,mode=compare,powered=false]"));
        qblocks.push((Pos::new(11, 1, z), "minecraft:redstone_lamp[lit=false]"));
    }

    let ticks_per_pulse = 12u64;
    let pulses = 400usize;
    let total_ticks = pulses as u64 * ticks_per_pulse;

    // Vanilla mc-tick baseline
    let mut van = build_sim(bounds, &qblocks);
    let t0 = Instant::now();
    for _ in 0..pulses {
        for lane in 0..lanes {
            van.use_block(Pos::new(0, 1, lane * 3));
        }
        step_n(&mut van, ticks_per_pulse);
    }
    let van_ms = t0.elapsed().as_secs_f64() * 1e3;
    let van_tps = total_ticks as f64 / (van_ms / 1e3);

    // Pure NativeTickGraph attempt
    let base = build_sim(bounds, &qblocks);
    let pure_res = TickGraph::compile(&base)
        .and_then(|g| NativeTickGraph::compile(g, DEFAULT_MAX_JIT));
    match pure_res {
        Ok(mut nj) => {
            let t1 = Instant::now();
            for _ in 0..pulses {
                for lane in 0..lanes {
                    nj.use_block(Pos::new(0, 1, lane * 3)).expect("use");
                }
                nj.run(ticks_per_pulse);
            }
            let jit_ms = t1.elapsed().as_secs_f64() * 1e3;
            let jit_tps = total_ticks as f64 / (jit_ms / 1e3);
            let mut check = build_sim(bounds, &qblocks);
            nj.sync_to_sim(&mut check);
            let diffs = diff_worlds(&van, &check, false);
            println!(
                "[1/5] modern_bulb_observer_noteblock ({total_ticks}t): PURE NativeJIT {:>10.0} TPS ({:.2} ms, {} gates, {} upd) vs mc-tick {:>8.0} TPS ({:.2} ms) => {:.2}x | diffs={diffs}",
                jit_tps, jit_ms, nj.node_count(), nj.total_updates(), van_tps, van_ms, jit_tps / van_tps
            );
        }
        Err(e) => {
            let mut sim_h = build_sim(bounds, &qblocks);
            match HybridTickGraph::compile(&sim_h, DEFAULT_MAX_JIT) {
                Ok(mut h) => {
                    let st = h.stats();
                    let t1 = Instant::now();
                    for _ in 0..pulses {
                        for lane in 0..lanes {
                            h.use_block(&mut sim_h, Pos::new(0, 1, lane * 3));
                        }
                        h.run_sim(&mut sim_h, ticks_per_pulse, false);
                    }
                    let h_ms = t1.elapsed().as_secs_f64() * 1e3;
                    let h_tps = total_ticks as f64 / (h_ms / 1e3);
                    h.sync_to_sim(&mut sim_h);
                    let diffs = diff_worlds(&van, &sim_h, true);
                    println!(
                        "[1/5] modern_bulb_observer_noteblock ({total_ticks}t): FALLBACK Hybrid {:>9.0} TPS ({:.2} ms, dyn_seeds={}, seams={}) vs mc-tick {:>8.0} TPS ({:.2} ms) => {:.2}x | pure_err={e} | diffs={diffs}",
                        h_tps, h_ms, st.dyn_seeds, st.dyn_in_ports + st.static_out_ports, van_tps, van_ms, h_tps / van_tps
                    );
                }
                Err(he) => {
                    println!(
                        "[1/5] modern_bulb_observer_noteblock ({total_ticks}t): TIER 0 ONLY {:>10.0} TPS ({:.2} ms) | pure_err={e} | hyb_err={he}",
                        van_tps, van_ms
                    );
                }
            }
        }
    }
}

/// 2. High-TPS active clock + 16 parallel 8-stage DelayChain pipelines (tests native `run_ticks` + inline `DelayChain`).
fn bench_clock_delay_chains() {
    let lanes = 16i32;
    let stages = 8i32;
    let bounds = Bounds::new(Pos::new(-2, -1, -2), Pos::new(stages + 8, 4, lanes * 2 + 4));
    let mut blocks: Vec<(Pos, &str)> = Vec::new();
    for z in 0..(lanes * 2 + 2) {
        for x in 0..=(stages + 6) {
            blocks.push((Pos::new(x, 0, z), "minecraft:stone"));
        }
    }
    // 16 independent comparator subtract clocks driving distinct 8-stage DelayChains
    // (distinct stage counts/delays prevent CSE from merging them into 1 lane).
    for lane in 0..lanes {
        let z = lane * 2;
        blocks.push((Pos::new(0, 1, z), "minecraft:lever[face=floor,facing=east,powered=false]"));
        blocks.push((Pos::new(1, 1, z), "minecraft:comparator[facing=west,mode=subtract,powered=false]"));
        blocks.push((Pos::new(2, 1, z), "minecraft:redstone_wire[east=side,north=none,power=0,south=side,west=side]"));
        blocks.push((Pos::new(2, 1, z + 1), "minecraft:redstone_wire[east=none,north=side,power=0,south=none,west=side]"));
        blocks.push((Pos::new(1, 1, z + 1), "minecraft:redstone_wire[east=side,north=side,power=0,south=none,west=none]"));
        for s in 0..stages {
            let d = if s == 0 { (lane % 4) + 1 } else { 1 };
            let desc = match d {
                1 => "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]",
                2 => "minecraft:repeater[delay=2,facing=west,locked=false,powered=false]",
                3 => "minecraft:repeater[delay=3,facing=west,locked=false,powered=false]",
                _ => "minecraft:repeater[delay=4,facing=west,locked=false,powered=false]",
            };
            blocks.push((Pos::new(3 + s, 1, z), desc));
        }
        blocks.push((Pos::new(3 + stages, 1, z), "minecraft:redstone_lamp[lit=false]"));
    }

    let base = build_sim(bounds, &blocks);
    let levers: Vec<Pos> = (0..lanes).map(|l| Pos::new(0, 1, l * 2)).collect();
    let bench_ticks = 50_000u64;

    let g = TickGraph::compile(&base)
        .expect("compile")
        .optimize_hot_layout(&levers, 64)
        .expect("opt");
    let mut nj = NativeTickGraph::compile(g.clone(), DEFAULT_MAX_JIT).expect("jit");

    // Parity check over 500 ticks against vanilla mc-tick
    let mut van = build_sim(bounds, &blocks);
    let mut nj_chk = NativeTickGraph::compile(g, DEFAULT_MAX_JIT).expect("jit chk");
    for &lp in &levers {
        van.use_block(lp);
        nj_chk.use_block(lp).expect("use");
    }
    step_n(&mut van, 500);
    nj_chk.run(500);
    let mut sync_sim = build_sim(bounds, &blocks);
    nj_chk.sync_to_sim(&mut sync_sim);
    let diffs = diff_worlds(&van, &sync_sim, false);

    // Throughput benchmark over 50,000 ticks
    for &lp in &levers {
        nj.use_block(lp).expect("use");
    }
    let t0 = Instant::now();
    nj.run(bench_ticks);
    let ms = t0.elapsed().as_secs_f64() * 1e3;
    let tps = bench_ticks as f64 / (ms / 1e3);
    println!(
        "[2/5] high_tps_clock_delay_chain ({bench_ticks}t): NativeJIT {:>10.0} TPS ({:.2} ms, {} gates, {} upd, {:.1} KB) | diffs={diffs}",
        tps,
        ms,
        nj.node_count(),
        nj.total_updates(),
        nj.code_bytes() as f64 / 1024.0
    );
}

/// 3. 8x16 = 128-bit repeater LockBank register bank toggling lock every 8 ticks (tests inline I8X16 LockBank).
fn bench_lock_bank_regfile() {
    let banks = 8i32;
    let width = 16i32;
    let bounds = Bounds::new(Pos::new(-2, -1, -2), Pos::new(width * 2 + 6, 4, banks * 4 + 4));
    let mut blocks: Vec<(Pos, &str)> = Vec::new();
    for z in 0..(banks * 4 + 2) {
        for x in 0..=(width * 2 + 4) {
            blocks.push((Pos::new(x, 0, z), "minecraft:stone"));
        }
    }
    // Each bank has a shared lock clock at x=0..2 driving 16 side-lock repeaters along x=3..35,
    // locking 16 data repeaters with distinct data inputs (so CSE never collapses the 16 bits!).
    for b in 0..banks {
        let z = b * 4 + 1;
        blocks.push((Pos::new(0, 1, z + 1), "minecraft:lever[face=floor,facing=east,powered=false]"));
        for i in 0..width {
            let lx = 1 + i * 2;
            let dx = lx + 1;
            if i == 0 || i == 8 {
                blocks.push((Pos::new(lx, 1, z + 1), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"));
            } else {
                blocks.push((Pos::new(lx, 1, z + 1), "minecraft:redstone_wire[east=side,north=side,power=0,south=none,west=side]"));
            }
            if i + 1 < width {
                blocks.push((Pos::new(dx, 1, z + 1), "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"));
            }
            blocks.push((Pos::new(lx, 1, z), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"));
            blocks.push((Pos::new(dx, 1, z), "minecraft:repeater[delay=1,facing=north,locked=false,powered=false]"));
            // Distinct alternating data inputs on half the bits so CSE keeps every lane!
            if (i + b) % 2 == 0 {
                blocks.push((Pos::new(dx, 1, z - 1), "minecraft:redstone_lamp[lit=false]"));
            } else {
                blocks.push((Pos::new(dx, 1, z - 1), "minecraft:repeater[delay=2,facing=south,locked=false,powered=false]"));
            }
        }
    }

    let base = build_sim(bounds, &blocks);
    let levers: Vec<Pos> = (0..banks).map(|b| Pos::new(0, 1, b * 4 + 2)).collect();
    let g = TickGraph::compile(&base)
        .expect("compile lock bank")
        .optimize_hot_layout(&levers, 32)
        .expect("opt lock");

    // Parity check over 120 ticks
    let mut van = build_sim(bounds, &blocks);
    let mut nj_chk = NativeTickGraph::compile(g.clone(), DEFAULT_MAX_JIT).expect("jit lock");
    for _ in 0..10 {
        for &lp in &levers {
            van.use_block(lp);
            nj_chk.use_block(lp).expect("use");
        }
        step_n(&mut van, 12);
        nj_chk.run(12);
    }
    let mut sync_sim = build_sim(bounds, &blocks);
    nj_chk.sync_to_sim(&mut sync_sim);
    let diffs = diff_worlds(&van, &sync_sim, false);

    let mut nj = NativeTickGraph::compile(g, DEFAULT_MAX_JIT).expect("jit lock bench");
    let pulses = 2_000usize;
    let step = 10u64;
    let total_ticks = pulses as u64 * step;
    let t0 = Instant::now();
    for _ in 0..pulses {
        for &lp in &levers {
            nj.use_block(lp).expect("use");
        }
        nj.run(step);
    }
    let ms = t0.elapsed().as_secs_f64() * 1e3;
    let tps = total_ticks as f64 / (ms / 1e3);
    println!(
        "[3/5] lock_bank_regfile ({total_ticks}t): NativeJIT {:>10.0} TPS ({:.2} ms, {} gates, {} upd, {:.1} KB) | diffs={diffs}",
        tps,
        ms,
        nj.node_count(),
        nj.total_updates(),
        nj.code_bytes() as f64 / 1024.0
    );
}

/// 4. Mega circuit with >8,192 active gates (>2x DEFAULT_MAX_JIT_NODES=4096) — tests lazy hot-chunk JIT!
fn bench_mega_8192_gates() {
    let lanes = 128i32;
    let depth = 64i32;
    let bounds = Bounds::new(Pos::new(-2, -1, -2), Pos::new(depth + 6, 4, lanes * 2 + 4));
    let mut blocks: Vec<(Pos, &str)> = Vec::new();
    for lane in 0..lanes {
        let z = lane * 2;
        for x in 0..=(depth + 3) {
            blocks.push((Pos::new(x, 0, z), "minecraft:stone"));
        }
        blocks.push((Pos::new(0, 1, z), "minecraft:lever[face=floor,facing=east,powered=false]"));
        blocks.push((Pos::new(1, 1, z), "minecraft:comparator[facing=west,mode=subtract,powered=false]"));
        blocks.push((Pos::new(2, 1, z), "minecraft:redstone_wire[east=side,north=none,power=0,south=side,west=side]"));
        blocks.push((Pos::new(2, 0, z + 1), "minecraft:stone"));
        blocks.push((Pos::new(1, 0, z + 1), "minecraft:stone"));
        blocks.push((Pos::new(2, 1, z + 1), "minecraft:redstone_wire[east=none,north=side,power=0,south=none,west=side]"));
        blocks.push((Pos::new(1, 1, z + 1), "minecraft:redstone_wire[east=side,north=side,power=0,south=none,west=none]"));

        for d in 0..depth {
            let x = 3 + d;
            if d % 2 == 0 {
                blocks.push((
                    Pos::new(x, 1, z),
                    "minecraft:comparator[facing=west,mode=compare,powered=false]",
                ));
            } else {
                blocks.push((
                    Pos::new(x, 1, z),
                    "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]",
                ));
            }
        }
        blocks.push((Pos::new(3 + depth, 1, z), "minecraft:redstone_lamp[lit=false]"));
    }

    let base = build_sim(bounds, &blocks);
    let levers: Vec<Pos> = (0..lanes).map(|l| Pos::new(0, 1, l * 2)).collect();
    let g = TickGraph::compile(&base)
        .expect("compile mega")
        .optimize_hot_layout(&levers, 32)
        .expect("opt mega");
    let total_nodes = g.node_count();

    // Parity check over 200 ticks
    let mut van = build_sim(bounds, &blocks);
    let mut nj_chk = NativeTickGraph::compile(g.clone(), DEFAULT_MAX_JIT).expect("jit mega chk");
    for &lp in &levers {
        van.use_block(lp);
        nj_chk.use_block(lp).expect("use");
    }
    step_n(&mut van, 200);
    nj_chk.run(200);
    let mut sync_sim = build_sim(bounds, &blocks);
    nj_chk.sync_to_sim(&mut sync_sim);
    let diffs = diff_worlds(&van, &sync_sim, false);

    // Throughput benchmark over 2,000 ticks (warming up first 200 ticks so lazy JIT can compile hot chunks!)
    let mut nj = NativeTickGraph::compile(g, DEFAULT_MAX_JIT).expect("jit mega");
    for &lp in &levers {
        nj.use_block(lp).expect("use");
    }
    nj.run(200);
    let bench_ticks = 2_000u64;
    let t0 = Instant::now();
    nj.run(bench_ticks);
    let ms = t0.elapsed().as_secs_f64() * 1e3;
    let tps = bench_ticks as f64 / (ms / 1e3);
    println!(
        "[4/5] mega_circuit_8192_gates ({bench_ticks}t, {total_nodes} nodes): NativeJIT {:>8.0} TPS ({:.2} ms, compile={:.1} ms, {:.1} KB) | diffs={diffs}",
        tps,
        ms,
        nj.compile_ms(),
        nj.code_bytes() as f64 / 1024.0
    );
}

fn nbt_i32(c: &NbtCompound, key: &str) -> Option<i32> {
    match c.inner().get(key)? {
        NbtTag::Int(v) => Some(*v),
        NbtTag::Short(v) => Some(i32::from(*v)),
        NbtTag::Byte(v) => Some(i32::from(*v)),
        _ => None,
    }
}

fn parse_items(list: &NbtList) -> Vec<ItemStack> {
    let mut stacks = Vec::new();
    for tag in list.iter() {
        let NbtTag::Compound(c) = tag else { continue };
        let count = nbt_i32(c, "count")
            .or_else(|| nbt_i32(c, "Count"))
            .unwrap_or(1)
            .clamp(0, 64) as u8;
        if count == 0 {
            continue;
        }
        let id = match c.inner().get("id") {
            Some(NbtTag::String(s)) => s.as_str(),
            _ => "minecraft:stone",
        };
        let slot = nbt_i32(c, "Slot").unwrap_or(0).max(0) as u8;
        stacks.push(ItemStack {
            slot,
            id: id.to_string(),
            count,
            contents: None,
        });
    }
    stacks
}

fn load_schem(path: &Path) -> Result<(Simulation, Vec<Pos>), BoxErr> {
    let (root, _) = read_nbt(&mut BufReader::new(File::open(path)?), Flavor::GzCompressed)?;
    let schem: &NbtCompound = match root.inner().get("Schematic") {
        Some(NbtTag::Compound(c)) => c,
        _ => &root,
    };
    let (w, h, l) = (
        nbt_i32(schem, "Width").ok_or("Width")?,
        nbt_i32(schem, "Height").ok_or("Height")?,
        nbt_i32(schem, "Length").ok_or("Length")?,
    );
    let (palette_c, data_bytes, be_list_opt) =
        if let Some(NbtTag::Compound(b)) = schem.inner().get("Blocks") {
            let pal: &NbtCompound = b.get("Palette")?;
            let NbtTag::ByteArray(data) = b.inner().get("Data").ok_or("Data")? else {
                return Err("Data not ByteArray".into());
            };
            let bes = match b.inner().get("BlockEntities") {
                Some(NbtTag::List(l)) => Some(l),
                _ => None,
            };
            (pal, data, bes)
        } else {
            let pal: &NbtCompound = schem.get("Palette")?;
            let NbtTag::ByteArray(data) = schem.inner().get("BlockData").ok_or("BlockData")? else {
                return Err("BlockData not ByteArray".into());
            };
            let bes = match schem.inner().get("BlockEntities") {
                Some(NbtTag::List(l)) => Some(l),
                _ => None,
            };
            (pal, data, bes)
        };

    let mut palette = vec![""; palette_c.inner().len()];
    let mut air = vec![false; palette_c.inner().len()];
    for (name, tag) in palette_c.inner() {
        let NbtTag::Int(id) = tag else { continue };
        let idx = *id as usize;
        if idx < palette.len() {
            palette[idx] = name.as_str();
            let base = name.split('[').next().unwrap_or(name);
            air[idx] = matches!(base, "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air");
        }
    }

    let bounds = Bounds::new(Pos::new(-2, -2, -2), Pos::new(w + 1, h + 1, l + 1));
    let mut sim = Simulation::new(bounds);
    let mut sids = Vec::with_capacity(palette.len());
    for desc in &palette {
        sids.push(if desc.is_empty() {
            StateId::AIR
        } else {
            sim.registry_mut().intern(desc).unwrap_or(StateId::AIR)
        });
    }
    intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
    }

    let mut buttons = Vec::new();
    let mut idx = 0usize;
    let bytes = data_bytes.as_slice();
    for y in 0..h {
        for z in 0..l {
            for x in 0..w {
                let mut val = 0usize;
                let mut shift = 0u32;
                loop {
                    let b = bytes[idx] as u8;
                    idx += 1;
                    val |= ((b & 0x7F) as usize) << shift;
                    if (b & 0x80) == 0 {
                        break;
                    }
                    shift += 7;
                }
                if val < air.len() && !air[val] {
                    let pos = Pos::new(x, y, z);
                    sim.world_mut().set(pos, sids[val]);
                    if palette[val].contains("_button") {
                        buttons.push(pos);
                    }
                }
            }
        }
    }

    if let Some(bes) = be_list_opt {
        for tag in bes.iter() {
            let NbtTag::Compound(be) = tag else { continue };
            let Some(NbtTag::IntArray(pos_arr)) = be.inner().get("Pos") else {
                continue;
            };
            if pos_arr.len() != 3 {
                continue;
            }
            let pos = Pos::new(pos_arr[0], pos_arr[1], pos_arr[2]);
            sim.mark_block_entity(pos);
            let data_c = match be.inner().get("Data") {
                Some(NbtTag::Compound(d)) => d,
                _ => be,
            };
            if let Some(sig) = nbt_i32(data_c, "OutputSignal") {
                sim.set_comparator_output(pos, sig.clamp(0, 15) as u8);
            }
            if let Some(NbtTag::List(items)) = data_c.inner().get("Items") {
                let stacks = parse_items(items);
                let sid = sim.world().get(pos);
                let bname = sim
                    .registry()
                    .descriptor(sid)
                    .unwrap_or("")
                    .split('[')
                    .next()
                    .unwrap_or("");
                let slots = mc_tick::vanilla::container_slots(bname).unwrap_or(27);
                sim.set_inventory(
                    pos,
                    Inventory {
                        slots,
                        stacks,
                        blocked_slots: 0,
                    },
                );
            }
        }
    }
    Ok((sim, buttons))
}

fn bench_sudoku(path: &Path, all_buttons: bool) -> Result<(), BoxErr> {
    let (mut van, buttons) = load_schem(path)?;
    let btn = buttons.first().copied().ok_or("no buttons")?;

    // Vanilla mc-tick 500t
    van.use_block(btn);
    let t0 = Instant::now();
    step_n(&mut van, 500);
    let van_ms = t0.elapsed().as_secs_f64() * 1e3;

    // HybridTickGraph 500t
    let (mut sim_h, _) = load_schem(path)?;
    let tc = Instant::now();
    let mut hyb = HybridTickGraph::compile(&sim_h, DEFAULT_MAX_JIT)?;
    let compile_ms = tc.elapsed().as_secs_f64() * 1e3;
    let st = hyb.stats();
    hyb.use_block(&mut sim_h, btn);
    let t1 = Instant::now();
    let outcome = hyb.run_sim(&mut sim_h, 500, false);
    let hyb_ms = t1.elapsed().as_secs_f64() * 1e3;
    let ran = match outcome {
        HybridStepOutcome::Completed(t)
        | HybridStepOutcome::Quiescent(t)
        | HybridStepOutcome::Bailed(t) => t,
    };
    hyb.sync_to_sim(&mut sim_h);
    let diffs = diff_worlds(&van, &sim_h, true);
    println!(
        "[5/5] sudoku_generator (500t, btn={btn:?}): HybridJIT {:>8.0} TPS ({:.2} ms, compile={:.1} ms, static={}, dyn_seeds={}, seams={}) vs mc-tick {:>6.0} TPS ({:.2} ms) => {:.2}x | ran={ran} diffs={diffs}",
        500.0 / (hyb_ms / 1e3),
        hyb_ms,
        compile_ms,
        st.static_nodes,
        st.dyn_seeds,
        st.dyn_in_ports + st.static_out_ports,
        500.0 / (van_ms / 1e3),
        van_ms,
        van_ms / hyb_ms
    );

    if all_buttons {
        let mut total_diffs = diffs;
        for (i, &bpos) in buttons.iter().enumerate().skip(1) {
            let (mut v, _) = load_schem(path)?;
            v.use_block(bpos);
            step_n(&mut v, 500);
            let (mut sh, _) = load_schem(path)?;
            let mut h = HybridTickGraph::compile(&sh, DEFAULT_MAX_JIT)?;
            h.use_block(&mut sh, bpos);
            h.run_sim(&mut sh, 500, false);
            h.sync_to_sim(&mut sh);
            let d = diff_worlds(&v, &sh, true);
            total_diffs += d;
            println!("  btn [{}/{}] {bpos:?}: diffs={d}", i + 1, buttons.len());
        }
        println!(
            "  ALL {}/{} Sudoku buttons x 500t total_diffs={total_diffs}",
            buttons.len(),
            buttons.len()
        );
    }
    Ok(())
}

/// 6. Wallstone W1: 32 parallel 32-block-tall vertical cobblestone_wall columns (1,024 active walls!)
///    triggered at the top by iron_trapdoor and read underneath by observer -> copper_bulb -> comparator -> lamp.
fn bench_wallstone_tall_bus() {
    let lanes = 32i32;
    let height = 32i32;
    let y_bot = 4i32;
    let y_top = y_bot + height - 1;
    let bounds = Bounds::new(Pos::new(-1, 0, -1), Pos::new(8, y_top + 3, lanes * 4 + 3));
    let mut blocks: Vec<(Pos, &str)> = Vec::new();
    for lane in 0..lanes {
        let z = lane * 4 + 1;
        // Floor under bottom receiver (y=1) and top trigger (y=y_top-1)
        for x in 2..=4 {
            blocks.push((Pos::new(x, 1, z), "minecraft:stone"));
        }
        blocks.push((Pos::new(4, y_top - 1, z), "minecraft:stone"));
        blocks.push((Pos::new(5, y_top - 1, z), "minecraft:stone"));

        // 32-block-tall center wall column flanked by steady north/south side walls
        for y in y_bot..=y_top {
            let is_top = y == y_top;
            let center_desc = if is_top {
                "minecraft:cobblestone_wall[east=none,north=low,south=low,up=false,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=tall,south=tall,up=false,waterlogged=false,west=none]"
            };
            let north_flank = if is_top {
                "minecraft:cobblestone_wall[east=none,north=none,south=low,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=none,south=tall,up=true,waterlogged=false,west=none]"
            };
            let south_flank = if is_top {
                "minecraft:cobblestone_wall[east=none,north=low,south=none,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=tall,south=none,up=true,waterlogged=false,west=none]"
            };
            blocks.push((Pos::new(2, y, z), center_desc));
            blocks.push((Pos::new(2, y, z - 1), north_flank));
            blocks.push((Pos::new(2, y, z + 1), south_flank));
        }

        // Top trigger: lever(5) -> repeater(4, facing=east -> outputs west) -> iron_trapdoor(3, facing=east)
        blocks.push((
            Pos::new(5, y_top, z),
            "minecraft:lever[face=floor,facing=west,powered=false]",
        ));
        blocks.push((
            Pos::new(4, y_top, z),
            "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]",
        ));
        blocks.push((
            Pos::new(3, y_top, z),
            "minecraft:iron_trapdoor[facing=east,half=top,open=false,powered=false,waterlogged=false]",
        ));

        // Canonical bottom receiver directly below y_bot:
        // observer(2, 3, z, facing=up -> watches y_bot, outputs down) -> copper_bulb(2, 2, z) -> comparator(3, 2, z) -> lamp(4, 2, z)
        blocks.push((
            Pos::new(2, y_bot - 1, z),
            "minecraft:observer[facing=up,powered=false]",
        ));
        blocks.push((
            Pos::new(2, y_bot - 2, z),
            "minecraft:copper_bulb[lit=false,powered=false]",
        ));
        blocks.push((
            Pos::new(3, y_bot - 2, z),
            "minecraft:comparator[facing=west,mode=compare,powered=false]",
        ));
        blocks.push((Pos::new(4, y_bot - 2, z), "minecraft:redstone_lamp[lit=false]"));
    }

    // 401 pulses (odd!) so at end all 1,024 walls are up=true and all 32 bulbs/comparators/lamps are ON!
    let pulses = 401usize;
    let ticks_per_pulse = 12u64;
    let total_ticks = pulses as u64 * ticks_per_pulse;

    // Vanilla mc-tick baseline
    let mut van = build_sim(bounds, &blocks);
    let t0 = Instant::now();
    for _ in 0..pulses {
        for lane in 0..lanes {
            van.use_block(Pos::new(5, y_top, lane * 4 + 1));
        }
        step_n(&mut van, ticks_per_pulse);
    }
    let van_ms = t0.elapsed().as_secs_f64() * 1e3;
    let van_tps = total_ticks as f64 / (van_ms / 1e3);

    // Pure NativeTickGraph attempt
    let base = build_sim(bounds, &blocks);
    let pure_res =
        TickGraph::compile(&base).and_then(|g| NativeTickGraph::compile(g, DEFAULT_MAX_JIT));
    match pure_res {
        Ok(mut nj) => {
            let t1 = Instant::now();
            for _ in 0..pulses {
                for lane in 0..lanes {
                    nj.use_block(Pos::new(5, y_top, lane * 4 + 1)).expect("use");
                }
                nj.run(ticks_per_pulse);
            }
            let jit_ms = t1.elapsed().as_secs_f64() * 1e3;
            let jit_tps = total_ticks as f64 / (jit_ms / 1e3);
            let mut check = build_sim(bounds, &blocks);
            nj.sync_to_sim(&mut check);
            let diffs = diff_worlds(&van, &check, true);
            println!(
                "[6/7] wallstone_tall_bus_W1 ({total_ticks}t, 32x32=1024 walls): PURE NativeJIT {:>10.0} TPS ({:.2} ms, {} gates, {} upd) vs mc-tick {:>8.0} TPS ({:.2} ms) => {:.2}x | diffs={diffs}",
                jit_tps,
                jit_ms,
                nj.node_count(),
                nj.total_updates(),
                van_tps,
                van_ms,
                jit_tps / van_tps
            );
        }
        Err(e) => {
            println!(
                "[6/7] wallstone_tall_bus_W1 ({total_ticks}t, 32x32=1024 walls): TIER 0 ONLY {:>8.0} TPS ({:.2} ms) | pure_err={e}",
                van_tps, van_ms
            );
        }
    }
}

/// 7. Wallstone W2: 16 parallel 2-input wallstone instant XOR logic gates (East & West trapdoors
///    on a 16-block vertical wall column with both top & bottom observers, exercising state changes
///    AND no-change transitions where bottom observers must NOT false-fire!).
fn bench_wallstone_logic_gates() {
    let lanes = 16i32;
    let height = 16i32;
    let y_bot = 4i32;
    let y_top = y_bot + height - 1;
    let bounds = Bounds::new(Pos::new(-1, 0, -1), Pos::new(10, y_top + 4, lanes * 4 + 3));
    let mut blocks: Vec<(Pos, &str)> = Vec::new();
    for lane in 0..lanes {
        let z = lane * 4 + 1;
        // Floors under bottom receiver (y=1) and top triggers
        for x in 4..=6 {
            blocks.push((Pos::new(x, 1, z), "minecraft:stone"));
        }
        for x in [1, 2, 6, 7] {
            blocks.push((Pos::new(x, y_top - 1, z), "minecraft:stone"));
        }

        // 16-block vertical wall column with top observer directly above w_0 (so w_0 has tall arms!)
        for y in y_bot..=y_top {
            let is_top = y == y_top;
            // Center wall always has north=tall, south=tall (observer above w_0 is a full cube!)
            blocks.push((
                Pos::new(4, y, z),
                "minecraft:cobblestone_wall[east=none,north=tall,south=tall,up=false,waterlogged=false,west=none]",
            ));
            let north_flank = if is_top {
                "minecraft:cobblestone_wall[east=none,north=none,south=low,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=none,south=tall,up=true,waterlogged=false,west=none]"
            };
            let south_flank = if is_top {
                "minecraft:cobblestone_wall[east=none,north=low,south=none,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=tall,south=none,up=true,waterlogged=false,west=none]"
            };
            blocks.push((Pos::new(4, y, z - 1), north_flank));
            blocks.push((Pos::new(4, y, z + 1), south_flank));
        }

        // Input A (East): lever(7) -> repeater(6, facing=east -> outputs west) -> trapdoor(5, facing=east)
        blocks.push((
            Pos::new(7, y_top, z),
            "minecraft:lever[face=floor,facing=west,powered=false]",
        ));
        blocks.push((
            Pos::new(6, y_top, z),
            "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]",
        ));
        blocks.push((
            Pos::new(5, y_top, z),
            "minecraft:iron_trapdoor[facing=east,half=top,open=false,powered=false,waterlogged=false]",
        ));

        // Input B (West): lever(1) -> repeater(2, facing=west -> outputs east) -> trapdoor(3, facing=west)
        blocks.push((
            Pos::new(1, y_top, z),
            "minecraft:lever[face=floor,facing=east,powered=false]",
        ));
        blocks.push((
            Pos::new(2, y_top, z),
            "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]",
        ));
        blocks.push((
            Pos::new(3, y_top, z),
            "minecraft:iron_trapdoor[facing=west,half=top,open=false,powered=false,waterlogged=false]",
        ));

        // Top observer watching w_0 -> copper_bulb
        blocks.push((
            Pos::new(4, y_top + 1, z),
            "minecraft:observer[facing=down,powered=false]",
        ));
        blocks.push((
            Pos::new(4, y_top + 2, z),
            "minecraft:copper_bulb[lit=false,powered=false]",
        ));

        // Canonical bottom receiver directly below w_15: observer(facing=up) -> copper_bulb -> comparator -> lamp
        blocks.push((
            Pos::new(4, y_bot - 1, z),
            "minecraft:observer[facing=up,powered=false]",
        ));
        blocks.push((
            Pos::new(4, y_bot - 2, z),
            "minecraft:copper_bulb[lit=false,powered=false]",
        ));
        blocks.push((
            Pos::new(5, y_bot - 2, z),
            "minecraft:comparator[facing=west,mode=compare,powered=false]",
        ));
        blocks.push((Pos::new(6, y_bot - 2, z), "minecraft:redstone_lamp[lit=false]"));
    }

    // 100 full 4-step cycles + 1 final (0,0)->(1,0) step (401 steps = 4,812 ticks)
    // so at the end all 256 walls are up=true and BOTH top & bottom bulbs are lit=true!
    let cycles = 100usize;
    let ticks_per_step = 12u64;
    let total_ticks = (cycles * 4 + 1) as u64 * ticks_per_step;

    // Vanilla mc-tick baseline
    let mut van = build_sim(bounds, &blocks);
    let t0 = Instant::now();
    for _ in 0..cycles {
        // (0,0) -> (1,0) [top fires, bottom fires]
        for lane in 0..lanes {
            van.use_block(Pos::new(7, y_top, lane * 4 + 1));
        }
        step_n(&mut van, ticks_per_step);
        // (1,0) -> (0,1) [top fires, bottom MUST NOT fire]
        for lane in 0..lanes {
            van.use_block(Pos::new(7, y_top, lane * 4 + 1));
            van.use_block(Pos::new(1, y_top, lane * 4 + 1));
        }
        step_n(&mut van, ticks_per_step);
        // (0,1) -> (1,1) [top fires, bottom fires]
        for lane in 0..lanes {
            van.use_block(Pos::new(7, y_top, lane * 4 + 1));
        }
        step_n(&mut van, ticks_per_step);
        // (1,1) -> (0,0) [top fires, bottom MUST NOT fire]
        for lane in 0..lanes {
            van.use_block(Pos::new(7, y_top, lane * 4 + 1));
            van.use_block(Pos::new(1, y_top, lane * 4 + 1));
        }
        step_n(&mut van, ticks_per_step);
    }
    for lane in 0..lanes {
        van.use_block(Pos::new(7, y_top, lane * 4 + 1));
    }
    step_n(&mut van, ticks_per_step);
    let van_ms = t0.elapsed().as_secs_f64() * 1e3;
    let van_tps = total_ticks as f64 / (van_ms / 1e3);

    // Pure NativeTickGraph attempt
    let base = build_sim(bounds, &blocks);
    let pure_res =
        TickGraph::compile(&base).and_then(|g| NativeTickGraph::compile(g, DEFAULT_MAX_JIT));
    match pure_res {
        Ok(mut nj) => {
            let t1 = Instant::now();
            for _ in 0..cycles {
                for lane in 0..lanes {
                    nj.use_block(Pos::new(7, y_top, lane * 4 + 1)).expect("use");
                }
                nj.run(ticks_per_step);
                for lane in 0..lanes {
                    nj.use_block(Pos::new(7, y_top, lane * 4 + 1)).expect("use");
                    nj.use_block(Pos::new(1, y_top, lane * 4 + 1)).expect("use");
                }
                nj.run(ticks_per_step);
                for lane in 0..lanes {
                    nj.use_block(Pos::new(7, y_top, lane * 4 + 1)).expect("use");
                }
                nj.run(ticks_per_step);
                for lane in 0..lanes {
                    nj.use_block(Pos::new(7, y_top, lane * 4 + 1)).expect("use");
                    nj.use_block(Pos::new(1, y_top, lane * 4 + 1)).expect("use");
                }
                nj.run(ticks_per_step);
            }
            for lane in 0..lanes {
                nj.use_block(Pos::new(7, y_top, lane * 4 + 1)).expect("use");
            }
            nj.run(ticks_per_step);
            let jit_ms = t1.elapsed().as_secs_f64() * 1e3;
            let jit_tps = total_ticks as f64 / (jit_ms / 1e3);
            let mut check = build_sim(bounds, &blocks);
            nj.sync_to_sim(&mut check);
            let diffs = diff_worlds(&van, &check, true);
            println!(
                "[7/7] wallstone_logic_gates_W2 ({total_ticks}t, 16x16=256 walls): PURE NativeJIT {:>10.0} TPS ({:.2} ms, {} gates, {} upd) vs mc-tick {:>8.0} TPS ({:.2} ms) => {:.2}x | diffs={diffs}",
                jit_tps,
                jit_ms,
                nj.node_count(),
                nj.total_updates(),
                van_tps,
                van_ms,
                jit_tps / van_tps
            );
        }
        Err(e) => {
            println!(
                "[7/7] wallstone_logic_gates_W2 ({total_ticks}t, 16x16=256 walls): TIER 0 ONLY {:>8.0} TPS ({:.2} ms) | pure_err={e}",
                van_tps, van_ms
            );
        }
    }
}

fn main() -> Result<(), BoxErr> {
    println!("=========================================================================");
    println!("  mc-tick-jit Machine-Code Optimization Benchmark Suite");
    println!("=========================================================================");
    bench_modern_static_blocks();
    bench_clock_delay_chains();
    bench_lock_bank_regfile();
    bench_mega_8192_gates();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let all_buttons = args.iter().any(|a| a == "--all-buttons");
    if let Some(arg) = args.iter().find(|a| !a.starts_with("--")) {
        let p = Path::new(arg);
        if p.exists() {
            bench_sudoku(p, all_buttons)?;
        }
    }
    bench_wallstone_tall_bus();
    bench_wallstone_logic_gates();
    Ok(())
}
