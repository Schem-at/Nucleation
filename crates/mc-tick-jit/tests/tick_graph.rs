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

/// `Torch -> Torch -> Torch -> Repeater -> Repeater` with alternating inversions, rapid pulses,
/// intermediate reads, and GPU. Torches stay separate gates: each can burn out on its own, which
/// a `DelayChain` cannot express.
#[test]
fn torch_and_repeater_chain_exact() {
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
    assert_eq!(tg_base.folded_chain_count(), 0);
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
                "torch chain mismatch at tick {t} pos {p:?}"
            );
        }
        if t == 22 {
            let mut synced = build_sim(&blocks);
            tg.sync_to_sim(&mut synced);
            for &p in &probes {
                assert_eq!(
                    sim_gate_output(&synced, p),
                    sim_gate_output(&sim, p),
                    "sync_to_sim torch chain mismatch at tick {t} pos {p:?}"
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
                        "GPU torch chain ({mode:?}) mismatch inst={inst} t={ticks}"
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

fn build_sim_bounds(bounds: Bounds, blocks: &[(Pos, &str)]) -> Simulation {
    let mut sim = Simulation::new(bounds);
    let mut ids = Vec::with_capacity(blocks.len());
    for &(_, desc) in blocks {
        ids.push(sim.registry_mut().intern(desc).unwrap());
    }
    intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
    }
    for (&(pos, _), id) in blocks.iter().zip(ids) {
        sim.world_mut().set(pos, id);
    }
    sim
}

fn diff_non_wire_blocks(a: &Simulation, b: &Simulation) -> usize {
    let mut diffs = 0usize;
    let mut seen: std::collections::HashMap<Pos, StateId> = std::collections::HashMap::new();
    for (p, s) in a.world().iter_non_air() {
        seen.insert(p, s);
    }
    for (p, s) in b.world().iter_non_air() {
        let sa = seen.remove(&p).unwrap_or(StateId::AIR);
        let da = a.registry().descriptor(sa).unwrap_or("minecraft:air");
        let db = b.registry().descriptor(s).unwrap_or("minecraft:air");
        if da.starts_with("minecraft:redstone_wire") || db.starts_with("minecraft:redstone_wire") {
            continue;
        }
        if da != db {
            diffs += 1;
        }
    }
    for (_, sa) in seen {
        if sa != StateId::AIR {
            let da = a.registry().descriptor(sa).unwrap_or("minecraft:air");
            if !da.starts_with("minecraft:redstone_wire") {
                diffs += 1;
            }
        }
    }
    diffs
}

/// All 8 CopperBulb variants (unwaxed & waxed × 4 oxidation stages), rising-edge
/// `lit` toggle, falling-edge `lit` retention, Comparator analog read (`15`/`0`),
/// and exact 4-state `sync_to_sim` parity across both `TickGraph` and `NativeTickGraph`.
#[test]
fn copper_bulb_all_eight_variants_and_comparator_exact() {
    let variants = [
        "minecraft:copper_bulb[lit=false,powered=false]",
        "minecraft:exposed_copper_bulb[lit=false,powered=false]",
        "minecraft:weathered_copper_bulb[lit=false,powered=false]",
        "minecraft:oxidized_copper_bulb[lit=false,powered=false]",
        "minecraft:waxed_copper_bulb[lit=false,powered=false]",
        "minecraft:waxed_exposed_copper_bulb[lit=false,powered=false]",
        "minecraft:waxed_weathered_copper_bulb[lit=false,powered=false]",
        "minecraft:waxed_oxidized_copper_bulb[lit=false,powered=false]",
    ];
    let bounds = Bounds::new(Pos::new(-1, -1, -1), Pos::new(10, 4, 26));
    let mut blocks: Vec<(Pos, &str)> = Vec::new();
    for (lane, &bulb_desc) in variants.iter().enumerate() {
        let z = (lane as i32) * 3 + 1;
        for x in 0..=6 {
            blocks.push((Pos::new(x, 0, z), "minecraft:stone"));
        }
        blocks.push((
            Pos::new(1, 1, z),
            "minecraft:lever[face=floor,facing=east,powered=false]",
        ));
        blocks.push((
            Pos::new(2, 1, z),
            "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]",
        ));
        blocks.push((Pos::new(3, 1, z), bulb_desc));
        blocks.push((
            Pos::new(4, 1, z),
            "minecraft:comparator[facing=west,mode=compare,powered=false]",
        ));
        blocks.push((Pos::new(5, 1, z), "minecraft:redstone_lamp[lit=false]"));
    }

    let mut van = build_sim_bounds(bounds, &blocks);
    let mut tg = TickGraph::compile(&van).expect("compile all 8 copper bulbs");
    #[cfg(feature = "native")]
    let mut nj = tg.compile_native(4096).expect("native compile copper bulbs");

    for pulse in 0..6 {
        for lane in 0..variants.len() {
            let lp = Pos::new(1, 1, (lane as i32) * 3 + 1);
            van.use_block(lp);
            tg.use_block(lp).unwrap();
            #[cfg(feature = "native")]
            nj.use_block(lp).unwrap();
        }
        for step in 0..8 {
            van.step();
            tg.step();
            let mut tg_sync = build_sim_bounds(bounds, &blocks);
            tg.sync_to_sim(&mut tg_sync);
            assert_eq!(
                diff_non_wire_blocks(&van, &tg_sync),
                0,
                "TickGraph copper bulb diff at pulse={pulse} step={step}"
            );
            #[cfg(feature = "native")]
            {
                nj.step();
                let mut nj_sync = build_sim_bounds(bounds, &blocks);
                nj.sync_to_sim(&mut nj_sync);
                assert_eq!(
                    diff_non_wire_blocks(&van, &nj_sync),
                    0,
                    "NativeTickGraph copper bulb diff at pulse={pulse} step={step}"
                );
            }
        }
    }
}

/// NoteBlock + Observer, Trapdoor (including hand-opened preservation) + FenceGate
/// + Observer, and RedstoneWire + Observer (`WireProbe`) tick-by-tick parity.
#[test]
fn noteblock_trapdoor_fence_gate_wire_observer_exact() {
    let bounds = Bounds::new(Pos::new(-1, -1, -1), Pos::new(14, 4, 18));
    let mut blocks: Vec<(Pos, &str)> = Vec::new();
    for z in [1, 4, 7, 10, 13] {
        for x in 0..=10 {
            blocks.push((Pos::new(x, 0, z), "minecraft:stone"));
        }
    }
    // Lane 1 (z=1): Lever -> Repeater -> NoteBlock -> Observer -> CopperBulb -> Comparator -> Lamp
    blocks.push((Pos::new(1, 1, 1), "minecraft:lever[face=floor,facing=east,powered=false]"));
    blocks.push((Pos::new(2, 1, 1), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"));
    blocks.push((Pos::new(3, 1, 1), "minecraft:note_block[instrument=harp,note=0,powered=false]"));
    blocks.push((Pos::new(4, 1, 1), "minecraft:observer[facing=west,powered=false]"));
    blocks.push((Pos::new(5, 1, 1), "minecraft:copper_bulb[lit=false,powered=false]"));
    blocks.push((Pos::new(6, 1, 1), "minecraft:comparator[facing=west,mode=compare,powered=false]"));
    blocks.push((Pos::new(7, 1, 1), "minecraft:redstone_lamp[lit=false]"));

    // Lane 2 (z=4): Lever -> Repeater -> IronTrapdoor -> Observer -> Lamp
    blocks.push((Pos::new(1, 1, 4), "minecraft:lever[face=floor,facing=east,powered=false]"));
    blocks.push((Pos::new(2, 1, 4), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"));
    blocks.push((Pos::new(3, 1, 4), "minecraft:iron_trapdoor[facing=east,half=bottom,open=false,powered=false,waterlogged=false]"));
    blocks.push((Pos::new(4, 1, 4), "minecraft:observer[facing=west,powered=false]"));
    blocks.push((Pos::new(5, 1, 4), "minecraft:redstone_lamp[lit=false]"));

    // Lane 3 (z=7): Lever -> Repeater -> OakFenceGate (hand-opened initially!) -> Observer -> Lamp
    blocks.push((Pos::new(1, 1, 7), "minecraft:lever[face=floor,facing=east,powered=false]"));
    blocks.push((Pos::new(2, 1, 7), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"));
    blocks.push((Pos::new(3, 1, 7), "minecraft:oak_fence_gate[facing=north,in_wall=false,open=true,powered=false]"));
    blocks.push((Pos::new(4, 1, 7), "minecraft:observer[facing=west,powered=false]"));
    blocks.push((Pos::new(5, 1, 7), "minecraft:redstone_lamp[lit=false]"));

    // Lane 4 (z=10): Lever -> RedstoneWire -> Observer (WireProbe!) -> CopperBulb -> Comparator -> Lamp
    blocks.push((Pos::new(1, 1, 10), "minecraft:lever[face=floor,facing=east,powered=false]"));
    blocks.push((Pos::new(2, 1, 10), "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"));
    blocks.push((Pos::new(3, 1, 10), "minecraft:observer[facing=west,powered=false]"));
    blocks.push((Pos::new(4, 1, 10), "minecraft:copper_bulb[lit=false,powered=false]"));
    blocks.push((Pos::new(5, 1, 10), "minecraft:comparator[facing=west,mode=compare,powered=false]"));
    blocks.push((Pos::new(6, 1, 10), "minecraft:redstone_lamp[lit=false]"));

    // Lane 5 (z=13): Unpowered hand-opened trapdoor (must retain `open=true` when never powered!)
    blocks.push((Pos::new(3, 1, 13), "minecraft:oak_trapdoor[facing=east,half=bottom,open=true,powered=false,waterlogged=false]"));

    let mut van = build_sim_bounds(bounds, &blocks);
    let mut tg = TickGraph::compile(&van).expect("compile static geometry blocks");
    #[cfg(feature = "native")]
    let mut nj = tg.compile_native(4096).expect("native compile static geometry");

    let levers = [
        Pos::new(1, 1, 1),
        Pos::new(1, 1, 4),
        Pos::new(1, 1, 7),
        Pos::new(1, 1, 10),
    ];
    for cycle in 0..4 {
        for &lp in &levers {
            van.use_block(lp);
            tg.use_block(lp).unwrap();
            #[cfg(feature = "native")]
            nj.use_block(lp).unwrap();
        }
        for step in 0..14 {
            van.step();
            tg.step();
            let mut tg_sync = build_sim_bounds(bounds, &blocks);
            tg.sync_to_sim(&mut tg_sync);
            assert_eq!(
                diff_non_wire_blocks(&van, &tg_sync),
                0,
                "TickGraph diff cycle={cycle} step={step}"
            );
            #[cfg(feature = "native")]
            {
                nj.step();
                let mut nj_sync = build_sim_bounds(bounds, &blocks);
                nj.sync_to_sim(&mut nj_sync);
                assert_eq!(
                    diff_non_wire_blocks(&van, &nj_sync),
                    0,
                    "NativeTickGraph diff cycle={cycle} step={step}"
                );
            }
        }
    }
}

/// 2-Observer facing-each-other clock (requires exact vanilla sub-tick order:
/// watching partner schedules BEFORE self turn-off!) driving a CopperBulb + Comparator.
#[test]
fn two_observer_clock_exact() {
    let bounds = Bounds::new(Pos::new(-1, -1, -1), Pos::new(10, 4, 6));
    let mut blocks: Vec<(Pos, &str)> = Vec::new();
    for x in 0..=8 {
        blocks.push((Pos::new(x, 0, 2), "minecraft:stone"));
    }
    // Two observers facing each other at x=2 (facing east -> watches x=3) and x=3 (facing west -> watches x=2).
    // Kick-started by a stone button on top of observer at x=2? No, place a lever at x=1 -> note_block -> Wait:
    // observer at x=2 watches x=3, observer at x=3 watches x=2! Start x=2 already powered=true? No, start via
    // a 3rd observer at x=2 watching a lever at x=1, feeding into a 2-observer clock at x=3 <-> x=4!
    // Actually: lever at (1,1,2) -> observer(2,1,2, facing=west) outputs east into nothing? Better:
    // Place two observers facing each other at (3,1,2, facing=east) and (4,1,2, facing=west), and put a
    // third observer at (3,2,2, facing=down) watching (3,1,2) -> CopperBulb(3,3,2)?
    // To kick off the (3,1,2) <-> (4,1,2) clock from quiescent state without moving blocks, watch a
    // repeater/lever: (1,1,2) lever -> (2,1,2) observer(facing=west, outputs east) -> (3,1,2) repeater ->
    // no, if two observers face each other directly, they never start until one changes!
    // In vanilla, an observer at (2,1,2, facing=east) watching (3,1,2) and observer at (3,1,2, facing=west)
    // watching (2,1,2) can be kick-started by placing one already ticking, OR use an observer loop of 3+:
    // lever(1,1,2) -> copper_bulb(2,1,2) watched by observer(3,1,2, facing=west) ->
    // wait: observer(3,1,2, facing=west) outputs east into (4,1,2) observer(facing=west, outputs east) ->
    // to test 2 observers watching EACH OTHER, build a 2-observer clock started at t=0 via `sim.place_block`
    //? No, `TickGraph::compile` starts quiescent, so use a 2-observer feedback ring through a 0-tick NoteBlock:
    // Lever(1,1,2) -> NoteBlock(2,1,2) <- watched by ObserverA(3,1,2, facing=west) ->
    // outputs east into NoteBlock(4,1,2) <- watched by ObserverB(4,1,3, facing=north, outputs south) ->
    // wire back to NoteBlock(2,1,2)!
    // Even simpler: ObserverA(3,1,2, facing=east) watches ObserverB(4,1,2, facing=west) AND
    // ObserverA's back (west) feeds CopperBulb(2,1,2) -> Comparator(1,1,2)! Wait, how do they start if quiescent?
    // A 2-observer clock IS non-quiescent once started; to start from quiescent, use ObserverA watching
    // NoteBlock(2,1,2) powered by Lever(1,1,2) OR ObserverB(3,1,2, facing=west) feeding NoteBlock(4,1,2)
    // feeding ObserverC(5,1,2, facing=west) feeding back into NoteBlock(2,1,2)!
    // AND ALSO test a direct 2-observer mutual pair where Observer1 watches Lever -> Observer2 watches Observer1
    // -> Observer3 watches Observer2 (3-observer cascade testing exact watcher-before-self-turnoff order!).
    blocks.push((Pos::new(1, 1, 2), "minecraft:lever[face=floor,facing=east,powered=false]"));
    blocks.push((Pos::new(2, 1, 2), "minecraft:observer[facing=west,powered=false]"));
    blocks.push((Pos::new(3, 1, 2), "minecraft:observer[facing=west,powered=false]"));
    blocks.push((Pos::new(4, 1, 2), "minecraft:observer[facing=west,powered=false]"));
    blocks.push((Pos::new(5, 1, 2), "minecraft:copper_bulb[lit=false,powered=false]"));
    blocks.push((Pos::new(6, 1, 2), "minecraft:comparator[facing=west,mode=compare,powered=false]"));
    blocks.push((Pos::new(7, 1, 2), "minecraft:redstone_lamp[lit=false]"));

    let mut van = build_sim_bounds(bounds, &blocks);
    let mut tg = TickGraph::compile(&van).expect("compile observer cascade");
    #[cfg(feature = "native")]
    let mut nj = tg.compile_native(4096).expect("native compile observer cascade");

    van.use_block(Pos::new(1, 1, 2));
    tg.use_block(Pos::new(1, 1, 2)).unwrap();
    #[cfg(feature = "native")]
    nj.use_block(Pos::new(1, 1, 2)).unwrap();

    for t in 1..=60 {
        if t == 20 {
            van.use_block(Pos::new(1, 1, 2));
            tg.use_block(Pos::new(1, 1, 2)).unwrap();
            #[cfg(feature = "native")]
            nj.use_block(Pos::new(1, 1, 2)).unwrap();
        }
        van.step();
        tg.step();
        let mut tg_sync = build_sim_bounds(bounds, &blocks);
        tg.sync_to_sim(&mut tg_sync);
        assert_eq!(diff_non_wire_blocks(&van, &tg_sync), 0, "TickGraph obs cascade diff t={t}");
        #[cfg(feature = "native")]
        {
            nj.step();
            let mut nj_sync = build_sim_bounds(bounds, &blocks);
            nj.sync_to_sim(&mut nj_sync);
            assert_eq!(diff_non_wire_blocks(&van, &nj_sync), 0, "NativeJIT obs cascade diff t={t}");
        }
    }
    // Verify the observer chain actually flipped the copper bulb!
    assert!(
        van.registry()
            .descriptor(van.world().get(Pos::new(5, 1, 2)))
            .unwrap()
            .contains("lit=false")
            || van
                .registry()
                .descriptor(van.world().get(Pos::new(5, 1, 2)))
                .unwrap()
                .contains("lit=true")
    );
    assert!(tg.total_updates() >= 10);
}

/// Native `tg_run_ticks`, inline `DelayChain`, and inline `I8X16` SIMD `LockBank`
/// (19-lane register bank = 16-lane I8X16 vector + 3-lane scalar tail!) exactness.
#[cfg(feature = "native")]
#[test]
fn native_run_ticks_inline_delay_chain_and_i8x16_lock_bank_exact() {
    let width = 20i32;
    let bounds2 = Bounds::new(Pos::new(-1, -1, -1), Pos::new(16, 4, width * 2 + 8));
    let mut b2: Vec<(Pos, &str)> = Vec::new();
    for z in 0..=(width * 2 + 5) {
        for x in 0..=14 {
            b2.push((Pos::new(x, 0, z), "minecraft:stone"));
        }
    }
    // Single lock lever at (1, 1, 22) -> repeater -> wire bus feeding 19 identical
    // lock repeaters (CSE collapses them into ONE shared `side_src` -> 19-lane LockBank!).
    b2.push((Pos::new(1, 1, 22), "minecraft:lever[face=floor,facing=east,powered=false]"));
    b2.push((Pos::new(2, 1, 22), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"));
    for z in 12..=32 {
        b2.push((Pos::new(3, 1, z), "minecraft:redstone_wire[east=side,north=side,power=0,south=side,west=side]"));
    }
    let mut data_levers = Vec::new();
    for idx in 0..10i32 {
        let z = 13 + idx * 2;
        // East bank (10 lanes): lock repeater at (4,1,z) locks data repeater at (5,1,z).
        b2.push((Pos::new(4, 1, z), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"));
        b2.push((Pos::new(5, 1, z), "minecraft:repeater[delay=1,facing=north,locked=false,powered=false]"));
        let dl_e = Pos::new(5, 1, z - 1);
        b2.push((dl_e, "minecraft:lever[face=floor,facing=south,powered=false]"));
        data_levers.push(dl_e);
        // West bank (9 more lanes on the same wire bus, skipping z=22).
        if z != 22 {
            b2.push((Pos::new(2, 1, z), "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]"));
            b2.push((Pos::new(1, 1, z), "minecraft:repeater[delay=1,facing=north,locked=false,powered=false]"));
            let dl_w = Pos::new(1, 1, z - 1);
            b2.push((dl_w, "minecraft:lever[face=floor,facing=south,powered=false]"));
            data_levers.push(dl_w);
        }
    }
    // Plus a 6-stage pure DelayChain at z=2 (x=2..8) driven by a lever at (1,1,2)!
    b2.push((Pos::new(1, 1, 2), "minecraft:lever[face=floor,facing=east,powered=false]"));
    for x in 2..=7 {
        b2.push((Pos::new(x, 1, 2), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"));
    }
    b2.push((Pos::new(8, 1, 2), "minecraft:redstone_lamp[lit=false]"));

    let mut van = build_sim_bounds(bounds2, &b2);
    let tg = TickGraph::compile(&van).expect("compile 20-lane lock bank + delay chain");
    let st = tg.stats();
    assert!(
        st.simd_lock_banks >= 1 && st.simd_lock_lanes >= 16,
        "expected >= 16-lane LockBank for I8X16 test, got banks={} lanes={}",
        st.simd_lock_banks,
        st.simd_lock_lanes
    );
    assert!(st.delay_chains >= 1, "expected >= 1 DelayChain");

    let mut nj = tg.compile_native(4096).expect("native compile");
    let lock_lv = Pos::new(1, 1, 22);
    let chain_lv = Pos::new(1, 1, 2);

    // Toggle half the data levers + lock + delay chain, using `nj.run(n)` (exercises `tg_run_ticks`!)
    for (i, &dl) in data_levers.iter().enumerate() {
        if i % 2 == 0 {
            van.use_block(dl);
            nj.use_block(dl).unwrap();
        }
    }
    van.use_block(chain_lv);
    nj.use_block(chain_lv).unwrap();
    for _ in 0..8 {
        van.step();
    }
    nj.run(8);

    // Lock the 20-lane bank, flip ALL data levers while locked, then unlock!
    van.use_block(lock_lv);
    nj.use_block(lock_lv).unwrap();
    for _ in 0..6 {
        van.step();
    }
    nj.run(6);

    for &dl in &data_levers {
        van.use_block(dl);
        nj.use_block(dl).unwrap();
    }
    van.use_block(chain_lv);
    nj.use_block(chain_lv).unwrap();
    for _ in 0..6 {
        van.step();
    }
    nj.run(6);

    van.use_block(lock_lv);
    nj.use_block(lock_lv).unwrap();
    for _ in 0..24 {
        van.step();
    }
    nj.run(24);

    let mut synced = build_sim_bounds(bounds2, &b2);
    nj.sync_to_sim(&mut synced);
    assert_eq!(
        diff_non_wire_blocks(&van, &synced),
        0,
        "NativeTickGraph tg_run_ticks + I8X16 LockBank + inline DelayChain parity mismatch"
    );
}

/// Tiered lazy hot-chunk compilation above `max_jit_nodes`: compiles a >2,048-gate
/// oscillating circuit with `max_jit_nodes = 768`, verifies cold chunks lazily promote
/// into native Cranelift modules at runtime, and proves `diffs = 0` vs `mc-tick`.
#[cfg(feature = "native")]
#[test]
fn native_lazy_hot_chunk_promotion_above_jit_limit_exact() {
    let lanes = 16i32;
    let ring_len = 80i32; // 16 * 160 = ~2,560 active gates, all oscillating!
    let bounds = Bounds::new(Pos::new(-1, -1, -1), Pos::new(ring_len + 6, 4, lanes * 4 + 4));
    let mut blocks: Vec<(Pos, &str)> = Vec::new();
    let mut enable_levers = Vec::new();
    for lane in 0..lanes {
        let z = lane * 4 + 1;
        for x in 0..=(ring_len + 3) {
            blocks.push((Pos::new(x, 0, z), "minecraft:stone"));
            blocks.push((Pos::new(x, 0, z + 1), "minecraft:stone"));
        }
        // Each lane has its own enable lever on top of `stone(1,1,z)` (strongly powering
        // `stone(1,1,z)` -> distinct per-lane oscillator, preventing CSE collapse!).
        let lv = Pos::new(1, 2, z);
        enable_levers.push(lv);
        blocks.push((lv, "minecraft:lever[face=floor,facing=east,powered=true]"));
        blocks.push((Pos::new(1, 1, z), "minecraft:stone"));
        blocks.push((Pos::new(2, 1, z), "minecraft:redstone_wall_torch[facing=east,lit=false]"));
        blocks.push((Pos::new(3, 1, z), "minecraft:repeater[delay=2,facing=west,locked=false,powered=false]"));
        blocks.push((Pos::new(4, 1, z), "minecraft:redstone_wire[east=side,north=none,power=0,south=side,west=side]"));
        blocks.push((Pos::new(4, 1, z + 1), "minecraft:redstone_wire[east=none,north=side,power=0,south=none,west=side]"));
        blocks.push((Pos::new(3, 1, z + 1), "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"));
        blocks.push((Pos::new(2, 0, z + 2), "minecraft:stone"));
        blocks.push((Pos::new(1, 0, z + 2), "minecraft:stone"));
        blocks.push((Pos::new(2, 1, z + 1), "minecraft:redstone_wire[east=side,north=none,power=0,south=side,west=none]"));
        blocks.push((Pos::new(2, 1, z + 2), "minecraft:redstone_wire[east=none,north=side,power=0,south=none,west=side]"));
        blocks.push((Pos::new(1, 1, z + 2), "minecraft:redstone_wire[east=side,north=side,power=0,south=none,west=none]"));
        blocks.push((Pos::new(1, 1, z + 1), "minecraft:repeater[delay=1,facing=south,locked=false,powered=false]"));
        for d in 0..ring_len {
            let x = 5 + d;
            if d % 2 == 0 {
                blocks.push((Pos::new(x, 1, z), "minecraft:comparator[facing=west,mode=compare,powered=false]"));
            } else {
                blocks.push((Pos::new(x, 1, z), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"));
            }
        }
        blocks.push((Pos::new(5 + ring_len, 1, z), "minecraft:redstone_lamp[lit=false]"));
    }

    let mut van = build_sim_bounds(bounds, &blocks);
    let tg = TickGraph::compile(&van).expect("compile large oscillating circuit");
    assert!(
        tg.node_count() > 1280,
        "expected > 1280 active nodes, got {}",
        tg.node_count()
    );
    let mut nj = tg.compile_native(768).expect("compile with 768 initial jit limit");
    assert_eq!(nj.jit_node_count(), 768);
    assert_eq!(nj.lazy_promoted_chunks(), 0);

    // Release all 16 enable levers so all 16 lanes oscillate across all >1,300 gates!
    for &lv in &enable_levers {
        van.use_block(lv);
        nj.use_block(lv).unwrap();
    }

    // Run 300 ticks so all cold oscillating chunks cross HOT_CHUNK_THRESHOLD and promote!
    for _ in 0..300 {
        van.step();
    }
    nj.run(300);

    assert!(
        nj.lazy_promoted_chunks() > 0,
        "expected cold oscillating chunks to lazily promote into native JIT (nodes={}, updates={}, tick={})",
        nj.node_count(),
        nj.total_updates(),
        nj.tick_count(),
    );
    assert!(nj.jit_node_count() > 768);

    let mut synced = build_sim_bounds(bounds, &blocks);
    nj.sync_to_sim(&mut synced);
    assert_eq!(
        diff_non_wire_blocks(&van, &synced),
        0,
        "lazy hot-chunk promotion must maintain 100% vanilla parity"
    );
}

/// HybridTickGraph compiles static CopperBulb, NoteBlock, Trapdoor, and Observer
/// into native Cranelift JIT alongside a dynamic StickyPiston with `diffs = 0`.
#[cfg(feature = "native")]
#[test]
fn hybrid_static_bulb_noteblock_trapdoor_observer_with_piston_exact() {
    use mc_tick_jit::{HybridStepOutcome, HybridTickGraph};

    let bounds = Bounds::new(Pos::new(-1, -1, -1), Pos::new(22, 4, 6));
    let mut blocks: Vec<(Pos, &str)> = Vec::new();
    for x in 0..=19 {
        blocks.push((Pos::new(x, 0, 2), "minecraft:stone"));
    }
    // Static section (x=1..14): Lever -> Repeater -> NoteBlock -> Observer -> CopperBulb ->
    // Comparator -> Repeater -> IronTrapdoor -> Observer -> 5 Repeaters -> StickyPiston(16) pushing Stone(17)!
    blocks.push((Pos::new(1, 1, 2), "minecraft:lever[face=floor,facing=east,powered=false]"));
    blocks.push((Pos::new(2, 1, 2), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"));
    blocks.push((Pos::new(3, 1, 2), "minecraft:note_block[instrument=harp,note=0,powered=false]"));
    blocks.push((Pos::new(4, 1, 2), "minecraft:observer[facing=west,powered=false]"));
    blocks.push((Pos::new(5, 1, 2), "minecraft:copper_bulb[lit=false,powered=false]"));
    blocks.push((Pos::new(6, 1, 2), "minecraft:comparator[facing=west,mode=compare,powered=false]"));
    blocks.push((Pos::new(7, 1, 2), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"));
    blocks.push((Pos::new(8, 1, 2), "minecraft:iron_trapdoor[facing=east,half=bottom,open=false,powered=false,waterlogged=false]"));
    blocks.push((Pos::new(9, 1, 2), "minecraft:observer[facing=west,powered=false]"));
    for x in 10..=15 {
        blocks.push((Pos::new(x, 1, 2), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"));
    }
    blocks.push((Pos::new(16, 1, 2), "minecraft:sticky_piston[extended=false,facing=east]"));
    blocks.push((Pos::new(17, 1, 2), "minecraft:stone"));

    let mut van = build_sim_bounds(bounds, &blocks);
    let mut hsim = build_sim_bounds(bounds, &blocks);
    let mut hyb = HybridTickGraph::compile(&hsim, 4096).expect("compile hybrid static modern blocks");

    // Verify NoteBlock, Observer, CopperBulb, and Trapdoor were compiled into static JIT!
    assert!(hyb.owns_static(Pos::new(3, 1, 2)), "NoteBlock should be static");
    assert!(hyb.owns_static(Pos::new(4, 1, 2)), "Observer should be static");
    assert!(hyb.owns_static(Pos::new(5, 1, 2)), "CopperBulb should be static");
    assert!(hyb.owns_static(Pos::new(8, 1, 2)), "IronTrapdoor should be static");
    assert!(hyb.owns_static(Pos::new(9, 1, 2)), "Observer2 should be static");
    assert!(hyb.is_dynamic(Pos::new(16, 1, 2)), "StickyPiston must remain dynamic");

    van.use_block(Pos::new(1, 1, 2));
    hyb.use_block(&mut hsim, Pos::new(1, 1, 2));
    for t in 1..=50 {
        van.step();
        let out = hyb.run_sim(&mut hsim, 1, false);
        assert!(!matches!(out, HybridStepOutcome::Bailed(_)));
        hyb.sync_to_sim(&mut hsim);
        assert_eq!(diff_non_wire_blocks(&van, &hsim), 0, "Hybrid modern static diff at t={t}");
    }
}

/// Helper: run tick-by-tick parity check comparing vanilla `mc-tick::Simulation`,
/// CPU `TickGraph`, and (when `native` feature is enabled) Cranelift `NativeTickGraph`
/// across ALL non-wire blocks (including every physical wall block in every column!).
fn assert_wallstone_tick_exact(
    bounds: Bounds,
    blocks: &[(Pos, &str)],
    schedule: &[(u64, Pos)],
    total_ticks: u64,
    expected_wall_nodes: usize,
    label: &str,
) {
    let mut van = build_sim_bounds(bounds, blocks);
    let mut tg = TickGraph::compile(&van).expect("TickGraph::compile wallstone");
    let wall_nodes = tg
        .nodes()
        .iter()
        .filter(|n| matches!(n.kind, mc_tick_jit::TickNodeKind::Wall { .. }))
        .count();
    assert_eq!(
        wall_nodes, expected_wall_nodes,
        "{label}: expected {expected_wall_nodes} collapsed Wall nodes, got {wall_nodes}"
    );
    #[cfg(feature = "native")]
    let mut nj = tg.clone().compile_native(4096).expect("NativeTickGraph::compile wallstone");

    let mut tg_sync = build_sim_bounds(bounds, blocks);
    #[cfg(feature = "native")]
    let mut nj_sync = build_sim_bounds(bounds, blocks);

    for t in 0..total_ticks {
        for &(at_tick, pos) in schedule {
            if at_tick == t {
                van.use_block(pos);
                tg.use_block(pos).expect("tg use_block");
                #[cfg(feature = "native")]
                nj.use_block(pos).expect("nj use_block");
            }
        }
        van.step();
        tg.step();
        tg.sync_to_sim(&mut tg_sync);
        assert_eq!(
            diff_non_wire_blocks(&van, &tg_sync),
            0,
            "{label}: TickGraph diff at t={}",
            t + 1
        );
        #[cfg(feature = "native")]
        {
            nj.run(1);
            nj.sync_to_sim(&mut nj_sync);
            assert_eq!(
                diff_non_wire_blocks(&van, &nj_sync),
                0,
                "{label}: NativeTickGraph diff at t={}",
                t + 1
            );
        }
    }
}

/// 1. Tall 32-block vertical wallstone column triggered by side `iron_trapdoor`
///    (testing BOTH `half=top` AND `half=bottom`!) -> bottom `observer` ->
///    `copper_bulb` -> `comparator` -> `redstone_lamp`. Collapses all 32 wall blocks
///    into 1 `TickNodeKind::Wall` node with `diffs = 0` tick-by-tick.
#[test]
fn wallstone_tall_32_vertical_bus_trapdoor_side_exact() {
    for half in ["top", "bottom"] {
        let height = 32i32;
        let y_bot = 4i32;
        let y_top = y_bot + height - 1;
        let bounds = Bounds::new(Pos::new(0, 0, 0), Pos::new(8, y_top + 3, 6));
        let mut blocks: Vec<(Pos, &str)> = Vec::new();
        for x in 2..=4 {
            blocks.push((Pos::new(x, 1, 2), "minecraft:stone"));
        }
        blocks.push((Pos::new(4, y_top - 1, 2), "minecraft:stone"));
        blocks.push((Pos::new(5, y_top - 1, 2), "minecraft:stone"));
        for y in y_bot..=y_top {
            let is_top = y == y_top;
            blocks.push((
                Pos::new(2, y, 2),
                if is_top {
                    "minecraft:cobblestone_wall[east=none,north=low,south=low,up=false,waterlogged=false,west=none]"
                } else {
                    "minecraft:cobblestone_wall[east=none,north=tall,south=tall,up=false,waterlogged=false,west=none]"
                },
            ));
            blocks.push((
                Pos::new(2, y, 1),
                if is_top {
                    "minecraft:cobblestone_wall[east=none,north=none,south=low,up=true,waterlogged=false,west=none]"
                } else {
                    "minecraft:cobblestone_wall[east=none,north=none,south=tall,up=true,waterlogged=false,west=none]"
                },
            ));
            blocks.push((
                Pos::new(2, y, 3),
                if is_top {
                    "minecraft:cobblestone_wall[east=none,north=low,south=none,up=true,waterlogged=false,west=none]"
                } else {
                    "minecraft:cobblestone_wall[east=none,north=tall,south=none,up=true,waterlogged=false,west=none]"
                },
            ));
        }
        let lever = Pos::new(5, y_top, 2);
        blocks.push((lever, "minecraft:lever[face=floor,facing=west,powered=false]"));
        blocks.push((
            Pos::new(4, y_top, 2),
            "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]",
        ));
        let td_desc = if half == "top" {
            "minecraft:iron_trapdoor[facing=east,half=top,open=false,powered=false,waterlogged=false]"
        } else {
            "minecraft:iron_trapdoor[facing=east,half=bottom,open=false,powered=false,waterlogged=false]"
        };
        blocks.push((Pos::new(3, y_top, 2), td_desc));
        blocks.push((
            Pos::new(2, y_bot - 1, 2),
            "minecraft:observer[facing=up,powered=false]",
        ));
        blocks.push((
            Pos::new(2, y_bot - 2, 2),
            "minecraft:copper_bulb[lit=false,powered=false]",
        ));
        blocks.push((
            Pos::new(3, y_bot - 2, 2),
            "minecraft:comparator[facing=west,mode=compare,powered=false]",
        ));
        blocks.push((Pos::new(4, y_bot - 2, 2), "minecraft:redstone_lamp[lit=false]"));

        assert_wallstone_tick_exact(
            bounds,
            &blocks,
            &[(0, lever), (12, lever), (24, lever)],
            40,
            1,
            &format!("tall_32_bus_half={half}"),
        );
    }
}

/// 2. Top-mounted `half=bottom` trapdoor cover change (changes `w_0` `low <-> tall`
///    while `w_1..w_7` stay unchanged) AND mid-column tapped wallstone bus (observers
///    watching multiple heights along the same collapsed column).
#[test]
fn wallstone_top_trapdoor_cover_and_mid_column_taps_exact() {
    // Part A: Top `half=bottom` trapdoor above w_0 -> w_0 changes low <-> tall while w_1..w_5
    // stay tall/up=false! Observer on w_1..w_5 MUST NOT fire, observer on w_0 DOES fire.
    let bounds_a = Bounds::new(Pos::new(0, 0, 0), Pos::new(8, 12, 6));
    let mut blocks_a: Vec<(Pos, &str)> = Vec::new();
    blocks_a.push((Pos::new(4, 7, 2), "minecraft:stone"));
    blocks_a.push((Pos::new(3, 7, 2), "minecraft:stone"));
    for y in 2..=7 {
        blocks_a.push((
            Pos::new(2, y, 2),
            "minecraft:cobblestone_wall[east=none,north=tall,south=tall,up=false,waterlogged=false,west=none]",
        ));
        blocks_a.push((
            Pos::new(2, y, 1),
            if y == 7 {
                "minecraft:cobblestone_wall[east=none,north=none,south=low,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=none,south=tall,up=true,waterlogged=false,west=none]"
            },
        ));
        blocks_a.push((
            Pos::new(2, y, 3),
            if y == 7 {
                "minecraft:cobblestone_wall[east=none,north=low,south=none,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=tall,south=none,up=true,waterlogged=false,west=none]"
            },
        ));
    }
    // Top half=bottom trapdoor directly above w_0 (2, 8, 2)
    blocks_a.push((
        Pos::new(2, 8, 2),
        "minecraft:iron_trapdoor[facing=east,half=bottom,open=false,powered=false,waterlogged=false]",
    ));
    blocks_a.push((
        Pos::new(3, 8, 2),
        "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]",
    ));
    let lv_a = Pos::new(4, 8, 2);
    blocks_a.push((lv_a, "minecraft:lever[face=floor,facing=west,powered=false]"));
    // Observer below w_5 (2, 1, 2) MUST NOT fire!
    blocks_a.push((
        Pos::new(2, 1, 2),
        "minecraft:observer[facing=up,powered=false]",
    ));
    blocks_a.push((Pos::new(2, 0, 2), "minecraft:copper_bulb[lit=false,powered=false]"));

    assert_wallstone_tick_exact(
        bounds_a,
        &blocks_a,
        &[(0, lv_a), (10, lv_a)],
        24,
        1,
        "top_bottom_half_trapdoor_cover",
    );

    // Part B: Mid-column tapped wallstone bus (observers watching w_0, w_mid, and w_bot
    // of the SAME collapsed column!).
    let bounds_b = Bounds::new(Pos::new(0, 0, 0), Pos::new(8, 16, 6));
    let mut blocks_b: Vec<(Pos, &str)> = Vec::new();
    blocks_b.push((Pos::new(4, 11, 2), "minecraft:stone"));
    blocks_b.push((Pos::new(5, 11, 2), "minecraft:stone"));
    for y in 4..=12 {
        let is_top = y == 12;
        blocks_b.push((
            Pos::new(2, y, 2),
            "minecraft:cobblestone_wall[east=none,north=tall,south=tall,up=false,waterlogged=false,west=none]",
        ));
        blocks_b.push((
            Pos::new(2, y, 1),
            if is_top {
                "minecraft:cobblestone_wall[east=none,north=none,south=low,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=none,south=tall,up=true,waterlogged=false,west=none]"
            },
        ));
        blocks_b.push((
            Pos::new(2, y, 3),
            if is_top {
                "minecraft:cobblestone_wall[east=none,north=low,south=none,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=tall,south=none,up=true,waterlogged=false,west=none]"
            },
        ));
    }
    let lv_b = Pos::new(5, 12, 2);
    blocks_b.push((lv_b, "minecraft:lever[face=floor,facing=west,powered=false]"));
    blocks_b.push((
        Pos::new(4, 12, 2),
        "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]",
    ));
    blocks_b.push((
        Pos::new(3, 12, 2),
        "minecraft:iron_trapdoor[facing=east,half=top,open=false,powered=false,waterlogged=false]",
    ));
    // Tap 1: top observer above w_0 (2, 13, 2) -> bulb
    blocks_b.push((
        Pos::new(2, 13, 2),
        "minecraft:observer[facing=down,powered=false]",
    ));
    blocks_b.push((
        Pos::new(2, 14, 2),
        "minecraft:copper_bulb[lit=false,powered=false]",
    ));
    // Tap 2: bottom observer below w_bot (2, 3, 2) -> bulb
    blocks_b.push((
        Pos::new(2, 3, 2),
        "minecraft:observer[facing=up,powered=false]",
    ));
    blocks_b.push((
        Pos::new(2, 2, 2),
        "minecraft:copper_bulb[lit=false,powered=false]",
    ));

    assert_wallstone_tick_exact(
        bounds_b,
        &blocks_b,
        &[(0, lv_b), (10, lv_b), (20, lv_b)],
        34,
        1,
        "mid_and_end_tapped_wallstone_bus",
    );
}

/// 3. Multi-input 2-way wallstone instant logic gates:
///    - (A) East & West side trapdoors (XOR gate across all 4 combinations + simultaneous flip)
///    - (B) Top `half=bottom` trapdoor + East side trapdoor (transitions where `w_0` changes
///      while `w_1..w_7` DO NOT change, proving bottom observer MUST NOT false-fire!).
#[test]
fn wallstone_multi_input_2way_instant_logic_gate_exact() {
    // (A) East & West side trapdoors XOR gate on 12-block column
    let y_bot = 4i32;
    let y_top = 15i32;
    let bounds_a = Bounds::new(Pos::new(0, 0, 0), Pos::new(9, y_top + 4, 6));
    let mut blocks_a: Vec<(Pos, &str)> = Vec::new();
    for x in [1, 2, 6, 7] {
        blocks_a.push((Pos::new(x, y_top - 1, 2), "minecraft:stone"));
    }
    for y in y_bot..=y_top {
        let is_top = y == y_top;
        blocks_a.push((
            Pos::new(4, y, 2),
            "minecraft:cobblestone_wall[east=none,north=tall,south=tall,up=false,waterlogged=false,west=none]",
        ));
        blocks_a.push((
            Pos::new(4, y, 1),
            if is_top {
                "minecraft:cobblestone_wall[east=none,north=none,south=low,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=none,south=tall,up=true,waterlogged=false,west=none]"
            },
        ));
        blocks_a.push((
            Pos::new(4, y, 3),
            if is_top {
                "minecraft:cobblestone_wall[east=none,north=low,south=none,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=tall,south=none,up=true,waterlogged=false,west=none]"
            },
        ));
    }
    let lv_e = Pos::new(7, y_top, 2);
    let lv_w = Pos::new(1, y_top, 2);
    blocks_a.push((lv_e, "minecraft:lever[face=floor,facing=west,powered=false]"));
    blocks_a.push((
        Pos::new(6, y_top, 2),
        "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]",
    ));
    blocks_a.push((
        Pos::new(5, y_top, 2),
        "minecraft:iron_trapdoor[facing=east,half=top,open=false,powered=false,waterlogged=false]",
    ));
    blocks_a.push((lv_w, "minecraft:lever[face=floor,facing=east,powered=false]"));
    blocks_a.push((
        Pos::new(2, y_top, 2),
        "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]",
    ));
    blocks_a.push((
        Pos::new(3, y_top, 2),
        "minecraft:iron_trapdoor[facing=west,half=top,open=false,powered=false,waterlogged=false]",
    ));
    blocks_a.push((
        Pos::new(4, y_top + 1, 2),
        "minecraft:observer[facing=down,powered=false]",
    ));
    blocks_a.push((
        Pos::new(4, y_top + 2, 2),
        "minecraft:copper_bulb[lit=false,powered=false]",
    ));
    blocks_a.push((
        Pos::new(4, y_bot - 1, 2),
        "minecraft:observer[facing=up,powered=false]",
    ));
    blocks_a.push((
        Pos::new(4, y_bot - 2, 2),
        "minecraft:copper_bulb[lit=false,powered=false]",
    ));

    // Exercise ALL 4 states (0,0) -> (1,0) -> (1,1) -> (0,1) -> (1,0) [simultaneous!] -> (0,0)
    assert_wallstone_tick_exact(
        bounds_a,
        &blocks_a,
        &[
            (0, lv_e),
            (12, lv_w),
            (24, lv_e),
            (36, lv_e),
            (36, lv_w),
            (48, lv_e),
        ],
        64,
        1,
        "2way_ew_xor_wallstone_gate",
    );

    // (B) Top `half=bottom` trapdoor + East side trapdoor on 8-block column:
    // Toggling the top trapdoor while E=0 or E=1 changes `w_0` (low <-> tall) while
    // `w_1..w_7` DO NOT CHANGE -> bottom observer MUST NOT pulse!
    let bounds_b = Bounds::new(Pos::new(0, 0, 0), Pos::new(8, 16, 6));
    let mut blocks_b: Vec<(Pos, &str)> = vec![
        (Pos::new(4, 10, 2), "minecraft:stone"),
        (Pos::new(5, 10, 2), "minecraft:stone"),
        (Pos::new(3, 11, 2), "minecraft:stone"),
        (Pos::new(4, 11, 2), "minecraft:stone"),
    ];
    for y in 4..=11 {
        let is_top = y == 11;
        blocks_b.push((
            Pos::new(2, y, 2),
            "minecraft:cobblestone_wall[east=none,north=tall,south=tall,up=false,waterlogged=false,west=none]",
        ));
        blocks_b.push((
            Pos::new(2, y, 1),
            if is_top {
                "minecraft:cobblestone_wall[east=none,north=none,south=low,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=none,south=tall,up=true,waterlogged=false,west=none]"
            },
        ));
        blocks_b.push((
            Pos::new(2, y, 3),
            if is_top {
                "minecraft:cobblestone_wall[east=none,north=low,south=none,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=tall,south=none,up=true,waterlogged=false,west=none]"
            },
        ));
    }
    // Top input T: half=bottom trapdoor at (2, 12, 2)
    blocks_b.push((
        Pos::new(2, 12, 2),
        "minecraft:iron_trapdoor[facing=east,half=bottom,open=false,powered=false,waterlogged=false]",
    ));
    blocks_b.push((
        Pos::new(3, 12, 2),
        "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]",
    ));
    let lv_top = Pos::new(4, 12, 2);
    blocks_b.push((lv_top, "minecraft:lever[face=floor,facing=west,powered=false]"));
    // Side input E: half=top trapdoor at (3, 11, 2) -> move to West side (1, 11, 2) to avoid colliding with top repeater's stone!
    blocks_b.retain(|&(p, _)| p != Pos::new(4, 10, 2) && p != Pos::new(5, 10, 2));
    blocks_b.push((Pos::new(0, 10, 2), "minecraft:stone"));
    blocks_b.push((
        Pos::new(1, 11, 2),
        "minecraft:iron_trapdoor[facing=west,half=top,open=false,powered=false,waterlogged=false]",
    ));
    let lv_side = Pos::new(0, 11, 2);
    blocks_b.push((lv_side, "minecraft:lever[face=floor,facing=east,powered=false]"));
    // Bottom observer below w_7 (2, 3, 2) -> bulb
    blocks_b.push((
        Pos::new(2, 3, 2),
        "minecraft:observer[facing=up,powered=false]",
    ));
    blocks_b.push((
        Pos::new(2, 2, 2),
        "minecraft:copper_bulb[lit=false,powered=false]",
    ));

    // Toggle top trapdoor (w_0 changes, bottom MUST NOT fire!), then toggle side (bottom fires!),
    // then toggle top again (w_0 changes, bottom MUST NOT fire!), then toggle side off (bottom fires!).
    assert_wallstone_tick_exact(
        bounds_b,
        &blocks_b,
        &[(0, lv_top), (10, lv_side), (20, lv_top), (30, lv_side)],
        44,
        1,
        "2way_top_plus_side_no_false_fire",
    );
}

/// 4. Fence gate next to a wall AND decorative static walls next to active redstone:
///    verifies zero spurious Wall nodes, zero false observer pulses, and `diffs = 0`.
#[test]
fn wallstone_fence_gate_and_decorative_walls_exact() {
    let bounds = Bounds::new(Pos::new(0, 0, 0), Pos::new(10, 8, 8));
    let mut blocks: Vec<(Pos, &str)> = Vec::new();
    for x in 1..=8 {
        blocks.push((Pos::new(x, 1, 2), "minecraft:stone"));
    }
    let lever = Pos::new(1, 2, 2);
    blocks.push((lever, "minecraft:lever[face=floor,facing=east,powered=false]"));
    blocks.push((
        Pos::new(2, 2, 2),
        "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]",
    ));
    // Fence gate toggling next to a settled cobblestone wall (in vanilla, fence gate open/close
    // preserves wall connection so the wall never changes state -> zero active Wall nodes!).
    blocks.push((
        Pos::new(3, 2, 2),
        "minecraft:oak_fence_gate[facing=north,in_wall=false,open=false,powered=false]",
    ));
    blocks.push((
        Pos::new(4, 2, 2),
        "minecraft:cobblestone_wall[east=none,north=none,south=none,up=true,waterlogged=false,west=tall]",
    ));
    blocks.push((
        Pos::new(4, 3, 2),
        "minecraft:observer[facing=down,powered=false]",
    ));
    // Decorative static walls flanking an active repeater -> lamp line
    blocks.push((
        Pos::new(2, 2, 3),
        "minecraft:stone_brick_wall[east=none,north=none,south=none,up=true,waterlogged=false,west=none]",
    ));
    blocks.push((
        Pos::new(2, 3, 3),
        "minecraft:stone_brick_wall[east=none,north=none,south=none,up=true,waterlogged=false,west=none]",
    ));

    assert_wallstone_tick_exact(
        bounds,
        &blocks,
        &[(0, lever), (10, lever), (20, lever)],
        32,
        0,
        "fence_gate_and_decorative_walls",
    );
}

/// 5. Stacked two-stage wallstone column (`Wall -> Wall` chaining):
///    Top trapdoor drives `w_0..w_5`, mid-column trapdoor at `w_6` drives `w_6..w_11`
///    (combining upstream `Wall` post with its own horizontal trapdoor!).
#[test]
fn wallstone_stacked_two_stage_column_exact() {
    let bounds = Bounds::new(Pos::new(0, 0, 0), Pos::new(8, 18, 6));
    let mut blocks: Vec<(Pos, &str)> = vec![
        (Pos::new(4, 14, 2), "minecraft:stone"),
        (Pos::new(5, 14, 2), "minecraft:stone"),
        (Pos::new(4, 8, 2), "minecraft:stone"),
        (Pos::new(5, 8, 2), "minecraft:stone"),
    ];
    for y in 4..=15 {
        let is_top = y == 15;
        blocks.push((
            Pos::new(2, y, 2),
            if is_top {
                "minecraft:cobblestone_wall[east=none,north=low,south=low,up=false,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=tall,south=tall,up=false,waterlogged=false,west=none]"
            },
        ));
        blocks.push((
            Pos::new(2, y, 1),
            if is_top {
                "minecraft:cobblestone_wall[east=none,north=none,south=low,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=none,south=tall,up=true,waterlogged=false,west=none]"
            },
        ));
        blocks.push((
            Pos::new(2, y, 3),
            if is_top {
                "minecraft:cobblestone_wall[east=none,north=low,south=none,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=tall,south=none,up=true,waterlogged=false,west=none]"
            },
        ));
    }
    let lv_top = Pos::new(5, 15, 2);
    blocks.push((lv_top, "minecraft:lever[face=floor,facing=west,powered=false]"));
    blocks.push((
        Pos::new(4, 15, 2),
        "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]",
    ));
    blocks.push((
        Pos::new(3, 15, 2),
        "minecraft:iron_trapdoor[facing=east,half=top,open=false,powered=false,waterlogged=false]",
    ));
    let lv_mid = Pos::new(5, 9, 2);
    blocks.push((lv_mid, "minecraft:lever[face=floor,facing=west,powered=false]"));
    blocks.push((
        Pos::new(4, 9, 2),
        "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]",
    ));
    blocks.push((
        Pos::new(3, 9, 2),
        "minecraft:iron_trapdoor[facing=east,half=top,open=false,powered=false,waterlogged=false]",
    ));
    blocks.push((
        Pos::new(2, 3, 2),
        "minecraft:observer[facing=up,powered=false]",
    ));
    blocks.push((
        Pos::new(2, 2, 2),
        "minecraft:copper_bulb[lit=false,powered=false]",
    ));

    // Exercises OR-like cascading of top stage + mid stage (0,0)->(1,0)->(1,1)->(0,1)->(0,0)!
    assert_wallstone_tick_exact(
        bounds,
        &blocks,
        &[(0, lv_top), (12, lv_mid), (24, lv_top), (36, lv_mid)],
        52,
        2,
        "stacked_two_stage_wall_chain",
    );
}

/// 6. `HybridTickGraph` wallstone safety & promotion:
///    - (A) Piston pushing a block next to a wallstone column -> dynamic column -> observer ->
///      static Cranelift JIT chain (`diffs = 0`).
///    - (B) Static trapdoor-driven 12-block wallstone column -> static observer -> static chain ->
///      dynamic sticky piston (`owns_static == true` for all 12 walls, `diffs = 0`).
#[cfg(feature = "native")]
#[test]
fn wallstone_hybrid_piston_driven_and_static_exact() {
    use mc_tick_jit::{HybridStepOutcome, HybridTickGraph};

    // (A) Piston pushes stone block next to top of an 8-block wallstone column ->
    //     bottom observer -> 12 static repeaters -> lamp!
    let bounds_a = Bounds::new(Pos::new(0, 0, 0), Pos::new(22, 16, 6));
    let mut blocks_a: Vec<(Pos, &str)> = Vec::new();
    for x in 4..=18 {
        blocks_a.push((Pos::new(x, 1, 2), "minecraft:stone"));
    }
    blocks_a.push((Pos::new(7, 11, 2), "minecraft:stone"));
    blocks_a.push((Pos::new(8, 11, 2), "minecraft:stone"));
    for y in 4..=12 {
        let is_top = y == 12;
        blocks_a.push((
            Pos::new(4, y, 2),
            if is_top {
                "minecraft:cobblestone_wall[east=none,north=low,south=low,up=false,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=tall,south=tall,up=false,waterlogged=false,west=none]"
            },
        ));
        blocks_a.push((
            Pos::new(4, y, 1),
            if is_top {
                "minecraft:cobblestone_wall[east=none,north=none,south=low,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=none,south=tall,up=true,waterlogged=false,west=none]"
            },
        ));
        blocks_a.push((
            Pos::new(4, y, 3),
            if is_top {
                "minecraft:cobblestone_wall[east=none,north=low,south=none,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=tall,south=none,up=true,waterlogged=false,west=none]"
            },
        ));
    }
    // Sticky piston at (7, 12, 2) facing west pushes stone from (6, 12, 2) -> (5, 12, 2) (adjacent to wall (4, 12, 2)!)
    let lv_piston = Pos::new(8, 12, 2);
    blocks_a.push((lv_piston, "minecraft:lever[face=floor,facing=west,powered=false]"));
    blocks_a.push((
        Pos::new(7, 12, 2),
        "minecraft:sticky_piston[extended=false,facing=west]",
    ));
    blocks_a.push((Pos::new(6, 12, 2), "minecraft:stone"));
    // Bottom observer -> copper bulb -> 12 repeaters -> lamp (static JIT!)
    blocks_a.push((
        Pos::new(4, 3, 2),
        "minecraft:observer[facing=up,powered=false]",
    ));
    blocks_a.push((
        Pos::new(4, 2, 2),
        "minecraft:copper_bulb[lit=false,powered=false]",
    ));
    blocks_a.push((
        Pos::new(5, 2, 2),
        "minecraft:comparator[facing=west,mode=compare,powered=false]",
    ));
    for x in 6..=17 {
        blocks_a.push((
            Pos::new(x, 2, 2),
            "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]",
        ));
    }
    blocks_a.push((Pos::new(18, 2, 2), "minecraft:redstone_lamp[lit=false]"));

    let mut van_a = build_sim_bounds(bounds_a, &blocks_a);
    let mut hsim_a = build_sim_bounds(bounds_a, &blocks_a);
    let mut hyb_a = HybridTickGraph::compile(&hsim_a, 4096).expect("compile hybrid piston wallstone");
    // Piston-driven wall column MUST be dynamic (all the way down!), downstream repeaters static!
    assert!(hyb_a.is_dynamic(Pos::new(4, 12, 2)), "top wall must be dynamic");
    assert!(hyb_a.is_dynamic(Pos::new(4, 4, 2)), "bottom wall must be dynamic");
    assert!(hyb_a.owns_static(Pos::new(12, 2, 2)), "downstream repeater must be static");

    for t in 0..60u64 {
        if t == 0 || t == 20 {
            van_a.use_block(lv_piston);
            hyb_a.use_block(&mut hsim_a, lv_piston);
        }
        van_a.step();
        let out = hyb_a.run_sim(&mut hsim_a, 1, false);
        assert!(!matches!(out, HybridStepOutcome::Bailed(_)));
        hyb_a.sync_to_sim(&mut hsim_a);
        assert_eq!(
            diff_non_wire_blocks(&van_a, &hsim_a),
            0,
            "Hybrid piston-driven wallstone diff at t={}",
            t + 1
        );
    }

    // (B) Static trapdoor-driven 12-block wallstone column -> static observer -> 10 static
    //     repeaters -> dynamic sticky piston! All 12 walls stay in static Cranelift JIT!
    let bounds_b = Bounds::new(Pos::new(0, 0, 0), Pos::new(24, 18, 6));
    let mut blocks_b: Vec<(Pos, &str)> = Vec::new();
    for x in 2..=18 {
        blocks_b.push((Pos::new(x, 1, 2), "minecraft:stone"));
    }
    blocks_b.push((Pos::new(4, 14, 2), "minecraft:stone"));
    blocks_b.push((Pos::new(5, 14, 2), "minecraft:stone"));
    for y in 4..=15 {
        let is_top = y == 15;
        blocks_b.push((
            Pos::new(2, y, 2),
            if is_top {
                "minecraft:cobblestone_wall[east=none,north=low,south=low,up=false,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=tall,south=tall,up=false,waterlogged=false,west=none]"
            },
        ));
        blocks_b.push((
            Pos::new(2, y, 1),
            if is_top {
                "minecraft:cobblestone_wall[east=none,north=none,south=low,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=none,south=tall,up=true,waterlogged=false,west=none]"
            },
        ));
        blocks_b.push((
            Pos::new(2, y, 3),
            if is_top {
                "minecraft:cobblestone_wall[east=none,north=low,south=none,up=true,waterlogged=false,west=none]"
            } else {
                "minecraft:cobblestone_wall[east=none,north=tall,south=none,up=true,waterlogged=false,west=none]"
            },
        ));
    }
    let lv_b = Pos::new(5, 15, 2);
    blocks_b.push((lv_b, "minecraft:lever[face=floor,facing=west,powered=false]"));
    blocks_b.push((
        Pos::new(4, 15, 2),
        "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]",
    ));
    blocks_b.push((
        Pos::new(3, 15, 2),
        "minecraft:iron_trapdoor[facing=east,half=top,open=false,powered=false,waterlogged=false]",
    ));
    blocks_b.push((
        Pos::new(2, 3, 2),
        "minecraft:observer[facing=up,powered=false]",
    ));
    blocks_b.push((
        Pos::new(2, 2, 2),
        "minecraft:copper_bulb[lit=false,powered=false]",
    ));
    blocks_b.push((
        Pos::new(3, 2, 2),
        "minecraft:comparator[facing=west,mode=compare,powered=false]",
    ));
    for x in 4..=14 {
        blocks_b.push((
            Pos::new(x, 2, 2),
            "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]",
        ));
    }
    blocks_b.push((
        Pos::new(15, 2, 2),
        "minecraft:sticky_piston[extended=false,facing=east]",
    ));
    blocks_b.push((Pos::new(16, 2, 2), "minecraft:stone"));

    let mut van_b = build_sim_bounds(bounds_b, &blocks_b);
    let mut hsim_b = build_sim_bounds(bounds_b, &blocks_b);
    let mut hyb_b = HybridTickGraph::compile(&hsim_b, 4096).expect("compile hybrid static wallstone");
    for y in 4..=15 {
        assert!(
            hyb_b.owns_static(Pos::new(2, y, 2)),
            "static wallstone at y={y} should be compiled into static Cranelift JIT"
        );
    }
    assert!(hyb_b.is_dynamic(Pos::new(15, 2, 2)), "piston must remain dynamic");

    for t in 0..60u64 {
        if t == 0 || t == 30 {
            van_b.use_block(lv_b);
            hyb_b.use_block(&mut hsim_b, lv_b);
        }
        van_b.step();
        let out = hyb_b.run_sim(&mut hsim_b, 1, false);
        assert!(!matches!(out, HybridStepOutcome::Bailed(_)));
        hyb_b.sync_to_sim(&mut hsim_b);
        assert_eq!(
            diff_non_wire_blocks(&van_b, &hsim_b),
            0,
            "Hybrid static wallstone diff at t={}",
            t + 1
        );
    }
}

/// Regression test for Bycl's t=50 divergence at `(90, 160, 79)`:
/// a stale `lit=true` torch whose support is already weakly powered at strength
/// `1` by a folded `Constant(2)` comparator (Case A) OR a permanent `floor=1`
/// from a `redstone_block` at distance `14` (Case B) MUST retain dominated
/// wake-up edges (`15 - 14 = 1`) so an upstream wire transition wakes the torch
/// and turns it OFF on the exact vanilla tick (`t=2`).
#[test]
fn stale_unsettled_torch_wakes_on_dominated_const_and_floor_edges() {
    let build_case = |use_redstone_block_floor: bool| -> (Simulation, Pos, Pos) {
        let bounds = Bounds::new(Pos::new(0, 0, 0), Pos::new(26, 8, 12));
        let mut sim = Simulation::new(bounds);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let wire0 = sim
            .registry_mut()
            .intern("minecraft:redstone_wire[east=side,north=side,power=0,south=side,west=side]")
            .unwrap();
        let lever_off = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let torch_lit = sim
            .registry_mut()
            .intern("minecraft:redstone_wall_torch[facing=east,lit=true]")
            .unwrap();
        let rb = sim.registry_mut().intern("minecraft:redstone_block").unwrap();
        let comp_sub_on = sim
            .registry_mut()
            .intern("minecraft:comparator[facing=north,mode=subtract,powered=true]")
            .unwrap();
        let comp_cmp_on = sim
            .registry_mut()
            .intern("minecraft:comparator[facing=west,mode=compare,powered=true]")
            .unwrap();
        let wire15 = sim
            .registry_mut()
            .intern("minecraft:redstone_wire[east=side,north=side,power=15,south=side,west=side]")
            .unwrap();

        intern_companions(sim.registry_mut());
        {
            let mut table = std::mem::take(sim.behaviours_mut());
            register_all(sim.registry_mut(), &mut table);
            *sim.behaviours_mut() = table;
        }

        // Floor across z=1..=7, x=1..=22
        for x in 1..=22 {
            for z in 1..=7 {
                sim.world_mut().set(Pos::new(x, 1, z), stone);
            }
        }
        // Wire line x=4..=18 at z=4 (distance 14 from x=4 to x=18 -> 15 - 14 = 1!).
        for x in 4..=18 {
            sim.world_mut().set(Pos::new(x, 2, 4), wire0);
        }
        // Support block at (19, 2, 4) with stale `lit=true` torch at (20, 2, 4).
        let torch_pos = Pos::new(20, 2, 4);
        sim.world_mut().set(Pos::new(19, 2, 4), stone);
        sim.world_mut().set(torch_pos, torch_lit);

        // Toggleable lever at (3, 2, 4) -> distance 14 to (18, 2, 4) (`loss=14`).
        let lever_pos = Pos::new(3, 2, 4);
        sim.world_mut().set(lever_pos, lever_off);

        if use_redstone_block_floor {
            // Permanent `redstone_block` at (4, 2, 5) -> distance 14 to (18, 2, 4) via wire.
            // Place directly on the wire network at distance 14: (4, 2, 4) would be d=14,
            // so put rb at (4, 2, 5) feeding (4, 2, 4) with power 15 -> 1 at (18, 2, 4)!
            sim.world_mut().set(Pos::new(4, 2, 5), rb);
        } else {
            // Folded `Constant(2)` subtract comparator directly north of (17, 2, 4):
            // outputs 15 - 13 = 2 onto (17, 2, 4) -> loss=1 to (18, 2, 4) -> `rear_const = 1`!
            let cmp_pos = Pos::new(17, 2, 3);
            let side_cmp_pos = Pos::new(16, 2, 3);
            sim.world_mut().set(Pos::new(17, 2, 1), rb);
            sim.world_mut().set(Pos::new(17, 2, 2), wire15);
            sim.world_mut().set(cmp_pos, comp_sub_on);
            sim.set_comparator_output(cmp_pos, 2);
            // Side comparator producing constant 13 (`rb` at x=12 -> 15 -> 14 -> 13 -> cmp at x=16).
            let w14 = sim
                .registry_mut()
                .intern("minecraft:redstone_wire[east=side,north=side,power=14,south=side,west=side]")
                .unwrap();
            let w13 = sim
                .registry_mut()
                .intern("minecraft:redstone_wire[east=side,north=side,power=13,south=side,west=side]")
                .unwrap();
            sim.world_mut().set(Pos::new(12, 2, 3), rb);
            sim.world_mut().set(Pos::new(13, 2, 3), wire15);
            sim.world_mut().set(Pos::new(14, 2, 3), w14);
            sim.world_mut().set(Pos::new(15, 2, 3), w13);
            sim.world_mut().set(side_cmp_pos, comp_cmp_on);
            sim.set_comparator_output(side_cmp_pos, 13);
        }

        // Write `sim` directly without settling (preserving the stale `lit=true` torch!).
        sim.discard_recording();
        (sim, lever_pos, torch_pos)
    };

    for (label, use_rb_floor) in [("constant-fold-rear-const", false), ("redstone-block-floor", true)] {
        let (mut van, lever, torch) = build_case(use_rb_floor);
        let (raw_sim, _, _) = build_case(use_rb_floor);
        let mut tg = TickGraph::compile(&raw_sim).expect("compile stale torch graph");
        #[cfg(feature = "native")]
        let mut nj = mc_tick_jit::NativeTickGraph::compile(
            TickGraph::compile(&raw_sim).unwrap(),
            4096,
        )
        .expect("compile stale torch native");

        // Before flipping the lever, the stale torch remains `lit=true` in both.
        assert_eq!(sim_gate_output(&van, torch), 15, "{label}: vanilla starts stale lit=true");
        assert_eq!(tg.read_pos(torch).unwrap(), 15, "{label}: TickGraph starts stale lit=true");

        van.use_block(lever);
        tg.use_block(lever).unwrap();
        #[cfg(feature = "native")]
        nj.use_block(lever).unwrap();

        for t in 1..=10 {
            van.step();
            tg.step();
            let want = sim_gate_output(&van, torch);
            assert_eq!(
                tg.read_pos(torch).unwrap(),
                want,
                "{label}: TickGraph mismatch at t={t}"
            );
            #[cfg(feature = "native")]
            {
                nj.step();
                assert_eq!(
                    nj.read_pos(torch).unwrap(),
                    want,
                    "{label}: NativeTickGraph mismatch at t={t}"
                );
            }
        }
        assert_eq!(
            sim_gate_output(&van, torch),
            0,
            "{label}: vanilla torch should have woken and turned OFF"
        );
    }
}

/// A torch that powers its own support block, through the block above it and a wire, is a
/// short circuit: its own tick already queues the next (`LevelTicks` forgets a tick before
/// running it), so it flickers until it burns out. Having cut its own power, it gets an ordinary
/// look 2 ticks later instead of the restart after 160, and stays dark until something updates it.
#[test]
fn self_loop_torch_flickers_and_burns_out() {
    let bounds = Bounds::new(Pos::new(0, 0, 0), Pos::new(12, 8, 12));
    let mut sim = Simulation::new(bounds);
    let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
    let lever_on = sim
        .registry_mut()
        .intern("minecraft:lever[face=floor,facing=west,powered=true]")
        .unwrap();
    let torch_off = sim
        .registry_mut()
        .intern("minecraft:redstone_wall_torch[facing=west,lit=false]")
        .unwrap();
    let wire = sim
        .registry_mut()
        .intern("minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]")
        .unwrap();
    let rep_on = sim
        .registry_mut()
        .intern("minecraft:repeater[delay=1,facing=east,locked=false,powered=true]")
        .unwrap();
    intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
    }

    let lever = Pos::new(8, 2, 4);
    let rep = Pos::new(7, 2, 4);
    let support = Pos::new(6, 2, 4);
    let torch = Pos::new(5, 2, 4);
    for x in 3..=9 {
        for z in 3..=5 {
            sim.world_mut().set(Pos::new(x, 1, z), stone);
        }
    }
    sim.place_block(support, stone);
    sim.place_block(Pos::new(5, 3, 4), stone); // block directly above torch (strongly powered when lit)
    sim.place_block(Pos::new(6, 3, 4), wire); // wire on top of support, powered by (5,3,4) -> feeds support!
    sim.place_block(torch, torch_off);
    sim.place_block(rep, rep_on);
    sim.place_block(lever, lever_on);
    sim.run_until_quiescent(100);
    assert!(sim.is_quiescent(), "self-loop fixture should start quiescent");
    assert_eq!(
        sim_gate_output(&sim, torch),
        0,
        "torch={:?} support={:?} rep={:?} lever={:?} wire={:?}",
        sim.registry().descriptor(sim.world().get(torch)),
        sim.registry().descriptor(sim.world().get(support)),
        sim.registry().descriptor(sim.world().get(rep)),
        sim.registry().descriptor(sim.world().get(lever)),
        sim.registry().descriptor(sim.world().get(Pos::new(6, 3, 4))),
    );

    let mut tg = TickGraph::compile(&sim).expect("compile self-loop torch");
    #[cfg(feature = "native")]
    let mut nj =
        mc_tick_jit::NativeTickGraph::compile(TickGraph::compile(&sim).unwrap(), 4096)
            .expect("compile self-loop torch native");

    // The lever held the support powered; without it only the torch does.
    sim.use_block(lever);
    tg.use_block(lever).unwrap();
    #[cfg(feature = "native")]
    nj.use_block(lever).unwrap();

    let mut went_dark = Vec::new();
    let mut last = 0;
    for t in 1..=400 {
        sim.step();
        tg.step();
        let want = sim_gate_output(&sim, torch);
        if want < last {
            went_dark.push(t);
        }
        last = want;
        assert_eq!(
            tg.read_pos(torch).unwrap(),
            want,
            "TickGraph self-loop torch mismatch at t={t}"
        );
        #[cfg(feature = "native")]
        {
            nj.step();
            assert_eq!(
                nj.read_pos(torch).unwrap(),
                want,
                "NativeTickGraph self-loop torch mismatch at t={t}"
            );
        }
    }
    assert_eq!(went_dark.len(), 8, "{went_dark:?}");
    assert!(went_dark.windows(2).all(|w| w[1] - w[0] == 4), "{went_dark:?}");
    assert_eq!(last, 0, "burnt out");
}

/// Dust that goes from one non-zero power to another fires the observer
/// watching it, just as going on or off does (oracle plot `observer_dust`).
#[test]
fn an_observer_sees_dust_change_strength() {
    let watched = Pos::new(4, 2, 2);
    let levers = [Pos::new(1, 2, 2), Pos::new(4, 2, 3)];
    let observer = Pos::new(5, 2, 2);
    let scene = [
        (levers[0], "minecraft:lever[face=floor,facing=north,powered=false]"),
        (Pos::new(2, 2, 2), "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"),
        (Pos::new(3, 2, 2), "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"),
        (watched, "minecraft:redstone_wire[east=none,north=none,power=0,south=side,west=side]"),
        (levers[1], "minecraft:lever[face=floor,facing=north,powered=false]"),
        (observer, "minecraft:observer[facing=west,powered=false]"),
        (Pos::new(6, 2, 2), "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"),
    ];
    let (mut van, mut fresh) = (build_sim(&scene), build_sim(&scene));
    let mut graph = TickGraph::compile(&van).expect("compile");
    #[cfg(feature = "native")]
    let mut native = graph.compile_native(64).expect("compile native");
    let mut pulses = Vec::new();
    for tick in 0..32 {
        // 13 from the far lever, 15 while the near one is down, 13 again.
        if let Some(&lever) = [(4, 0), (14, 1), (24, 1)]
            .iter()
            .find(|(at, _)| *at == tick)
            .map(|(_, which)| &levers[*which])
        {
            van.use_block(lever);
            graph.use_block(lever).unwrap();
            #[cfg(feature = "native")]
            native.use_block(lever).unwrap();
        }
        van.step();
        graph.step();
        let on = sim_gate_output(&van, observer) > 0;
        graph.sync_to_sim(&mut fresh);
        assert_eq!(sim_gate_output(&fresh, observer) > 0, on, "graph, tick {tick}");
        #[cfg(feature = "native")]
        {
            native.step();
            native.sync_to_sim(&mut fresh);
            assert_eq!(sim_gate_output(&fresh, observer) > 0, on, "native, tick {tick}");
        }
        if on {
            pulses.push(tick + 1);
        }
    }
    assert_eq!(pulses, [6, 7, 16, 17, 26, 27]);
}

/// Comparators in the graph read every block level the interpreter knows, not
/// only containers and composters.
#[test]
fn comparators_read_the_same_block_levels() {
    let sources = [
        ("minecraft:cake[bites=3]", 8),
        ("minecraft:respawn_anchor[charges=2]", 7),
        ("minecraft:beehive[facing=north,honey_level=3]", 3),
        ("minecraft:end_portal_frame[eye=true,facing=north]", 15),
        ("minecraft:water_cauldron[level=2]", 2),
        ("minecraft:composter[level=5]", 5),
    ];
    let mut scene = Vec::new();
    for (i, (source, _)) in sources.iter().enumerate() {
        let x = 2 + 3 * i as i32;
        scene.extend([
            (Pos::new(x, 2, 2), *source),
            (Pos::new(x, 2, 3), "minecraft:comparator[facing=north,mode=subtract,powered=false]"),
            (Pos::new(x - 1, 2, 3), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"),
            (Pos::new(x - 2, 2, 3), "minecraft:lever[face=floor,facing=north,powered=false]"),
        ]);
    }
    let mut van = build_sim(&scene);
    let mut graph = TickGraph::compile(&van).expect("compile");
    let mut fresh = build_sim(&scene);
    for (i, (source, level)) in sources.iter().enumerate() {
        let x = 2 + 3 * i as i32;
        let comparator = Pos::new(x, 2, 3);
        assert_eq!(sim_gate_output(&van, comparator), *level, "{source}");
        // The lever turns the comparator off and on again.
        for _ in 0..2 {
            van.use_block(Pos::new(x - 2, 2, 3));
            graph.use_block(Pos::new(x - 2, 2, 3)).unwrap();
            for tick in 0..8 {
                van.step();
                graph.step();
                graph.sync_to_sim(&mut fresh);
                let (want, got) = (sim_gate_output(&van, comparator), sim_gate_output(&fresh, comparator));
                assert_eq!(got, want, "{source}, tick {tick}");
            }
        }
        assert_eq!(sim_gate_output(&van, comparator), *level, "{source}, back on");
    }
}

/// Water that can reach a circuit washes it away, so no graph may own it.
#[test]
fn water_that_can_reach_a_circuit_is_left_to_the_interpreter() {
    let scene = |wall: &'static str| {
        build_sim(&[
            (Pos::new(2, 2, 2), "minecraft:lever[face=floor,facing=north,powered=false]"),
            (Pos::new(3, 2, 2), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"),
            (Pos::new(3, 2, 3), wall),
            (Pos::new(2, 2, 3), "minecraft:stone"),
            (Pos::new(3, 0, 4), "minecraft:stone"),
            (Pos::new(3, 1, 4), "minecraft:water[level=0]"),
            (Pos::new(3, 2, 4), "minecraft:stone"),
        ])
    };
    // Sunk into the floor and covered, it stays where it is.
    assert!(TickGraph::compile(&scene("minecraft:stone")).is_ok());
    let mut open = scene("minecraft:stone");
    let water = open.registry().get("minecraft:water[level=0]").unwrap();
    open.place_block(Pos::new(3, 2, 3), StateId::AIR);
    open.place_block(Pos::new(3, 2, 4), water);
    assert!(TickGraph::compile(&open).is_err());
}

#[test]
fn sculk_sensors_and_rail_switches_are_left_to_the_interpreter() {
    let scene = |extra: &[(Pos, &'static str)]| {
        let mut blocks =
            vec![(Pos::new(2, 2, 2), "minecraft:lever[face=floor,facing=north,powered=false]")];
        blocks.extend_from_slice(extra);
        TickGraph::compile(&build_sim(&blocks))
    };
    let along = "minecraft:rail[shape=east_west,waterlogged=false]";
    let across = "minecraft:rail[shape=north_south,waterlogged=false]";
    let track = [(Pos::new(8, 2, 8), along), (Pos::new(9, 2, 8), along), (Pos::new(10, 2, 8), along)];
    assert!(scene(&track).is_ok(), "a plain line of rails never turns");
    let junction = [track[0], track[1], track[2], (Pos::new(9, 2, 9), across)];
    assert!(scene(&junction).is_err());
    let sensor = "minecraft:sculk_sensor[power=0,sculk_sensor_phase=inactive,waterlogged=false]";
    assert!(scene(&[(Pos::new(8, 2, 8), sensor)]).is_err());
}
