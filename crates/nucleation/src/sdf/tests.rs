use super::*;
use crate::blockpedia::ExtendedColorData;
use crate::building::{BlockPalette, GradientStop, InterpolationSpace};
use crate::BlockState;
use std::sync::Arc;

#[test]
fn primitives_and_bounds_are_exact() {
    let sphere = Field::sphere(5.0).unwrap();
    assert!((sphere.eval(0.0, 0.0, 0.0) + 5.0).abs() < 1e-5);
    assert!((sphere.eval(5.0, 0.0, 0.0)).abs() < 1e-5);
    assert!((sphere.eval(8.0, 0.0, 0.0) - 3.0).abs() < 1e-5);
    assert_eq!(
        sphere.bounds().unwrap(),
        Aabb {
            min: [-5.0, -5.0, -5.0],
            max: [5.0, 5.0, 5.0]
        }
    );

    let b = Field::box_shape([3.0, 4.0, 5.0], 0.5).unwrap();
    assert!(b.eval(0.0, 0.0, 0.0) < 0.0);
    assert!(b.eval(4.0, 0.0, 0.0) > 0.0);

    let pyr = Field::square_pyramid(4.0, 6.0).unwrap();
    assert!(pyr.eval(0.0, 0.0, 0.0) < 0.0);
    assert!(pyr.eval(0.0, 4.0, 0.0) > 0.0);

    let hm = Field::heightmap(10.0, Field::perlin_fbm2(0.05, 7, 3).unwrap().mul_const(4.0).unwrap()).unwrap();
    assert!(hm.eval(0.0, 0.0, 0.0) < 0.0);
    assert!(hm.eval(0.0, 30.0, 0.0) > 0.0);
}

#[test]
fn csg_chamfer_steps_and_polar_repeat_work() {
    let a = Field::sphere(5.0).unwrap();
    let b = Field::box_shape([4.0, 4.0, 4.0], 0.0)
        .unwrap()
        .translate([5.0, 0.0, 0.0])
        .unwrap();

    let smooth = a.smooth_union(&b, 2.0).unwrap();
    let hard = a.union(&b);
    assert!(smooth.eval(2.5, 0.0, 0.0) <= hard.eval(2.5, 0.0, 0.0));

    let chamfer = a.chamfer_union(&b, 2.0).unwrap();
    assert!(chamfer.eval(2.5, 0.0, 0.0) <= hard.eval(2.5, 0.0, 0.0));

    let stepped = a.steps_union(&b, 2.5, 4.0).unwrap();
    assert!(stepped.eval(2.5, 0.0, 0.0).is_finite());

    // Polar repeat of a sphere at +X creates 6 radial copies
    let petal = Field::sphere(1.5).unwrap().translate([6.0, 0.0, 0.0]).unwrap();
    let ring = petal.repeat_polar(6).unwrap();
    assert!(ring.eval(6.0, 0.0, 0.0) < 0.0);
    let ang = std::f32::consts::TAU / 6.0;
    assert!(ring.eval(6.0 * ang.cos(), 0.0, 6.0 * ang.sin()) < 0.0);
}

#[test]
fn infix_expression_supports_gyroid_mandelbulb_and_bound_fields() {
    // Gyroid surface
    let gyroid = Field::expr(
        "sin(x * 0.3) * cos(y * 0.3) + sin(y * 0.3) * cos(z * 0.3) + sin(z * 0.3) * cos(x * 0.3)",
    )
    .unwrap();
    assert!(gyroid.eval(0.0, 0.0, 0.0).abs() < 1e-6);

    // Bounded Mandelbulb loop!
    let bulb_src = r#"
        let z = p;
        let dr = 1.0;
        let r = 0.0;
        for i in 0..8 {
            r = length(z);
            if r > 2.0 { break; }
            let theta = acos(clamp(z.y / r, -1.0, 1.0)) * 8.0;
            let phi = atan2(z.z, z.x) * 8.0;
            let zr = pow(r, 8.0);
            dr = pow(r, 7.0) * 8.0 * dr + 1.0;
            z = vec3(sin(theta) * cos(phi), cos(theta), sin(theta) * sin(phi)) * zr + p;
        }
        0.5 * ln(r) * r / dr
    "#;
    let bulb = Field::expr_with(
        bulb_src,
        &[],
        Some(Aabb::new([-1.5; 3], [1.5; 3]).unwrap()),
        DistanceKind::Estimate,
    )
    .unwrap();
    assert!(bulb.eval(0.0, 0.0, 0.0) <= 0.0 || bulb.eval(0.1, 0.1, 0.1) <= 0.0);
    assert!(bulb.eval(1.4, 1.4, 1.4) > 0.0);

    // Combining bound external Field objects inside an expression + calling them at warped coords!
    let base = Field::sphere(6.0).unwrap();
    let noise = Field::perlin_fbm3(0.1, 42, 3).unwrap();
    let combined = Field::expr_with(
        "s(p - vec3(2.0, 0.0, 0.0)) + 1.5 * n",
        &[("s", base.clone()), ("n", noise.clone())],
        None,
        DistanceKind::Estimate,
    )
    .unwrap();
    let expected = base.eval(1.0, 0.0, 0.0) + 1.5 * noise.eval(3.0, 0.0, 0.0);
    assert!((combined.eval(3.0, 0.0, 0.0) - expected).abs() < 1e-5);
}

#[test]
fn cse_deduplicates_shared_subexpressions_across_graph() {
    let shared_noise = Field::perlin_fbm3(0.08, 99, 4).unwrap();
    let displaced = Field::sphere(8.0)
        .unwrap()
        .displace(&shared_noise, 2.0)
        .unwrap();

    // Compile [displaced, shared_noise] into one graph: shared_noise must only
    // appear once in the compiled instruction stream!
    let graph_both = CompiledGraph::compile(&[displaced.clone(), shared_noise.clone()]);
    let graph_single = CompiledGraph::compile(&[displaced]);
    assert_eq!(
        graph_both.instruction_count(),
        graph_single.instruction_count(),
        "CSE should share the exact same noise instruction between geometry and auxiliary root"
    );
}

