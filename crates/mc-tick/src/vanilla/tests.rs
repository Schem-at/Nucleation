use super::descriptor::DescriptorRef;
use super::environment::{is_conductor, is_full_cube, is_material};
use super::*;
use crate::behaviour::BehaviourTable;
use crate::components::{CrossKind, PowerSource};
use crate::piston::Movability;
use crate::state::StateRegistry;
use crate::world::World;
use std::sync::Arc;

fn connection_circuit(blocks: &[(Pos, &str)]) -> (crate::Simulation, StateId) {
    let mut sim =
        crate::Simulation::new(crate::Bounds::new(Pos::new(-3, -2, -2), Pos::new(3, 2, 2)));
    for &(pos, name) in blocks {
        let state = sim.registry_mut().intern(name).unwrap();
        sim.world_mut().set(pos, state);
    }
    let source = sim
        .registry_mut()
        .intern("minecraft:redstone_block")
        .unwrap();
    intern_companions(sim.registry_mut());
    let mut table = BehaviourTable::new();
    register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;
    (sim, source)
}

#[test]
fn fence_sends_a_shape_update_to_its_observer_on_both_trapdoor_edges() {
    let fence = Pos::default();
    let observer = fence.offset(Dir::Up);
    let source = Pos::new(2, 0, 0);
    let (mut sim, power) = connection_circuit(&[
        (observer, "minecraft:observer[facing=down,powered=false]"),
        (fence, "minecraft:cherry_fence[east=false,north=false,south=false,waterlogged=false,west=true]"),
        (fence.offset(Dir::East), "minecraft:iron_trapdoor[facing=east,half=top,open=false,powered=false,waterlogged=false]"),
    ]);
    let off = sim.world().get(observer);
    for (state, attached) in [(power, true), (StateId::AIR, false)] {
        sim.place_block(source, state);
        let d = Descriptor::parse(sim.registry().descriptor(sim.world().get(fence)).unwrap());
        assert_eq!(d.flag("east"), attached);
        assert!(d.flag("west"), "the west side has received no shape update");
        assert_eq!(sim.world().get(observer), off);
        sim.run(2);
        assert_ne!(sim.world().get(observer), off);
        sim.run(2);
        assert_eq!(sim.world().get(observer), off);
        assert!(sim.is_quiescent());
    }
}

#[test]
fn glass_pane_over_a_wall_changes_its_arm_height_and_post() {
    let pane = Pos::default();
    let wall = pane.offset(Dir::Down);
    let source = Pos::new(-2, 0, 0);
    let (mut sim, power) = connection_circuit(&[
        (pane, "minecraft:cyan_stained_glass_pane[east=true,north=false,south=false,waterlogged=false,west=false]"),
        (wall, "minecraft:cobblestone_wall[east=tall,north=none,south=none,up=true,waterlogged=false,west=low]"),
        (pane.offset(Dir::West), "minecraft:iron_trapdoor[facing=west,half=top,open=false,powered=false,waterlogged=false]"),
    ]);
    let before = [sim.world().get(pane), sim.world().get(wall)];
    sim.place_block(source, power);
    let read =
        |pos| Descriptor::parse(sim.registry().descriptor(sim.world().get(pos)).unwrap());
    assert!(read(pane).flag("west"));
    assert_eq!(read(wall).get("east"), Some("tall"));
    assert_eq!(read(wall).get("west"), Some("tall"));
    assert!(!read(wall).flag("up"));
    sim.place_block(source, StateId::AIR);
    assert_eq!([sim.world().get(pane), sim.world().get(wall)], before);
}

#[test]
fn horizontal_connections_respect_fence_tags_gate_axis_and_sturdy_faces() {
    let mut registry = StateRegistry::new();
    let cases = [
        ("minecraft:oak_fence", [true, false, false]),
        ("minecraft:nether_brick_fence", [false, true, false]),
        ("minecraft:iron_bars", [false, false, true]),
        ("minecraft:cobblestone_wall", [false, false, true]),
        (
            "minecraft:oak_fence_gate[facing=north]",
            [true, true, false],
        ),
        ("minecraft:oak_fence_gate[facing=east]", [false; 3]),
        ("minecraft:oak_leaves", [false; 3]),
        ("minecraft:iron_trapdoor[facing=west,open=true]", [false; 3]),
        ("minecraft:iron_trapdoor[facing=east,open=true]", [true; 3]),
        ("minecraft:piston[extended=false,facing=up]", [true; 3]),
        ("minecraft:piston[extended=true,facing=up]", [false; 3]),
    ];
    let states = cases.map(|(name, _)| registry.intern(name).unwrap());
    let rules = Arc::new(register_all(&mut registry, &mut BehaviourTable::new()));
    use crate::components::CrossWorld;
    use CrossKind::*;
    for (state, (name, expected)) in states.into_iter().zip(cases) {
        let actual =
            [WoodenFence, NetherFence, Pane].map(|kind| rules.connects(kind, state, Dir::West));
        assert_eq!(actual, expected, "{name}");
    }
}

#[test]
fn cursor_power_matches_reference_with_live_arbitrary_comparator_outputs() {
    let mut registry = StateRegistry::new();
    let states: Vec<_> = ["minecraft:air", "minecraft:stone", "minecraft:glass",
        "minecraft:redstone_block", "minecraft:observer[facing=east,powered=true]",
        "minecraft:observer[facing=west,powered=true]",
        "minecraft:comparator[facing=west,mode=compare,powered=true]",
        "minecraft:comparator[facing=north,mode=compare,powered=false]",
        "minecraft:comparator[facing=north,mode=compare,powered=true]",
        "minecraft:lever[face=floor,facing=east,powered=true]",
        "minecraft:redstone_wire[east=side,north=none,power=15,south=none,west=side]"]
        .into_iter().map(|d| registry.intern(d).unwrap()).collect();
    let rules = register_all(&mut registry, &mut BehaviourTable::new());
    let mut world = World::new(crate::Bounds::new(Pos::new(-5, -5, -5), Pos::new(5, 5, 5)));
    let mut outputs = crate::behaviour::ComparatorOutputs::default();
    let mut rng = 7u32;
    for iteration in 0..256 {
        outputs.clear();
        for x in -2..=2 { for y in -2..=2 { for z in -2..=2 {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let p = Pos::new(x, y, z);
            world.set(p, states[(rng as usize >> 8) % states.len()]);
            if rng & 1 == 0 { outputs.insert(p, (rng >> 24) as u8); }
        } } }
        let mut expected = 0;
        for dir in crate::pos::ALL_DIRS {
            expected = expected.max(rules.signal_no_wire(&world, &outputs, Pos::default().offset(dir), dir.opposite()));
            if expected == 15 { break; }
        }
        assert_eq!(rules.block_signal_cursor(&world, &outputs, Pos::default()), Some(expected), "iteration {iteration}");
    }
    assert!(rules.block_signal_cursor(&world, &outputs, Pos::new(-5, 0, 0)).is_none());
}

/// A redstone block driving two dust cells: the second cell's trace names
/// the first as a one-level wire step, the first names the block as its
/// block signal — and the back-reference from the first cell to the
/// second stops as a cycle instead of recursing forever.
#[test]
fn a_conduction_trace_walks_back_to_the_source() {
    let mut registry = StateRegistry::new();
    let block = registry.intern("minecraft:redstone_block").unwrap();
    let wire15 = registry
        .intern("minecraft:redstone_wire[east=side,north=none,power=15,south=none,west=side]")
        .unwrap();
    let wire14 = registry
        .intern("minecraft:redstone_wire[east=none,north=none,power=14,south=none,west=side]")
        .unwrap();
    let mut table = BehaviourTable::new();
    let rules = register_all(&mut registry, &mut table);

    let mut world = World::new(crate::pos::Bounds::new(
        Pos::new(0, 0, 0),
        Pos::new(3, 2, 1),
    ));
    world.set(Pos::new(0, 1, 0), block);
    world.set(Pos::new(1, 1, 0), wire15);
    world.set(Pos::new(2, 1, 0), wire14);

    let outs = crate::behaviour::ComparatorOutputs::default();
    let trace = rules.conduction_trace(&registry, &world, &outs, Pos::new(2, 1, 0));

    assert!(
        trace.starts_with("{\"pos\":[2,1,0]"),
        "the root is the queried cell: {trace}"
    );
    assert!(
        trace.contains("\"kind\":\"wire\",\"power\":14"),
        "the dust reports the power it carries: {trace}"
    );
    assert!(
        trace.contains("\"mechanism\":\"wire\",\"dir\":\"west\",\"power\":14"),
        "the neighbour dust is a one-level step down: {trace}"
    );
    assert!(
        trace.contains("\"state\":\"minecraft:redstone_block\""),
        "the chain ends at the block that drives it: {trace}"
    );
    assert!(
        trace.contains("\"cycle\":true"),
        "the wire pair's mutual feed stops as a cycle: {trace}"
    );
}

