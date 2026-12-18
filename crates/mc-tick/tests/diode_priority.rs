//! Same-tick diode priority captured from Minecraft Java 1.21.8.

use mc_tick::{Bounds, Pos, Simulation, StateId};
fn run_case(i: u32) -> Vec<[u8; 3]> {
    let mut sim = Simulation::new(Bounds::new(Pos::new(-4, 0, -4), Pos::new(4, 4, 4)));
    let mut state = |s: &str| sim.registry_mut().intern(s).unwrap();
    let stone = state("minecraft:stone");
    let source = state("minecraft:redstone_block");
    let data = state("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]");
    let side = state(if i & 4 == 0 {
        "minecraft:repeater[delay=1,facing=north,locked=false,powered=false]"
    } else {
        "minecraft:comparator[facing=north,mode=compare,powered=false]"
    });
    if i >= 8 {
        let end = state(match i / 8 {
            1 => "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]",
            2 => "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]",
            _ => "minecraft:repeater[delay=1,facing=north,locked=false,powered=false]",
        });
        sim.world_mut().set(Pos::new(1, 0, 0), stone);
        sim.world_mut().set(Pos::new(1, 1, 0), end);
    }
    let p = Pos::new(0, 1, 0);
    let locker = Pos::new(0, 1, -1);
    let input = Pos::new(-1, 1, 0);
    let lock_input = Pos::new(0, 1, -2);
    sim.world_mut().set(Pos::new(0, 0, 0), stone);
    sim.world_mut().set(Pos::new(0, 0, -1), stone);
    sim.world_mut().set(p, data);
    sim.world_mut().set(locker, side);
    mc_tick::intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    mc_tick::register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;
    let (solid, frictions, heights, webs) = mc_tick::vanilla::physics_tables(sim.registry());
    sim.set_physics_tables(solid, frictions, heights, webs);
    if i & 1 != 0 {
        sim.place_block(input, source);
    }
    sim.run(8);
    let mut samples = Vec::new();
    for gt in 0..=6 {
        let get = |at| sim.registry().descriptor(sim.world().get(at)).unwrap();
        samples.push([
            get(p).contains("powered=true") as u8,
            get(p).contains("locked=true") as u8,
            get(locker).contains("powered=true") as u8,
        ]);
        if gt == 0 {
            let next = if i & 1 == 0 { source } else { StateId::AIR };
            if i & 2 == 0 {
                sim.place_block(input, next);
            }
            sim.place_block(lock_input, source);
            if i & 2 != 0 {
                sim.place_block(input, next);
            }
        }
        sim.run(1);
    }
    samples
}
// Recorded on Java 1.21.8 by GateDiag, 32 isolated 2-diode races.
// Index = 8 * output neighbour (none, inline, facing back, perpendicular)
// + 4 * comparator as locker + 2 * side first + initial data bit.
#[test]
fn simultaneous_data_and_lock_edges() {
    let expected = b"01011000100110100101100010011010";
    for i in 0..32 {
        for (gt, sample) in run_case(i).into_iter().enumerate() {
            let want = if gt < 2 {
                [(i & 1) as u8, 0, 0]
            } else {
                [expected[i as usize] - b'0', 1, 1]
            };
            assert_eq!(sample, want, "fixture {i}, GT {gt}");
        }
    }
}
