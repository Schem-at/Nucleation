//! Programs on the wired computer: real blocks in `mc-tick-jit`, touched only at the RUN and RESET
//! levers, against the golden results of the firmware's emulator.
//!
//! The memories are as small as each program allows. `dl02` has 133 instructions and `dl03`
//! writes to the last of 2,048 words.

mod common;

use std::path::Path;
use std::sync::{Condvar, Mutex, OnceLock};

use common::{flash_and_run, rom, run};
use riscv_cpu::cpu::{build_cpu, BuiltCpu, CpuConfig};
use riscv_cpu::BuiltTile;

/// Gigabytes of memory the tests may use at a time. A small machine takes one, that of `dl03` three.
static FREE: Mutex<u32> = Mutex::new(4);
static FREED: Condvar = Condvar::new();

struct Space(u32);

impl Space {
    fn take(gigabytes: u32) -> Self {
        let free = FREE.lock().unwrap();
        *FREED.wait_while(free, |free| *free < gigabytes).unwrap() -= gigabytes;
        Self(gigabytes)
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        *FREE.lock().unwrap() += self.0;
        FREED.notify_all();
    }
}

fn build(imem_words: usize, dmem_words: usize) -> BuiltCpu {
    let cpu = build_cpu(CpuConfig {
        imem_words,
        dmem_words,
        ..CpuConfig::default()
    })
    .unwrap();
    cpu.report.assert_clean();
    cpu
}

/// The machine with 64 words of each memory.
fn small() -> BuiltCpu {
    static CPU: OnceLock<BuiltCpu> = OnceLock::new();
    CPU.get_or_init(|| build(64, 64)).clone()
}

#[test]
fn dl01_alu_loop() {
    let _space = Space::take(1);
    let m = flash_and_run(&mut small(), "dl01_alu_loop");
    // The whole run once more in the interpreter.
    println!("mc-tick agrees on {} gates", m.replay().unwrap());
}

/// The shipped file with `dl01` in its memory. If this fails after a change of the layout, write it
/// again: `cargo run -- core firmware/roms/dl01_alu_loop.imem.hex riscv_cpu_core.schem`.
#[test]
fn the_shipped_schematic_runs() {
    let _space = Space::take(1);
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("riscv_cpu_core.schem");
    let mut cpu = small();
    let blocks = BuiltTile::import_schem(&file, cpu.tile.bounds().0).unwrap();
    assert!(blocks.keys().eq(cpu.tile.blocks.keys()), "a stale export");
    cpu.tile.blocks = blocks;
    run(&cpu, "dl01_alu_loop", &mut [0; 64]);
}

#[test]
fn dl02_branch_fib() {
    let _space = Space::take(1);
    flash_and_run(&mut build(192, 64), "dl02_branch_fib");
}

#[test]
fn dl03_mem_bytes() {
    let _space = Space::take(3);
    flash_and_run(&mut build(64, 2048), "dl03_mem_bytes");
}

/// Two programs on one schematic. Between them only bulbs of the instruction memory change.
#[test]
fn dl05_reprogram_pair() {
    let _space = Space::take(1);
    let mut cpu = small();
    let mut dmem = vec![0; 64];
    cpu.flash_imem(&rom("dl05_prog_a", "imem"));
    let mut m = run(&cpu, "dl05_prog_a", &mut dmem);
    m.set_run(&cpu, false).unwrap();
    m.tick(cpu.config.clock.period().into());
    // The schematic as program A left it: registers, memory, PC and the HALT lamp included.
    m.save(&mut cpu);
    drop(m);
    let before = cpu.tile.blocks.clone();
    cpu.flash_imem(&rom("dl05_prog_b", "imem"));
    let changed = before.iter().zip(&cpu.tile.blocks).filter(|(a, b)| a != b);
    let changed: Vec<_> = changed.map(|((p, a), (_, b))| (p, a, b)).collect();
    assert!(!changed.is_empty());
    for (p, a, b) in changed {
        assert!(
            a.contains("copper_bulb") && b.contains("copper_bulb"),
            "{p:?}: {a} → {b}"
        );
    }
    drop(before);
    run(&cpu, "dl05_prog_b", &mut dmem);
}
