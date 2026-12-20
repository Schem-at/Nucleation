//! Tick-for-tick differential tests comparing `mc_tick::Simulation`,
//! CPU `TickGraph`, and (with `--features gpu`) Metal/Vulkan `GpuTickGraph`.

use mc_tick::{intern_companions, register_all, Bounds, Pos, Simulation, StateId};
use mc_tick_jit::TickGraph;

fn build_sim(blocks: &[(Pos, &str)]) -> Simulation {
    let bounds = Bounds::new(Pos::new(0, 0, 0), Pos::new(24, 12, 24));
    let mut sim = Simulation::new(bounds);
    let stone = sim.registry_mut().intern("minecraft:smooth_stone").unwrap();
    let mut placed: Vec<(Pos, StateId)> = Vec::new();
    for x in 1..=20 {
        for z in 1..=20 {
            placed.push((Pos::new(x, 1, z), stone));
        }
    }
    for &(pos, desc) in blocks {
        let id = sim.registry_mut().intern(desc).unwrap();
        placed.push((pos, id));
    }
    intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
    }
    for (pos, id) in placed {
        sim.place_block(pos, id);
    }
    sim.run_until_quiescent(100);
    assert!(sim.is_quiescent(), "test circuit should start quiescent");
    sim
}

fn sim_gate_output(sim: &Simulation, pos: Pos) -> u8 {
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

/// Repeater chain with delays 1, 2, 3, 4 + redstone dust + torch inverter.
#[test]
fn repeater_chain_and_torch_tick_exact() {
    let lever = Pos::new(2, 2, 2);
    let r1 = Pos::new(3, 2, 2);
    let w1 = Pos::new(4, 2, 2);
    let r2 = Pos::new(5, 2, 2);
    let r3 = Pos::new(6, 2, 2);
    let blk = Pos::new(7, 2, 2);
    let torch = Pos::new(8, 2, 2);
    let r4 = Pos::new(9, 2, 2);

    let mut sim = build_sim(&[
        (lever, "minecraft:lever[face=floor,facing=east,powered=false]"),
        (r1, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]"),
        (w1, "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"),
        (r2, "minecraft:repeater[facing=west,delay=2,locked=false,powered=false]"),
        (r3, "minecraft:repeater[facing=west,delay=3,locked=false,powered=false]"),
        (blk, "minecraft:stone"),
        (torch, "minecraft:redstone_wall_torch[facing=east,lit=true]"),
        (r4, "minecraft:repeater[facing=west,delay=4,locked=false,powered=true]"),
    ]);

    let mut tg = TickGraph::compile(&sim).unwrap();
    let probes = [r1, r2, r3, torch, r4];

    // Toggle lever ON at tick 0
    sim.use_block(lever);
    tg.use_block(lever).unwrap();

    for t in 1..=30 {
        sim.step();
        tg.step();
        for &p in &probes {
            assert_eq!(
                tg.read_pos(p).unwrap(),
                sim_gate_output(&sim, p),
                "mismatch at tick {t} pos {p:?}"
            );
        }
    }

    // Toggle lever OFF at tick 30
    sim.use_block(lever);
    tg.use_block(lever).unwrap();

    for t in 31..=65 {
        sim.step();
        tg.step();
        for &p in &probes {
            assert_eq!(
                tg.read_pos(p).unwrap(),
                sim_gate_output(&sim, p),
                "mismatch at tick {t} pos {p:?}"
            );
        }
    }
}

/// Data-dependent repeater lock (register write-enable latch).
#[test]
fn repeater_lock_register_tick_exact() {
    let data = Pos::new(2, 2, 4);
    let latch = Pos::new(3, 2, 4);
    let lock_in = Pos::new(3, 2, 2);
    let lock_rep = Pos::new(3, 2, 3);
    let out_rep = Pos::new(4, 2, 4);

    let mut sim = build_sim(&[
        (data, "minecraft:lever[face=floor,facing=east,powered=false]"),
        (latch, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]"),
        (lock_in, "minecraft:lever[face=floor,facing=south,powered=false]"),
        (lock_rep, "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]"),
        (out_rep, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]"),
    ]);
    let mut tg = TickGraph::compile(&sim).unwrap();
    let probes = [latch, lock_rep, out_rep];

    // 1. Write 1 into latch
    sim.use_block(data);
    tg.use_block(data).unwrap();
    for t in 1..=6 {
        sim.step();
        tg.step();
        for &p in &probes {
            assert_eq!(tg.read_pos(p).unwrap(), sim_gate_output(&sim, p), "phase1 t={t} {p:?}");
        }
    }
    assert_eq!(tg.read_pos(out_rep), Some(15));

    // 2. Lock the latch
    sim.use_block(lock_in);
    tg.use_block(lock_in).unwrap();
    for t in 7..=12 {
        sim.step();
        tg.step();
        for &p in &probes {
            assert_eq!(tg.read_pos(p).unwrap(), sim_gate_output(&sim, p), "phase2 t={t} {p:?}");
        }
    }

    // 3. Clear data while locked — latch MUST hold 1!
    sim.use_block(data);
    tg.use_block(data).unwrap();
    for t in 13..=20 {
        sim.step();
        tg.step();
        for &p in &probes {
            assert_eq!(tg.read_pos(p).unwrap(), sim_gate_output(&sim, p), "phase3 t={t} {p:?}");
        }
    }
    assert_eq!(tg.read_pos(out_rep), Some(15));

    // 4. Unlock — latch MUST now drop to 0!
    sim.use_block(lock_in);
    tg.use_block(lock_in).unwrap();
    for t in 21..=30 {
        sim.step();
        tg.step();
        for &p in &probes {
            assert_eq!(tg.read_pos(p).unwrap(), sim_gate_output(&sim, p), "phase4 t={t} {p:?}");
        }
    }
    assert_eq!(tg.read_pos(out_rep), Some(0));
}

/// Comparator subtract mode with composter container signal + side wire attenuation.
#[test]
fn comparator_container_and_subtract_tick_exact() {
    let composter = Pos::new(2, 2, 4);
    let cmp_dir = Pos::new(3, 2, 4);
    let side_lever = Pos::new(3, 2, 7);
    let w1 = Pos::new(3, 2, 6);
    let w2 = Pos::new(3, 2, 5);
    // Through-block container comparator:
    let composter2 = Pos::new(2, 2, 10);
    let wall = Pos::new(3, 2, 10);
    let cmp_thr = Pos::new(4, 2, 10);

    let mut sim = build_sim(&[
        (composter, "minecraft:composter[level=7]"),
        (cmp_dir, "minecraft:comparator[facing=west,mode=subtract,powered=true]"),
        (side_lever, "minecraft:lever[face=floor,facing=north,powered=false]"),
        (w1, "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]"),
        (w2, "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]"),
        (composter2, "minecraft:composter[level=5]"),
        (wall, "minecraft:stone"),
        (cmp_thr, "minecraft:comparator[facing=west,mode=compare,powered=true]"),
    ]);
    let mut tg = TickGraph::compile(&sim).unwrap();

    // Initially cmp_dir = 7, cmp_thr = 5
    assert_eq!(tg.read_pos(cmp_dir).unwrap(), sim_gate_output(&sim, cmp_dir));
    assert_eq!(tg.read_pos(cmp_thr).unwrap(), sim_gate_output(&sim, cmp_thr));

    // Flip side lever ON -> wire strength at w2 = 14? Wait: lever -> w1 (15) -> w2 (14),
    // so 7 - 14 = 0!
    sim.use_block(side_lever);
    tg.use_block(side_lever).unwrap();
    for t in 1..=10 {
        sim.step();
        tg.step();
        assert_eq!(tg.read_pos(cmp_dir).unwrap(), sim_gate_output(&sim, cmp_dir), "t={t}");
        assert_eq!(tg.read_pos(cmp_thr).unwrap(), sim_gate_output(&sim, cmp_thr), "t={t}");
    }
    assert_eq!(tg.read_pos(cmp_dir), Some(0));
}

/// Stone button + self-oscillating repeater ring clock!
#[test]
fn button_and_oscillator_clock_tick_exact() {
    // 4-repeater ring with a torch inverter + stone button starter + lamp output
    let btn = Pos::new(2, 2, 2);
    let r1 = Pos::new(3, 2, 2);
    let r2 = Pos::new(4, 2, 2);
    let lamp = Pos::new(5, 2, 2);

    // Self-contained repeater+torch clock at z=6..8:
    // torch (3,2,6) -> cr1 (4,2,6) -> wire (5,2,6) -> (5,2,7) -> (5,2,8) -> (4,2,8) -> (3,2,8) -> (2,2,8) -> cr2 (2,2,7, facing=south) -> blk (2,2,6)!
    let blk = Pos::new(2, 2, 6);
    let torch = Pos::new(3, 2, 6);
    let cr1 = Pos::new(4, 2, 6);
    let cw1 = Pos::new(5, 2, 6);
    let cw2 = Pos::new(5, 2, 7);
    let cw3 = Pos::new(5, 2, 8);
    let cw4 = Pos::new(4, 2, 8);
    let cw5 = Pos::new(3, 2, 8);
    let cw6 = Pos::new(2, 2, 8);
    let cr2 = Pos::new(2, 2, 7);
    let enable = Pos::new(2, 2, 5);

    let mut sim = build_sim(&[
        (btn, "minecraft:stone_button[face=floor,facing=east,powered=false]"),
        (r1, "minecraft:repeater[facing=west,delay=2,locked=false,powered=false]"),
        (r2, "minecraft:repeater[facing=west,delay=2,locked=false,powered=false]"),
        (lamp, "minecraft:redstone_lamp[lit=false]"),
        // Clock gated by `enable` wall lever attached to `blk` (starts ON holding torch OFF so circuit starts quiescent)
        (enable, "minecraft:lever[face=wall,facing=north,powered=true]"),
        (blk, "minecraft:stone"),
        (torch, "minecraft:redstone_wall_torch[facing=east,lit=false]"),
        (cr1, "minecraft:repeater[facing=west,delay=2,locked=false,powered=false]"),
        (cw1, "minecraft:redstone_wire[east=none,north=none,power=0,south=side,west=side]"),
        (cw2, "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]"),
        (cw3, "minecraft:redstone_wire[east=none,north=side,power=0,south=none,west=side]"),
        (cw4, "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"),
        (cw5, "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"),
        (cw6, "minecraft:redstone_wire[east=side,north=side,power=0,south=none,west=none]"),
        (cr2, "minecraft:repeater[facing=south,delay=2,locked=false,powered=false]"),
    ]);

    let mut tg = TickGraph::compile(&sim).unwrap();
    let probes = [btn, r1, r2, lamp, torch, cr1, cr2];

    // Press button AND release enable lever to start the internal oscillator!
    sim.use_block(btn);
    sim.use_block(enable);
    tg.use_block(btn).unwrap();
    tg.use_block(enable).unwrap();

    let mut transitions = 0u32;
    let mut prev_cr1 = 0u8;
    for t in 1..=80 {
        sim.step();
        tg.step();
        let v = tg.read_pos(cr1).unwrap();
        if v != prev_cr1 {
            transitions += 1;
            prev_cr1 = v;
        }
        for &p in &probes {
            assert_eq!(
                tg.read_pos(p).unwrap(),
                sim_gate_output(&sim, p),
                "oscillator mismatch at tick {t} pos {p:?}"
            );
        }
    }
    assert!(transitions >= 6, "clock should oscillate cleanly, got {transitions} edges");

    // Verify general stats(), analyze_activity(), optimize_hot_layout(), and sync_to_sim()!
    let base_sim = build_sim(&[
        (btn, "minecraft:stone_button[face=floor,facing=east,powered=false]"),
        (r1, "minecraft:repeater[facing=west,delay=2,locked=false,powered=false]"),
        (r2, "minecraft:repeater[facing=west,delay=2,locked=false,powered=false]"),
        (lamp, "minecraft:redstone_lamp[lit=false]"),
        (enable, "minecraft:lever[face=wall,facing=north,powered=true]"),
        (blk, "minecraft:stone"),
        (torch, "minecraft:redstone_wall_torch[facing=east,lit=false]"),
        (cr1, "minecraft:repeater[facing=west,delay=2,locked=false,powered=false]"),
        (cw1, "minecraft:redstone_wire[east=none,north=none,power=0,south=side,west=side]"),
        (cw2, "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]"),
        (cw3, "minecraft:redstone_wire[east=none,north=side,power=0,south=none,west=side]"),
        (cw4, "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"),
        (cw5, "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"),
        (cw6, "minecraft:redstone_wire[east=side,north=side,power=0,south=none,west=none]"),
        (cr2, "minecraft:repeater[facing=south,delay=2,locked=false,powered=false]"),
    ]);
    let tg0 = TickGraph::compile(&base_sim).unwrap();
    let st = tg0.stats();
    assert!(st.active_gates >= 6);
    let act = tg0.analyze_activity(&[btn, enable], 120).unwrap();
    assert!(act.dominant_clock_period_ticks.is_some());
    assert!(act.unique_gates_toggled >= 5);

    let mut tg_hot = tg0.optimize_hot_layout(&[btn, enable], 60).unwrap();
    tg_hot.use_block(btn).unwrap();
    tg_hot.use_block(enable).unwrap();
    tg_hot.run(80);
    for &p in &probes {
        assert_eq!(tg_hot.read_pos(p).unwrap(), sim_gate_output(&sim, p));
    }
    let mut synced_sim = base_sim;
    let changed = tg_hot.sync_to_sim(&mut synced_sim);
    assert!(changed > 0);
    for &p in &probes {
        assert_eq!(sim_gate_output(&synced_sim, p), sim_gate_output(&sim, p));
    }
}

#[cfg(feature = "gpu")]
#[test]
fn gpu_tick_graph_matches_cpu_and_mc_tick() {
    use mc_tick_jit::GpuTickGraph;

    let lever = Pos::new(2, 2, 2);
    let r1 = Pos::new(3, 2, 2);
    let w1 = Pos::new(4, 2, 2);
    let r2 = Pos::new(5, 2, 2);
    let blk = Pos::new(6, 2, 2);
    let torch = Pos::new(7, 2, 2);
    let r3 = Pos::new(8, 2, 2);
    let btn = Pos::new(2, 2, 6);
    let br1 = Pos::new(3, 2, 6);

    let sim = build_sim(&[
        (lever, "minecraft:lever[face=floor,facing=east,powered=false]"),
        (r1, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]"),
        (w1, "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"),
        (r2, "minecraft:repeater[facing=west,delay=2,locked=false,powered=false]"),
        (blk, "minecraft:stone"),
        (torch, "minecraft:redstone_wall_torch[facing=east,lit=true]"),
        (r3, "minecraft:repeater[facing=west,delay=3,locked=false,powered=true]"),
        (btn, "minecraft:stone_button[face=floor,facing=east,powered=false]"),
        (br1, "minecraft:repeater[facing=west,delay=2,locked=false,powered=false]"),
    ]);

    let tg_base = TickGraph::compile(&sim).unwrap();
    let gpu = GpuTickGraph::compile(tg_base.clone()).unwrap();
    let probes = [r1, r2, torch, r3, btn, br1];

    // Run 4 parallel instances with different tick-0 actions at multiple tick horizons
    // in BOTH DensePacked8 and SparseWorklist GPU modes!
    let actions: [&[Pos]; 4] = [&[], &[lever], &[btn], &[lever, btn]];
    for mode in [
        mc_tick_jit::GpuTickMode::DensePacked8,
        mc_tick_jit::GpuTickMode::SparseWorklist,
    ] {
        for ticks in [1u32, 2, 4, 6, 8, 12, 16, 20, 24, 30] {
            let gpu_out = gpu
                .run_parallel_with_mode(4, &actions, ticks, mode)
                .unwrap();
            let n = gpu.node_count();
            for (inst, &acts) in actions.iter().enumerate() {
                let mut cpu = tg_base.clone();
                for &p in acts {
                    cpu.use_block(p).unwrap();
                }
                cpu.run(u64::from(ticks));
                for &p in &probes {
                    let id = gpu.node_at(p).unwrap() as usize;
                    let g = gpu_out[inst * n + id];
                    let c = cpu.output_of(id as u32);
                    assert_eq!(
                        g, c,
                        "GPU ({mode:?}) vs CPU mismatch inst={inst} ticks={ticks} pos={p:?} (gpu={g}, cpu={c})"
                    );
                }
            }
        }
    }

    // Also verify GPU probed sparse readback + multi-core CPU `run_batch_parallel`!
    let probe_ids: Vec<u32> = probes.iter().map(|&p| gpu.node_at(p).unwrap()).collect();
    let gpu_probed = gpu
        .run_parallel_sparse_probed(4, &actions, &probe_ids, 24)
        .unwrap();
    let cpu_batch = tg_base.run_batch_parallel(&actions, 24).unwrap();
    for inst in 0..4 {
        for (pi, &nid) in probe_ids.iter().enumerate() {
            assert_eq!(
                gpu_probed[inst * probe_ids.len() + pi],
                cpu_batch[inst].output_of(nid),
                "probed GPU vs parallel CPU mismatch inst={inst} probe={pi}"
            );
        }
    }
}

/// Linear repeater-chain collapsing (`DelayChain`) with:
/// - 1-gt short pulse stretching on stage 0,
/// - rapid back-to-back 2-gt clock pulses (multiple edges in flight simultaneously!),
/// - exact `read_pos` for EVERY intermediate collapsed repeater at EVERY single tick,
/// - `optimize_hot_layout()` + `sync_to_sim()` fidelity, and
/// - `GpuTickGraph` (DensePacked8 + SparseWorklist) expansion fidelity.
#[test]
fn delay_chain_pipelined_pulses_and_taps_exact() {
    let lever = Pos::new(2, 2, 2);
    // 7 repeaters in series: R0..R6 (all delay=1 -> 2gt). Lever feeds R0,
    // so R0 stays as pulse-conditioner and R1..R6 collapse into a 6-stage DelayChain!
    let reps = [
        Pos::new(3, 2, 2),
        Pos::new(4, 2, 2),
        Pos::new(5, 2, 2),
        Pos::new(6, 2, 2),
        Pos::new(7, 2, 2),
        Pos::new(8, 2, 2),
        Pos::new(9, 2, 2),
    ];
    let blk = Pos::new(10, 2, 2);
    let torch = Pos::new(11, 2, 2);
    // Torch feeds a second 4-repeater chain T0..T3: because Torch guarantees
    // min pulse >= 2gt, ALL 4 repeaters collapse into a single DelayChain!
    let treps = [
        Pos::new(12, 2, 2),
        Pos::new(13, 2, 2),
        Pos::new(14, 2, 2),
        Pos::new(15, 2, 2),
    ];

    let mut blocks: Vec<(Pos, &str)> = vec![(
        lever,
        "minecraft:lever[face=floor,facing=east,powered=false]",
    )];
    for &p in &reps {
        blocks.push((
            p,
            "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]",
        ));
    }
    blocks.push((blk, "minecraft:stone"));
    blocks.push((torch, "minecraft:redstone_wall_torch[facing=east,lit=true]"));
    for &p in &treps {
        blocks.push((
            p,
            "minecraft:repeater[facing=west,delay=1,locked=false,powered=true]",
        ));
    }

    let mut sim = build_sim(&blocks);
    let tg_base = TickGraph::compile(&sim).unwrap();
    assert!(
        tg_base.folded_chain_count() >= 6,
        "expected >= 6 intermediate repeaters collapsed, got {}",
        tg_base.folded_chain_count()
    );
    let mut tg = tg_base.clone();

    let mut all_probes = Vec::new();
    all_probes.extend_from_slice(&reps);
    all_probes.push(torch);
    all_probes.extend_from_slice(&treps);

    // Feed a nasty sequence: 1-gt pulse (stretched at R0!), then rapid 2-gt clock pulses
    // creating 5+ transitions simultaneously in flight inside both DelayChains!
    let toggle_ticks = [0u64, 1, 4, 6, 8, 10, 12, 16, 17, 20, 22, 26];
    let mut next_toggle = 0usize;

    for t in 0..=60u64 {
        while next_toggle < toggle_ticks.len() && toggle_ticks[next_toggle] == t {
            sim.use_block(lever);
            tg.use_block(lever).unwrap();
            next_toggle += 1;
        }
        for &p in &all_probes {
            assert_eq!(
                tg.read_pos(p).unwrap(),
                sim_gate_output(&sim, p),
                "DelayChain mismatch at tick {t} pos {p:?}"
            );
        }
        if t == 25 {
            // Verify `sync_to_sim()` accurately updates every intermediate collapsed repeater!
            let mut synced = build_sim(&blocks);
            tg.sync_to_sim(&mut synced);
            for &p in &all_probes {
                assert_eq!(
                    sim_gate_output(&synced, p),
                    sim_gate_output(&sim, p),
                    "sync_to_sim DelayTap mismatch at tick {t} pos {p:?}"
                );
            }
        }
        sim.step();
        tg.step();
    }

    // Verify `optimize_hot_layout()` preserves DelayChain + DelayTap exactness!
    let mut tg_hot = tg_base.optimize_hot_layout(&[lever], 30).unwrap();
    let mut sim_hot = build_sim(&blocks);
    sim_hot.use_block(lever);
    tg_hot.use_block(lever).unwrap();
    for t in 1..=30 {
        sim_hot.step();
        tg_hot.step();
        for &p in &all_probes {
            assert_eq!(
                tg_hot.read_pos(p).unwrap(),
                sim_gate_output(&sim_hot, p),
                "L1Hot DelayChain mismatch at tick {t} pos {p:?}"
            );
        }
    }

    // Verify GPU expansion of DelayChain matches CPU & mc-tick 100%!
    #[cfg(feature = "gpu")]
    {
        use mc_tick_jit::{GpuTickGraph, GpuTickMode};
        let gpu = GpuTickGraph::compile(tg_base.clone()).unwrap();
        let tail1 = *reps.last().unwrap();
        let tail2 = *treps.last().unwrap();
        let gpu_probes = [reps[0], tail1, torch, tail2];
        let actions: [&[Pos]; 2] = [&[], &[lever]];
        for mode in [GpuTickMode::DensePacked8, GpuTickMode::SparseWorklist] {
            for ticks in [2u32, 6, 12, 16, 22, 28] {
                let gpu_out = gpu
                    .run_parallel_with_mode(2, &actions, ticks, mode)
                    .unwrap();
                let n = gpu.node_count();
                for (inst, &acts) in actions.iter().enumerate() {
                    let mut cpu = tg_base.clone();
                    for &p in acts {
                        cpu.use_block(p).unwrap();
                    }
                    cpu.run(u64::from(ticks));
                    for &p in &gpu_probes {
                        let id = gpu.node_at(p).unwrap() as usize;
                        assert_eq!(
                            gpu_out[inst * n + id],
                            cpu.output_of(id as u32),
                            "GPU DelayChain ({mode:?}) mismatch inst={inst} t={ticks} pos={p:?}"
                        );
                    }
                }
            }
        }
    }
}

/// Polarity-aware `DelayChain` collapsing mixed `Torch -> Torch -> Torch -> Repeater -> Repeater`
/// chains with alternating inversions, rapid pulses, intermediate tap reads, and GPU expansion.
#[test]
fn polarity_delay_chain_torch_and_repeater_exact() {
    let lever = Pos::new(2, 2, 2);
    // Lever -> R0(d=4) -> blk1 -> T0 -> blk2 -> T1 -> blk3 -> T2 -> R1(d=2) -> R2(d=2)
    // Because R0 has delay=4 >= 4, R0 safely feeds T0 -> T1 -> T2 -> R1 -> R2!
    let r0 = Pos::new(3, 2, 2);
    let b1 = Pos::new(4, 2, 2);
    let t0 = Pos::new(5, 2, 2);
    let w1 = Pos::new(6, 2, 2);
    let b2 = Pos::new(7, 2, 2);
    let t1 = Pos::new(8, 2, 2);
    let w2 = Pos::new(9, 2, 2);
    let b3 = Pos::new(10, 2, 2);
    let t2 = Pos::new(11, 2, 2);
    let r1 = Pos::new(12, 2, 2);
    let r2 = Pos::new(13, 2, 2);

    let blocks: Vec<(Pos, &str)> = vec![
        (lever, "minecraft:lever[face=floor,facing=east,powered=false]"),
        (r0, "minecraft:repeater[facing=west,delay=2,locked=false,powered=false]"),
        (b1, "minecraft:stone"),
        (t0, "minecraft:redstone_wall_torch[facing=east,lit=true]"),
        (w1, "minecraft:redstone_wire[east=side,north=none,power=15,south=none,west=side]"),
        (b2, "minecraft:stone"),
        (t1, "minecraft:redstone_wall_torch[facing=east,lit=false]"),
        (w2, "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"),
        (b3, "minecraft:stone"),
        (t2, "minecraft:redstone_wall_torch[facing=east,lit=true]"),
        (r1, "minecraft:repeater[facing=west,delay=1,locked=false,powered=true]"),
        (r2, "minecraft:repeater[facing=west,delay=1,locked=false,powered=true]"),
    ];

    let mut sim = build_sim(&blocks);
    let tg_base = TickGraph::compile(&sim).unwrap();
    assert!(
        tg_base.folded_chain_count() >= 3,
        "expected >= 3 collapsed stages in Torch+Repeater chain, got {}",
        tg_base.folded_chain_count()
    );
    let mut tg = tg_base.clone();
    let probes = [r0, t0, t1, t2, r1, r2];
    let toggle_ticks = [0u64, 4, 8, 10, 16, 20, 26];
    let mut next_toggle = 0usize;

    for t in 0..=60u64 {
        while next_toggle < toggle_ticks.len() && toggle_ticks[next_toggle] == t {
            sim.use_block(lever);
            tg.use_block(lever).unwrap();
            next_toggle += 1;
        }
        for &p in &probes {
            assert_eq!(
                tg.read_pos(p).unwrap(),
                sim_gate_output(&sim, p),
                "polarity DelayChain mismatch at tick {t} pos {p:?}"
            );
        }
        if t == 22 {
            let mut synced = build_sim(&blocks);
            tg.sync_to_sim(&mut synced);
            for &p in &probes {
                assert_eq!(
                    sim_gate_output(&synced, p),
                    sim_gate_output(&sim, p),
                    "sync_to_sim polarity tap mismatch at tick {t} pos {p:?}"
                );
            }
        }
        sim.step();
        tg.step();
    }

    #[cfg(feature = "gpu")]
    {
        use mc_tick_jit::{GpuTickGraph, GpuTickMode};
        let gpu = GpuTickGraph::compile(tg_base.clone()).unwrap();
        let actions: [&[Pos]; 2] = [&[], &[lever]];
        for mode in [GpuTickMode::DensePacked8, GpuTickMode::SparseWorklist] {
            for ticks in [4u32, 8, 12, 16, 20] {
                let gpu_out = gpu
                    .run_parallel_with_mode(2, &actions, ticks, mode)
                    .unwrap();
                let n = gpu.node_count();
                for (inst, &acts) in actions.iter().enumerate() {
                    let mut cpu = tg_base.clone();
                    for &p in acts {
                        cpu.use_block(p).unwrap();
                    }
                    cpu.run(u64::from(ticks));
                    let id = gpu.node_at(r2).unwrap() as usize;
                    assert_eq!(
                        gpu_out[inst * n + id],
                        cpu.output_of(id as u32),
                        "GPU polarity DelayChain ({mode:?}) mismatch inst={inst} t={ticks}"
                    );
                }
            }
        }
    }
}

/// 16-bit parallel repeater-lock register testing Auto-SLP 128-bit NEON/SSE2 LockBank
/// vectorization across lock, hold-while-locked, unlock-with-partial-diff, and L1Hot!
#[test]
fn simd_lock_bank_16bit_register_exact() {
    // 16 data levers at z=2, x=1..=16 feeding 16 lockable repeaters at z=3, x=1..=16,
    // all side-locked via a shared clock/enable repeater chain or wire!
    // Use a 16-bit wide layout spaced every 2 blocks on x (x = 2, 4, ..., 32) so
    // adjacent lanes don't cross-couple, with a shared lock wire along z=5 feeding
    // 16 side-lock repeaters (which CSE collapses into ONE canonical lock driver
    // feeding all 16 lockable repeaters -> 1 contiguous 16-lane SIMD LockBank!).
    let bounds = Bounds::new(Pos::new(0, 0, 0), Pos::new(40, 8, 12));
    let mut sim = Simulation::new(bounds);
    let stone = sim.registry_mut().intern("minecraft:smooth_stone").unwrap();
    let mut placed: Vec<(Pos, StateId)> = Vec::new();
    for x in 1..=38 {
        for z in 1..=10 {
            placed.push((Pos::new(x, 1, z), stone));
        }
    }
    let mut data_levers = Vec::new();
    let mut latches = Vec::new();
    let lock_lever = Pos::new(1, 2, 6);
    placed.push((
        lock_lever,
        sim.registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap(),
    ));
    let wire_ew = sim
        .registry_mut()
        .intern("minecraft:redstone_wire[east=side,north=side,power=0,south=none,west=side]")
        .unwrap();
    let rep_south = sim
        .registry_mut()
        .intern("minecraft:repeater[facing=north,delay=1,locked=false,powered=false]")
        .unwrap();
    let rep_west_lock = sim
        .registry_mut()
        .intern("minecraft:repeater[facing=west,delay=1,locked=false,powered=false]")
        .unwrap();
    let rep_north = sim
        .registry_mut()
        .intern("minecraft:repeater[facing=south,delay=1,locked=false,powered=false]")
        .unwrap();
    let lever_south = sim
        .registry_mut()
        .intern("minecraft:lever[face=floor,facing=south,powered=false]")
        .unwrap();

    // Put 8 lanes in the first 12 blocks (within dust range 15 from lock_lever)
    // and 8 more lanes stacked at y=4 (fed by the same lock_lever? Keep all 16 on
    // 2 layers y=2 and y=5 with a common lock repeater at x=2,z=6!).
    // Even simpler: 16 lanes on y=2 using 1 lock_repeater at (2,2,6) -> wire (3..=17, 2, 6)
    // Wait: dust reaches 14 blocks! So x=2..=14 (13 blocks) can hold 6 lanes on y=2,
    // and we can put 4 lanes each on z=4 (north) and z=8 (south) -> 16 lanes total within range!
    // Simplest clean 16-lane geometry: lock_lever at (10,2,6) -> wire (2..=18, 2, 6) (max dist 8 <= 14!)
    // feeding side-lock repeaters pointing north at z=5 (x=2,4,6,8,10,12,14,16 -> 8 lanes)
    // and pointing south at z=7 (x=2,4,6,8,10,12,14,16 -> 8 lanes) — ALL 16 side-lock repeaters
    // are CSE-identical (same input = lock_lever, same delay=1, same init=0) so CSE merges all 16
    // into ONE single canonical lock driver feeding all 16 latch repeaters!
    placed.retain(|&(p, _)| p != lock_lever);
    let lock_lever = Pos::new(10, 2, 6);
    placed.push((lock_lever, lever_south));
    for x in 2..=18 {
        if x != 10 {
            placed.push((Pos::new(x, 2, 6), wire_ew));
        }
    }
    let rep_east_lock = sim
        .registry_mut()
        .intern("minecraft:repeater[facing=east,delay=1,locked=false,powered=false]")
        .unwrap();
    for lane in 0..8 {
        let x = 2 + lane * 2;
        // North side: lock driver at (x,2,5) facing south (outputs north into (x,2,4))
        placed.push((Pos::new(x, 2, 5), rep_north));
        // Latch at (x,2,4) facing west (input west at x-1, side-locked from south at z=5!)
        let latch_n = Pos::new(x, 2, 4);
        placed.push((latch_n, rep_west_lock));
        let data_n = Pos::new(x - 1, 2, 4);
        placed.push((data_n, lever_south));
        data_levers.push(data_n);
        latches.push(latch_n);

        // South side: lock driver at (x,2,7) facing north (outputs south into (x,2,8))
        placed.push((Pos::new(x, 2, 7), rep_south));
        // Latch at (x,2,8) facing east (input east at x+1, side-locked from north at z=7!)
        let latch_s = Pos::new(x, 2, 8);
        placed.push((latch_s, rep_east_lock));
        let data_s = Pos::new(x + 1, 2, 8);
        placed.push((data_s, lever_south));
        data_levers.push(data_s);
        latches.push(latch_s);
    }

    intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
    }
    for (pos, id) in placed {
        sim.place_block(pos, id);
    }
    sim.run_until_quiescent(100);
    assert!(sim.is_quiescent());

    let tg_base = TickGraph::compile(&sim).unwrap();
    let st = tg_base.stats();
    assert!(
        st.simd_lock_banks >= 1 && st.simd_lock_lanes == 16,
        "expected 16-lane Auto-SLP SIMD LockBank, got banks={} lanes={}",
        st.simd_lock_banks,
        st.simd_lock_lanes
    );

    let mut tg = tg_base.clone();
    // Phase 1: write alternating pattern 0xAAAA into all 16 latches
    for (i, &lv) in data_levers.iter().enumerate() {
        if i % 2 == 0 {
            sim.use_block(lv);
            tg.use_block(lv).unwrap();
        }
    }
    for t in 1..=6 {
        sim.step();
        tg.step();
        for &p in &latches {
            assert_eq!(tg.read_pos(p).unwrap(), sim_gate_output(&sim, p), "p1 t={t} {p:?}");
        }
    }
    // Phase 2: lock all 16 latches via SIMD LockBank broadcast!
    sim.use_block(lock_lever);
    tg.use_block(lock_lever).unwrap();
    for t in 7..=12 {
        sim.step();
        tg.step();
        for &p in &latches {
            assert_eq!(tg.read_pos(p).unwrap(), sim_gate_output(&sim, p), "p2 t={t} {p:?}");
        }
    }
    // Phase 3: invert all 16 data levers while locked — all 16 MUST hold!
    for &lv in &data_levers {
        sim.use_block(lv);
        tg.use_block(lv).unwrap();
    }
    for t in 13..=18 {
        sim.step();
        tg.step();
        for &p in &latches {
            assert_eq!(tg.read_pos(p).unwrap(), sim_gate_output(&sim, p), "p3 t={t} {p:?}");
        }
    }
    // Phase 4: unlock via SIMD LockBank — all 16 MUST flip to 0x5555!
    sim.use_block(lock_lever);
    tg.use_block(lock_lever).unwrap();
    for t in 19..=28 {
        sim.step();
        tg.step();
        for &p in &latches {
            assert_eq!(tg.read_pos(p).unwrap(), sim_gate_output(&sim, p), "p4 t={t} {p:?}");
        }
    }
    for (i, &p) in latches.iter().enumerate() {
        let want = if i % 2 == 0 { 0 } else { 15 };
        assert_eq!(tg.read_pos(p).unwrap(), want, "final lane {i}");
    }

    // Also verify NativeTickGraph (Cranelift JIT) on this 16-bit SIMD LockBank register!
    #[cfg(feature = "native")]
    {
        let mut nj = tg_base.compile_native(64).unwrap();
        let mut ref_tg = tg_base.clone();
        for (i, &lv) in data_levers.iter().enumerate() {
            if i % 2 == 0 {
                ref_tg.use_block(lv).unwrap();
                nj.use_block(lv).unwrap();
            }
        }
        for t in 1..=6 {
            ref_tg.step();
            nj.step();
            for &p in &latches {
                assert_eq!(nj.read_pos(p), ref_tg.read_pos(p), "native lock p1 t={t}");
            }
        }
        ref_tg.use_block(lock_lever).unwrap();
        nj.use_block(lock_lever).unwrap();
        for t in 7..=12 {
            ref_tg.step();
            nj.step();
            for &p in &latches {
                assert_eq!(nj.read_pos(p), ref_tg.read_pos(p), "native lock p2 t={t}");
            }
        }
        for &lv in &data_levers {
            ref_tg.use_block(lv).unwrap();
            nj.use_block(lv).unwrap();
        }
        for t in 13..=18 {
            ref_tg.step();
            nj.step();
            for &p in &latches {
                assert_eq!(nj.read_pos(p), ref_tg.read_pos(p), "native lock p3 t={t}");
            }
        }
        ref_tg.use_block(lock_lever).unwrap();
        nj.use_block(lock_lever).unwrap();
        for t in 19..=28 {
            ref_tg.step();
            nj.step();
            for &p in &latches {
                assert_eq!(nj.read_pos(p), ref_tg.read_pos(p), "native lock p4 t={t}");
            }
        }
    }
}

