use astra_gpu::*;
use nucleation_hdl::{
    pla::Build,
    verify::{bake, simulate},
};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut t = build_display_128x128();
    let mut b = Build {
        cells: std::mem::take(&mut t.blocks),
        ..Default::default()
    };
    let sim = simulate(&b, 2048)?;
    assert!(sim.sim.is_settled());
    bake(&mut b, &sim);
    t.blocks = b.cells;
    println!("{} {:?} {} {:?}", t.name, t.dims, t.blocks.len(), t.inputs);
    let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gpu_display_128x128.schem");
    t.export(&target)?;
    let s = nucleation::UniversalSchematic::from_schematic(&std::fs::read(target)?)?;
    assert_eq!(s.default_region.size, t.dims);
    Ok(())
}
