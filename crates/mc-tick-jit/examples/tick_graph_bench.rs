//! Benchmark & tick-for-tick fidelity harness for `TickGraph` (CPU) and
//! `GpuTickGraph` (Metal/Vulkan/DX12) on arbitrary Sponge v2/v3 `.schem`
//! schematics (such as 930k-block pipelined RISC-V Minecraft CPUs).
//!
//! Usage:
//!   cargo run --release -p mc-tick-jit --features "native,gpu" \
//!     --example tick_graph_bench -- /path/to/cpu.schem --lever 183,124,103

use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::time::Instant;

use mc_tick::{
    intern_companions, register_all, Bounds, Inventory, ItemStack, Pos, Simulation, StateId,
};
use mc_tick_jit::TickGraph;
use quartz_nbt::io::{read_nbt, Flavor};
use quartz_nbt::{NbtCompound, NbtList, NbtTag};

type BoxErr = Box<dyn std::error::Error>;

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

/// Load Sponge v2 or v3 `.schem`, tightly cropping empty air padding and
/// preserving barrel/container inventories and comparator `OutputSignal`.
fn load_sponge_cropped(path: &Path) -> Result<(Simulation, Pos, usize), BoxErr> {
    let (root, _) = read_nbt(&mut BufReader::new(File::open(path)?), Flavor::GzCompressed)?;
    let schem: &NbtCompound = match root.inner().get("Schematic") {
        Some(NbtTag::Compound(c)) => c,
        _ => &root,
    };

    let (w, h, l) = (
        nbt_i32(schem, "Width").ok_or("missing Width")?,
        nbt_i32(schem, "Height").ok_or("missing Height")?,
        nbt_i32(schem, "Length").ok_or("missing Length")?,
    );

    // Sponge v3 puts Palette/Data/BlockEntities under `Blocks`, v2 puts them at root.
    let (blocks_c, palette_c, data_bytes, be_list_opt) =
        if let Some(NbtTag::Compound(b)) = schem.inner().get("Blocks") {
            let pal: &NbtCompound = b.get("Palette")?;
            let NbtTag::ByteArray(data) = b.inner().get("Data").ok_or("missing Blocks.Data")?
            else {
                return Err("Blocks.Data not ByteArray".into());
            };
            let bes = match b.inner().get("BlockEntities") {
                Some(NbtTag::List(l)) => Some(l),
                _ => None,
            };
            (b, pal, data, bes)
        } else {
            let pal: &NbtCompound = schem.get("Palette")?;
            let NbtTag::ByteArray(data) =
                schem.inner().get("BlockData").ok_or("missing BlockData")?
            else {
                return Err("BlockData not ByteArray".into());
            };
            let bes = match schem.inner().get("BlockEntities") {
                Some(NbtTag::List(l)) => Some(l),
                _ => None,
            };
            (schem, pal, data, bes)
        };
    let _ = blocks_c;

    let mut palette = vec![""; palette_c.inner().len()];
    let mut air_ids = vec![false; palette_c.inner().len()];
    for (name, tag) in palette_c.inner() {
        let NbtTag::Int(id) = tag else { continue };
        let idx = *id as usize;
        if idx < palette.len() {
            palette[idx] = name.as_str();
            let base = name.split('[').next().unwrap_or(name);
            air_ids[idx] = matches!(base, "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air");
        }
    }

    // Decode all non-air blocks + compute tight bounding box.
    let mut non_air: Vec<(i32, i32, i32, u32)> = Vec::new();
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut min_z = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    let mut max_z = i32::MIN;

    let mut it = data_bytes.iter().copied().map(|b| b as u8);
    for y in 0..h {
        for z in 0..l {
            for x in 0..w {
                let mut val = 0usize;
                for shift in [0, 7, 14, 21, 28] {
                    let b = it.next().ok_or("truncated block varint")?;
                    val |= ((b & 127) as usize) << shift;
                    if b < 128 {
                        break;
                    }
                }
                if val < air_ids.len() && !air_ids[val] {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    min_z = min_z.min(z);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                    max_z = max_z.max(z);
                    non_air.push((x, y, z, val as u32));
                }
            }
        }
    }

    let origin = Pos::new(min_x, min_y, min_z);
    let size = (max_x - min_x + 1, max_y - min_y + 1, max_z - min_z + 1);
    let bounds = Bounds::new(
        Pos::new(-2, -2, -2),
        Pos::new(size.0 + 1, size.1 + 1, size.2 + 1),
    );
    let mut sim = Simulation::new(bounds);
    sim.discard_recording();

    // Intern all non-air palette descriptors
    let mut state_map: Vec<StateId> = vec![StateId::AIR; palette.len()];
    for (idx, &name) in palette.iter().enumerate() {
        if !name.is_empty() && !air_ids[idx] {
            state_map[idx] = sim.registry_mut().intern(name)?;
        }
    }

    let mut block_names: HashMap<Pos, &str> = HashMap::new();
    for &(x, y, z, pid) in &non_air {
        let p = Pos::new(x - min_x, y - min_y, z - min_z);
        let sid = state_map[pid as usize];
        sim.world_mut().set(p, sid);
        let base = palette[pid as usize].split('[').next().unwrap_or("");
        if matches!(
            base,
            "minecraft:barrel"
                | "minecraft:chest"
                | "minecraft:trapped_chest"
                | "minecraft:hopper"
                | "minecraft:dropper"
                | "minecraft:dispenser"
                | "minecraft:furnace"
                | "minecraft:blast_furnace"
                | "minecraft:smoker"
                | "minecraft:shulker_box"
                | "minecraft:crafter"
                | "minecraft:chiseled_bookshelf"
        ) {
            block_names.insert(p, base);
        }
    }

    // Parse block entities (inventories + comparator OutputSignal)
    if let Some(bes) = be_list_opt {
        for tag in bes.iter() {
            let NbtTag::Compound(be) = tag else { continue };
            let Some(NbtTag::IntArray(arr)) = be.inner().get("Pos") else {
                continue;
            };
            if arr.len() != 3 {
                continue;
            }
            let p = Pos::new(arr[0] - min_x, arr[1] - min_y, arr[2] - min_z);
            let data_c = match be.inner().get("Data") {
                Some(NbtTag::Compound(d)) => d,
                _ => be,
            };
            if let Some(out) = nbt_i32(data_c, "OutputSignal") {
                sim.set_comparator_output(p, out.clamp(0, 15) as u8);
            }
            if let Some(NbtTag::List(items)) = data_c.inner().get("Items") {
                let stacks = parse_items(items);
                if let Some(&bname) = block_names.get(&p) {
                    if let Some(slots) = mc_tick::vanilla::container_slots(bname) {
                        sim.set_inventory(
                            p,
                            Inventory {
                                slots,
                                stacks,
                                blocked_slots: 0,
                            },
                        );
                    }
                }
            }
        }
    }

    intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
    }

    Ok((sim, origin, non_air.len()))
}

