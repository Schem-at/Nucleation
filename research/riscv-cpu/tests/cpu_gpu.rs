//! The computer with its GPU, 11 million blocks: a program that clears the screen, draws lines,
//! uses sine, cosine and the multiplier, and plots a point where they say.

mod common;

use common::{firmware_path, flash_and_run};
use riscv_cpu::cpu::{build_cpu, CpuConfig};

const SIZE: usize = 128;

/// A binary PBM file: 1 is a lit pixel.
fn golden_frame(name: &str) -> Vec<bool> {
    let file = std::fs::read(firmware_path(&format!("golden/{name}/frame_00.pbm"))).unwrap();
    let bits = &file[file.len() - SIZE * SIZE / 8..];
    (0..SIZE * SIZE)
        .map(|i| bits[i / 8] >> (7 - i % 8) & 1 == 1)
        .collect()
}

#[test]
fn dl04_gpu_lines() {
    let name = "dl04_gpu_lines";
    let mut cpu = build_cpu(CpuConfig {
        imem_words: 128,
        include_gpu: true,
        ..CpuConfig::default()
    })
    .unwrap();
    cpu.report.assert_clean();
    println!("{:?} {} blocks", cpu.tile.dims, cpu.report.blocks);
    let m = flash_and_run(&mut cpu, name);
    assert_eq!(cpu.probes.pixels.len(), SIZE * SIZE);
    let screen: Vec<bool> = cpu.probes.pixels.iter().map(|&p| m.is_on(p)).collect();
    let golden = golden_frame(name);
    let at = |i: usize| (i % SIZE, i / SIZE);
    let wrong: Vec<_> = (0..screen.len())
        .filter(|&i| screen[i] != golden[i])
        .map(at)
        .collect();
    let lit = screen.iter().filter(|&&on| on).count();
    assert!(
        wrong.is_empty(),
        "{lit} pixels lit, {} differ: {wrong:?}",
        wrong.len()
    );
    println!("{lit} pixels lit, all as in the golden frame");
}
