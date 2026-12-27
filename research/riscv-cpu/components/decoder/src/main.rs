use astra_decoder::{build_imm_gen, build_rv32i_decoder};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for tile in [build_rv32i_decoder(), build_imm_gen()] {
        println!(
            "{} {:?}, {} blocks, {} gt, {:?}",
            tile.name,
            tile.dims,
            tile.blocks.len(),
            tile.latency_gt,
            tile.outputs
        );
        tile.export_schem(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("{}.schem", tile.name)),
        )?;
    }
    Ok(())
}
