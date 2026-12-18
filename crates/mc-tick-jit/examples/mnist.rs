//! Differential benchmark for the local MNIST-NN export (Sponge v3).
mod support;
use mc_tick::{Pos, Simulation};
use mc_tick_jit::{Circuit, Native};
use serde_json::Value;
use std::{fs::File, io::BufReader, path::Path, time::Instant};
use support::{board, read, Error};
fn positions(v: &Value, dst: &mut Vec<Pos>) {
    let a = v.as_array().unwrap();
    if a.first().is_some_and(Value::is_number) {
        let c = |i: usize| i32::try_from(a[i].as_i64().unwrap()).unwrap();
        dst.push(Pos::new(c(0), c(1), c(2)));
    } else {
        for p in a {
            positions(p, dst)
        }
    }
}
fn checked(sim: &Simulation, pins: &[Pos], out: &[u8]) {
    let mut bad = 0;
    for (j, &p) in pins.iter().enumerate() {
        let v = read(sim, p);
        if v != out[j] {
            if bad < 10 {
                eprintln!("pin {j} {p:?}: mc-tick={v} compiled={}", out[j]);
            }
            bad += 1;
        }
    }
    assert_eq!(bad, 0, "signal mismatches")
}
fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().collect();
    let dir = Path::new(
        args.get(1)
            .ok_or("usage: mnist FOLDER [extra-vectors] [iterations]")?,
    );
    let load = |n: &str| -> Result<Value, Error> {
        Ok(serde_json::from_reader(BufReader::new(File::open(
            dir.join(n),
        )?))?)
    };
    let ports = load("ports.json")?;
    let mut inputs = vec![];
    positions(&ports["pixels"], &mut inputs);
    let mut probes = vec![];
    for key in ["hidden", "scores", "eq", "winners", "panel", "input_groups"] {
        positions(&ports[key], &mut probes)
    }
    let mut samples: Vec<Vec<bool>> = load("examples.json")?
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
    let mut rng = 123456789u64;
    for i in 0..args.get(2).map_or(Ok(4), |s| s.parse::<usize>())? {
        samples.push(
            (0..inputs.len())
                .map(|j| match i {
                    0 => false,
                    1 => true,
                    2 => j % 2 == 0,
                    3 => j % 2 == 1,
                    _ => {
                        rng ^= rng << 13;
                        rng ^= rng >> 7;
                        rng ^= rng << 17;
                        rng & 1 != 0
                    }
                })
                .collect(),
        )
    }
    let now = Instant::now();
    let mut sim = board(&dir.join("MNIST-NN.schem"))?;
    println!(
        "{} blocks, {} inputs, {} probes, load {:?}",
        sim.world().non_air_count(),
        inputs.len(),
        probes.len(),
        now.elapsed()
    );
    let now = Instant::now();
    let mut circuit = Circuit::compile(&sim, &inputs, &probes)?;
    println!("{} ops, trace {:?}", circuit.operations(), now.elapsed());
    let mut out = vec![0; probes.len()];
    let current: Vec<_> = inputs.iter().map(|p| read(&sim, *p) > 0).collect();
    circuit.evaluate(&current, &mut out)?;
    checked(&sim, &probes, &out);
    let iterations = args.get(3).map_or(Ok(10000), |s| s.parse::<usize>())?;
    if iterations == 0 {
        return Err("expected positive iteration count".into());
    }
    let mut expect = Vec::new();
    let mut reference = 0.0;
    let mut ticks = 0;
    let mut previous = current;
    for (i, sample) in samples.iter().enumerate() {
        let start = Instant::now();
        let tick = sim.tick_count();
        for (k, &p) in inputs.iter().enumerate() {
            if previous[k] != sample[k] {
                sim.use_block(p)
            }
        }
        sim.run_until_quiescent(2000);
        reference += start.elapsed().as_secs_f64();
        assert!(sim.is_quiescent());
        ticks += sim.tick_count() - tick;
        previous.clone_from(sample);
        circuit.evaluate(sample, &mut out)?;
        checked(&sim, &probes, &out);
        if i < 10 {
            assert_eq!(out[310 + i], 15);
            assert_eq!(out[310..320].iter().filter(|v| **v != 0).count(), 1)
        }
        expect.push(out.clone());
    }
    println!(
        "reference {} samples {} gt total {:.3} ms, {:.3} ms/input, {:.2} redstone ticks/s",
        samples.len(),
        ticks,
        reference * 1e3,
        reference * 1e3 / samples.len() as f64,
        ticks as f64 / (2.0 * reference)
    );
    let start = Instant::now();
    for i in 0..iterations {
        circuit.evaluate(std::hint::black_box(&samples[i % samples.len()]), &mut out)?;
        std::hint::black_box(&out);
    }
    println!(
        "portable {:.3} us/input",
        start.elapsed().as_secs_f64() * 1e6 / iterations as f64
    );
    let start = Instant::now();
    let mut native = Native::compile(circuit.clone())?;
    println!(
        "native code {} bytes, compile {:?}",
        native.code_bytes(),
        start.elapsed()
    );
    for (sample, expected) in samples.iter().zip(&expect) {
        native.evaluate(sample, &mut out)?;
        assert_eq!(&out, expected)
    }
    let start = Instant::now();
    for i in 0..iterations {
        native.evaluate(std::hint::black_box(&samples[i % samples.len()]), &mut out)?;
        std::hint::black_box(&out);
    }
    println!(
        "native {:.3} us/input",
        start.elapsed().as_secs_f64() * 1e6 / iterations as f64
    );
    let start = Instant::now();
    let mut simd = Native::compile_simd(circuit)?;
    println!(
        "SIMD code {} bytes, compile {:?}",
        simd.code_bytes(),
        start.elapsed()
    );
    let rows = samples.len();
    let bits: Vec<_> = samples.iter().flatten().copied().collect();
    let mut batch = vec![0; probes.len() * rows];
    simd.evaluate_many(rows, &bits, &mut batch)?;
    for (actual, expected) in batch.chunks_exact(probes.len()).zip(&expect) {
        assert_eq!(actual, expected);
    }
    let rounds = iterations.div_ceil(rows);
    let start = Instant::now();
    for _ in 0..rounds {
        simd.evaluate_many(rows, std::hint::black_box(&bits), &mut batch)?;
        std::hint::black_box(&batch);
    }
    println!(
        "SIMD {:.3} us/input (batch of {rows}), PASS",
        start.elapsed().as_secs_f64() * 1e6 / (rows * rounds) as f64
    );
    Ok(())
}
