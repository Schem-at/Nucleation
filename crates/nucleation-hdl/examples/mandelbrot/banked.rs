//! A physical two-read, one-write register file executes the program.
//! Only the clock lever is driven. The split HDL model below receives
//! reference operands solely to check the internal physical probes.
use super::{
    check::{self, Report},
    cpu::{self, Config},
    isa::Ins,
};
use nucleation_hdl::{components::Component, verify::simulate, Banked, PortLayout};
use std::time::Instant;

pub fn run(
    gold: &Component,
    rom: &[Ins],
    cfg: Config,
    period: Option<u64>,
    use_lanes: bool,
) -> Result<Report, String> {
    let (logic, layout) = cpu::with_register_ports(rom, cfg);
    let chip = route(
        &logic,
        if use_lanes {
            Some(layout.ok_or("the program has no complete three-word group")?)
        } else {
            None
        },
    )?;
    if use_lanes {
        println!("Routed three internal 8-bit words across the logic channel");
    }
    // The panel estimate ends at its output contacts. The complete
    // path also has to cross the address lines, file and the word buses.
    let period = period.unwrap_or(u64::from(chip.logic_period_gt) + 156);
    println!("Banked CPU: {} blocks {:?}, {} logic latches, 16 × 8 register file in {} blocks, clock period {period} game ticks",
        chip.build.cells.len(),chip.build.bounds(),chip.latches.len(),chip.bank_blocks);
    let mut reference = logic.simulator().map_err(|e| e.to_string())?;
    let mut sim = simulate(&chip.build, 30000)?;
    sim.sim.discard_recording();
    let (x, y, z) = chip.clock;
    let start = Instant::now();
    let initial = sim.sim.tick_count();
    let signals: Vec<_> = chip
        .latches
        .iter()
        .map(|ff| (logic.signal(&ff.q).unwrap(), ff))
        .collect();
    let report = check::run(gold, rom, cfg, |edge, g| {
        if edge > 0 {
            sim.use_block(x, y, z);
            sim.run_gt(period / 2);
            sim.use_block(x, y, z);
            sim.run_gt(period - period / 2);
        }
        // The reference ROM may have removed unreachable register
        // words. The whole 16-word physical file remains in the layout.
        let mut regs = [0u64; 16];
        for (i, word) in chip.storage.iter().enumerate() {
            let name = format!("r{i}");
            let val = if gold.signal(&format!("{name}[0]")).is_some() {
                g.read(&name).unwrap()
            } else {
                0
            };
            regs[i] = val;
            for (bit, copies) in word.iter().enumerate() {
                for &(u, v, w) in copies {
                    assert_eq!(
                        sim.powered(u, v, w),
                        Some(val >> bit & 1 != 0),
                        "bank R{i} bit {bit} at {edge}"
                    );
                }
            }
        }
        for (j, pins) in chip.reads.iter().enumerate() {
            let addr = reference.read(&format!("read_addr{j}")).unwrap() as usize;
            let val = regs[addr];
            reference.drive(&format!("q{j}"), val).unwrap();
            for (i, &(u, v, w)) in pins.iter().enumerate() {
                assert_eq!(
                    sim.on(u, v, w),
                    val >> i & 1 != 0,
                    "operand {j}, R{addr} bit {i} at {edge}"
                );
            }
        }
        for &(signal, ff) in &signals {
            let (u, v, w) = ff.q_port;
            assert_eq!(
                sim.on(u, v, w),
                reference.bit(signal).unwrap(),
                "{} at {edge}",
                ff.q
            );
        }
        for (key, &(u, v, w)) in &chip.lamps {
            let lit = match sim.block(u, v, w) {
                "minecraft:redstone_lamp[lit=true]" => true,
                "minecraft:redstone_lamp[lit=false]" => false,
                state => panic!("missing lamp {key}, found {state}"),
            };
            assert_eq!(
                lit,
                g.bit(gold.signal(key).unwrap()).unwrap(),
                "lamp {key} at {edge}"
            );
        }
        let data = reference.read("data").unwrap();
        for (i, &(u, v, w)) in chip.data.iter().enumerate() {
            assert_eq!(
                sim.powered(u, v, w),
                Some(data >> i & 1 != 0),
                "writeback bit {i} at {edge}"
            );
        }
        if edge % 250 == 0 || g.read("halt").unwrap() == 1 {
            println!(
                "edge {edge:4}  lamps {:016x}  {:.2?}",
                g.read("pixel").unwrap().reverse_bits(),
                start.elapsed()
            );
        }
        reference.tick();
    });
    let ticks = sim.sim.tick_count() - initial;
    assert_eq!(ticks, period * report.edges as u64);
    println!(
        "{ticks} game ticks in {:.2?}, {:.0} TPS",
        start.elapsed(),
        ticks as f64 / start.elapsed().as_secs_f64()
    );
    Ok(report)
}

