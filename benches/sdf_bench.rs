//! SDF -> voxelization and schematic -> SDF distance-grid benchmarks.
//!
//! Run with Criterion:
//!   cargo bench --bench sdf_bench -- --warm-up-time 1 --measurement-time 3
//!
//! Run a single isolated case for peak-memory measurement (e.g. under `/usr/bin/time -l`):
//!   SDF_MEM_CASE=solid_200 cargo bench --bench sdf_bench --no-run
//!   /usr/bin/time -l env SDF_MEM_CASE=solid_200 <target/release/deps/sdf_bench-...>

use criterion::{criterion_group, BenchmarkId, Criterion};
use nucleation::blockpedia::ExtendedColorData;
use nucleation::building::{BlockPalette, GradientStop, InterpolationSpace};
use nucleation::sdf::{
    auto_bounds_with_limits, Channel, Condition, Field, Material, MaterialLayer, SdfLimits,
    VoxelPipeline,
};
use nucleation::{BlockState, UniversalSchematic};
use std::sync::Arc;
use std::time::Instant;

fn sphere_box_smooth_union(r: f32) -> Field {
    let sphere = Field::sphere(r).unwrap();
    let half = r * 0.65;
    let bx = Field::box_shape([half, half, half], r * 0.05)
        .unwrap()
        .translate([r * 0.85, r * 0.2, 0.0])
        .unwrap();
    let k = (r * 0.12).max(2.0);
    sphere.smooth_union(&bx, k).unwrap()
}

fn sphere_box_with_noise(r: f32) -> Field {
    let base = sphere_box_smooth_union(r);
    let noise = Field::perlin_fbm3(0.05, 42, 3).unwrap();
    base.displace(&noise, (r * 0.06).max(1.5)).unwrap()
}

fn layered_gradient_material(r: f32) -> Material {
    let grass_cap = MaterialLayer {
        condition: Condition::depth_below_surface(Some(0), Some(0))
            .and(Condition::slope_range(None, Some(0.4))),
        material: Material::solid("minecraft:grass_block"),
    };
    let dirt_sub = MaterialLayer {
        condition: Condition::depth_below_surface(Some(1), Some(3))
            .and(Condition::slope_range(None, Some(0.55))),
        material: Material::solid("minecraft:dirt"),
    };
    let palette = Arc::new(BlockPalette::new_concrete());
    let grad = Material::channel_gradient(
        Channel::WorldY,
        vec![
            GradientStop {
                position: 0.0,
                color: ExtendedColorData::from_rgb(45, 52, 72),
            },
            GradientStop {
                position: 0.5,
                color: ExtendedColorData::from_rgb(130, 145, 160),
            },
            GradientStop {
                position: 1.0,
                color: ExtendedColorData::from_rgb(235, 228, 210),
            },
        ],
        -r,
        r,
        palette,
        InterpolationSpace::Oklab,
    )
    .unwrap();
    Material::layered(vec![grass_cap, dirt_sub], Some(grad))
}

fn y_gradient_material(r: f32) -> Material {
    let blocks = vec![
        BlockState::new("minecraft:deepslate"),
        BlockState::new("minecraft:stone"),
        BlockState::new("minecraft:andesite"),
        BlockState::new("minecraft:diorite"),
        BlockState::new("minecraft:snow_block"),
    ];
    Material::channel_ramp(Channel::WorldY, -r, r, blocks, true).unwrap()
}

fn make_sample_schematic(half_extent: i32) -> UniversalSchematic {
    let field = sphere_box_smooth_union(half_extent as f32);
    VoxelPipeline::new(field, Material::solid("minecraft:stone"))
        .to_schematic_with_limits(None, "grid_src", SdfLimits::unlimited())
        .unwrap()
}

