//! What downstream door timers can rely on after a schematic round trip.

use nucleation::block_entity::BlockEntity;
use nucleation::block_position::BlockPosition;
use nucleation::formats::{limits::DecodeLimits, manager::get_manager, structure_nbt, world};
use nucleation::{BlockState, Entity, NbtValue as V, SchematicProvenance, UniversalSchematic};
use std::collections::HashMap;

const FORMATS: [(&str, Option<&str>); 4] = [
    ("litematic", None),
    ("schem", Some("v2")),
    ("schem", Some("v3")),
    ("nbt", None),
];

fn round_trip(s: &UniversalSchematic, ext: &str, version: Option<&str>) -> UniversalSchematic {
    let manager = get_manager();
    let bytes = manager
        .lock()
        .unwrap()
        .write_auto(&format!("door.{ext}"), s, version)
        .unwrap();
    let (format, loaded) = manager
        .lock()
        .unwrap()
        .read_bounded_with_format(&bytes, &DecodeLimits::default())
        .unwrap();
    assert_eq!(
        format,
        match ext {
            "nbt" => "structure_nbt",
            "schem" => "schematic",
            _ => ext,
        }
    );
    loaded
}

fn xyz(x: f64, y: f64, z: f64) -> V {
    V::List(vec![V::Double(x), V::Double(y), V::Double(z)])
}

fn riders(x: f64, y: f64, z: f64) -> V {
    let baby = V::Compound(HashMap::from([
        ("id".into(), V::String("minecraft:zombie".into())),
        ("Pos".into(), xyz(x + 0.25, y + 1.5, z + 0.75)),
        ("IsBaby".into(), V::Byte(1)),
    ]));
    V::List(vec![V::Compound(HashMap::from([
        ("id".into(), V::String("minecraft:chicken".into())),
        ("EggLayTime".into(), V::Int(314)),
        ("Pos".into(), xyz(x + 0.25, y + 1.25, z + 0.75)),
        ("Motion".into(), xyz(-0.125, 0.0, 0.5)),
        ("Passengers".into(), V::List(vec![baby])),
    ]))])
}

#[test]
fn cropped_world_preserves_rules_inventory_and_nested_passengers() {
    let mut s = UniversalSchematic::new("riders".into());
    s.set_block_str(
        -5,
        9,
        -11,
        "minecraft:comparator[facing=west,mode=compare,powered=true]",
    );
    s.set_block(-4, 11, -9, &BlockState::new("minecraft:glass"));
    let mut comparator = BlockEntity::new("minecraft:comparator".into(), (-5, 9, -11));
    comparator
        .nbt_mut()
        .insert("OutputSignal".into(), nucleation::nbt::NbtValue::Int(9));
    s.set_block_entity(
        BlockPosition {
            x: -5,
            y: 9,
            z: -11,
        },
        comparator,
    );
    let mut cart = Entity::new("minecraft:minecart".into(), (-4.75, 10.0, -10.25));
    cart.nbt.insert("Motion".into(), xyz(0.0, f64::NAN, -0.125));
    cart.nbt
        .insert("UUID".into(), V::IntArray(vec![1, 2, -3, 4]));
    cart.nbt
        .insert("Passengers".into(), riders(-5.0, 9.0, -11.0));
    s.add_entity(cart);
    let options = world::WorldExportOptions {
        data_version: 3700,
        ..Default::default()
    };
    let zip = world::to_world_zip(&s, Some(options)).unwrap();
    let mut crop = world::from_world_zip_bounded(&zip, -5, 9, -11, -4, 11, -9).unwrap();
    assert_eq!(crop.simulation_origin(), Some((-5, 9, -11)));
    assert_eq!(crop.metadata.source_data_version, Some(3700));
    crop.metadata.source_fixed_day_time = Some(18_000);
    crop.metadata.source_enabled_features = vec!["minecraft:minecart_improvements".into()];
    for (ext, version) in FORMATS {
        let decoded = round_trip(&crop, ext, version);
        let limits = DecodeLimits {
            max_entities: 2,
            ..DecodeLimits::default()
        };
        assert!(limits.validate_schematic(&decoded).is_err());
        assert_eq!(
            decoded.simulation_origin(),
            Some((-5, 9, -11)),
            "{ext} {version:?}"
        );
        assert_eq!(
            decoded.metadata.source_enabled_features,
            crop.metadata.source_enabled_features
        );
        assert_eq!(decoded.metadata.source_data_version, Some(3700));
        assert_eq!(decoded.metadata.source_fixed_day_time, Some(18_000));
        let (x, y, z) = decoded.get_bounding_box().min;
        let comparator = decoded.get_block_entity(BlockPosition { x, y, z }).unwrap();
        assert_eq!(
            comparator.nbt.get("OutputSignal"),
            Some(&nucleation::nbt::NbtValue::Int(9))
        );
        let (x, y, z) = (x as f64, y as f64, z as f64);
        let entities = decoded.get_entities_as_list();
        assert_eq!(entities.len(), 1);
        let e = &entities[0];
        assert_eq!(e.position, (x + 0.25, y + 1.0, z + 0.75));
        assert_eq!(e.nbt["Passengers"], riders(x, y, z), "{ext}");
        assert_eq!(e.nbt["UUID"], V::IntArray(vec![1, 2, -3, 4]));
        assert!(matches!(&e.nbt["Motion"],V::List(v) if matches!(v[1],V::Double(x) if x.is_nan())));
    }
}