#[test]
fn descriptors_split_into_name_and_properties() {
    let d = Descriptor::parse("minecraft:repeater[delay=2,facing=north,powered=false]");
    assert_eq!(d.name, "minecraft:repeater");
    assert_eq!(d.get("delay"), Some("2"));
    assert_eq!(d.facing(), Some(Dir::North));
    assert!(!d.flag("powered"));
}

#[test]
fn a_descriptor_without_properties_still_parses() {
    let d = Descriptor::parse("minecraft:stone");
    assert_eq!(d.name, "minecraft:stone");
    assert!(d.properties.is_empty());
    assert_eq!(d.facing(), None);
}

#[test]
fn with_rebuilds_a_sorted_descriptor() {
    // Sorted, because the registry interns by string: an unsorted rebuild would
    // mint a second id for a state that already exists.
    let d = Descriptor::parse("minecraft:repeater[facing=north,delay=2,powered=false]");
    assert_eq!(
        d.with("powered", "true"),
        "minecraft:repeater[delay=2,facing=north,powered=true]"
    );
}

#[test]
fn companions_are_interned_so_blocks_can_change_state() {
    // A structure holds only the states it was saved with. Without their
    // counterparts a block cannot transition and the simulation freezes.
    let mut registry = StateRegistry::new();
    registry
        .intern("minecraft:piston[extended=false,facing=east]")
        .unwrap();
    intern_companions(&mut registry);

    assert!(registry
        .get("minecraft:piston[extended=true,facing=east]")
        .is_some());
    assert!(registry
        .get("minecraft:piston_head[facing=east,short=false,type=normal]")
        .is_some());
    assert!(registry
        .get("minecraft:moving_piston[facing=east,type=normal]")
        .is_some());
}

#[test]
fn a_whole_contraption_registers_without_gaps() {
    let mut registry = StateRegistry::new();
    for descriptor in [
        "minecraft:stone",
        "minecraft:redstone_block",
        "minecraft:sticky_piston[extended=false,facing=east]",
        "minecraft:observer[facing=west,powered=false]",
        "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]",
        "minecraft:comparator[facing=west,mode=subtract,powered=false]",
        "minecraft:redstone_torch[lit=true]",
        "minecraft:slime_block",
        "minecraft:honey_block",
    ] {
        registry.intern(descriptor).unwrap();
    }
    intern_companions(&mut registry);

    let mut table = BehaviourTable::new();
    let rules = register_all(&mut registry, &mut table);

    table.note_unknown_in(&World::new(crate::pos::Bounds::new(
        Pos::new(0, 0, 0),
        Pos::new(1, 1, 1),
    )));
    assert_eq!(
        table.unknown_report(&registry),
        None,
        "every block above must be recognised"
    );
    assert!(!rules.slime.is_empty(), "slime must be classified sticky");
    assert!(!rules.honey.is_empty(), "honey must be classified sticky");
}

#[test]
fn dust_re_faces_itself_when_a_neighbour_leaves() {
    // `RedStoneWireBlock.updateShape`. Dust beside a solid block faces it
    // (a block that takes a signal is worth connecting to); take the block
    // away and the connection has to go with it — otherwise the wire keeps
    // powering a hole, which is what kept this engine's dust frozen in the
    // shape its schematic was saved in.
    use crate::wire::{WireSide, WireWorld};
    let mut registry = StateRegistry::new();
    for descriptor in [
        "minecraft:air",
        "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=none]",
        "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]",
        "minecraft:redstone_wire[east=side,north=side,power=0,south=side,west=side]",
        "minecraft:lever[face=floor,facing=west,powered=false]",
        "minecraft:cyan_concrete",
    ] {
        registry.intern(descriptor).unwrap();
    }
    intern_companions(&mut registry);
    let mut table = BehaviourTable::new();
    let rules = register_all(&mut registry, &mut table);

    let mut world = World::new(crate::pos::Bounds::new(
        Pos::new(-1, -1, -1),
        Pos::new(2, 2, 2),
    ));
    let dust = Pos::new(0, 0, 0);
    let east = Pos::new(1, 0, 0);
    world.set(
        dust,
        registry
            .get("minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=none]")
            .unwrap(),
    );
    world.set(
        east,
        registry
            .get("minecraft:lever[face=floor,facing=west,powered=false]")
            .unwrap(),
    );

    // A lever is a signal source, so the wire faces it.
    let sides = crate::wire::connection_state(&rules, &world, dust, [WireSide::None; 4]);
    assert_eq!(sides[3], WireSide::Side, "east faces the lever");
    // With only one connection, the opposite face is forced to `side` too —
    // the symmetry rule that renders a lone neighbour as a line.
    assert_eq!(sides[2], WireSide::Side, "west is filled in by symmetry");
    assert_eq!(sides[0], WireSide::None);

    // Take the lever away and the wire has nothing to face — so the
    // symmetry rule fills in all four and it renders as a cross, which is
    // what isolated dust looks like in vanilla. A dot only survives if the
    // wire was already a dot.
    world.set(east, StateId::AIR);
    let sides = crate::wire::connection_state(&rules, &world, dust, sides);
    assert_eq!(sides, [WireSide::Side; 4], "isolated dust is a cross");
    let dot = crate::wire::connection_state(&rules, &world, dust, [WireSide::None; 4]);
    assert_eq!(
        dot,
        [WireSide::None; 4],
        "a dot with no neighbours stays a dot"
    );
    assert!(
        rules.wire_with_shape(0, sides).is_some(),
        "the recomputed shape must resolve back to a real state"
    );
}

#[test]
fn dust_climbs_a_full_block_and_only_leans_on_a_slab() {
    // `getConnectingSide`: the wire connects *up* a block it can walk onto
    // when dust sits above it, but renders that connection as `up` only
    // when the face touching the wire is sturdy. A top slab carries the
    // signal and stays `side`, which is why a slab staircase looks flat.
    use crate::wire::WireSide;
    let mut registry = StateRegistry::new();
    for descriptor in [
        "minecraft:air",
        "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]",
        "minecraft:cyan_concrete",
        "minecraft:smooth_stone_slab[type=top,waterlogged=false]",
    ] {
        registry.intern(descriptor).unwrap();
    }
    intern_companions(&mut registry);
    let mut table = BehaviourTable::new();
    let rules = register_all(&mut registry, &mut table);

    let mut world = World::new(crate::pos::Bounds::new(
        Pos::new(-1, -1, -1),
        Pos::new(3, 3, 3),
    ));
    let wire = registry
        .get("minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]")
        .unwrap();
    let dust = Pos::new(0, 0, 0);
    world.set(dust, wire);
    // A full cube to the east with dust on top of it.
    world.set(
        Pos::new(1, 0, 0),
        registry.get("minecraft:cyan_concrete").unwrap(),
    );
    world.set(Pos::new(1, 1, 0), wire);
    assert_eq!(
        crate::wire::connecting_side(&rules, &world, dust, Dir::East, true),
        WireSide::Up
    );
    // The same climb over a top slab is a `side` connection.
    world.set(
        Pos::new(1, 0, 0),
        registry
            .get("minecraft:smooth_stone_slab[type=top,waterlogged=false]")
            .unwrap(),
    );
    assert_eq!(
        crate::wire::connecting_side(&rules, &world, dust, Dir::East, true),
        WireSide::Side
    );
    // Cover the wire and it cannot climb at all.
    assert_eq!(
        crate::wire::connecting_side(&rules, &world, dust, Dir::East, false),
        WireSide::None,
        "a covered wire ignores what is above its neighbour"
    );
}

