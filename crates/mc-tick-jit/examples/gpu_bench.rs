//! Real-circuit GPU benchmark: Cranelift SIMD (CPU) vs 128-wide/16-wide SWAR WGSL GPU (`wgpu`).
//!
//! Runs against all 8 real `redstone-eda/showcase` builds (`kogge_stone_32bit`, `alu8`,
//! `mult4x4_stacked`, `adder4_cells`, `accumulator4`, `counter4`, `register4`, `dff`)
//! AND `target/fixture/MNIST-NN.schem` (264,794 blocks, 32,926 analog ops) when present!
//!
//! Run with:
//!   cargo run --release --locked -p mc-tick-jit --features "native,gpu" --example gpu_bench

#[allow(dead_code)]
mod support;

use std::{fs::File, io::BufReader, path::Path, time::Instant};

use mc_tick::Pos;
use mc_tick_jit::{Circuit, Clocked, Gpu, GpuClocked, Native, WgslMode};
use serde_json::Value;
use support::{board, load, Error};

fn p(x: i32, y: i32, z: i32) -> Pos {
    Pos::new(x, y, z)
}
fn run(x: i32, y: i32, z: i32, dx: i32, dz: i32, n: i32) -> Vec<Pos> {
    (0..n).map(|i| p(x + i * dx, y, z + i * dz)).collect()
}
fn bits(x: u64, n: usize) -> Vec<bool> {
    (0..n).map(|i| x & (1 << i) != 0).collect()
}
fn word(v: &[u8]) -> u64 {
    v.iter()
        .enumerate()
        .fold(0, |s, (i, &b)| s + (u64::from(b != 0) << i))
}
fn rng_next(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}
fn positions(v: &Value, dst: &mut Vec<Pos>) {
    let a = v.as_array().unwrap();
    if a.first().is_some_and(Value::is_number) {
        let c = |i: usize| i32::try_from(a[i].as_i64().unwrap()).unwrap();
        dst.push(Pos::new(c(0), c(1), c(2)));
    } else {
        for q in a {
            positions(q, dst);
        }
    }
}

