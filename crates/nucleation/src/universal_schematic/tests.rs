use super::*;

use crate::block_entity::BlockEntity;
use crate::bounding_box::BoundingBox;
use crate::entity::Entity;
use crate::item::ItemStack;
use crate::utils::NbtValue;
use quartz_nbt::io::write_nbt;
use smol_str::SmolStr;
use std::io::Cursor;

/// Regions too far apart for `i32` arithmetic; the build itself is tiny.
#[test]
fn dimensions_of_regions_2_pow_31_apart_saturate() {
    let stone = BlockState::new("minecraft:stone");
    let mut schematic = UniversalSchematic::new("far".to_string());
    let far = 1_500_000_000;
    assert!(schematic.set_block_in_region("west", -far, 0, 0, &stone));
    assert!(schematic.set_block_in_region("up", 0, far, -far, &stone));
    assert!(schematic.set_block_in_region("east", far, -far, far, &stone));

    assert_eq!(schematic.get_dimensions(), (i32::MAX, i32::MAX, i32::MAX));
    let extent = 2 * i64::from(far) + 1;
    assert_eq!(schematic.get_bounding_box().extents(), (extent, extent, extent));
    assert_eq!(schematic.total_blocks(), 3);
}

/// An emptied schematic moves to the next block, however far away that is.
#[test]
fn an_emptied_region_can_move_across_the_whole_coordinate_range() {
    let stone = BlockState::new("minecraft:stone");
    let air = BlockState::new("minecraft:air");
    let mut schematic = UniversalSchematic::new("far".to_string());
    for x in [i32::MIN, i32::MAX, i32::MIN] {
        assert!(schematic.set_block(x, -x.max(-i32::MAX), 0, &stone));
        assert_eq!(schematic.get_dimensions(), (1, 1, 1));
        assert_eq!(schematic.get_bounding_box().min.0, x);
        assert_eq!(schematic.get_block(x, -x.max(-i32::MAX), 0), Some(&stone));
        assert!(schematic.set_block(x, -x.max(-i32::MAX), 0, &air));
    }
}

#[test]
fn plain_set_fast_path_replaces_block_entities() {
    let mut schematic = UniversalSchematic::new("plain-fast-path".to_string());
    schematic
        .try_set_block_str(4, 5, 6, "minecraft:chest[facing=north]{CustomName:'fast'}")
        .unwrap();
    assert!(schematic
        .get_block_entity(BlockPosition { x: 4, y: 5, z: 6 })
        .is_some());

    schematic
        .try_set_block_str(4, 5, 6, "minecraft:stone")
        .unwrap();
    assert_eq!(
        schematic.get_block(4, 5, 6).unwrap().name,
        "minecraft:stone"
    );
    assert!(schematic
        .get_block_entity(BlockPosition { x: 4, y: 5, z: 6 })
        .is_none());
}

#[test]
fn cuboid_fast_path_normalizes_bounds_and_clears() {
    let mut schematic = UniversalSchematic::new("cuboid-fast-path".to_string());
    schematic.fill_cuboid_str((2, 1, 3), (0, -1, 1), "minecraft:stone");

    assert_eq!(schematic.default_region.get_dimensions(), (3, 3, 3));
    assert_eq!(schematic.default_region.count_non_air_blocks(), 27);
    assert_eq!(schematic.default_region.get_tight_dimensions(), (3, 3, 3));
    assert_eq!(
        schematic.get_block(0, -1, 1).unwrap().name,
        "minecraft:stone"
    );
    assert_eq!(
        schematic.get_block(2, 1, 3).unwrap().name,
        "minecraft:stone"
    );

    schematic.fill_cuboid_str((2, 1, 3), (0, -1, 1), "minecraft:air");
    assert_eq!(schematic.default_region.count_non_air_blocks(), 0);
    assert_eq!(schematic.default_region.get_tight_bounds(), None);
}

/// Every cell a fill writes must equal the same string placed on its own.
#[test]
fn fills_read_block_strings_like_single_placement() {
    for block in [
        "minecraft:oak_stairs[facing=north]",
        "minecraft:redstone_wire[power=15]",
        "oak_stairs[ half=top , facing='east' ]",
        "minecraft:barrel[facing=up]{signal=7}",
        "minecraft:jukebox",
        "minecraft:stone",
        "minecraft:air",
    ] {
        let mut single = UniversalSchematic::new("single".to_string());
        single.set_block_from_string(0, 0, 0, block).unwrap();
        let state = single.get_block(0, 0, 0).unwrap();
        let entity = single.get_block_entity(BlockPosition { x: 0, y: 0, z: 0 });

        let mut cuboid = UniversalSchematic::new("cuboid".to_string());
        assert!(cuboid.fill_cuboid_str((2, 1, 3), (0, -1, 1), block));
        let mut sphere = UniversalSchematic::new("sphere".to_string());
        sphere.try_fill_sphere_str((1, 0, 2), 1.5, block).unwrap();

        for (filled, cells) in [
            (&cuboid, [(0, -1, 1), (1, 0, 2), (2, 1, 3)]),
            (&sphere, [(1, 0, 2), (1, 1, 2), (0, 0, 1)]),
        ] {
            for (x, y, z) in cells {
                assert_eq!(filled.get_block(x, y, z), Some(state), "{block}");
                let placed = filled.get_block_entity(BlockPosition { x, y, z });
                assert_eq!(placed.map(|e| &e.nbt), entity.map(|e| &e.nbt), "{block}");
                assert!(placed.is_none_or(|e| e.position == (x, y, z)));
            }
            assert!(filled
                .default_region
                .get_palette()
                .iter()
                .all(|state| !state.name.contains(['[', '{'])));
        }
    }

    let mut stairs = UniversalSchematic::new("stairs".to_string());
    stairs.fill_cuboid_str((0, 0, 0), (3, 0, 0), "minecraft:oak_stairs[facing=north]");
    let state = stairs.get_block(3, 0, 0).unwrap();
    assert_eq!(state.name, "minecraft:oak_stairs");
    assert_eq!(state.get_property("facing").map(|v| v.as_str()), Some("north"));
}

#[test]
fn fills_replace_only_the_block_entities_they_cover() {
    for sphere in [false, true] {
        let mut schematic = UniversalSchematic::new("covered".to_string());
        for x in [0, 5] {
            schematic
                .set_block_from_string(x, 0, 0, "minecraft:barrel{signal=3}")
                .unwrap();
        }
        if sphere {
            schematic
                .try_fill_sphere_str((0, 0, 0), 1.0, "minecraft:stone")
                .unwrap();
        } else {
            schematic.fill_cuboid_str((0, 0, 0), (1, 0, 0), "minecraft:stone");
        }
        let entity = |x| schematic.get_block_entity(BlockPosition { x, y: 0, z: 0 });
        assert!(entity(0).is_none());
        assert!(entity(5).is_some());
    }
}

#[test]
fn malformed_fills_change_nothing() {
    let mut schematic = UniversalSchematic::new("malformed".to_string());
    schematic.set_block_str(0, 0, 0, "minecraft:stone");
    for block in [
        "minecraft:oak_stairs[facing=north",
        "minecraft:oak_stairs]facing=north[",
        "minecraft:oak_stairs[facing]",
        "minecraft:chest{Items:[}",
    ] {
        assert!(!schematic.fill_cuboid_str((0, 0, 0), (9, 9, 9), block));
        assert!(schematic.try_fill_sphere_str((0, 0, 0), 4.0, block).is_err());
    }
    assert_eq!(schematic.default_region.get_dimensions(), (1, 1, 1));
    assert_eq!(schematic.get_block(0, 0, 0).unwrap().name, "minecraft:stone");
}

#[test]
fn named_region_block_strings_parse_and_replace_block_entities() {
    let mut schematic = UniversalSchematic::new("regions".to_string());

    schematic
        .try_set_block_in_region_str(
            "wing",
            10,
            0,
            0,
            "minecraft:chest[facing=east]{items=[diamond]}",
        )
        .unwrap();

    let state = schematic
        .get_block_from_region("wing", 10, 0, 0)
        .expect("named-region block should exist");
    assert_eq!(state.name, "minecraft:chest");
    assert_eq!(
        state.get_property("facing").map(|value| value.as_str()),
        Some("east")
    );
    assert!(schematic
        .get_region("wing")
        .unwrap()
        .get_block_entity(BlockPosition { x: 10, y: 0, z: 0 })
        .is_some());

    schematic.rotate_region_y("wing", 90).unwrap();
    let rotated = schematic
        .get_block_from_region("wing", 10, 0, 0)
        .expect("rotated block should remain at the one-cell region anchor");
    assert_eq!(
        rotated.get_property("facing").map(|value| value.as_str()),
        Some("south")
    );

    schematic
        .try_set_block_in_region_str("wing", 10, 0, 0, "minecraft:stone")
        .unwrap();
    assert!(schematic
        .get_region("wing")
        .unwrap()
        .get_block_entity(BlockPosition { x: 10, y: 0, z: 0 })
        .is_none());
}

#[test]
fn schematic_region_lifecycle_is_explicit_and_safe() {
    let mut schematic = UniversalSchematic::new("regions".to_string());

    schematic.create_schematic_region("wing").unwrap();
    assert!(schematic.has_region("wing"));
    assert!(schematic.create_schematic_region("wing").is_err());
    assert!(schematic.create_schematic_region("").is_err());
    assert!(schematic.create_schematic_region("Main").is_err());

    schematic
        .try_set_block_in_region_str("wing", 4, 5, 6, "minecraft:copper_block")
        .unwrap();
    let initial_bounds = schematic.get_region_bounding_box("wing").unwrap();
    assert_eq!(initial_bounds.min, (4, 5, 6));
    assert_eq!(initial_bounds.max, (4, 5, 6));
    schematic
        .rename_schematic_region("wing", "east_wing")
        .unwrap();
    assert!(!schematic.has_region("wing"));
    assert!(schematic.has_region("east_wing"));
    assert_eq!(
        schematic
            .get_block_from_region("east_wing", 4, 5, 6)
            .unwrap()
            .name,
        "minecraft:copper_block"
    );
    assert_eq!(schematic.get_region("east_wing").unwrap().name, "east_wing");

    assert!(schematic
        .rename_schematic_region("east_wing", "Main")
        .is_err());
    assert!(schematic.remove_schematic_region("Main").is_err());
    schematic.remove_schematic_region("east_wing").unwrap();
    assert!(!schematic.has_region("east_wing"));
    assert!(schematic.has_region("Main"));
}

