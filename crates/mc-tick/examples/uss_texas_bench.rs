//! Load, validate, trigger, and benchmark the USS Texas slimestone battleship
//! (or any `.snbt` structure with entities).
//!
//! Usage:
//!     cargo run --release -p mc-tick --example uss_texas_bench -- <file.snbt> [ticks] [click_x,y,z@tick]
use mc_tick::{Pos, Simulation, Structure};
use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: uss_texas_bench <file.snbt> [ticks] [x,y,z@T]");
    let ticks: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(200);
    let click: (Pos, u64) = args
        .next()
        .map(|a| {
            let (xyz, t) = a.split_once('@').expect("x,y,z@T");
            let p: Vec<i32> = xyz.split(',').map(|c| c.parse().expect("coord")).collect();
            (Pos::new(p[0], p[1], p[2]), t.parse().expect("tick"))
        })
        .unwrap_or((Pos::new(22, 8, 15), 2));

    let t_load = Instant::now();
    let text = std::fs::read_to_string(&path).expect("read structure");
    let structure = Structure::parse(&text).expect("parse structure");
    println!(
        "Loaded {}: size={:?}, blocks={}, palette={}, entities={}, DV={:?} ({:.1} ms)",
        path,
        structure.size,
        structure.blocks.len(),
        structure.palette.len(),
        structure.entities.len(),
        structure.data_version,
        t_load.elapsed().as_secs_f64() * 1000.0
    );

    // Extra margin on BOTH -X and +X so the ship can sail in either direction!
    let mut bounds = structure.bounds(16);
    bounds.min.x -= 96;
    bounds.max.x += 96;
    let mut sim = Simulation::new(bounds);
    if let Some(dv) = structure.data_version {
        sim.set_data_version(dv);
    }
    sim.set_rng_seed(0x5553_5354_4558_4153);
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
    for pos in &structure.block_entities {
        sim.mark_block_entity(*pos);
    }

    // Spawn all entities.
    let mut spawned = 0usize;
    let mut refused = Vec::new();
    for ent in &structure.entities {
        let res = match ent {
            mc_tick::structure::SpawnedEntity::Item(it) => {
                sim.spawn_authored_item(it);
                Ok(())
            }
            mc_tick::structure::SpawnedEntity::Minecart(cart) => {
                let vid = sim.spawn_authored_minecart(cart, None);
                let mut r = Ok(());
                for rider in &cart.passengers {
                    if let Err(e) = sim.spawn_authored_rider(vid, rider) {
                        r = Err(e);
                        break;
                    }
                }
                r
            }
            mc_tick::structure::SpawnedEntity::FurnaceMinecart(cart) => {
                sim.spawn_authored_furnace_minecart(cart, None).map(|_| ())
            }
            mc_tick::structure::SpawnedEntity::Body(body) => {
                match sim.spawn_authored_body(body) {
                    Ok(vid) => {
                        let mut r = Ok(());
                        for rider in &body.passengers {
                            if let Err(e) = sim.spawn_authored_rider(vid, rider) {
                                r = Err(e);
                                break;
                            }
                        }
                        r
                    }
                    Err(e) => Err(e),
                }
            }
            mc_tick::structure::SpawnedEntity::Arrow(a) => {
                sim.spawn_authored_arrow(a);
                Ok(())
            }
            mc_tick::structure::SpawnedEntity::WindCharge(wc) => {
                sim.spawn_authored_wind_charge(wc);
                Ok(())
            }
        };
        match res {
            Ok(()) => spawned += 1,
            Err(e) => refused.push(e),
        }
    }
    println!(
        "Spawned {spawned} entities (refused={}): minecarts={}, bodies={}",
        refused.len(),
        sim.minecarts().len(),
        sim.bodies().len()
    );
    if !refused.is_empty() {
        for r in refused.iter().take(10) {
            eprintln!("  REFUSED: {r}");
        }
    }

    let (before_min_x, before_max_x, before_com_x, before_cnt) = ship_stats(&sim, &structure);
    let before_fb_x: f64 = sim
        .entity_bodies()
        .iter()
        .filter(|b| !b.is_minecart)
        .map(|b| (b.min[0] + b.max[0]) * 0.5)
        .sum::<f64>()
        / (sim.bodies().len().max(1) as f64);
    println!(
        "Initial ship: x=[{before_min_x}..{before_max_x}] com_x={before_com_x:.2} blocks={before_cnt} fb_mean_x={before_fb_x:.2}"
    );

    // Check what block is at click pos
    let click_desc = sim
        .registry()
        .descriptor(sim.world().get(click.0))
        .unwrap_or("<air>");
    println!("Trigger block at {:?} @ tick {}: {}", click.0, click.1, click_desc);

    let t_sim = Instant::now();
    let mut stop_at = None;
    let mut tick_times_us = Vec::with_capacity(ticks as usize);
    let mut total_changes_est = 0usize;
    let mut seen_tnt_ids = std::collections::HashSet::new();
    let mut tnt_spawn_count = 0usize;
    let mut prev_tnts_len = 0usize;
    let profile_phases = std::env::var_os("USS_PROFILE").is_some();
    let mut phase_ns = [0u64; 10];
    let mut slowest: Vec<(u64, f64, usize)> = Vec::new();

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
        let gen_after = sim.world().state_gen();
        let writes = (gen_after - gen_before) as usize;
        total_changes_est += writes;
        slowest.push((t, dt_us, writes));
        let live_tnts: usize = sim.primed_tnts().iter().filter(|e| !e.removed).count();
        for tnt in sim.primed_tnts() {
            if !tnt.removed && seen_tnt_ids.insert(tnt.id) {
                tnt_spawn_count += 1;
                if tnt_spawn_count <= 25 {
                    println!(
                        "  [TNT SPAWN #{tnt_spawn_count}] tick={t} id={} pos={:?} vel={:?} fuse={}",
                        tnt.id, tnt.pos, tnt.vel, tnt.fuse
                    );
                }
            }
        }
        if live_tnts < prev_tnts_len {
            println!(
                "  [TNT EXPLODED] tick={t}: live_tnts {prev_tnts_len} -> {live_tnts} (total_spawned={tnt_spawn_count})"
            );
        }
        prev_tnts_len = live_tnts;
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
        if t % 100 == 0 || t + 1 == ticks {
            let (mn, mx, com, cnt) = ship_stats(&sim, &structure);
            let fb_x: f64 = sim
                .entity_bodies()
                .iter()
                .filter(|b| !b.is_minecart)
                .map(|b| (b.min[0] + b.max[0]) * 0.5)
                .sum::<f64>()
                / (sim.bodies().len().max(1) as f64);
            let cart_xs: Vec<f64> = sim.minecarts().iter().map(|c| c.pos[0]).collect();
            println!(
                "  tick {:4}: {:7.1} us | x=[{:4}..{:4}] com={:6.2} (d={:+6.2}) | blks={:5} | tnts={:3}/{:3} | fb_x={:6.2} | carts={:?} | writes={:5}",
                t,
                dt_us,
                mn,
                mx,
                com,
                com - before_com_x,
                cnt,
                live_tnts,
                tnt_spawn_count,
                fb_x,
                cart_xs,
                gen_after - gen_before,
            );
        }
    }
    let elapsed = t_sim.elapsed();
    if std::env::var_os("USS_FB_DEBUG").is_some() {
        let mut by_delta = std::collections::BTreeMap::<i32, usize>::new();
        let mut min_dx = f64::INFINITY;
        let mut max_dx = f64::NEG_INFINITY;
        let mut init_xs: Vec<(usize, [f64; 3])> = Vec::new();
        for ent in &structure.entities {
            if let mc_tick::structure::SpawnedEntity::Body(b) = ent {
                init_xs.push((init_xs.len(), b.pos));
            }
        }
        let mut stuck = Vec::new();
        for (idx, body) in sim.bodies().iter().enumerate() {
            if let Some(p) = sim.live_body_position(body) {
                let ix = init_xs.get(idx).map(|x| x.1).unwrap_or(p);
                let dx = p[0] - ix[0];
                min_dx = min_dx.min(dx);
                max_dx = max_dx.max(dx);
                *by_delta.entry(dx.round() as i32).or_default() += 1;
                if dx > -1.0 {
                    stuck.push((idx, ix, p));
                }
            }
        }
        println!("\n=== FIREBALL DELTAS (min_dx={min_dx:.2}, max_dx={max_dx:.2}) ===");
        for (d, c) in &by_delta {
            println!("  dx≈{d:+3}: {c} fireballs");
        }
        if !stuck.is_empty() {
            println!("  Stuck samples (dx > -1.0):");
            let mut seen = std::collections::HashSet::new();
            for (_, ix, p) in &stuck {
                let k = (ix[0].round() as i32, ix[1].round() as i32, ix[2].round() as i32);
                if seen.insert(k) {
                    println!("    start={ix:?} -> now={p:?}");
                }
            }
        }
    }
    let ran = tick_times_us.len();
    let tps = (ran as f64) / elapsed.as_secs_f64();
    let (after_min_x, after_max_x, after_com_x, after_cnt) = ship_stats(&sim, &structure);
    let fp = state_fingerprint(&sim, &structure);
    tick_times_us.sort_by(|a, b| a.total_cmp(b));
    let p50 = tick_times_us[ran / 2];
    let p95 = tick_times_us[(ran * 95) / 100];
    let p99 = tick_times_us[(ran * 99) / 100];
    let eff = tps / (before_cnt as f64);
    println!(
        "\n=== SUMMARY ===\n\
         Ticks run: {ran}/{ticks} (stop={stop_at:?})\n\
         Elapsed: {:.3}s | Throughput: {:.1} TPS ({:.1}x vanilla 20 TPS, eff={:.5} TPS/blk)\n\
         Per-tick: mean={:.1} us | p50={:.1} us | p95={:.1} us | p99={:.1} us | max={:.1} us\n\
         Ship X: [{before_min_x}..{before_max_x}] -> [{after_min_x}..{after_max_x}] | CoM: {before_com_x:.2} -> {after_com_x:.2} (delta={:+.2}) | blocks: {before_cnt} -> {after_cnt}\n\
         Total state writes: {total_changes_est} | Fingerprint: {fp:#018x}",
        elapsed.as_secs_f64(),
        tps,
        tps / 20.0,
        eff,
        elapsed.as_secs_f64() * 1e6 / (ran.max(1) as f64),
        p50,
        p95,
        p99,
        tick_times_us.last().copied().unwrap_or(0.0),
        after_com_x - before_com_x,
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
        println!("\n=== TOP 10 SLOWEST TICKS ===");
        for (t, us, w) in slowest.iter().take(10) {
            println!("  tick {:4}: {:8.1} us ({w} writes)", t, us);
        }
    }
}

