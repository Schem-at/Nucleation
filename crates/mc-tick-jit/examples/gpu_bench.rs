//! Head-to-head benchmark: Portable CPU vs Cranelift Scalar vs Cranelift SIMD vs wgpu Metal/Vulkan GPU.
//!
//! Run with:
//!   cargo run --release --locked -p mc-tick-jit --features "native,gpu" --example gpu_bench

use std::time::Instant;

use mc_tick::{intern_companions, register_all, Bounds, Pos, Simulation, StateId};
use mc_tick_jit::{Circuit, Gpu, Native};

fn build_deep_digital_circuit(lanes: usize, stages: usize) -> (Simulation, Vec<Pos>, Vec<Pos>) {
    // Build a multi-lane, multi-stage vanilla redstone inverter/OR chain (pure digital)
    // so we can measure real physical redstone circuits scaled up to thousands of IR ops!
    let mut cells: Vec<(Pos, &str)> = Vec::new();
    let max_x = (lanes as i32) * 2 + 2;
    let max_z = (stages as i32) * 4 + 4;
    for x in 0..=max_x {
        for z in 0..=max_z {
            cells.push((Pos::new(x, 0, z), "minecraft:smooth_stone"));
        }
    }

    let mut inputs = Vec::new();
    let mut probes = Vec::new();
    for lane in 0..lanes {
        let x = (lane as i32) * 2;
        let inp = Pos::new(x, 1, 0);
        inputs.push(inp);
        cells.push((inp, "minecraft:lever[face=floor,facing=south,powered=false]"));

        for st in 0..stages {
            let z0 = 1 + (st as i32) * 4;
            cells.push((
                Pos::new(x, 1, z0),
                "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]",
            ));
            cells.push((Pos::new(x, 1, z0 + 1), "minecraft:smooth_stone"));
            cells.push((
                Pos::new(x, 1, z0 + 2),
                "minecraft:redstone_wall_torch[facing=south,lit=true]",
            ));
            cells.push((Pos::new(x, 1, z0 + 3), "minecraft:redstone_wire"));
            // One-way cross-coupling from lane-1 -> lane via repeater at (x-1, 1, z0+3)
            // builds a deep, non-collapsible NOR DAG across all lanes and stages!
            if lane > 0 && st % 2 == 0 {
                cells.push((
                    Pos::new(x - 1, 1, z0 + 3),
                    "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]",
                ));
            }
        }
        let end_z = 1 + (stages as i32) * 4;
        cells.push((
            Pos::new(x, 1, end_z),
            "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]",
        ));
        cells.push((Pos::new(x, 1, end_z + 1), "minecraft:redstone_lamp[lit=false]"));
        probes.push(Pos::new(x, 1, end_z + 1));
    }

    let bounds = Bounds::new(Pos::new(-2, -2, -2), Pos::new(max_x + 2, 4, max_z + 2));
    let mut sim = Simulation::new(bounds);
    let mut placed: Vec<(Pos, StateId)> = Vec::new();
    for (p, desc) in cells {
        let id = sim.registry_mut().intern(desc).expect("intern");
        placed.push((p, id));
    }
    intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
    }
    for (p, id) in placed {
        sim.place_block(p, id);
    }
    sim.run_until_quiescent(500);
    (sim, inputs, probes)
}

fn build_deep_analog_circuit(lanes: usize, stages: usize) -> (Simulation, Vec<Pos>, Vec<Pos>) {
    // Analog subtract-comparator + wire-attenuation network (forces full 0..15 analog execution)
    let mut cells: Vec<(Pos, &str)> = Vec::new();
    let max_x = (lanes as i32) * 3 + 4;
    let max_z = (stages as i32) * 4 + 4;
    for x in 0..=max_x {
        for z in 0..=max_z {
            cells.push((Pos::new(x, 0, z), "minecraft:smooth_stone"));
        }
    }

    let mut inputs = Vec::new();
    let mut probes = Vec::new();
    for lane in 0..lanes {
        let x = (lane as i32) * 3;
        let inp = Pos::new(x, 1, 0);
        inputs.push(inp);
        cells.push((inp, "minecraft:lever[face=floor,facing=south,powered=false]"));

        for st in 0..stages {
            let z0 = 1 + (st as i32) * 4;
            cells.push((Pos::new(x, 1, z0), "minecraft:redstone_wire"));
            cells.push((Pos::new(x, 1, z0 + 1), "minecraft:redstone_wire"));
            cells.push((
                Pos::new(x, 1, z0 + 2),
                "minecraft:comparator[facing=north,mode=subtract,powered=false]",
            ));
            cells.push((Pos::new(x, 1, z0 + 3), "minecraft:redstone_wire"));
            if lane > 0 {
                cells.push((Pos::new(x - 1, 1, z0 + 2), "minecraft:redstone_wire"));
                cells.push((Pos::new(x - 2, 1, z0 + 2), "minecraft:redstone_wire"));
            }
        }
        let end_z = 1 + (stages as i32) * 4;
        cells.push((Pos::new(x, 1, end_z), "minecraft:redstone_wire"));
        probes.push(Pos::new(x, 1, end_z));
    }

    let bounds = Bounds::new(Pos::new(-2, -2, -2), Pos::new(max_x + 2, 4, max_z + 2));
    let mut sim = Simulation::new(bounds);
    let mut placed: Vec<(Pos, StateId)> = Vec::new();
    for (p, desc) in cells {
        let id = sim.registry_mut().intern(desc).expect("intern");
        placed.push((p, id));
    }
    intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
    }
    for (p, id) in placed {
        sim.place_block(p, id);
    }
    sim.run_until_quiescent(500);
    (sim, inputs, probes)
}