#[test]
fn rotations_reject_non_quarter_turns_without_mutation() {
    let mut schematic = UniversalSchematic::new("rotations".to_string());
    schematic.set_block_str(1, 2, 3, "minecraft:stone");
    schematic
        .try_set_block_in_region_str("wing", 10, 0, 0, "minecraft:gold_block")
        .unwrap();

    assert!(schematic.rotate_y(45).is_err());
    assert!(schematic.rotate_region_y("wing", -45).is_err());
    assert_eq!(
        schematic.get_block(1, 2, 3).unwrap().name,
        "minecraft:stone"
    );
    assert_eq!(
        schematic
            .get_block_from_region("wing", 10, 0, 0)
            .unwrap()
            .name,
        "minecraft:gold_block"
    );
}

#[test]
fn translation_moves_region_content_and_attachments() {
    let mut schematic = UniversalSchematic::new("translation".to_string());
    schematic
        .set_block_from_string(1, 2, 3, "minecraft:chest{items=[diamond]}")
        .unwrap();
    schematic.add_entity(Entity::new(
        "minecraft:armor_stand".to_string(),
        (1.5, 2.0, 3.5),
    ));

    schematic.translate(10, -2, 4).unwrap();

    assert!(schematic.get_block(1, 2, 3).is_none());
    assert_eq!(
        schematic.get_block(11, 0, 7).unwrap().name,
        "minecraft:chest"
    );
    assert!(schematic
        .get_block_entity(BlockPosition { x: 11, y: 0, z: 7 })
        .is_some());
    assert_eq!(
        schematic.get_block_entities_as_list()[0].position,
        (11, 0, 7)
    );
    assert_eq!(
        schematic.default_region.entities[0].position,
        (11.5, 0.0, 7.5)
    );
}

#[test]
fn translation_overflow_is_transactional() {
    let mut schematic = UniversalSchematic::new("overflow".to_string());
    schematic.set_block_str(i32::MAX - 1, 0, 0, "minecraft:stone");
    schematic
        .try_set_block_in_region_str("wing", 0, 0, 0, "minecraft:gold_block")
        .unwrap();

    assert!(schematic.translate_schematic(2, 0, 0).is_err());
    assert_eq!(
        schematic.get_block(i32::MAX - 1, 0, 0).unwrap().name,
        "minecraft:stone"
    );
    assert_eq!(
        schematic
            .get_block_from_region("wing", 0, 0, 0)
            .unwrap()
            .name,
        "minecraft:gold_block"
    );
}

#[test]
fn named_and_schematic_transforms_have_distinct_scope() {
    let mut schematic = UniversalSchematic::new("multi".to_string());
    schematic.set_block_str(0, 0, 0, "minecraft:stone");
    schematic
        .try_set_block_in_region_str("wing", 2, 0, 0, "minecraft:oak_stairs[facing=east]")
        .unwrap();

    schematic.translate_region("wing", 3, 0, 0).unwrap();
    assert_eq!(
        schematic.get_block(0, 0, 0).unwrap().name,
        "minecraft:stone"
    );
    assert_eq!(
        schematic
            .get_block_from_region("wing", 5, 0, 0)
            .unwrap()
            .name,
        "minecraft:oak_stairs"
    );

    schematic.translate_schematic(-3, 0, 0).unwrap();
    assert_eq!(
        schematic.get_block(-3, 0, 0).unwrap().name,
        "minecraft:stone"
    );
    assert_eq!(
        schematic
            .get_block_from_region("wing", 2, 0, 0)
            .unwrap()
            .name,
        "minecraft:oak_stairs"
    );

    schematic.rotate_schematic_y(90).unwrap();
    assert_eq!(
        schematic.get_block(-3, 0, 0).unwrap().name,
        "minecraft:stone"
    );
    let wing = schematic.get_block_from_region("wing", -3, 0, 5).unwrap();
    assert_eq!(wing.name, "minecraft:oak_stairs");
    assert_eq!(
        wing.get_property("facing").map(|value| value.as_str()),
        Some("south")
    );

    schematic.flip_schematic_z().unwrap();
    assert_eq!(
        schematic.get_block(-3, 0, 5).unwrap().name,
        "minecraft:stone"
    );
    assert_eq!(
        schematic
            .get_block_from_region("wing", -3, 0, 0)
            .unwrap()
            .name,
        "minecraft:oak_stairs"
    );
}

#[test]
fn quarter_turn_coordinates_and_facing_use_the_same_matrix() {
    let cases = [
        ('y', (1, 0, 0), (0, 0, 1), "east", "south"),
        ('x', (0, 0, 1), (0, 0, 0), "south", "down"),
        ('z', (0, 1, 0), (0, 0, 0), "up", "west"),
    ];

    for (axis, source, expected, facing, expected_facing) in cases {
        let mut schematic = UniversalSchematic::new(format!("axis-{axis}"));
        let size = match axis {
            'x' => (1, 1, 2),
            'y' => (2, 1, 1),
            'z' => (1, 2, 1),
            _ => unreachable!(),
        };
        schematic.default_region = Region::new("Main".to_string(), (0, 0, 0), size);
        schematic.set_block_str(0, 0, 0, "minecraft:stone");
        schematic
            .set_block_from_string(
                source.0,
                source.1,
                source.2,
                &format!("minecraft:observer[facing={facing}]"),
            )
            .unwrap();

        match axis {
            'x' => schematic.rotate_x(90).unwrap(),
            'y' => schematic.rotate_y(90).unwrap(),
            'z' => schematic.rotate_z(90).unwrap(),
            _ => unreachable!(),
        }

        let rotated = schematic
            .get_block(expected.0, expected.1, expected.2)
            .unwrap();
        assert_eq!(rotated.name, "minecraft:observer");
        assert_eq!(
            rotated.get_property("facing").map(|value| value.as_str()),
            Some(expected_facing)
        );
    }
}

#[test]
fn whole_rotations_reject_signed_range_spans_without_mutation() {
    for axis in ['x', 'y', 'z'] {
        let (low, high) = match axis {
            'x' => ((0, i32::MIN, 0), (0, i32::MAX, 0)),
            'y' | 'z' => ((i32::MIN, 0, 0), (i32::MAX, 0, 0)),
            _ => unreachable!(),
        };
        let mut schematic = UniversalSchematic::new(format!("span-{axis}"));
        schematic.default_region = Region::new("Main".to_string(), low, (1, 1, 1));
        schematic.other_regions.insert(
            "far".to_string(),
            Region::new("far".to_string(), high, (1, 1, 1)),
        );

        let result = match axis {
            'x' => schematic.rotate_schematic_x(90),
            'y' => schematic.rotate_schematic_y(90),
            'z' => schematic.rotate_schematic_z(90),
            _ => unreachable!(),
        };

        assert!(result.is_err());
        assert_eq!(schematic.default_region.position, low);
        assert_eq!(schematic.other_regions["far"].position, high);
    }

    let endpoint_cases = [
        ('x', (0, i32::MAX, 0), (1, 1, 2)),
        ('y', (i32::MAX, 0, 0), (1, 1, 2)),
        ('z', (i32::MAX, 0, 0), (1, 2, 1)),
    ];
    for (axis, position, size) in endpoint_cases {
        let mut schematic = UniversalSchematic::new(format!("endpoint-{axis}"));
        schematic.default_region = Region::new("Main".to_string(), position, size);
        let before = schematic.default_region.get_bounding_box();

        let result = match axis {
            'x' => schematic.rotate_schematic_x(90),
            'y' => schematic.rotate_schematic_y(90),
            'z' => schematic.rotate_schematic_z(90),
            _ => unreachable!(),
        };

        assert!(result.is_err());
        assert_eq!(schematic.default_region.get_bounding_box(), before);
    }
}

#[test]
fn stamp_exclusions_preserve_destination_and_written_cells_replace_block_entities() {
    let mut source = UniversalSchematic::new("source".to_string());
    source
        .set_block_from_string(
            0,
            0,
            0,
            r#"minecraft:chest[facing=east]{CustomName:'"source"'}"#,
        )
        .unwrap();
    source.set_block_str(1, 0, 0, "minecraft:stone");

    let mut destination = UniversalSchematic::new("destination".to_string());
    destination.set_block_str(10, 0, 0, "minecraft:barrel");
    destination.set_block_entity(
        BlockPosition { x: 10, y: 0, z: 0 },
        BlockEntity::new("minecraft:barrel".to_string(), (10, 0, 0)),
    );
    destination.set_block_str(11, 0, 0, "minecraft:gold_block");
    destination.set_block_entity(
        BlockPosition { x: 11, y: 0, z: 0 },
        BlockEntity::new("minecraft:barrel".to_string(), (11, 0, 0)),
    );

    destination
        .stamp_box(
            &source,
            &BoundingBox::new((0, 0, 0), (1, 0, 0)),
            (10, 0, 0),
            &[BlockState::new("minecraft:stone".to_string())],
        )
        .unwrap();

    assert_eq!(
        destination.get_block(10, 0, 0).unwrap().name,
        "minecraft:chest"
    );
    assert!(destination
        .get_block_entity(BlockPosition { x: 10, y: 0, z: 0 })
        .is_some());
    assert_eq!(
        destination.get_block(11, 0, 0).unwrap().name,
        "minecraft:gold_block"
    );
    assert!(destination
        .get_block_entity(BlockPosition { x: 11, y: 0, z: 0 })
        .is_some());

    destination
        .stamp_box(
            &source,
            &BoundingBox::new((1, 0, 0), (1, 0, 0)),
            (10, 0, 0),
            &[],
        )
        .unwrap();
    assert_eq!(
        destination.get_block(10, 0, 0).unwrap().name,
        "minecraft:stone"
    );
    assert!(destination
        .get_block_entity(BlockPosition { x: 10, y: 0, z: 0 })
        .is_none());
}

#[test]
fn stamp_box_writes_source_air_and_stamp_region_selects_one_region() {
    let mut source = UniversalSchematic::new("source".to_string());
    source.set_block_str(0, 0, 0, "minecraft:stone");
    source.set_block_str(2, 0, 0, "minecraft:stone");
    source
        .try_set_block_in_region_str("wing", 4, 0, 0, "minecraft:diamond_block")
        .unwrap();

    let mut destination = UniversalSchematic::new("destination".to_string());
    destination.set_block_str(10, 0, 0, "minecraft:barrel");
    destination.set_block_entity(
        BlockPosition { x: 10, y: 0, z: 0 },
        BlockEntity::new("minecraft:barrel".to_string(), (10, 0, 0)),
    );

    destination
        .stamp_box(
            &source,
            &BoundingBox::new((1, 0, 0), (1, 0, 0)),
            (10, 0, 0),
            &[],
        )
        .unwrap();
    assert_eq!(
        destination.get_block(10, 0, 0).unwrap().name,
        "minecraft:air"
    );
    assert!(destination
        .get_block_entity(BlockPosition { x: 10, y: 0, z: 0 })
        .is_none());

    destination
        .stamp_region(&source, "wing", (20, 0, 0), &[])
        .unwrap();
    assert_eq!(
        destination.get_block(20, 0, 0).unwrap().name,
        "minecraft:diamond_block"
    );
    assert!(destination
        .stamp_region(&source, "missing", (30, 0, 0), &[])
        .is_err());
}

