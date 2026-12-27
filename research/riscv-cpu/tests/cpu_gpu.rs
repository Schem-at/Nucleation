//! The computer with its GPU: a program that clears the screen, draws lines, uses sine, cosine and
//! the multiplier, and plots a point where they say; and the rotating teapot.

mod common;

use std::path::Path;
use std::sync::OnceLock;
use std::time::Instant;

use common::{firmware_path, flash_and_run, golden, registers, rom};
use riscv_cpu::contract::P3;
use riscv_cpu::cpu::{build_cpu, BuiltCpu, CpuConfig};
use riscv_cpu::gpu_link::{from_the_bottom, index::*};
use riscv_cpu::graphics::{pbm, SIZE};
use riscv_cpu::machine::Machine;
use riscv_cpu::{parts, BuiltTile};

/// The computer that is shipped, with room for the teapot.
fn full() -> BuiltCpu {
    static CPU: OnceLock<BuiltCpu> = OnceLock::new();
    let build = || {
        let cpu = build_cpu(CpuConfig::with_gpu(512, 256)).unwrap();
        cpu.report.assert_clean();
        println!("{:?} {} blocks", cpu.tile.dims, cpu.report.blocks);
        cpu
    };
    CPU.get_or_init(build).clone()
}

/// Compare the wall with the emulator's picture; returns it as a file and how many pixels are lit.
fn check_screen(m: &Machine, cpu: &BuiltCpu, name: &str, frame: usize) -> (Vec<u8>, usize) {
    let screen = m.screen(cpu);
    let lit = screen.iter().filter(|&&on| on).count();
    let shown = pbm(&screen);
    let path = firmware_path(&format!("golden/{name}/frame_{frame:02}.pbm"));
    let want = std::fs::read(path).unwrap();
    assert_eq!(shown.len(), want.len());
    let differ: u32 = shown
        .iter()
        .zip(&want)
        .map(|(a, b)| (a ^ b).count_ones())
        .sum();
    assert_eq!(
        differ, 0,
        "{name} frame {frame}: {lit} pixels lit, {differ} differ"
    );
    (shown, lit)
}

/// The wall is at the front of the machine, and nothing but the GPU's own electronics is between it
/// and whoever looks at it.
#[test]
fn the_screen_faces_outwards() {
    let cpu = full();
    // A quarter of the 935 × 321 × 752 blocks of the flat layout.
    assert!(cpu.density().volume <= 935 * 321 * 752 / 4);
    let in_front = |tile: &BuiltTile, pixels: &[P3], north: bool| {
        let range = |c: fn(&P3) -> i32| {
            let all = pixels.iter().map(c);
            (all.clone().min().unwrap(), all.max().unwrap())
        };
        let ((x0, x1), (y0, y1), (z, _)) = (range(|p| p.0), range(|p| p.1), range(|p| p.2));
        let seen = |p: &&P3| {
            let there = if north { p.2 < z } else { p.2 > z };
            there && (x0..=x1).contains(&p.0) && (y0..=y1).contains(&p.1)
        };
        tile.blocks.keys().filter(seen).count()
    };
    let own: Vec<P3> = (0..SIZE * SIZE)
        .map(|i| astra_gpu::gpu_bulb(i % SIZE, i / SIZE))
        .collect();
    let gpu = parts::gpu();
    let alone = [true, false].map(|north| in_front(&gpu, &own, north));
    let here = in_front(&cpu.tile, &cpu.probes.pixels, true);
    println!("{here} blocks before the wall, {alone:?} on the sides of the GPU's");
    assert!(alone.contains(&here));
}

#[test]
fn dl04_gpu_lines() {
    let mut cpu = full();
    let m = flash_and_run(&mut cpu, "dl04_gpu_lines");
    let (_, lit) = check_screen(&m, &cpu, "dl04_gpu_lines", 0);
    println!("{lit} pixels lit, all as in the golden frame");
}

/// The stores to the GPU in the emulator's trace, which covers the first 4,000 instructions, as they
/// should arrive at its pins.
fn traced_stores(name: &str) -> Vec<(u32, u32)> {
    let trace = std::fs::read_to_string(firmware_path(&format!("golden/{name}.trace"))).unwrap();
    let store = |line: &str| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let hex = |s: &str| u32::from_str_radix(s, 16).unwrap();
        (fields[4] == "sw" && hex(fields[5]) >> 28 == 4).then(|| {
            let index = (hex(fields[5]) & 0x7F) >> 2;
            (index, from_the_bottom(index, hex(fields[6])))
        })
    };
    trace.lines().skip(1).filter_map(store).collect()
}