#[test]
fn litematic_preserves_vehicle_order_across_regions() {
    let mut s = UniversalSchematic::new("mixed".into());
    s.set_block(0, 0, 0, &BlockState::new("minecraft:stone"));
    s.add_entity(Entity::new("minecraft:minecart".into(), (0.5, 1.0, 0.5)));
    let mut region = nucleation::Region::new("A".into(), (2, 0, 0), (1, 1, 1));
    region.set_block(2, 0, 0, &BlockState::new("minecraft:stone"));
    region.add_entity(Entity::new("minecraft:boat".into(), (2.5, 1.0, 0.5)));
    s.add_region(region);
    let loaded = round_trip(&s, "litematic", None);
    assert_eq!(loaded.default_region_name, s.default_region_name);
    assert_eq!(loaded.get_entities_as_list(), s.get_entities_as_list());
}

#[test]
fn a_paste_offset_is_not_a_world_origin_and_rebasing_is_applied_once() {
    let mut s = UniversalSchematic::new("test".into());
    s.set_block(-5, 9, -11, &BlockState::new("minecraft:stone"));
    assert_eq!(s.simulation_origin(), None);
    for (ext, version) in FORMATS {
        assert_eq!(round_trip(&s, ext, version).simulation_origin(), None);
    }
    let mut prov = SchematicProvenance::new("test:source").unwrap();
    prov.origin = Some([100, 20, 3]);
    s.metadata.provenance = Some(prov);
    s.metadata.source_data_version = Some(3700);
    for (ext, version) in FORMATS {
        s = round_trip(&s, ext, version);
        assert_eq!(s.simulation_origin(), Some((95, 29, -8)), "{ext}");
        assert_eq!(s.metadata.source_data_version, Some(3700));
    }
}

#[test]
fn worldedit_sponge_offsets_have_version_specific_meanings() {
    for (name, minimum) in [
        ("Evaluator", (-163, 16, -177)),
        ("test_cube", (-18, -63, 81)),
    ] {
        let bytes = std::fs::read(format!("tests/samples/{name}.schem")).unwrap();
        let s = nucleation::schematic::from_schematic(&bytes).unwrap();
        assert_eq!(s.simulation_origin(), Some(minimum));
    }
}

