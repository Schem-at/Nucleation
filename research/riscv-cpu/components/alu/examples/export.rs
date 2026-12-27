use astra_alu::build_alu_32;
use std::collections::BTreeMap;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let t = build_alu_32();
    println!(
        "{} blocks, {:?}, {} gt",
        t.blocks.len(),
        t.dims,
        t.latency_gt
    );
    let mut counts = BTreeMap::new();
    for s in t.blocks.values() {
        *counts.entry(s.split('[').next().unwrap()).or_insert(0usize) += 1;
    }
    println!("{counts:#?}");
    std::fs::write(
        concat!(env!("CARGO_MANIFEST_DIR"), "/alu32.schem"),
        t.schem()?,
    )?;
    Ok(())
}