#[test]
fn interval_pruning_matches_brute_force_bit_for_bit() {
    let a = Field::sphere(6.0).unwrap().translate([-3.0, 1.0, 0.0]).unwrap();
    let b = Field::box_shape([4.0, 4.0, 4.0], 0.5)
        .unwrap()
        .rotate([15.0, 30.0, 0.0])
        .unwrap()
        .translate([3.0, -1.0, 2.0])
        .unwrap();
    let noise = Field::perlin_fbm3(0.1, 13, 3).unwrap();
    let field = a
        .smooth_union(&b, 2.0)
        .unwrap()
        .subtract(&Field::capped_cylinder(2.0, 10.0).unwrap())
        .displace(&noise, 1.2)
        .unwrap();

    let compiled = field.compile();
    let bounds = auto_bounds(&field).unwrap();

    // Brute-force set of solid voxels
    let mut brute = Vec::new();
    for x in bounds.min[0]..=bounds.max[0] {
        for y in bounds.min[1]..=bounds.max[1] {
            for z in bounds.min[2]..=bounds.max[2] {
                if compiled.eval(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5) <= 0.0 {
                    brute.push((x, y, z));
                }
            }
        }
    }

    // Pipeline with 8x8x8 interval brick pruning + parallel tiles
    let pipe = VoxelPipeline::new(field, Material::solid("minecraft:stone"));
    let schem = pipe.to_schematic(Some(bounds), "pruned").unwrap();
    assert_eq!(
        schem.total_blocks() as usize,
        brute.len(),
        "brick-pruned voxel count must match brute force exactly"
    );
    for (x, y, z) in brute {
        assert!(
            schem.get_block(x, y, z).is_some(),
            "missing solid voxel ({x}, {y}, {z})"
        );
    }
}

#[test]
fn dual_autodiff_normals_match_exact_sphere_and_smooth_union() {
    let s = Field::sphere(10.0).unwrap().translate([3.0, -2.0, 5.0]).unwrap();
    let n = s.normal(13.0, -2.0, 5.0, 0.5).unwrap();
    assert!((n[0] - 1.0).abs() < 1e-5 && n[1].abs() < 1e-5 && n[2].abs() < 1e-5);

    // Custom differentiable expression normal via forward-mode Dual3
    let expr = Field::expr("length(p - vec3(1.0, 2.0, 3.0)) - 5.0").unwrap();
    let en = expr.normal(1.0, 7.0, 3.0, 0.5).unwrap();
    assert!(en[0].abs() < 1e-5 && (en[1] - 1.0).abs() < 1e-5 && en[2].abs() < 1e-5);
}

#[test]
fn multi_material_tags_blend_across_smooth_union_seam() {
    let stone_sphere = Field::sphere(6.0)
        .unwrap()
        .translate([-4.0, 0.0, 0.0])
        .unwrap()
        .tag(1)
        .unwrap();
    let copper_sphere = Field::sphere(6.0)
        .unwrap()
        .translate([4.0, 0.0, 0.0])
        .unwrap()
        .tag(2)
        .unwrap();
    let merged = stone_sphere.smooth_union(&copper_sphere, 4.0).unwrap();

    let compiled = merged.compile();
    assert_eq!(compiled.eval_tagged(-6.0, 0.0, 0.0).material_id, 1);
    assert_eq!(compiled.eval_tagged(6.0, 0.0, 0.0).material_id, 2);
    let seam = compiled.eval_tagged(0.0, 0.0, 0.0);
    assert!(seam.blend_weight > 0.4, "expected strong seam blend weight, got {}", seam.blend_weight);

    let mat = Material::match_tag(
        vec![
            (1, Material::solid("minecraft:stone")),
            (2, Material::solid("minecraft:copper_block")),
        ],
        Material::solid("minecraft:dirt"),
        true,
        42,
    );
    let schem = VoxelPipeline::new(merged, mat)
        .to_schematic(None, "tagged")
        .unwrap();
    assert_eq!(
        schem.get_block(-7, 0, 0).unwrap().get_name(),
        "minecraft:stone"
    );
    assert_eq!(
        schem.get_block(7, 0, 0).unwrap().get_name(),
        "minecraft:copper_block"
    );
}

#[test]
fn layered_materials_slope_depth_fluid_and_scatter_pipeline() {
    // Terrain hill with flat top + steep cliff, sea level fluid, grass cap + flowers
    let hill = Field::ellipsoid([14.0, 10.0, 14.0])
        .unwrap()
        .translate([0.0, 0.0, 0.0])
        .unwrap();
    let moisture = Field::perlin_fbm3(0.08, 7, 3).unwrap();

    let grass_cap = MaterialLayer {
        condition: Condition::depth_below_surface(Some(0), Some(0))
            .and(Condition::slope_range(None, Some(0.35)))
            .and(Condition::y_range(Some(2.0), None)),
        material: Material::solid("minecraft:grass_block"),
    };
    let dirt_sub = MaterialLayer {
        condition: Condition::depth_below_surface(Some(1), Some(2))
            .and(Condition::slope_range(None, Some(0.5))),
        material: Material::solid("minecraft:dirt"),
    };
    let rock_ramp = Material::channel_ramp(
        Channel::Field(moisture),
        -1.0,
        1.0,
        vec![
            BlockState::new("minecraft:deepslate"),
            BlockState::new("minecraft:stone"),
            BlockState::new("minecraft:andesite"),
        ],
        true,
    )
    .unwrap();

    let mat = Material::layered(vec![grass_cap, dirt_sub], Some(rock_ramp));
    let scatter = ScatterRule::new(
        ScatterFace::Top,
        0.5,
        vec![(BlockState::new("minecraft:poppy"), 1.0)],
        123,
    )
    .unwrap()
    .on_block("minecraft:grass_block");

    let pipe = VoxelPipeline::new(hill, mat)
        .with_fluid(FluidLayer::level(1.0, "minecraft:water").unwrap())
        .with_scatter(scatter);

    let bounds = SampleBounds::new([-16, -4, -16], [16, 12, 16]).unwrap();
    let schem = pipe.to_schematic(Some(bounds), "island").unwrap();

    let mut has_grass = false;
    let mut has_water = false;
    let mut has_poppy = false;
    for (_, b) in schem.iter_blocks() {
        match b.get_name() {
            "minecraft:grass_block" => has_grass = true,
            "minecraft:water" => has_water = true,
            "minecraft:poppy" => has_poppy = true,
            _ => {}
        }
    }
    assert!(has_grass, "expected grass cap on flat hill top");
    assert!(has_water, "expected water fluid around hill below y=1");
    assert!(has_poppy, "expected poppy scatter on top of grass blocks");
}

#[test]
fn material_solid_parses_block_state_properties() {
    let source = "minecraft:oak_stairs[facing=north,half=top]";
    let Material::Solid(state) = Material::solid(source) else {
        panic!("expected a solid material");
    };
    assert_eq!(state.get_name(), "minecraft:oak_stairs");
    assert_eq!(state.get_property("facing").unwrap(), "north");
    assert_eq!(state.get_property("half").unwrap(), "top");
    assert_eq!(state.to_string(), source);

    // Plain names stay plain; malformed strings are kept verbatim.
    for plain in [
        "minecraft:stone",
        "minecraft:oak_stairs[facing",
        "[facing=north]",
    ] {
        let Material::Solid(state) = Material::solid(plain) else {
            panic!("expected a solid material");
        };
        assert_eq!(state, BlockState::new(plain));
    }
}