#[test]
fn an_unrecognised_block_is_left_unregistered_rather_than_guessed() {
    // The whole point: a block we do not implement must be *named*, not
    // silently simulated as something plausible.
    let mut registry = StateRegistry::new();
    let hopper = registry
        .intern("minecraft:hopper[facing=down,enabled=true]")
        .unwrap();
    let mut table = BehaviourTable::new();
    register_all(&mut registry, &mut table);

    assert!(!table.is_registered(hopper), "hopper is not implemented");
    table.note_unknown(hopper);
    let report = table.unknown_report(&registry).expect("must be reported");
    assert!(report.contains("minecraft:hopper"), "{report}");
}

#[test]
fn a_strongly_powered_conductor_re_emits_on_every_face() {
    // Captured with the flying machine: an observer's back strongly powers
    // a slime block, and the piston on the slime's far side reads that
    // signal. Glass-like blocks are not conductors and stay dark.
    let mut registry = StateRegistry::new();
    let observer_on = registry
        .intern("minecraft:observer[facing=west,powered=true]")
        .unwrap();
    let slime = registry.intern("minecraft:slime_block").unwrap();
    let glass = registry.intern("minecraft:white_stained_glass").unwrap();
    registry
        .intern("minecraft:observer[facing=west,powered=false]")
        .unwrap();
    let mut table = BehaviourTable::new();
    let rules = register_all(&mut registry, &mut table);

    let mut world = World::new(crate::pos::Bounds::new(
        Pos::new(0, 0, 0),
        Pos::new(7, 1, 1),
    ));
    // observer(facing west, so its back is east) | slime | reader at x=2
    world.set(Pos::new(0, 0, 0), observer_on);
    world.set(Pos::new(1, 0, 0), slime);
    assert!(
        rules.is_powered(&world, &Default::default(), Pos::new(1, 0, 0), Dir::East),
        "the slime re-emits the strong power behind the observer"
    );

    world.set(Pos::new(1, 0, 0), glass);
    assert!(
        !rules.is_powered(&world, &Default::default(), Pos::new(1, 0, 0), Dir::East),
        "glass does not conduct"
    );
}

#[test]
fn comparator_side_inputs_use_direct_sources_and_ignore_wire_connections() {
    let mut registry = StateRegistry::new();
    let descriptors = [
        ("minecraft:redstone_block", [15, 15, 15, 15, 15, 15]),
        (
            "minecraft:redstone_wire[east=none,north=none,power=7,south=none,west=none]",
            [7, 7, 7, 7, 7, 7],
        ),
        (
            "minecraft:lever[face=wall,facing=east,powered=true]",
            [0, 0, 0, 0, 15, 0],
        ),
        ("minecraft:redstone_torch[lit=true]", [0, 15, 0, 0, 0, 0]),
        (
            "minecraft:observer[facing=west,powered=true]",
            [0, 0, 0, 0, 0, 15],
        ),
        (
            "minecraft:comparator[facing=west,mode=compare,powered=true]",
            [0, 0, 0, 0, 0, 9],
        ),
        ("minecraft:observer[facing=west,powered=false]", [0; 6]),
        ("minecraft:stone", [0; 6]),
    ];
    let states: Vec<_> = descriptors
        .iter()
        .map(|(name, _)| registry.intern(name).unwrap())
        .collect();
    let mut table = BehaviourTable::new();
    let rules = register_all(&mut registry, &mut table);
    let pos = Pos::new(0, 0, 0);
    let mut world = World::new(crate::Bounds::new(Pos::new(-2, -2, -2), Pos::new(2, 2, 2)));
    let mut outputs = crate::behaviour::ComparatorOutputs::default();
    outputs.insert(pos, 9);
    let directions = [
        Dir::Down,
        Dir::Up,
        Dir::North,
        Dir::South,
        Dir::West,
        Dir::East,
    ];
    for (state, (name, expected)) in states.iter().zip(descriptors) {
        world.set(pos, *state);
        for (direction, strength) in directions.into_iter().zip(expected) {
            assert_eq!(
                rules.control_input_signal(&world, &outputs, pos, direction),
                strength,
                "{name} toward {direction:?}"
            );
        }
    }
    // Strongly powered stone emits ordinary power on every face, but is
    // still not a comparator side source. This is the Hipster door's wool.
    world.set(pos, *states.last().unwrap());
    world.set(pos.offset(Dir::West), states[4]);
    assert_eq!(rules.signal_strength(&world, &outputs, pos, Dir::East), 15);
    assert_eq!(
        rules.control_input_signal(&world, &outputs, pos, Dir::East),
        0
    );
}

#[test]
fn powered_components_are_classified_as_sources() {
    let mut registry = StateRegistry::new();
    let off = registry
        .intern("minecraft:repeater[delay=1,facing=east,locked=false,powered=false]")
        .unwrap();
    let on = registry
        .intern("minecraft:repeater[delay=1,facing=east,locked=false,powered=true]")
        .unwrap();
    let mut table = BehaviourTable::new();
    let rules = register_all(&mut registry, &mut table);

    assert!(rules.powered.contains(&on), "a powered repeater emits");
    assert!(!rules.powered.contains(&off), "an unpowered one does not");
    assert!(rules.diodes.contains_key(&off), "both states are diodes");
}

#[test]
fn crafter_disabled_slots_analog_and_active_compacting_work() {
    let mut registry = StateRegistry::new();
    let idle = registry
        .intern("minecraft:crafter[crafting=false,orientation=west_up,triggered=false]")
        .unwrap();
    intern_companions(&mut registry);
    let active = registry
        .get("minecraft:crafter[crafting=true,orientation=west_up,triggered=true]")
        .expect("crafter companions interned");
    let mut table = BehaviourTable::new();
    let rules = register_all(&mut registry, &mut table);
    assert_eq!(
        table.get(idle).map(|behaviour| behaviour.name()),
        Some("crafter")
    );
    assert_eq!(
        table.get(active).map(|behaviour| behaviour.name()),
        Some("crafter")
    );

    let pos = Pos::new(0, 0, 0);
    let mut world = World::new(crate::Bounds::new(pos, pos));
    world.set(pos, idle);
    let mut inventory = crate::inventory::Inventory::empty(9);
    inventory.blocked_slots = 1;
    let mut inventories = crate::inventory::InventoryMap::default();
    inventories.insert(pos, inventory);
    assert_eq!(rules.analog_signal(&world, &inventories, &[], pos), Some(1));
    inventories
        .get_mut(&pos)
        .unwrap()
        .stacks
        .push(crate::inventory::ItemStack {
            slot: 1,
            id: "minecraft:stone".to_string(),
            count: 1,
            contents: None,
        });
    assert_eq!(rules.analog_signal(&world, &inventories, &[], pos), Some(2));
    assert_eq!(rules.container_slots_at(&world, pos), Some(9));
}

