//! A small 8- or 16-bit accumulator CPU as a sequential synthesis workload.
//! See README.md for the ISA, examples and fixed-period clock protocol.
mod assembler;
mod isa;
#[cfg(any(feature = "mc-tick", test))]
mod reference;

use isa::{Rom, COUNTDOWN, WALK, WRAP};
use nucleation_hdl::{compile_blif, plan_blif, Compiled, Objective, PlanOptions, PortLayout};
use std::time::Instant;

#[cfg(feature = "mc-tick")]
fn verify(c: &Compiled, width: usize, rom: &Rom, period: u64, limit: usize) -> Result<(), String> {
    use isa::Op;
    use nucleation_hdl::{
        verify::{simulate, Sim},
        Value,
    };
    use reference::Model;
    let mut sim = simulate(&c.build, 30_000)?;
    sim.sim.discard_recording();
    for (i, &(_, (x, y, z))) in c.levers.iter().enumerate() {
        if rom[i / 8] & (1 << (i % 8)) != 0 {
            sim.use_block(x, y, z);
        }
    }
    if !sim.settle(30_000) {
        return Err("Initial state did not settle".into());
    }
    let port = |s: &Sim, i: usize| -> bool {
        match &c.outputs[i].1 {
            Value::Const(bit) => *bit != 0,
            Value::Vid(id) => {
                let (x, y, z) = c.probes[id];
                s.on(x, y, z)
            }
        }
    };
    let clk = c.clock.as_ref().unwrap().lever;
    let pipeline = c.outputs.len() == width + 6;
    let mut want = Model::reset(pipeline);
    let mut outputs = Vec::new();
    let mut stopped = false;
    let mut retired = 0;
    let mut elapsed = std::time::Duration::ZERO;
    let initial_tick = sim.sim.tick_count();
    for k in 0..=limit {
        let mut acc = 0u16;
        for bit in 0..width {
            acc |= (port(&sim, bit) as u16) << bit;
        }
        let mut pc = 0u8;
        for i in 0..3 {
            pc |= (port(&sim, width + i) as u8) << i;
        }
        let halt = port(&sim, width + 3);
        let emit = port(&sim, width + 4);
        let valid = !pipeline || port(&sim, width + 5);
        let op = want.opcode(rom);
        if pc != want.fetch_pc()
            || acc != want.arch.acc
            || halt != (op == Some(Op::Halt))
            || emit != (op == Some(Op::Out))
            || valid != want.valid
        {
            return Err(format!("edge {k}: expected {want:?} opcode {op:?}, got fetch PC {pc}, A={acc}, halt={halt}, emit={emit}, valid={valid}"));
        }
        let next = want.next(width, rom);
        let data = next.latches(width);
        let state = want.latches(width);
        for (i, ff) in c.latches.iter().enumerate() {
            let d = (data >> i) & 1 != 0;
            let q = (state >> i) & 1 != 0;
            let (x, y, z) = ff.d_port;
            if matches!(ff.d_val, Value::Vid(_)) && sim.on(x, y, z) != d {
                return Err(format!("edge {k}: D port {} should be {d}", ff.d));
            }
            let (x, y, z) = ff.q_port;
            if sim.on(x, y, z) != q {
                return Err(format!("edge {k}: Q port {} should be {q}", ff.q));
            }
        }
        if stopped {
            let ticks = (k as u128) * u128::from(period);
            let cpi = k as f64 / retired as f64;
            if u128::from(sim.sim.tick_count() - initial_tick) != ticks {
                return Err("simulation stopped before the final scheduled tick".into());
            }
            println!("Confirmed HALT hold, outputs {outputs:?}");
            println!("{retired} instructions in {k} cycles, {ticks} gt, {cpi:.3} cycles/instruction, {:.2} gt/instruction",cpi*period as f64);
            let seconds = elapsed.as_secs_f64();
            println!("Rust clock drive and simulation {seconds:.6} s, {:.0} TPS, {:.2} retired instructions/s",
                     ticks as f64 / seconds, retired as f64 / seconds);
            return Ok(());
        }
        if let Some(op) = op {
            println!(
                "{k:4} PC={} A={acc:04x} ROM={:02x} {op:?}",
                want.arch.pc, rom[want.arch.pc as usize]
            );
            retired += 1;
        } else {
            println!("{k:4} fetch PC={pc} A={acc:04x} bubble");
        }
        if emit {
            outputs.push(acc);
        }
        if k == limit {
            break;
        }
        stopped = halt;
        let start = Instant::now();
        sim.use_block(clk.0, clk.1, clk.2);
        sim.run_gt(period / 2);
        sim.use_block(clk.0, clk.1, clk.2);
        sim.run_gt(period - period / 2);
        elapsed += start.elapsed();
        want = next;
    }
    Err(format!("No confirmed HALT within {limit} cycles"))
}
#[cfg(not(feature = "mc-tick"))]
fn verify(_: &Compiled, _: usize, _: &Rom, _: u64, _: usize) -> Result<(), String> {
    Err("Enable the mc-tick feature to simulate the CPU".into())
}
fn panel(width: usize, switches: bool, pipeline: bool) -> PortLayout {
    let mut layout = PortLayout::from([
        ("clk".into(), (-1, -1)),
        ("halted".into(), (12, 0)),
        ("emit".into(), (12, 1)),
    ]);
    if pipeline {
        layout.insert("valid".into(), (12, 2));
    }
    if switches {
        for i in 0..64 {
            layout.insert(format!("rom[{i}]"), (i / 8, i % 8));
        }
    }
    for i in 0..width {
        layout.insert(format!("acc[{i}]"), (10, i as i32));
    }
    for i in 0..3 {
        layout.insert(format!("pc[{i}]"), (11, i));
    }
    layout
}

