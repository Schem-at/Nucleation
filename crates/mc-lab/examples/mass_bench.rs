//! Release benchmark for Track D: Mass-Parallel Checkpoint-Pooled Seed Fuzzer,
//! 64-Lane / 256-Lane Bit-Sliced SIMD Evaluator, and Parallel GA Evolution.
//!
//! Run with:
//! `cargo run --release -p mc-lab --example mass_bench`

use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

#[cfg(feature = "jit")]
use mc_lab::{eval_genomes_jit_simd256_parallel, eval_genomes_jit_simd_parallel};
use mc_lab::{
    eval_genomes_simd_parallel, execute_scenario, Action, Baseline, CheckSet, EvolutionConfig,
    EvolutionEngine, FnCheck, GeneSpace, Genome, ItemConservation, MassFuzzer, MustSettle,
    NoLingeringItems, NoRefusal, Scenario, SimdCircuit, SimdEvalScenario, SimdOutputExpectation,
    SimdTimedInput, TimedAction,
};
use mc_tick::inventory::{Inventory, ItemStack};
use mc_tick::{intern_companions, register_all, register_all_at, Bounds, Pos, Simulation};

fn make_dropper_catch_rig(origin: [i32; 3]) -> (Simulation, Bounds) {
    make_dropper_catch_rig_sized(origin, 5, 4, 4)
}

fn make_dropper_catch_rig_sized(
    origin: [i32; 3],
    max_x: i32,
    max_y: i32,
    max_z: i32,
) -> (Simulation, Bounds) {
    let bounds = Bounds::new(Pos::new(0, 0, 0), Pos::new(max_x, max_y, max_z));
    let mut sim = Simulation::new(Bounds::new(
        Pos::new(-2, -2, -2),
        Pos::new(max_x + 2, max_y + 2, max_z + 2),
    ));
    let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
    let lever = sim
        .registry_mut()
        .intern("minecraft:lever[face=floor,facing=east,powered=false]")
        .unwrap();
    let dropper = sim
        .registry_mut()
        .intern("minecraft:dropper[facing=east,triggered=false]")
        .unwrap();
    let hopper = sim
        .registry_mut()
        .intern("minecraft:hopper[enabled=true,facing=down]")
        .unwrap();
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
    let (solidity, frictions, heights, webs) = mc_tick::vanilla::physics_tables(sim.registry());
    sim.set_physics_tables(solidity, frictions, heights, webs);

    for x in 0..=max_x {
        for z in 0..=max_z {
            sim.world_mut().set(Pos::new(x, 0, z), stone);
        }
    }
    sim.world_mut().set(Pos::new(0, 1, 2), stone);
    sim.world_mut().set(Pos::new(0, 2, 2), lever);
    sim.world_mut().set(Pos::new(1, 2, 2), dropper);
    sim.mark_block_entity(Pos::new(1, 2, 2));
    sim.set_inventory(
        Pos::new(1, 2, 2),
        Inventory {
            slots: 9,
            stacks: vec![ItemStack {
                slot: 0,
                id: "minecraft:white_shulker_box".into(),
                count: 1,
                contents: None,
            }],
            blocked_slots: 0,
        },
    );

    sim.world_mut().set(Pos::new(3, 1, 2), hopper);
    sim.mark_block_entity(Pos::new(3, 1, 2));
    sim.add_block_entity_ticker(Pos::new(3, 1, 2));
    sim.set_inventory(Pos::new(3, 1, 2), Inventory::empty(5));

    sim.discard_recording();
    (sim, bounds)
}