#[test]
fn binary_java_structure_uses_an_indexed_palette_and_respects_limits() {
    use quartz_nbt::io::{read_nbt, write_nbt, Flavor};
    let mut s = UniversalSchematic::new("check".into());
    s.set_block(1, 0, 0, &BlockState::new("minecraft:stone"));
    s.set_block(0, 0, 0, &BlockState::new("minecraft:dirt"));
    s.add_entity(Entity::new("example:cart".into(), (1.5, 0.0, 0.5)));
    let data = structure_nbt::to_structure_nbt(&s).unwrap();
    let limits = DecodeLimits {
        max_volume: 1,
        ..DecodeLimits::default()
    };
    assert!(structure_nbt::from_structure_nbt_bounded(&data, &limits).is_err());
    let limits = DecodeLimits {
        max_entities: 0,
        ..DecodeLimits::default()
    };
    assert!(structure_nbt::from_structure_nbt_bounded(&data, &limits).is_err());
    let (root, _) = read_nbt(&mut &data[..], Flavor::GzCompressed).unwrap();
    assert!(!root.contains_key("data"));
    assert_eq!(
        root.get::<_, &quartz_nbt::NbtList>("blocks").unwrap().len(),
        2
    );
    let mut raw = Vec::new();
    write_nbt(&mut raw, None, &root, Flavor::Uncompressed).unwrap();
    let loaded = structure_nbt::from_structure_nbt(&raw).unwrap();
    assert_eq!(loaded.get_entities_as_list()[0].id, "example:cart");
    assert_eq!(
        loaded.get_block(1, 0, 0).unwrap().get_name(),
        "minecraft:stone"
    );
}

#[cfg(feature = "mc-tick")]
#[test]
fn exported_four_by_four_repeats_the_full_world_trace() {
    use nucleation::tick::{from_schematic, Bounds, Pos, TickSettleMode};
    let path = std::env::var_os("DOOR_CORPUS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "../door-corpus".into())
        .join("Regular/99 4x4 v5 [1.19+]_");
    let zip = match std::fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        result => result.unwrap(),
    };
    let crop = world::from_world_zip_bounded(&zip, 29, 12, -86, 39, 20, -85).unwrap();
    let load = |s: &UniversalSchematic| {
        let (x, y, z) = s.simulation_origin().unwrap();
        assert_eq!((x, y, z), (29, 12, -86));
        assert_eq!(s.metadata.source_data_version, Some(3700));
        let mut sim = from_schematic(s, TickSettleMode::InWorld, Pos::new(x, y, z), &[]).unwrap();
        sim.run(40);
        sim
    };
    let aperture = Bounds::new(Pos::new(3, 2, 1), Pos::new(6, 5, 1));
    let mut world = load(&crop);
    let mut exports = FORMATS.map(|(ext, version)| load(&round_trip(&crop, ext, version)));
    for tick in 0..=800 {
        for sim in std::iter::once(&mut world).chain(&mut exports) {
            if tick != 0 {
                if tick % 200 == 1 {
                    sim.use_block(Pos::new(1, 8, 0));
                }
                sim.step();
            }
            let phase = if tick == 0 { 0 } else { 1 + (tick - 1) % 400 };
            let closed = (3..=6).all(|x| {
                (2..=5).all(|y| {
                    sim.registry()
                        .descriptor(sim.world().get(Pos::new(x, y, 1)))
                        == Some("minecraft:quartz_block")
                })
            });
            assert_eq!(closed, (46..204).contains(&phase), "closure tick {tick}");
            assert_eq!(
                sim.has_block_collision(aperture),
                (2..301).contains(&phase),
                "collision tick {tick}"
            );
        }
        assert_eq!(world.entity_bodies().len(), 14);
        for (i, export) in exports.iter().enumerate() {
            assert_eq!(
                export.entity_bodies(),
                world.entity_bodies(),
                "{:?} frame {tick}",
                FORMATS[i]
            );
            assert_eq!(export.minecarts().len(), world.minecarts().len());
            for (a, b) in export.minecarts().iter().zip(world.minecarts()) {
                assert_eq!(a.vel.map(f64::to_bits), b.vel.map(f64::to_bits));
            }
            for (pos, block) in world.world().iter_non_air() {
                assert_eq!(
                    world.registry().descriptor(block),
                    export.registry().descriptor(export.world().get(pos)),
                    "{:?} frame {tick} {pos:?}",
                    FORMATS[i]
                );
            }
            assert_eq!(
                world.world().iter_non_air().count(),
                export.world().iter_non_air().count()
            );
        }
    }
}

