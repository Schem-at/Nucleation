//! `cargo run -- check` builds, checks and simulates every backplane tile, `plan` prints the
//! floorplan and timing budget, `export DIR` writes the settled tiles as `.schem`.

use std::path::Path;
use std::process::ExitCode;

use riscv_cpu::clock::{sequencer, ClockConfig, RELAUNCH_GT};
use riscv_cpu::contract::P3;
use riscv_cpu::plan::{budgets, COMPONENTS};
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

fn plan() {
    let far = |c: P3, d: P3| (c.0 + d.0 - 1, c.1 + d.1 - 1, c.2 + d.2 - 1);
    for c in COMPONENTS {
        println!(
            "{:8} {:?} to {:?}, at most {} gt",
            c.name,
            c.origin,
            far(c.origin, c.envelope),
            c.max_latency_gt
        );
    }
    let clock = ClockConfig::MACHINE;
    println!(
        "\n{clock:?}, one instruction every {} gt",
        clock.slots() + RELAUNCH_GT
    );
    for b in budgets(&clock) {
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
        ["plan"] => {
            plan();
            Ok(())
        }
        ["export", dir] => export(Path::new(dir)),
        _ => Err("usage: riscv-cpu [check | plan | export DIR]".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
