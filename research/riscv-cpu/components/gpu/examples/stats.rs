use astra_gpu::*;
fn main() {
    for make in [
        build_display_128x128,
        build_rom,
        build_math_mmio,
        build_bresenham_unit,
        build_gpu_mmio_128x128,
    ] {
        let t = make();
        println!(
            "{} {:?} {} {} {:?} {:?}",
            t.name,
            t.dims,
            t.blocks.len(),
            t.latency_gt,
            t.inputs,
            t.outputs
        );
    }
}
