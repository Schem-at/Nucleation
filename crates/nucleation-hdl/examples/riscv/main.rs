//! RV32I 32-bit parallel redstone processor built on nucleation-hdl.
mod board;
mod control;
mod datapath;
mod decode;
mod isa;
mod programs;
mod ram;
mod ram_v2;
#[cfg(feature = "mc-tick")]
mod run;
#[allow(dead_code)]
mod vert;
mod wire;

use isa::{assemble, Machine};
use programs::PROGRAMS;
use std::io::Write;

const HELP: &str = "\
riscv [selftest|fibonacci|sort|mul32|all|--asm FILE|--bin FILE] [OPTIONS]
  --physical         Run cycle-by-cycle physical mc-tick simulation (requires --features mc-tick)
  --period GT        On-board oscillator period in game ticks (default: 560, multiple of 4)
  --external-clock   Drive the clock lever externally instead of mounting the oscillator
  --max-edges N      Maximum clock edges before aborting (default: 10000)
  --ascii-fb         Render the 64-bit readout (0xF0..0xF7) as an 8x8 ASCII bitmap
  --dump-cells FILE      Build the fixed board with the selected program and dump `x y z state` lines
  --dump-sim-cells FILE  With --physical, dump LIVE post-halt simulated block states (including glowing lamps!)
  --help                 Show this help message";

fn print_ascii_fb(readout: [u32; 2]) {
    let mut bytes = [0u8; 8];
    bytes[0..4].copy_from_slice(&readout[0].to_le_bytes());
    bytes[4..8].copy_from_slice(&readout[1].to_le_bytes());
    for (r, &b) in bytes.iter().enumerate() {
        print!("  row {r} ({b:#04x}): ");
        for bit in (0..8).rev() {
            print!("{}", if (b >> bit) & 1 != 0 { "██" } else { "··" });
        }
        println!();
    }
}

fn load_bin(path: &str) -> Result<Vec<u32>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read {path}: {e}"))?;
    if !bytes.len().is_multiple_of(4) {
        return Err(format!("{path}: length {} is not a multiple of 4 bytes", bytes.len()));
    }
    let words: Vec<u32> = bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    // Validate every word is a legal base RV32I instruction supported by our hardware!
    for (i, &w) in words.iter().enumerate() {
        isa::decode(w).map_err(|e| format!("{path} word {i} ({w:#010x}): {e}"))?;
    }
    Ok(words)
}

enum ProgramInput {
    Asm(String),
    Bin(Vec<u32>),
}

impl ProgramInput {
    fn to_rom(&self) -> Result<Vec<u32>, String> {
        match self {
            ProgramInput::Asm(src) => assemble(src),
            ProgramInput::Bin(words) => Ok(words.clone()),
        }
    }
}