fn run_single_case(name: &str) -> bool {
    let limits = SdfLimits::unlimited();
    let t0 = Instant::now();
    let result_desc = match name {
        "solid_24" | "solid_64" | "solid_121" | "solid_200" | "solid_256" => {
            let r: f32 = name.strip_prefix("solid_").unwrap().parse().unwrap();
            let field = sphere_box_smooth_union(r);
            let bounds = auto_bounds_with_limits(&field, limits).unwrap();
            let vol = ((bounds.max[0] - bounds.min[0] + 1) as u64)
                * ((bounds.max[1] - bounds.min[1] + 1) as u64)
                * ((bounds.max[2] - bounds.min[2] + 1) as u64);
            let schem = VoxelPipeline::new(field, Material::solid("minecraft:stone"))
                .to_schematic_with_limits(Some(bounds), "bench", limits)
                .unwrap();
            format!(
                "case={name} bounds_vol={vol} blocks={}",
                schem.total_blocks()
            )
        }
        "gradient_24" | "gradient_64" | "gradient_121" | "gradient_200" => {
            let r: f32 = name.strip_prefix("gradient_").unwrap().parse().unwrap();
            let field = sphere_box_smooth_union(r);
            let bounds = auto_bounds_with_limits(&field, limits).unwrap();
            let vol = ((bounds.max[0] - bounds.min[0] + 1) as u64)
                * ((bounds.max[1] - bounds.min[1] + 1) as u64)
                * ((bounds.max[2] - bounds.min[2] + 1) as u64);
            let schem = VoxelPipeline::new(field, y_gradient_material(r))
                .to_schematic_with_limits(Some(bounds), "bench", limits)
                .unwrap();
            format!(
                "case={name} bounds_vol={vol} blocks={}",
                schem.total_blocks()
            )
        }
        "layered_24" | "layered_64" | "layered_121" | "layered_200" => {
            let r: f32 = name.strip_prefix("layered_").unwrap().parse().unwrap();
            let field = sphere_box_smooth_union(r);
            let bounds = auto_bounds_with_limits(&field, limits).unwrap();
            let vol = ((bounds.max[0] - bounds.min[0] + 1) as u64)
                * ((bounds.max[1] - bounds.min[1] + 1) as u64)
                * ((bounds.max[2] - bounds.min[2] + 1) as u64);
            let schem = VoxelPipeline::new(field, layered_gradient_material(r))
                .to_schematic_with_limits(Some(bounds), "bench", limits)
                .unwrap();
            format!(
                "case={name} bounds_vol={vol} blocks={}",
                schem.total_blocks()
            )
        }
        "noise_solid_24" | "noise_solid_64" | "noise_solid_121" | "noise_solid_200" => {
            let r: f32 = name.strip_prefix("noise_solid_").unwrap().parse().unwrap();
            let field = sphere_box_with_noise(r);
            let bounds = auto_bounds_with_limits(&field, limits).unwrap();
            let vol = ((bounds.max[0] - bounds.min[0] + 1) as u64)
                * ((bounds.max[1] - bounds.min[1] + 1) as u64)
                * ((bounds.max[2] - bounds.min[2] + 1) as u64);
            let schem = VoxelPipeline::new(field, Material::solid("minecraft:stone"))
                .to_schematic_with_limits(Some(bounds), "bench", limits)
                .unwrap();
            format!(
                "case={name} bounds_vol={vol} blocks={}",
                schem.total_blocks()
            )
        }
        "noise_layered_24" | "noise_layered_64" | "noise_layered_121" => {
            let r: f32 = name
                .strip_prefix("noise_layered_")
                .unwrap()
                .parse()
                .unwrap();
            let field = sphere_box_with_noise(r);
            let bounds = auto_bounds_with_limits(&field, limits).unwrap();
            let vol = ((bounds.max[0] - bounds.min[0] + 1) as u64)
                * ((bounds.max[1] - bounds.min[1] + 1) as u64)
                * ((bounds.max[2] - bounds.min[2] + 1) as u64);
            let schem = VoxelPipeline::new(field, layered_gradient_material(r))
                .to_schematic_with_limits(Some(bounds), "bench", limits)
                .unwrap();
            format!(
                "case={name} bounds_vol={vol} blocks={}",
                schem.total_blocks()
            )
        }
        "grid_from_schematic_16" | "grid_from_schematic_32" | "grid_from_schematic_64" => {
            let r: i32 = name
                .strip_prefix("grid_from_schematic_")
                .unwrap()
                .parse()
                .unwrap();
            let schem = make_sample_schematic(r);
            let t_grid = Instant::now();
            let grid_field = Field::from_schematic_with_limits(&schem, 4, limits).unwrap();
            let grid_ms = t_grid.elapsed().as_secs_f64() * 1000.0;
            let sample = grid_field.eval(0.5, 0.5, 0.5);
            println!(
                "case={name} blocks={} grid_ms={grid_ms:.2} sample={sample:.3}",
                schem.total_blocks()
            );
            return true;
        }
        _ => return false,
    };
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("{result_desc} elapsed_ms={elapsed_ms:.2}");
    true
}