#[test]
fn fluid_layer_parses_block_state_properties() {
    let field = Field::plane([0.0, 1.0, 0.0], 0.0).unwrap();
    let source = "minecraft:water[level=0]";
    for layer in [
        FluidLayer::new(field, source),
        FluidLayer::level(0.0, source).unwrap(),
    ] {
        assert_eq!(layer.block.get_name(), "minecraft:water");
        assert_eq!(layer.block.get_property("level").unwrap(), "0");
        assert_eq!(layer.block.to_string(), source);
    }
}

#[test]
fn pipeline_block_state_properties_survive_schem_roundtrip() {
    let stairs = "minecraft:oak_stairs[facing=north]";
    let water = "minecraft:water[level=0]";
    let ground = Field::plane([0.0, 1.0, 0.0], 0.0).unwrap();
    let pipe = VoxelPipeline::new(ground, Material::solid(stairs))
        .with_fluid(FluidLayer::level(2.0, water).unwrap());
    let bounds = SampleBounds::new([0, -2, 0], [3, 4, 3]).unwrap();
    let schem = pipe.to_schematic(Some(bounds), "states").unwrap();

    let bytes = crate::formats::schematic::to_schematic(&schem).unwrap();
    let reloaded = crate::formats::schematic::from_schematic(&bytes).unwrap();
    for (label, schem) in [("built", &schem), ("reloaded", &reloaded)] {
        let states: std::collections::BTreeSet<String> = schem
            .iter_blocks()
            .filter(|(_, block)| block.get_name() != "minecraft:air")
            .map(|(_, block)| {
                assert!(!block.get_name().contains('['), "{label}: {block}");
                block.to_string()
            })
            .collect();
        assert_eq!(
            states.iter().map(String::as_str).collect::<Vec<_>>(),
            [stairs, water],
            "{label}"
        );
    }
}

#[test]
fn graph_json_roundtrip_preserves_shared_identity_and_expressions() {
    let shared = Field::perlin_fbm3(0.05, 11, 4).unwrap();
    let surf = Field::sphere(10.0)
        .unwrap()
        .displace(&shared, 2.0)
        .unwrap()
        .tag(3)
        .unwrap();
    let expr = Field::expr_with("s + 0.5 * n", &[("s", surf.clone()), ("n", shared.clone())], None, DistanceKind::Estimate).unwrap();

    let graph = FieldGraph::from_roots([
        ("surface".into(), surf.clone()),
        ("noise".into(), shared.clone()),
        ("expr".into(), expr.clone()),
    ])
    .unwrap();

    let json = graph.to_json().unwrap();
    let parsed = FieldGraph::from_json(&json).unwrap();
    let p_surf = parsed.root("surface").unwrap();
    let p_noise = parsed.root("noise").unwrap();
    let p_expr = parsed.root("expr").unwrap();

    assert!((p_surf.eval(3.5, -2.0, 1.25) - surf.eval(3.5, -2.0, 1.25)).abs() < 1e-6);
    assert!((p_noise.eval(3.5, -2.0, 1.25) - shared.eval(3.5, -2.0, 1.25)).abs() < 1e-6);
    assert!((p_expr.eval(3.5, -2.0, 1.25) - expr.eval(3.5, -2.0, 1.25)).abs() < 1e-6);

    // ChannelGradient smoke check
    let palette = Arc::new(BlockPalette::new_concrete());
    let grad = Material::channel_gradient(
        Channel::Slope,
        vec![
            GradientStop {
                position: 0.0,
                color: ExtendedColorData::from_rgb(0, 0, 0),
            },
            GradientStop {
                position: 1.0,
                color: ExtendedColorData::from_rgb(255, 255, 255),
            },
        ],
        0.0,
        1.0,
        palette,
        InterpolationSpace::Oklab,
    )
    .unwrap();
    let s = VoxelPipeline::new(Field::sphere(4.0).unwrap(), grad)
        .to_schematic(None, "grad")
        .unwrap();
    assert!(s.total_blocks() > 0);
}

#[test]
fn expr_stdlib_domain_and_chamfer_builtins_work_with_dual3() {
    let twisted = Field::expr("box(rot_y(p, y * 0.15), vec3(3.0, 6.0, 3.0))").unwrap();
    assert!(twisted.eval(0.0, 0.0, 0.0) < 0.0);
    let n = twisted.normal(3.0, 0.0, 0.0, 0.05).unwrap();
    assert!((n[0] - 1.0).abs() < 0.05, "expected +X normal, got {n:?}");

    let polar = Field::expr("cylinder(repeat_polar(p, 6.0) - vec3(6.0, 0.0, 0.0), 1.5, 4.0)").unwrap();
    assert!(polar.eval(6.0, 0.0, 0.0) < 0.0);
    // 60 degrees rotated around Y should also be inside a repeated pillar
    let ang = std::f32::consts::TAU / 6.0;
    assert!(polar.eval(6.0 * ang.cos(), 0.0, 6.0 * ang.sin()) < 0.0);

    let rep = Field::expr("sphere(repeat(p, vec3(10.0, 0.0, 10.0)), 2.0)").unwrap();
    assert!(rep.eval(0.0, 0.0, 0.0) < 0.0);
    assert!(rep.eval(10.0, 0.0, -20.0) < 0.0);

    let ch = Field::expr("chamfer_min(sphere(p + vec3(2.0, 0.0, 0.0), 3.0), box(p - vec3(2.0, 0.0, 0.0), vec3(2.5, 2.5, 2.5)), 1.0)").unwrap();
    assert!(ch.eval(0.0, 0.0, 0.0) < 0.0);
    assert!(ch.normal(0.0, 2.6, 0.0, 0.05).is_some());
}

#[test]
fn schematic_to_sdf_grid_blends_and_roundtrips_json() {
    let base_schem = VoxelPipeline::new(
        Field::box_shape([3.0, 3.0, 3.0], 0.0).unwrap(),
        Material::solid("minecraft:stone"),
    )
    .to_schematic(None, "cube")
    .unwrap();
    let grid_field = Field::from_schematic(&base_schem, 4).unwrap();
    assert!(grid_field.eval(0.5, 0.5, 0.5) < 0.0, "center must be inside");
    assert!(grid_field.eval(8.0, 0.5, 0.5) > 2.0, "exterior must have positive distance");
    let n = grid_field.normal(3.2, 0.5, 0.5, 0.1).unwrap();
    assert!(n[0] > 0.7, "expected outward +X normal on cube face, got {n:?}");

    // Compose with smooth_union + roundtrip JSON
    let blended = grid_field
        .smooth_union(&Field::sphere(3.0).unwrap().translate([4.0, 0.0, 0.0]).unwrap(), 1.5)
        .unwrap();
    let json = blended.to_json().unwrap();
    let reloaded = Field::from_json(&json).unwrap();
    assert!((blended.eval(2.5, 0.5, 0.5) - reloaded.eval(2.5, 0.5, 0.5)).abs() < 1e-5);
}

