//! Synthetic checks for mechanisms used by glass doors.
#![cfg(feature = "mc-tick")]

use nucleation::block_entity::BlockEntity;
use nucleation::block_position::BlockPosition;
use nucleation::formats::structure_nbt;
use nucleation::tick::{from_schematic, Pos, Simulation, TickSettleMode};
use nucleation::{Entity, NbtValue as V, UniversalSchematic};
use std::collections::HashMap;

fn load(s: &UniversalSchematic) -> Result<Simulation, String> {
    let (x, y, z) = s.simulation_origin().unwrap();
    from_schematic(s, TickSettleMode::InWorld, Pos::new(x, y, z), &[]).map_err(|e| e.to_string())
}

fn scene() -> UniversalSchematic {
    let mut s = UniversalSchematic::new("heart".into());
    s.metadata.source_data_version = Some(4435);
    s.metadata.source_fixed_day_time = Some(12750);
    s.metadata.source_origin = Some([10, 0, -10]);
    for x in 0..=6 {
        s.set_block_str(x, 0, 0, "minecraft:stone");
    }
    s.set_block_str(
        0,
        1,
        0,
        "minecraft:comparator[facing=east,mode=compare,powered=false]",
    );
    s.set_block_str(
        1,
        1,
        0,
        "minecraft:creaking_heart[axis=z,creaking_heart_state=awake,natural=false]",
    );
    let mut be = BlockEntity::new("minecraft:creaking_heart".into(), (1, 1, 0));
    be.nbt_mut().insert(
        "creaking".into(),
        nucleation::nbt::NbtValue::IntArray(vec![10, -2, 3, 4]),
    );
    s.set_block_entity(BlockPosition { x: 1, y: 1, z: 0 }, be);
    s.set_block_str(
        5,
        1,
        0,
        "minecraft:polished_blackstone_pressure_plate[powered=false]",
    );
    s.set_block_str(6, 1, 0, "minecraft:cherry_pressure_plate[powered=false]");
    let mut cart = Entity::new("minecraft:minecart".into(), (5.5, 1.0, 0.5));
    cart.nbt.insert(
        "Passengers".into(),
        V::List(vec![V::Compound(HashMap::from([
            ("id".into(), V::String("minecraft:creaking".into())),
            ("UUID".into(), V::IntArray(vec![10, -2, 3, 4])),
            ("home_pos".into(), V::IntArray(vec![11, 1, -10])),
            (
                "Pos".into(),
                V::List(vec![V::Double(5.5), V::Double(1.1875), V::Double(0.5)]),
            ),
        ]))]),
    );
    s.add_entity(cart);
    s.add_entity(Entity::new("minecraft:minecart".into(), (6.5, 1.0, 0.5)));
    s
}

#[test]
fn fixed_night_and_linked_rider_survive_structure_export_and_checkpoint() {
    let scene = scene();
    let bytes = structure_nbt::to_structure_nbt(&scene).unwrap();
    let loaded = structure_nbt::from_structure_nbt(&bytes).unwrap();
    assert_eq!(loaded.metadata.source_fixed_day_time, Some(12750));
    let mut sim = load(&loaded).unwrap();
    let checkpoint = sim.checkpoint();
    for _ in 0..2 {
        sim.run(5);
        assert!(sim.refusal().is_none());
        // sqrt(4² + 0.1875²) gives a strength loss of one.
        assert_eq!(sim.comparator_outputs().get(&Pos::new(0, 1, 0)), Some(&14));
        for x in [5, 6] {
            let state = sim.world().get(Pos::new(x, 1, 0));
            assert!(sim
                .registry()
                .descriptor(state)
                .unwrap()
                .contains("powered=true"));
        }
        sim.restore(&checkpoint);
    }
}

#[test]
fn hearts_refuse_unknown_time_daylight_or_missing_links() {
    for time in [None, Some(12599), Some(23401)] {
        let mut s = scene();
        s.metadata.source_fixed_day_time = time;
        assert!(load(&s).err().unwrap().contains("fixed Overworld night"));
    }
    let mut s = scene();
    s.metadata.source_origin = Some([1, 0, 0]);
    assert!(load(&s).err().unwrap().contains("home_pos"));
    let mut s = scene();
    s.default_region.entities.remove(0);
    assert!(load(&s).err().unwrap().contains("heart UUID"));
}

#[test]
fn cart_web_contact_scales_the_next_step_and_clears_velocity() {
    let mut s = UniversalSchematic::new("web".into());
    s.metadata.source_data_version = Some(4435);
    s.metadata.source_origin = Some([0; 3]);
    s.set_block_str(0, 0, 0, "minecraft:stone");
    s.set_block_str(0, 3, 0, "minecraft:cobweb");
    s.add_entity(Entity::new("minecraft:minecart".into(), (0.5, 3.4, 0.5)));
    let mut sim = load(&s).unwrap();
    sim.step();
    let before = sim.minecarts()[0].pos[1];
    let velocity = sim.minecarts()[0].vel[1];
    sim.step();
    let after = &sim.minecarts()[0];
    assert!((after.pos[1] - (before + (velocity - 0.04) * f64::from(0.05_f32))).abs() < 1e-10);
    assert_eq!(after.vel, [0.0; 3]);
}