#[test]
#[ignore = "route and clock a complete two-stage CPU with a procedural register file"]
fn physical_product_demo() {
    let cfg = Config {
        bus: cpu::Bus::Cached { wait: 3 },
        multiplier: true,
        size: 8,
        pipeline: true,
    };
    let rom = super::assemble(super::DEMO).unwrap();
    let r = run(&cpu::build(&rom, cfg), &rom, cfg, Some(360), false).unwrap();
    assert_eq!(
        (r.pixels, r.bubbles, r.stalls, r.edges),
        (super::PRODUCTS, 1, 3, 34)
    );
}

fn route(logic: &Component, layout: Option<nucleation_hdl::LaneLayout>) -> Result<Banked, String> {
    let mut lamps = PortLayout::from([("halt".into(), (15, 7))]);
    for i in 0..64 {
        lamps.insert(format!("pixel[{i}]"), (7 + i % 8, 7 - i / 8));
    }
    let Some(mut lanes) = layout else {
        return Banked::compile(logic, &lamps).map_err(|e| e.to_string());
    };
    // Test both sides of the channel without relaxing any bus constraints.
    // Break ties in the estimated period by the number of placed blocks.
    let first = Banked::compile_lanes(logic, &lamps, &lanes);
    lanes.regions.swap(0, 1);
    let second = Banked::compile_lanes(logic, &lamps, &lanes);
    let score = |c: &Banked| (c.logic_period_gt, c.build.cells.len());
    match (first, second) {
        (Ok(a), Ok(b)) if score(&b) < score(&a) => Ok(b),
        (Ok(a), _) | (_, Ok(a)) => Ok(a),
        (Err(a), Err(b)) => Err(format!("both channel orientations failed: {a}, {b}")),
    }
}

#[test]
#[ignore = "route both orientations of the full Mandelbrot processor"]
fn arithmetic_buses_follow_operand_rows() {
    let rom = super::assemble(super::SOURCE).unwrap();
    let cfg = Config {
        pipeline: true,
        ..cpu::Bus::Compact.into()
    };
    let (logic, layout) = cpu::with_register_ports(&rom, cfg);
    let layout = layout.unwrap();
    let expected = layout.buses.clone();
    let chip = route(&logic, Some(layout)).unwrap();
    let runs = &chip.logic_report.runs;
    assert_eq!(runs.len(), 24);
    for (bus, word) in expected.iter().enumerate() {
        for (bit, signal) in word.iter().enumerate() {
            let run = runs.iter().find(|r| (r.bus, r.bit) == (bus, bit)).unwrap();
            assert_eq!(&run.signal, signal);
            assert_eq!(run.start.1, 6 * bit as i32);
            assert_eq!(run.finish.1, run.start.1);
            assert_eq!(run.start.0, run.finish.0);
            assert_ne!(run.start.2, run.finish.2);
        }
    }
}

#[test]
#[ignore = "route both orientations and run the multiplier with grouped load paths"]
fn physical_product_with_lanes() {
    let cfg = Config {
        bus: cpu::Bus::Cached { wait: 3 },
        multiplier: true,
        size: 8,
        pipeline: true,
    };
    let rom = super::assemble(super::DEMO).unwrap();
    let r = run(&cpu::build(&rom, cfg), &rom, cfg, Some(440), true).unwrap();
    assert_eq!(
        (r.pixels, r.bubbles, r.stalls, r.edges),
        (super::PRODUCTS, 1, 3, 34)
    );
}
