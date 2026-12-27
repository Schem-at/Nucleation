//! Regenerate both compact example schematics.
use astra_memory::{build_dmem, build_imem, flash_dmem, flash_imem};
use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut rom = build_imem(8);
    // addi x1,x0,42 / sw x1,0(x0) / lw x2,0(x0) / jal x0,0
    flash_imem(
        &mut rom.blocks,
        &[0x02a00093, 0x00102023, 0x00002103, 0x0000006f],
    );
    rom.export_schem(out.join("imem_demo.schem"))?;
    let mut ram = build_dmem(8);
    flash_dmem(
        &mut ram.blocks,
        &[0x12345678, 0x87654321, 0xaa55aa55, 0x80000001],
    );
    ram.export_schem(out.join("dmem_demo.schem"))?;
    Ok(())
}