#[test]
fn sdf_sample_volume_limit_defaults_raises_and_lowers() {
    assert_eq!(MAX_SDF_SAMPLE_VOLUME, 16_777_216);
    assert_eq!(SdfLimits::default().max_sample_volume, 16_777_216);

    // Default accepts exactly 256^3 = 16,777,216 and rejects 257*256*256.
    assert_eq!(
        checked_sample_volume([0, 0, 0], [255, 255, 255]).unwrap(),
        16_777_216
    );
    let err = checked_sample_volume([0, 0, 0], [256, 255, 255]).unwrap_err();
    assert_eq!(
        err,
        "SDF sampling volume 16842752 exceeds limit 16777216"
    );

    // Raised limit admits a larger volume (e.g. > 22.4M).
    let big_max = [299, 299, 299]; // 27,000,000 samples
    assert!(SampleBounds::new([0, 0, 0], big_max).is_err());
    let raised = SdfLimits::new(32_000_000);
    let big_bounds = SampleBounds::new_with_limits([0, 0, 0], big_max, raised).unwrap();

    // Auto-bounds on a radius-128 sphere has span 259^3 = 17,373,979 > default.
    let big_sphere = Field::sphere(128.0).unwrap();
    let auto_err = auto_bounds(&big_sphere).unwrap_err();
    assert_eq!(
        auto_err,
        "SDF sampling volume 17373979 exceeds limit 16777216"
    );
    assert!(auto_bounds_with_limits(&big_sphere, raised).is_ok());

    // Pipeline with small geometry inside huge bounds: rejected by default, admitted when raised.
    let tiny = Field::sphere(2.0).unwrap().translate([5.0, 5.0, 5.0]).unwrap();
    let pipe = VoxelPipeline::new(tiny.clone(), Material::solid("minecraft:stone"));
    assert_eq!(
        pipe.to_schematic(Some(big_bounds), "default_reject").unwrap_err(),
        "SDF sampling volume 27000000 exceeds limit 16777216"
    );
    let schem = pipe
        .to_schematic_with_limits(Some(big_bounds), "raised_ok", raised)
        .unwrap();
    assert!(schem.total_blocks() > 0);

    let mut target = crate::UniversalSchematic::new("apply".to_string());
    assert!(pipe.apply_to_schematic(&mut target, Some(big_bounds)).is_err());
    pipe.apply_to_schematic_with_limits(&mut target, Some(big_bounds), raised)
        .unwrap();
    assert_eq!(target.total_blocks(), schem.total_blocks());

    // Lowered limit rejects smaller volumes with exact active limit in error message.
    let low = SdfLimits::new(500);
    let low_err = checked_sample_volume_with_limit([0, 0, 0], [9, 9, 9], 500).unwrap_err();
    assert_eq!(low_err, "SDF sampling volume 1000 exceeds limit 500");

    let small_bounds = SampleBounds::new([0, 0, 0], [9, 9, 9]).unwrap();
    let pipe_low_err = pipe
        .to_schematic_with_limits(Some(small_bounds), "low", low)
        .unwrap_err();
    assert_eq!(pipe_low_err, "SDF sampling volume 1000 exceeds limit 500");

    let mut target2 = crate::UniversalSchematic::new("apply_low".to_string());
    let apply_low_err = pipe
        .apply_to_schematic_with_limits(&mut target2, Some(small_bounds), low)
        .unwrap_err();
    assert_eq!(apply_low_err, "SDF sampling volume 1000 exceeds limit 500");

    // SdfShape respects raised and lowered limits.
    assert!(crate::building::SdfShape::new(big_sphere.clone()).is_none());
    assert!(crate::building::SdfShape::new_with_limits(big_sphere, raised).is_some());
    assert!(crate::building::SdfShape::with_bounds_and_limits(
        tiny.clone(),
        (0, 0, 0),
        (9, 9, 9),
        low,
    )
    .is_none());
    assert!(crate::building::SdfShape::with_bounds_and_limits(
        tiny,
        (0, 0, 0),
        (299, 299, 299),
        raised,
    )
    .is_some());

    // Field::from_schematic_with_limits honours lowered and raised limits.
    let cube = VoxelPipeline::new(
        Field::box_shape([3.0, 3.0, 3.0], 0.0).unwrap(),
        Material::solid("minecraft:stone"),
    )
    .to_schematic(None, "cube")
    .unwrap();
    // 6x6x6 cube + pad 2 on each side => 10x10x10 = 1000 cells.
    let grid_low_err = Field::from_schematic_with_limits(&cube, 2, SdfLimits::new(500)).unwrap_err();
    assert_eq!(
        grid_low_err.to_string(),
        "field budget exceeded: schematic SDF grid volume 1000 exceeds limit 500"
    );
    assert!(Field::from_schematic_with_limits(&cube, 2, SdfLimits::new(1000)).is_ok());
}

#[cfg(feature = "voxelize")]
#[test]
fn mesh_sdf_grid_honours_custom_limits() {
    let obj = crate::voxelize::test_meshes::sphere_5k();
    let err = Field::from_obj_str_with_limits(&obj, 10, 2, SdfLimits::new(500)).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("mesh SDF grid volume") && msg.contains("exceeds limit 500"),
        "unexpected error: {msg}"
    );
    assert!(Field::from_obj_str_with_limits(&obj, 10, 2, SdfLimits::new(100_000)).is_ok());
}

