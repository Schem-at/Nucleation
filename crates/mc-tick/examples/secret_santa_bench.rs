//! Load, trigger, visually verify, and benchmark the SECRET SANTA! map-animation
//! contraption end-to-end in `mc-tick`.
//!
//! Usage:
//!     cargo run --release -p mc-tick --example secret_santa_bench -- [path.snbt] [ticks] [x,y,z@tick]
//!
//! Env vars:
//!   SANTA_PROFILE=1        Print detailed phase breakdown and top slowest ticks.
//!   SANTA_FRAMES=<dir>     Dump 128x128 PPM frames every 20 ticks into <dir>.
use mc_tick::{Pos, Simulation, Structure};
use std::collections::HashMap;
use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args
        .next()
        .unwrap_or_else(|| "worlds/secret_santa.snbt".to_string());
    let ticks: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(600);
    // Default trigger: main wall lever (31, 99, -73) -> local (114, 10, 21) at tick 2
    let click: (Pos, u64) = args
        .next()
        .map(|a| {
            let (xyz, t) = a.split_once('@').expect("x,y,z@T");
            let p: Vec<i32> = xyz.split(',').map(|c| c.parse().expect("coord")).collect();
            (Pos::new(p[0], p[1], p[2]), t.parse().expect("tick"))
        })
        .unwrap_or((Pos::new(114, 10, 21), 2));

    let t_load = Instant::now();
    let text = std::fs::read_to_string(&path).expect("read structure");
    let structure = Structure::parse(&text).expect("parse structure");
    println!(
        "Loaded {}: size={:?}, blocks={}, palette={}, comp_out={}, inv={}, bes={}, DV={:?} ({:.1} ms)",
        path,
        structure.size,
        structure.blocks.len(),
        structure.palette.len(),
        structure.comparator_outputs.len(),
        structure.inventories.len(),
        structure.block_entities.len(),
        structure.data_version,
        t_load.elapsed().as_secs_f64() * 1000.0
    );

    let bounds = structure.bounds(4);
    let mut sim = Simulation::new(bounds);
    if let Some(dv) = structure.data_version {
        sim.set_data_version(dv);
    }
    sim.set_rng_seed(0x5341_4E54_4132_3032);
    {
        let (registry, world) = sim.registry_and_world_mut();
        structure.place(world, registry, Pos::new(0, 0, 0));
    }
    mc_tick::intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        mc_tick::register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
    }
    if let Some(report) = sim.unknown_report() {
        eprintln!("UNKNOWN BLOCKS:\n{report}");
        std::process::exit(1);
    }
    {
        let (solidity, frictions, heights, webs) = mc_tick::vanilla::physics_tables(sim.registry());
        sim.set_physics_tables(solidity, frictions, heights, webs);
        let (water_kinds, bubble_kinds) = mc_tick::vanilla::fluid_tables(sim.registry());
        sim.set_fluid_tables(water_kinds, bubble_kinds);
        let lava = mc_tick::vanilla::lava_table(sim.registry());
        sim.set_lava_table(lava);
        let (rails, conductors) = mc_tick::vanilla::rail_tables(sim.registry());
        sim.set_rail_tables(rails, conductors);
    }
    for &(pos, sig) in &structure.comparator_outputs {
        sim.set_comparator_output(pos, sig);
    }
    for (pos, stacks) in &structure.inventories {
        let mut inv = mc_tick::inventory::Inventory::empty(27);
        for (i, st) in stacks.iter().enumerate() {
            if i < inv.stacks.len() {
                inv.stacks[i] = st.clone();
            }
        }
        sim.set_inventory(*pos, inv);
    }
    for &pos in &structure.block_entities {
        sim.mark_block_entity(pos);
    }

    let click_desc = sim
        .registry()
        .descriptor(sim.world().get(click.0))
        .unwrap_or("<air>");
    println!("Trigger block at {:?} @ tick {}: {}", click.0, click.1, click_desc);

    let frames_dir = std::env::var("SANTA_FRAMES").ok();
    if let Some(ref dir) = frames_dir {
        let _ = std::fs::create_dir_all(dir);
    }
    let profile_phases = std::env::var_os("SANTA_PROFILE").is_some();
    let repeat: usize = std::env::var("SANTA_REPEAT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1)
        .max(1);
    if repeat > 1 {
        sim.mark_initial();
    }

    let mut phase_ns = [0u64; 10];
    let mut tick_times_us = Vec::with_capacity(ticks as usize);
    let mut slowest: Vec<(u64, f64, usize)> = Vec::new();
    let mut total_writes = 0usize;
    let mut stop_at = None;
    let mut prev_map = if repeat == 1 {
        sample_map_top(&sim, structure.size)
    } else {
        Vec::new()
    };
    if repeat == 1 {
        if let Some(ref dir) = frames_dir {
            write_ppm(&format!("{dir}/frame_0000.ppm"), &prev_map);
        }
    }
    let mut total_map_pixel_changes = 0usize;
    let mut frames_changed = 0usize;

    let mut t_sim = Instant::now();
    for iter in 0..repeat {
        if iter > 0 {
            sim.reset();
        }
        phase_ns = [0u64; 10];
        tick_times_us.clear();
        slowest.clear();
        total_writes = 0;
        stop_at = None;
        t_sim = Instant::now();
        for t in 0..ticks {
            if t == click.1 {
                sim.use_block(click.0);
            }
            let gen_before = sim.world().state_gen();
            let t0 = Instant::now();
            let stop = if profile_phases {
                sim.step_profiled(&mut phase_ns)
            } else {
                sim.step()
            };
            let dt_us = t0.elapsed().as_secs_f64() * 1e6;
            tick_times_us.push(dt_us);
            let writes = (sim.world().state_gen() - gen_before) as usize;
            total_writes += writes;
            slowest.push((t, dt_us, writes));

            if let Some(reason) = sim.refusal() {
                println!("REFUSAL at tick {t}: {reason}");
                stop_at = Some((t, stop));
                break;
            }
            if stop != mc_tick::StopReason::Completed {
                println!("STOP at tick {t}: {stop:?}");
                stop_at = Some((t, stop));
                break;
            }

            if repeat == 1 && ((t + 1) % 20 == 0 || t + 1 == ticks) {
                let cur_map = sample_map_top(&sim, structure.size);
                let diff_px = cur_map
                    .iter()
                    .zip(prev_map.iter())
                    .filter(|(a, b)| a != b)
                    .count();
                total_map_pixel_changes += diff_px;
                if diff_px > 0 {
                    frames_changed += 1;
                }
                if let Some(ref dir) = frames_dir {
                    write_ppm(&format!("{dir}/frame_{:04}.ppm", t + 1), &cur_map);
                }
                prev_map = cur_map;
                if (t + 1) % 100 == 0 || t + 1 == ticks || (t < 100 && (t + 1) % 20 == 0) {
                    println!(
                        "  tick {:4}: {:8.1} us | writes={:6} | map_diff_px={:5} | total_writes={}",
                        t + 1,
                        dt_us,
                        writes,
                        diff_px,
                        total_writes
                    );
                }
            }
        }
    }
    let elapsed = t_sim.elapsed();
    let ran = tick_times_us.len();
    let pure_sim_us: f64 = tick_times_us.iter().sum();
    let pure_sim_ms = pure_sim_us / 1000.0;
    let pure_tps = (ran as f64) / (pure_sim_us / 1e6);
    let tps = (ran as f64) / elapsed.as_secs_f64();
    let fp = state_fingerprint(&sim, structure.size);
    tick_times_us.sort_by(|a, b| a.total_cmp(b));
    let p50 = tick_times_us[ran / 2];
    let p95 = tick_times_us[(ran * 95) / 100];
    let p99 = tick_times_us[(ran * 99) / 100];
    let max_us = tick_times_us.last().copied().unwrap_or(0.0);

    println!(
        "\n=== SECRET SANTA SUMMARY ===\n\
         Ticks run: {ran}/{ticks} (stop={stop_at:?})\n\
         Elapsed: {:.3}s | Throughput: {:.1} TPS ({:.1}x vanilla 20 TPS)\n\
         Pure sim: {:.2} ms | Pure TPS: {:.1} ({:.1}x vanilla) | Pure mean: {:.1} us\n\
         Per-tick: mean={:.1} us | p50={:.1} us | p95={:.1} us | p99={:.1} us | max={:.1} us\n\
         Total state writes: {total_writes} | Map pixel diffs (20t cadence): {total_map_pixel_changes} across {frames_changed} frames\n\
         Fingerprint: {fp:#018x}",
        elapsed.as_secs_f64(),
        tps,
        tps / 20.0,
        pure_sim_ms,
        pure_tps,
        pure_tps / 20.0,
        pure_sim_us / (ran.max(1) as f64),
        elapsed.as_secs_f64() * 1e6 / (ran.max(1) as f64),
        p50,
        p95,
        p99,
        max_us,
    );

    if profile_phases {
        let total_ns: f64 = phase_ns.iter().map(|&n| n as f64).sum();
        println!("\n=== PHASE BREAKDOWN ===");
        for (idx, phase) in mc_tick::PHASE_ORDER.iter().enumerate() {
            if phase_ns[idx] > 1_000 {
                println!(
                    "  {:20?}: {:8.2} ms ({:5.1}%)",
                    phase,
                    phase_ns[idx] as f64 / 1e6,
                    phase_ns[idx] as f64 * 100.0 / total_ns.max(1.0)
                );
            }
        }
        slowest.sort_by(|a, b| b.1.total_cmp(&a.1));
        println!("\n=== TOP 12 SLOWEST TICKS ===");
        for (t, us, w) in slowest.iter().take(12) {
            println!("  tick {:4}: {:8.1} us ({w} writes)", t, us);
        }
    }
}