fn bench_sdf(c: &mut Criterion) {
    let limits = SdfLimits::unlimited();

    let mut solid_group = c.benchmark_group("sdf_solid");
    solid_group.sample_size(10);
    for &r in &[24.0f32, 64.0, 121.0, 200.0] {
        let field = sphere_box_smooth_union(r);
        let pipe = VoxelPipeline::new(field, Material::solid("minecraft:stone"));
        solid_group.bench_with_input(BenchmarkId::new("sphere_box_r", r as i32), &pipe, |b, p| {
            b.iter(|| {
                p.to_schematic_with_limits(None, "bench", limits)
                    .unwrap()
                    .total_blocks()
            })
        });
    }
    solid_group.finish();

    let mut mat_group = c.benchmark_group("sdf_materials");
    mat_group.sample_size(10);
    for &r in &[24.0f32, 64.0, 121.0] {
        let field = sphere_box_smooth_union(r);
        let grad_pipe = VoxelPipeline::new(field.clone(), y_gradient_material(r));
        mat_group.bench_with_input(
            BenchmarkId::new("y_ramp_r", r as i32),
            &grad_pipe,
            |b, p| {
                b.iter(|| {
                    p.to_schematic_with_limits(None, "bench", limits)
                        .unwrap()
                        .total_blocks()
                })
            },
        );

        let layered_pipe = VoxelPipeline::new(field, layered_gradient_material(r));
        mat_group.bench_with_input(
            BenchmarkId::new("layered_r", r as i32),
            &layered_pipe,
            |b, p| {
                b.iter(|| {
                    p.to_schematic_with_limits(None, "bench", limits)
                        .unwrap()
                        .total_blocks()
                })
            },
        );
    }
    mat_group.finish();

    let mut noise_group = c.benchmark_group("sdf_noise");
    noise_group.sample_size(10);
    for &r in &[24.0f32, 64.0, 121.0] {
        let field = sphere_box_with_noise(r);
        let solid_pipe = VoxelPipeline::new(field.clone(), Material::solid("minecraft:stone"));
        noise_group.bench_with_input(
            BenchmarkId::new("solid_r", r as i32),
            &solid_pipe,
            |b, p| {
                b.iter(|| {
                    p.to_schematic_with_limits(None, "bench", limits)
                        .unwrap()
                        .total_blocks()
                })
            },
        );

        let layered_pipe = VoxelPipeline::new(field, layered_gradient_material(r));
        noise_group.bench_with_input(
            BenchmarkId::new("layered_r", r as i32),
            &layered_pipe,
            |b, p| {
                b.iter(|| {
                    p.to_schematic_with_limits(None, "bench", limits)
                        .unwrap()
                        .total_blocks()
                })
            },
        );
    }
    noise_group.finish();

    let mut grid_group = c.benchmark_group("sdf_grid");
    grid_group.sample_size(10);
    for &r in &[16i32, 32, 64] {
        let schem = make_sample_schematic(r);
        grid_group.bench_with_input(
            BenchmarkId::new("from_schematic_r", r),
            &schem,
            |b, s| {
                b.iter(|| {
                    Field::from_schematic_with_limits(s, 4, limits)
                        .unwrap()
                        .eval(0.5, 0.5, 0.5)
                })
            },
        );
    }
    grid_group.finish();
}

criterion_group!(benches, bench_sdf);

fn main() {
    if let Ok(case) = std::env::var("SDF_MEM_CASE") {
        if run_single_case(&case) {
            return;
        }
        eprintln!("Unknown SDF_MEM_CASE: {case}");
        std::process::exit(2);
    }
    benches();
    Criterion::default().configure_from_args().final_summary();
}