#[test]
fn stamping_overflow_is_transactional() {
    let mut source = UniversalSchematic::new("source".to_string());
    source.set_block_str(0, 0, 0, "minecraft:stone");
    source.set_block_str(1, 0, 0, "minecraft:gold_block");
    let mut destination = UniversalSchematic::new("destination".to_string());
    destination.set_block_str(0, 0, 0, "minecraft:diamond_block");

    let result = destination.stamp_box(
        &source,
        &BoundingBox::new((0, 0, 0), (1, 0, 0)),
        (i32::MAX, 0, 0),
        &[],
    );

    assert!(result.is_err());
    assert_eq!(
        destination.get_block(0, 0, 0).unwrap().name,
        "minecraft:diamond_block"
    );
    assert!(destination.get_block(i32::MAX, 0, 0).is_none());
    assert!(destination.default_region.entities.is_empty());
}

#[test]
fn stamp_region_uses_tight_bounds_after_negative_expansion() {
    let mut source = UniversalSchematic::new("source".to_string());
    source
        .try_set_block_in_region_str("wing", 10, 0, 0, "minecraft:gold_block")
        .unwrap();
    source
        .try_set_block_in_region_str("wing", -1, 0, 0, "minecraft:stone")
        .unwrap();
    let mut destination = UniversalSchematic::new("destination".to_string());
    destination.set_block_str(36, 0, 0, "minecraft:diamond_block");

    destination
        .stamp_region(&source, "wing", (100, 0, 0), &[])
        .unwrap();

    assert_eq!(
        destination.get_block(100, 0, 0).unwrap().name,
        "minecraft:stone"
    );
    assert_eq!(
        destination.get_block(111, 0, 0).unwrap().name,
        "minecraft:gold_block"
    );
    assert_eq!(
        destination.get_block(36, 0, 0).unwrap().name,
        "minecraft:diamond_block"
    );
}

#[test]
fn overlapping_named_regions_have_stable_lexicographic_precedence() {
    let build_source = |reverse: bool| {
        let mut source = UniversalSchematic::new("source".to_string());
        let entries = if reverse {
            [
                ("zeta", "minecraft:gold_block"),
                ("alpha", "minecraft:stone"),
            ]
        } else {
            [
                ("alpha", "minecraft:stone"),
                ("zeta", "minecraft:gold_block"),
            ]
        };
        for (name, block) in entries {
            source
                .try_set_block_in_region_str(name, 10, 0, 0, block)
                .unwrap();
        }
        source
    };

    for source in [build_source(false), build_source(true)] {
        assert_eq!(source.get_region_names(), ["Main", "alpha", "zeta"]);
        assert_eq!(source.get_block(10, 0, 0).unwrap().name, "minecraft:stone");
        assert_eq!(
            source.get_merged_region().get_block(10, 0, 0).unwrap().name,
            "minecraft:stone"
        );
        let mut destination = UniversalSchematic::new("destination".to_string());
        destination
            .stamp_box(
                &source,
                &BoundingBox::new((10, 0, 0), (10, 0, 0)),
                (0, 0, 0),
                &[],
            )
            .unwrap();
        assert_eq!(
            destination.get_block(0, 0, 0).unwrap().name,
            "minecraft:stone"
        );
    }

    let mut main_wins = build_source(false);
    main_wins.set_block_str(10, 0, 0, "minecraft:diamond_block");
    assert_eq!(
        main_wins
            .get_merged_region()
            .get_block(10, 0, 0)
            .unwrap()
            .name,
        "minecraft:diamond_block"
    );

    let mut main_air_masks = build_source(false);
    main_air_masks.set_block_str(9, 0, 0, "minecraft:stone");
    main_air_masks.set_block_str(11, 0, 0, "minecraft:stone");
    assert_eq!(
        main_air_masks.get_block(10, 0, 0).unwrap().name,
        "minecraft:air"
    );
    assert_eq!(
        main_air_masks
            .get_merged_region()
            .get_block(10, 0, 0)
            .unwrap()
            .name,
        "minecraft:air"
    );

    let mut named_air_masks = UniversalSchematic::new("named-air".to_string());
    named_air_masks.set_block_str(0, 0, 0, "minecraft:stone");
    named_air_masks
        .try_set_block_in_region_str("alpha", 9, 0, 0, "minecraft:stone")
        .unwrap();
    named_air_masks
        .try_set_block_in_region_str("alpha", 11, 0, 0, "minecraft:stone")
        .unwrap();
    named_air_masks
        .try_set_block_in_region_str("zeta", 10, 0, 0, "minecraft:gold_block")
        .unwrap();
    assert_eq!(
        named_air_masks.get_block(10, 0, 0).unwrap().name,
        "minecraft:air"
    );
    assert_eq!(
        named_air_masks
            .get_merged_region()
            .get_block(10, 0, 0)
            .unwrap()
            .name,
        "minecraft:air"
    );

    let mut padded_main = UniversalSchematic::new("padded-main".to_string());
    padded_main.set_block_str(0, 0, 0, "minecraft:stone");
    padded_main.set_block_str(-1, 0, 0, "minecraft:stone");
    padded_main
        .try_set_block_in_region_str("alpha", -10, 0, 0, "minecraft:diamond_block")
        .unwrap();

    let mut destination = UniversalSchematic::new("destination".to_string());
    destination
        .stamp_box(
            &padded_main,
            &BoundingBox::new((-10, 0, 0), (-10, 0, 0)),
            (0, 0, 0),
            &[],
        )
        .unwrap();
    assert_eq!(
        destination.get_block(0, 0, 0).unwrap().name,
        "minecraft:diamond_block"
    );
}

#[test]
fn copy_region_single_and_multi_region_sources_agree() {
    // A source with an extra, far-away named region adds a second
    // stamping layer. Both sources must produce identical targets,
    // including exclusions, air overwrites, and cells outside the source
    // region staying untouched.
    let build_source = |extra_region: bool| {
        let mut src = UniversalSchematic::new("src".to_string());
        src.set_block_str(0, 0, 0, "minecraft:stone");
        src.set_block_str(1, 0, 0, "minecraft:dirt");
        src.set_block_str(2, 1, 1, "minecraft:stone");
        let _ = src.set_block_from_string(1, 1, 0, "minecraft:repeater[delay=2,facing=east]");
        if extra_region {
            src.set_block_in_region_str("Extra", 50, 50, 50, "minecraft:gold_block");
        }
        src
    };

    let build_target = || {
        let mut t = UniversalSchematic::new("target".to_string());
        // Pre-existing block that the copy must overwrite with air:
        // (12,2,7) maps back to source cell (2,0,0), which is air inside
        // the source region (offset = target_position - bounds.min).
        t.set_block_str(12, 2, 7, "minecraft:diamond_block");
        // Pre-existing block outside the copied box: must survive.
        t.set_block_str(-5, -5, -5, "minecraft:emerald_block");
        t
    };

    // Bounds deliberately larger than the source region on every side.
    let bounds = BoundingBox::new((-2, -2, -2), (6, 6, 6));
    let excluded = vec![BlockState::new("minecraft:dirt".to_string())];

    let mut fast = build_target();
    fast.copy_region(&build_source(false), &bounds, (8, 0, 5), &excluded)
        .unwrap();

    let mut slow = build_target();
    slow.copy_region(&build_source(true), &bounds, (8, 0, 5), &excluded)
        .unwrap();

    // Normalize unallocated (None) and allocated-air to the same value:
    // the two paths allocate different padding around the copy, which is
    // an implementation detail, not content.
    let norm = |b: Option<&BlockState>| match b {
        Some(b) if b.name != "minecraft:air" => Some(b.to_string()),
        _ => None,
    };
    for x in -8..20 {
        for y in -8..10 {
            for z in -8..10 {
                let f = norm(fast.get_block(x, y, z));
                let s = norm(slow.get_block(x, y, z));
                assert_eq!(f, s, "mismatch at ({}, {}, {})", x, y, z);
            }
        }
    }
    // Sanity: the copy actually landed and exclusion produced air.
    // Source (0,0,0) + offset (10,2,7) = target (10,2,7).
    assert_eq!(
        fast.get_block(10, 2, 7).map(|b| b.name.as_str()),
        Some("minecraft:stone")
    );
    assert_ne!(
        fast.get_block(11, 2, 7).map(|b| b.name.as_str()),
        Some("minecraft:dirt")
    );
    assert_ne!(
        fast.get_block(12, 2, 7).map(|b| b.name.as_str()),
        Some("minecraft:diamond_block")
    );
    assert_eq!(
        fast.get_block(-5, -5, -5).map(|b| b.name.as_str()),
        Some("minecraft:emerald_block")
    );
}

#[test]
fn litematic_load_captures_source_data_version() {
    // Stamp a known data version, round-trip through litematic, and confirm
    // the importer captures it as the source version for conversion.
    let mut schematic = UniversalSchematic::new("VersionTest".to_string());
    schematic.metadata.mc_version = Some(1343);
    schematic.set_block(0, 0, 0, &BlockState::new("minecraft:stone".to_string()));

    let bytes = crate::formats::litematic::to_litematic(&schematic).expect("write litematic");
    let loaded = crate::formats::litematic::from_litematic(&bytes).expect("read litematic");
    assert_eq!(loaded.metadata.source_data_version, Some(1343));
}

#[test]
fn convert_to_data_version_forward_then_reverse_round_trips() {
    // melon_block -> melon at V1490; forward to canonical-ish, then back.
    let mut schematic = UniversalSchematic::new("ConvTest".to_string());
    schematic.metadata.source_data_version = Some(1489);
    schematic.set_block(
        0,
        0,
        0,
        &BlockState::new("minecraft:melon_block".to_string()),
    );

    let report = schematic.convert_to_data_version(1490);
    assert!(report.is_empty(), "forward rename is lossless");
    assert_eq!(
        schematic.get_block(0, 0, 0).unwrap().get_name(),
        "minecraft:melon"
    );
    assert_eq!(schematic.metadata.source_data_version, Some(1490));

    let report = schematic.convert_to_data_version(1489);
    assert!(report.is_empty(), "reverse rename is lossless");
    assert_eq!(
        schematic.get_block(0, 0, 0).unwrap().get_name(),
        "minecraft:melon_block"
    );
}