/// Brute-force, unpruned, single-point reference implementation of `VoxelPipeline`
/// used to assert bit-for-bit identical output (every block position, block state,
/// total block count, and dimensions) against the optimized pipeline.
fn naive_reference_apply(
    pipeline: &VoxelPipeline,
    schematic: &mut crate::UniversalSchematic,
    bounds: SampleBounds,
) {
    use super::material::{eval_condition, eval_material, ChannelRegistry};
    use super::noise::hash01_3;

    let mut reg = ChannelRegistry::default();
    reg.scan_material(&pipeline.material);
    for rule in &pipeline.scatter {
        reg.scan_condition(&rule.condition);
        reg.needs_exposed = true;
    }
    let mut fluid_root_indices = Vec::with_capacity(pipeline.fluids.len());
    for fluid in &pipeline.fluids {
        let aux_idx = reg.register_field(&fluid.field);
        fluid_root_indices.push(1 + aux_idx);
    }

    let mut all_roots = Vec::with_capacity(1 + reg.aux_fields.len());
    all_roots.push(pipeline.geometry.clone());
    all_roots.extend(reg.aux_fields.iter().cloned());

    let graph = CompiledGraph::compile(&all_roots);
    if graph.has_tags() {
        reg.needs_tags = true;
    }
    let geom = CompiledField::compile(&pipeline.geometry);

    let (x0, y0, z0) = (bounds.min[0], bounds.min[1], bounds.min[2]);
    let (x1, y1, z1) = (bounds.max[0], bounds.max[1], bounds.max[2]);
    schematic.ensure_bounds((x0, y0, z0), (x1, y1, z1));

    let height = (y1 - y0 + 1) as usize;
    let aux_len = reg.aux_fields.len();
    let mut all_vals = vec![0.0f32; 1 + aux_len];
    let mut aux_vals = vec![0.0f32; aux_len];
    let mut primary_blocks: Vec<(i32, i32, i32, BlockState)> = Vec::new();
    let mut scatter_blocks: Vec<(i32, i32, i32, BlockState)> = Vec::new();

    for x in x0..=x1 {
        let fx = x as f32 + 0.5;
        for z in z0..=z1 {
            let fz = z as f32 + 0.5;

            let mut col_depth = vec![0i32; height];
            if reg.needs_depth {
                let mut depth = 0i32;
                for y in (y0..=y1).rev() {
                    if geom.eval(fx, y as f32 + 0.5, fz) <= 0.0 {
                        col_depth[(y - y0) as usize] = depth;
                        depth += 1;
                    } else {
                        col_depth[(y - y0) as usize] = 0;
                        depth = 0;
                    }
                }
            }

            for y in y0..=y1 {
                let fy = y as f32 + 0.5;
                let (sample, aux_slice): (TaggedSample, &[f32]) = if reg.needs_tags {
                    let s = graph.eval_primary_tagged_and_aux(fx, fy, fz, &mut aux_vals);
                    (s, &aux_vals)
                } else {
                    graph.eval_all_f32(fx, fy, fz, &mut all_vals);
                    (TaggedSample::plain(all_vals[0]), &all_vals[1..])
                };

                if sample.distance > 0.0 {
                    for (i, fluid) in pipeline.fluids.iter().enumerate() {
                        let aux_idx = fluid_root_indices[i] - 1;
                        if aux_slice[aux_idx] <= 0.0 {
                            primary_blocks.push((x, y, z, fluid.block.clone()));
                            break;
                        }
                    }
                    continue;
                }

                let normal = if reg.needs_normal {
                    geom.normal(fx, fy, fz, 0.5).unwrap_or([0.0, 1.0, 0.0])
                } else {
                    [0.0, 1.0, 0.0]
                };
                let curvature = if reg.needs_curvature {
                    geom.curvature(fx, fy, fz, 1.0)
                } else {
                    0.0
                };
                let exposed_faces = if reg.needs_exposed {
                    let mut mask = 0u8;
                    if geom.eval(fx, fy + 1.0, fz) > 0.0 {
                        mask |= face_mask::TOP;
                    }
                    if geom.eval(fx, fy - 1.0, fz) > 0.0 {
                        mask |= face_mask::BOTTOM;
                    }
                    if geom.eval(fx, fy, fz - 1.0) > 0.0 {
                        mask |= face_mask::NORTH;
                    }
                    if geom.eval(fx, fy, fz + 1.0) > 0.0 {
                        mask |= face_mask::SOUTH;
                    }
                    if geom.eval(fx + 1.0, fy, fz) > 0.0 {
                        mask |= face_mask::EAST;
                    }
                    if geom.eval(fx - 1.0, fy, fz) > 0.0 {
                        mask |= face_mask::WEST;
                    }
                    mask
                } else {
                    0
                };
                let depth_below_surface = if reg.needs_depth {
                    col_depth[(y - y0) as usize]
                } else {
                    0
                };

                let ctx = VoxelContext {
                    x,
                    y,
                    z,
                    distance: sample.distance,
                    normal,
                    curvature,
                    depth_below_surface,
                    exposed_faces,
                    material_id: sample.material_id,
                    blend_material_id: sample.blend_material_id,
                    blend_weight: sample.blend_weight,
                    aux_fields: aux_slice,
                };

                let placed = eval_material(&pipeline.material, &ctx, &reg);
                if let Some(ref block) = placed {
                    primary_blocks.push((x, y, z, block.clone()));
                }

                if !pipeline.scatter.is_empty() && exposed_faces != 0 {
                    for rule in &pipeline.scatter {
                        if (exposed_faces & rule.face.mask()) == 0 || rule.density <= 0.0 {
                            continue;
                        }
                        if let Some(ref on) = rule.on_block {
                            match &placed {
                                Some(b) if b.get_name().starts_with(on.as_str()) => {}
                                _ => continue,
                            }
                        }
                        if !eval_condition(&rule.condition, &ctx, &reg) {
                            continue;
                        }
                        if hash01_3(x, y, z, rule.seed) < rule.density {
                            let block = rule.pick_block(x, y, z).clone();
                            let dir = rule.face.offset();
                            let h = rule.pick_height(x, y, z);
                            for step in 1..=h as i32 {
                                let Some(sx) = x.checked_add(dir[0] * step) else {
                                    break;
                                };
                                let Some(sy) = y.checked_add(dir[1] * step) else {
                                    break;
                                };
                                let Some(sz) = z.checked_add(dir[2] * step) else {
                                    break;
                                };
                                if step > 1
                                    && geom.eval(
                                        sx as f32 + 0.5,
                                        sy as f32 + 0.5,
                                        sz as f32 + 0.5,
                                    ) <= 0.0
                                {
                                    break;
                                }
                                scatter_blocks.push((sx, sy, sz, block.clone()));
                            }
                            break;
                        }
                    }
                }
            }
        }
    }

    for (x, y, z, block) in &primary_blocks {
        if pipeline.fill_mode.allows(schematic.get_block(*x, *y, *z)) {
            schematic.set_block(*x, *y, *z, block);
        }
    }
    for (x, y, z, block) in &scatter_blocks {
        let existing = schematic.get_block(*x, *y, *z);
        let is_air = existing.is_none_or(|b| crate::universal_schematic::is_air(b.get_name()));
        if is_air {
            schematic.set_block(*x, *y, *z, block);
        }
    }
}

fn assert_schematics_identical(
    label: &str,
    expected: &crate::UniversalSchematic,
    actual: &crate::UniversalSchematic,
    bounds: SampleBounds,
) {
    assert_eq!(
        actual.total_blocks(),
        expected.total_blocks(),
        "[{label}] total_blocks mismatch"
    );
    assert_eq!(
        actual.get_dimensions(),
        expected.get_dimensions(),
        "[{label}] dimensions mismatch"
    );
    assert_eq!(
        actual.get_content_bounds(),
        expected.get_content_bounds(),
        "[{label}] content_bounds mismatch"
    );
    // Check every voxel inside bounds (plus 2-voxel margin for scatter).
    for x in (bounds.min[0] - 2)..=(bounds.max[0] + 2) {
        for y in (bounds.min[1] - 2)..=(bounds.max[1] + 2) {
            for z in (bounds.min[2] - 2)..=(bounds.max[2] + 2) {
                assert_eq!(
                    actual.get_block(x, y, z),
                    expected.get_block(x, y, z),
                    "[{label}] block mismatch at ({x}, {y}, {z})"
                );
            }
        }
    }
}

