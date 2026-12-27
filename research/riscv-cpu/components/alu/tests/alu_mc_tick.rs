use astra_alu::{build_alu_32, BuiltTile, Point};
use mc_tick::{embed::SimulationBuilder, Bounds, Pos, Simulation as TickEngine};
use mc_tick_jit::{NativeTickGraph as JitSim, TickGraph};
use nucleation::{BlockState, UniversalSchematic};
use std::sync::OnceLock;

fn pos((x, y, z): Point) -> Pos {
    Pos::new(x, y, z)
}
fn board() -> &'static BuiltTile {
    static TILE: OnceLock<BuiltTile> = OnceLock::new();
    TILE.get_or_init(build_alu_32)
}

#[test]
fn physical_contract() {
    let tile = board();
    assert_eq!(tile.dims, (71, 70, 76));
    assert_eq!(tile.blocks.len(), 59_792);
    assert_eq!(tile.latency_gt, 72);
    assert_eq!(tile.inputs.len(), 4);
    assert_eq!(tile.outputs.len(), 3);
    for (map, key, n, x, y0, z) in [
        (&tile.inputs, "a", 32, 47, 5, 0),
        (&tile.inputs, "b", 32, 53, 5, 0),
        (&tile.inputs, "op", 4, 32, 1, 0),
        (&tile.inputs, "br_op", 3, 0, 63, 0),
        (&tile.outputs, "y", 32, 45, 5, 75),
        (&tile.outputs, "br_taken", 1, 3, 69, 75),
        (&tile.outputs, "zero", 1, 36, 36, 75),
    ] {
        assert_eq!(
            map[key],
            (0..n).map(|k| (x, y0 + 2 * k, z)).collect::<Vec<_>>()
        );
        for pin in &map[key] {
            let state = &tile.blocks[pin];
            if z == 0 {
                assert!(state.starts_with("minecraft:lever["));
                let receiver = &tile.blocks[&(pin.0, pin.1, 1)];
                assert!(
                    receiver.starts_with("minecraft:repeater[")
                        && receiver.contains("facing=north")
                );
            } else {
                assert!(state.starts_with("minecraft:repeater[") && state.contains("facing=north"));
            }
        }
    }
    for (&(x, y, z), s) in &tile.blocks {
        let below = (x, y - 1, z);
        let support = match s.split('[').next().unwrap() {
            "minecraft:glass" | "minecraft:light_blue_concrete" => continue,
            "minecraft:redstone_wire" if tile.blocks[&below] == "minecraft:glass" => continue,
            "minecraft:redstone_wire"
            | "minecraft:repeater"
            | "minecraft:comparator"
            | "minecraft:lever" => below,
            "minecraft:redstone_wall_torch" if s.contains("facing=south") => (x, y, z - 1),
            "minecraft:redstone_wall_torch" if s.contains("facing=north") => (x, y, z + 1),
            "minecraft:redstone_wall_torch" if s.contains("facing=east") => (x - 1, y, z),
            "minecraft:redstone_wall_torch" if s.contains("facing=west") => (x + 1, y, z),
            _ => panic!("unexpected {s} at {x},{y},{z}"),
        };
        assert_eq!(tile.blocks[&support], "minecraft:light_blue_concrete");
    }
}

// Test the checked-in file itself and compare it with a fresh physical build.
fn load(tile: &BuiltTile) -> TickEngine {
    let (w, h, d) = tile.dims;
    let mut b = SimulationBuilder::new(Bounds::new(
        Pos::new(-2, -2, -2),
        Pos::new(w + 1, h + 1, d + 1),
    ));
    let schem = UniversalSchematic::from_schematic(include_bytes!("../alu32.schem")).unwrap();
    assert_eq!(schem.metadata.source_data_version, Some(3955));
    let mut count = 0;
    let mut palette = std::collections::HashMap::new();
    for (p, state) in schem.iter_blocks() {
        if state.name == "minecraft:air" {
            continue;
        }
        let q = (p.x, p.y, p.z);
        let generated = &tile.blocks[&q];
        let expected = palette
            .entry(generated)
            .or_insert_with(|| BlockState::from_block_string(generated).unwrap());
        assert_eq!(state, expected, "stale export at {q:?}");
        b.set_block(pos(q), &state.to_string());
        count += 1;
    }
    assert_eq!(count, tile.blocks.len());
    let mut sim = b.build().unwrap();
    sim.discard_recording();
    sim.settle();
    sim.run_until_quiescent(tile.latency_gt as u64 * 2);
    assert!(sim.is_quiescent());
    sim
}
fn golden([a, b, op, br]: [u32; 4]) -> u64 {
    let signed = (a as i32) < (b as i32);
    let y = match op {
        0 => a.wrapping_add(b),
        1 => a.wrapping_sub(b),
        2 => a << (b & 31),
        3 => signed as u32,
        4 => (a < b) as u32,
        5 => a ^ b,
        6 => a >> (b & 31),
        7 => ((a as i32) >> (b & 31)) as u32,
        8 => a | b,
        9 => a & b,
        _ => unreachable!(),
    };
    let taken = match br {
        0 => a == b,
        1 => a != b,
        4 => signed,
        5 => !signed,
        6 => a < b,
        7 => a >= b,
        _ => unreachable!(),
    };
    u64::from(y) | ((taken as u64) << 32) | (((y == 0) as u64) << 33)
}
fn read(outputs: &[Pos], mut f: impl FnMut(Pos) -> u8) -> u64 {
    let mut value = 0;
    for (i, &p) in outputs.iter().enumerate() {
        let v = f(p);
        assert!(matches!(v, 0 | 15));
        value |= ((v == 15) as u64) << i;
    }
    value
}

