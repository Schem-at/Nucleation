//! Differential benchmark of saved Nucleation redstone-eda showcase builds.
//! Coordinates here are relative to the minimum of each Sponge export.
mod support;
use mc_tick::{Pos, Simulation};
use mc_tick_jit::{Circuit, Clocked, Native};
use std::{
    hint::black_box,
    path::Path,
    time::{Duration, Instant},
};
use support::{board, load, read, Error};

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
fn change(sim: &mut Simulation, pins: &[Pos], prev: &mut [bool], next: &[bool]) {
    assert_eq!(pins.len(), next.len());
    for (i, &pin) in pins.iter().enumerate() {
        if prev[i] != next[i] {
            sim.use_block(pin)
        }
    }
    prev.copy_from_slice(next);
}
fn settle(s: &mut Simulation) {
    s.run_until_quiescent(2000);
    assert!(s.is_quiescent(), "simulation failed to settle");
}
fn check(
    sim: &Simulation,
    pins: &[Pos],
    out: &[u8],
    expected: u64,
    row: usize,
) -> Result<(), Error> {
    let actual: Vec<_> = pins.iter().map(|&q| read(sim, q)).collect();
    if word(&actual) != expected || actual != out {
        return Err(format!(
            "case {row}, wanted {expected}, mc-tick {} {actual:?}, compiled {} {out:?}",
            word(&actual),
            word(out)
        )
        .into());
    }
    Ok(())
}
fn random(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}
fn bench(dir: &Path, name: &str, limit: usize) -> Result<(), Error> {
    let path = dir.join(format!("{name}.schem"));
    let mut inputs = vec![];
    let mut outputs = vec![];
    let mut clock = None;
    let mut harness = vec![];
    let mut cases = Vec::new();
    let mut seed = 20261218;
    match name {
        "adder4_cells" => {
            inputs.extend(run(0, 1, 3, 0, 13, 4));
            inputs.extend(run(0, 1, 7, 0, 13, 4));
            inputs.push(p(23, 1, 0));
            outputs.extend(run(21, 1, 11, 0, 13, 4));
            outputs.push(p(23, 1, 53));
            for i in 0..512 {
                cases.push((bits(i, 9), (i & 15) + ((i >> 4) & 15) + (i >> 8)))
            }
        }
        "mult4x4_stacked" => {
            inputs.extend(run(0, 1, 0, 0, 3, 4));
            inputs.extend(run(2, 1, 12, 0, 3, 4));
            outputs.extend([p(11, 7, 17), p(11, 19, 128), p(11, 31, 128)]);
            outputs.extend(run(11, 43, 128, 17, 0, 4));
            outputs.push(p(79, 43, 97));
            for i in 0..256 {
                cases.push((bits(i, 8), (i & 15) * (i >> 4)))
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
            for i in 0..128 {
                let x = random(&mut seed);
                let (a, b, c, op) = (x & 255, (x >> 8) & 255, (x >> 16) & 1, i % 4);
                let expected = match op {
                    0 => a + b + c,
                    1 => a.wrapping_sub(b),
                    2 => a & b,
                    _ => a ^ b,
                };
                cases.push((bits((x & 0x1ffff) | (1 << (17 + op)), 21), expected & 255));
            }
        }
        "kogge_stone_32bit" => {
            inputs.extend(run(0, 1, 0, 17, 0, 32));
            inputs.extend(run(2, 1, 6, 17, 0, 32));
            inputs.push(p(4, 1, 320));
            outputs.extend(run(11, 7, 356, 17, 0, 32));
            outputs.push(p(555, 7, 331));
            for i in 0..32 {
                let x = match i {
                    0 => 0,
                    1 => u64::MAX,
                    2 => 0xffffffff,
                    _ => random(&mut seed),
                };
                let mut row = bits(x, 64);
                row.push(i % 2 == 1);
                cases.push((row, (x & 0xffffffff) + (x >> 32) + (i % 2)));
            }
        }
        "dff" | "register4" => {
            let n = if name == "dff" { 1 } else { 4 };
            inputs.extend(run(-2, 1, 1, 0, 7, n));
            clock = Some(p(10, 1, -2));
            outputs.extend(run(12, 1, 1, 0, 7, n));
            // The library cells ship with bare dust ports. Attach the same
            // supported levers as seq_register4.py, leaving the cell intact.
            for &q in inputs.iter().chain(clock.iter()) {
                let wire = if q.x < 0 { p(-1, 1, q.z) } else { p(10, 1, -1) };
                harness.extend([(p(q.x,0,q.z),"minecraft:stone"),(q,"minecraft:lever[face=floor,facing=north,powered=false]"),
                    (p(wire.x,0,wire.z),"minecraft:stone"),(wire,"minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]")]);
            }
            for _ in 0..256 {
                let v = random(&mut seed) & ((1 << n) - 1);
                cases.push((bits(v, n as usize), v))
            }
        }
        "counter4" => {
            clock = Some(p(46, 1, 7));
            outputs.extend(run(48, 1, 10, 0, 13, 4));
            for i in 1..=256 {
                cases.push((vec![], i & 15))
            }
        }
        "accumulator4" => {
            inputs.extend(run(0, 1, 5, 2, 13, 4));
            clock = Some(p(52, 1, 6));
            outputs.extend(run(54, 1, 9, 0, 13, 4));
            let mut q = 0;
            for _ in 0..256 {
                let v = random(&mut seed) & 15;
                q = (q + v) & 15;
                cases.push((bits(v, 4), q))
            }
        }
        _ => return Err("unknown board".into()),
    }
    if limit > 0 {
        cases.truncate(limit)
    }
    let mut sim = if harness.is_empty() {
        board(&path)?
    } else {
        load(&path, &harness)?
    };
    let blocks = sim.world().non_air_count();
    let mut out = vec![0; outputs.len()];
    let mut prev: Vec<_> = inputs.iter().map(|&p| read(&sim, p) > 0).collect();
    let count = cases.len();
    let mut reference = Duration::ZERO;
    let start_tick = sim.tick_count();
    let start = Instant::now();
    let (ops, compile, ns, iterations) = if let Some(clk) = clock {
        let mut code = Clocked::compile(&sim, &inputs, clk, &outputs)?;
        let compile = start.elapsed();
        assert_eq!(code.storage_elements(), outputs.len() * 2);
        let mut last = 0;
        for (i, (row, expected)) in cases.iter().enumerate() {
            let t = Instant::now();
            change(&mut sim, &inputs, &mut prev, row);
            settle(&mut sim);
            reference += t.elapsed();
            code.phase(false, row, &mut out)?;
            check(&sim, &outputs, &out, last, i)?;
            let t = Instant::now();
            sim.use_block(clk);
            settle(&mut sim);
            reference += t.elapsed();
            code.phase(true, row, &mut out)?;
            check(&sim, &outputs, &out, *expected, i)?;
            let t = Instant::now();
            sim.use_block(clk);
            settle(&mut sim);
            reference += t.elapsed();
            code.phase(false, row, &mut out)?;
            check(&sim, &outputs, &out, *expected, i)?;
            last = *expected;
        }
        code.reset();
        for (i, (row, expected)) in cases.iter().enumerate() {
            code.cycle(row, &mut out)?;
            if word(&out) != *expected {
                return Err(format!("cycle replay mismatch {i}").into());
            }
        }
        let iterations = 1_000_000;
        code.reset();
        let t = Instant::now();
        for i in 0..iterations {
            let row = black_box(&cases[i % count].0);
            code.cycle(row, &mut out)?;
            black_box(&out);
            code.phase(false, row, &mut out)?;
            black_box(&out);
        }
        (
            code.operations(),
            compile,
            t.elapsed().as_nanos(),
            iterations,
        )
    } else {
        let plan = Circuit::compile(&sim, &inputs, &outputs)?;
        let ops = plan.operations();
        let mut code = Native::compile(plan)?;
        let compile = start.elapsed();
        for (i, (row, expected)) in cases.iter().enumerate() {
            let t = Instant::now();
            change(&mut sim, &inputs, &mut prev, row);
            settle(&mut sim);
            reference += t.elapsed();
            code.evaluate(row, &mut out)?;
            check(&sim, &outputs, &out, *expected, i)?;
        }
        let iterations = (100_000_000 / ops.max(1)).clamp(20000, 1_000_000);
        let t = Instant::now();
        for i in 0..iterations {
            code.evaluate(black_box(&cases[i % count].0), &mut out)?;
            black_box(&out);
        }
        (ops, compile, t.elapsed().as_nanos(), iterations)
    };
    let ticks = sim.tick_count() - start_tick;
    println!(
        "{name},{blocks},{count},{ticks},{ops},{:.3},{:.3},{:.3}",
        compile.as_secs_f64() * 1e3,
        reference.as_secs_f64() * 1e6 / count as f64,
        ns as f64 / iterations as f64
    );
    Ok(())
}
fn main() -> Result<(), Error> {
    let args: Vec<_> = std::env::args().collect();
    let dir = Path::new(args.get(1).map_or("research/redstone-eda/showcase", String::as_str));
    let limit = args.get(2).map_or(Ok(0), |s| s.parse::<usize>())?;
    let mut failed = false;
    println!("name,blocks,cases,game_ticks,ops,compile_ms,tick_us,jit_ns");
    for name in [
        "dff",
        "register4",
        "counter4",
        "accumulator4",
        "adder4_cells",
        "mult4x4_stacked",
        "alu8",
        "kogge_stone_32bit",
    ] {
        if let Err(e) = bench(dir, name, limit) {
            failed = true;
            eprintln!("{name}: {e}")
        }
    }
    if failed {
        return Err("one or more systems failed".into());
    }
    Ok(())
}
