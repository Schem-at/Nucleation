// Runs a program image on the golden RTL model, for test_rtl.py:
//
//     rtl_run IMAGE.bin FRAMES
//
// Prints every frame as 128 rows of hex (bit x = column x), then the number of
// instructions retired and whether the CPU has halted.

#[allow(dead_code)]
#[path = "../../rtl/sim_rtl.rs"]
mod rtl;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let frames: u32 = args[2].parse().unwrap();
    let image: Vec<u32> = std::fs::read(&args[1])
        .unwrap()
        .chunks(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    let (imem, dmem) = image.split_at(rtl::IMEM_WORDS);
    let mut cpu = rtl::TeapotCpu::new();
    cpu.load_imem(imem);
    cpu.load_dmem(dmem);
    let mut shown = 0;
    while shown < frames && !cpu.halted && cpu.instr_retired < 50_000_000 {
        cpu.step();
        if cpu.frame_count != shown {
            shown = cpu.frame_count;
            for y in 0..rtl::FB_HEIGHT {
                let row = (0..rtl::FB_WIDTH).fold(0u128, |r, x| r | (cpu.front_pixel(x, y) as u128) << x);
                println!("{row:032x}");
            }
        }
    }
    if shown == 1 && frames == 1 {
        cpu.run(1000); // let a program that shows a single frame reach its end
    }
    println!("{} {}", cpu.instr_retired, cpu.halted);
}
