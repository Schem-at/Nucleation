//! Simulate a complete placed processor. There is exactly one input.
//! No writeback, control or display data comes from the host.
use super::{
    check::{self, Report},
    cpu::Config,
    isa::Ins,
};
use nucleation_hdl::{components::Component, verify::simulate, PortLayout};
use std::time::Instant;

pub fn run(c: &Component, rom: &[Ins], config: impl Into<Config>) -> Result<Report, String> {
    let config = config.into();
    let mut pins = PortLayout::from([("clk".into(), (0, 3)), ("halt".into(), (9, 7))]);
    for i in 0..64 {
        pins.insert(format!("pixel[{i}]"), (1 + i % 8, 7 - i / 8));
    }
    let start = Instant::now();
    let mut chip = c.compile(&pins).map_err(|e| e.to_string())?;
    // On a pipelined layout also try the spare column on the opposite
    // side. Moving only the clock can avoid a nine-block grid fallback.
    if config.pipeline {
        pins.insert("clk".into(), (9, 5));
        if let Ok(other) = c.compile(&pins) {
            let score = |design: &nucleation_hdl::Compiled| {
                (
                    design.clock.as_ref().unwrap().est_min_period_gt,
                    design.stats.blocks,
                )
            };
            if score(&other) < score(&chip) {
                chip = other;
            }
        }
    }
    assert!(chip.inputs.is_empty());
    let clock = chip.clock.as_ref().unwrap();
    let period = u64::from(clock.est_min_period_gt);
    println!(
        "Placed {} blocks, {:?}, {} latches, period {period} game ticks, planned in {:.2?}",
        chip.stats.blocks,
        chip.stats.bounds,
        chip.latches.len(),
        start.elapsed()
    );
    let mut sim = simulate(&chip.build, 30000)?;
    sim.sim.discard_recording();
    let regs: Vec<_> = chip
        .latches
        .iter()
        .map(|l| (c.signal(&l.q).unwrap(), l))
        .collect();
    let lamps: Vec<_> = chip
        .outputs
        .iter()
        .map(|(name, _)| {
            let (_, y, z) = chip.probes[&chip.comp.vid(name, 1)];
            (c.signal(name).unwrap(), y, z, name)
        })
        .collect();
    let (x, y, z) = clock.lever;
    let initial = sim.sim.tick_count();
    let now = Instant::now();
    let report = check::run(c, rom, config, |edge, s| {
        if edge > 0 {
            sim.use_block(x, y, z);
            sim.run_gt(period / 2);
            sim.use_block(x, y, z);
            sim.run_gt(period - period / 2);
        }
        for &(signal, ff) in &regs {
            let (x, y, z) = ff.q_port;
            let value = sim.power(x, y, z);
            assert!(value >= 0, "missing dust at {:?}", ff.q_port);
            assert_eq!(value > 0, s.bit(signal).unwrap(), "{} at edge {edge}", ff.q);
        }
        let mut pixels = 0u64;
        for &(signal, y, z, name) in &lamps {
            let lit = match sim.block(0, y, z) {
                "minecraft:redstone_lamp[lit=true]" => true,
                "minecraft:redstone_lamp[lit=false]" => false,
                state => panic!("missing lamp {name}, found {state}"),
            };
            assert_eq!(lit, s.bit(signal).unwrap(), "lamp {name} at edge {edge}");
            if name != "halt" {
                pixels = 2 * pixels + u64::from(lit);
            }
        }
        if edge % 250 == 0 || s.read("halt").unwrap() == 1 {
            println!("edge {edge:4}  lamps {pixels:016x}  {:.2?}", now.elapsed());
        }
    });
    let ticks = sim.sim.tick_count() - initial;
    assert_eq!(ticks, period * report.edges as u64);
    println!(
        "{ticks} game ticks in {:.2?}, {:.0} TPS",
        now.elapsed(),
        ticks as f64 / now.elapsed().as_secs_f64()
    );
    Ok(report)
}