fn sim_node_output(sim: &Simulation, pos: Pos) -> u8 {
    let sid = sim.world().get(pos);
    let desc = sim.registry().descriptor(sid).unwrap_or("");
    if desc.contains("comparator") {
        sim.comparator_outputs()
            .get(&pos)
            .copied()
            .unwrap_or_else(|| if desc.contains("powered=true") { 15 } else { 0 })
    } else if desc.contains("powered=true") || desc.contains("lit=true") {
        15
    } else {
        0
    }
}

fn parse_pos(s: &str) -> Result<Pos, BoxErr> {
    let parts: Vec<i32> = s
        .split(',')
        .map(|p| p.trim().parse::<i32>())
        .collect::<Result<_, _>>()?;
    if parts.len() != 3 {
        return Err(format!("expected x,y,z got {s}").into());
    }
    Ok(Pos::new(parts[0], parts[1], parts[2]))
}

fn main() -> Result<(), BoxErr> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("Usage: tick_graph_bench <file.schem> [--lever x,y,z] [--ticks N]");
        std::process::exit(1);
    }
    let path = Path::new(&args[1]);
    let mut lever_world: Option<Pos> = None;
    let mut auto_lever = false;
    let mut bench_ticks: u64 = 10_000;
    let mut settle_first = false;
    let mut run_gpu = true;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--lever" => {
                i += 1;
                lever_world = Some(parse_pos(&args[i])?);
            }
            "--auto-lever" => {
                auto_lever = true;
            }
            "--ticks" => {
                i += 1;
                bench_ticks = args[i].parse()?;
            }
            "--settle" => {
                settle_first = true;
            }
            "--no-gpu" => {
                run_gpu = false;
            }
            _ => {}
        }
        i += 1;
    }

    let t0 = Instant::now();
    let (mut sim, origin, non_air_count) = load_sponge_cropped(path)?;
    if settle_first {
        sim.settle();
        let _ = sim.run_until_quiescent(200);
    }
    let load_ms = t0.elapsed().as_secs_f64() * 1e3;
    let lever_local = lever_world.map(|w| Pos::new(w.x - origin.x, w.y - origin.y, w.z - origin.z));

    println!("=== Loaded {} ===", path.display());
    println!(
        "  non-air blocks: {non_air_count}  origin: ({},{},{})  load: {load_ms:.1} ms{}",
        origin.x,
        origin.y,
        origin.z,
        if settle_first { " (settled)" } else { "" }
    );

    // Compile TickGraph
    let tc = Instant::now();
    let tg_base = TickGraph::compile(&sim)?;
    let compile_ms = tc.elapsed().as_secs_f64() * 1e3;
    println!(
        "  TickGraph compiled: {} active gates ({} const + {} CSE + {} chain folded, {} total), {} CSR edges in {compile_ms:.1} ms",
        tg_base.node_count(),
        tg_base.folded_constant_count(),
        tg_base.folded_cse_count(),
        tg_base.folded_chain_count(),
        tg_base.total_gate_count(),
        tg_base.edge_count()
    );
    let st = tg_base.stats();
    println!(
        "  Gates breakdown: repeaters={} (lockable={}, delay_chains={}), comparators={} (containers={}), torches={}, lamps={}, levers={}, buttons={}",
        st.repeaters, st.lockable_repeaters, st.delay_chains, st.comparators, st.container_comparators,
        st.torches, st.lamps, st.levers, st.buttons
    );
    println!(
        "  Collapsed linear chains: {} chains ({} repeaters eliminated; {} uncollapsed remaining)",
        st.delay_chains, st.folded_chains, st.linear_repeater_chains
    );
    let mut lever_locals: Vec<Pos> = Vec::new();
    if let Some(lp) = lever_local {
        lever_locals.push(lp);
    } else if auto_lever {
        // Automatically pick up to 4 levers with highest fanout so combinational
        // circuits (adders, multipliers) exercise real signal propagation!
        let mut levers: Vec<(u32, Pos)> = tg_base
            .nodes()
            .iter()
            .filter(|n| matches!(n.kind, mc_tick_jit::TickNodeKind::Lever))
            .map(|n| (n.fanout_len, n.pos))
            .collect();
        levers.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, p) in levers.into_iter().take(4) {
            lever_locals.push(p);
        }
    }
    let lever_slice_act: &[Pos] = &lever_locals;
    let act = tg_base.analyze_activity(lever_slice_act, 600)?;
    println!(
        "  Activity (600t): unique_active_gates={}/{} ({:.2}%), updates: rep={} cmp={} torch={} lamp={}, dominant_clock_period={:?}t ({} osc edges)",
        act.unique_gates_toggled,
        tg_base.node_count(),
        100.0 * act.unique_gates_toggled as f64 / tg_base.node_count().max(1) as f64,
        act.repeater_updates,
        act.comparator_updates,
        act.torch_updates,
        act.lamp_updates,
        act.dominant_clock_period_ticks,
        act.oscillating_gate_count,
    );

    let mut tg = tg_base.clone();
    for &lp in &lever_locals {
        println!(
            "  Toggling lever local {:?} (world {:?}, node_id={:?})",
            lp,
            Pos::new(lp.x + origin.x, lp.y + origin.y, lp.z + origin.z),
            tg.node_at(lp)
        );
        sim.use_block(lp);
        tg.use_block(lp)?;
    }

    // 1. Differential verification across ALL dynamic gates at ticks 10, 20, 50, 100, 200!
    println!("\n--- Differential Fidelity Check (mc-tick vs CPU TickGraph) ---");
    let checkpoints = [10u64, 20, 50, 100, 200];
    let mut cur_t = 0u64;
    let mut sim_time_200 = 0.0f64;
    let mut tg_time_200 = 0.0f64;

    for &cp in &checkpoints {
        let dt = cp - cur_t;
        let ts = Instant::now();
        for _ in 0..dt {
            sim.step();
        }
        sim_time_200 += ts.elapsed().as_secs_f64();

        let tt = Instant::now();
        tg.run(dt);
        tg_time_200 += tt.elapsed().as_secs_f64();
        cur_t = cp;

        let mut mismatches = 0usize;
        let mut changed_from_init = 0usize;
        let mut sample_diffs = Vec::new();
        for &(pos, gref) in tg.all_gates() {
            let s_val = sim_node_output(&sim, pos);
            let t_val = tg.read_gate(gref);
            if s_val != tg_base.read_gate(gref) {
                changed_from_init += 1;
            }
            if s_val != t_val {
                mismatches += 1;
                if sample_diffs.len() < 8 {
                    sample_diffs.push((pos, gref, s_val, t_val));
                }
            }
        }
        let total_gates = tg.total_gate_count();
        let pct = 100.0 * (total_gates - mismatches) as f64 / total_gates.max(1) as f64;
        println!(
            "  tick {cp:>3}: match {}/{} ({pct:.4}%)  active_gates_changed={changed_from_init}  tg_updates={}",
            total_gates - mismatches,
            total_gates,
            tg.total_updates()
        );
        for (pos, gref, sv, tv) in &sample_diffs {
            println!(
                "    DIFF local=({},{},{}) world=({},{},{}) ref={gref:?} mc-tick={sv} TickGraph={tv}",
                pos.x,
                pos.y,
                pos.z,
                pos.x + origin.x,
                pos.y + origin.y,
                pos.z + origin.z
            );
        }
    }

    // 2. Warmed-up vanilla mc-tick throughput (next 500 ticks)
    println!("\n--- Throughput Benchmarks ---");
    let ts_warm = Instant::now();
    let warm_ticks = 500u64;
    for _ in 0..warm_ticks {
        sim.step();
    }
    let warm_s = ts_warm.elapsed().as_secs_f64();
    println!(
        "  mc-tick (first 200 cold):     {:>9.0} ticks/s ({:.3} ms/tick)",
        200.0 / sim_time_200,
        sim_time_200 * 1e3 / 200.0
    );
    println!(
        "  mc-tick (next 500 warmed):    {:>9.0} ticks/s ({:.3} ms/tick)",
        warm_ticks as f64 / warm_s,
        warm_s * 1e3 / warm_ticks as f64
    );

    // 3. CPU TickGraph throughput (baseline BFS layout + profile-guided L1 hot-set layout!)
    let mut tg_bench = tg_base.clone();
    for &lp in &lever_locals {
        tg_bench.use_block(lp)?;
    }
    let t_cpu = Instant::now();
    tg_bench.run(bench_ticks);
    let cpu_s = t_cpu.elapsed().as_secs_f64();
    let cpu_tps = bench_ticks as f64 / cpu_s;
    let speedup = cpu_tps / (warm_ticks as f64 / warm_s);
    println!(
        "  CPU TickGraph BFS   1 core ({bench_ticks}t): {:>10.0} ticks/s ({:.4} ms/tick, {speedup:.1}x vs mc-tick, {} updates)",
        cpu_tps,
        cpu_s * 1e3 / bench_ticks as f64,
        tg_bench.total_updates()
    );

    let t_opt = Instant::now();
    let tg_hot_base = tg_base.optimize_hot_layout(lever_slice_act, 400)?;
    let opt_ms = t_opt.elapsed().as_secs_f64() * 1e3;
    let mut tg_hot = tg_hot_base.clone();
    for &lp in &lever_locals {
        tg_hot.use_block(lp)?;
    }
    let t_cpu_hot = Instant::now();
    tg_hot.run(bench_ticks);
    let cpu_hot_s = t_cpu_hot.elapsed().as_secs_f64();
    let cpu_hot_tps = bench_ticks as f64 / cpu_hot_s;
    let hot_speedup = cpu_hot_tps / (warm_ticks as f64 / warm_s);
    // Verify hot-compacted layout produced the exact same final state as baseline!
    let mut hot_diffs = 0usize;
    for &(pos, gref) in tg_bench.all_gates() {
        if tg_hot.read_pos(pos) != Some(tg_bench.read_gate(gref)) {
            hot_diffs += 1;
        }
    }
    println!(
        "  CPU TickGraph L1Hot 1 core ({bench_ticks}t): {:>10.0} ticks/s ({:.4} ms/tick, {hot_speedup:.1}x vs mc-tick, opt={opt_ms:.1} ms, diffs={hot_diffs})",
        cpu_hot_tps,
        cpu_hot_s * 1e3 / bench_ticks as f64,
    );
    if let Some(period) = act.dominant_clock_period_ticks {
        let hz = cpu_hot_tps / period as f64;
        println!(
            "  Effective circuit clock speed: {:.1} Hz ({:.2} kHz) at 1 core vs {:.3} Hz in Minecraft ({:.0}x real-time)",
            hz,
            hz / 1e3,
            20.0 / period as f64,
            cpu_hot_tps / 20.0
        );
    }

    // 3b. Multi-core CPU TickGraph throughput via `run_batch_parallel` (shared Arc topology!)
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    if cores > 1 {
        let batch_actions: Vec<&[Pos]> = vec![lever_slice_act; cores];
        let t_mc = Instant::now();
        let workers = tg_hot_base.run_batch_parallel(&batch_actions, bench_ticks)?;
        let mc_s = t_mc.elapsed().as_secs_f64();
        let agg_cpu_tps = (cores as f64) * (bench_ticks as f64) / mc_s;
        let mc_speedup = agg_cpu_tps / (warm_ticks as f64 / warm_s);
        let total_up: u64 = workers.iter().map(|w| w.total_updates()).sum();
        println!(
            "  CPU TickGraph L1Hot {cores:>2} cores ({cores}x{bench_ticks}): {:>10.0} agg ticks/s ({mc_speedup:.0}x vs mc-tick, {total_up} updates)",
            agg_cpu_tps
        );
    }
    let _ = tg_time_200;

    // 4. Metal GPU GpuTickGraph throughput & fidelity check!
    #[cfg(feature = "gpu")]
    if run_gpu {
        use mc_tick_jit::GpuTickGraph;
        let t_up = Instant::now();
        let gpu = GpuTickGraph::compile(tg_base.clone())?;
        let up_ms = t_up.elapsed().as_secs_f64() * 1e3;
        println!(
            "\n--- Metal GPU GpuTickGraph ({}, upload+shader {up_ms:.1} ms) ---",
            gpu.adapter_name()
        );

        let lever_slice: &[Pos] = &lever_locals;
        // 4a. Event-Driven Indirect-Worklist GPU fidelity & throughput!
        let gpu_sparse_200 = gpu.run_parallel_sparse(1, &[lever_slice], 200)?;
        let mut sparse_diffs = 0usize;
        for idx in 0..tg.node_count() {
            if gpu_sparse_200[idx] != tg.output_of(idx as u32) {
                sparse_diffs += 1;
            }
        }
        println!(
            "  GPU SparseWorklist vs CPU at tick 200: {}/{} active gates exact ({sparse_diffs} diffs)",
            tg.node_count() - sparse_diffs,
            tg.node_count()
        );

        let gpu_ticks = 500u32;
        for &m in &[64usize, 256, 1024] {
            let actions: Vec<&[Pos]> = vec![lever_slice; m];
            let _ = gpu.run_parallel_sparse(m, &actions, 10)?;
            let tg0 = Instant::now();
            let out = gpu.run_parallel_sparse(m, &actions, gpu_ticks)?;
            let elapsed = tg0.elapsed().as_secs_f64();
            let agg_tps = (m as f64) * (gpu_ticks as f64) / elapsed;
            let wall_ms = elapsed * 1e3;
            let vs_mc = agg_tps / (warm_ticks as f64 / warm_s);
            println!(
                "  GPU Sparse full   M={m:>4} CPUs x {gpu_ticks}t: {wall_ms:>7.1} ms  -> {:>11.0} agg CPU ticks/s ({vs_mc:>7.0}x vs mc-tick, checksum={})",
                agg_tps,
                out.iter().map(|&v| v as u64).sum::<u64>()
            );
        }

        // Probed GPU Sparse: probe 64 genuinely active gates and verify exact match vs CPU at tick 2000!
        let mut cpu_2000 = tg_base.clone();
        for &lp in &lever_locals {
            cpu_2000.use_block(lp)?;
        }
        cpu_2000.run(2000);
        let mut probe_ids: Vec<u32> = (0..tg.node_count() as u32)
            .filter(|&id| cpu_2000.output_of(id) != tg_base.output_of(id))
            .take(64)
            .collect();
        if probe_ids.is_empty() {
            probe_ids = (0..64.min(tg.node_count() as u32)).collect();
        }
        let expected_probe_sum: u64 = probe_ids.iter().map(|&id| cpu_2000.output_of(id) as u64).sum();
        let long_ticks = 2000u32;
        for &m in &[256usize, 1024, 2048, 4096] {
            let actions: Vec<&[Pos]> = vec![lever_slice; m];
            if let Err(e) = gpu.run_parallel_sparse_probed(m, &actions, &probe_ids, 10) {
                println!("  GPU Sparse probed M={m:>4}: skipped ({e})");
                continue;
            }
            let tg0 = Instant::now();
            match gpu.run_parallel_sparse_probed(m, &actions, &probe_ids, long_ticks) {
                Ok(out) => {
                    let elapsed = tg0.elapsed().as_secs_f64();
                    let agg_tps = (m as f64) * (long_ticks as f64) / elapsed;
                    let wall_ms = elapsed * 1e3;
                    let vs_mc = agg_tps / (warm_ticks as f64 / warm_s);
                    let mut probe_diffs = 0usize;
                    for inst in 0..m {
                        for (pi, &nid) in probe_ids.iter().enumerate() {
                            if out[inst * probe_ids.len() + pi] != cpu_2000.output_of(nid) {
                                probe_diffs += 1;
                            }
                        }
                    }
                    println!(
                        "  GPU Sparse probed M={m:>4} CPUs x {long_ticks}t: {wall_ms:>7.1} ms  -> {:>11.0} agg CPU ticks/s ({vs_mc:>7.0}x vs mc-tick, diffs={probe_diffs}, sum={}/{})",
                        agg_tps,
                        out.iter().map(|&v| v as u64).sum::<u64>(),
                        expected_probe_sum * m as u64
                    );
                }
                Err(e) => println!("  GPU Sparse probed M={m:>4} CPUs x {long_ticks}t: {e}"),
            }
        }

        // 4b. Dense 8-wide packed GPU comparison (single compute pass + buffer reuse)
        for &m in &[64usize, 256] {
            let actions: Vec<&[Pos]> = vec![lever_slice; m];
            let _ = gpu.run_parallel_dense(m, &actions, 10)?;
            let tg0 = Instant::now();
            let out = gpu.run_parallel_dense(m, &actions, gpu_ticks)?;
            let elapsed = tg0.elapsed().as_secs_f64();
            let agg_tps = (m as f64) * (gpu_ticks as f64) / elapsed;
            let wall_ms = elapsed * 1e3;
            let vs_mc = agg_tps / (warm_ticks as f64 / warm_s);
            println!(
                "  GPU Dense8 M={m:>4} CPUs x {gpu_ticks}t: {wall_ms:>7.1} ms  -> {:>11.0} agg CPU ticks/s ({vs_mc:>7.0}x vs mc-tick, checksum={})",
                agg_tps,
                out.iter().map(|&v| v as u64).sum::<u64>()
            );
        }
    }

    Ok(())
}
