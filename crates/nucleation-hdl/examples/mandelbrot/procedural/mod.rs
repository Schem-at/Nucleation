//! A completely tiled implementation of the small two-stage machine.
//! The assembly programs the control array. No gate placer or general
//! route search runs on this path. The HDL and ISA models are observers.
pub(super) mod core;
mod link;
mod program;
mod taps;
pub(super) mod wire;

use super::{check, cpu, isa::Ins};
use core::{CLK, LEVER, RAMCLK};
use nucleation_hdl::{components::Component, hardware::Point, verify::simulate, Tile};
use program::{idx, terms, CARRY, FEEDBACK, HALT_LAMP, STOP, VALID, WIDTH, ZERO};
use std::time::Instant;
use wire::{Board, WiringResult};

// Measured on the 54-word local benchmark. Custom programs can
// add control terms and take longer to propagate.
pub const BENCHMARK_PERIOD: u64 = 244;

fn assemble_chip(design: Vec<program::Product>) -> WiringResult<Tile> {
    let mut board = Board(Tile::default());
    board.local_core()?;
    board.local_io()?;
    board.link(6, -66)?;
    board.local_taps()?;
    board.control(design)?;
    board.feedback()?;
    Ok(board.0)
}

pub fn run(
    gold: &Component,
    rom: &[Ins],
    cfg: cpu::Config,
    period: Option<u64>,
) -> Result<check::Report, String> {
    if !cfg.pipeline || cfg.multiplier || !matches!(cfg.bus, cpu::Bus::Compact) || cfg.size != 8 {
        return Err(
            "the procedural processor requires the 8×8 pipeline with local RAM and no multiplier"
                .into(),
        );
    }
    let period = period.unwrap_or(328);
    let rows = terms(rom).map_err(|e| e.to_string())?;
    let chip = assemble_chip(rows.clone()).map_err(|e| e.to_string())?;
    let (lo, hi) = chip.build.bounds();
    println!("Procedural CPU with {} control terms, {} blocks, {} × {} × {}, {period} game ticks per cycle",
             rows.len(),chip.build.cells.len(),hi.0-lo.0+1,hi.1-lo.1+1,hi.2-lo.2+1);
    let mut s = simulate(&chip.build, 5000)?;
    s.sim.discard_recording();
    let q = &chip.outputs["issue.q"];
    let d = &chip.outputs["rom.q"];
    let (logic, _) = cpu::with_register_ports(rom, cfg);
    let mut reference = logic.simulator().map_err(|e| e.to_string())?;
    let mut issued = [false; WIDTH];
    let initial = s.sim.tick_count();
    let start = Instant::now();
    let report = check::run(gold, rom, cfg, |edge, g| {
        if edge > 0 {
            for ticks in [period / 2, period - period / 2] {
                s.use_block(LEVER.0, LEVER.1, LEVER.2);
                s.run_gt(ticks);
            }
        }
        let read = |(x, y, z): Point| s.powered(x, y, z).unwrap_or_else(|| s.on(x, y, z));
        let sample = |bits: &[Point]| {
            bits.iter()
                .rev()
                .fold(0, |a, &p| a * 2 + u64::from(read(p)))
        };
        let lamp = |(x, y, z): Point| match s.block(x, y, z) {
            "minecraft:redstone_lamp[lit=true]" => true,
            "minecraft:redstone_lamp[lit=false]" => false,
            state => panic!("expected a lamp at ({x},{y},{z}), found {state}"),
        };
        let valid = read(q[VALID]);
        let data = sample(&chip.inputs["file.data"]);
        assert_eq!(
            sample(&q[..6]),
            g.read("fetch_pc").unwrap() & 63,
            "fetch address at {edge}"
        );
        assert_eq!(
            valid,
            g.read("exec_valid").unwrap() != 0,
            "execute valid at {edge}"
        );
        for (f, n) in [(ZERO, "z"), (CARRY, "c"), (STOP, "halt")] {
            assert_eq!(read(q[f]), g.read(n).unwrap() != 0, "{n} at {edge}");
        }
        assert_eq!(lamp(HALT_LAMP), read(q[STOP]), "halt lamp at {edge}");
        for (j, &p) in q.iter().enumerate() {
            // These two gaps in the instruction word carry the clock.
            if j != idx(CLK) && j != idx(RAMCLK) {
                assert_eq!(read(p), issued[j], "registered control {j} at {edge}");
            }
        }
        let mut regs = [0; 16];
        for (j, reg) in regs.iter_mut().enumerate() {
            let name = format!("r{j}");
            if gold.signal(&format!("{name}[0]")).is_some() {
                *reg = g.read(&name).unwrap();
            }
            for dz in [2, -2] {
                let got = (0..8)
                    .rev()
                    .fold(0, |n, k| n * 2 + u64::from(read((4 * j as i32, 2 * k, dz))));
                assert_eq!(got, *reg, "register {j} copy {dz} at {edge}");
            }
        }
        for j in 0..10 {
            let name = format!("m{}", if j < 8 { 240 + j } else { j - 8 });
            let expected = if gold.signal(&format!("{name}[0]")).is_some() {
                g.read(&name).unwrap()
            } else {
                0
            };
            let pins = &chip.outputs[&format!("io.q{j}")];
            assert_eq!(sample(pins), expected, "memory {j} at {edge}");
            if j < 8 {
                for (k, &(x, y, z)) in pins.iter().enumerate() {
                    assert_eq!(
                        lamp((x, y, z + 1)),
                        expected >> k & 1 != 0,
                        "lamp {j} bit {k} at {edge}"
                    );
                }
            }
        }
        // Check the two operand buses and writeback independently of
        // how the instruction register was encoded.
        for i in 0..2 {
            let reg = reference.read(&format!("read_addr{i}")).unwrap() as usize;
            let value = regs[reg];
            reference.drive(&format!("q{i}"), value).unwrap();
            assert_eq!(
                sample(&chip.outputs[&format!("file.q{i}")]),
                value,
                "operand {i} at {edge}"
            );
        }
        if valid {
            assert_eq!(data, reference.read("data").unwrap(), "writeback at {edge}");
        }
        assert_eq!(
            sample(&chip.inputs["file.enable"]),
            reference.read("enable").unwrap(),
            "file enable at {edge}"
        );
        assert_eq!(
            sample(&chip.inputs["file.write_addr"]),
            reference.read("write_addr").unwrap(),
            "write address at {edge}"
        );
        reference.tick();

        // Check the feedback pins and entire control word before every
        // edge. In particular, the return address must come from port B.
        let mut inputs = q[..FEEDBACK].iter().map(|&p| read(p)).collect::<Vec<_>>();
        inputs.push(data != 0);
        inputs.push(read(chip.outputs["alu.y"][8]));
        inputs.extend(chip.outputs["file.q1"][..6].iter().map(|&p| read(p)));
        for (j, &p) in chip.inputs["rom.addr"].iter().enumerate() {
            assert_eq!(read(p), inputs[j], "control input {j} at {edge}");
        }
        issued.fill(false);
        for (pat, out) in &rows {
            if pat
                .iter()
                .zip(&inputs)
                .all(|(v, &b)| v.is_none() || *v == Some(b))
            {
                for (dst, &v) in issued.iter_mut().zip(out) {
                    *dst |= v;
                }
            }
        }
        for (j, &p) in d.iter().enumerate() {
            assert_eq!(
                read(p),
                issued[j],
                "control input to register {j} at {edge}"
            );
        }
        if read(q[STOP]) {
            for (j, &p) in q.iter().enumerate() {
                assert_eq!(read(p), issued[j], "HALT must hold control bit {j}");
            }
        }
        if edge % 250 == 0 || read(q[STOP]) {
            println!(
                "edge {edge:4}  lamps {:016x}  {:.2?}",
                g.read("pixel").unwrap().reverse_bits(),
                start.elapsed()
            );
        }
    });
    let ticks = s.sim.tick_count() - initial;
    assert_eq!(ticks, period * report.edges as u64);
    println!(
        "{ticks} game ticks in {:.3?}, {:.0} TPS",
        start.elapsed(),
        ticks as f64 / start.elapsed().as_secs_f64()
    );
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isa::{assemble, golden, SOURCE};

    fn execute(source: &str, period: Option<u64>) -> check::Report {
        let cfg = cpu::Config {
            pipeline: true,
            ..cpu::Bus::Compact.into()
        };
        let rom = assemble(source).unwrap();
        run(&cpu::build(&rom, cfg), &rom, cfg, period).unwrap()
    }

    #[test]
    fn unsupported_control_words_are_rejected() {
        for src in [
            "LD R0, 2\nHALT",
            "ST R0, 0xf8\nHALT",
            "SHR R0\nHALT",
            "LD R1, 0xf1\nHALT",
            "LDI R0, 1",
        ] {
            let rom = assemble(src).unwrap();
            assert!(terms(&rom).is_err(), "{src}");
        }
        assert!(terms(&assemble(&"HALT\n".repeat(65)).unwrap()).is_err());
    }

    #[test]
    #[cfg_attr(
        debug_assertions,
        ignore = "use a release build for a clocked processor"
    )]
    fn physical_program() {
        let r = execute(
            "
            LDI R0, 127
            LDI R1, 1
            ADD R0, R1
            ST R0, 1
            LD R3, 1
            CMP R3, R0
            JC carry
            ST R0, 0xf1
        carry:
            JNZ bad
            CALL square
            ST R3, 0xf0
            XOR R3, R3
            JZ done
        bad:
            ST R0, 0xf2
        done:
            HALT
        square:
            SQR R3
            RET",
            None,
        );
        assert_eq!(r.pixels, [127, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(r.bubbles, 4);
        assert_eq!((r.reads, r.writes), (1, 1));
    }

    #[test]
    fn folded_frame_fits_the_standard_loader() {
        let chip = assemble_chip(terms(&assemble(SOURCE).unwrap()).unwrap()).unwrap();
        let (a, b) = chip.build.bounds();
        let volume = (b.0 - a.0 + 1) * (b.1 - a.1 + 1) * (b.2 - a.2 + 1);
        assert!(volume <= 8_000_000, "volume {volume}");
        assert!(chip.build.cells.len() < 120_000);
    }

    #[test]
    #[cfg_attr(debug_assertions, ignore = "use a release build for clock timing")]
    fn memory_write_hold_across_all_ten_words() {
        use nucleation_hdl::verify::Sim;
        let mut src = String::new();
        for val in [85, 170] {
            src.push_str(&format!("LDI R0, {val}\n"));
            for port in (240..248).chain(0..2) {
                src.push_str(&format!("ST R0, {port}\n"));
            }
        }
        src.push_str("HALT");
        let rom = assemble(&src).unwrap();
        let chip = assemble_chip(terms(&rom).unwrap()).unwrap();
        let mut sim = simulate(&chip.build, 5000).unwrap();
        sim.sim.discard_recording();
        let read = |s: &Sim, (x, y, z): Point| s.powered(x, y, z).unwrap_or_else(|| s.on(x, y, z));
        let clk = chip.inputs["io.clk"][0];
        let pins: Vec<_> = chip.inputs["io.write"]
            .iter()
            .chain(&chip.inputs["io.data"])
            .copied()
            .collect();
        for cycle in 0..rom.len() {
            let state: Vec<_> = pins.iter().map(|&p| read(&sim, p)).collect();
            assert!(!read(&sim, clk));
            sim.use_block(LEVER.0, LEVER.1, LEVER.2);
            let mut rise = None;
            for tick in 1..=BENCHMARK_PERIOD / 2 {
                sim.run_gt(1);
                if read(&sim, clk) {
                    rise.get_or_insert(tick);
                }
                // Parallel requires 32 ticks of hold at its own clock
                // contact. An early select change can write two words.
                if rise.is_some_and(|t| tick >= t + 32) {
                    break;
                }
                for (&pin, &want) in pins.iter().zip(&state) {
                    assert_eq!(
                        read(&sim, pin),
                        want,
                        "cycle {cycle}, tick {tick}, pin {pin:?}"
                    );
                }
            }
            let held = rise.expect("memory clock edge") + 32;
            assert!(held <= BENCHMARK_PERIOD / 2);
            sim.run_gt(BENCHMARK_PERIOD / 2 - held);
            sim.use_block(LEVER.0, LEVER.1, LEVER.2);
            sim.run_gt(BENCHMARK_PERIOD / 2);
        }
        let (x, y, z) = HALT_LAMP;
        assert_eq!(sim.block(x, y, z), "minecraft:redstone_lamp[lit=true]");
        for i in 0..10 {
            for (bit, &p) in chip.outputs[&format!("io.q{i}")].iter().enumerate() {
                assert_eq!(read(&sim, p), bit % 2 == 1, "word {i}, bit {bit}");
            }
        }
    }

    #[test]
    #[ignore = "clock the full tiled 8×8 Mandelbrot processor in release mode"]
    fn physical_frame() {
        let r = execute(SOURCE, Some(BENCHMARK_PERIOD));
        assert_eq!(r.pixels, golden());
        assert_eq!((r.edges, r.bubbles, r.instructions), (5972, 81, 5892));
    }
}
