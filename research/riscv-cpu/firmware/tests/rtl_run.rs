// Runs a program image on the golden RTL model of riscv-teapot, for test_rtl.py:
//
//     rtl_run IMEM.bin DMEM.bin FRAMES TRACED
//
// Prints one line per item: `t PC INSN VALUE` for each of the first TRACED
// instructions, VALUE being what the register in bits 11:7 then holds;
// `f COUNT REGISTERS... ROWS...` for every frame, bit x of a row = column x;
// and at the end `e COUNT HALTED PC REGISTERS...` and `m WORDS...`, all of DMEM.
// It stops at a halt or right after swap number FRAMES.

#[allow(dead_code)]
#[path = "../../../riscv-teapot/rtl/sim_rtl.rs"]
mod rtl;

use std::fmt::Write;

fn hex(words: &[u32]) -> String {
    words.iter().fold(String::new(), |mut s, w| {
        write!(s, " {w:08x}").unwrap();
        s
    })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let frames: u32 = args[3].parse().unwrap();
    let traced: u64 = args[4].parse().unwrap();
    let words = |path: &String| -> Vec<u32> {
        let bytes = std::fs::read(path).unwrap();
        bytes
            .chunks(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect()
    };
    let mut cpu = rtl::TeapotCpu::new();
    cpu.load_imem(&words(&args[1]));
    cpu.load_dmem(&words(&args[2]));
    let mut out = String::new();
    let mut shown = 0;
    while shown < frames && !cpu.halted && cpu.instr_retired < 50_000_000 {
        let pc = cpu.pc;
        let insn = cpu.imem[(pc >> 2) as usize];
        cpu.step();
        if cpu.instr_retired <= traced {
            let value = cpu.regs[(insn >> 7 & 31) as usize];
            writeln!(out, "t {pc:08x} {insn:08x} {value:08x}").unwrap();
        }
        if cpu.frame_count != shown {
            shown = cpu.frame_count;
            write!(out, "f {}{}", cpu.instr_retired, hex(&cpu.regs)).unwrap();
            for y in 0..rtl::FB_HEIGHT {
                let row =
                    (0..rtl::FB_WIDTH).fold(0u128, |r, x| r | (cpu.front_pixel(x, y) as u128) << x);
                write!(out, " {row:032x}").unwrap();
            }
            out.push('\n');
        }
    }
    let end = format!("e {} {} {:08x}", cpu.instr_retired, cpu.halted, cpu.pc);
    println!("{out}{end}{}", hex(&cpu.regs));
    println!("m{}", hex(&cpu.dmem));
}