fn state_fingerprint(sim: &Simulation, structure: &Structure) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mix = |h: &mut u64, v: u64| {
        *h ^= v;
        *h = h.wrapping_mul(0x0100_0000_01b3);
    };
    let b = sim.world().bounds();
    for x in b.min.x..=b.max.x {
        for y in 0..structure.size.1 {
            for z in 0..structure.size.2 {
                let st = sim.world().get(Pos::new(x, y, z));
                if st != mc_tick::StateId::AIR {
                    mix(&mut h, x as u64);
                    mix(&mut h, y as u64);
                    mix(&mut h, z as u64);
                    mix(&mut h, st.raw() as u64);
                }
            }
        }
    }
    for c in sim.minecarts() {
        for v in c.pos {
            mix(&mut h, v.to_bits());
        }
    }
    for body in sim.entity_bodies() {
        for v in body.min {
            mix(&mut h, v.to_bits());
        }
        for v in body.max {
            mix(&mut h, v.to_bits());
        }
    }
    h
}

fn ship_stats(sim: &Simulation, structure: &Structure) -> (i32, i32, f64, usize) {
    let air = mc_tick::StateId::AIR;
    let b = sim.world().bounds();
    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut sum_x = 0i64;
    let mut cnt = 0usize;
    for x in b.min.x..=b.max.x {
        for y in 0..structure.size.1 {
            for z in 0..structure.size.2 {
                let s = sim.world().get(Pos::new(x, y, z));
                if s == air {
                    continue;
                }
                let desc = sim.registry().descriptor(s).unwrap_or("");
                if !desc.starts_with("minecraft:water") {
                    if x < min_x {
                        min_x = x;
                    }
                    if x > max_x {
                        max_x = x;
                    }
                    sum_x += i64::from(x);
                    cnt += 1;
                }
            }
        }
    }
    let com = if cnt > 0 { sum_x as f64 / cnt as f64 } else { 0.0 };
    (min_x, max_x, com, cnt)
}
