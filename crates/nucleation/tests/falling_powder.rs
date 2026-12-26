//! Dry concrete powder in saves from Java 1.21.6–8.
#![cfg(feature = "mc-tick")]

use mc_tick::{Pos, Simulation, StateId};
use nucleation::tick::{from_schematic, TickSettleMode};
use nucleation::UniversalSchematic;

fn column(with_floor: bool) -> Simulation {
    let mut s = UniversalSchematic::new("powder".into());
    s.metadata.source_data_version = Some(4440);
    s.set_block_str(1, 0, 0, "minecraft:stone");
    if with_floor {
        s.set_block_str(0, 0, 0, "minecraft:stone");
    }
    s.set_block_str(0, 1, 0, "minecraft:stone");
    s.set_block_str(0, 2, 0, "minecraft:magenta_concrete_powder");
    s.set_block_str(0, 3, 0, "minecraft:white_concrete_powder");
    let mut sim = from_schematic(&s, TickSettleMode::InWorld, Pos::new(0, 0, 0), &[]).unwrap();
    sim.place_block(Pos::new(0, 1, 0), StateId::AIR);
    sim
}

#[test]
fn dry_column_falls_after_two_ticks_and_lands_in_order() {
    let mut sim = column(true);
    sim.step();
    assert_eq!(sim.entity_bodies().len(), 0);
    sim.step();
    assert_eq!(sim.entity_bodies().len(), 1);
    let block = &sim.entity_bodies()[0];
    assert_eq!(block.kind, "minecraft:falling_block");
    assert_eq!(block.min[1], 1.96);
    let checkpoint = sim.checkpoint();
    for _ in 0..2 {
        sim.run(5);
        assert_eq!(sim.entity_bodies().len(), 2);
        assert!(!sim.is_quiescent());
        sim.step();
        assert_eq!(sim.entity_bodies().len(), 1);
        sim.run(2);
        assert!(sim.entity_bodies().is_empty());
        assert!(sim.refusal().is_none(), "{:?}", sim.refusal());
        for (y, state) in [
            (1, "minecraft:magenta_concrete_powder"),
            (2, "minecraft:white_concrete_powder"),
        ] {
            assert_eq!(
                sim.registry()
                    .descriptor(sim.world().get(Pos::new(0, y, 0))),
                Some(state)
            );
        }
        sim.restore(&checkpoint);
    }
}

#[test]
fn falling_out_of_the_crop_stays_put() {
    // A column with no floor in a cropped build is assumed to rest on unseen
    // world ground rather than falling out of the crop or refusing the run.
    let mut sim = column(false);
    sim.run(40);
    assert!(sim.refusal().is_none(), "{:?}", sim.refusal());
    assert!(sim.entity_bodies().is_empty());
    for (y, state) in [
        (2, "minecraft:magenta_concrete_powder"),
        (3, "minecraft:white_concrete_powder"),
    ] {
        assert_eq!(
            sim.registry()
                .descriptor(sim.world().get(Pos::new(0, y, 0))),
            Some(state)
        );
    }
}