#[test]
fn crafter_spreads_inserts_and_crafts_redstone_block_round_trip() {
    let mut sim = crate::Simulation::new(crate::Bounds::new(Pos::new(-2, -2, -2), Pos::new(6, 4, 4)));
    let dropper = sim.registry_mut().intern("minecraft:dropper[facing=east,triggered=false]").unwrap();
    let crafter1 = sim.registry_mut().intern("minecraft:crafter[crafting=false,orientation=east_up,triggered=false]").unwrap();
    let crafter2 = sim.registry_mut().intern("minecraft:crafter[crafting=false,orientation=east_up,triggered=false]").unwrap();
    let barrel = sim.registry_mut().intern("minecraft:barrel[facing=up,open=false]").unwrap();
    let lever = sim.registry_mut().intern("minecraft:lever[face=floor,facing=north,powered=false]").unwrap();
    intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;

    let p_drop = Pos::new(0, 1, 1);
    let p_c1 = Pos::new(1, 1, 1);
    let p_c2 = Pos::new(2, 1, 1);
    let p_out = Pos::new(3, 1, 1);
    let p_lev_drop = Pos::new(0, 1, 0);
    let p_lev_c1 = Pos::new(1, 1, 0);
    let p_lev_c2 = Pos::new(2, 1, 0);
    sim.world_mut().set(p_drop, dropper);
    sim.world_mut().set(p_c1, crafter1);
    sim.world_mut().set(p_c2, crafter2);
    sim.world_mut().set(p_out, barrel);
    sim.world_mut().set(p_lev_drop, lever);
    sim.world_mut().set(p_lev_c1, lever);
    sim.world_mut().set(p_lev_c2, lever);
    sim.set_inventory(
        p_drop,
        crate::inventory::Inventory {
            slots: 9,
            stacks: vec![crate::inventory::ItemStack {
                slot: 0,
                id: "minecraft:redstone".to_string(),
                count: 9,
                contents: None,
            }],
            blocked_slots: 0,
        },
    );
    // Disable slots 1..8 on crafter2 so redstone_block lands in slot 0.
    sim.set_inventory(
        p_c2,
        crate::inventory::Inventory {
            slots: 9,
            stacks: Vec::new(),
            blocked_slots: 0b1_1111_1110,
        },
    );

    // Pulse dropper 9 times: crafter1 must spread 1 redstone into each slot 0..8.
    for expected in 1..=9u8 {
        sim.use_block(p_lev_drop);
        sim.run(6);
        sim.use_block(p_lev_drop);
        sim.run(2);
        assert_eq!(sim.inventory(p_c1).unwrap().crafter_signal(), expected);
    }
    // Pulse crafter1: crafts 9 redstone -> 1 redstone_block into crafter2!
    sim.use_block(p_lev_c1);
    sim.run(6);
    assert_eq!(sim.inventory(p_c1).unwrap().crafter_signal(), 0);
    assert_eq!(sim.inventory(p_c2).unwrap().stacks.len(), 1);
    assert_eq!(sim.inventory(p_c2).unwrap().stacks[0].id, "minecraft:redstone_block");

    // Pulse crafter2: uncompacts 1 redstone_block -> 9 redstone into barrel!
    sim.use_block(p_lev_c2);
    sim.run(6);
    let out = sim.inventory(p_out).unwrap();
    assert_eq!(out.stacks.len(), 1);
    assert_eq!(out.stacks[0].id, "minecraft:redstone");
    assert_eq!(out.stacks[0].count, 9);
}

#[test]
fn tnt_block_is_inert_until_powered_then_ignites() {
    let mut sim = crate::Simulation::new(crate::Bounds::new(Pos::new(-2, -2, -2), Pos::new(4, 4, 4)));
    let tnt = sim.registry_mut().intern("minecraft:tnt[unstable=false]").unwrap();
    let lever = sim.registry_mut().intern("minecraft:lever[face=floor,facing=north,powered=false]").unwrap();
    intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;

    let p_tnt = Pos::new(1, 1, 1);
    let p_lev = Pos::new(0, 1, 1);
    sim.world_mut().set(p_tnt, tnt);
    sim.world_mut().set(p_lev, lever);
    assert!(sim.unknown_report().is_none());

    sim.run(10);
    assert_eq!(sim.world().get(p_tnt), tnt);

    sim.use_block(p_lev);
    sim.run(1);
    assert_eq!(sim.world().get(p_tnt), StateId::AIR);
}

#[test]
fn a_hopper_inserts_after_the_crafters_disabled_slot() {
    let hopper_pos = Pos::new(0, 0, 0);
    let crafter_pos = Pos::new(1, 0, 0);
    let mut sim =
        crate::Simulation::new(crate::Bounds::new(Pos::new(-1, -1, -1), Pos::new(2, 1, 1)));
    let hopper = sim
        .registry_mut()
        .intern("minecraft:hopper[enabled=true,facing=east]")
        .unwrap();
    let crafter = sim
        .registry_mut()
        .intern("minecraft:crafter[crafting=false,orientation=west_up,triggered=false]")
        .unwrap();
    intern_companions(sim.registry_mut());
    sim.world_mut().set(hopper_pos, hopper);
    sim.world_mut().set(crafter_pos, crafter);
    let mut source = crate::inventory::Inventory::empty(5);
    source.stacks.push(crate::inventory::ItemStack {
        slot: 0,
        id: "minecraft:stone".to_string(),
        count: 1,
        contents: None,
    });
    sim.set_inventory(hopper_pos, source);
    let mut target = crate::inventory::Inventory::empty(9);
    target.blocked_slots = 1;
    sim.set_inventory(crafter_pos, target);
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
    }
    sim.add_block_entity_ticker(hopper_pos);
    sim.run(1);

    let target = sim.inventory(crafter_pos).unwrap();
    assert!(
        target.stacks.iter().all(|stack| stack.slot != 0),
        "the disabled slot must reject insertion"
    );
    assert!(target
        .stacks
        .iter()
        .any(|stack| { stack.slot == 1 && stack.id == "minecraft:stone" && stack.count == 1 }));
}

/// The blocks that rejected twenty of twenty-eight community doors, each
/// one an ordinary piece of decoration. Taken from the minimal breaking
/// sets the batch run bisected out of the real files.
#[test]
fn ordinary_decoration_is_building_material() {
    for name in [
        "minecraft:yellow_wool",
        "minecraft:light_blue_wool",
        "minecraft:green_wool",
        "minecraft:white_wool",
        "minecraft:red_concrete",
        "minecraft:yellow_concrete",
        "minecraft:orange_concrete",
        "minecraft:purple_concrete",
        "minecraft:purple_concrete_powder",
        "minecraft:magenta_stained_glass",
        "minecraft:quartz_bricks",
        "minecraft:stone_brick_wall",
        "minecraft:polished_deepslate_wall",
        "minecraft:oak_log",
        "minecraft:sand",
        "minecraft:gray_glazed_terracotta",
        "minecraft:polished_deepslate_stairs",
        "minecraft:cyan_carpet",
        "minecraft:white_stained_glass_pane",
        "minecraft:glow_lichen",
        "minecraft:mushroom_stem",
        "minecraft:ochre_froglight",
        "minecraft:pumpkin",
    ] {
        assert!(
            is_material(&DescriptorRef::parse(name)),
            "{name} should be building material"
        );
    }
}

/// Shape drives conduction and hopper suction, so a wall must never be
/// mistaken for the stone it is cut from.
#[test]
fn decoration_keeps_its_shape() {
    for name in [
        "minecraft:stone_brick_wall",
        "minecraft:oak_fence",
        "minecraft:quartz_stairs",
        "minecraft:cyan_carpet",
        "minecraft:glass_pane",
        "minecraft:glow_lichen",
    ] {
        assert!(
            is_material(&DescriptorRef::parse(name)),
            "{name} is not a full cell"
        );
        assert!(
            !is_full_cube(&DescriptorRef::parse(name)),
            "{name} must not fill its cell"
        );
        assert!(
            !is_conductor(&DescriptorRef::parse(name)),
            "{name} must not conduct"
        );
    }
    for name in [
        "minecraft:blue_stained_glass",
        "minecraft:birch_leaves",
        "minecraft:ice",
    ] {
        assert!(
            is_material(&DescriptorRef::parse(name)),
            "{name} is glass-like"
        );
        assert!(
            is_full_cube(&DescriptorRef::parse(name)),
            "{name} still fills its cell"
        );
        assert!(
            !is_conductor(&DescriptorRef::parse(name)),
            "{name} must not conduct"
        );
    }
    for name in [
        "minecraft:yellow_wool",
        "minecraft:red_concrete",
        "minecraft:oak_planks",
        "minecraft:mushroom_stem",
        "minecraft:ochre_froglight",
        "minecraft:pumpkin",
    ] {
        assert!(
            is_conductor(&DescriptorRef::parse(name)),
            "{name} is an ordinary solid"
        );
    }
}