#[test]
fn test_schematic_operations() {
    let mut schematic = UniversalSchematic::new("Test Schematic".to_string());

    // Test automatic region creation and expansion
    let stone = BlockState::new("minecraft:stone".to_string());
    let dirt = BlockState::new("minecraft:dirt".to_string());

    assert!(schematic.set_block(0, 0, 0, &stone));
    assert_eq!(schematic.get_block(0, 0, 0), Some(&stone));

    assert!(schematic.set_block(5, 5, 5, &dirt));
    assert_eq!(schematic.get_block(5, 5, 5), Some(&dirt));

    // Check that the default region was expanded
    assert_eq!(schematic.get_region("Main").unwrap().name, "Main");

    // Test explicit region creation and manipulation
    let obsidian = BlockState::new("minecraft:obsidian".to_string());
    assert!(schematic.set_block_in_region("Custom", 10, 10, 10, &obsidian));
    assert_eq!(
        schematic.get_block_from_region("Custom", 10, 10, 10),
        Some(&obsidian)
    );

    // Check that the custom region was created
    let custom_region = schematic.get_region("Custom").unwrap();
    assert_eq!(custom_region.position, (10, 10, 10));

    // Test manual region addition
    let region2 = Region::new("Region2".to_string(), (20, 0, 0), (5, 5, 5));
    assert!(schematic.add_region(region2));
    assert!(!schematic.add_region(Region::new("Region2".to_string(), (0, 0, 0), (1, 1, 1))));

    // Test getting non-existent blocks
    assert_eq!(schematic.get_block(100, 100, 100), None);
    assert_eq!(
        schematic.get_block_from_region("NonexistentRegion", 0, 0, 0),
        None
    );

    // Test removing regions
    assert!(schematic.remove_region("Region2").is_some());
    assert!(schematic.remove_region("Region2").is_none());

    // Test that we cannot remove the default region
    assert!(schematic.remove_region("Main").is_none());

    // Test that removed region's blocks are no longer accessible
    assert_eq!(schematic.get_block_from_region("Region2", 20, 0, 0), None);
}

#[test]
fn test_swap_default_region() {
    let mut schematic = UniversalSchematic::new("Test Schematic".to_string());

    // Add a block to the default region
    let stone = BlockState::new("minecraft:stone".to_string());
    schematic.set_block(0, 0, 0, &stone);

    // Create and add another region
    let mut custom_region = Region::new("Custom".to_string(), (10, 10, 10), (5, 5, 5));
    let dirt = BlockState::new("minecraft:dirt".to_string());
    custom_region.set_block(10, 10, 10, &dirt);
    schematic.add_region(custom_region);

    // Test swapping default region
    assert!(schematic.swap_default_region("Custom").is_ok());
    assert_eq!(schematic.default_region_name, "Custom");

    // Verify the swap worked
    assert_eq!(schematic.get_block(10, 10, 10), Some(&dirt));
    assert_eq!(
        schematic.get_block_from_region("Main", 0, 0, 0),
        Some(&stone)
    );

    // Test swapping with non-existent region
    assert!(schematic.swap_default_region("NonExistent").is_err());
}

#[test]
fn test_set_default_region() {
    let mut schematic = UniversalSchematic::new("Test Schematic".to_string());

    // Create a new region
    let mut new_region = Region::new("NewDefault".to_string(), (5, 5, 5), (3, 3, 3));
    let gold = BlockState::new("minecraft:gold_block".to_string());
    new_region.set_block(5, 5, 5, &gold);

    // Set it as the default
    let old_default = schematic.set_default_region(new_region);

    // Check that the default region name was updated
    assert_eq!(schematic.default_region_name, "NewDefault");

    // Check that the new default region is working
    assert_eq!(schematic.get_block(5, 5, 5), Some(&gold));

    // Check that the old default was returned
    assert_eq!(old_default.name, "Main");
}

#[test]
fn test_bounding_box_and_dimensions() {
    let mut schematic = UniversalSchematic::new("Test Bounding Box".to_string());

    schematic.set_block(0, 0, 0, &BlockState::new("minecraft:stone".to_string()));
    schematic.set_block(
        4,
        4,
        4,
        &BlockState::new("minecraft:sea_lantern".to_string()),
    );

    let bbox = schematic.get_bounding_box();

    assert_eq!(bbox.min, (0, 0, 0));
    assert_eq!(bbox.max, (4, 4, 4));

    // Don't test exact dimensions as they depend on expansion strategy
    let dimensions = schematic.get_dimensions();
    assert!(dimensions.0 >= 5 && dimensions.1 >= 5 && dimensions.2 >= 5);
}
#[test]
fn test_schematic_large_coordinates() {
    let mut schematic = UniversalSchematic::new("Large Schematic".to_string());

    let far_block = BlockState::new("minecraft:diamond_block".to_string());
    assert!(schematic.set_block(1000, 1000, 1000, &far_block));
    assert_eq!(schematic.get_block(1000, 1000, 1000), Some(&far_block));

    let main_region = schematic.default_region.clone();
    assert_eq!(main_region.position, (1000, 1000, 1000));
    assert_eq!(main_region.size, (1, 1, 1));

    // Test that blocks outside the region are not present
    assert_eq!(schematic.get_block(999, 1000, 1000), None);
    assert_eq!(schematic.get_block(1002, 1000, 1000), None);
}

#[test]
fn test_schematic_region_expansion() {
    let mut schematic = UniversalSchematic::new("Expanding Schematic".to_string());

    let block1 = BlockState::new("minecraft:stone".to_string());
    let block2 = BlockState::new("minecraft:dirt".to_string());

    assert!(schematic.set_block(0, 0, 0, &block1));
    assert!(schematic.set_block(10, 20, 30, &block2));

    let main_region = schematic.get_region("Main").unwrap();
    assert_eq!(main_region.position, (0, 0, 0));

    assert_eq!(schematic.get_block(0, 0, 0), Some(&block1));
    assert_eq!(schematic.get_block(10, 20, 30), Some(&block2));
    assert_eq!(
        schematic.get_block(5, 10, 15),
        Some(&BlockState::new("minecraft:air".to_string()))
    );
}

#[test]
fn test_copy_bounded_region() {
    // Create source schematic
    let mut source = UniversalSchematic::new("Source".to_string());

    // Add some blocks in a pattern
    source.set_block(0, 0, 0, &BlockState::new("minecraft:stone".to_string()));
    source.set_block(1, 1, 1, &BlockState::new("minecraft:dirt".to_string()));
    source.set_block(
        2,
        2,
        2,
        &BlockState::new("minecraft:diamond_block".to_string()),
    );

    // Add a block entity
    let chest = BlockEntity::create_chest(
        (1, 1, 1),
        vec![ItemStack::new("minecraft:diamond", 64).with_slot(0)],
    );
    source.set_block_entity(BlockPosition { x: 1, y: 1, z: 1 }, chest);

    // Add an entity
    let entity = Entity::new("minecraft:creeper".to_string(), (1.5, 1.0, 1.5));
    source.add_entity(entity);

    // Create target schematic
    let mut target = UniversalSchematic::new("Target".to_string());

    // Define a bounding box that includes part of the pattern
    let bounds = BoundingBox::new((0, 0, 0), (1, 1, 1));

    // Copy to new position
    assert!(target
        .copy_region(&source, &bounds, (10, 10, 10), &[])
        .is_ok());

    // Verify copied blocks
    assert_eq!(
        target.get_block(10, 10, 10).unwrap().get_name(),
        "minecraft:stone"
    );
    assert_eq!(
        target.get_block(11, 11, 11).unwrap().get_name(),
        "minecraft:dirt"
    );

    // Block at (2, 2, 2) should not have been copied as it's outside bounds
    assert!(target.get_block(12, 12, 12).is_none());

    // Verify block entity was copied and moved
    assert!(target
        .get_block_entity(BlockPosition {
            x: 11,
            y: 11,
            z: 11
        })
        .is_some());

    // Verify entity was copied and moved
    assert_eq!(target.default_region.entities.len(), 1);
    assert_eq!(
        target.default_region.entities[0].position,
        (11.5, 11.0, 11.5)
    );
}

