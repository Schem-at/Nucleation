//! Clocked raster display. Each OUT shifts the previous rows down one line
//! and copies the accumulator into the top line of independent D flip-flops.
#[path = "../cpu8/assembler.rs"]
mod assembler;
#[path = "../cpu8/isa.rs"]
mod isa;
#[cfg(feature = "mc-tick")]
#[path = "../cpu8/reference.rs"]
mod reference;

use isa::Rom;
use nucleation_hdl::{plan_blif, Compiled, PlanOptions, PortLayout};
use std::{fmt::Write, time::Instant};

const WIDTH: usize = 8;
#[cfg(feature = "mc-tick")]
const CPU_BITS: usize = WIDTH + 3;

fn raster(cpu: &str, columns: usize, rows: usize) -> String {
    let mut text = String::new();
    for line in cpu.strip_suffix(".end\n").unwrap().lines() {
        text.push_str(line);
        if line.starts_with(".outputs ") {
            for i in 0..columns * rows {
                write!(text, " pixel[{i}]").unwrap();
            }
        }
        text.push('\n');
    }
    for i in 0..rows * columns {
        let source = if i < columns {
            format!("acc[{i}]")
        } else {
            format!("pixel[{}]", i - columns)
        };
        writeln!(text, ".names emit pixel[{i}] {source} next{i}\n01- 1\n1-1 1\n.latch next{i} pixel[{i}] re clk 0").unwrap();
    }
    text.push_str(".end\n");
    text
}

fn panel(rows: usize) -> PortLayout {
    let mut ports = PortLayout::from([
        ("clk".into(), (9, 4)),
        ("halted".into(), (10, 0)),
        ("emit".into(), (10, 1)),
    ]);
    for i in 0..WIDTH {
        ports.insert(format!("acc[{i}]"), (8, i as i32));
    }
    for i in 0..3 {
        ports.insert(format!("pc[{i}]"), (9, i));
    }
    for i in 0..rows * WIDTH {
        ports.insert(
            format!("pixel[{i}]"),
            (
                (WIDTH - 1 - i % WIDTH) as i32,
                (rows - 1 - i / WIDTH) as i32,
            ),
        );
    }
    ports
}

fn layout(rows: usize, switches: bool) -> PortLayout {
    let mut ports = panel(rows);
    if switches {
        for i in 0..64 {
            ports.insert(format!("rom[{i}]"), (11 + i / 8, i % 8));
        }
    }
    ports
}

/// Match the physical panel to its ordinal layout, including any constant
/// status lamps which the compiler drives directly without a dust probe.
#[cfg(feature = "mc-tick")]
fn lamps(c: &Compiled, rows: usize) -> Result<Vec<(i32, i32)>, String> {
    let mut lamps = Vec::new();
    for (&(x, y, z), state) in &c.build.cells {
        if x == 0 && state == "minecraft:redstone_lamp[lit=false]" {
            lamps.push((z, y));
        }
    }
    if lamps.len() != c.outputs.len() {
        return Err(format!(
            "expected {} panel lamps, found {}",
            c.outputs.len(),
            lamps.len()
        ));
    }
    lamps.sort_unstable();
    let layout = panel(rows);
    let mut order: Vec<_> = (0..c.outputs.len()).collect();
    order.sort_by_key(|&i| layout[&c.outputs[i].0]);
    let mut positions = vec![(0, 0); lamps.len()];
    for ((z, y), index) in lamps.into_iter().zip(order) {
        positions[index] = (y, z);
    }
    Ok(positions)
}