#[test]
fn a_mushroom_stem_is_not_a_log_and_soft_decor_breaks_when_pushed() {
    let mut registry = StateRegistry::new();
    let mushroom = registry.intern("minecraft:mushroom_stem").unwrap();
    let crimson = registry.intern("minecraft:crimson_stem").unwrap();
    let pumpkin = registry.intern("minecraft:pumpkin").unwrap();
    let lichen = registry
        .intern("minecraft:glow_lichen[down=false,east=false,north=true,south=false,up=false,waterlogged=false,west=false]")
        .unwrap();
    let mut table = BehaviourTable::new();
    let rules = register_all(&mut registry, &mut table);
    assert!(!rules.logs.contains(&mushroom));
    assert!(rules.logs.contains(&crimson));

    let mut world = World::new(crate::Bounds::new(Pos::new(0, 0, 0), Pos::new(1, 0, 0)));
    world.set(Pos::new(0, 0, 0), pumpkin);
    world.set(Pos::new(1, 0, 0), lichen);
    assert!(rules.destroys(&world, Pos::new(0, 0, 0)));
    assert!(rules.destroys(&world, Pos::new(1, 0, 0)));
}

/// `minecraft:piston_head` ends in `_head`. A decoration family that ran
/// before the implemented blocks claimed it and replaced a piston's arm
/// with a brick, which broke every door in the corpus — the reason the
/// material check is the *last* arm of the registration match.
#[test]
fn implemented_blocks_outrank_the_decoration_families() {
    let mut registry = StateRegistry::new();
    let head = registry
        .intern("minecraft:piston_head[facing=up,short=false,type=normal]")
        .unwrap();
    let mut table = BehaviourTable::default();
    register_all(&mut registry, &mut table);
    assert_eq!(
        table.get(head).map(|b| b.name()),
        Some("piston_head"),
        "a piston head is an arm, not decoration"
    );
}

/// Blocks that carry redstone state are not decoration, however solid they
/// look. Asserting one away would silently change what a door does.
#[test]
fn redstone_components_are_never_called_decoration() {
    for name in [
        "minecraft:waxed_copper_bulb",
        "minecraft:waxed_oxidized_copper_bulb",
        "minecraft:piston_head",
        "minecraft:observer",
        "minecraft:redstone_lamp",
        "minecraft:iron_door",
    ] {
        assert!(
            !is_material(&DescriptorRef::parse(name)),
            "{name} has behaviour worth modelling"
        );
    }
}

#[test]
fn unknown_material_lookalikes_remain_unregistered() {
    let mut registry = StateRegistry::new();
    let mut table = BehaviourTable::new();
    let names = [
        "example:oak_button[powered=true]",
        "minecraft:future_block",
        "minecraft:polished_future",
        "example:glass_pane",
        "minecraft:future_stairs",
        "minecraft:red_shrub",
        "minecraft:future_shulker_box",
    ];
    for name in names {
        assert!(is_simulation_component(name), "{name}");
        assert!(!is_collision_full_cube(name), "{name}");
        assert_eq!(container_slots(name), None, "{name}");
        registry.intern(name).unwrap();
    }
    register_all(&mut registry, &mut table);
    for name in names {
        assert!(!table.is_registered(registry.get(name).unwrap()), "{name}");
    }
}

/// The whole point, end to end: a build dressed in the decoration that used
/// to be fatal still loads *and* still works. Twenty of twenty-eight
/// community doors were rejected outright because a wool block somewhere in
/// the casing had no behaviour, so this asserts both halves — nothing is
/// reported unknown, and the piston the decoration surrounds still extends.
#[test]
fn a_decorated_build_loads_and_its_piston_still_fires() {
    use crate::Bounds;
    let mut sim = crate::Simulation::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(15, 15, 15)));

    // A note block sitting on wool plays `guitar`, not `harp` — the
    // instrument is read off the block underneath. Interning only harp and
    // basedrum left every other note block without its powered partner and
    // dropped it as unimplemented, which is three more doors in the corpus.
    let decoration = [
        "minecraft:yellow_wool",
        "minecraft:purple_concrete",
        "minecraft:magenta_stained_glass",
        "minecraft:stone_brick_wall",
        "minecraft:polished_deepslate_stairs",
        "minecraft:cyan_carpet",
        "minecraft:oak_log",
        "minecraft:quartz_bricks",
        "minecraft:shroomlight",
        "minecraft:note_block[instrument=guitar,note=0,powered=false]",
    ];
    let mut placed = Vec::new();
    for (i, name) in decoration.iter().enumerate() {
        let id = sim.registry_mut().intern(name).unwrap();
        let at = Pos::new(7, 1 + i as i32, 7);
        sim.world_mut().set(at, id);
        placed.push((at, id, *name));
    }

    let piston = sim
        .registry_mut()
        .intern("minecraft:piston[extended=false,facing=east]")
        .unwrap();
    let lever = sim
        .registry_mut()
        .intern("minecraft:lever[face=floor,facing=north,powered=false]")
        .unwrap();
    let base = sim.registry_mut().intern("minecraft:stone").unwrap();
    sim.world_mut().set(Pos::new(2, 1, 2), piston);
    sim.world_mut().set(Pos::new(2, 0, 3), base);
    sim.world_mut().set(Pos::new(2, 1, 3), lever);

    intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;

    assert_eq!(
        sim.unknown_report(),
        None,
        "ordinary decoration must not reject the build"
    );
    for (at, id, name) in placed {
        assert_eq!(sim.world().get(at), id, "{name} must survive registration");
    }

    sim.use_block(Pos::new(2, 1, 3));
    sim.run_until_quiescent(50);
    assert!(
        Descriptor::parse(
            sim.registry()
                .descriptor(sim.world().get(Pos::new(2, 1, 2)))
                .unwrap()
        )
        .flag("extended"),
        "the piston inside the decoration must still extend"
    );
}

#[test]
fn glazed_terracotta_push_only_is_never_pulled_directly_or_via_slime() {
    use crate::Bounds;
    let mut sim = crate::Simulation::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(15, 8, 8)));
    let sp = sim
        .registry_mut()
        .intern("minecraft:sticky_piston[extended=false,facing=east]")
        .unwrap();
    let glazed = sim
        .registry_mut()
        .intern("minecraft:white_glazed_terracotta[facing=north]")
        .unwrap();
    let slime = sim.registry_mut().intern("minecraft:slime_block").unwrap();
    let lever = sim
        .registry_mut()
        .intern("minecraft:lever[face=floor,facing=north,powered=false]")
        .unwrap();
    let stone = sim.registry_mut().intern("minecraft:stone").unwrap();

    // Case 1 (z=2): Sticky piston directly pushes glazed terracotta, then retracts -> must NOT pull it back.
    sim.world_mut().set(Pos::new(2, 2, 2), sp);
    sim.world_mut().set(Pos::new(3, 2, 2), glazed);
    sim.world_mut().set(Pos::new(2, 1, 1), stone);
    sim.world_mut().set(Pos::new(2, 2, 1), lever);

    // Case 2 (z=5): Sticky piston pushes slime + glazed terracotta above slime -> glazed moves forward
    // on push? No, glazed is non-sticky on side, so place glazed BEHIND slime along push line?
    // Place piston at (2,2,5) pushing east -> slime at (3,2,5) -> glazed at (4,2,5). On retract,
    // sticky piston pulls slime from (4,2,5) to (3,2,5), and slime must NOT pull glazed from (5,2,5)!
    sim.world_mut().set(Pos::new(2, 2, 5), sp);
    sim.world_mut().set(Pos::new(3, 2, 5), slime);
    sim.world_mut().set(Pos::new(4, 2, 5), glazed);
    sim.world_mut().set(Pos::new(2, 1, 6), stone);
    sim.world_mut().set(Pos::new(2, 2, 6), lever);

    intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;

    // Extend both pistons
    sim.use_block(Pos::new(2, 2, 1));
    sim.use_block(Pos::new(2, 2, 6));
    sim.run_until_quiescent(20);
    assert_eq!(sim.world().get(Pos::new(4, 2, 2)), glazed, "direct push moves glazed");
    assert_eq!(sim.world().get(Pos::new(5, 2, 5)), glazed, "slime push moves glazed");

    // Retract both pistons
    sim.use_block(Pos::new(2, 2, 1));
    sim.use_block(Pos::new(2, 2, 6));
    sim.run_until_quiescent(20);
    assert_eq!(
        sim.world().get(Pos::new(4, 2, 2)),
        glazed,
        "sticky piston must NOT pull PUSH_ONLY glazed terracotta directly"
    );
    assert_eq!(
        sim.world().get(Pos::new(5, 2, 5)),
        glazed,
        "slime chain must NOT pull PUSH_ONLY glazed terracotta backwards"
    );
    assert_eq!(sim.world().get(Pos::new(3, 2, 5)), slime, "slime itself retracts");
}

