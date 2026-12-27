use astra_regfile::*;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    for t in [build_regfile_32x32(), build_pc_unit_32()] {
        let mut counts = std::collections::BTreeMap::new();
        for state in t.blocks.values() {
            *counts
                .entry(state.split('[').next().unwrap())
                .or_insert(0usize) += 1;
        }
        println!("{counts:?}");
        println!(
            "{} {:?} {} blocks, {}gt",
            t.name,
            t.dims,
            t.blocks.len(),
            t.latency_gt
        );
        std::fs::write(
            format!("{}/{}.schem", env!("CARGO_MANIFEST_DIR"), t.name),
            t.schem()?,
        )?;
    }
    Ok(())
}