fn program(input: &str) -> Result<Rom, String> {
    match input {
        "countdown" => Ok(COUNTDOWN),
        "wrap" => Ok(WRAP),
        "walk" => Ok(WALK),
        "fill" => assembler::assemble(include_str!("programs/fill.asm")),
        code if code.len() == 16 && code.is_ascii() => {
            let mut rom = [0; 8];
            for (i, w) in rom.iter_mut().enumerate() {
                *w = u8::from_str_radix(&code[2 * i..2 * i + 2], 16).map_err(|e| e.to_string())?;
            }
            Ok(rom)
        }
        _ => Err("Use countdown, wrap, walk, fill, 16 hexadecimal digits or --asm FILE".into()),
    }
}

fn default_period(c: &Compiled, panel: bool) -> u64 {
    let estimate = u64::from(c.clock.as_ref().unwrap().est_min_period_gt);
    if panel {
        estimate.max(600)
    } else {
        estimate
    }
}

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1).peekable();
    let width = match args.peek().map(String::as_str) {
        Some("8" | "16") => args.next().unwrap().parse::<usize>().unwrap(),
        _ => 8,
    };
    let mut rom = None;
    let mut switches = false;
    let mut route = None;
    let mut objective = Objective::FirstFit;
    let mut pipeline = false;
    let mut dump = false;
    let mut hex = false;
    let mut compile_only = false;
    let mut period = None;
    let mut limit = 256;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--help" | "-h" => {
                println!("cpu8 [8|16] [countdown|wrap|walk|fill|HEX|--asm FILE] [--panel|--legacy] [--goal speed|volume|blocks] [--switches] [--pipeline] [--period TICKS] [--limit CYCLES] [--hex|--blif|--compile-only]");
                return Ok(());
            }
            "--asm" => {
                if rom.is_some() {
                    return Err("choose one program".into());
                }
                let path = args.next().ok_or("missing file after --asm")?;
                let source = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
                rom = Some(assembler::assemble(&source).map_err(|e| format!("{path}: {e}"))?);
            }
            "--hex" => hex = true,
            "--panel" | "--legacy" => {
                if route.is_some() {
                    return Err("select only one of --panel and --legacy".into());
                }
                route = Some(flag == "--panel");
            }
            "--goal" => {
                objective = match args.next().as_deref() {
                    Some("speed") => Objective::Speed,
                    Some("volume") => Objective::Volume,
                    Some("blocks") => Objective::Blocks,
                    _ => return Err("choose speed, volume or blocks after --goal".into()),
                };
            }
            "--pipeline" => pipeline = true,
            "--switches" => switches = true,
            "--blif" => dump = true,
            "--compile-only" => compile_only = true,
            "--period" => {
                period = Some(
                    args.next()
                        .ok_or("missing period")?
                        .parse::<u64>()
                        .map_err(|_| "invalid period")?,
                )
            }
            "--limit" => {
                limit = args
                    .next()
                    .ok_or("missing cycle limit")?
                    .parse()
                    .map_err(|_| "invalid cycle limit")?
            }
            other if !other.starts_with('-') => {
                if rom.is_some() {
                    return Err("choose one program".into());
                }
                rom = Some(program(other)?);
            }
            other => return Err(format!("unknown option {other}")),
        }
    }
    let use_panel = route.unwrap_or(true);
    if !use_panel && objective != Objective::FirstFit {
        return Err("the 3D planner handles --goal, remove --legacy to use it".into());
    }
    let rom = rom.unwrap_or(COUNTDOWN);
    if hex {
        if dump || compile_only {
            return Err("use --hex alone for ROM output".into());
        }
        for byte in rom {
            print!("{byte:02x}")
        }
        println!();
        return Ok(());
    }
    let text = isa::blif(width, (!switches).then_some(&rom), pipeline);
    if dump {
        print!("{text}");
        return Ok(());
    }
    let now = Instant::now();
    let name = format!("cpu{width}");
    let c = if use_panel {
        let options = PlanOptions {
            objective,
            ..Default::default()
        };
        let (c, r) = plan_blif(&text, &name, &panel(width, switches, pipeline), &options)
            .map_err(|e| e.to_string())?;
        let best = &r.candidates[r.selected];
        println!("Plan {objective:?}, routed {}/{} layouts, {} cells of enclosing volume, estimated data {} gt and clock {} gt",
            r.candidates.len(),r.attempts,best.volume,best.delay_gt,best.clock_gt);
        c
    } else {
        compile_blif(&text, &name).map_err(|e| e.to_string())?
    };
    let period = period.unwrap_or_else(|| default_period(&c, use_panel));
    if period < 2 {
        return Err("period must include high and low phases".into());
    }
    println!(
        "Compiled {:?} in {:?}, period {period} gt",
        c.stats,
        now.elapsed()
    );
    if compile_only {
        return Ok(());
    }
    let now = Instant::now();
    verify(&c, width, &rom, period, limit)?;
    println!("PASS in {:?}", now.elapsed());
    Ok(())
}

#[cfg(test)]
mod tests;