#[test]
fn snowy_grass_block_updates_and_triggers_observer() {
    use crate::Bounds;
    let mut sim = crate::Simulation::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(10, 8, 8)));
    let grass = sim
        .registry_mut()
        .intern("minecraft:grass_block[snowy=true]")
        .unwrap();
    let powder = sim.registry_mut().intern("minecraft:powder_snow").unwrap();
    let obs = sim
        .registry_mut()
        .intern("minecraft:observer[facing=east,powered=false]")
        .unwrap();
    let piston = sim
        .registry_mut()
        .intern("minecraft:piston[extended=false,facing=east]")
        .unwrap();
    let lever = sim
        .registry_mut()
        .intern("minecraft:lever[face=floor,facing=north,powered=false]")
        .unwrap();
    let stone = sim.registry_mut().intern("minecraft:stone").unwrap();

    // Grass at (4,2,3) with powder_snow at (4,3,3) and observer at (3,2,3) watching east.
    // Piston at (3,3,3) pushes powder_snow east off the grass block.
    sim.world_mut().set(Pos::new(4, 2, 3), grass);
    sim.world_mut().set(Pos::new(4, 3, 3), powder);
    sim.world_mut().set(Pos::new(3, 2, 3), obs);
    sim.world_mut().set(Pos::new(3, 3, 3), piston);
    sim.world_mut().set(Pos::new(3, 2, 2), stone);
    sim.world_mut().set(Pos::new(3, 3, 2), lever);

    intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;
    assert_eq!(sim.unknown_report(), None);

    sim.use_block(Pos::new(3, 3, 2));
    let mut observer_fired = false;
    for _ in 0..20 {
        sim.step();
        let d = sim.registry().descriptor(sim.world().get(Pos::new(3, 2, 3))).unwrap();
        if d.contains("powered=true") {
            observer_fired = true;
        }
    }
    assert_eq!(
        sim.registry().descriptor(sim.world().get(Pos::new(4, 2, 3))),
        Some("minecraft:grass_block[snowy=false]")
    );
    assert!(observer_fired, "observer watching grass_block must fire when snowy flips");
}

#[test]
fn waterlogged_block_strips_on_piston_land_and_rewaterlogs_from_infinite_water() {
    use crate::Bounds;
    let mut sim = crate::Simulation::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(12, 8, 8)));
    let water = sim.registry_mut().intern("minecraft:water[level=0]").unwrap();
    let fence = sim
        .registry_mut()
        .intern("minecraft:oak_fence[east=false,north=false,south=false,waterlogged=false,west=false]")
        .unwrap();
    let wall_wet = sim
        .registry_mut()
        .intern("minecraft:cobblestone_wall[east=none,north=none,south=none,up=true,waterlogged=true,west=none]")
        .unwrap();
    let piston = sim
        .registry_mut()
        .intern("minecraft:piston[extended=false,facing=east]")
        .unwrap();
    let lever = sim
        .registry_mut()
        .intern("minecraft:lever[face=floor,facing=north,powered=false]")
        .unwrap();
    let stone = sim.registry_mut().intern("minecraft:stone").unwrap();

    // Piston pushes wet wall from (3,2,3) to (4,2,3). Below (4,2,3) is a solid-floor fence (4,1,3).
    // Two water sources flank (4,2,3) at (4,2,2) and (4,2,4) with stone containment around.
    sim.world_mut().set(Pos::new(2, 2, 3), piston);
    sim.world_mut().set(Pos::new(3, 2, 3), wall_wet);
    sim.world_mut().set(Pos::new(4, 1, 3), fence);
    sim.world_mut().set(Pos::new(4, 2, 2), water);
    sim.world_mut().set(Pos::new(4, 2, 4), water);
    // Contain the flanking sources so they don't drain.
    for (x, y, z) in [
        (4, 1, 2), (4, 1, 4), (3, 2, 2), (5, 2, 2), (4, 2, 1),
        (3, 2, 4), (5, 2, 4), (4, 2, 5), (5, 2, 3),
    ] {
        sim.world_mut().set(Pos::new(x, y, z), stone);
    }
    sim.world_mut().set(Pos::new(2, 1, 2), stone);
    sim.world_mut().set(Pos::new(2, 2, 2), lever);

    intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;
    let (water_kinds, bubble_kinds) = fluid_tables(sim.registry());
    sim.set_fluid_tables(water_kinds, bubble_kinds);

    sim.use_block(Pos::new(2, 2, 2));
    // Step 3 ticks so the piston finishes moving (tick 0 event -> lands tick 2).
    for _ in 0..3 {
        sim.step();
    }
    let landed = sim.registry().descriptor(sim.world().get(Pos::new(4, 2, 3))).unwrap();
    assert!(
        landed.contains("cobblestone_wall") && landed.contains("waterlogged=false"),
        "normal piston landing must strip waterlogged=true, got {landed}"
    );
    // Advance 10 ticks so the two flanking sources re-waterlog (4,2,3) via infinite water!
    for _ in 0..10 {
        sim.step();
    }
    let flooded = sim.registry().descriptor(sim.world().get(Pos::new(4, 2, 3))).unwrap();
    assert!(
        flooded.contains("cobblestone_wall") && flooded.contains("waterlogged=true"),
        "infinite water over solid floor must re-waterlog dry SimpleWaterloggedBlock, got {flooded}"
    );
}

#[test]
fn horizontal_honey_block_carries_grounded_minecart() {
    use crate::Bounds;
    let mut sim = crate::Simulation::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(12, 8, 8)));
    let honey = sim.registry_mut().intern("minecraft:honey_block").unwrap();
    let rail = sim
        .registry_mut()
        .intern("minecraft:detector_rail[powered=false,shape=east_west,waterlogged=false]")
        .unwrap();
    let piston = sim
        .registry_mut()
        .intern("minecraft:piston[extended=false,facing=east]")
        .unwrap();
    let lever = sim
        .registry_mut()
        .intern("minecraft:lever[face=floor,facing=north,powered=false]")
        .unwrap();
    let stone = sim.registry_mut().intern("minecraft:stone").unwrap();

    sim.world_mut().set(Pos::new(2, 2, 3), piston);
    sim.world_mut().set(Pos::new(3, 2, 3), honey);
    sim.world_mut().set(Pos::new(3, 3, 3), rail);
    sim.world_mut().set(Pos::new(2, 1, 2), stone);
    sim.world_mut().set(Pos::new(2, 2, 2), lever);

    intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;
    let (mut solidity, frictions, mut heights, webs) = physics_tables(sim.registry());
    solidity[honey.raw() as usize] = true;
    heights[honey.raw() as usize] = 0.9375;
    sim.set_physics_tables(solidity, frictions, heights, webs);
    let (rails, conductors) = rail_tables(sim.registry());
    sim.set_rail_tables(rails, conductors);

    // Spawn a minecart resting directly on top of the honey block (no rail needed).
    sim.world_mut().set(Pos::new(3, 3, 3), StateId::AIR);
    sim.spawn_minecart("minecraft:minecart".to_string(), [3.5, 2.9375, 3.5], [0.0, 0.0, 0.0]);
    sim.step(); // settle on_ground = true
    assert!(sim.minecarts()[0].on_ground, "cart should rest on honey block");
    let x_before = sim.minecarts()[0].pos[0];

    sim.use_block(Pos::new(2, 2, 2));
    for _ in 0..5 {
        sim.step();
    }
    let x_after = sim.minecarts()[0].pos[0];
    assert!(
        (x_after - (x_before + 1.0)).abs() < 1e-6,
        "honey block should carry grounded minecart +1.0 east: {x_before} -> {x_after}"
    );
}

