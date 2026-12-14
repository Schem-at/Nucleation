//! Fetch, execute and display a Mandelbrot program on an eight-bit processor.
//! See README.md for the instruction set, memory map and verification modes.
mod check;
mod cpu;
mod isa;
mod logic;
#[cfg(feature = "mc-tick")]
mod physical;
mod screen;
mod zoom;
use cpu::Bus;
use isa::{assemble, golden, SOURCE};
use std::time::Instant;

fn print_report(name: &str, r: &check::Report) {
    println!("{name}: {} instructions incl HALT, {} edges, {} stalls, {} loads ({} hit), {} stores, RAM {} reads / {} writes, {} MMIO",
        r.instructions,r.edges,r.stalls,r.loads,r.read_hits,r.stores,r.reads,r.writes,r.bypasses);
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
fn large() -> Result<(), String> {
    let rom = assemble(&zoom::source())?;
    let bus = Bus::Full {
        cache: true,
        wait: 3,
    };
    let c = cpu::build_display(&rom, bus, true);
    let now = Instant::now();
    let r = check::run(&c, &rom, bus, |_, _| {});
    print_report("32×32 HDL", &r);
    println!("{} ROM words, elapsed {:.2?}", rom.len(), now.elapsed());
    assert_eq!(r.pages, zoom::golden());
    assert_eq!(r.pages, zoom::floating());
    assert_eq!(r.transfers.len(), zoom::HEIGHT);
    let mut words = Vec::new();
    for (i, &(row, q)) in r.transfers.iter().enumerate() {
        assert_eq!(i, row as usize);
        words.extend(q.reverse_bits().to_be_bytes());
    }
    assert_eq!(words, r.pages.concat());
    image(&words, zoom::WIDTH);
    #[cfg(feature = "mc-tick")]
    screen::replay(&r.transfers)?;
    Ok(())
}

fn main() -> Result<(), String> {
    let mut source = None;
    let mut args = std::env::args().skip(1);
    let mut physical = false;
    let mut cache = false;
    let mut wide = false;
    let mut wait = 3;
    let mut blif = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--large" => wide = true,
            "--physical" => physical = true,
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
            "--blif" => blif = Some(args.next().ok_or("missing BLIF path")?),
            "--help" => {
                println!("mandelbrot [--asm file] [--physical] [--cache] [--wait 0..255] [--blif file]\nmandelbrot --large");
                return Ok(());
            }
            _ => return Err(format!("unknown option {arg}")),
        }
    }
    if wide {
        if physical || cache || source.is_some() || blif.is_some() || wait != 3 {
            return Err("use --large by itself for the 32×32 benchmark".into());
        }
        return large();
    }
    if physical && !cfg!(feature = "mc-tick") {
        return Err("--physical requires --features mc-tick".into());
    }
    let rom = assemble(source.as_deref().unwrap_or(SOURCE))?;
    println!("Program occupies {} of 256 instruction words", rom.len());
    let bus = if cache {
        Bus::Cached { wait }
    } else {
        Bus::Compact
    };
    let bus = bus.for_rom(&rom);
    let c = cpu::build(&rom, bus);
    if let Some(path) = blif {
        std::fs::write(path, c.blif().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    }
    let report = if physical {
        #[cfg(feature = "mc-tick")]
        {
            physical::run(&c, &rom, bus)?
        }
        #[cfg(not(feature = "mc-tick"))]
        unreachable!()
    } else {
        let r = check::run(&c, &rom, bus, |_, _| {});
        for cached in [false, true] {
            let bus = Bus::Full {
                cache: cached,
                wait,
            };
            let full = cpu::build(&rom, bus);
            let result = check::run(&full, &rom, bus, |_, _| {});
            print_report(
                if cached {
                    "240 bytes + cache"
                } else {
                    "240 bytes"
                },
                &result,
            );
            assert_eq!(r.instructions, result.instructions);
            assert_eq!(r.pixels, result.pixels);
        }
        r
    };
    print_report(
        match bus {
            Bus::Compact => "Compact local RAM",
            Bus::Cached { .. } => "Compact + cache",
            Bus::Full { cache: true, .. } => "Indexed RAM + cache",
            Bus::Full { cache: false, .. } => "Indexed local RAM",
        },
        &report,
    );
    if source.is_none() {
        assert_eq!(report.pixels, golden());
    }
    image(&report.pixels, 8);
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
    #[ignore = "complete 32×32 render, run in release mode"]
    fn large_frame() {
        large().unwrap();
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
}