/// `stamp_box` copies whole rows per source layer; check it against the
/// straightforward per-cell definition on randomized inputs: overlapping
/// named regions (precedence), air inside visible bounds, excluded
/// states, and block entities on both sides.
#[test]
fn stamp_box_matches_per_cell_reference() {
    fn reference_stamp(
        target: &mut UniversalSchematic,
        source: &UniversalSchematic,
        bounds: &BoundingBox,
        dest: (i32, i32, i32),
        excluded: &[BlockState],
    ) {
        let mut named: Vec<_> = source.other_regions.iter().collect();
        named.sort_unstable_by(|a, b| a.0.cmp(b.0));
        let layers: Vec<&Region> = std::iter::once(&source.default_region)
            .chain(named.into_iter().map(|(_, r)| r))
            .collect();
        for x in bounds.min.0..=bounds.max.0 {
            for y in bounds.min.1..=bounds.max.1 {
                for z in bounds.min.2..=bounds.max.2 {
                    let Some(owner) = layers.iter().find(|r| {
                        r.get_tight_bounds().is_some_and(|b| b.contains((x, y, z)))
                    }) else {
                        continue;
                    };
                    let block = owner.get_block(x, y, z).unwrap().clone();
                    if excluded.contains(&block) {
                        continue;
                    }
                    let d = (
                        x - bounds.min.0 + dest.0,
                        y - bounds.min.1 + dest.1,
                        z - bounds.min.2 + dest.2,
                    );
                    target.set_block(d.0, d.1, d.2, &block);
                    target.remove_block_entity(d);
                    if let Some(be) = owner.get_block_entity(BlockPosition { x, y, z }) {
                        let mut be = be.clone();
                        be.position = d;
                        target.set_block_entity(BlockPosition { x: d.0, y: d.1, z: d.2 }, be);
                    }
                }
            }
        }
    }

    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = |n: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((seed >> 33) % n) as i32
    };
    let states = [
        "minecraft:air",
        "minecraft:stone",
        "minecraft:dirt",
        "minecraft:glass",
        "minecraft:repeater[delay=2,facing=east]",
        "minecraft:chest[facing=west]{Items:[{Slot:0b,id:\"minecraft:diamond\",Count:1b}]}",
        "minecraft:barrel{Items:[{Slot:1b,id:\"minecraft:stick\",Count:3b}]}",
    ];
    for case in 0..300 {
        let mut source = UniversalSchematic::new("src".into());
        for _ in 0..next(60) {
            let s = states[next(states.len() as u64) as usize];
            let (x, y, z) = (next(8) - 1, next(8) - 1, next(8) - 1);
            source.set_block_from_string(x, y, z, s).unwrap();
        }
        for name in ["b_named", "a_named"] {
            for _ in 0..next(30) {
                let s = states[next(states.len() as u64) as usize];
                let (x, y, z) = (next(10) - 2, next(10) - 2, next(10) - 2);
                source.try_set_block_in_region_str(name, x, y, z, s).unwrap();
            }
        }

        let mut target = UniversalSchematic::new("dst".into());
        for _ in 0..next(40) {
            let s = states[next(states.len() as u64) as usize];
            let (x, y, z) = (next(12) + 2, next(12) + 2, next(12) + 2);
            target.set_block_from_string(x, y, z, s).unwrap();
        }
        let mut expected = target.clone();

        let min = (next(10) - 3, next(10) - 3, next(10) - 3);
        let max = (min.0 + next(9), min.1 + next(9), min.2 + next(9));
        let bounds = BoundingBox::new(min, max);
        let dest = (next(10), next(10), next(10));
        let excluded: Vec<BlockState> = if case % 3 == 0 {
            vec![BlockState::new("minecraft:dirt".to_string())]
        } else if case % 3 == 1 {
            vec![BlockState::new("minecraft:air".to_string())]
        } else {
            Vec::new()
        };

        target.stamp_box(&source, &bounds, dest, &excluded).unwrap();
        reference_stamp(&mut expected, &source, &bounds, dest, &excluded);

        let (got, want) = (&target.default_region, &expected.default_region);
        let span = got.get_bounding_box().union(&want.get_bounding_box());
        for x in span.min.0..=span.max.0 {
            for y in span.min.1..=span.max.1 {
                for z in span.min.2..=span.max.2 {
                    let read = |r: &Region| {
                        r.get_block(x, y, z)
                            .map(|b| b.to_string())
                            .unwrap_or_else(|| "minecraft:air".to_string())
                    };
                    assert_eq!(read(got), read(want), "case {case} cell {:?}", (x, y, z));
                }
            }
        }
        assert_eq!(got.count_non_air_blocks(), want.count_non_air_blocks(), "case {case}");
        assert_eq!(got.get_tight_bounds(), want.get_tight_bounds(), "case {case}");
        let entities = |r: &Region| {
            r.block_entities
                .iter()
                .map(|(p, be)| (p, (be.id.clone(), (*be.nbt).clone())))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        assert!(entities(got) == entities(want), "case {case}");
    }
}

/// `total_blocks()` must equal the number of non-air cells.
fn assert_total_is_real(schematic: &UniversalSchematic, expected: usize) {
    let real = schematic
        .iter_blocks()
        .filter(|(_, block)| block.name != "minecraft:air")
        .count();
    assert_eq!(real, expected);
    assert_eq!(schematic.total_blocks(), expected as i32);
}

/// A loaded `.schem` used to keep a spare air palette entry, so the air cells
/// inside a stamped box were counted as blocks.
#[test]
fn total_blocks_matches_non_air_cells_after_stamp_box() {
    let mut built = UniversalSchematic::new("sparse".to_string());
    built.set_block_str(0, 0, 0, "minecraft:stone");
    built.set_block_str(4, 4, 4, "minecraft:dirt");
    let bytes = crate::formats::schematic::to_schematic(&built).unwrap();
    let source = crate::formats::schematic::from_schematic(&bytes).unwrap();
    assert_total_is_real(&source, 2);
    let bounds = source.default_region.get_tight_bounds().unwrap();

    // Next to the original, then over part of it with the source's air.
    let mut target = source.clone();
    target.stamp_box(&source, &bounds, (10, 0, 0), &[]).unwrap();
    assert_total_is_real(&target, 4);
    target.stamp_box(&source, &bounds, (1, 0, 0), &[]).unwrap();
    assert_total_is_real(&target, 5);
    target.stamp_box(&source, &bounds, (0, 0, 0), &[]).unwrap();
    assert_total_is_real(&target, 5);

    // Clearing a block uses the same palette lookup.
    target.set_block_str(0, 0, 0, "minecraft:air");
    assert_total_is_real(&target, 4);
}

#[test]
fn regions_with_several_used_air_entries_count_stamped_blocks() {
    let palette = ["air", "stone", "air", "dirt"].map(|n| BlockState::new(format!("minecraft:{n}")));
    let mut region = Region::new("Main".to_string(), (0, 0, 0), (1, 1, 1));
    region.palette = palette.to_vec();
    region.set_storage((0, 0, 0), (5, 1, 1), vec![1, 0, 2, 3, 2]);
    region.rebuild_palette_index();
    region.rescan_content();

    let mut schematic = UniversalSchematic::new("duplicates".to_string());
    assert!(schematic.add_region(region));
    assert_total_is_real(&schematic, 2);
    let source = schematic.clone();
    schematic
        .stamp_box(&source, &BoundingBox::new((0, 0, 0), (4, 0, 0)), (0, 2, 0), &[])
        .unwrap();
    assert_total_is_real(&schematic, 4);
    assert_eq!(schematic.get_block(3, 2, 0).unwrap().name, "minecraft:dirt");
}

#[test]
fn set_blocks_from_string_matches_per_position_calls() {
    let mut seed = 0x51_7cc1_b727_220au64;
    let mut next = |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((seed >> 33) % n) as i32
    };
    let strings = [
        "minecraft:air",
        "minecraft:stone",
        "minecraft:repeater[delay=3,facing=north]",
        "minecraft:chest[facing=west]{Items:[{Slot:0b,id:\"minecraft:diamond\",Count:1b}]}",
        "minecraft:jukebox{RecordItem:{id:\"minecraft:music_disc_cat\",Count:1b}}",
    ];
    for case in 0..200 {
        let mut base = UniversalSchematic::new("b".into());
        for _ in 0..next(30) {
            let s = strings[next(strings.len() as u64) as usize];
            base.set_block_from_string(next(10), next(10), next(10), s).unwrap();
        }
        let positions: Vec<(i32, i32, i32)> = (0..next(40))
            .map(|_| (next(14) - 2, next(14) - 2, next(14) - 2))
            .collect();
        let s = strings[next(strings.len() as u64) as usize];

        let mut batched = base.clone();
        batched.set_blocks_from_string(&positions, s).unwrap();
        let mut looped = base.clone();
        for &(x, y, z) in &positions {
            looped.set_block_from_string(x, y, z, s).unwrap();
        }
        assert_same_default_region(&batched, &looped, case);

        let indices: Vec<u32> =
            positions.iter().map(|_| next(strings.len() as u64) as u32).collect();
        let mut indexed = base.clone();
        indexed.set_blocks_indexed(&positions, &indices, &strings).unwrap();
        let mut looped = base;
        for (&(x, y, z), &i) in positions.iter().zip(&indices) {
            looped.set_block_from_string(x, y, z, strings[i as usize]).unwrap();
        }
        assert_same_default_region(&indexed, &looped, case);
    }
}