#[test]
fn pre_1_21_9_chain_is_accepted_as_material() {
    use crate::Bounds;
    let mut sim = crate::Simulation::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(4, 4, 4)));
    let chain = sim
        .registry_mut()
        .intern("minecraft:chain[axis=y,waterlogged=false]")
        .unwrap();
    sim.world_mut().set(Pos::new(1, 1, 1), chain);
    intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;
    assert_eq!(sim.unknown_report(), None);
}

#[test]
fn lightning_rod_weak_and_strong_power_all_six_facings() {
    use crate::Bounds;
    use crate::behaviour::ComparatorOutputs;
    use crate::components::PowerSource;

    let facings = [
        ("up", Dir::Up),
        ("down", Dir::Down),
        ("north", Dir::North),
        ("south", Dir::South),
        ("west", Dir::West),
        ("east", Dir::East),
    ];

    for variant in ["minecraft:lightning_rod", "minecraft:waxed_oxidized_lightning_rod"] {
        let mut reg = StateRegistry::new();
        let mut table = BehaviourTable::new();
        let stone = reg.intern("minecraft:stone").unwrap();
        let slime = reg.intern("minecraft:slime_block").unwrap();
        let terracotta = reg
            .intern("minecraft:cyan_glazed_terracotta[facing=north]")
            .unwrap();
        let glass = reg.intern("minecraft:glass").unwrap();
        let honey = reg.intern("minecraft:honey_block").unwrap();
        let mut rods = Vec::new();
        for &(fname, dir) in &facings {
            let off = reg
                .intern(&format!("{variant}[facing={fname},powered=false,waterlogged=false]"))
                .unwrap();
            let on = reg
                .intern(&format!("{variant}[facing={fname},powered=true,waterlogged=false]"))
                .unwrap();
            rods.push((dir, off, on));
        }
        intern_companions(&mut reg);
        let rules = register_all(&mut reg, &mut table);
        assert!(table.unknown().next().is_none(), "{variant} left unknown states");

        let outs = ComparatorOutputs::default();
        let center = Pos::new(3, 3, 3);

        for &(facing, off, on) in &rods {
            assert!(rules.signal_sources.contains(&off));
            assert!(rules.signal_sources.contains(&on));

            // Unpowered emits 0 in all 6 directions.
            let mut world = World::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(7, 7, 7)));
            world.set(center, off);
            for d in crate::pos::ALL_DIRS {
                assert_eq!(rules.signal_strength(&world, &outs, center, d), 0);
            }

            // Powered emits weak 15 in all 6 directions, and strong 15 ONLY into facing.opposite().
            world.set(center, on);
            for d in crate::pos::ALL_DIRS {
                assert_eq!(
                    rules.signal_strength(&world, &outs, center, d),
                    15,
                    "{variant} facing={facing:?} should emit weak 15 toward {d:?}"
                );
                let side = center.offset(d);
                world.set(side, stone);
                let expected = if d == facing.opposite() { 15 } else { 0 };
                assert_eq!(
                    rules.signal_strength(&world, &outs, side, d),
                    expected,
                    "{variant} facing={facing:?} stone at {d:?} should relay {expected}"
                );
                world.set(side, StateId::AIR);
            }

            // Mounted support block conductivity: stone/slime/glazed_terracotta relay; glass/honey do not.
            let mount = center.offset(facing.opposite());
            for (support, expected) in [
                (stone, 15),
                (slime, 15),
                (terracotta, 15),
                (glass, 0),
                (honey, 0),
            ] {
                world.set(mount, support);
                assert_eq!(
                    rules.signal_strength(&world, &outs, mount, facing.opposite()),
                    expected,
                    "{variant} facing={facing:?} through support {support:?}"
                );
            }
        }
    }
}

#[test]
fn lightning_rod_placed_powered_turns_off_after_8_ticks_and_updates_support() {
    use crate::Bounds;

    let mut sim = crate::Simulation::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(6, 6, 6)));
    let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
    let lamp_off = sim
        .registry_mut()
        .intern("minecraft:redstone_lamp[lit=false]")
        .unwrap();
    let rod_on = sim
        .registry_mut()
        .intern("minecraft:lightning_rod[facing=up,powered=true,waterlogged=false]")
        .unwrap();
    let rod_off = sim
        .registry_mut()
        .intern("minecraft:lightning_rod[facing=up,powered=false,waterlogged=false]")
        .unwrap();

    // Rod at (3, 3, 3) pointing UP is mounted on stone at (3, 2, 3).
    // Lamp below stone at (3, 1, 3) hears strong power through stone; lamp at (4, 3, 3) hears weak power.
    sim.world_mut().set(Pos::new(3, 2, 3), stone);
    sim.world_mut().set(Pos::new(3, 1, 3), lamp_off);
    sim.world_mut().set(Pos::new(4, 3, 3), lamp_off);

    intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;

    let lamp_on = sim
        .registry()
        .get("minecraft:redstone_lamp[lit=true]")
        .unwrap();

    // Placing a powered rod schedules an 8-tick turn-off (`LightningRodBlock.onPlace`).
    sim.place_block(Pos::new(3, 3, 3), rod_on);
    // Neighbor updates from place_block reach the adjacent lamp immediately.
    assert_eq!(sim.world().get(Pos::new(4, 3, 3)), lamp_on);
    // Notify the lamp under the support stone (simulating a lit state on the far side of support).
    sim.place_block(Pos::new(3, 1, 3), lamp_on);

    for t in 1..=7 {
        sim.step();
        assert_eq!(
            sim.world().get(Pos::new(3, 3, 3)),
            rod_on,
            "rod should remain powered on tick {t}"
        );
    }
    // Tick 8: scheduled tick clears powered=false and notifies both pos and support block neighbors.
    sim.step();
    assert_eq!(sim.world().get(Pos::new(3, 3, 3)), rod_off);
    // Lamps turn off 4 ticks after losing power.
    for _ in 0..4 {
        sim.step();
    }
    assert_eq!(sim.world().get(Pos::new(4, 3, 3)), lamp_off);
    assert_eq!(
        sim.world().get(Pos::new(3, 1, 3)),
        lamp_off,
        "lamp beyond support stone must turn off via updateNeighbours"
    );

    // Removal while powered (`affectNeighborsAfterRemoval`) must also notify beyond support stone.
    sim.place_block(Pos::new(3, 3, 3), rod_on);
    sim.place_block(Pos::new(3, 1, 3), lamp_on);
    sim.step();
    assert_eq!(sim.world().get(Pos::new(3, 1, 3)), lamp_on);
    sim.place_block(Pos::new(3, 3, 3), StateId::AIR);
    for _ in 0..4 {
        sim.step();
    }
    assert_eq!(
        sim.world().get(Pos::new(3, 1, 3)),
        lamp_off,
        "breaking powered rod must notify support block's neighbors"
    );
}