/// Cranelift `NativeTickGraph` tick-for-tick exactness across oscillator, button,
/// lamp, comparator subtract, and cold-fallback boundary (`max_jit_nodes = 3` vs full).
#[cfg(feature = "native")]
#[test]
fn native_tick_graph_cranelift_jit_exact() {
    let btn = Pos::new(2, 2, 2);
    let r1 = Pos::new(3, 2, 2);
    let r2 = Pos::new(4, 2, 2);
    let lamp = Pos::new(5, 2, 2);
    let blk = Pos::new(2, 2, 6);
    let torch = Pos::new(3, 2, 6);
    let cr1 = Pos::new(4, 2, 6);
    let cw1 = Pos::new(5, 2, 6);
    let cw2 = Pos::new(5, 2, 7);
    let cw3 = Pos::new(5, 2, 8);
    let cw4 = Pos::new(4, 2, 8);
    let cw5 = Pos::new(3, 2, 8);
    let cw6 = Pos::new(2, 2, 8);
    let cr2 = Pos::new(2, 2, 7);
    let enable = Pos::new(2, 2, 5);
    let comp = Pos::new(10, 2, 4);
    let cmp_sub = Pos::new(11, 2, 4);
    let side_lv = Pos::new(11, 2, 6);
    let sw1 = Pos::new(11, 2, 5);

    let blocks = [
        (btn, "minecraft:stone_button[face=floor,facing=east,powered=false]"),
        (r1, "minecraft:repeater[facing=west,delay=2,locked=false,powered=false]"),
        (r2, "minecraft:repeater[facing=west,delay=2,locked=false,powered=false]"),
        (lamp, "minecraft:redstone_lamp[lit=false]"),
        (enable, "minecraft:lever[face=wall,facing=north,powered=true]"),
        (blk, "minecraft:stone"),
        (torch, "minecraft:redstone_wall_torch[facing=east,lit=false]"),
        (cr1, "minecraft:repeater[facing=west,delay=2,locked=false,powered=false]"),
        (cw1, "minecraft:redstone_wire[east=none,north=none,power=0,south=side,west=side]"),
        (cw2, "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]"),
        (cw3, "minecraft:redstone_wire[east=none,north=side,power=0,south=none,west=side]"),
        (cw4, "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"),
        (cw5, "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"),
        (cw6, "minecraft:redstone_wire[east=side,north=side,power=0,south=none,west=none]"),
        (cr2, "minecraft:repeater[facing=south,delay=2,locked=false,powered=false]"),
        (comp, "minecraft:composter[level=6]"),
        (cmp_sub, "minecraft:comparator[facing=west,mode=subtract,powered=true]"),
        (side_lv, "minecraft:lever[face=floor,facing=north,powered=false]"),
        (sw1, "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]"),
    ];

    let sim0 = build_sim(&blocks);
    let tg0 = TickGraph::compile(&sim0).unwrap();
    let probes = [btn, r1, r2, lamp, torch, cr1, cr2, cmp_sub];

    // Test both partial JIT (hot+cold boundary!) and full JIT!
    for max_jit in [3usize, 1024usize] {
        let mut sim = build_sim(&blocks);
        let mut nj = tg0.compile_native(max_jit).unwrap();
        assert!(nj.code_bytes() > 0);

        sim.use_block(btn);
        sim.use_block(enable);
        nj.use_block(btn).unwrap();
        nj.use_block(enable).unwrap();

        for t in 1..=80 {
            if t == 25 {
                sim.use_block(side_lv);
                nj.use_block(side_lv).unwrap();
            }
            sim.step();
            nj.step();
            for &p in &probes {
                assert_eq!(
                    nj.read_pos(p).unwrap(),
                    sim_gate_output(&sim, p),
                    "NativeTickGraph(max_jit={max_jit}) mismatch at t={t} pos={p:?}"
                );
            }
        }
        // Verify `sync_to_sim()` from NativeTickGraph!
        let mut synced = build_sim(&blocks);
        nj.sync_to_sim(&mut synced);
        for &p in &probes {
            assert_eq!(sim_gate_output(&synced, p), sim_gate_output(&sim, p));
        }
    }
}