/// Build an 8-input, 4-output multi-stage combinational + sequential redstone
/// logic circuit (AND/OR/NOT/XOR-like stages with 24 repeaters + torches + wires + 4 lamps).
fn make_logic_benchmark_circuit() -> (Simulation, Vec<Pos>, Vec<Pos>) {
    let mut sim = Simulation::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(16, 3, 18)));
    let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
    let lever = sim
        .registry_mut()
        .intern("minecraft:lever[face=floor,facing=east,powered=false]")
        .unwrap();
    let rep = sim
        .registry_mut()
        .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
        .unwrap();
    let torch = sim
        .registry_mut()
        .intern("minecraft:redstone_wall_torch[facing=east,lit=true]")
        .unwrap();
    let wire = sim
        .registry_mut()
        .intern("minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]")
        .unwrap();
    let lamp = sim
        .registry_mut()
        .intern("minecraft:redstone_lamp[lit=false]")
        .unwrap();
    intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
    }

    for x in 0..=15 {
        for z in 0..=17 {
            sim.world_mut().set(Pos::new(x, 0, z), stone);
        }
    }

    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    // 4 independent 2-input logic slices stacked along Z (each has De Morgan AND + 3 repeater stages)
    for slice in 0..4 {
        let z0 = 1 + slice * 4;
        let z1 = z0 + 2;
        let zm = z0 + 1;
        inputs.push(Pos::new(1, 1, z0));
        inputs.push(Pos::new(1, 1, z1));
        sim.place_block(Pos::new(1, 1, z0), lever);
        sim.place_block(Pos::new(1, 1, z1), lever);

        // Two inverted input pipelines
        sim.place_block(Pos::new(2, 1, z0), rep);
        sim.place_block(Pos::new(3, 1, z0), stone);
        sim.place_block(Pos::new(4, 1, z0), torch);
        sim.place_block(Pos::new(2, 1, z1), rep);
        sim.place_block(Pos::new(3, 1, z1), stone);
        sim.place_block(Pos::new(4, 1, z1), torch);

        // Merge via dust bus -> inverter -> 3-repeater delay pipeline -> lamp
        for z in z0..=z1 {
            sim.place_block(Pos::new(5, 1, z), wire);
        }
        sim.place_block(Pos::new(6, 1, zm), rep);
        sim.place_block(Pos::new(7, 1, zm), stone);
        sim.place_block(Pos::new(8, 1, zm), torch);
        sim.place_block(Pos::new(9, 1, zm), rep);
        sim.place_block(Pos::new(10, 1, zm), rep);
        sim.place_block(Pos::new(11, 1, zm), rep);
        let lamp_pos = Pos::new(12, 1, zm);
        sim.place_block(lamp_pos, lamp);
        outputs.push(lamp_pos);
    }

    sim.run_until_quiescent(40);
    sim.discard_recording();
    (sim, inputs, outputs)
}

/// Build a 12-repeater 3-branch redstone circuit initialized at slow `delay=4`
/// (fails a 14-tick deadline; GA must tighten all 12 repeaters to `delay=1`).
fn make_12_repeater_ga_rig(origin: [i32; 3]) -> (Simulation, Bounds) {
    let bounds = Bounds::new(Pos::new(0, 0, 0), Pos::new(10, 2, 8));
    let mut sim = Simulation::new(bounds);
    let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
    let lever = sim
        .registry_mut()
        .intern("minecraft:lever[face=floor,facing=east,powered=false]")
        .unwrap();
    let rep4 = sim
        .registry_mut()
        .intern("minecraft:repeater[delay=4,facing=west,locked=false,powered=false]")
        .unwrap();
    let lamp = sim
        .registry_mut()
        .intern("minecraft:redstone_lamp[lit=false]")
        .unwrap();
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

    for x in 0..=9 {
        for z in 0..=7 {
            sim.world_mut().set(Pos::new(x, 0, z), stone);
        }
    }
    for branch in 0..3 {
        let z = 1 + branch * 2;
        sim.world_mut().set(Pos::new(1, 1, z), lever);
        for x in 2..=5 {
            sim.world_mut().set(Pos::new(x, 1, z), rep4);
        }
        sim.world_mut().set(Pos::new(6, 1, z), lamp);
    }
    sim.discard_recording();
    (sim, bounds)
}

fn run_naive_unpooled_fuzz<F>(
    base: &Scenario,
    count: usize,
    threads: usize,
    checks: &CheckSet,
    make_sim: F,
) -> (f64, usize)
where
    F: Fn([i32; 3]) -> (Simulation, Bounds) + Sync,
{
    let t0 = Instant::now();
    let next = AtomicUsize::new(0);
    let failed = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let idx = next.fetch_add(1, Ordering::Relaxed);
                if idx >= count {
                    break;
                }
                let mut scen = base.clone();
                scen.rng_seed = Some(idx as i64);
                let (mut sim, bounds) = make_sim(scen.origin);
                if scen.warmup_ticks > 0 {
                    sim.run(scen.warmup_ticks);
                }
                let baseline = Baseline::capture(&sim, bounds);
                let summary = execute_scenario(&mut sim, &scen);
                if checks.verify(&sim, &baseline, &summary).is_err() {
                    failed.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });
    let secs = t0.elapsed().as_secs_f64();
    (count as f64 / secs, failed.load(Ordering::Relaxed))
}

