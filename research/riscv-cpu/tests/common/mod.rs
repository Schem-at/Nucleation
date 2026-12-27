//! Runs a firmware program on the wired computer and compares the result with the emulator's.

use std::path::{Path, PathBuf};

use riscv_cpu::cpu::BuiltCpu;
use riscv_cpu::machine::Machine;
use serde_json::Value;

const DMEM_BASE: u32 = 0x1000_0000;

pub fn firmware_path(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("firmware")
        .join(path)
}

fn firmware(path: &str) -> String {
    let path = firmware_path(path);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn hex(word: &str) -> u32 {
    u32::from_str_radix(word.trim(), 16).unwrap_or_else(|e| panic!("{word}: {e}"))
}

pub fn rom(name: &str, memory: &str) -> Vec<u32> {
    firmware(&format!("roms/{name}.{memory}.hex"))
        .lines()
        .map(hex)
        .collect()
}

/// What the emulator recorded.
pub fn golden(name: &str) -> Value {
    serde_json::from_str(&firmware(&format!("golden/{name}.json"))).unwrap()
}

/// The registers in a record of the emulator.
pub fn registers(record: &Value) -> Vec<u32> {
    let all = record["registers"].as_str().unwrap().split_whitespace();
    all.map(hex).collect()
}

/// Reset, run to the HALT lamp and compare everything the program can leave behind. `dmem` is what
/// the data memory held before.
pub fn run(cpu: &BuiltCpu, name: &str, dmem: &mut [u32]) -> Machine {
    let golden = golden(name);
    let mut m = Machine::load(cpu).unwrap();
    m.tap_reset(cpu).unwrap();
    assert!(
        !m.is_on(cpu.probes.halt_lamp),
        "{name}: halted before it ran"
    );
    assert_eq!(m.state(cpu).pc, 0, "{name}: reset");
    m.set_run(cpu, true).unwrap();
    let instructions = golden["instructions"].as_u64().unwrap();
    // Pixels of a line and steps of a multiplication take a cycle of the GPU each. The polls that
    // the emulator counted for a slow GPU are not needed.
    let count = |what: &str| golden["graphics"][what].as_u64().unwrap_or(0);
    let mmio = u64::from(cpu.config.include_gpu) * 26 * instructions;
    let gpu_cycles = count("line pixels") + count("plot") + count("clear") + mmio;
    let budget = (instructions + 4) * u64::from(cpu.config.clock.period()) + gpu_cycles * 600;
    let gt = m.run_until_halt(cpu, budget).unwrap();
    println!(
        "{name}: {instructions} instructions in {gt} gt, {} gates",
        m.gate_count()
    );

    let state = m.state(cpu);
    let registers = registers(&golden);
    assert_eq!(registers.len(), 32);
    for (r, (got, want)) in state.registers.iter().zip(&registers).enumerate() {
        assert_eq!(got, want, "{name}: x{r} is {got:08x}, not {want:08x}");
    }
    assert_eq!(state.pc, hex(golden["pc"].as_str().unwrap()), "{name}: PC");
    for (address, value) in golden["dmem_changed"].as_object().unwrap() {
        dmem[((hex(address) - DMEM_BASE) / 4) as usize] = hex(value.as_str().unwrap());
    }
    for (word, &want) in dmem.iter().enumerate() {
        let got = m.dmem_word(cpu, word);
        assert_eq!(
            got, want,
            "{name}: DMEM word {word} is {got:08x}, not {want:08x}"
        );
    }
    m
}

pub fn flash_and_run(cpu: &mut BuiltCpu, name: &str) -> Machine {
    let mut dmem = rom(name, "dmem");
    cpu.flash_imem(&rom(name, "imem"));
    cpu.flash_dmem(&dmem);
    dmem.resize(cpu.config.dmem_words, 0);
    run(cpu, name, &mut dmem)
}
