//! `cargo run -- check` builds, checks and simulates every backplane tile, `export DIR` writes them
//! as `.schem`. `plan [IMEM DMEM [gpu]]` builds the computer and prints the timing of its paths,
//! `core HEX FILE` saves it with a program in its memory.

use std::path::Path;
use std::process::ExitCode;

use riscv_cpu::clock::{sequencer, ClockConfig};
use riscv_cpu::contract::{add, neg, P3};
use riscv_cpu::cpu::{build_cpu, CpuConfig};
use riscv_cpu::machine::Machine;
use riscv_cpu::{bus, dataloop, drc, logic, BuiltTile, TileSim};

const WIDTH: usize = 32;

fn tiles() -> Result<Vec<BuiltTile>, String> {
    let plas = [
        ("region_decoder", logic::region_decoder()),
        ("pc_select", logic::pc_select()),
        ("write_mask", logic::write_mask()),
    ];
    let mut out = vec![
        bus::straight(WIDTH, 60)?,
        bus::corner(WIDTH, true)?,
        bus::corner(WIDTH, false)?,
        bus::elevator(WIDTH, 12)?,
        bus::elevator(WIDTH, -12)?,
        bus::twist(WIDTH, false, true)?,
        bus::mux2(WIDTH).0,
        bus::mux4(WIDTH).0,
        bus::gate(WIDTH).0,
        bus::latch(WIDTH).0,
        bus::fanout(WIDTH),
    ];
    out.extend(
        plas.iter()
            .map(|(name, (inputs, sums))| logic::pla(name, inputs, sums)),
    );
    out.push(sequencer(&ClockConfig::MACHINE)?);
    let loop_clock = ClockConfig {
        wb: 220,
        ..ClockConfig::FASTEST
    };
    out.push(dataloop::build(&loop_clock)?.tile);
    Ok(out)
}

fn check() -> Result<(), String> {
    println!(
        "{:18} {:>15} {:>7} {:>6} {:>6}",
        "tile", "x × y × z", "blocks", "gates", "gt"
    );
    for t in tiles()? {
        let report = drc(&t);
        if let Some(v) = report.violations.first() {
            return Err(format!(
                "{}: {} violations, first {v:?}",
                t.name,
                report.violations.len()
            ));
        }
        // Loading compiles the tile natively and compares the settled state with mc-tick.
        let sim = TileSim::new(&t)?;
        let (x, y, z) = t.dims;
        println!(
            "{:18} {:>15} {:>7} {:>6} {:>6}",
            t.name,
            format!("{x} × {y} × {z}"),
            t.blocks.len(),
            sim.gate_count(),
            t.latency_gt
        );
    }
    Ok(())
}

fn plan(config: CpuConfig) -> Result<(), String> {
    let cpu = build_cpu(config)?;
    let (x, y, z) = cpu.tile.dims;
    println!("{config:?}\n{x} × {y} × {z}, {} blocks", cpu.report.blocks);
    println!("one instruction every {} gt", config.clock.period());
    for b in cpu.budgets() {
        println!(
            "\n{}: {} of {} gt, {} spare",
            b.path,
            b.needed(),
            b.has,
            b.margin()
        );
        b.needs
            .iter()
            .for_each(|(what, gt)| println!("  {gt:5}  {what}"));
    }
    Ok(())
}

/// Build the computer without GPU, flash a program, let the blocks settle and save them.
fn core(program: &Path, file: &Path) -> Result<(), String> {
    let text =
        std::fs::read_to_string(program).map_err(|e| format!("{}: {e}", program.display()))?;
    let words: Result<Vec<u32>, _> = text
        .lines()
        .map(|l| u32::from_str_radix(l.trim(), 16))
        .collect();
    let words = words.map_err(|e| format!("{}: {e}", program.display()))?;
    let mut cpu = build_cpu(CpuConfig {
        imem_words: words.len().next_multiple_of(64),
        ..CpuConfig::default()
    })?;
    cpu.flash_imem(&words);
    Machine::load(&cpu)?.save(&mut cpu);
    let bytes = cpu.tile.export_schem(file)?;
    println!(
        "{} ({} blocks, {bytes} bytes)",
        file.display(),
        cpu.report.blocks
    );
    let corner = cpu.tile.bounds().0;
    // What was written must be what was built.
    let sorted = |s: &str| {
        let (name, rest) = s.trim_end_matches(']').split_once('[').unwrap_or((s, ""));
        let mut properties: Vec<String> = rest.split(',').map(str::to_string).collect();
        properties.sort_unstable();
        (name.to_string(), properties)
    };
    let saved = BuiltTile::import_schem(file, corner)?;
    let same =
        |((p, a), (q, b)): ((&P3, &String), (&P3, &String))| p == q && sorted(a) == sorted(b);
    if saved.len() != cpu.tile.blocks.len() || !saved.iter().zip(&cpu.tile.blocks).all(same) {
        return Err(format!("{} does not hold what was built", file.display()));
    }
    let panel = [
        ("RUN lever", cpu.probes.run_lever),
        ("RESET lever", cpu.probes.reset_lever),
        ("HALT lamp", cpu.probes.halt_lamp),
    ];
    for (name, p) in panel {
        println!("{name} at {:?} from the lowest corner", add(p, neg(corner)));
    }
    Ok(())
}

fn export(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for t in tiles()? {
        let path = dir.join(format!("{}.schem", t.name));
        let bytes = TileSim::new(&t)?.snapshot(&t).export_schem(&path)?;
        println!("{} ({bytes} bytes)", path.display());
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] | ["check"] => check(),
        ["plan"] => plan(CpuConfig::default()),
        ["plan", imem, dmem] | ["plan", imem, dmem, "gpu"] => {
            let words = |s: &str| s.parse().map_err(|e| format!("{s}: {e}"));
            words(imem).and_then(|imem_words| {
                plan(CpuConfig {
                    imem_words,
                    dmem_words: words(dmem)?,
                    include_gpu: args.len() == 4,
                    ..CpuConfig::default()
                })
            })
        }
        ["core", program, file] => core(Path::new(program), Path::new(file)),
        ["export", dir] => export(Path::new(dir)),
        _ => Err(
            "usage: riscv-cpu [check | plan [IMEM DMEM [gpu]] | core HEX FILE | export DIR]".into(),
        ),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
