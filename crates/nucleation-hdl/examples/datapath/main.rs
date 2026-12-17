//! A 4-register CPU benchmark with independent read buses and shared writeback.
mod isa;
mod layout;
#[cfg(any(test, feature = "mc-tick"))]
mod reference;
#[cfg(feature = "mc-tick")]
mod verify;

use isa::Rom;
use nucleation_hdl::{plan_blif, plan_lanes_rear, Compiled, Objective, PlanOptions, PlanReport};
use std::time::Instant;

#[cfg(test)]
fn compile(
    text: &str,
    width: usize,
    switches: bool,
    flat: bool,
) -> Result<(Compiled, PlanReport), String> {
    compile_with(text, width, switches, flat, PlanOptions::default())
}

fn compile_with(
    text: &str,
    width: usize,
    switches: bool,
    flat: bool,
    options: PlanOptions,
) -> Result<(Compiled, PlanReport), String> {
    let panel = layout::panel(width, switches);
    let (c, r) = if flat {
        plan_blif(text, "datapath", &panel, &options)
    } else {
        plan_lanes_rear(text, "datapath", &panel, &layout::lanes(width), &options)
    }
    .map_err(|e| e.to_string())?;
    if !flat && r.runs.len() != width * 3 {
        return Err(format!(
            "expected {} bus runs, found {}",
            width * 3,
            r.runs.len()
        ));
    }
    Ok((c, r))
}

fn parse_rom(code: &str) -> Result<Rom, String> {
    if code.len() != 16 || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("use 16 hexadecimal digits for the eight instruction bytes".into());
    }
    let mut rom = [0; 8];
    for (i, byte) in rom.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&code[i * 2..i * 2 + 2], 16)
            .map_err(|e| format!("invalid ROM byte {i}: {e}"))?;
    }
    Ok(rom)
}

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mut rom = None;
    let mut width = 8;
    let mut switches = false;
    let mut flat = false;
    let mut dump = false;
    let mut compile_only = false;
    let mut period = None;
    let mut options = PlanOptions::default();
    let mut limit = 256;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--help" | "-h" => {
                println!("datapath [product|prefix|--rom HEX] [--width 8..16] [--switches] [--flat] [--optimize first|volume|blocks|speed] [--period TICKS] [--limit CYCLES] [--blif|--compile-only]");
                return Ok(());
            }
            "product" | "prefix" | "--rom" => {
                if rom.is_some() {
                    return Err("choose only one program".into());
                }
                rom = Some(match flag.as_str() {
                    "product" => isa::PRODUCT,
                    "prefix" => isa::PREFIX,
                    _ => {
                        switches = true;
                        parse_rom(&args.next().ok_or("missing ROM bytes")?)?
                    }
                });
            }
            "--width" => {
                width = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|v| (8..=16).contains(v))
                    .ok_or("choose width from 8 to 16")?
            }
            "--optimize" => {
                options.objective = match args.next().as_deref() {
                    Some("first") => Objective::FirstFit,
                    Some("volume") => Objective::Volume,
                    Some("blocks") => Objective::Blocks,
                    Some("speed") => Objective::Speed,
                    _ => return Err("choose first, volume, blocks or speed".into()),
                };
            }
            "--period" => {
                period = Some(
                    args.next()
                        .and_then(|v| v.parse().ok())
                        .filter(|&n| n >= 2)
                        .ok_or("period requires high and low phases")?,
                )
            }
            "--limit" => {
                limit = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or("invalid cycle limit")?
            }
            "--switches" => switches = true,
            "--flat" => flat = true,
            "--blif" => dump = true,
            "--compile-only" => compile_only = true,
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    let rom = rom.unwrap_or(isa::PRODUCT);
    let text = isa::blif(width, (!switches).then_some(&rom));
    if dump {
        print!("{text}");
        return Ok(());
    }
    let now = Instant::now();
    let (c, r) = compile_with(&text, width, switches, flat, options)?;
    let estimate = u64::from(c.clock.as_ref().unwrap().est_min_period_gt);
    let period = period.unwrap_or(if flat { estimate.max(600) } else { estimate });
    println!(
        "{}-bit {:?}, {:?}, {} bus runs, compiled in {:?}, period {period} gt",
        width,
        c.stats,
        r.candidates[r.selected],
        r.runs.len(),
        now.elapsed()
    );
    if options.objective != Objective::FirstFit {
        println!(
            "{:?} selected {} locally enabled registers after {} placement attempts",
            options.objective,
            r.enabled_registers.len(),
            r.attempts
        );
    }
    if compile_only {
        return Ok(());
    }
    #[cfg(feature = "mc-tick")]
    {
        let now = Instant::now();
        verify::run(&c, &r.runs, width, &rom, period, limit)?;
        println!("PASS in {:?}", now.elapsed());
        Ok(())
    }
    #[cfg(not(feature = "mc-tick"))]
    {
        let _ = limit;
        Err("enable mc-tick to run the physical CPU".into())
    }
}

#[cfg(test)]
mod tests;