fn assert_same_default_region(a: &UniversalSchematic, b: &UniversalSchematic, case: i32) {
    let (a, b) = (&a.default_region, &b.default_region);
    let span = a.get_bounding_box().union(&b.get_bounding_box());
    for x in span.min.0..=span.max.0 {
        for y in span.min.1..=span.max.1 {
            for z in span.min.2..=span.max.2 {
                let read = |r: &Region| {
                    r.get_block(x, y, z)
                        .map(|b| b.to_string())
                        .unwrap_or_else(|| "minecraft:air".to_string())
                };
                assert_eq!(read(a), read(b), "case {case} at {:?}", (x, y, z));
            }
        }
    }
    assert_eq!(a.count_non_air_blocks(), b.count_non_air_blocks(), "case {case}");
    assert_eq!(a.get_tight_bounds(), b.get_tight_bounds(), "case {case}");
    let entities = |r: &Region| {
        r.block_entities
            .iter()
            .map(|(p, be)| (p, (be.position, be.id.clone(), (*be.nbt).clone())))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    assert!(entities(a) == entities(b), "case {case}");
}

#[test]
fn test_copy_region_excluded_blocks() {
    // Create source schematic
    let mut source = UniversalSchematic::new("Source".to_string());

    // Add blocks in a pattern including blocks we'll want to exclude
    let stone = BlockState::new("minecraft:stone".to_string());
    let dirt = BlockState::new("minecraft:dirt".to_string());
    let diamond = BlockState::new("minecraft:diamond_block".to_string());
    let gold = BlockState::new("minecraft:gold_block".to_string());

    // Create a 2x2x2 cube with different blocks
    source.set_block(0, 0, 0, &stone);
    source.set_block(0, 1, 0, &dirt);
    source.set_block(1, 0, 0, &diamond);
    source.set_block(1, 1, 0, &dirt);

    // Create target schematic and preload the cells covered by exclusions.
    let mut target = UniversalSchematic::new("Target".to_string());
    target.set_block(10, 10, 10, &gold);
    target.set_block(11, 10, 10, &gold);

    // Define bounds that include all blocks
    let bounds = BoundingBox::new((0, 0, 0), (1, 1, 0));

    // List of blocks to exclude (stone and diamond)
    let excluded_blocks = vec![stone.clone(), diamond.clone()];

    // Copy region with exclusions to position (10, 10, 10)
    assert!(target
        .copy_region(&source, &bounds, (10, 10, 10), &excluded_blocks)
        .is_ok());

    // Test some specific positions
    // Where dirt blocks were in source (should be copied)
    assert_eq!(
        target.get_block(10, 11, 10),
        Some(&dirt),
        "Dirt block should be copied at (10, 11, 10)"
    );
    assert_eq!(
        target.get_block(11, 11, 10),
        Some(&dirt),
        "Dirt block should be copied at (11, 11, 10)"
    );

    // Excluded source cells preserve existing destination content.
    assert_eq!(
        target.get_block(10, 10, 10),
        Some(&gold),
        "Stone exclusion should preserve the destination"
    );
    assert_eq!(
        target.get_block(11, 10, 10),
        Some(&gold),
        "Diamond exclusion should preserve the destination"
    );

    // Count the total number of dirt blocks
    let dirt_blocks: Vec<_> = target
        .get_blocks()
        .into_iter()
        .filter(|b| b == &dirt)
        .collect();

    assert_eq!(dirt_blocks.len(), 2, "Should have exactly 2 dirt blocks");
}
#[test]
fn test_schematic_negative_coordinates() {
    let mut schematic = UniversalSchematic::new("Negative Coordinates Schematic".to_string());

    let neg_block = BlockState::new("minecraft:emerald_block".to_string());
    assert!(schematic.set_block(-10, -10, -10, &neg_block));
    assert_eq!(schematic.get_block(-10, -10, -10), Some(&neg_block));

    let main_region = schematic.get_region("Main").unwrap();
    assert!(
        main_region.position.0 <= -10
            && main_region.position.1 <= -10
            && main_region.position.2 <= -10
    );
}

#[test]
fn test_entity_operations() {
    let mut schematic = UniversalSchematic::new("Test Schematic".to_string());

    let entity = Entity::new("minecraft:creeper".to_string(), (10.5, 65.0, 20.5))
        .with_nbt_data("Fuse".to_string(), "30".to_string());

    assert!(schematic.add_entity(entity.clone()));

    assert_eq!(schematic.default_region.entities.len(), 1);
    assert_eq!(schematic.default_region.entities[0], entity);

    let removed_entity = schematic.remove_entity(0).unwrap();
    assert_eq!(removed_entity, entity);

    assert_eq!(schematic.default_region.entities.len(), 0);
}

#[test]
fn get_entities_as_list_includes_non_default_regions() {
    // Regression: a multi-region .litematic can put its entity in a region
    // other than the (HashMap-arbitrary) default one. get_entities_as_list —
    // which the WASM `get_entities()` exporter relies on — must enumerate
    // every region, or the entity is silently (and non-deterministically)
    // dropped on load. See formats/litematic.rs region parsing.
    let mut schematic = UniversalSchematic::new("Multi".to_string());
    // Default region stays empty (like a "lever" sub-region with no entities).
    let mut other = Region::new("with_entity".to_string(), (0, 0, 0), (4, 4, 4));
    other.add_entity(Entity::new("minecraft:boat".to_string(), (1.5, 0.0, 1.5)));
    assert!(schematic.add_region(other));

    assert_eq!(schematic.default_region.entities.len(), 0);
    let all = schematic.get_entities_as_list();
    assert_eq!(
        all.len(),
        1,
        "entity in a non-default region must be listed"
    );
    assert_eq!(all[0].id, "minecraft:boat");
}

#[test]
fn test_block_entity_operations() {
    let mut schematic = UniversalSchematic::new("Test Schematic".to_string());

    let chest = BlockEntity::create_chest(
        (5, 10, 15),
        vec![ItemStack::new("minecraft:diamond", 64).with_slot(0)],
    );

    assert!(schematic.add_block_entity(chest.clone()));

    assert_eq!(schematic.default_region.block_entities.len(), 1);
    assert_eq!(
        schematic.default_region.block_entities.get(&(5, 10, 15)),
        Some(&chest)
    );

    let removed_block_entity = schematic.remove_block_entity((5, 10, 15)).unwrap();
    assert_eq!(removed_block_entity, chest);

    assert_eq!(schematic.default_region.block_entities.len(), 0);
}

#[test]
fn test_block_entity_helper_operations() {
    let mut schematic = UniversalSchematic::new("Test Schematic".to_string());

    let diamond = ItemStack::new("minecraft:diamond", 64).with_slot(0);
    let chest = BlockEntity::create_chest((5, 10, 15), vec![diamond]);

    assert!(schematic.add_block_entity(chest.clone()));

    assert_eq!(schematic.default_region.block_entities.len(), 1);
    assert_eq!(
        schematic.default_region.block_entities.get(&(5, 10, 15)),
        Some(&chest)
    );

    let removed_block_entity = schematic.remove_block_entity((5, 10, 15)).unwrap();
    assert_eq!(removed_block_entity, chest);

    assert_eq!(schematic.default_region.block_entities.len(), 0);
}

#[test]
fn test_block_entity_in_region_operations() {
    let mut schematic = UniversalSchematic::new("Test Schematic".to_string());

    let chest = BlockEntity::create_chest(
        (5, 10, 15),
        vec![ItemStack::new("minecraft:diamond", 64).with_slot(0)],
    );
    assert!(schematic.add_block_entity_in_region("Main", chest.clone()));

    assert_eq!(schematic.default_region.block_entities.len(), 1);
    assert_eq!(
        schematic.default_region.block_entities.get(&(5, 10, 15)),
        Some(&chest)
    );

    let removed_block_entity = schematic
        .remove_block_entity_in_region("Main", (5, 10, 15))
        .unwrap();
    assert_eq!(removed_block_entity, chest);

    assert_eq!(schematic.default_region.block_entities.len(), 0);
}

#[test]
fn test_set_block_from_string() {
    let mut schematic = UniversalSchematic::new("Test".to_string());

    // Test simple block
    assert!(schematic
        .set_block_from_string(0, 0, 0, "minecraft:stone")
        .unwrap());

    // Test block with properties
    assert!(schematic
        .set_block_from_string(1, 0, 0, "minecraft:chest[facing=north]")
        .unwrap());

    // Test container with items
    let barrel_str = r#"minecraft:barrel[facing=up]{CustomName:'{"text":"Storage"}',Items:[{Count:64b,Slot:0b,id:"minecraft:redstone"}]}"#;
    assert!(schematic
        .set_block_from_string(2, 0, 0, barrel_str)
        .unwrap());

    // Verify the blocks were set correctly
    assert_eq!(
        schematic.get_block(0, 0, 0).unwrap().get_name(),
        "minecraft:stone"
    );
    assert_eq!(
        schematic.get_block(1, 0, 0).unwrap().get_name(),
        "minecraft:chest"
    );
    assert_eq!(
        schematic.get_block(2, 0, 0).unwrap().get_name(),
        "minecraft:barrel"
    );

    // Verify container contents
    let barrel_entity = schematic
        .get_block_entity(BlockPosition { x: 2, y: 0, z: 0 })
        .unwrap();
    let items = barrel_entity.nbt.get("Items").unwrap();
    if let NbtValue::List(items) = items {
        assert_eq!(items.len(), 1);
        if let NbtValue::Compound(item) = &items[0] {
            assert_eq!(
                item.get("id").unwrap(),
                &NbtValue::String("minecraft:redstone".to_string())
            );
            // Modern format uses lowercase 'count' as Int
            assert_eq!(item.get("count").unwrap(), &NbtValue::Int(64));
            assert_eq!(item.get("Slot").unwrap(), &NbtValue::Byte(0));
        } else {
            panic!("Expected compound NBT value");
        }
    } else {
        panic!("Expected list of items");
    }
}

#[test]
fn test_region_palette_operations() {
    let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));

    let stone = BlockState::new("minecraft:stone".to_string());
    let dirt = BlockState::new("minecraft:dirt".to_string());

    region.set_block(0, 0, 0, &stone);
    region.set_block(0, 1, 0, &dirt);
    region.set_block(1, 0, 0, &stone);

    assert_eq!(region.get_block(0, 0, 0), Some(&stone));
    assert_eq!(region.get_block(0, 1, 0), Some(&dirt));
    assert_eq!(region.get_block(1, 0, 0), Some(&stone));
    assert_eq!(
        region.get_block(1, 1, 1),
        Some(&BlockState::new("minecraft:air".to_string()))
    );

    // Check the palette size
    assert_eq!(region.palette.len(), 3); // air, stone, dirt
}

#[test]
fn test_nbt_serialization_deserialization() {
    let mut schematic = UniversalSchematic::new("Test Schematic".to_string());

    // Add some blocks and entities
    schematic.set_block(0, 0, 0, &BlockState::new("minecraft:stone".to_string()));
    schematic.set_block(1, 1, 1, &BlockState::new("minecraft:dirt".to_string()));
    schematic.add_entity(Entity::new(
        "minecraft:creeper".to_string(),
        (0.5, 0.0, 0.5),
    ));

    // Serialize to NBT
    let nbt = schematic.to_nbt();

    // Write NBT to a buffer
    let mut buffer = Vec::new();
    write_nbt(
        &mut buffer,
        None,
        &nbt,
        quartz_nbt::io::Flavor::Uncompressed,
    )
    .unwrap();

    // Read NBT from the buffer
    let read = crate::nbt::io::read_nbt(&mut Cursor::new(buffer), crate::nbt::Endian::Big).unwrap();
    let NbtValue::Compound(read) = read else {
        panic!("the root is a compound");
    };

    // Deserialize from NBT
    let deserialized_schematic = UniversalSchematic::from_nbt(read.into_quartz_nbt()).unwrap();

    // Compare original and deserialized schematics
    assert_eq!(schematic.metadata, deserialized_schematic.metadata);
    assert_eq!(
        schematic.other_regions.len(),
        deserialized_schematic.other_regions.len()
    );

    // Check if blocks are correctly deserialized
    assert_eq!(
        schematic.get_block(0, 0, 0),
        deserialized_schematic.get_block(0, 0, 0)
    );
    assert_eq!(
        schematic.get_block(1, 1, 1),
        deserialized_schematic.get_block(1, 1, 1)
    );

    // Check if entities are correctly deserialized
    let original_entities = schematic.default_region.entities.clone();
    let deserialized_entities = deserialized_schematic.default_region.entities.clone();
    assert_eq!(original_entities, deserialized_entities);

    // Check if palettes are correctly deserialized
    let original_palette = schematic.default_region.get_palette_nbt().clone();
    let deserialized_palette = deserialized_schematic
        .default_region
        .get_palette_nbt()
        .clone();
    assert_eq!(original_palette, deserialized_palette);
}

#[test]
fn test_multiple_region_merging() {
    let mut schematic = UniversalSchematic::new("Test Schematic".to_string());

    let mut region1 = Region::new("Region1".to_string(), (0, 0, 0), (2, 2, 2));
    let mut region2 = Region::new("Region4".to_string(), (0, 0, 0), (-2, -2, -2));

    // Add some blocks to the regions
    region1.set_block(0, 0, 0, &BlockState::new("minecraft:stone".to_string()));
    region1.set_block(1, 1, 1, &BlockState::new("minecraft:dirt".to_string()));
    region2.set_block(
        0,
        -1,
        -1,
        &BlockState::new("minecraft:gold_block".to_string()),
    );

    // Add a block to the default region
    schematic.set_block(
        2,
        2,
        2,
        &BlockState::new("minecraft:diamond_block".to_string()),
    );

    schematic.add_region(region1);
    schematic.add_region(region2);

    let merged_region = schematic.get_merged_region();

    assert_eq!(merged_region.count_blocks(), 4); // 3 from added regions + 1 from default
    assert_eq!(
        merged_region.get_block(0, 0, 0),
        Some(&BlockState::new("minecraft:stone".to_string()))
    );
    assert_eq!(
        merged_region.get_block(1, 1, 1),
        Some(&BlockState::new("minecraft:dirt".to_string()))
    );
    assert_eq!(
        merged_region.get_block(2, 2, 2),
        Some(&BlockState::new("minecraft:diamond_block".to_string()))
    );
}