/// A complete rotation: every store the GPU is clocked with, every frame, all registers. The frames are saved as they were on the wall.
#[test]
fn teapot_live() {
    let name = "teapot_live";
    let mut cpu = full();
    cpu.flash_imem(&rom(name, "imem"));
    cpu.flash_dmem(&rom(name, "dmem"));
    let started = Instant::now();
    let mut m = Machine::load(&cpu).unwrap();
    println!(
        "{} gates, loaded in {:.1?}",
        m.gate_count(),
        started.elapsed()
    );
    m.tap_reset(&cpu).unwrap();
    m.set_run(&cpu, true).unwrap();
    let captures = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("captures")
        .join(name);
    std::fs::create_dir_all(&captures).unwrap();
    let golden = golden(name);
    let frames = golden["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 16);
    let mut stores = Vec::new();
    let started = Instant::now();
    for (i, want) in frames.iter().enumerate() {
        let before = m.now();
        stores.extend(m.run_until_swap(&cpu, 6_000_000).unwrap());
        let gt = m.now() - before;
        let (file, lit) = check_screen(&m, &cpu, name, i);
        assert_eq!(lit as u64, want["lit"].as_u64().unwrap());
        assert_eq!(
            m.state(&cpu).registers,
            registers(want)[..],
            "registers at frame {i}"
        );
        std::fs::write(captures.join(format!("frame_{i:02}.pbm")), file).unwrap();
        println!(
            "frame {i}: {lit} pixels lit, {gt} gt, {:.1?} so far",
            started.elapsed()
        );
    }
    println!(
        "{} gt per instruction",
        m.now() / golden["instructions"].as_u64().unwrap()
    );
    let traced = traced_stores(name);
    assert!(traced.len() > 100);
    for (i, (is, want)) in stores.iter().zip(&traced).enumerate() {
        assert_eq!(is, want, "store {i} to the GPU");
    }
    for (index, what) in [(FB_LINE_PACKED, "line"), (TRIG_ANGLE, "angle")] {
        let is = stores.iter().filter(|s| s.0 == index).count();
        assert_eq!(
            is as u64,
            golden["graphics"][what].as_u64().unwrap(),
            "{what}"
        );
    }
    println!(
        "{} stores, the first {} as traced",
        stores.len(),
        traced.len()
    );
}

/// The shipped file: the teapot in the instruction memory, its first frame on the wall and the token
/// parked behind it. RUN goes on with the second frame. If this fails after a change of the layout,
/// write it again: `cargo run -- full teapot_live riscv_cpu_full_gpu.schem`.
#[test]
fn the_shipped_schematic_shows_a_frame_and_goes_on() {
    let name = "teapot_live";
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("riscv_cpu_full_gpu.schem");
    let mut cpu = full();
    let mut flashed = cpu.clone();
    flashed.flash_imem(&rom(name, "imem"));
    let blocks = BuiltTile::import_schem(&file, cpu.tile.bounds().0).unwrap();
    assert!(
        blocks.keys().eq(flashed.tile.blocks.keys()),
        "a stale export"
    );
    drop(flashed);
    let screen = |i| firmware_path(&format!("golden/{name}/frame_{i:02}.pbm"));
    let lit = |p| {
        blocks[p] == "minecraft:waxed_copper_bulb[lit=true,powered=false]"
            || blocks[p] == "minecraft:waxed_copper_bulb[lit=true,powered=true]"
    };
    let shown: Vec<bool> = cpu.probes.pixels.iter().map(lit).collect();
    assert!(
        pbm(&shown) == std::fs::read(screen(0)).unwrap(),
        "the first frame"
    );
    cpu.tile.blocks = blocks;
    let mut m = Machine::load(&cpu).unwrap();
    check_screen(&m, &cpu, name, 0);
    m.set_run(&cpu, true).unwrap();
    m.run_until_swap(&cpu, 6_000_000).unwrap();
    check_screen(&m, &cpu, name, 1);
}