#[test]
fn optimized_pipeline_matches_naive_reference_across_fields_and_materials() {
    use crate::building::FillMode;

    // 1. Smooth union of sphere + rotated rounded box, solid material
    let s = Field::sphere(10.0).unwrap();
    let bx = Field::box_shape([7.0, 6.0, 8.0], 1.0)
        .unwrap()
        .rotate([15.0, 25.0, 0.0])
        .unwrap()
        .translate([7.0, 2.0, -1.0])
        .unwrap();
    let smooth = s.smooth_union(&bx, 3.0).unwrap();
    let bounds = auto_bounds(&smooth).unwrap();
    let pipe = VoxelPipeline::new(smooth.clone(), Material::solid("minecraft:stone"));
    let mut ref_schem = crate::UniversalSchematic::new("ref".to_string());
    naive_reference_apply(&pipe, &mut ref_schem, bounds);
    let opt_schem = pipe.to_schematic(Some(bounds), "opt").unwrap();
    assert_schematics_identical("smooth_union_solid", &ref_schem, &opt_schem, bounds);

    // 2. Anisotropic ellipsoid + round + subtract (verifies ellipsoid interval soundness)
    let ell = Field::ellipsoid([3.0, 6.0, 11.0])
        .unwrap()
        .round(1.5)
        .unwrap()
        .subtract(&Field::sphere(4.5).unwrap().translate([0.0, 2.0, 3.0]).unwrap());
    let ell_bounds = SampleBounds::new([-12, -12, -16], [12, 12, 16]).unwrap();
    let ell_pipe = VoxelPipeline::new(ell, Material::solid("minecraft:granite"));
    let mut ref_ell = crate::UniversalSchematic::new("ref".to_string());
    naive_reference_apply(&ell_pipe, &mut ref_ell, ell_bounds);
    let opt_ell = ell_pipe.to_schematic(Some(ell_bounds), "opt").unwrap();
    assert_schematics_identical("ellipsoid_subtract", &ref_ell, &opt_ell, ell_bounds);

    // 3. Noise-displaced field (Perlin FBM + ridged + Worley) with solid + layered gradient + fluids + scatter
    let perlin = Field::perlin_fbm3(0.09, 42, 3).unwrap();
    let noisy = smooth.displace(&perlin, 1.8).unwrap();
    let noisy_bounds = auto_bounds(&noisy).unwrap();

    let grass = MaterialLayer {
        condition: Condition::depth_below_surface(Some(0), Some(0))
            .and(Condition::slope_range(None, Some(0.45))),
        material: Material::solid("minecraft:grass_block"),
    };
    let dirt = MaterialLayer {
        condition: Condition::depth_below_surface(Some(1), Some(2))
            .and(Condition::slope_range(None, Some(0.6))),
        material: Material::solid("minecraft:dirt"),
    };
    let curv_layer = MaterialLayer {
        condition: Condition::curvature_range(Some(0.3), None)
            .and(Condition::exposed_face(face_mask::ANY, false)),
        material: Material::solid("minecraft:cobblestone"),
    };
    let palette = Arc::new(BlockPalette::new_concrete().dithered());
    let grad = Material::channel_gradient(
        Channel::WorldY,
        vec![
            GradientStop {
                position: 0.0,
                color: ExtendedColorData::from_rgb(40, 50, 70),
            },
            GradientStop {
                position: 1.0,
                color: ExtendedColorData::from_rgb(230, 220, 200),
            },
        ],
        -12.0,
        12.0,
        palette,
        InterpolationSpace::Oklab,
    )
    .unwrap();
    let layered = Material::layered(vec![grass, dirt, curv_layer], Some(grad));
    let scatter = ScatterRule::new(
        ScatterFace::Top,
        0.35,
        vec![
            (BlockState::new("minecraft:poppy"), 1.0),
            (BlockState::new("minecraft:dandelion"), 1.0),
        ],
        77,
    )
    .unwrap()
    .on_block("minecraft:grass_block")
    .with_height_range(1, 2)
    .unwrap();

    let noisy_pipe = VoxelPipeline::new(noisy.clone(), layered)
        .with_fluid(FluidLayer::level(-2.0, "minecraft:water").unwrap())
        .with_scatter(scatter);
    let mut ref_noisy = crate::UniversalSchematic::new("ref".to_string());
    naive_reference_apply(&noisy_pipe, &mut ref_noisy, noisy_bounds);
    let opt_noisy = noisy_pipe.to_schematic(Some(noisy_bounds), "opt").unwrap();
    assert_schematics_identical("noisy_layered_fluid_scatter", &ref_noisy, &opt_noisy, noisy_bounds);

    // 4. Multi-material CSG tags with seam blending + dithered channel ramp + weighted
    let tag_a = Field::sphere(8.0)
        .unwrap()
        .translate([-4.0, 0.0, 0.0])
        .unwrap()
        .tag(1)
        .unwrap();
    let tag_b = Field::box_shape([6.0, 6.0, 6.0], 0.5)
        .unwrap()
        .translate([4.0, 0.0, 0.0])
        .unwrap()
        .tag(2)
        .unwrap();
    let tagged = tag_a.smooth_union(&tag_b, 3.5).unwrap();
    let tagged_bounds = auto_bounds(&tagged).unwrap();
    let ramp = Material::channel_ramp(
        Channel::Distance,
        -8.0,
        0.0,
        vec![
            BlockState::new("minecraft:deepslate"),
            BlockState::new("minecraft:stone"),
            BlockState::new("minecraft:andesite"),
        ],
        true,
    )
    .unwrap();
    let weighted = Material::weighted(
        vec![
            (BlockState::new("minecraft:copper_block"), 2.0),
            (BlockState::new("minecraft:oxidized_copper"), 1.0),
        ],
        19,
    )
    .unwrap();
    let tag_mat = Material::match_tag(
        vec![(1, ramp), (2, weighted)],
        Material::solid("minecraft:dirt"),
        true,
        55,
    );
    let tag_pipe = VoxelPipeline::new(tagged, tag_mat);
    let mut ref_tag = crate::UniversalSchematic::new("ref".to_string());
    naive_reference_apply(&tag_pipe, &mut ref_tag, tagged_bounds);
    let opt_tag = tag_pipe.to_schematic(Some(tagged_bounds), "opt").unwrap();
    assert_schematics_identical("tagged_ramp_weighted", &ref_tag, &opt_tag, tagged_bounds);

    // 5. Shaded + Spotlight + Auxiliary Field channel + Skip + FillModes on pre-populated schematic
    let aux_noise = Field::value_fbm3(0.12, 5, 2).unwrap();
    let shaded = Material::shaded(
        [200, 180, 160],
        [0.4, 0.8, 0.4],
        0.2,
        Arc::new(BlockPalette::new_terracotta()),
    )
    .unwrap();
    let aux_layer = MaterialLayer {
        condition: Condition::field_range(aux_noise, Some(0.15), None),
        material: shaded,
    };
    let skip_layer = MaterialLayer {
        condition: Condition::y_range(None, Some(-5.0)),
        material: Material::skip(),
    };
    let mat_fill = Material::layered(vec![skip_layer, aux_layer], Some(Material::solid("minecraft:bricks")));

    let prefill_field = Field::box_shape([6.0, 6.0, 6.0], 0.0).unwrap();
    let base_prefill = VoxelPipeline::new(prefill_field, Material::solid("minecraft:oak_planks"))
        .to_schematic(Some(SampleBounds::new([-10, -10, -10], [10, 10, 10]).unwrap()), "base")
        .unwrap();

    for (mode_name, fill_mode) in [
        ("replace", FillMode::Replace),
        ("keep_existing", FillMode::KeepExisting),
        (
            "replace_only",
            FillMode::ReplaceOnly(vec!["minecraft:oak_planks".to_string()]),
        ),
    ] {
        let sphere_pipe = VoxelPipeline::new(Field::sphere(8.0).unwrap(), mat_fill.clone())
            .with_fill_mode(fill_mode);
        let b = SampleBounds::new([-10, -10, -10], [10, 10, 10]).unwrap();
        let mut ref_s = base_prefill.clone();
        naive_reference_apply(&sphere_pipe, &mut ref_s, b);
        let mut opt_s = base_prefill.clone();
        sphere_pipe.apply_to_schematic(&mut opt_s, Some(b)).unwrap();
        assert_schematics_identical(&format!("fill_mode_{mode_name}"), &ref_s, &opt_s, b);
    }

    // 6. Field::from_schematic grid composed with smooth_union
    let grid_field = Field::from_schematic(&base_prefill, 4)
        .unwrap()
        .smooth_union(&Field::sphere(5.0).unwrap().translate([6.0, 0.0, 0.0]).unwrap(), 2.0)
        .unwrap();
    let grid_bounds = auto_bounds(&grid_field).unwrap();
    let grid_pipe = VoxelPipeline::new(grid_field, Material::solid("minecraft:quartz_block"));
    let mut ref_grid = crate::UniversalSchematic::new("ref".to_string());
    naive_reference_apply(&grid_pipe, &mut ref_grid, grid_bounds);
    let opt_grid = grid_pipe.to_schematic(Some(grid_bounds), "opt").unwrap();
    assert_schematics_identical("grid_smooth_union", &ref_grid, &opt_grid, grid_bounds);

    // 7. Chunked storage path (> 16,777,216 bounds volume) matches naive on active sub-box!
    // Bounds [0..=299, 0..=299, 0..=299] (27M -> Storage::Chunked), shape sits in [0..=40]^3
    // crossing multiple 16^3 chunk boundaries (including completely interior 16^3 chunks!).
    let big_shape = Field::sphere(20.0)
        .unwrap()
        .translate([24.0, 24.0, 24.0])
        .unwrap()
        .smooth_union(
            &Field::box_shape([12.0, 12.0, 12.0], 0.0)
                .unwrap()
                .translate([40.0, 24.0, 24.0])
                .unwrap(),
            3.0,
        )
        .unwrap();
    let chunked_limits = SdfLimits::new(32_000_000);
    let chunked_bounds =
        SampleBounds::new_with_limits([0, 0, 0], [299, 299, 299], chunked_limits).unwrap();
    let tight_bounds = SampleBounds::new([0, 0, 0], [60, 50, 50]).unwrap();

    for (mat_label, mat) in [
        ("chunked_solid", Material::solid("minecraft:stone")),
        (
            "chunked_y_ramp",
            Material::channel_ramp(
                Channel::WorldY,
                0.0,
                50.0,
                vec![
                    BlockState::new("minecraft:deepslate"),
                    BlockState::new("minecraft:stone"),
                    BlockState::new("minecraft:andesite"),
                ],
                true,
            )
            .unwrap(),
        ),
        (
            "chunked_layered",
            Material::layered(
                vec![MaterialLayer {
                    condition: Condition::depth_below_surface(Some(0), Some(1))
                        .and(Condition::slope_range(None, Some(0.5))),
                    material: Material::solid("minecraft:grass_block"),
                }],
                Some(Material::solid("minecraft:stone")),
            ),
        ),
    ] {
        let p = VoxelPipeline::new(big_shape.clone(), mat);
        let mut ref_tight = crate::UniversalSchematic::new("ref".to_string());
        naive_reference_apply(&p, &mut ref_tight, tight_bounds);
        let opt_chunked = p
            .to_schematic_with_limits(Some(chunked_bounds), "opt_chunked", chunked_limits)
            .unwrap();
        assert_eq!(
            opt_chunked.total_blocks(),
            ref_tight.total_blocks(),
            "[{mat_label}] chunked total_blocks mismatch"
        );
        assert_eq!(
            opt_chunked.get_content_bounds(),
            ref_tight.get_content_bounds(),
            "[{mat_label}] chunked content_bounds mismatch"
        );
        for x in 0..=60 {
            for y in 0..=50 {
                for z in 0..=50 {
                    assert_eq!(
                        opt_chunked.get_block(x, y, z),
                        ref_tight.get_block(x, y, z),
                        "[{mat_label}] chunked mismatch at ({x}, {y}, {z})"
                    );
                }
            }
        }
    }
}