#[cfg(feature = "mc-tick")]
fn verify(c: &Compiled, rom: &Rom, rows: usize, period: u64) -> Result<Vec<u8>, String> {
    use isa::Op;
    use nucleation_hdl::{verify::simulate, Value};
    use reference::Model;
    let lamp_positions = lamps(c, rows)?;
    let mut sim = simulate(&c.build, 30_000)?;
    sim.sim.discard_recording();
    // The optional ROM has one lever per instruction bit, all initially off.
    for (i, &(_, (x, y, z))) in c.levers.iter().enumerate() {
        if rom[i / 8] & (1 << (i % 8)) != 0 {
            sim.use_block(x, y, z);
        }
    }
    if !sim.settle(30_000) {
        return Err("program did not settle before the first clock".into());
    }
    let (x, y, z) = c.clock.as_ref().unwrap().lever;
    let mut cpu = Model::reset(false);
    let mut screen = [0u8; 8];
    let mut stopped = false;
    let mut writes = 0;
    let initial = sim.sim.tick_count();
    assert_eq!(c.latches.len(), CPU_BITS + WIDTH * rows);
    assert_eq!(c.outputs.len(), CPU_BITS + 2 + WIDTH * rows);
    let pack = |cpu: Model, screen| {
        u128::from(cpu.latches(WIDTH)) | (u128::from(u64::from_le_bytes(screen)) << CPU_BITS)
    };
    for cycle in 0..=256 {
        let op = cpu.opcode(rom).unwrap();
        let next = cpu.next(WIDTH, rom);
        let mut next_screen = screen;
        if op == Op::Out {
            next_screen[..rows].rotate_right(1);
            next_screen[0] = cpu.arch.acc as u8;
            writes += 1;
        }

        // Check both sides of each register before the next clock pulse.
        let q = pack(cpu, screen);
        let d = pack(next, next_screen);
        for (i, ff) in c.latches.iter().enumerate() {
            for (net, (x, y, z), data) in [(&ff.q, ff.q_port, q), (&ff.d, ff.d_port, d)] {
                let power = sim.power(x, y, z);
                let want = data & (1 << i) != 0;
                if power < 0 || (power > 0) != want {
                    return Err(format!(
                        "edge {cycle} {net}: expected {want}, latch contact power {power}"
                    ));
                }
            }
        }

        let pixel_start = CPU_BITS + 2;
        let expected = u128::from(cpu.latches(WIDTH))
            | (u128::from(op == Op::Halt) << CPU_BITS)
            | (u128::from(op == Op::Out) << (CPU_BITS + 1))
            | (u128::from(u64::from_le_bytes(screen)) << pixel_start);
        let mut pixels = 0u64;
        for (i, (name, val)) in c.outputs.iter().enumerate() {
            let want = expected & (1 << i) != 0;
            let (y, z) = lamp_positions[i];
            if let Value::Vid(id) = val {
                let (px, py, pz) = c.probes[id];
                if (py, pz) != (y, z) {
                    return Err(format!("connector for {name} is misaligned with its lamp"));
                }
                let power = sim.power(px, py, pz);
                if power < 0 || (power > 0) != want {
                    return Err(format!(
                        "edge {cycle} {name}: expected {want}, connector power {power}"
                    ));
                }
            } else if i >= pixel_start {
                return Err(format!("missing pixel connector for {name}"));
            }
            let lit = match sim.block(0, y, z) {
                "minecraft:redstone_lamp[lit=true]" => true,
                "minecraft:redstone_lamp[lit=false]" => false,
                other => {
                    return Err(format!(
                        "expected lamp for {name} at (0,{y},{z}), found {other}"
                    ))
                }
            };
            if lit != want {
                return Err(format!(
                    "edge {cycle} {name}: expected {want}, lamp lit={lit}"
                ));
            }
            if i >= pixel_start && lit {
                pixels |= 1 << (i - pixel_start);
            }
        }
        if stopped {
            let ticks = sim.sim.tick_count() - initial;
            if ticks != cycle * period {
                return Err("simulation stopped early".into());
            }
            println!("HALT held, {writes} writes, {cycle} cycles, {ticks} gt. Checked {} lamps, their connectors and {} registers at each sample.", c.outputs.len(), c.latches.len());
            return Ok(pixels.to_le_bytes()[..rows].to_vec());
        }
        if cycle == 256 {
            break;
        }
        stopped = op == Op::Halt;
        sim.use_block(x, y, z);
        sim.run_gt(period / 2);
        sim.use_block(x, y, z);
        sim.run_gt(period - period / 2);
        cpu = next;
        screen = next_screen;
    }
    Err("no confirmed HALT after 256 cycles".into())
}

#[cfg(not(feature = "mc-tick"))]
fn verify(_: &Compiled, _: &Rom, _: usize, _: u64) -> Result<Vec<u8>, String> {
    Err("enable the mc-tick feature to verify physical lamps".into())
}

fn main() -> Result<(), String> {
    let mut rom = None;
    let mut switches = false;
    let mut rows = 8;
    let mut dump = false;
    let mut period = None;
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        if (flag == "--asm" || !flag.starts_with('-')) && rom.is_some() {
            return Err("choose only one program".into());
        }
        match flag.as_str() {
            "--help" | "-h" => {
                println!("display [walk|fill|countdown|wrap|--asm FILE] [--switches] [--rows 1..8] [--period TICKS] [--blif]");
                return Ok(());
            }
            "--asm" => {
                let path = args.next().ok_or("missing file after --asm")?;
                let source = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
                rom = Some(assembler::assemble(&source).map_err(|e| format!("{path}: {e}"))?);
            }
            "walk" => rom = Some(isa::WALK),
            "countdown" => rom = Some(isa::COUNTDOWN),
            "wrap" => rom = Some(isa::WRAP),
            "fill" => {
                rom = Some(assembler::assemble(include_str!(
                    "../cpu8/programs/fill.asm"
                ))?)
            }
            "--switches" => switches = true,
            "--rows" => {
                rows = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|v| (1..=8).contains(v))
                    .ok_or("choose --rows from 1 to 8")?
            }
            "--period" => {
                period = Some(
                    args.next()
                        .and_then(|v| v.parse().ok())
                        .filter(|&v| v >= 2)
                        .ok_or("period must include high and low phases")?,
                )
            }
            "--blif" => dump = true,
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    let rom = rom.unwrap_or(isa::WALK);
    let text = raster(
        &isa::blif(WIDTH, (!switches).then_some(&rom), false),
        WIDTH,
        rows,
    );
    if dump {
        print!("{text}");
        return Ok(());
    }
    let now = Instant::now();
    let (c, r) = plan_blif(
        &text,
        "cpu8",
        &layout(rows, switches),
        &PlanOptions::default(),
    )
    .map_err(|e| e.to_string())?;
    let period =
        period.unwrap_or_else(|| u64::from(c.clock.as_ref().unwrap().est_min_period_gt).max(600));
    println!(
        "{WIDTH}x{rows}, {} cells, {:?}, compiled in {:?}, period {period} gt",
        r.candidates[r.selected].volume,
        c.stats,
        now.elapsed()
    );
    let now = Instant::now();
    let pixels = verify(&c, &rom, rows, period)?;
    for row in pixels {
        println!("{row:08b}");
    }
    println!("PASS in {:?}", now.elapsed());
    Ok(())
}

#[cfg(test)]
mod tests;