/// Sample map_id: 1 (world [-64..191]^2 -> local x=[19..274], z=[30..285], scale=1 -> 128x128 RGB).
fn sample_map_top(sim: &Simulation, size: (i32, i32, i32)) -> Vec<[u8; 3]> {
    let mut rgb_cache: HashMap<u16, Option<[u8; 3]>> = HashMap::new();
    let reg = sim.registry();
    let world = sim.world();
    let mut out = vec![[0u8; 3]; 128 * 128];
    for pz in 0..128i32 {
        for px in 0..128i32 {
            let lx = 19 + px * 2;
            let lz = 30 + pz * 2;
            if lx >= size.0 || lz >= size.2 {
                continue;
            }
            for ly in (0..size.1).rev() {
                let st = world.get(Pos::new(lx, ly, lz));
                if st == mc_tick::StateId::AIR {
                    continue;
                }
                let col = *rgb_cache.entry(st.raw()).or_insert_with(|| {
                    let d = reg.descriptor(st).unwrap_or("");
                    block_to_rgb(d)
                });
                if let Some(c) = col {
                    out[(pz * 128 + px) as usize] = c;
                    break;
                }
            }
        }
    }
    out
}

fn block_to_rgb(desc: &str) -> Option<[u8; 3]> {
    let name = desc.split('[').next().unwrap_or(desc);
    if name.contains("air") || name.contains("glass") || name == "minecraft:barrier" {
        return None;
    }
    Some(if name.contains("white") || name.contains("snow") || name.contains("quartz") || name.contains("mushroom_stem") {
        [240, 240, 240]
    } else if name.contains("black") || name.contains("obsidian") {
        [25, 25, 30]
    } else if name.contains("red") || name.contains("crimson") || name.contains("tnt") {
        [180, 45, 45]
    } else if name.contains("lime") {
        [120, 200, 45]
    } else if name.contains("green") {
        [80, 130, 45]
    } else if name.contains("blue") {
        [60, 80, 185]
    } else if name.contains("cyan") || name.contains("warped") {
        [50, 140, 150]
    } else if name.contains("yellow") {
        [215, 195, 60]
    } else if name.contains("orange") {
        [215, 125, 45]
    } else if name.contains("pink") {
        [220, 125, 165]
    } else if name.contains("purple") {
        [135, 65, 175]
    } else if name.contains("brown") || name.contains("spruce") || name.contains("oak") || name.contains("jungle") {
        [120, 85, 55]
    } else if name.contains("slime") {
        [130, 195, 90]
    } else if name.contains("honey") {
        [225, 165, 50]
    } else if name.contains("light_gray") || name.contains("clay") || name.contains("iron") {
        [165, 165, 165]
    } else if name.contains("gray") || name.contains("deepslate") || name.contains("cobblestone") || name.contains("piston") {
        [95, 95, 100]
    } else {
        [140, 135, 125]
    })
}

fn write_ppm(path: &str, pixels: &[[u8; 3]]) {
    let mut buf = Vec::with_capacity(32 + pixels.len() * 3);
    buf.extend_from_slice(b"P6\n128 128\n255\n");
    for p in pixels {
        buf.extend_from_slice(p);
    }
    let _ = std::fs::write(path, buf);
}

fn state_fingerprint(sim: &Simulation, size: (i32, i32, i32)) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mix = |h: &mut u64, v: u64| {
        *h ^= v;
        *h = h.wrapping_mul(0x0100_0000_01b3);
    };
    let world = sim.world();
    for x in 0..size.0 {
        for y in 0..size.1 {
            for z in 0..size.2 {
                let st = world.get(Pos::new(x, y, z));
                if st != mc_tick::StateId::AIR {
                    mix(&mut h, x as u64);
                    mix(&mut h, y as u64);
                    mix(&mut h, z as u64);
                    mix(&mut h, st.raw() as u64);
                }
            }
        }
    }
    h
}
