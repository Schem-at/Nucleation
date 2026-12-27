//! Stacked buses: crossings, corners, ramps, joins, branches and towers.

use riscv_cpu::assembly::Assembly;
use riscv_cpu::contract::{scale, EAST, NORTH, SOUTH, UP, WEST};
use riscv_cpu::wall::{Wall, Walls, INVERTED_GT, TOWER_GT};
use riscv_cpu::{TileSim, P3};

fn stack(p: P3, width: i32) -> Vec<P3> {
    (0..width).map(|b| (p.0, p.1 + 2 * b, p.2)).collect()
}

const PATTERNS: [u64; 8] = [
    0,
    0xFFFF_FFFF,
    0x5555_5555,
    0xAAAA_AAAA,
    0x8000_0001,
    0x1234_5678,
    0xEDCB_A987,
    0x0001_8000,
];

/// Three walls that cross each other, with corners and ramps in both directions.
#[test]
fn crossing_walls_do_not_hear_each_other() {
    let mut asm = Assembly::new("crossing");
    let mut walls = Walls::default();
    let a = Wall::new("a", 0..32, (0, 51, 0), EAST).ahead(40);
    let a = a.bend(SOUTH, -1).ahead(20).bend(WEST, 1).to(-6).finish();
    let b = Wall::new("b", 0..32, (10, 50, -10), SOUTH).to(40).finish();
    let c = Wall::new("c", 0..32, (12, 86, -120), SOUTH)
        .ramp(-36)
        .to(40)
        .finish();
    for (name, wall, from) in [
        ("a", a, (0, 51, 0)),
        ("b", b, (10, 50, -10)),
        ("c", c, (12, 86, -120)),
    ] {
        asm.tile.inputs.insert(name.into(), stack(from, 32));
        asm.tile
            .outputs
            .insert(format!("{name}_out"), stack(wall.pos(), 32));
        walls.add(wall);
    }
    let delays = walls.build(&mut asm).unwrap();
    let (tile, report) = asm.finish(0).unwrap();
    println!("{delays:?} {} blocks {} nets", report.blocks, report.nets);

    let mut s = TileSim::new(&tile).unwrap();
    for (i, &p) in PATTERNS.iter().enumerate() {
        for (k, name) in ["a", "b", "c"].into_iter().enumerate() {
            let before: Vec<u64> = ["a_out", "b_out", "c_out"].map(|n| s.read(n)).to_vec();
            let value = PATTERNS[(i + 3 * k) % 8] ^ p;
            let t = s
                .measure(&[(name, value)], &format!("{name}_out"), 200)
                .unwrap();
            assert_eq!(s.read(&format!("{name}_out")), value);
            assert_eq!(t.skew(), 0);
            assert!(t.last == 0 || t.last == delays[name], "{t:?}");
            for (j, other) in ["a_out", "b_out", "c_out"].into_iter().enumerate() {
                assert!(
                    j == k || s.read(other) == before[j],
                    "{name} disturbs {other}"
                );
            }
        }
    }
}

/// A 2-to-1 selection made of a gate on each side and a join, then a latch, a forced field and
/// a branch.
#[test]
fn towers_select_lock_and_force() {
    let mut asm = Assembly::new("towers");
    let mut walls = Walls::default();
    let main = Wall::new("main", 0..32, (0, 50, 0), SOUTH)
        .kill("sel", WEST)
        .ahead(12)
        .latch("en", WEST)
        .ahead(12)
        .force("ones", WEST, vec![0, 7, 8, 31])
        .ahead(6)
        .finish();
    let join_z = 10;
    let side = Wall::new("side", 0..32, (30, 51, join_z), WEST)
        .pass("sel_n", NORTH)
        .to(3)
        .step(-1)
        .to(1)
        .finish();
    let field = Wall::branch("field", 8..16, (1, 50, 22), EAST)
        .ahead(2)
        .step(1)
        .ahead(12)
        .finish();
    asm.tile.inputs.insert("a".into(), stack((0, 50, 0), 32));
    asm.tile
        .inputs
        .insert("b".into(), stack((30, 51, join_z), 32));
    asm.tile.outputs.insert("out".into(), stack(main.pos(), 32));
    let f = field.pos();
    asm.tile.outputs.insert(
        "field".into(),
        (8..16)
            .map(|b| riscv_cpu::contract::add(f, scale(UP, 2 * b)))
            .collect(),
    );
    walls.add(main);
    walls.add(side);
    walls.add(field);
    walls.build(&mut asm).unwrap();
    let (tile, _) = asm.finish(0).unwrap();
    let mut s = TileSim::new(&tile).unwrap();

    for (a, b) in PATTERNS.into_iter().zip(PATTERNS.into_iter().rev()) {
        s.set("a", a);
        s.set("b", b);
        s.set("en", 1);
        s.set("ones", 0);
        for (sel, want) in [(0, a), (1, b)] {
            // `side` passes while its control is high, `main` while it is low.
            s.set("sel_n", sel);
            s.set("sel", sel);
            s.settle(200).unwrap();
            assert_eq!(s.read("out"), want, "sel {sel}");
            assert_eq!(s.read("field"), want >> 8 & 0xFF);
        }
        s.set("en", 0);
        s.settle(200).unwrap();
        s.set("sel", 0);
        s.set("sel_n", 0);
        s.settle(200).unwrap();
        assert_eq!(s.read("out"), b, "locked");
        let t = s.measure(&[("ones", 1)], "out", 200).unwrap();
        assert_eq!(s.read("out"), b | 0x8000_0181);
        assert_eq!(t.skew(), 0);
        assert!(t.last == 0 || t.last >= TOWER_GT);
    }
    const { assert!(INVERTED_GT > TOWER_GT) };
}
