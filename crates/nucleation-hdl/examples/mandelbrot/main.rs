//! Fetch, execute and display a Mandelbrot program on an eight-bit processor.
//! See README.md for the instruction set, memory map and verification modes.
#[cfg(feature = "mc-tick")]
mod banked;
mod check;
mod cpu;
#[cfg(feature = "mc-tick")]
mod fixed;
mod isa;
mod logic;
#[cfg(feature = "mc-tick")]
mod physical;
#[cfg(test)]
mod pipeline_tests;
#[cfg(feature = "mc-tick")]
mod procedural;
mod screen;
mod zoom;
use cpu::{Bus, Config};
use isa::{assemble, golden, SOURCE};
use std::time::Instant;

fn print_report(name: &str, r: &check::Report) {
    println!("{name}: {} instructions incl HALT, {} edges, {} stalls, {} loads ({} hit), {} stores, RAM {} reads / {} writes, {} MMIO",
        r.instructions,r.edges,r.stalls,r.loads,r.read_hits,r.stores,r.reads,r.writes,r.bypasses);
    if r.bubbles > 0 {
        println!(
            "Pipeline: 1 fill, {} flushes, {:.3} cycles per instruction",
            r.bubbles - 1,
            r.edges as f64 / r.instructions as f64
        );
    }
    if r.mul_writes + r.mul_reads > 0 {
        println!(
            "Multiplier {} writes / {} reads, display {} accesses",
            r.mul_writes,
            r.mul_reads,
            r.bypasses - r.mul_writes - r.mul_reads
        );
    }
}
fn image(bytes: &[u8], width: usize) {
    for row in bytes.chunks(width / 8) {
        for byte in row {
            for i in (0..8).rev() {
                print!("{}", if byte >> i & 1 == 1 { "██" } else { "  " });
            }
        }
        println!();
    }
}

// Reconstruct the addressable framebuffer in controller order, MSB
// first. For the shift display each of these words is a column.
fn addressed_frame(r: &check::Report, size: usize) -> Vec<u8> {
    if size == 8 {
        return r.pixels.to_vec();
    }
    let mut bytes = vec![0; size * size / 8];
    for &(row, q) in &r.transfers {
        let start = row as usize * (size / 8);
        bytes[start..start + size / 8].copy_from_slice(&q.reverse_bits().to_be_bytes()[..size / 8]);
    }
    bytes
}

fn check_frame(r: &check::Report, size: usize, words: &[u8]) {
    assert_eq!(words, zoom::golden(size).concat());
    assert_eq!(r.transfers.len(), size);
    for (i, &(row, _)) in r.transfers.iter().enumerate() {
        assert_eq!(i, row as usize);
    }
    assert_eq!(addressed_frame(r, size), r.pages.concat());
    let differences: u32 = words
        .iter()
        .zip(zoom::floating(size).into_iter().flatten())
        .map(|(a, b)| (a ^ b).count_ones())
        .sum();
    println!(
        "{}/{} match double precision",
        size * size - differences as usize,
        size * size
    );
}

const DEMO: &str = include_str!("multiply.asm");
const PRODUCTS: [u8; 8] = [0x40, 0x00, 0xc0, 0x80, 0x3f, 0x01, 0xff, 0xeb];
const HELP: &str = "mandelbrot [--size 8|32|64] [--mmio|--software|--swap-only] [--asm FILE]
           [--pipeline] [--shift-display] [--procedural|--banked|--flat|--lanes] [--period GT] [--cache] [--wait N] [--blif FILE] [--frame FILE] [--emit-asm FILE] [--physical|--physical-display]