fn vectors() -> Vec<[u32; 4]> {
    let mut v = vec![[!0, 0, 0, 1], [!0, 1, 0, 5], [0, 1, 1, 6], [0, 0, 1, 0]];
    let branches = [0, 1, 4, 5, 6, 7];
    for op in 0..10 {
        for (a, b) in [
            (0, 0),
            (!0, 1),
            (0, 1),
            (0x80000000, 0x7fffffff),
            (0x7fffffff, 0x80000000),
            (!0, !0),
            (0x7fffffff, 1),
            (0x80000000, !0),
        ] {
            for br in branches {
                v.push([a, b, op, br]);
            }
        }
    }
    for op in [2, 6, 7] {
        for k in 0..32 {
            v.push([0x95ac367b, k, op, branches[k as usize % 6]]);
        }
    }
    let mut s = 0x358bea79u32;
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        s
    };
    for i in 0..32 {
        let bit = 1u32 << i;
        // Walking ones on both buses, and carry/borrow stops at every height.
        v.extend([
            [bit, 0, 5, 1],
            [0, bit, 8, 6],
            [bit - 1, 1, 0, 4],
            [bit, 1, 1, 7],
        ]);
    }
    // Ten pseudorandom operand pairs for every (opcode, funct3).
    for _ in 0..10 {
        for br in branches {
            for op in 0..10 {
                v.push([next(), next(), op, br]);
            }
        }
    }
    // Also change the opcode and branch independently between words.
    for _ in 0..8192 {
        v.push([next(), next(), next() % 10, branches[next() as usize % 6]]);
    }
    // Isolate every source lane at every shift distance, including
    // discarded bits and the single SRA fill lane.
    for op in [2, 6, 7] {
        for i in 0..32 {
            for k in 0..32 {
                v.push([1 << i, k, op, branches[(k + i) as usize % 6]]);
            }
        }
    }
    assert_eq!(v.len(), 12_572);
    v
}
fn repeater(sim: &TickEngine, p: Pos) -> u8 {
    let s = sim.registry().descriptor(sim.world().get(p)).unwrap();
    assert!(s.starts_with("minecraft:repeater["));
    if s.contains("powered=true") {
        15
    } else {
        0
    }
}

#[test]
fn physical_alu() {
    let tile = board();
    let outputs: Vec<_> = ["y", "br_taken", "zero"]
        .iter()
        .flat_map(|&n| tile.outputs[n].iter().copied().map(pos))
        .collect();
    assert_eq!(outputs.len(), 34);
    let mut sim = load(tile);
    let graph = TickGraph::compile(&sim).unwrap();
    let mut jit = JitSim::compile(graph, usize::MAX).unwrap();
    assert_eq!(jit.jit_node_count(), jit.node_count());
    assert!(jit.code_bytes() > 0);
    eprintln!(
        "{} gates, {} native nodes, {} code bytes",
        jit.total_gate_count(),
        jit.jit_node_count(),
        jit.code_bytes()
    );
    let mut prior = [0; 4];
    // Exercise the ordinary scheduler as well as mc-tick's compiled tick
    // engine on the first full-width transitions.
    sim.set_compiled_tick_suppressed(true);
    // Check for late transitions first, then drive the same vectors in
    // reverse order at the minimum documented period, without idle ticks.
    let cases = vectors();
    for (idx, &v) in cases.iter().chain(cases.iter().rev()).enumerate() {
        if idx == 4 {
            sim.set_compiled_tick_suppressed(false);
        }
        for (j, name) in ["a", "b", "op", "br_op"].into_iter().enumerate() {
            for (k, &p) in tile.inputs[name].iter().enumerate() {
                if (prior[j] ^ v[j]) & (1 << k) != 0 {
                    sim.use_block(pos(p));
                    jit.use_block(pos(p)).unwrap();
                }
            }
        }
        // The first two full propagations are MAX + 1 and 0 - 1.
        let carry = match idx {
            1 => Some([Pos::new(4, 5, 17), Pos::new(4, 67, 29)]),
            2 => Some([Pos::new(20, 5, 17), Pos::new(20, 67, 29)]),
            _ => None,
        };
        let mut rise = [None; 2];
        let guard = if idx < cases.len() { 16 } else { 0 };
        for gt in 1..=tile.latency_gt + guard {
            assert!(matches!(sim.run(1), mc_tick::StopReason::Completed));
            jit.step();
            if let Some(probes) = carry {
                for (k, p) in probes.into_iter().enumerate() {
                    let value = repeater(&sim, p);
                    assert_eq!(jit.read_pos(p), Some(value));
                    if value == 15 {
                        rise[k].get_or_insert(gt);
                    }
                }
            }
            // Require every old bit to hold until the exact common edge,
            // then check all new bits through a guard interval.
            let actual = read(&outputs, |p| repeater(&sim, p));
            let native = read(&outputs, |p| jit.read_pos(p).unwrap());
            let expected = golden(if gt < tile.latency_gt { prior } else { v });
            if gt == tile.latency_gt {
                assert!(
                    sim.is_quiescent() && jit.is_quiescent(),
                    "pending updates at case {idx} {v:x?} expected {expected:x} got {actual:x} {native:x}"
                );
            }
            assert!(actual == expected && native == expected,
                "case {idx} {v:x?} gt {gt} want {expected:09x}, tick {actual:09x}, jit {native:09x}");
        }
        if carry.is_some() {
            eprintln!("vector {idx} CCA buffer rising edges {rise:?}");
            let start = if idx == 1 { 26 } else { 24 };
            assert_eq!(rise, [Some(start), Some(start + 16)]);
        }

        prior = v;
    }
}