fn bench_circuit(label: &str, mut circuit: Circuit, batch_sizes: &[usize]) {
    let n_in = circuit.inputs();
    let n_out = circuit.outputs().len();
    println!(
        "\n=== {label}: inputs={n_in}, outputs={n_out}, ops={}, pure_digital={} ===",
        circuit.operations(),
        circuit.is_pure_digital()
    );

    let t0 = Instant::now();
    let mut native_simd = Native::compile_simd(circuit.clone()).expect("native simd");
    let simd_compile_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let gpu = Gpu::compile(circuit.clone()).expect("gpu compile");
    let gpu_compile_ms = t1.elapsed().as_secs_f64() * 1000.0;

    println!(
        "  GPU: {} ({:?}) | mode={:?} | shaders={} | scratch_slots={}",
        gpu.adapter_name(),
        gpu.backend_name(),
        gpu.mode(),
        gpu.shader_count(),
        gpu.scratch_slots()
    );
    println!(
        "  Compile time: Cranelift SIMD = {simd_compile_ms:.1} ms ({} B) | GPU WGSL = {gpu_compile_ms:.1} ms",
        native_simd.code_bytes()
    );

    // Quick correctness check on 128 deterministic inputs before timing
    let check_rows: Vec<Vec<bool>> = (0..128usize)
        .map(|r| {
            (0..n_in)
                .map(|i| ((r.wrapping_mul(31) ^ i.wrapping_mul(17)) & 1) != 0)
                .collect()
        })
        .collect();
    let check_refs: Vec<&[bool]> = check_rows.iter().map(Vec::as_slice).collect();
    let gpu_check = gpu.eval_batch(&check_refs).expect("gpu check");
    for (r, row) in check_rows.iter().enumerate() {
        let mut cpu_out = vec![0u8; n_out];
        circuit.evaluate(row, &mut cpu_out).expect("cpu");
        assert_eq!(gpu_check[r], cpu_out, "GPU mismatch on {label} row {r}");
    }
    println!("  Correctness: 128/128 bit-exact vs CPU");

    for &batch in batch_sizes {
        let mut flat_in = vec![false; batch * n_in];
        for r in 0..batch {
            for i in 0..n_in {
                flat_in[r * n_in + i] = ((r.wrapping_mul(131) ^ i.wrapping_mul(29)) & 1) != 0;
            }
        }

        // Warmup Cranelift SIMD
        let warm = batch.min(256);
        let mut tmp_out = vec![0u8; warm * n_out];
        native_simd
            .evaluate_many(warm, &flat_in[..warm * n_in], &mut tmp_out)
            .unwrap();

        // Time Cranelift SIMD
        let mut simd_out = vec![0u8; batch * n_out];
        let t_simd = Instant::now();
        native_simd
            .evaluate_many(batch, &flat_in, &mut simd_out)
            .unwrap();
        let simd_s = t_simd.elapsed().as_secs_f64();
        let simd_rate = batch as f64 / simd_s;

        // Time GPU (raw SoA without CPU bit-packing overhead, showing peak GPU kernel+readback throughput!)
        let gpu_s = if circuit.is_pure_digital() {
            let words = batch.div_ceil(32);
            let mut packed = vec![0u32; n_in * words];
            for (i, slot) in packed.iter_mut().enumerate() {
                *slot = (i as u32).wrapping_mul(0x9e37_79b9);
            }
            // Warmup GPU buffers + Metal pipeline
            let _ = gpu.eval_packed_digital(&packed, words).unwrap();
            let t_gpu = Instant::now();
            let _ = gpu.eval_packed_digital(&packed, words).unwrap();
            t_gpu.elapsed().as_secs_f64()
        } else {
            let mut soa = vec![0u32; n_in * batch];
            for (i, slot) in soa.iter_mut().enumerate() {
                *slot = if (i & 1) == 0 { 15 } else { 0 };
            }
            let _ = gpu.eval_analog_soa(&soa, batch).unwrap();
            let t_gpu = Instant::now();
            let _ = gpu.eval_analog_soa(&soa, batch).unwrap();
            t_gpu.elapsed().as_secs_f64()
        };
        let gpu_rate = batch as f64 / gpu_s;
        let speedup = gpu_rate / simd_rate;

        println!(
            "  batch={batch:>7}: Cranelift SIMD = {:>7.2} ms ({:>11.0} evals/s) | GPU = {:>7.2} ms ({:>12.0} evals/s) | GPU vs SIMD = {:>5.2}x",
            simd_s * 1000.0,
            simd_rate,
            gpu_s * 1000.0,
            gpu_rate,
            speedup
        );
    }
}

fn main() {
    let (sim_dig, in_d, pr_d) = build_deep_digital_circuit(32, 48);
    let dig = Circuit::compile(&sim_dig, &in_d, &pr_d).expect("compile digital");
    bench_circuit(
        "Digital 32x48 NOR fabric",
        dig,
        &[1_024, 16_384, 262_144, 1_048_576],
    );

    let (sim_ana, in_a, pr_a) = build_deep_analog_circuit(32, 48);
    let ana = Circuit::compile(&sim_ana, &in_a, &pr_a).expect("compile analog");
    bench_circuit(
        "Analog 32x48 comparator fabric",
        ana,
        &[1_024, 16_384, 131_072, 262_144],
    );
}
