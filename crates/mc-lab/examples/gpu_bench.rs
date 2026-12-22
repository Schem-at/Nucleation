//! Release benchmark comparing Real GPU Compute (`wgpu` / Apple Metal WGSL)
//! against Multi-Core CPU 256-Lane / 64-Lane Bit-Sliced SIMD in `mc-lab`.
//!
//! Run with:
//! `cargo run --release -p mc-lab --features gpu --example gpu_bench`

use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use mc_lab::{
    eval_genomes_simd_parallel, evolve_gpu, EvolutionConfig, EvolutionEngine, GeneSpace, Genome,
    GpuSimdEvaluator, GpuTimedInput, GpuVariantWord, SimdCircuit, SimdEvalScenario,
    SimdOutputExpectation, SimdTimedInput,
};
use mc_tick::{intern_companions, register_all, Bounds, Pos, Simulation};

/// 8-input, 4-output multi-stage logic circuit (32 active gates, 24 repeaters,
/// 12 torches, 4 lamps) identical to `mass_bench`.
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
    for slice in 0..4 {
        let z0 = 1 + slice * 4;
        let z1 = z0 + 2;
        let zm = z0 + 1;
        inputs.push(Pos::new(1, 1, z0));
        inputs.push(Pos::new(1, 1, z1));
        sim.place_block(Pos::new(1, 1, z0), lever);
        sim.place_block(Pos::new(1, 1, z1), lever);

        sim.place_block(Pos::new(2, 1, z0), rep);
        sim.place_block(Pos::new(3, 1, z0), stone);
        sim.place_block(Pos::new(4, 1, z0), torch);
        sim.place_block(Pos::new(2, 1, z1), rep);
        sim.place_block(Pos::new(3, 1, z1), stone);
        sim.place_block(Pos::new(4, 1, z1), torch);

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

/// 12-repeater 3-branch circuit initialized at slow `delay=4` (fails 14-tick deadline).
fn make_12_repeater_ga_rig() -> Simulation {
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
        register_all(sim.registry_mut(), &mut table);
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
    sim
}

fn main() {
    let hw_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    let (logic_sim, logic_in, logic_out) = make_logic_benchmark_circuit();
    let circuit = SimdCircuit::compile(&logic_sim, &logic_in, &logic_out).unwrap();
    let space = GeneSpace::discover(&logic_sim, false);
    let gpu = GpuSimdEvaluator::compile(&circuit).expect("GPU initialization failed");

    println!("========================================================================");
    println!("  mc-lab GPU Compute Benchmark (wgpu WGSL vs CPU Bit-Sliced SIMD)");
    println!(
        "  GPU Adapter : {} ({})",
        gpu.adapter_name(),
        gpu.backend_name()
    );
    println!("  CPU Threads : {hw_threads} hardware threads");
    println!(
        "  Circuit     : {} active gates, {} inputs, {} outputs, {} repeater genes (pure_digital={})",
        circuit.node_count(),
        circuit.num_inputs(),
        circuit.num_outputs(),
        space.len(),
        circuit.is_pure_digital()
    );
    println!("========================================================================\n");

    // ------------------------------------------------------------------------
    // 1. Combinational Evaluation: GPU 32-Lane/Thread vs CPU 256-Lane SIMD
    // ------------------------------------------------------------------------
    println!("[1/3] Combinational Evaluation (65,536 GPU threads = 2,097,152 parallel vectors)");
    let num_words = 65_536usize; // 65,536 * 32 = 2,097,152 vectors!
    let n_in = circuit.num_inputs();
    let n_out = circuit.num_outputs();
    let mut seed: u64 = 0xD1B5_4A32_D192_ED03;
    let mut next_u32 = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 32) as u32
    };
    let mut gpu_in = vec![0u32; n_in * num_words];
    for slot in &mut gpu_in {
        *slot = next_u32();
    }

    // Warm up Metal pipeline & buffer cache.
    let warmup_out = gpu.eval_combinational_gpu(&gpu_in, num_words).unwrap();

    // Verify 100% bit-exact parity across the first 4,096 vectors vs CPU 256-lane SIMD!
    let mut cpu_out_check = vec![[0u64; 4]; n_out];
    for batch_idx in 0..16usize {
        let mut in256 = vec![[0u64; 4]; n_in];
        for i in 0..n_in {
            for w in 0..4 {
                let lo = u64::from(gpu_in[i * num_words + batch_idx * 8 + w * 2]);
                let hi = u64::from(gpu_in[i * num_words + batch_idx * 8 + w * 2 + 1]);
                in256[i][w] = lo | (hi << 32);
            }
        }
        circuit
            .eval_combinational_256(&in256, &mut cpu_out_check)
            .unwrap();
        for o in 0..n_out {
            for w in 0..4 {
                let lo = u64::from(warmup_out[o * num_words + batch_idx * 8 + w * 2]);
                let hi = u64::from(warmup_out[o * num_words + batch_idx * 8 + w * 2 + 1]);
                assert_eq!(
                    lo | (hi << 32),
                    cpu_out_check[o][w],
                    "GPU vs CPU combinational parity mismatch!"
                );
            }
        }
    }

    // Single-dispatch end-to-end (upload + Metal dispatch + readback) for 2,097,152 vectors.
    let t_gpu_e2e = Instant::now();
    let e2e_out = black_box(gpu.eval_combinational_gpu(&gpu_in, num_words).unwrap());
    let gpu_e2e_secs = t_gpu_e2e.elapsed().as_secs_f64();
    let vecs_single = (num_words * 32) as f64;
    println!(
        "  GPU Single Dispatch (end-to-end 2.10M vectors in {:.2} ms, chk={:#x}):",
        gpu_e2e_secs * 1000.0,
        e2e_out[0] & 0xFFFF
    );
    println!(
        "    -> {:.2}M circuit-evals/s ({:.2}B gate-evals/s)",
        vecs_single / gpu_e2e_secs / 1e6,
        vecs_single * (circuit.node_count() as f64) / gpu_e2e_secs / 1e9
    );

    // Sustained GPU compute throughput (128 back-to-back dispatches = 268.44M vectors in 1 submission).
    let gpu_repeats = 128usize;
    let t_gpu_sust = Instant::now();
    let sust_out = black_box(
        gpu.eval_combinational_gpu_repeated(&gpu_in, num_words, gpu_repeats)
            .unwrap(),
    );
    let gpu_sust_secs = t_gpu_sust.elapsed().as_secs_f64();
    let vecs_sust = (num_words * 32 * gpu_repeats) as f64;
    println!(
        "  GPU Sustained Compute ({:.2}M vectors in {:.2} ms, chk={:#x}):",
        vecs_sust / 1e6,
        gpu_sust_secs * 1000.0,
        sust_out[0] & 0xFFFF
    );
    println!(
        "    -> {:.2}B circuit-evals/s ({:.2}B gate-evals/s)",
        vecs_sust / gpu_sust_secs / 1e9,
        vecs_sust * (circuit.node_count() as f64) / gpu_sust_secs / 1e9
    );

    // CPU 256-lane SIMD multi-core baseline (268.44M vectors = 8,192 batches * 256 * 128 rounds).
    let cpu_batches: Vec<Vec<[u64; 4]>> = (0..8_192usize)
        .map(|b| {
            (0..n_in)
                .map(|i| {
                    let mut arr = [0u64; 4];
                    for (w, slot) in arr.iter_mut().enumerate() {
                        let lo = u64::from(gpu_in[i * num_words + b * 8 + w * 2]);
                        let hi = u64::from(gpu_in[i * num_words + b * 8 + w * 2 + 1]);
                        *slot = lo | (hi << 32);
                    }
                    arr
                })
                .collect()
        })
        .collect();
    let cpu_rounds = 128usize;
    let t_cpu_comb = Instant::now();
    let cpu_chk = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for tid in 0..hw_threads {
            let batches = &cpu_batches;
            let circ = &circuit;
            let chk = &cpu_chk;
            scope.spawn(move || {
                let mut scratch = Vec::new();
                let mut out_buf = vec![[0u64; 4]; circ.num_outputs()];
                let mut acc = 0u64;
                let start = (tid * batches.len()) / hw_threads;
                let end = ((tid + 1) * batches.len()) / hw_threads;
                for r in 0..cpu_rounds {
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
    let cpu_comb_secs = t_cpu_comb.elapsed().as_secs_f64();
    let cpu_comb_evals = (cpu_batches.len() * 256 * cpu_rounds) as f64;
    println!(
        "  CPU 256-Lane SIMD ({:.2}M vectors in {:.2} ms across {hw_threads} cores, chk={:#x}):",
        cpu_comb_evals / 1e6,
        cpu_comb_secs * 1000.0,
        cpu_chk.load(Ordering::Relaxed) & 0xFFFF
    );
    println!(
        "    -> {:.2}B circuit-evals/s ({:.2}B gate-evals/s) | GPU Sustained vs CPU: {:.2}x\n",
        cpu_comb_evals / cpu_comb_secs / 1e9,
        cpu_comb_evals * (circuit.node_count() as f64) / cpu_comb_secs / 1e9,
        (vecs_sust / gpu_sust_secs) / (cpu_comb_evals / cpu_comb_secs)
    );

    // ------------------------------------------------------------------------
    // 2. Sequential Mutated Repeater-Delay Variants: GPU vs CPU 64-Lane SIMD
    // ------------------------------------------------------------------------
    println!("[2/3] Sequential Mutated Repeater-Delay Variants (40 game ticks/variant)");
    let num_variants = 262_144usize; // 8,192 GPU threads * 32 lanes
    let ticks = 40usize;
    let variants: Vec<Genome> = (0..num_variants)
        .map(|i| Genome {
            alleles: (0..space.len())
                .map(|g| ((i.wrapping_mul(31) + g * 7) & 3) as u8)
                .collect(),
        })
        .collect();
    let gpu_variant_words = GpuVariantWord::pack_genomes(&gpu, &space, &variants);
    let timed_all_on: Vec<GpuTimedInput> = (0..n_in)
        .map(|i| GpuTimedInput::broadcast(0, i as u32, true))
        .collect();

    // Warmup sequential shader & buffers.
    let _ = gpu
        .eval_sequential_variants_gpu(&gpu_variant_words[..64], &timed_all_on, ticks, &[0])
        .unwrap();

    // Timed GPU 262,144 variants x 40 ticks
    let t_gpu_seq = Instant::now();
    let gpu_seq_out = gpu
        .eval_sequential_variants_gpu(&gpu_variant_words, &timed_all_on, ticks, &[0])
        .unwrap();
    let gpu_seq_secs = t_gpu_seq.elapsed().as_secs_f64();
    let gpu_lit: u64 = gpu_seq_out.iter().map(|w| u64::from(w.count_ones())).sum();
    let total_ticks_262k = (num_variants as f64) * (ticks as f64);

    // Timed CPU 64-lane SIMD 262,144 variants x 40 ticks
    let t_cpu_seq = Instant::now();
    let cpu_seq_out: Vec<u64> =
        eval_genomes_simd_parallel(&circuit, &space, &variants, hw_threads, |circ, state, active| {
            for i in 0..circ.num_inputs() {
                state.set_input_mask(circ, i, !0u64);
            }
            state.run(circ, ticks as u64);
            let out0 = black_box(state.output_mask(circ, 0));
            (0..active).map(|lane| (out0 >> lane) & 1).collect()
        });
    let cpu_seq_secs = t_cpu_seq.elapsed().as_secs_f64();
    let cpu_lit: u64 = cpu_seq_out.iter().sum();

    // Verify 100% bit-exact parity across ALL 262,144 mutated variants!
    for (idx, &cpu_bit) in cpu_seq_out.iter().enumerate() {
        let gpu_bit = u64::from((gpu_seq_out[idx / 32] >> (idx % 32)) & 1);
        assert_eq!(
            gpu_bit, cpu_bit,
            "GPU vs CPU sequential parity mismatch at variant {idx}"
        );
    }

    println!(
        "  GPU 262,144 variants x {ticks} ticks ({:.2} ms, lit={gpu_lit}, 100% bit-exact vs CPU):",
        gpu_seq_secs * 1000.0
    );
    println!(
        "    -> {:.2}M circuit-ticks/s | {:.2}M variants/s",
        total_ticks_262k / gpu_seq_secs / 1e6,
        (num_variants as f64) / gpu_seq_secs / 1e6
    );
    println!(
        "  CPU 64-Lane SIMD 262,144 variants x {ticks} ticks ({:.2} ms, lit={cpu_lit}):",
        cpu_seq_secs * 1000.0
    );
    println!(
        "    -> {:.2}M circuit-ticks/s | {:.2}M variants/s | GPU vs CPU: {:.2}x",
        total_ticks_262k / cpu_seq_secs / 1e6,
        (num_variants as f64) / cpu_seq_secs / 1e6,
        cpu_seq_secs / gpu_seq_secs
    );

    // Mega-scale single-dispatch test: 65,536 GPU threads = 2,097,152 distinct variants x 40 ticks!
    let mut mega_words = Vec::with_capacity(65_536);
    for _ in 0..8 {
        mega_words.extend_from_slice(&gpu_variant_words);
    }
    let t_mega = Instant::now();
    let mega_out = gpu
        .eval_sequential_variants_gpu(&mega_words, &timed_all_on, ticks, &[0])
        .unwrap();
    let mega_secs = t_mega.elapsed().as_secs_f64();
    let mega_variants = (mega_words.len() * 32) as f64;
    let mega_ticks = mega_variants * (ticks as f64);
    let mega_lit: u64 = mega_out.iter().map(|w| u64::from(w.count_ones())).sum();
    assert_eq!(mega_lit, gpu_lit * 8);
    println!(
        "  GPU Mega-Dispatch 2,097,152 variants (65,536 threads) x {ticks} ticks ({:.2} ms, lit={mega_lit}):",
        mega_secs * 1000.0
    );
    println!(
        "    -> {:.2}M circuit-ticks/s | {:.2}M variants/s\n",
        mega_ticks / mega_secs / 1e6,
        mega_variants / mega_secs / 1e6
    );

    // ------------------------------------------------------------------------
    // 3. Multi-Generation GA Evolution: GPU `evolve_gpu` vs CPU `evolve_simd`
    // ------------------------------------------------------------------------
    println!("[3/3] Multi-Generation GA Evolution (12-Repeater 3-Branch Circuit, pop=4096 x 12 gens)");
    let mut ga_sim = make_12_repeater_ga_rig();
    let ga_space = GeneSpace::discover(&ga_sim, false);
    let ga_circuit = SimdCircuit::compile_auto(&ga_sim).unwrap();
    let ga_gpu = GpuSimdEvaluator::compile(&ga_circuit).unwrap();

    let ga_scenario = SimdEvalScenario {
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

    let ga_cfg = EvolutionConfig {
        population: 4_096,
        generations: 12,
        threads: hw_threads,
        ..EvolutionConfig::default()
    };

    // Warm up GA GPU scorer once.
    let warm_cfg = EvolutionConfig {
        population: 64,
        generations: 2,
        ..ga_cfg.clone()
    };
    let _ = evolve_gpu(&ga_gpu, &ga_space, std::slice::from_ref(&ga_scenario), &warm_cfg).unwrap();

    let gpu_ga_report =
        evolve_gpu(&ga_gpu, &ga_space, std::slice::from_ref(&ga_scenario), &ga_cfg).unwrap();
    let cpu_ga_report = EvolutionEngine::new(ga_cfg.clone()).evolve_simd(
        &ga_circuit,
        &ga_space,
        std::slice::from_ref(&ga_scenario),
    );

    println!(
        "  GPU GA (`evolve_gpu`)  : {} evals in {:.2} ms ({:.2} ms/gen | {:.1}k evals/s | {:.2}M ticks/s) | pass {}->{} | delay_sum {}->{} | settle {}->{}",
        gpu_ga_report.total_evaluations,
        gpu_ga_report.elapsed_ms,
        gpu_ga_report.elapsed_ms / (gpu_ga_report.generations_run.max(1) as f64),
        gpu_ga_report.evals_per_sec / 1e3,
        gpu_ga_report.aggregate_tps / 1e6,
        gpu_ga_report.baseline.all_passed(),
        gpu_ga_report.best.all_passed(),
        gpu_ga_report.baseline.delay_sum,
        gpu_ga_report.best.delay_sum,
        gpu_ga_report.baseline.total_settle_ticks,
        gpu_ga_report.best.total_settle_ticks,
    );
    println!(
        "  CPU GA (`evolve_simd`) : {} evals in {:.2} ms ({:.2} ms/gen | {:.1}k evals/s | {:.2}M ticks/s) | pass {}->{} | delay_sum {}->{} | settle {}->{}",
        cpu_ga_report.total_evaluations,
        cpu_ga_report.elapsed_ms,
        cpu_ga_report.elapsed_ms / (cpu_ga_report.generations_run.max(1) as f64),
        cpu_ga_report.evals_per_sec / 1e3,
        cpu_ga_report.aggregate_tps / 1e6,
        cpu_ga_report.baseline.all_passed(),
        cpu_ga_report.best.all_passed(),
        cpu_ga_report.baseline.delay_sum,
        cpu_ga_report.best.delay_sum,
        cpu_ga_report.baseline.total_settle_ticks,
        cpu_ga_report.best.total_settle_ticks,
    );

    // Cross-verify GPU GA champion on vanilla mc-tick!
    let resolved = ga_space.prepare_simulation(&mut ga_sim, [0, 0, 0]);
    ga_space.apply_resolved(&mut ga_sim, &resolved, &gpu_ga_report.best_genome);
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
        "  Vanilla mc-tick verification of GPU GA champion: stop={stop:?}, all_lamps_lit={all_lit}"
    );
    assert!(all_lit, "GPU GA champion must pass vanilla mc-tick!");
}
