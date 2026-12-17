//! A fixed redstone processor. Software enters only at the program-bit
//! positions of an already assembled machine.
mod clock;
mod datapath;
mod decode;
mod isa;
mod memory;
mod panel;
mod peripheral;
mod program;
mod run;
mod signs;

use super::procedural::{core, wire};
use isa::{assemble, load, rom, PROGRAMS};
use nucleation_hdl::Tile;
use std::fs;
use wire::{Board, WiringResult};

// The built-in cartridges and a full RAM walk were timed on this layout.
const PERIOD: u64 = 252;

fn board(clock: Option<u64>) -> WiringResult<Tile> {
    configured(clock, true)
}

fn configured(clock: Option<u64>, square: bool) -> WiringResult<Tile> {
    let mut b = Board(Tile::default());
    b.fixed_core()?;
    b.memory(square)?;
    if square {
        b.peripheral()?;
    }
    b.fixed_taps()?;
    b.signs()?;
    b.fixed_control()?;
    b.fixed_feedback()?;
    if let Some(period) = clock {
        b.free_run(period)?;
    }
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

const HELP: &str = "mandelbrot --fixed [mandelbrot|fibonacci|sort|matrix|stairs|pascal|mandelbrot64|all|--asm FILE|--rom FILE]
    [--panel] [--plain-ram] [--period GT] [--external-clock] [--max-edges N] [--emit-rom FILE] [--assemble-only] [--frame FILE]
Run physical redstone with a fixed instruction decoder and 256-word ROM.
The on-board clock runs until HALT. Use a multiple of four game ticks.
--panel connects the 64 by 64 shift display. The stairs, pascal and
mandelbrot64 programs enable it automatically. --plain-ram omits the square device at 0xc1.
--external-clock drives a clock lever for exact timing probes.
The default is Mandelbrot. Use all to swap programs on one authored board.
--frame saves the final panel or small display as packed rows, most significant bit first.
ROM files contain 256 little-endian three-byte words. --assemble-only
requires --emit-rom and skips simulation.";

pub fn main(mut args: impl Iterator<Item = String>) -> Result<(), String> {
    let mut period = PERIOD;
    let mut external = false;
    let mut panel = false;
    let mut square = true;
    let mut limit = 100_000;
    let mut emit = None;
    let mut frame = None;
    let mut selection = None;
    let mut assemble_only = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{HELP}\nThe default clock period is {PERIOD} game ticks.");
                return Ok(());
            }
            "--panel" => panel = true,
            "--plain-ram" => square = false,
            "--external-clock" => external = true,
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
            "--frame" => frame = Some(args.next().ok_or("missing frame path")?),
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
        let display_program = match name.as_str() {
            "stairs" => Some(panel::STAIRS),
            "pascal" => Some(panel::PATTERN),
            "mandelbrot64" => Some(panel::MANDELBROT64),
            _ => None,
        };
        if let Some(src) = display_program {
            panel = true;
            images.push((name.clone(), rom(&assemble(src)?)?));
        }
        if !square
            && !assemble_only
            && matches!(name.as_str(), "all" | "mandelbrot" | "mandelbrot64")
        {
            return Err("the fixed Mandelbrot image uses the square device at 0xc1".into());
        }
        for &(n, src) in PROGRAMS {
            if name == "all" || name == n {
                images.push((n.to_owned(), rom(&assemble(src)?)?));
            }
        }
        if images.is_empty() {
            return Err(format!("unknown program {name}\n{HELP}"));
        }
    }
    if frame.is_some() {
        if images.len() != 1 || assemble_only {
            return Err("--frame requires running one program".into());
        }
        if frame == emit {
            return Err("choose different paths for --emit-rom and --frame".into());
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
    let clock = (!external).then_some(period);
    let mut chip = if square {
        board(clock)
    } else {
        configured(clock, false)
    }
    .map_err(|e| e.to_string())?;
    if panel {
        let mut b = Board(chip);
        b.panel().map_err(|e| e.to_string())?;
        chip = b.0;
    }
    let (lo, hi) = chip.build.bounds();
    println!(
        "Clock source is {}",
        if external {
            "external"
        } else {
            "on-board with HALT feedback"
        }
    );
    println!(
        "Fixed CPU with {} blocks, {} × {} × {}, {period} game ticks per clock",
        chip.build.cells.len(),
        hi.0 - lo.0 + 1,
        hi.1 - lo.1 + 1,
        hi.2 - lo.2 + 1
    );
    for (name, bytes) in images {
        let code = load(&bytes)?;
        let words = isa::fetch_words(&code)?;
        let changed = install(&mut chip, &words).map_err(|e| e.to_string())?;
        println!("{name} changed {changed} of 4352 program bits");
        let r = run::verify(&chip, &code, period, limit)?;
        if let Some(pixels) = &r.panel {
            println!(
                "Panel shifted {} columns. Verified 64 by 64 pixels at every clock.",
                r.shifts
            );
            crate::image(pixels, panel::SIZE);
        }
        if let Some(path) = &frame {
            let small = r.lamps.to_be_bytes();
            let pixels = r.panel.as_ref().map_or(small.as_slice(), |p| p.as_slice());
            fs::write(path, pixels).map_err(|e| e.to_string())?;
        }
        let ticks = r.edges as u64 * period;
        let seconds = r.elapsed.as_secs_f64();
        println!("{name} halted after {} instructions and {} clocks ({ticks} GT). F0–F7 lamps {:016x}. Hold verified.",
                 r.instructions,r.edges,r.lamps);
        println!("Pipeline retired {:.3} instructions per clock. Conditional misses = {}, return bubbles = {}",
            r.instructions as f64/r.edges as f64,r.mispredictions,r.returns);
        println!(
            "Rust simulation through HALT including verification took {seconds:.3} s ({:.0} TPS)",
            ticks as f64 / seconds
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests;