#[test]
fn test_calculate_items_for_signal() {
    assert_eq!(UniversalSchematic::calculate_items_for_signal(0), 0);
    assert_eq!(UniversalSchematic::calculate_items_for_signal(1), 1);
    assert_eq!(UniversalSchematic::calculate_items_for_signal(15), 1728); // Full barrel
}

#[test]
fn test_content_shorthands_create_block_entities_and_jukebox_state() {
    assert!(UniversalSchematic::parse_block_string("minecraft:chest{items=[diamond]").is_err());
    assert!(UniversalSchematic::parse_block_string(
        "minecraft:chest[facing=north{items=[diamond]}"
    )
    .is_err());
    assert!(UniversalSchematic::parse_block_string("minecraft:stone}").is_err());
    assert!(UniversalSchematic::parse_block_string("minecraft:stone[=north]").is_err());
    assert!(
        UniversalSchematic::parse_block_string("minecraft:stone[facing=north=extra]").is_err()
    );

    let mut invalid = UniversalSchematic::new("Invalid".to_string());
    assert!(invalid
        .try_set_block_str(0, 0, 0, "minecraft:chest{signal=bogus}")
        .is_err());
    assert!(!invalid.set_block_str(0, 0, 0, "minecraft:chest{signal=bogus}"));
    assert_ne!(
        invalid.get_block(0, 0, 0).map(BlockState::get_name),
        Some("minecraft:chest")
    );
    assert!(invalid
        .get_block_entity(BlockPosition { x: 0, y: 0, z: 0 })
        .is_none());

    let mut schematic = UniversalSchematic::new("Contents".to_string());
    schematic
        .set_block_from_string(0, 0, 0, "minecraft:chest{items=[diamond*64,emerald*12]}")
        .unwrap();
    schematic
        .set_block_from_string(1, 0, 0, "minecraft:jukebox{record=pigstep}")
        .unwrap();

    let chest = schematic
        .get_block_entity(BlockPosition { x: 0, y: 0, z: 0 })
        .unwrap();
    let Some(NbtValue::List(items)) = chest.nbt.get("Items") else {
        panic!("chest must contain an Items list");
    };
    assert_eq!(items.len(), 2);

    let jukebox = schematic.get_block(1, 0, 0).unwrap();
    assert_eq!(
        jukebox.get_property("has_record"),
        Some(&SmolStr::from("true"))
    );
    let jukebox_entity = schematic
        .get_block_entity(BlockPosition { x: 1, y: 0, z: 0 })
        .unwrap();
    let Some(NbtValue::Compound(record)) = jukebox_entity.nbt.get("RecordItem") else {
        panic!("jukebox must contain a RecordItem compound");
    };
    assert_eq!(
        record.get("id"),
        Some(&NbtValue::String(
            "minecraft:music_disc_pigstep".to_string()
        ))
    );

    schematic
        .set_block_from_string(2, 0, 0, "minecraft:jukebox[has_record=true]{signal=0}")
        .unwrap();
    assert_eq!(
        schematic
            .get_block(2, 0, 0)
            .unwrap()
            .get_property("has_record"),
        Some(&SmolStr::from("false"))
    );
    assert!(schematic
        .get_block_entity(BlockPosition { x: 2, y: 0, z: 0 })
        .is_none());

    schematic
        .set_block_from_string(5, 0, 0, "minecraft:jukebox{record=pigstep}")
        .unwrap();
    assert!(schematic
        .get_block_entity(BlockPosition { x: 5, y: 0, z: 0 })
        .is_some());
    schematic
        .set_block_from_string(5, 0, 0, "minecraft:jukebox{signal=0}")
        .unwrap();
    assert_eq!(
        schematic
            .get_block(5, 0, 0)
            .unwrap()
            .get_property("has_record"),
        Some(&SmolStr::from("false"))
    );
    assert!(schematic
        .get_block_entity(BlockPosition { x: 5, y: 0, z: 0 })
        .is_none());

    schematic
        .set_block_from_string(6, 0, 0, "minecraft:chest{items=[diamond]}")
        .unwrap();
    assert!(schematic
        .get_block_entity(BlockPosition { x: 6, y: 0, z: 0 })
        .is_some());
    assert!(schematic.set_block_str(6, 0, 0, "minecraft:stone"));
    assert!(schematic
        .get_block_entity(BlockPosition { x: 6, y: 0, z: 0 })
        .is_none());

    schematic
        .set_block_from_string(3, 0, 0, "mod:jukebox[has_record=true]")
        .unwrap();
    assert_eq!(
        schematic
            .get_block(3, 0, 0)
            .unwrap()
            .get_property("has_record"),
        Some(&SmolStr::from("true")),
        "custom ids containing jukebox must not receive vanilla synchronization"
    );
}

#[test]
fn test_barrel_signal_strength() {
    let mut schematic = UniversalSchematic::new("Test".to_string());

    // Test simple signal strength
    let barrel_str = "minecraft:barrel{signal=13}";
    assert!(schematic
        .set_block_from_string(0, 0, 0, barrel_str)
        .unwrap());

    // log the palette for debugging
    println!("Palette: {:?}", schematic.default_region.palette);
    println!(
        "Block Entities: {:?}",
        schematic.default_region.block_entities
    );

    let barrel_entity = schematic
        .get_block_entity(BlockPosition { x: 0, y: 0, z: 0 })
        .unwrap();
    let items = barrel_entity.nbt.get("Items").unwrap();
    println!("Items NBT: {:?}", items);
    if let NbtValue::List(items) = items {
        // Calculate expected total items
        let mut total_items = 0;
        for item in items {
            if let NbtValue::Compound(item_map) = item {
                // Check for modern format: lowercase 'count' as Int (1.20.5+)
                if let Some(NbtValue::Int(count)) = item_map.get("count") {
                    total_items += *count as u32;
                }
                // Also check for legacy format: uppercase 'Count' as Byte (backward compatibility)
                else if let Some(NbtValue::Byte(count)) = item_map.get("Count") {
                    total_items += *count as u32;
                }
            }
        }

        // Verify the total items matches what's needed for signal strength 13
        let expected_items = UniversalSchematic::calculate_items_for_signal(13);
        assert_eq!(total_items, expected_items);
    }

    // Test invalid signal strength
    let invalid_barrel = "minecraft:barrel{signal=16}";
    assert!(schematic
        .set_block_from_string(1, 0, 0, invalid_barrel)
        .is_err());
}

#[test]
fn test_barrel_with_properties_and_signal() {
    let mut schematic = UniversalSchematic::new("Test".to_string());

    let barrel_str = "minecraft:barrel[facing=up]{signal=7}";
    assert!(schematic
        .set_block_from_string(0, 0, 0, barrel_str)
        .unwrap());

    // Verify the block state properties
    let block = schematic.get_block(0, 0, 0).unwrap();
    assert_eq!(block.get_property("facing"), Some(&SmolStr::from("up")));

    // Verify the signal strength items
    let barrel_entity = schematic
        .get_block_entity(BlockPosition { x: 0, y: 0, z: 0 })
        .unwrap();
    let items = barrel_entity.nbt.get("Items").unwrap();
    if let NbtValue::List(items) = items {
        let mut total_items = 0;
        for item in items {
            if let NbtValue::Compound(item_map) = item {
                // Check for modern format: lowercase 'count' as Int (1.20.5+)
                if let Some(NbtValue::Int(count)) = item_map.get("count") {
                    total_items += *count as u32;
                }
                // Also check for legacy format: uppercase 'Count' as Byte (backward compatibility)
                else if let Some(NbtValue::Byte(count)) = item_map.get("Count") {
                    total_items += *count as u32;
                }
            }
        }
        let expected_items = UniversalSchematic::calculate_items_for_signal(7);
        assert_eq!(total_items, expected_items);
    }
}

#[test]
fn test_chunk_consistency() {
    let mut schematic = UniversalSchematic::new("Chunk Test".to_string());

    // Add some non-air blocks in a pattern
    for x in 0..10 {
        for y in 0..10 {
            for z in 0..10 {
                if (x + y + z) % 3 == 0 {
                    // Only set some blocks, not all
                    schematic.set_block(
                        x,
                        y,
                        z,
                        &BlockState::new("minecraft:stone".to_string()),
                    );
                }
            }
        }
    }

    let chunk_width = 16;
    let chunk_height = 16;
    let chunk_length = 16;

    // Count chunks using both methods
    let chunks: Vec<_> = schematic
        .iter_chunks(
            chunk_width,
            chunk_height,
            chunk_length,
            Some(ChunkLoadingStrategy::BottomUp),
        )
        .collect();

    let chunks_indices: Vec<_> = schematic
        .iter_chunks_indices(
            chunk_width,
            chunk_height,
            chunk_length,
            Some(ChunkLoadingStrategy::BottomUp),
        )
        .collect();

    // They should now be equal since both exclude air blocks
    assert_eq!(
        chunks.len(),
        chunks_indices.len(),
        "Chunk counts should be consistent between iter_chunks and iter_chunks_indices"
    );

    // Verify both methods return the same number of non-empty chunks
    assert!(
        !chunks.is_empty(),
        "Should have at least one chunk with blocks"
    );
    assert_eq!(
        chunks.len(),
        1,
        "Should have exactly one chunk for this small test case"
    );
}

