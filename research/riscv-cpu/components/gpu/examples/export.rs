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
    drop(sim);
    t.blocks = b.cells;
    let min = t
        .blocks
        .keys()
        .fold((i32::MAX, i32::MAX), |(a, b), &(x, y, _)| {
            (a.min(x), b.min(y))
        });
    println!("{} {:?} {} {:?}", t.name, t.dims, t.blocks.len(), t.inputs);
    let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gpu_display_128x128.schem");
    t.export(&target)?;
    let s = nucleation::UniversalSchematic::from_schematic(&std::fs::read(target)?)?;
    assert_eq!(s.default_region.size, t.dims);
    let (ox, oy, oz) = s.default_region.position;
    for i in 0..128 {
        for j in 0..128 {
            let (x, y, _) = bulb(i, j);
            let state = s
                .get_block(ox + x - min.0, oy + y - min.1, oz + t.dims.2 - 1)
                .unwrap();
            assert_eq!(state.name, "minecraft:waxed_copper_bulb");
            assert!(state
                .properties
                .iter()
                .any(|(k, v)| k == "lit" && v == "false"));
        }
    }
    Ok(())
}