#[test]
fn lightning_rod_pushed_by_piston_moves_powers_destination_and_compiled_matches() {
    use crate::Bounds;

    let build = |compiled: bool| {
        let mut sim = crate::Simulation::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(10, 6, 6)));
        sim.set_compiled_tick_suppressed(!compiled);
        let piston = sim
            .registry_mut()
            .intern("minecraft:piston[extended=false,facing=east]")
            .unwrap();
        let slime = sim.registry_mut().intern("minecraft:slime_block").unwrap();
        let rod_on = sim
            .registry_mut()
            .intern("minecraft:lightning_rod[facing=up,powered=true,waterlogged=false]")
            .unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=north,powered=false]")
            .unwrap();
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lamp = sim
            .registry_mut()
            .intern("minecraft:redstone_lamp[lit=false]")
            .unwrap();
        let rep = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
            .unwrap();

        // Piston at (2, 2, 2) pushes slime at (3, 2, 2) + powered rod above it at (3, 3, 2) east by 1.
        // Rod lands at (4, 3, 2) mounted on slime at (4, 2, 2), which strongly powers a lamp at (4, 1, 2)
        // and drives a repeater chain at (5, 2, 2) -> (6, 2, 2) -> (7, 2, 2).
        sim.world_mut().set(Pos::new(2, 1, 3), stone);
        sim.world_mut().set(Pos::new(2, 2, 3), lever);
        sim.world_mut().set(Pos::new(2, 2, 2), piston);
        sim.world_mut().set(Pos::new(3, 2, 2), slime);
        sim.world_mut().set(Pos::new(3, 3, 2), rod_on);
        sim.world_mut().set(Pos::new(4, 1, 2), lamp);
        sim.world_mut().set(Pos::new(5, 1, 2), stone);
        sim.world_mut().set(Pos::new(6, 1, 2), stone);
        sim.world_mut().set(Pos::new(7, 1, 2), stone);
        sim.world_mut().set(Pos::new(5, 2, 2), rep);
        sim.world_mut().set(Pos::new(6, 2, 2), rep);
        sim.world_mut().set(Pos::new(7, 2, 2), lamp);

        intern_companions(sim.registry_mut());
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
        sim
    };

    let mut plain = build(false);
    let mut comp = build(true);
    let rod_on = plain
        .registry()
        .get("minecraft:lightning_rod[facing=up,powered=true,waterlogged=false]")
        .unwrap();
    let rod_off = plain
        .registry()
        .get("minecraft:lightning_rod[facing=up,powered=false,waterlogged=false]")
        .unwrap();
    let lamp_on = plain
        .registry()
        .get("minecraft:redstone_lamp[lit=true]")
        .unwrap();

    plain.use_block(Pos::new(2, 2, 3));
    comp.use_block(Pos::new(2, 2, 3));

    let mut saw_landed_lit = false;
    let mut saw_lamp_lit = false;
    let mut saw_chain_lit = false;
    for tick in 1..=25 {
        plain.step();
        comp.step();
        assert_eq!(
            plain.world().raw_states(),
            comp.world().raw_states(),
            "compiled vs plain diverged on tick {tick}"
        );
        if plain.world().get(Pos::new(4, 3, 2)) == rod_on {
            saw_landed_lit = true;
        }
        if plain.world().get(Pos::new(4, 1, 2)) == lamp_on {
            saw_lamp_lit = true;
        }
        if plain.world().get(Pos::new(7, 2, 2)) == lamp_on {
            saw_chain_lit = true;
        }
    }
    assert!(saw_landed_lit, "pushed lightning rod should land powered=true");
    assert!(saw_lamp_lit, "landed rod should strongly power lamp through slime");
    assert!(saw_chain_lit, "strong power through slime should drive downstream repeater chain");
    assert_eq!(
        plain.world().get(Pos::new(4, 3, 2)),
        rod_off,
        "stationary landed rod should turn off 8 ticks after landing"
    );
}

/// Regression for Schem-at/Nucleation#84: oxidized/exposed/weathered copper
/// blocks/grates/chains, lanterns, plain candle, copper torches, carved pumpkins,
/// infested cobblestone, fern, and all potted plants must load as materials.
#[test]
fn decorative_sibling_blocks_load_without_refusal() {
    use crate::Bounds;

    let blocks = [
        "minecraft:cut_copper",
        "minecraft:exposed_cut_copper",
        "minecraft:weathered_cut_copper",
        "minecraft:oxidized_cut_copper",
        "minecraft:exposed_copper",
        "minecraft:weathered_copper",
        "minecraft:oxidized_copper",
        "minecraft:chiseled_copper",
        "minecraft:exposed_chiseled_copper",
        "minecraft:weathered_chiseled_copper",
        "minecraft:oxidized_chiseled_copper",
        "minecraft:copper_grate[waterlogged=false]",
        "minecraft:exposed_copper_grate[waterlogged=false]",
        "minecraft:oxidized_copper_grate[waterlogged=false]",
        "minecraft:waxed_copper_grate[waterlogged=false]",
        "minecraft:waxed_oxidized_copper_grate[waterlogged=false]",
        "minecraft:copper_chain[axis=y,waterlogged=false]",
        "minecraft:oxidized_copper_chain[axis=y,waterlogged=false]",
        "minecraft:lantern[hanging=false,waterlogged=false]",
        "minecraft:soul_lantern[hanging=false,waterlogged=false]",
        "minecraft:candle[candles=1,lit=false,waterlogged=false]",
        "minecraft:white_candle[candles=1,lit=false,waterlogged=false]",
        "minecraft:copper_torch",
        "minecraft:copper_wall_torch[facing=north]",
        "minecraft:carved_pumpkin[facing=north]",
        "minecraft:infested_cobblestone",
        "minecraft:potted_poppy",
        "minecraft:potted_dandelion",
        "minecraft:potted_cactus",
        "minecraft:fern",
    ];

    let mut sim = crate::Simulation::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(40, 4, 4)));
    for (i, block) in blocks.iter().enumerate() {
        let id = sim
            .registry_mut()
            .intern(block)
            .unwrap_or_else(|e| panic!("failed to intern {block}: {e}"));
        sim.world_mut().set(Pos::new(i as i32, 1, 1), id);
    }
    intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;
    assert_eq!(sim.unknown_report(), None);
}

mod indexed_wire_tests {
    use super::*;
    use crate::wire::{WireSide, WireWorld};

    #[test]
    fn every_shape_index_and_api_domain() {
        let mut rules = VanillaRules::default();
        let mut seen = vec![false; 256 * 81];
        let mut world = World::new(crate::Bounds::new(Pos::new(-2, -2, -2), Pos::new(2, 2, 2)));
        let pos = Pos::new(0, 0, 0);
        assert_eq!(rules.wire_with_power(&world, pos, 0), None);
        for power in 0..=u8::MAX {
            for n in [WireSide::None, WireSide::Side, WireSide::Up] {
                for s in [WireSide::None, WireSide::Side, WireSide::Up] {
                    for w in [WireSide::None, WireSide::Side, WireSide::Up] {
                        for e in [WireSide::None, WireSide::Side, WireSide::Up] {
                            let sides = [n, s, w, e];
                            let index = wire_shape_index(power, sides);
                            assert!(!seen[index]);
                            seen[index] = true;
                            assert_eq!(rules.wire_with_shape(power, sides), None);
                            rules.wire_shapes.resize(index + 1, None);
                            let id = StateId((index + 1) as u16);
                            rules.wire_shapes[index] = Some(id);
                            rules.wires.insert(id, (power, sides));
                            world.set(pos, id);
                            assert_eq!(rules.wire_with_shape(power, sides), Some(id));
                            assert_eq!(
                                rules.wire_with_power(&world, pos, power),
                                if power <= 15 { Some(id) } else { None }
                            );
                        }
                    }
                }
            }
        }
        assert!(seen.into_iter().all(|v| v));
        world.set(pos, StateId(u16::MAX));
        assert_eq!(rules.wire_with_power(&world, pos, 0), None);
    }
}