#[test]
fn test_exact_chunk_dimensions() {
    // Test case 1: 16x16x16 cube with 16x16x16 chunks should produce exactly 1 chunk
    let mut schematic = UniversalSchematic::new("Exact Chunk Test".to_string());

    // Fill a 16x16x16 cube with blocks
    for x in 0..16 {
        for y in 0..16 {
            for z in 0..16 {
                schematic.set_block(x, y, z, &BlockState::new("minecraft:stone".to_string()));
            }
        }
    }

    let chunks: Vec<_> = schematic.iter_chunks(16, 16, 16, None).collect();
    let chunks_indices: Vec<_> = schematic.iter_chunks_indices(16, 16, 16, None).collect();

    assert_eq!(
        chunks.len(),
        1,
        "16x16x16 cube with 16x16x16 chunks should produce exactly 1 chunk"
    );
    assert_eq!(
        chunks_indices.len(),
        1,
        "iter_chunks_indices should also produce exactly 1 chunk"
    );
    assert_eq!(
        chunks[0].chunk_x, 0,
        "Chunk should be at coordinate (0, 0, 0)"
    );
    assert_eq!(
        chunks[0].chunk_y, 0,
        "Chunk should be at coordinate (0, 0, 0)"
    );
    assert_eq!(
        chunks[0].chunk_z, 0,
        "Chunk should be at coordinate (0, 0, 0)"
    );

    // Test case 2: 64x16x16 cube with 16x16x16 chunks should produce exactly 4 chunks
    let mut schematic2 = UniversalSchematic::new("4 Chunk Test".to_string());

    // Fill a 64x16x16 cube with blocks
    for x in 0..64 {
        for y in 0..16 {
            for z in 0..16 {
                schematic2.set_block(x, y, z, &BlockState::new("minecraft:stone".to_string()));
            }
        }
    }

    let chunks2: Vec<_> = schematic2.iter_chunks(16, 16, 16, None).collect();
    let chunks_indices2: Vec<_> = schematic2.iter_chunks_indices(16, 16, 16, None).collect();

    assert_eq!(
        chunks2.len(),
        4,
        "64x16x16 cube with 16x16x16 chunks should produce exactly 4 chunks"
    );
    assert_eq!(
        chunks_indices2.len(),
        4,
        "iter_chunks_indices should also produce exactly 4 chunks"
    );

    // Verify chunk coordinates are correct (should be at x=0,1,2,3 and y=0, z=0)
    let mut chunk_x_coords: Vec<i32> = chunks2.iter().map(|c| c.chunk_x).collect();
    chunk_x_coords.sort_unstable();
    assert_eq!(
        chunk_x_coords,
        vec![0, 1, 2, 3],
        "Chunks should be at x coordinates 0, 1, 2, 3"
    );

    // All chunks should be at y=0, z=0
    for chunk in &chunks2 {
        assert_eq!(chunk.chunk_y, 0, "All chunks should be at y=0");
        assert_eq!(chunk.chunk_z, 0, "All chunks should be at z=0");
    }

    // Test case 3: 32x32x32 cube with 16x16x16 chunks should produce exactly 8 chunks
    let mut schematic3 = UniversalSchematic::new("8 Chunk Test".to_string());

    // Fill a 32x32x32 cube with blocks
    for x in 0..32 {
        for y in 0..32 {
            for z in 0..32 {
                schematic3.set_block(x, y, z, &BlockState::new("minecraft:stone".to_string()));
            }
        }
    }

    let chunks3: Vec<_> = schematic3.iter_chunks(16, 16, 16, None).collect();
    let chunks_indices3: Vec<_> = schematic3.iter_chunks_indices(16, 16, 16, None).collect();

    assert_eq!(
        chunks3.len(),
        8,
        "32x32x32 cube with 16x16x16 chunks should produce exactly 8 chunks"
    );
    assert_eq!(
        chunks_indices3.len(),
        8,
        "iter_chunks_indices should also produce exactly 8 chunks"
    );

    // Test case 4: Sparse blocks should still chunk correctly
    let mut schematic4 = UniversalSchematic::new("Sparse Chunk Test".to_string());

    // Place blocks only at corners of a 32x32x32 space
    schematic4.set_block(0, 0, 0, &BlockState::new("minecraft:stone".to_string()));
    schematic4.set_block(31, 0, 0, &BlockState::new("minecraft:stone".to_string()));
    schematic4.set_block(0, 31, 0, &BlockState::new("minecraft:stone".to_string()));
    schematic4.set_block(0, 0, 31, &BlockState::new("minecraft:stone".to_string()));
    schematic4.set_block(31, 31, 31, &BlockState::new("minecraft:stone".to_string()));

    let chunks4: Vec<_> = schematic4.iter_chunks(16, 16, 16, None).collect();
    let chunks_indices4: Vec<_> = schematic4.iter_chunks_indices(16, 16, 16, None).collect();

    // Should have chunks at different coordinates due to sparse placement
    assert_eq!(
        chunks4.len(),
        chunks_indices4.len(),
        "Both methods should produce same number of chunks for sparse blocks"
    );
    assert!(
        chunks4.len() <= 8,
        "Should not exceed 8 chunks for blocks in 32x32x32 space"
    );
    assert!(
        !chunks4.is_empty(),
        "Should have at least one chunk with blocks"
    );
}

#[test]
fn test_set_block_with_nbt_sign() {
    let mut schematic = UniversalSchematic::new("test_schematic".to_string());
    let mut nbt = HashMap::new();
    nbt.insert("Text1".to_string(), r#"{"text":"Hello"}"#.to_string());
    nbt.insert("Text2".to_string(), r#"{"text":"World"}"#.to_string());
    nbt.insert("Text3".to_string(), r#"{"text":"Line 3"}"#.to_string());
    nbt.insert("Text4".to_string(), r#"{"text":"Line 4"}"#.to_string());

    let result = schematic.set_block_with_nbt(0, 1, 0, "minecraft:oak_sign[rotation=0]", nbt);
    assert!(result.is_ok());

    // Verify block was set
    let block = schematic.get_block(0, 1, 0);
    assert!(block.is_some());
    assert_eq!(block.unwrap().name, "minecraft:oak_sign");

    // Verify block entity was created
    let entity = schematic.get_block_entity(BlockPosition { x: 0, y: 1, z: 0 });
    assert!(entity.is_some());

    let entity = entity.unwrap();
    assert_eq!(entity.id, "minecraft:oak_sign");
    assert!(entity.nbt.get("Text1").is_some());
    assert!(entity.nbt.get("Text2").is_some());
}

#[test]
fn test_set_block_with_nbt_chest() {
    let mut schematic = UniversalSchematic::new("test_schematic".to_string());
    let mut nbt = HashMap::new();
    nbt.insert(
        "CustomName".to_string(),
        r#"{"text":"My Chest"}"#.to_string(),
    );
    nbt.insert("Lock".to_string(), "secret_key".to_string());

    let result = schematic.set_block_with_nbt(5, 2, 3, "minecraft:chest[facing=north]", nbt);
    assert!(result.is_ok());

    // Verify block was set
    let block = schematic.get_block(5, 2, 3);
    assert!(block.is_some());
    assert_eq!(block.unwrap().name, "minecraft:chest");

    // Verify block entity
    let entity = schematic.get_block_entity(BlockPosition { x: 5, y: 2, z: 3 });
    assert!(entity.is_some());

    let entity = entity.unwrap();
    assert_eq!(entity.id, "minecraft:chest");
    assert!(entity.nbt.get("CustomName").is_some());
    assert!(entity.nbt.get("Lock").is_some());
}

#[test]
fn test_set_block_with_nbt_furnace() {
    let mut schematic = UniversalSchematic::new("test_schematic".to_string());
    let mut nbt = HashMap::new();
    nbt.insert("BurnTime".to_string(), "200".to_string());
    nbt.insert("CookTime".to_string(), "100".to_string());

    let result = schematic.set_block_with_nbt(10, 5, 10, "minecraft:furnace[lit=true]", nbt);
    assert!(result.is_ok());

    // Verify block entity has numeric NBT values
    let entity = schematic.get_block_entity(BlockPosition { x: 10, y: 5, z: 10 });
    assert!(entity.is_some());

    let entity = entity.unwrap();
    assert!(entity.nbt.get("BurnTime").is_some());
    assert!(entity.nbt.get("CookTime").is_some());
}

#[test]
fn test_set_block_with_nbt_empty_nbt() {
    let mut schematic = UniversalSchematic::new("test_schematic".to_string());
    let nbt = HashMap::new();

    let result = schematic.set_block_with_nbt(0, 0, 0, "minecraft:stone", nbt);
    assert!(result.is_ok());

    // Verify block was set
    let block = schematic.get_block(0, 0, 0);
    assert!(block.is_some());
    assert_eq!(block.unwrap().name, "minecraft:stone");

    // Should still create a block entity (even if empty)
    let entity = schematic.get_block_entity(BlockPosition { x: 0, y: 0, z: 0 });
    assert!(entity.is_some());
}

#[test]
fn test_set_block_with_nbt_multiple_blocks() {
    let mut schematic = UniversalSchematic::new("test_schematic".to_string());

    // Set multiple signs with different NBT data
    for i in 0..3 {
        let mut nbt = HashMap::new();
        nbt.insert("Text1".to_string(), format!(r#"{{"text":"Sign {i}"}}"#));

        let result = schematic.set_block_with_nbt(i, 0, 0, "minecraft:oak_sign", nbt);
        assert!(result.is_ok());
    }

    // Verify all blocks and entities were created
    for i in 0..3 {
        let block = schematic.get_block(i, 0, 0);
        assert!(block.is_some());

        let entity = schematic.get_block_entity(BlockPosition { x: i, y: 0, z: 0 });
        assert!(entity.is_some());
        assert!(entity.unwrap().nbt.get("Text1").is_some());
    }
}

#[test]
#[allow(clippy::approx_constant)]
fn test_parse_nbt_value() {
    // Test JSON string (should stay as string)
    let json_value = UniversalSchematic::parse_nbt_value(r#"{"text":"Hello"}"#);
    match json_value {
        NbtValue::String(s) => assert!(s.contains("Hello")),
        _ => panic!("Expected String variant for JSON"),
    }

    // Test integer
    let int_value = UniversalSchematic::parse_nbt_value("42");
    match int_value {
        NbtValue::Int(i) => assert_eq!(i, 42),
        _ => panic!("Expected Int variant"),
    }

    // Test float
    let float_value = UniversalSchematic::parse_nbt_value("3.14");
    match float_value {
        NbtValue::Float(f) => assert!((f - 3.14).abs() < 0.01),
        _ => panic!("Expected Float variant"),
    }

    // Test boolean
    let bool_value = UniversalSchematic::parse_nbt_value("true");
    match bool_value {
        NbtValue::Byte(b) => assert_eq!(b, 1),
        _ => panic!("Expected Byte variant for boolean"),
    }

    // Test plain string
    let string_value = UniversalSchematic::parse_nbt_value("plain text");
    match string_value {
        NbtValue::String(s) => assert_eq!(s, "plain text"),
        _ => panic!("Expected String variant"),
    }
}
