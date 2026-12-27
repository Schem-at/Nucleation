//! `cargo run -- check` builds, checks and simulates every backplane tile, `export DIR` writes them
//! as `.schem`. `plan [IMEM DMEM [gpu]]` builds the computer and prints the timing of its paths,
//! `core HEX FILE` saves it with a program in its memory. `full PROGRAM FILE` does the same with GPU
//! and with the program's first frame on the wall. `floorplan` searches for better places.

use std::path::Path;
use std::process::ExitCode;

use riscv_cpu::clock::{sequencer, ClockConfig};
use riscv_cpu::contract::{add, neg, P3};
use riscv_cpu::cpu::{build_cpu, plans_with, refit, search, BuiltCpu, CpuConfig, Effort};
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
    out.push(sequencer(&ClockConfig::CORE)?);
    out.push(sequencer(&ClockConfig::WITH_GPU)?);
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
    let density = cpu.density();
    println!(
        "bounding volume {:.2} million, {:.2} % filled",
        density.volume as f64 / 1e6,
        density.percent()
    );
    println!(
        "\n{:10} {:>16} {:>22} {:>7}",
        "part", "x × y × z", "from", "filled"
    );
    for (name, &(lo, hi)) in &cpu.placed {
        let d = add(add(hi, neg(lo)), (1, 1, 1));
        println!(
            "{name:10} {:>16} {:>22} {:6.1}%",
            format!("{} × {} × {}", d.0, d.1, d.2),
            format!("{lo:?}"),
            cpu.density_in((lo, hi)).percent()
        );
    }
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

/// Search for places, print what came of each plan, and keep the best machine in the table that
/// `build_cpu` looks into.
fn floorplan(config: CpuConfig, effort: Effort) -> Result<(), String> {
    store(&search(config, effort, &|line| println!("{line}"))?)
}

/// Keep the places of a machine in the table that `build_cpu` looks into.
fn store(cpu: &BuiltCpu) -> Result<(), String> {
    let density = cpu.density();
    println!(
        "{:?}, {:.2} million, {:.2} % filled",
        cpu.tile.dims,
        density.volume as f64 / 1e6,
        density.percent()
    );
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/floorplans.txt");
    let failed = |e| format!("{}: {e}", file.display());
    let plans = std::fs::read_to_string(&file).map_err(failed)?;
    std::fs::write(&file, plans_with(&plans, cpu)?).map_err(failed)
}

fn rom(path: &Path) -> Result<Vec<u32>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    text.lines()
        .map(|l| u32::from_str_radix(l.trim(), 16))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Build the computer without GPU, flash a program, let the blocks settle and save them.
fn core(program: &Path, file: &Path) -> Result<(), String> {
    let words = rom(program)?;
    let mut cpu = build_cpu(CpuConfig {
        imem_words: words.len().next_multiple_of(64),
        ..CpuConfig::default()
    })?;
    cpu.flash_imem(&words);
    Machine::load(&cpu)?.save(&mut cpu);
    save(&cpu, file)
}

/// Build the computer with GPU, flash a program of the firmware, run it until its first frame is on
/// the wall, stop it there and save the blocks. RUN goes on from that point.
fn full(program: &str, file: &Path) -> Result<(), String> {
    let roms = Path::new(env!("CARGO_MANIFEST_DIR")).join("firmware/roms");
    let mut cpu = build_cpu(CpuConfig::with_gpu(512, 256))?;
    cpu.flash_imem(&rom(&roms.join(format!("{program}.imem.hex")))?);
    cpu.flash_dmem(&rom(&roms.join(format!("{program}.dmem.hex")))?);
    let mut m = Machine::load(&cpu)?;
    m.tap_reset(&cpu)?;
    m.set_run(&cpu, true)?;
    let start = m.now();
    m.run_until_swap(&cpu, 10_000_000)?;
    let gt = m.now() - start;
    // The token parks at the end of the instruction that shows the frame.
    m.set_run(&cpu, false)?;
    m.tick(2 * u64::from(cpu.config.clock.period()));
    let lit = m.screen(&cpu).iter().filter(|&&on| on).count();
    println!("the first frame took {gt} gt and has {lit} pixels");
    m.save(&mut cpu);
    save(&cpu, file)?;
    if let [first, .., last] = cpu.probes.pixels[..] {
        let corner = neg(cpu.tile.bounds().0);
        let (first, last) = (add(first, corner), add(last, corner));
        println!("The screen looks north, top left {first:?}, bottom right {last:?}");
    }
    Ok(())
}

fn save(cpu: &BuiltCpu, file: &Path) -> Result<(), String> {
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
    if saved.blocks.len() != cpu.tile.blocks.len()
        || !saved.blocks.iter().zip(&cpu.tile.blocks).all(same)
        || saved.signals != cpu.tile.signals
    {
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
                let dmem_words = words(dmem)?;
                plan(CpuConfig::of(imem_words, dmem_words, args.len() == 4))
            })
        }
        ["refit", imem, dmem, kind] => {
            let number = |s: &str| s.parse::<usize>().map_err(|e| format!("{s}: {e}"));
            number(imem)
                .and_then(|i| refit(i, number(dmem)?, kind == "gpu"))
                .and_then(|cpu| {
                    println!("{:?}, {} gt", cpu.config, cpu.config.clock.period());
                    store(&cpu)
                })
        }
        ["floorplan", imem, dmem, kind, first, seeds, steps, clearance] => {
            let number = |s: &str| s.parse::<usize>().map_err(|e| format!("{s}: {e}"));
            (|| {
                let config = CpuConfig::slow(number(imem)?, number(dmem)?, kind == "gpu");
                let effort = Effort {
                    first_seed: number(first)? as u64,
                    seeds: number(seeds)? as u64,
                    steps: number(steps)?,
                    clearance: number(clearance)? as i32,
                    thorough: true,
                };
                floorplan(config, effort)
            })()
        }
        ["core", program, file] => core(Path::new(program), Path::new(file)),
        ["full", program, file] => full(program, Path::new(file)),
        ["export", dir] => export(Path::new(dir)),
        _ => Err(
            "usage: riscv-cpu [check | plan [IMEM DMEM [gpu]] | floorplan IMEM DMEM core|gpu FIRST_SEED SEEDS STEPS CLEARANCE | refit IMEM DMEM core|gpu | core HEX FILE | full PROGRAM FILE | export DIR]"
                .into(),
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
