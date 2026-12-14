//! A fixed redstone processor. Software enters only at the program-bit
//! positions of an already assembled machine.
mod decode;
mod isa;
mod memory;
mod program;
mod run;
mod signs;

use super::procedural::{core, wire};
use isa::{assemble, load, rom, PROGRAMS};
use nucleation_hdl::Tile;
use std::fs;
use wire::{Board, WiringResult};

fn board() -> WiringResult<Tile> {
    let mut b = Board(Tile::default());
    b.core()?;
    b.memory()?;
    b.taps(true)?;
    b.signs()?;
    b.link(8, -82)?;
    b.fixed_control()?;
    b.fixed_feedback()?;
    Ok(b.0)
}

// Patch the authored reset state. Each execution gets a fresh simulation.
// The source board never receives simulated changes or register contents.
fn install(chip: &mut Tile, words: &[u64; 256]) -> WiringResult<usize> {
    let mut changed = 0;
    for (p, state) in program::patch(words)? {
        let cell = chip
            .build
            .cells
            .get_mut(&p)
            .ok_or_else(|| wire::err(format!("missing ROM cell at {p:?}")))?;
        if cell != state {
            *cell = state.to_owned();
            changed += 1;
        }
    }
    Ok(changed)
}

const HELP: &str = "mandelbrot --fixed [mandelbrot|fibonacci|sort|matrix|all|--asm FILE|--rom FILE]
    [--period GT] [--max-edges N] [--emit-rom FILE] [--assemble-only]
Run physical redstone with a fixed instruction decoder and 256-word ROM.
The default is Mandelbrot. Use all to swap programs on one authored board.
ROM files contain 256 little-endian three-byte words. --assemble-only
requires --emit-rom and skips simulation.";

pub fn main(mut args: impl Iterator<Item = String>) -> Result<(), String> {
    let mut period = 560;
    let mut limit = 100_000;
    let mut emit = None;
    let mut selection = None;
    let mut assemble_only = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            "--period" => {
                period = args
                    .next()
                    .ok_or("missing period")?
                    .parse()
                    .map_err(|_| "invalid period")?
            }
            "--max-edges" => {
                limit = args
                    .next()
                    .ok_or("missing edge limit")?
                    .parse()
                    .map_err(|_| "invalid edge limit")?
            }
            "--emit-rom" => emit = Some(args.next().ok_or("missing output file")?),
            "--assemble-only" => assemble_only = true,
            _ => {
                if selection.is_some() {
                    return Err(format!("unexpected argument {arg}\n{HELP}"));
                }
                let path = match arg.as_str() {
                    "--asm" | "--rom" => Some(args.next().ok_or("missing program file")?),
                    _ => None,
                };
                selection = Some((arg, path));
            }
        }
    }
    if period < 2 || limit == 0 {
        return Err("period must be at least 2 GT and edge limit must be positive".into());
    }
    if assemble_only && emit.is_none() {
        return Err("use --emit-rom FILE with --assemble-only".into());
    }
    let (name, path) = selection.unwrap_or_else(|| ("mandelbrot".into(), None));
    let mut images = Vec::new();
    if let Some(path) = path {
        let image = if name == "--asm" {
            rom(&assemble(
                &fs::read_to_string(&path).map_err(|e| e.to_string())?,
            )?)?
        } else {
            let bytes = fs::read(&path).map_err(|e| e.to_string())?;
            rom(&load(&bytes)?)?
        };
        images.push((path, image));
    } else {
        for &(n, src) in PROGRAMS {
            if name == "all" || name == n {
                images.push((n.to_owned(), rom(&assemble(src)?)?));
            }
        }
        if images.is_empty() {
            return Err(format!("unknown program {name}\n{HELP}"));
        }
    }
    if let Some(path) = emit {
        if images.len() != 1 {
            return Err("choose one program for --emit-rom".into());
        }
        fs::write(path, images[0].1).map_err(|e| e.to_string())?;
    }
    if assemble_only {
        return Ok(());
    }
    let mut chip = board().map_err(|e| e.to_string())?;
    let (lo, hi) = chip.build.bounds();
    println!(
        "Fixed CPU with {} blocks, {} × {} × {}, {period} game ticks per clock",
        chip.build.cells.len(),
        hi.0 - lo.0 + 1,
        hi.1 - lo.1 + 1,
        hi.2 - lo.2 + 1
    );
    for (name, bytes) in images {
        let code = load(&bytes)?;
        let words = isa::image(&code)?;
        let changed = install(&mut chip, &words).map_err(|e| e.to_string())?;
        println!("{name} changed {changed} of 4352 program bits");
        let r = run::verify(&chip, &code, period, limit)?;
        let ticks = r.edges as u64 * period;
        let seconds = r.elapsed.as_secs_f64();
        println!("{name} halted after {} instructions and {} clocks ({ticks} GT). Display {:016x}. Hold verified.",
                 r.instructions,r.edges,r.lamps);
        println!(
            "Rust simulation through HALT including verification took {seconds:.3} s ({:.0} TPS)",
            ticks as f64 / seconds
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests;