#[test]
fn voxel_distance_grid_parallel_edt_matches_exact_euclidean() {
    // 40×36×34 = 48,960 cells (> EDT_PARALLEL_THRESHOLD = 32,768), exercising the
    // parallel cache-tiled X/Z/Y EDT path and verifying exact signed distances.
    let dims = [40usize, 36, 34];
    let [nx, ny, nz] = dims;
    let total = nx * ny * nz;
    let mut mask = vec![false; total];
    // Place an off-center box [12..=24] × [10..=22] × [9..=20] inside the grid.
    for y in 10..=22 {
        for z in 9..=20 {
            for x in 12..=24 {
                mask[x + nx * (z + nz * y)] = true;
            }
        }
    }
    let grid = VoxelDistanceGrid::from_solid_mask([0.0, 0.0, 0.0], 1.0, dims, &mask);
    assert_eq!(grid.values.len(), total);

    // Check exact signed distances at key points:
    // 1. Center of box (18, 16, 14): nearest air is at z=8 or z=21 (dist 6.0) or y=9/23 (dist 7) -> 6.0 - 0.5 = 5.5 -> -5.5
    let center = grid.values[18 + nx * (14 + nz * 16)];
    assert!(
        (center - (-5.5)).abs() < 1e-5,
        "expected center=-5.5, got {center}"
    );
    // 2. Just inside face (12, 16, 14): nearest air at x=11 (dist 1.0) -> -(1.0 - 0.5) = -0.5
    let face_in = grid.values[12 + nx * (14 + nz * 16)];
    assert!(
        (face_in - (-0.5)).abs() < 1e-5,
        "expected face_in=-0.5, got {face_in}"
    );
    // 3. Just outside face (11, 16, 14): nearest solid at x=12 (dist 1.0) -> (1.0 - 0.5) = +0.5
    let face_out = grid.values[11 + nx * (14 + nz * 16)];
    assert!(
        (face_out - 0.5).abs() < 1e-5,
        "expected face_out=0.5, got {face_out}"
    );
    // 4. Exterior diagonal corner (9, 7, 6): nearest solid (12, 10, 9), sq = 9+9+9 = 27 -> sqrt(27) - 0.5
    let diag_out = grid.values[9 + nx * (6 + nz * 7)];
    let expected_diag = (27.0f32.sqrt() - 0.5).max(0.05);
    assert!(
        (diag_out - expected_diag).abs() < 1e-5,
        "expected diag_out={expected_diag}, got {diag_out}"
    );
}