fn main() {
    let hw_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    println!("====================================================================");
    println!("  mc-lab Mass-Parallel Benchmark ({hw_threads} hardware threads)");
    println!("====================================================================\n");

    // ------------------------------------------------------------------------
    // 1. 10,000-Seed Checkpoint-Pooled Mass Fuzzer vs Naive Rebuild
    // ------------------------------------------------------------------------
    println!("[1/3] 10,000-Seed Shulker Dropper Trajectory Fuzzing Sweep");
    let base_scen = Scenario {
        schematic: Some("dropper_catch_rig".into()),
        origin: [0, 0, 0],
        rng_seed: None,
        warmup_ticks: 2,
        actions: vec![TimedAction {
            tick: 0,
            action: Action::UseBlock { pos: [0, 2, 2] },
        }],
        settle_ticks: 60,
        stop_on_quiescent: false,
        label: None,
    };
    let fuzz_checks = CheckSet::new()
        .with(NoRefusal)
        .with(ItemConservation)
        .with(NoLingeringItems { max_allowed: 0 });

    let pooled_report = MassFuzzer::new()
        .with_threads(hw_threads)
        .with_chunk_size(32)
        .fuzz_seed_range(&base_scen, 0, 10_000, &fuzz_checks, make_dropper_catch_rig);

    let naive_count = 1_000usize;
    let (naive_seeds_per_sec, naive_failed) = run_naive_unpooled_fuzz(
        &base_scen,
        naive_count,
        hw_threads,
        &fuzz_checks,
        make_dropper_catch_rig,
    );
    let speedup = pooled_report.seeds_per_sec / naive_seeds_per_sec.max(1e-9);

    print!("{}", pooled_report.format_summary());
    println!(
        "  Compact rig (6x5x5) naive rebuild ({naive_count} seeds, {naive_failed} fails): {:.1} seeds/s -> Pooled speedup: {:.2}x",
        naive_seeds_per_sec, speedup
    );

    // Also measure a realistic storage-hall bounding box (32x16x32) to show
    // how checkpoint-pooling amortizes world construction & Baseline::capture!
    let make_hall_rig = |origin: [i32; 3]| make_dropper_catch_rig_sized(origin, 31, 15, 31);
    let hall_pooled = MassFuzzer::new()
        .with_threads(hw_threads)
        .with_chunk_size(32)
        .fuzz_seed_range(&base_scen, 0, 10_000, &fuzz_checks, make_hall_rig);
    let (hall_naive_sps, _) =
        run_naive_unpooled_fuzz(&base_scen, 256, hw_threads, &fuzz_checks, make_hall_rig);
    println!(
        "  Realistic storage-hall (32x16x32, 10k seeds): Pooled {:.1} seeds/s ({:.1} ms) vs Naive {:.1} seeds/s -> Speedup: {:.2}x\n",
        hall_pooled.seeds_per_sec,
        hall_pooled.elapsed_ms,
        hall_naive_sps,
        hall_pooled.seeds_per_sec / hall_naive_sps.max(1e-9)
    );

    // ------------------------------------------------------------------------
    // 2. 64-Lane & 256-Lane Bit-Sliced SIMD Circuit Evaluation
    // ------------------------------------------------------------------------
    println!("[2/3] 64-Lane & 256-Lane (4x64 Unrolled) Bit-Sliced SIMD Logic Evaluator");
    let (logic_sim, logic_in, logic_out) = make_logic_benchmark_circuit();
    let circuit = SimdCircuit::compile(&logic_sim, &logic_in, &logic_out).unwrap();
    let space = GeneSpace::discover(&logic_sim, false);
    println!(
        "  Compiled circuit: {} active gates, {} inputs, {} outputs, {} comb ops, {} repeater genes (pure_digital={})",
        circuit.node_count(),
        circuit.num_inputs(),
        circuit.num_outputs(),
        circuit.combinational_ops(),
        space.len(),
        circuit.is_pure_digital()
    );

    // 2a. Combinational 256-lane (4x64 unrolled) parallel throughput
    let comb_batches_per_iter = 4_096usize; // 4096 * 256 = 1,048,576 input vectors!
    let mut seed: u64 = 0xD1B5_4A32_D192_ED03;
    let mut next_u64 = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed
    };
    let comb_batches: Vec<Vec<[u64; 4]>> = (0..comb_batches_per_iter)
        .map(|_| {
            (0..circuit.num_inputs())
                .map(|_| [next_u64(), next_u64(), next_u64(), next_u64()])
                .collect()
        })
        .collect();

    // Multi-core & single-core 256-lane combinational sweep (512 rounds = 536.87M vectors)
    let rounds = 512usize;
    let total_comb_evals = (comb_batches_per_iter * 256 * rounds) as f64;
    let total_gate_evals = total_comb_evals * (circuit.node_count() as f64);

    let run_comb_interp = |threads: usize| -> (f64, usize) {
        let t_comb = Instant::now();
        let checksum = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for tid in 0..threads {
                let batches = &comb_batches;
                let circ = &circuit;
                let chk = &checksum;
                scope.spawn(move || {
                    let mut scratch = Vec::new();
                    let mut out_buf = vec![[0u64; 4]; circ.num_outputs()];
                    let mut acc = 0u64;
                    let start = (tid * batches.len()) / threads;
                    let end = ((tid + 1) * batches.len()) / threads;
                    for r in 0..rounds {
                        for b in &batches[start..end] {
                            let _ = circ.eval_combinational_256_with_scratch(
                                black_box(b),
                                &mut out_buf,
                                &mut scratch,
                            );
                            acc = acc.wrapping_add(
                                black_box(out_buf[0][0])
                                    ^ (r as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15),
                            );
                        }
                    }
                    chk.fetch_add(acc as usize, Ordering::Relaxed);
                });
            }
        });
        (t_comb.elapsed().as_secs_f64(), checksum.load(Ordering::Relaxed))
    };

    let (comb_1c_secs, comb_1c_chk) = run_comb_interp(1);
    let (comb_secs, comb_chk) = run_comb_interp(hw_threads);
    println!(
        "  [Interp] Combinational 256-lane SIMD ({:.2}M vectors):",
        total_comb_evals / 1e6
    );
    println!(
        "    1-core  : {:.2} ms | {:.2}M circuit-evals/s ({:.2}B gate-evals/s) chk={:#x}",
        comb_1c_secs * 1000.0,
        total_comb_evals / comb_1c_secs / 1e6,
        total_gate_evals / comb_1c_secs / 1e9,
        comb_1c_chk & 0xFFFF
    );
    println!(
        "    {hw_threads}-core : {:.2} ms | {:.2}M circuit-evals/s ({:.2}B gate-evals/s) chk={:#x}",
        comb_secs * 1000.0,
        total_comb_evals / comb_secs / 1e6,
        total_gate_evals / comb_secs / 1e9,
        comb_chk & 0xFFFF
    );

    #[cfg(feature = "jit")]
    let jit_circuit = {
        let t_compile = Instant::now();
        let jit = circuit.compile_jit().expect("compile JitSimdCircuit");
        println!(
            "  [JIT] Compiled native Cranelift SIMD kernels ({} bytes in {:.2} ms)",
            jit.code_bytes(),
            t_compile.elapsed().as_secs_f64() * 1000.0
        );

        let n_in = circuit.num_inputs();
        let n_out = circuit.num_outputs();
        let flat_in: Vec<[u64; 4]> = comb_batches.iter().flatten().copied().collect();

        let run_comb_jit = |threads: usize| -> (f64, usize) {
            let t_jit = Instant::now();
            let checksum = AtomicUsize::new(0);
            std::thread::scope(|scope| {
                for tid in 0..threads {
                    let start = (tid * comb_batches_per_iter) / threads;
                    let end = ((tid + 1) * comb_batches_per_iter) / threads;
                    let blocks = end - start;
                    let in_slice = &flat_in[start * n_in..end * n_in];
                    let jit_ref = &jit;
                    let chk = &checksum;
                    scope.spawn(move || {
                        let mut out_flat = vec![[0u64; 4]; blocks * n_out];
                        let mut acc = 0u64;
                        for r in 0..rounds {
                            let _ = jit_ref.eval_combinational_256_flat(
                                black_box(in_slice),
                                &mut out_flat,
                                blocks,
                            );
                            let r_mix = (r as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                            for b in 0..blocks {
                                acc = acc.wrapping_add(black_box(out_flat[b * n_out][0]) ^ r_mix);
                            }
                        }
                        chk.fetch_add(acc as usize, Ordering::Relaxed);
                    });
                }
            });
            (t_jit.elapsed().as_secs_f64(), checksum.load(Ordering::Relaxed))
        };

        let (jit_comb_1c_secs, jit_comb_1c_chk) = run_comb_jit(1);
        let (jit_comb_secs, jit_comb_chk) = run_comb_jit(hw_threads);
        assert_eq!(
            jit_comb_1c_chk, comb_1c_chk,
            "JIT 1-core combinational checksum must match interpreter bit-for-bit"
        );
        assert_eq!(
            jit_comb_chk, comb_chk,
            "JIT multi-core combinational checksum must match interpreter bit-for-bit"
        );
        println!(
            "  [JIT]    Combinational 256-lane Cranelift NEON/SSE2 ({:.2}M vectors, bit-exact chk={:#x}):",
            total_comb_evals / 1e6,
            jit_comb_chk & 0xFFFF
        );
        println!(
            "    1-core  : {:.2} ms | {:.2}M circuit-evals/s ({:.2}B gate-evals/s) -> {:.2}x vs Interp",
            jit_comb_1c_secs * 1000.0,
            total_comb_evals / jit_comb_1c_secs / 1e6,
            total_gate_evals / jit_comb_1c_secs / 1e9,
            comb_1c_secs / jit_comb_1c_secs
        );
        println!(
            "    {hw_threads}-core : {:.2} ms | {:.2}M circuit-evals/s ({:.2}B gate-evals/s) -> {:.2}x vs Interp",
            jit_comb_secs * 1000.0,
            total_comb_evals / jit_comb_secs / 1e6,
            total_gate_evals / jit_comb_secs / 1e9,
            comb_secs / jit_comb_secs
        );
        jit
    };

    // 2b. Sequential 64-lane & 256-lane mutated-variant evaluation throughput
    let num_variants = 262_144usize; // 4,096 batches of 64 (or 1,024 batches of 256) mutated genomes!
    let ticks_per_variant = 40u64;
    let total_circuit_ticks = (num_variants as u64) * ticks_per_variant;
    let variants: Vec<Genome> = (0..num_variants)
        .map(|i| Genome {
            alleles: (0..space.len())
                .map(|g| ((i.wrapping_mul(31) + g * 7) & 3) as u8)
                .collect(),
        })
        .collect();

    let run_seq_interp = |threads: usize| -> (f64, u64) {
        let t_seq = Instant::now();
        let seq_res: Vec<u64> = eval_genomes_simd_parallel(
            &circuit,
            &space,
            &variants,
            threads,
            |circ, state, active| {
                for i in 0..circ.num_inputs() {
                    state.set_input_mask(circ, i, !0u64);
                }
                state.run(circ, ticks_per_variant);
                let out0 = black_box(state.output_mask(circ, 0));
                (0..active).map(|lane| (out0 >> lane) & 1).collect()
            },
        );
        (t_seq.elapsed().as_secs_f64(), seq_res.iter().sum())
    };

    let (seq_1c_secs, lit_1c) = run_seq_interp(1);
    let (seq_secs, lit_count) = run_seq_interp(hw_threads);
    assert_eq!(lit_1c, lit_count);
    println!(
        "  [Interp] Sequential 64-lane mutated variants ({num_variants} variants x {ticks_per_variant} ticks, lit={lit_count}):"
    );
    println!(
        "    1-core  : {:.2} ms | {:.2}M circuit-ticks/s | {:.2}k variants/s",
        seq_1c_secs * 1000.0,
        (total_circuit_ticks as f64) / seq_1c_secs / 1e6,
        (num_variants as f64) / seq_1c_secs / 1e3
    );
    println!(
        "    {hw_threads}-core : {:.2} ms | {:.2}M circuit-ticks/s | {:.2}k variants/s",
        seq_secs * 1000.0,
        (total_circuit_ticks as f64) / seq_secs / 1e6,
        (num_variants as f64) / seq_secs / 1e3
    );

    #[cfg(feature = "jit")]
    {
        let run_seq_jit64 = |threads: usize| -> (f64, u64) {
            let t_seq = Instant::now();
            let seq_res: Vec<u64> = eval_genomes_jit_simd_parallel(
                &jit_circuit,
                &space,
                &variants,
                threads,
                |jit, state, active| {
                    for i in 0..jit.num_inputs() {
                        state.set_input_mask(jit, i, !0u64);
                    }
                    state.run(jit, ticks_per_variant);
                    let out0 = black_box(state.output_mask(jit, 0));
                    (0..active).map(|lane| (out0 >> lane) & 1).collect()
                },
            );
            (t_seq.elapsed().as_secs_f64(), seq_res.iter().sum())
        };

        let (j64_1c_secs, j64_lit_1c) = run_seq_jit64(1);
        let (j64_secs, j64_lit) = run_seq_jit64(hw_threads);
        assert_eq!(j64_lit_1c, lit_count, "JIT64 1-core lit mismatch");
        assert_eq!(j64_lit, lit_count, "JIT64 multi-core lit mismatch");
        println!(
            "  [JIT-64] Sequential 64-lane Cranelift JIT ({num_variants} variants x {ticks_per_variant} ticks, bit-exact lit={j64_lit}):"
        );
        println!(
            "    1-core  : {:.2} ms | {:.2}M circuit-ticks/s | {:.2}k variants/s -> {:.2}x vs Interp",
            j64_1c_secs * 1000.0,
            (total_circuit_ticks as f64) / j64_1c_secs / 1e6,
            (num_variants as f64) / j64_1c_secs / 1e3,
            seq_1c_secs / j64_1c_secs
        );
        println!(
            "    {hw_threads}-core : {:.2} ms | {:.2}M circuit-ticks/s | {:.2}k variants/s -> {:.2}x vs Interp",
            j64_secs * 1000.0,
            (total_circuit_ticks as f64) / j64_secs / 1e6,
            (num_variants as f64) / j64_secs / 1e3,
            seq_secs / j64_secs
        );

        let run_seq_jit256 = |threads: usize| -> (f64, u64) {
            let t_seq = Instant::now();
            let seq_res: Vec<u64> = eval_genomes_jit_simd256_parallel(
                &jit_circuit,
                &space,
                &variants,
                threads,
                |jit, state, active| {
                    for i in 0..jit.num_inputs() {
                        state.set_input_256(jit, i, [!0u64; 4]);
                    }
                    state.run(jit, ticks_per_variant);
                    let out0 = black_box(state.output_256(jit, 0));
                    (0..active)
                        .map(|lane| (out0[lane >> 6] >> (lane & 63)) & 1)
                        .collect()
                },
            );
            (t_seq.elapsed().as_secs_f64(), seq_res.iter().sum())
        };

        let (j256_1c_secs, j256_lit_1c) = run_seq_jit256(1);
        let (j256_secs, j256_lit) = run_seq_jit256(hw_threads);
        assert_eq!(j256_lit_1c, lit_count, "JIT256 1-core lit mismatch");
        assert_eq!(j256_lit, lit_count, "JIT256 multi-core lit mismatch");
        println!(
            "  [JIT-256] Sequential 256-lane Cranelift NEON/SSE2 ({num_variants} variants x {ticks_per_variant} ticks, bit-exact lit={j256_lit}):"
        );
        println!(
            "    1-core  : {:.2} ms | {:.2}M circuit-ticks/s | {:.2}k variants/s -> {:.2}x vs Interp",
            j256_1c_secs * 1000.0,
            (total_circuit_ticks as f64) / j256_1c_secs / 1e6,
            (num_variants as f64) / j256_1c_secs / 1e3,
            seq_1c_secs / j256_1c_secs
        );
        println!(
            "    {hw_threads}-core : {:.2} ms | {:.2}M circuit-ticks/s | {:.2}k variants/s -> {:.2}x vs Interp\n",
            j256_secs * 1000.0,
            (total_circuit_ticks as f64) / j256_secs / 1e6,
            (num_variants as f64) / j256_secs / 1e3,
            seq_secs / j256_secs
        );
    }
    #[cfg(not(feature = "jit"))]
    println!();

    // ------------------------------------------------------------------------
    // 3. Parallel GA Evolution Benchmark (Pooled mc-tick GA vs 64-Lane SIMD GA)
    // ------------------------------------------------------------------------
    println!("[3/3] Parallel GA Evolution on 12-Repeater 3-Branch Circuit");
    let ga_scenario = Scenario {
        origin: [0, 0, 0],
        warmup_ticks: 0,
        actions: vec![
            TimedAction {
                tick: 0,
                action: Action::UseBlock { pos: [1, 1, 1] },
            },
            TimedAction {
                tick: 0,
                action: Action::UseBlock { pos: [1, 1, 3] },
            },
            TimedAction {
                tick: 0,
                action: Action::UseBlock { pos: [1, 1, 5] },
            },
        ],
        settle_ticks: 14,
        stop_on_quiescent: true,
        ..Scenario::default()
    };
    let all_lamps_lit = FnCheck::new("all_lamps_lit", |sim, _base, _sum| {
        for z in [1, 3, 5] {
            let sid = sim.world().get(Pos::new(6, 1, z));
            let desc = sim.registry().descriptor(sid).unwrap_or("");
            if !desc.contains("lit=true") {
                return Err(format!("lamp(6,1,{z}) stayed `{desc}`"));
            }
        }
        Ok(())
    });
    let ga_checks = CheckSet::new()
        .with(NoRefusal)
        .with(MustSettle)
        .with(all_lamps_lit);

    let ga_cfg = EvolutionConfig {
        population: 64,
        generations: 16,
        threads: hw_threads,
        ..EvolutionConfig::default()
    };
    let engine = EvolutionEngine::new(ga_cfg.clone());
    let mc_report = engine.evolve(&[ga_scenario], &ga_checks, make_12_repeater_ga_rig);
    println!(
        "  Pooled mc-tick GA : {} evals in {:.1} ms ({:.1} evals/s, {:.0} agg TPS) | baseline_pass={} -> best_pass={} | delay_sum {} -> {} | settle_ticks {} -> {}",
        mc_report.total_evaluations,
        mc_report.elapsed_ms,
        mc_report.evals_per_sec,
        mc_report.aggregate_tps,
        mc_report.baseline.all_passed(),
        mc_report.best.all_passed(),
        mc_report.baseline.delay_sum,
        mc_report.best.delay_sum,
        mc_report.baseline.total_settle_ticks,
        mc_report.best.total_settle_ticks,
    );

    let (mut ga_sim, _) = make_12_repeater_ga_rig([0, 0, 0]);
    let ga_space = GeneSpace::discover(&ga_sim, false);
    let ga_circuit = SimdCircuit::compile_auto(&ga_sim).unwrap();
    let simd_ga_scenario = SimdEvalScenario {
        inputs: vec![
            SimdTimedInput {
                tick: 0,
                input_index: 0,
                powered: true,
            },
            SimdTimedInput {
                tick: 0,
                input_index: 1,
                powered: true,
            },
            SimdTimedInput {
                tick: 0,
                input_index: 2,
                powered: true,
            },
        ],
        settle_ticks: 14,
        require_settle: true,
        expected_outputs: vec![
            SimdOutputExpectation {
                output_index: 0,
                expected_on: true,
            },
            SimdOutputExpectation {
                output_index: 1,
                expected_on: true,
            },
            SimdOutputExpectation {
                output_index: 2,
                expected_on: true,
            },
        ],
    };
    let simd_engine_1c = EvolutionEngine::new(EvolutionConfig {
        population: 256,
        generations: 20,
        threads: 1,
        ..EvolutionConfig::default()
    });
    let simd_engine = EvolutionEngine::new(EvolutionConfig {
        population: 256,
        generations: 20,
        threads: hw_threads,
        ..EvolutionConfig::default()
    });
    let interp_ga_1c = simd_engine_1c.evolve_simd_interpreter(
        &ga_circuit,
        &ga_space,
        std::slice::from_ref(&simd_ga_scenario),
    );
    let interp_ga = simd_engine.evolve_simd_interpreter(
        &ga_circuit,
        &ga_space,
        std::slice::from_ref(&simd_ga_scenario),
    );
    println!(
        "  [Interp] 64-Lane SIMD GA (1-core)  : {} evals in {:.2} ms ({:.1} evals/s, {:.2}M circuit-ticks/s)",
        interp_ga_1c.total_evaluations,
        interp_ga_1c.elapsed_ms,
        interp_ga_1c.evals_per_sec,
        interp_ga_1c.aggregate_tps / 1e6,
    );
    println!(
        "  [Interp] 64-Lane SIMD GA ({hw_threads}-core) : {} evals in {:.2} ms ({:.1} evals/s, {:.2}M circuit-ticks/s) | baseline_pass={} -> best_pass={} | delay_sum {} -> {} | settle_ticks {} -> {}",
        interp_ga.total_evaluations,
        interp_ga.elapsed_ms,
        interp_ga.evals_per_sec,
        interp_ga.aggregate_tps / 1e6,
        interp_ga.baseline.all_passed(),
        interp_ga.best.all_passed(),
        interp_ga.baseline.delay_sum,
        interp_ga.best.delay_sum,
        interp_ga.baseline.total_settle_ticks,
        interp_ga.best.total_settle_ticks,
    );

    #[cfg(feature = "jit")]
    let simd_report = {
        let ga_jit = ga_circuit.compile_jit().expect("compile GA JitSimdCircuit");
        let jit_ga_1c = simd_engine_1c.evolve_simd_jit(
            &ga_jit,
            &ga_space,
            std::slice::from_ref(&simd_ga_scenario),
        );
        let jit_ga = simd_engine.evolve_simd_jit(
            &ga_jit,
            &ga_space,
            std::slice::from_ref(&simd_ga_scenario),
        );
        assert_eq!(jit_ga_1c.best_genome, interp_ga.best_genome);
        assert_eq!(jit_ga.best_genome, interp_ga.best_genome);
        assert_eq!(jit_ga.total_evaluations, interp_ga.total_evaluations);
        println!(
            "  [JIT]    64-Lane SIMD GA (1-core)  : {} evals in {:.2} ms ({:.1} evals/s, {:.2}M circuit-ticks/s) -> {:.2}x vs Interp",
            jit_ga_1c.total_evaluations,
            jit_ga_1c.elapsed_ms,
            jit_ga_1c.evals_per_sec,
            jit_ga_1c.aggregate_tps / 1e6,
            interp_ga_1c.elapsed_ms / jit_ga_1c.elapsed_ms.max(1e-9),
        );
        println!(
            "  [JIT]    64-Lane SIMD GA ({hw_threads}-core) : {} evals in {:.2} ms ({:.1} evals/s, {:.2}M circuit-ticks/s) -> {:.2}x vs Interp",
            jit_ga.total_evaluations,
            jit_ga.elapsed_ms,
            jit_ga.evals_per_sec,
            jit_ga.aggregate_tps / 1e6,
            interp_ga.elapsed_ms / jit_ga.elapsed_ms.max(1e-9),
        );
        let jit_e2e = simd_engine.evolve_simd(
            &ga_circuit,
            &ga_space,
            std::slice::from_ref(&simd_ga_scenario),
        );
        println!(
            "  [JIT e2e incl. compile] ({hw_threads}-core) : {} evals in {:.2} ms ({:.1} evals/s) -> {:.2}x vs Interp",
            jit_e2e.total_evaluations,
            jit_e2e.elapsed_ms,
            jit_e2e.evals_per_sec,
            interp_ga.elapsed_ms / jit_e2e.elapsed_ms.max(1e-9),
        );
        jit_ga
    };
    #[cfg(not(feature = "jit"))]
    let simd_report = interp_ga;

    println!(
        "  SIMD GA vs Pooled mc-tick GA throughput speedup: {:.1}x",
        simd_report.evals_per_sec / mc_report.evals_per_sec.max(1e-9)
    );

    // Cross-verify SIMD GA champion on full vanilla mc-tick!
    let resolved = ga_space.prepare_simulation(&mut ga_sim, [0, 0, 0]);
    ga_space.apply_resolved(&mut ga_sim, &resolved, &simd_report.best_genome);
    for z in [1, 3, 5] {
        ga_sim.use_block(Pos::new(1, 1, z));
    }
    let stop = ga_sim.run_until_quiescent(14);
    let all_lit = [1, 3, 5].iter().all(|&z| {
        ga_sim
            .registry()
            .descriptor(ga_sim.world().get(Pos::new(6, 1, z)))
            .is_some_and(|d| d.contains("lit=true"))
    });
    println!(
        "  Vanilla mc-tick verification of SIMD champion: stop={stop:?}, all_lamps_lit={all_lit}"
    );
    assert!(all_lit, "SIMD champion must pass vanilla mc-tick verification");
}