fn dump_cells(chip: &nucleation_hdl::Tile, path: &str) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("create {path}: {e}"))?;
    let mut w = std::io::BufWriter::new(file);
    for (&(x, y, z), state) in &chip.build.cells {
        writeln!(w, "{x} {y} {z} {state}").map_err(|e| format!("write {path}: {e}"))?;
    }
    w.flush().map_err(|e| format!("flush {path}: {e}"))?;
    Ok(())
}

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mut selected: Vec<(String, ProgramInput, Option<[u32; 2]>)> = Vec::new();
    let mut physical = false;
    let mut ascii_fb = false;
    let mut period = board::PERIOD;
    let mut external_clock = false;
    let mut max_edges: usize = 10_000;
    let mut dump_path: Option<String> = None;
    let mut dump_sim_path: Option<String> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            "--physical" => physical = true,
            "--ascii-fb" => ascii_fb = true,
            "--external-clock" => external_clock = true,
            "--period" => {
                let v = args.next().ok_or("--period requires a value")?;
                period = v.parse().map_err(|_| format!("invalid --period: {v}"))?;
            }
            "--max-edges" => {
                let v = args.next().ok_or("--max-edges requires a value")?;
                max_edges = v.parse().map_err(|_| format!("invalid --max-edges: {v}"))?;
            }
            "--dump-cells" => {
                dump_path = Some(args.next().ok_or("--dump-cells requires a path")?);
            }
            "--dump-sim-cells" => {
                dump_sim_path = Some(args.next().ok_or("--dump-sim-cells requires a path")?);
            }
            "--asm" => {
                let path = args.next().ok_or("--asm requires a file path")?;
                let src = std::fs::read_to_string(&path)
                    .map_err(|e| format!("read {path}: {e}"))?;
                selected.push((path, ProgramInput::Asm(src), None));
            }
            "--bin" => {
                let path = args.next().ok_or("--bin requires a file path")?;
                let words = load_bin(&path)?;
                selected.push((path, ProgramInput::Bin(words), None));
            }
            "all" => {
                for &(name, src, want) in PROGRAMS {
                    selected.push((name.to_owned(), ProgramInput::Asm(src.to_owned()), Some(want)));
                }
            }
            name => {
                let found = PROGRAMS
                    .iter()
                    .find(|&&(n, _, _)| n == name)
                    .ok_or_else(|| format!("unknown argument or program: {name}\n\n{HELP}"))?;
                selected.push((
                    found.0.to_owned(),
                    ProgramInput::Asm(found.1.to_owned()),
                    Some(found.2),
                ));
            }
        }
    }

    if selected.is_empty() {
        for &(name, src, want) in PROGRAMS {
            selected.push((name.to_owned(), ProgramInput::Asm(src.to_owned()), Some(want)));
        }
    }

    if let Some(path) = dump_path {
        let (name, prog, _) = &selected[0];
        let rom = prog.to_rom()?;
        let mut chip = board::build(if external_clock { None } else { Some(period) })
            .map_err(|e| e.to_string())?;
        let patched = board::install(&mut chip, &rom).map_err(|e| e.to_string())?;
        let (lo, hi) = chip.build.bounds();
        dump_cells(&chip, &path)?;
        println!(
            "Dumped {} blocks ({}x{}x{}, {name} patched {patched} ROM cells) -> {path}",
            chip.build.cells.len(),
            hi.0 - lo.0 + 1,
            hi.1 - lo.1 + 1,
            hi.2 - lo.2 + 1
        );
        return Ok(());
    }

    if physical {
        #[cfg(not(feature = "mc-tick"))]
        {
            let _ = (period, external_clock, max_edges, ascii_fb, dump_sim_path);
            return Err("--physical requires --features mc-tick".into());
        }
        #[cfg(feature = "mc-tick")]
        {
            let mut chip = board::build(if external_clock { None } else { Some(period) })
                .map_err(|e| e.to_string())?;
            let (lo, hi) = chip.build.bounds();
            println!(
                "Fixed RV32I board: {} blocks | {}x{}x{} | period={period} gt ({})",
                chip.build.cells.len(),
                hi.0 - lo.0 + 1,
                hi.1 - lo.1 + 1,
                hi.2 - lo.2 + 1,
                if external_clock { "external-clock" } else { "on-board oscillator" }
            );
            for (name, prog, want) in &selected {
                let rom = prog.to_rom()?;
                let changed = board::install(&mut chip, &rom).map_err(|e| e.to_string())?;
                let r = run::verify_with_dump(&chip, &rom, period, max_edges, dump_sim_path.as_deref())?;
                if let Some(w) = want {
                    if r.readout != *w {
                        return Err(format!(
                            "{name}: readout mismatch got {:#x?}, want {:#x?}",
                            r.readout, w
                        ));
                    }
                }
                println!(
                    "{name:10} {:3} words | ROM patch {:4} | edges={:4} retired={:4} flushes={:3} | L1 {}/{} hits | disp={} cols | readout {:#010x} {:#010x} | {:.2?}",
                    rom.len(),
                    changed,
                    r.edges,
                    r.retired,
                    r.flushes,
                    r.l1_hits,
                    r.l1_loads,
                    r.disp_cols,
                    r.readout[0],
                    r.readout[1],
                    r.elapsed
                );
                if ascii_fb {
                    print_ascii_fb(r.readout);
                }
            }
            return Ok(());
        }
    }

    for (name, prog, want) in &selected {
        let rom = prog.to_rom()?;
        let mut m = Machine::default();
        m.run(&rom, max_edges)?;
        let got = m.readout();
        if let Some(w) = want {
            if got != *w {
                return Err(format!(
                    "{name}: reference readout mismatch got {got:#x?}, want {w:#x?}"
                ));
            }
        }
        println!(
            "{name:10} {:3} words | {:5} ins | {:5} clocks | readout {:#010x} {:#010x}",
            rom.len(),
            m.retired,
            m.clocks(),
            got[0],
            got[1]
        );
        if ascii_fb {
            print_ascii_fb(got);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_builtin_rv32i_programs_pass_reference() {
        for &(name, src, want) in PROGRAMS {
            let rom = assemble(src).unwrap_or_else(|e| panic!("{name}: {e}"));
            let mut m = Machine::default();
            m.run(&rom, 100_000)
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            let got = m.readout();
            assert_eq!(
                got, want,
                "{name}: readout mismatch (got {got:#x?}, want {want:#x?})"
            );
            assert_eq!(m.regs[0], 0, "{name}: x0 modified");
        }
    }
}