/// A deterministic random field over roughly [-40, 40]³ mixing every kind of
/// combining op, transform and leaf that graph specialization has to respect.
fn random_field(rng: &mut impl FnMut(u32) -> u32, depth: u32) -> Field {
    use crate::sdf::Axis;
    let size = |rng: &mut dyn FnMut(u32) -> u32| 2.0 + rng(120) as f32 * 0.1;
    if depth == 0 {
        let (a, b, c) = (size(rng), size(rng), size(rng));
        let leaf = match rng(19) {
            0 => Field::box_shape([a, b, c], 0.5),
            1 => Field::ellipsoid([a, b, c]),
            2 => Field::torus(a + b, b * 0.5),
            3 => Field::capped_torus(a + b, b * 0.5, 1.0),
            4 => Field::link(a, a * 0.3, b),
            5 => Field::capsule([-a, 0.0, b], [a, c, 0.0], 2.0),
            6 => Field::round_cone([0.0, -b, 0.0], [0.0, b, 0.0], 2.0, 1.0),
            7 => Field::solid_angle(a, 1.0),
            8 => Field::cut_sphere(a, a * 0.3),
            9 => Field::cut_hollow_sphere(a, a * 0.3, 0.7),
            10 => Field::capped_cylinder(a, b),
            11 => Field::capped_cone(a, b, c),
            12 => Field::plane([0.0, 1.0, 0.0], a),
            13 => Field::octahedron(a),
            14 => Field::hex_prism(a, b),
            15 => Field::super_prism([a, b, c], 1.5),
            16 => Field::box_frame([a, b, c], 0.8),
            17 => Field::square_pyramid(a, b),
            _ => Field::sphere(a),
        }
        .unwrap();
        let mut at = || rng(60) as f32 - 30.0;
        return leaf.translate([at(), at(), at()]).unwrap();
    }
    let a = random_field(rng, depth - 1);
    let op = rng(24);
    if op < 16 {
        let b = random_field(rng, depth - 1);
        return match op {
            0..=5 => a.union(&b),
            6 => Field::union_all(vec![a, b, random_field(rng, depth - 1)]).unwrap(),
            7 => a.intersect(&b),
            8 | 9 => a.subtract(&b),
            10 => a.xor(&b),
            11 => a.smooth_union(&b, 3.0).unwrap(),
            12 => a.smooth_subtract(&b, 3.0).unwrap(),
            13 => a.smooth_intersect(&b, 3.0).unwrap(),
            14 => a.chamfer_union(&b, 2.0).unwrap(),
            _ => a.steps_union(&b, 3.0, 3.0).unwrap(),
        };
    }
    match op {
        16 => a.rotate([20.0, 50.0, 10.0]).unwrap(),
        17 => a.scale_xyz([1.5, 0.7, 1.0]).unwrap(),
        18 => a.mirror(Axis::X),
        19 => a.repeat_infinite([37.0, 41.0, 43.0]).unwrap(),
        20 => a.repeat_points(vec![[0.0; 3], [15.0, 3.0, -9.0], [-20.0, 0.0, 12.0]]).unwrap(),
        21 => a.displace_noise(2.0, 0.1, rng(100) as i32, 2).unwrap(),
        22 => a.tag(1 + rng(5) as u16).unwrap(),
        _ => a.shell(1.0).unwrap().round(0.5).unwrap(),
    }
}

#[test]
fn specialized_graphs_evaluate_exactly_like_the_whole() {
    use crate::sdf::compile::{CompiledGraph, TaggedSample};
    use crate::sdf::interval::Interval3;
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut rng = move |n: u32| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        ((state >> 32) as u32) % n
    };
    let (mut specialized, mut smaller) = (0, 0);
    for case in 0..200 {
        let depth = 2 + case % 3;
        let roots = [random_field(&mut rng, depth), random_field(&mut rng, 1)];
        let whole = CompiledGraph::compile(&roots);
        for _ in 0..12 {
            let [x0, y0, z0] = [(); 3].map(|_| rng(80) as i32 - 40);
            let min = [x0, y0, z0].map(|v| v as f32 + 0.5);
            let Some(part) = whole.specialized(Interval3::from_box(min, min.map(|v| v + 7.0))) else {
                continue;
            };
            specialized += 1;
            smaller += (part.instruction_count() < whole.instruction_count()) as u32;
            for step in 0..16 {
                let (y, z) = (min[1] + (step % 4) as f32 * 2.0, min[2] + (step / 4) as f32 * 2.0);
                let eval = |graph: &CompiledGraph| {
                    let mut row = [0.0f32; 16];
                    let mut tagged = [TaggedSample::plain(0.0); 8];
                    let mut aux = [0.0f32; 8];
                    graph.eval_row_x_f32(x0, 8, y, z, false, &mut row);
                    graph.eval_row_x_tagged(x0, 8, y, z, &mut tagged, &mut aux);
                    // `+ 0.0` folds the two zeros together.
                    let samples = tagged.map(|s| {
                        (s.distance + 0.0, s.material_id, s.blend_material_id, s.blend_weight)
                    });
                    format!("{:?} {samples:?} {aux:?}", row.map(|v| v + 0.0))
                };
                assert_eq!(eval(&part), eval(&whole), "case {case} at {x0} {y} {z}");
                let mut signs = [0.0f32; 16];
                let mut exact = [0.0f32; 16];
                part.eval_row_x_f32(x0, 8, y, z, true, &mut signs);
                whole.eval_row_x_f32(x0, 8, y, z, false, &mut exact);
                for k in 0..8 {
                    assert_eq!(signs[2 * k] <= 0.0, exact[2 * k] <= 0.0, "case {case} sign");
                    assert_eq!(signs[2 * k + 1], exact[2 * k + 1], "case {case} second root");
                }
            }
        }
    }
    assert!(specialized > 500 && smaller > 500, "{specialized} {smaller}");
}
