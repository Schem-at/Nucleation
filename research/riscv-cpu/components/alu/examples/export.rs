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
    for (p, s) in &t.blocks {
        *counts.entry(s.split('[').next().unwrap()).or_insert(0usize) += 1;
        if s.contains("comparator") && (p.1 == 1 || p.1 == 63) {
            println!("CCA {p:?}");
        }
    }
    println!("{counts:#?}");
    std::fs::write(
        concat!(env!("CARGO_MANIFEST_DIR"), "/alu32.schem"),
        t.schem()?,
    )?;
    Ok(())
}