fn bench_combinational(
    name: &str,
    blocks: usize,
    mut circuit: Circuit,
    verify_rows: &[Vec<bool>],
    verify_expected: Option<&[u64]>,
    batch_sizes: &[usize],
) -> Result<(), Error> {
    let n_in = circuit.inputs();
    let n_out = circuit.outputs().len();
    let ops = circuit.operations();

    let t0 = Instant::now();
    let mut native_simd = Native::compile_simd(circuit.clone())?;
    let simd_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let gpu = Gpu::compile(circuit.clone())?;
    let gpu_ms = t1.elapsed().as_secs_f64() * 1000.0;

    // 1. Bit-exact verification vs CPU Circuit (+ arithmetic oracle if provided)
    let vrefs: Vec<&[bool]> = verify_rows.iter().map(Vec::as_slice).collect();
    let gpu_v = gpu.eval_batch(&vrefs)?;
    for (r, row) in verify_rows.iter().enumerate() {
        let mut cpu_out = vec![0u8; n_out];
        circuit.evaluate(row, &mut cpu_out)?;
        assert_eq!(gpu_v[r], cpu_out, "{name}: GPU != CPU on row {r}");
        if let Some(exp) = verify_expected {
            assert_eq!(
                word(&gpu_v[r]),
                exp[r],
                "{name}: arithmetic mismatch on row {r}"
            );
        }
    }

    println!(
        "\n=== {name} ({blocks} blks, in={n_in}, out={n_out}, ops={ops}, mode={:?}, shaders={}, scratch={}) ===",
        gpu.mode(),
        gpu.shader_count(),
        gpu.scratch_slots()
    );
    println!(
        "  GPU: {} ({}) | Compile: SIMD={simd_ms:.1}ms ({} B), GPU={gpu_ms:.1}ms | Verified: {}/{} bit-exact",
        gpu.adapter_name(),
        gpu.backend_name(),
        native_simd.code_bytes(),
        verify_rows.len(),
        verify_rows.len()
    );

    let evals_per_lane = gpu.mode().evals_per_lane();
    for &batch in batch_sizes {
        let mut flat_in = vec![false; batch * n_in];
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        for slot in &mut flat_in {
            *slot = (rng_next(&mut seed) & 1) != 0;
        }

        // Warmup & time Cranelift SIMD
        let warm = batch.min(256);
        let mut tmp_out = vec![0u8; warm * n_out];
        native_simd.evaluate_many(warm, &flat_in[..warm * n_in], &mut tmp_out)?;

        let mut simd_out = vec![0u8; batch * n_out];
        let t_simd = Instant::now();
        native_simd.evaluate_many(batch, &flat_in, &mut simd_out)?;
        let simd_s = t_simd.elapsed().as_secs_f64();
        let simd_rate = batch as f64 / simd_s;

        // Pre-pack GPU SoA lanes
        let lanes = batch.div_ceil(evals_per_lane);
        let mut packed = vec![[0u32; 4]; n_in * lanes];
        match gpu.mode() {
            WgslMode::DigitalBitSliced128 => {
                for (idx, slot) in packed.iter_mut().enumerate() {
                    let s = (idx as u32).wrapping_mul(0x9e37_79b9);
                    *slot = [s, s ^ 0x5555_5555, s.rotate_left(7), s.rotate_left(13)];
                }
            }
            WgslMode::AnalogSwar16x8 => {
                for (idx, slot) in packed.iter_mut().enumerate() {
                    let a = if (idx & 1) == 0 { 0x0f00_0f00u32 } else { 0x000f_000fu32 };
                    *slot = [a, a ^ 0x0f0f_0f0f, a, a ^ 0x0f0f_0f0f];
                }
            }
        }
        // Warmup GPU buffers + pipeline
        let _ = gpu.eval_packed_repeated(&packed, lanes, 1)?;

        // Measure 1-shot GPU (upload + dispatch + readback)
        let t_gpu = Instant::now();
        let _ = gpu.eval_packed_repeated(&packed, lanes, 1)?;
        let gpu_s = t_gpu.elapsed().as_secs_f64();
        let gpu_rate = batch as f64 / gpu_s;

        // Measure sustained GPU compute (8 back-to-back dispatches amortized over 1 readback)
        let reps = if ops >= 10_000 { 4 } else { 16 };
        let t_sus = Instant::now();
        let _ = gpu.eval_packed_repeated(&packed, lanes, reps)?;
        let sus_s = t_sus.elapsed().as_secs_f64();
        let sus_rate = (batch * reps) as f64 / sus_s;

        let gops_sus = (sus_rate * ops as f64) / 1e9;
        println!(
            "  batch={batch:>7}: SIMD={:>7.2}ms ({:>10.0}/s) | GPU 1-shot={:>6.2}ms ({:>11.0}/s, {:>5.2}x) | GPU sustained={:>11.0}/s ({:>5.2}x, {:>6.1} Gops/s)",
            simd_s * 1000.0,
            simd_rate,
            gpu_s * 1000.0,
            gpu_rate,
            gpu_rate / simd_rate,
            sus_rate,
            sus_rate / simd_rate,
            gops_sus
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn bench_clocked(
    name: &str,
    blocks: usize,
    sim: &mc_tick::Simulation,
    inputs: &[Pos],
    clock: Pos,
    outputs: &[Pos],
    n_seq: usize,
    n_cycles: usize,
) -> Result<(), Error> {
    let mut cpu = Clocked::compile(sim, inputs, clock, outputs)?;
    let gpu = GpuClocked::compile(sim, inputs, clock, outputs)?;

    let mut seed = 0x1234_5678_9abc_def0u64;
    let mut sequences = Vec::with_capacity(n_seq);
    for _ in 0..n_seq {
        let mut seq = Vec::with_capacity(n_cycles);
        for _ in 0..n_cycles {
            let v = rng_next(&mut seed);
            seq.push(bits(v, inputs.len()));
        }
        sequences.push(seq);
    }

    // Verify first 16 sequences bit-for-bit against CPU Clocked
    let gpu_all = gpu.run_parallel_cycles(&sequences)?;
    for s in 0..n_seq.min(16) {
        cpu.reset();
        let mut out = vec![0u8; outputs.len()];
        for t in 0..n_cycles {
            cpu.cycle(&sequences[s][t], &mut out)?;
            assert_eq!(gpu_all[s][t], out, "{name}: clocked mismatch seq={s} t={t}");
        }
    }

    // Time CPU across all `n_seq * n_cycles` cycles
    let t_cpu = Instant::now();
    let mut out = vec![0u8; outputs.len()];
    for seq in &sequences {
        cpu.reset();
        for row in seq {
            cpu.cycle(row, &mut out)?;
        }
    }
    let cpu_s = t_cpu.elapsed().as_secs_f64();

    // Time GPU (already warmed up by verify run above!)
    let t_gpu = Instant::now();
    let _ = gpu.run_parallel_cycles(&sequences)?;
    let gpu_s = t_gpu.elapsed().as_secs_f64();

    let total_cycles = (n_seq * n_cycles) as f64;
    println!(
        "\n=== [CLOCKED] {name} ({blocks} blks, latches={}, ops={}, mode={:?}) ===",
        gpu.storage_elements(),
        gpu.operations(),
        gpu.mode()
    );
    println!(
        "  {n_seq} parallel rollouts x {n_cycles} cycles ({total_cycles:.0} cycles, 16/16 seqs bit-exact): CPU={:.2}ms ({:.0} cyc/s) | GPU={:.2}ms ({:.0} cyc/s, {:.2}x)",
        cpu_s * 1000.0,
        total_cycles / cpu_s,
        gpu_s * 1000.0,
        total_cycles / gpu_s,
        cpu_s / gpu_s
    );
    Ok(())
}

fn main() -> Result<(), Error> {
    let dir = Path::new("research/redstone-eda/showcase");
    let mut seed = 20261220u64;

    // 1. Real combinational showcase circuits
    for name in ["adder4_cells", "mult4x4_stacked", "alu8", "kogge_stone_32bit"] {
        let path = dir.join(format!("{name}.schem"));
        let mut inputs = vec![];
        let mut outputs = vec![];
        let mut verify_rows = vec![];
        let mut verify_exp = vec![];
        match name {
            "adder4_cells" => {
                inputs.extend(run(0, 1, 3, 0, 13, 4));
                inputs.extend(run(0, 1, 7, 0, 13, 4));
                inputs.push(p(23, 1, 0));
                outputs.extend(run(21, 1, 11, 0, 13, 4));
                outputs.push(p(23, 1, 53));
                for i in 0..512u64 {
                    verify_rows.push(bits(i, 9));
                    verify_exp.push((i & 15) + ((i >> 4) & 15) + (i >> 8));
                }
            }
            "mult4x4_stacked" => {
                inputs.extend(run(0, 1, 0, 0, 3, 4));
                inputs.extend(run(2, 1, 12, 0, 3, 4));
                outputs.extend([p(11, 7, 17), p(11, 19, 128), p(11, 31, 128)]);
                outputs.extend(run(11, 43, 128, 17, 0, 4));
                outputs.push(p(79, 43, 97));
                for i in 0..256u64 {
                    verify_rows.push(bits(i, 8));
                    verify_exp.push((i & 15) * (i >> 4));
                }
            }
            "alu8" => {
                inputs.extend(run(84, 1, 23, 21, 0, 8));
                inputs.extend(run(84, 1, 0, 21, 0, 8));
                inputs.extend([
                    p(63, 1, 15),
                    p(44, 1, 12),
                    p(42, 1, 6),
                    p(21, 1, 15),
                    p(0, 1, 12),
                ]);
                outputs.extend(run(97, 7, 207, 21, 0, 8));
                for i in 0..256u64 {
                    let x = rng_next(&mut seed);
                    let (a, b, c, op) = (x & 255, (x >> 8) & 255, (x >> 16) & 1, i % 4);
                    let expected = match op {
                        0 => a + b + c,
                        1 => a.wrapping_sub(b),
                        2 => a & b,
                        _ => a ^ b,
                    };
                    verify_rows.push(bits((x & 0x1ffff) | (1 << (17 + op)), 21));
                    verify_exp.push(expected & 255);
                }
            }
            "kogge_stone_32bit" => {
                inputs.extend(run(0, 1, 0, 17, 0, 32));
                inputs.extend(run(2, 1, 6, 17, 0, 32));
                inputs.push(p(4, 1, 320));
                outputs.extend(run(11, 7, 356, 17, 0, 32));
                outputs.push(p(555, 7, 331));
                for i in 0..256u64 {
                    let x = match i {
                        0 => 0,
                        1 => u64::MAX,
                        2 => 0xffff_ffff,
                        _ => rng_next(&mut seed),
                    };
                    let mut row = bits(x, 64);
                    row.push(i % 2 == 1);
                    verify_rows.push(row);
                    verify_exp.push((x & 0xffff_ffff) + (x >> 32) + (i % 2));
                }
            }
            _ => unreachable!(),
        }
        let sim = board(&path)?;
        let blocks = sim.world().non_air_count();
        let circuit = Circuit::compile(&sim, &inputs, &outputs)?.into_boolean_outputs();
        bench_combinational(
            name,
            blocks,
            circuit,
            &verify_rows,
            Some(&verify_exp),
            &[16_384, 262_144, 1_048_576],
        )?;
    }

    // 2. Real clocked sequential showcase circuits
    for name in ["dff", "register4", "counter4", "accumulator4"] {
        let path = dir.join(format!("{name}.schem"));
        let mut inputs = vec![];
        let mut outputs = vec![];
        let mut harness = vec![];
        let clock;
        match name {
            "dff" | "register4" => {
                let n = if name == "dff" { 1 } else { 4 };
                inputs.extend(run(-2, 1, 1, 0, 7, n));
                clock = p(10, 1, -2);
                outputs.extend(run(12, 1, 1, 0, 7, n));
                for &q in inputs.iter().chain(std::iter::once(&clock)) {
                    let wire = if q.x < 0 { p(-1, 1, q.z) } else { p(10, 1, -1) };
                    harness.extend([
                        (p(q.x, 0, q.z), "minecraft:stone"),
                        (q, "minecraft:lever[face=floor,facing=north,powered=false]"),
                        (p(wire.x, 0, wire.z), "minecraft:stone"),
                        (
                            wire,
                            "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]",
                        ),
                    ]);
                }
            }
            "counter4" => {
                clock = p(46, 1, 7);
                outputs.extend(run(48, 1, 10, 0, 13, 4));
            }
            "accumulator4" => {
                inputs.extend(run(0, 1, 5, 2, 13, 4));
                clock = p(52, 1, 6);
                outputs.extend(run(54, 1, 9, 0, 13, 4));
            }
            _ => unreachable!(),
        }
        let sim = if harness.is_empty() {
            board(&path)?
        } else {
            load(&path, &harness)?
        };
        let blocks = sim.world().non_air_count();
        bench_clocked(name, blocks, &sim, &inputs, clock, &outputs, 4096, 32)?;
    }

    // 3. Real 264,794-block, 32,926-op MNIST-NN neural network (if local fixture is present!)
    let mnist_dir = Path::new("target/fixture");
    if mnist_dir.join("MNIST-NN.schem").is_file() && mnist_dir.join("ports.json").is_file() {
        let load_json = |n: &str| -> Result<Value, Error> {
            Ok(serde_json::from_reader(BufReader::new(File::open(
                mnist_dir.join(n),
            )?))?)
        };
        let ports = load_json("ports.json")?;
        let mut inputs = vec![];
        positions(&ports["pixels"], &mut inputs);
        let mut probes = vec![];
        for key in ["hidden", "scores", "eq", "winners", "panel", "input_groups"] {
            positions(&ports[key], &mut probes);
        }
        let samples: Vec<Vec<bool>> = load_json("examples.json")?
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                s["grid"]
                    .as_str()
                    .unwrap()
                    .bytes()
                    .filter(|n| *n == 48 || *n == 49)
                    .map(|n| n == 49)
                    .collect()
            })
            .collect();
        let t_load = Instant::now();
        let sim = board(&mnist_dir.join("MNIST-NN.schem"))?;
        let blocks = sim.world().non_air_count();
        let circuit = Circuit::compile(&sim, &inputs, &probes)?;
        println!(
            "\nLoaded MNIST-NN ({blocks} blocks, {} ops) in {:.1}ms",
            circuit.operations(),
            t_load.elapsed().as_secs_f64() * 1000.0
        );
        bench_combinational(
            "MNIST-NN (full 1,319 probes)",
            blocks,
            circuit,
            &samples,
            None,
            &[1_024, 16_384, 65_536],
        )?;
    }

    Ok(())
}