/// Opt-in because replaying the 10x10 through each export takes over a
/// million ticks. Coordinates must survive formats which trim empty margins.
#[cfg(feature = "mc-tick")]
#[test]
fn exported_egg_and_long_doors_retain_their_opening_times() {
    use mc_tick::StopReason;
    use nucleation::tick::{from_schematic, measure_aperture, Bounds, Pos, TickSettleMode};
    if std::env::var_os("NUCLEATION_LONG_DOOR_TESTS").is_none() {
        return;
    }
    let root = std::env::var_os("DOOR_CORPUS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "../door-corpus".into())
        .join("Regular");
    for (file, [x, y, z, u, v, w], input, lo, hi, seed, hold, opened) in [
        (
            "209 5x5 [1.19.4 - 1.20.1]",
            [-10, -3, 18, 10, 9, 22],
            [6, 7, 19],
            [-2, 1, 20],
            [2, 5, 20],
            8,
            3000,
            3745,
        ),
        (
            "209 5x5 [1.20.2+]",
            [-10, -3, 18, 10, 9, 22],
            [6, 7, 19],
            [-2, 1, 20],
            [2, 5, 20],
            8,
            3000,
            3745,
        ),
        (
            "209 5x5 [24w33a].zip",
            [2, -3, 67, 6, 9, 87],
            [5, 7, 83],
            [4, 1, 75],
            [4, 5, 79],
            8,
            3000,
            3745,
        ),
        (
            "608 10x10 v2 [1.21+]",
            [-230, 99, -101, -228, 130, -83],
            [-230, 129, -98],
            [-229, 116, -98],
            [-229, 125, -89],
            0,
            5000,
            296444,
        ),
    ] {
        let data = match std::fs::read(root.join(file)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            result => result.unwrap(),
        };
        let crop = world::from_world_zip_bounded(&data, x, y, z, u, v, w).unwrap();
        for (ext, version) in FORMATS {
            let exported = round_trip(&crop, ext, version);
            let label = format!("{file} via {ext} {version:?}");
            assert_eq!(
                exported.simulation_origin(),
                crop.simulation_origin(),
                "{label}"
            );
            let (a, b, c) = exported.simulation_origin().unwrap();
            let local = |[x, y, z]: [i32; 3]| Pos::new(x - a, y - b, z - c);
            let mut sim =
                from_schematic(&exported, TickSettleMode::InWorld, Pos::new(a, b, c), &[])
                    .unwrap_or_else(|e| panic!("{label}: {e}"));
            sim.discard_recording();
            sim.set_rng_seed(seed);
            assert_eq!(sim.run(40), StopReason::Completed, "{label}");
            let bounds = Bounds::new(local(lo), local(hi));
            assert!(!sim.has_block_collision(bounds), "{label}");
            sim.use_block(local(input));
            assert_eq!(sim.run(hold), StopReason::Completed, "{label}");
            assert!(sim.has_block_collision(bounds), "{label}");
            sim.use_block(local(input));
            let result = measure_aperture(&mut sim, bounds, opened + 199, 200)
                .unwrap_or_else(|e| panic!("{label}: {e}"));
            assert_eq!(result.stable_clear_tick, Some(opened), "{label}");
        }
    }
}