--fixed as the first argument selects the fixed CPU. See --fixed --help.
--pipeline overlaps ROM fetch and decode with instruction execution.
--pipeline --physical uses procedural hardware for the stock local 8×8 ROM.
--procedural requires the tiled processor, including for a custom --asm ROM.
--banked routes the logic and connects the two-read register file and three word buses.
--lanes also groups internal operations and routes their word buses together.
--period GT tests a given clock period on this build. --flat uses synthesized registers.
--large aliases --size 32. The 64×64 demo uses MMIO multiplication by default.
--shift-display streams columns to a panel with four lamps per pixel. Defaults to 64×64.
The built-in program uses the signed multiplier. --frame still saves packed rows.
--mmio selects the signed multiplier and runs a four-product demo at 8×8.
--swap-only keeps the software kernel and replaces just its multiply subroutine.
--physical clocks the complete 8×8 redstone machine. With mc-tick, the larger
benchmarks replay display writes on the corresponding physical lamp panel.
--physical-display also routes and tests the byte controller on a separate chip.";

fn main() -> Result<(), String> {
    let mut source = None;
    let mut args = std::env::args().skip(1);
    if std::env::args().nth(1).as_deref() == Some("--fixed") {
        #[cfg(feature = "mc-tick")]
        return fixed::main(args.skip(1));
        #[cfg(not(feature = "mc-tick"))]
        return Err("the fixed CPU requires --features mc-tick".into());
    }
    let mut procedural = false;
    let mut banked = false;
    let mut lanes = false;
    let mut flat = false;
    let mut period = None;
    let mut pipeline = false;
    let mut physical = false;
    let mut physical_display = false;
    let mut cache = false;
    let mut size = None;
    let mut shift = false;
    let mut wait = 3;
    let mut blif = None;
    let mut out = None;
    let mut asm_out = None;
    let mut swap = false;
    let mut mmio = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--large" => size = Some(32),
            "--shift-display" => shift = true,
            "--size" => {
                size = Some(match args.next().as_deref() {
                    Some("8") => 8,
                    Some("32") => 32,
                    Some("64") => 64,
                    _ => return Err("expected --size 8, 32 or 64".into()),
                })
            }
            "--mmio" | "--software" | "--swap-only" => {
                swap = arg == "--swap-only";
                if mmio.replace(arg != "--software").is_some() {
                    return Err("choose a single multiplier mode".into());
                }
            }
            "--pipeline" => pipeline = true,
            "--procedural" => procedural = true,
            "--banked" => banked = true,
            "--lanes" => lanes = true,
            "--flat" => flat = true,
            "--period" => {
                period = Some(
                    args.next()
                        .and_then(|v| v.parse::<u64>().ok())
                        .filter(|&v| v >= 2)
                        .ok_or("expected a clock period in game ticks")?,
                )
            }
            "--physical" => physical = true,
            "--physical-display" => physical_display = true,
            "--cache" => cache = true,
            "--wait" => {
                wait = args
                    .next()
                    .and_then(|v| v.parse::<u8>().ok())
                    .ok_or("expected --wait 0..255")?
            }
            "--asm" => {
                source = Some(
                    std::fs::read_to_string(args.next().ok_or("missing assembly path")?)
                        .map_err(|e| e.to_string())?,
                )
            }
            "--emit-asm" => asm_out = Some(args.next().ok_or("missing assembly output path")?),
            "--blif" => blif = Some(args.next().ok_or("missing BLIF path")?),
            "--frame" => out = Some(args.next().ok_or("missing frame path")?),
            "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            _ => return Err(format!("unknown option {arg}")),
        }
    }
    let size = size.unwrap_or(if shift { 64 } else { 8 });
    if shift && size == 8 {
        return Err("--shift-display requires --size 32 or 64".into());
    }
    if shift && source.is_none() && (swap || mmio == Some(false)) {
        return Err("the built-in column program requires MMIO multiplication".into());
    }
    if (flat || banked || procedural || lanes || period.is_some()) && !(physical && pipeline) {
        return Err("layout selection and --period require --physical --pipeline".into());
    }
    if (flat && (period.is_some() || lanes || banked)) || (procedural && (flat || lanes || banked))
    {
        return Err("conflicting pipeline layout options".into());
    }
    if physical_display && (size == 8 || !cfg!(feature = "mc-tick")) {
        return Err(
            "--physical-display requires --size 32 or --size 64 and --features mc-tick".into(),
        );
    }
    if physical && size != 8 {
        return Err("full physical routing is limited to 8×8 here. Run --size 64 with mc-tick to replay the 64×64 display.".into());
    }
    if physical && !cfg!(feature = "mc-tick") {
        return Err("--physical requires --features mc-tick".into());
    }
    if swap && (source.is_some() || size == 8) {
        return Err("--swap-only requires the built-in 32 or 64 pixel program".into());
    }
    let multiplier = mmio.unwrap_or(size == 64 || shift);
    let benchmark = source.is_none();
    let use_tiles = procedural
        || (physical
            && pipeline
            && !flat
            && !lanes
            && !banked
            && benchmark
            && !multiplier
            && !cache);
    if use_tiles && (multiplier || cache) {
        return Err("the procedural layout requires local RAM without --cache or --mmio".into());
    }
    let program = source.unwrap_or_else(|| match (size, multiplier, swap) {
        (8, true, _) => DEMO.into(),
        (8, false, _) => SOURCE.into(),
        _ if shift => zoom::columns(size),
        (_, _, true) => zoom::swap_only(size),
        _ => zoom::source(size, multiplier),
    });
    let rom = assemble(&program)?;
    if let Some(path) = asm_out {
        std::fs::write(path, &program).map_err(|e| e.to_string())?;
    }
    let bus = if size > 8 {
        Bus::Full { cache: true, wait }
    } else if cache {
        Bus::Cached { wait }
    } else {
        Bus::Compact
    };
    let config = Config {
        bus: bus.for_rom(&rom),
        size,
        multiplier,
        pipeline,
    };
    if use_tiles {
        println!(
            "{} ROM words, 2 scratch RAM bytes, 8 display bytes",
            rom.len()
        );
    } else {
        println!(
            "{} ROM words, {} RAM bytes, {} multiplier",
            rom.len(),
            config.ram_size(),
            if multiplier { "signed MMIO" } else { "no MMIO" }
        );
    }
    let c = cpu::build(&rom, config);
    if let Some(path) = blif {
        std::fs::write(path, c.blif().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    }
    let now = Instant::now();
    let report = if physical {
        #[cfg(feature = "mc-tick")]
        {
            if use_tiles {
                procedural::run(
                    &c,
                    &rom,
                    config,
                    period.or(benchmark.then_some(procedural::BENCHMARK_PERIOD)),
                )?
            } else if pipeline && !flat {
                banked::run(&c, &rom, config, period, lanes)?
            } else {
                physical::run(&c, &rom, config)?
            }
        }
        #[cfg(not(feature = "mc-tick"))]
        unreachable!()
    } else {
        let r = check::run(&c, &rom, config, |_, _| {});
        println!("Checked HDL execution in {:.3?}", now.elapsed());
        if size == 8 {
            for cached in [false, true] {
                let other = Config {
                    bus: Bus::Full {
                        cache: cached,
                        wait,
                    },
                    ..config
                };
                let full = cpu::build(&rom, other);
                let result = check::run(&full, &rom, other, |_, _| {});
                print_report(if cached { "RAM + cache" } else { "RAM" }, &result);
                assert_eq!(r.instructions, result.instructions);
                assert_eq!(r.pixels, result.pixels);
            }
        }
        r
    };
    print_report(&format!("{size}×{size} {:?}", config.bus), &report);
    let words = if shift {
        screen::shift::raster(&report.transfers, size)?
    } else {
        addressed_frame(&report, size)
    };
    if benchmark {
        if size == 8 {
            assert_eq!(report.pixels, if multiplier { PRODUCTS } else { golden() });
        } else {
            check_frame(&report, size, &words);
        }
    }
    if let Some(path) = out {
        std::fs::write(path, &words).map_err(|e| e.to_string())?;
    }
    image(&words, size);
    #[cfg(feature = "mc-tick")]
    if size > 8 {
        let transfers = if physical_display {
            let actual = screen::replay_writes(&report.display_writes, size)?;
            assert_eq!(actual, report.transfers);
            actual
        } else {
            report.transfers
        };
        if shift {
            screen::shift::replay(&transfers, size)?;
        } else {
            screen::replay(&transfers, size)?;
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn execute(src: &str, bus: Bus) -> check::Report {
        let rom = assemble(src).unwrap();
        let circuit = cpu::build(&rom, bus);
        check::run(&circuit, &rom, bus, |_, _| {})
    }
    #[test]
    fn mandelbrot_local_and_delayed_ram() {
        for (bus, stalls, hits) in [
            (Bus::Compact, 0, 0),
            (Bus::Cached { wait: 3 }, 216, 652),
            (
                Bus::Full {
                    cache: false,
                    wait: 3,
                },
                2172,
                0,
            ),
            (
                Bus::Full {
                    cache: true,
                    wait: 3,
                },
                216,
                652,
            ),
        ] {
            let r = execute(SOURCE, bus);
            assert_eq!(
                (r.instructions, r.stalls, r.read_hits),
                (5892, stalls, hits)
            );
            assert_eq!(r.edges, r.instructions - 1 + r.stalls);
            assert_eq!(r.pixels, golden());
            assert_eq!(r.bypasses, 8);
        }
    }

    #[test]
    fn miss_refill_eviction_and_volatile_readback() {
        let code = "LD R1, 0
        LD R2, 0
        LDI R1, 0xab
        ST R1, 4
        ST R1, 0xf0
        LD R3, 0xf0
        LD R2, 4
        LD R1, 0
        ST R2, 0xf1
        ST R3, 0xf2
        ST R1, 0xf3
        HALT";
        for wait in [0, 1, 3, 4, 9] {
            for bus in [Bus::Cached { wait }, Bus::Full { cache: true, wait }] {
                let r = execute(code, bus);
                assert_eq!((r.read_hits, r.reads, r.writes, r.bypasses), (2, 2, 1, 5));
                assert_eq!(r.stalls, 3 * wait as usize);
                assert_eq!(r.pixels, [0xab, 0xab, 0xab, 0, 0, 0, 0, 0]);
            }
        }
    }

    #[test]
    fn indirect_loads_and_stores_walk_ram_then_bypass_the_cache_for_io() {
        let source = include_str!("ramtest.asm");
        for (bus, edges, hits, reads) in [
            (
                Bus::Full {
                    cache: false,
                    wait: 3,
                },
                6302,
                0,
                480,
            ),
            (Bus::Cached { wait: 3 }, 5582, 240, 240),
        ] {
            let r = execute(source, bus);
            assert_eq!(
                (r.edges, r.read_hits, r.reads, r.writes, r.bypasses),
                (edges, hits, reads, 240, 16)
            );
            assert_eq!(r.pixels, [128, 64, 32, 16, 8, 4, 2, 1]);
        }
    }

    #[test]
    fn overflow_branch_and_flags_survive_moves() {
        let r = execute(
            "LDI R0, 127
            LDI R1, 1
            ADD R0, R1
            MOV R2, R0
            JV check_sign
            HALT
            check_sign: JN shifted
            HALT
            shifted: SHL R0
            JC zero
            HALT
            zero: JZ store
            HALT
            store: SHR R2
            NOT R2
            AND R2, R1
            OR R2, R1
            XOR R2, R0
            ST R2, 0xf0
            JMP done
            ST R0, 0xf0
            done: HALT",
            Bus::Compact,
        );
        assert_eq!(r.pixels[0], 1);
    }

    #[test]
    #[ignore = "complete six 32×32 and 64×64 renders, run in release mode"]
    fn large_frame() {
        for size in [32, 64] {
            for (multiplier, program) in [
                (false, zoom::source(size, false)),
                (true, zoom::swap_only(size)),
                (true, zoom::source(size, true)),
            ] {
                let rom = assemble(&program).unwrap();
                let config = Config {
                    bus: Bus::Full {
                        cache: true,
                        wait: 3,
                    },
                    size,
                    multiplier,
                    pipeline: false,
                };
                let c = cpu::build(&rom, config);
                let report = check::run(&c, &rom, config, |_, _| {});
                check_frame(&report, size, &addressed_frame(&report, size));
                #[cfg(feature = "mc-tick")]
                screen::replay(&report.transfers, size).unwrap();
            }
        }
    }

    #[test]
    #[ignore = "run the pipelined column program and both display stages in release mode"]
    fn pipelined_columns() -> Result<(), String> {
        for size in [32, 64] {
            let rom = assemble(&zoom::columns(size))?;
            let config = Config {
                bus: Bus::Full {
                    cache: true,
                    wait: 3,
                },
                size,
                multiplier: true,
                pipeline: true,
            };
            let c = cpu::build(&rom, config);
            let report = check::run(&c, &rom, config, |_, _| {});
            assert_eq!(report.display_writes.len(), size * size / 8);
            let image = screen::shift::raster(&report.transfers, size)?;
            check_frame(&report, size, &image);
            #[cfg(feature = "mc-tick")]
            {
                let transfers = screen::replay_writes(&report.display_writes, size)?;
                assert_eq!(transfers, report.transfers);
                screen::shift::replay(&transfers, size)?;
            }
        }
        Ok(())
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    #[ignore = "clock the complete routed CPU to HALT in release mode"]
    fn placed_cpu() {
        let rom = assemble(SOURCE).unwrap();
        for bus in [Bus::Compact, Bus::Cached { wait: 3 }] {
            let r = physical::run(&cpu::build(&rom, bus), &rom, bus).unwrap();
            assert_eq!(r.pixels, golden());
        }
    }
    #[test]
    fn multiply_ports_bypass_ram_and_do_not_replace_line_zero() {
        let rom = assemble(DEMO).unwrap();
        for bus in [
            Bus::Compact,
            Bus::Cached { wait: 3 },
            Bus::Full {
                cache: false,
                wait: 3,
            },
            Bus::Full {
                cache: true,
                wait: 3,
            },
        ] {
            let cfg = Config {
                bus,
                size: 8,
                multiplier: true,
                pipeline: false,
            };
            let r = check::run(&cpu::build(&rom, cfg), &rom, cfg, |_, _| {});
            assert_eq!(r.pixels, PRODUCTS);
            assert_eq!((r.mul_writes, r.mul_reads, r.bypasses), (8, 8, 24));
            let cached = matches!(bus, Bus::Cached { .. } | Bus::Full { cache: true, .. });
            assert_eq!(r.read_hits, usize::from(cached));
            assert_eq!(r.writes, 1);
        }
    }

    #[test]
    fn indirect_io_decodes_the_last_ram_byte_and_both_devices() {
        let rom = assemble(
            "LDI R0, 0xeb
        LDI R1, 1
        LDI R2, -8
        STR R2, R0
        ADD R0, R1
        STR R2, R0
        LDR R3, R0
        ADD R0, R1
        LDI R2, 7
        STR R2, R0
        ADD R0, R1
        LDR R4, R0
        ADD R0, R1
        LDR R5, R0
        ADD R0, R1
        STR R5, R0
        ST R4, 0xf1
        ST R3, 0xf2
        LD R6, 0xeb
        ST R6, 0xf3
        HALT",
        )
        .unwrap();
        let cfg = Config {
            bus: Bus::Cached { wait: 4 },
            size: 8,
            multiplier: true,
            pipeline: false,
        };
        let r = check::run(&cpu::build(&rom, cfg), &rom, cfg, |_, _| {});
        assert_eq!(r.pixels, [255, 200, 248, 248, 0, 0, 0, 0]);
        assert_eq!(
            (r.mul_writes, r.mul_reads, r.bypasses, r.stalls, r.read_hits),
            (2, 3, 9, 4, 1)
        );
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    #[ignore = "verify the routed CPU, cache, multiplier and lamps together in release mode"]
    fn routed_multiply() {
        let cfg = Config {
            bus: Bus::Cached { wait: 3 },
            size: 8,
            multiplier: true,
            pipeline: false,
        };
        let rom = assemble(DEMO).unwrap();
        let r = physical::run(&cpu::build(&rom, cfg), &rom, cfg).unwrap();
        assert_eq!((r.pixels, r.edges, r.stalls), (PRODUCTS, 33, 3));
    }
}
