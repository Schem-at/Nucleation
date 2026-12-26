//! Stateless arithmetic and decoding circuits.

use crate::circuit::{cells, input, output, replay, table, Circuit, Settle, Test};
use crate::grid::{load, Grid};
use crate::{repo, Build, Rng};

const CATEGORY: &str = "combinational";
const EDA: &str = "research/redstone-eda";

pub const ALL: &[(&str, Build)] = &[
    ("full_adder", full_adder),
    ("ripple_carry_adder4", ripple_carry_adder4),
    ("ripple_carry_adder8", ripple_carry_adder8),
    ("ripple_carry_adder16", ripple_carry_adder16),
    ("kogge_stone_adder32", kogge_stone_adder32),
    ("alu8", alu8),
    ("multiplier4x4", multiplier4x4),
];

/// Corner cases of an adder followed by random operands: `[a, b, cin, sum, cout]`.
fn adder_rows(bits: u32, random: usize) -> Vec<Vec<u64>> {
    let top = (1u64 << bits) - 1;
    let mut calls = vec![
        (0, 0, 0),
        (top, 0, 1),
        (top, top, 1),
        (top, 1, 0),
        (0, top, 0),
        (top / 3, top - top / 3, 0),
        (top / 3, top - top / 3, 1),
        (top / 2, 1, 0),
        (top / 2 + 1, top / 2 + 1, 0),
    ];
    let mut rng = Rng::new(0xADD);
    for _ in 0..random {
        calls.push((rng.below(top + 1), rng.below(top + 1), rng.below(2)));
    }
    calls
        .into_iter()
        .map(|(a, b, cin)| {
            let total = a + b + cin;
            vec![a, b, cin, total & top, total >> bits]
        })
        .collect()
}

/// The longest carry path, on its own, from rest.
fn carry_ripple(bits: u32) -> Test {
    let top = (1u64 << bits) - 1;
    table(
        "carry_path",
        &["a", "b", "cin"],
        &["sum", "cout"],
        Settle::Measured,
        vec![vec![top, 0, 1, 0, 1]],
    )
}

/// The tests every adder of `bits` bits carries.
pub fn adder_tests(bits: u32, random: usize) -> Vec<Test> {
    let rows = adder_rows(bits, random);
    vec![
        table("vectors", &ADD_IN, &ADD_OUT, Settle::Measured, rows),
        carry_ripple(bits),
    ]
}

const ADD_IN: [&str; 3] = ["a", "b", "cin"];
const ADD_OUT: [&str; 2] = ["sum", "cout"];

fn full_adder() -> Result<Circuit, String> {
    // Bit 0 of the ripple-carry adder: the cells tile at a pitch of 13 along z
    // and only the carry column crosses a boundary.
    let mut grid = Grid::from_schem(&repo(EDA).join("rca4_cells.schem"))?;
    grid.cells.retain(|p, _| p.2 <= 14);
    let mut rows = Vec::new();
    for call in 0..8u64 {
        let (a, b, cin) = (call & 1, call >> 1 & 1, call >> 2);
        let total = a + b + cin;
        rows.push(vec![a, b, cin, total & 1, total >> 1]);
    }
    Ok(Circuit {
        category: CATEGORY,
        name: "full_adder",
        about: "One-bit full adder from subtracting comparators.",
        source: "research/redstone-eda/cells.py",
        machine: grid.schematic("full_adder"),
        bake: true,
        ports: vec![
            input("a", "bool", vec![(0, 1, 3)]),
            input("b", "bool", vec![(0, 1, 7)]),
            input("cin", "bool", vec![(23, 1, 0)]),
            output("sum", "bool", vec![(21, 1, 11)]),
            output("cout", "bool", vec![(23, 1, 14)]),
        ],
        tests: vec![
            table("truth_table", &ADD_IN, &ADD_OUT, Settle::Measured, rows),
            carry_ripple(1),
        ],
        bench: replay(CATEGORY, 20_000, "truth_table"),
    })
}

fn ripple_carry_adder4() -> Result<Circuit, String> {
    let mut rows = Vec::new();
    for call in 0..512u64 {
        // Counting in a scrambled order moves many bits per call.
        let n = call * 309 % 512;
        let (a, b, cin) = (n & 15, n >> 4 & 15, n >> 8);
        let total = a + b + cin;
        rows.push(vec![a, b, cin, total & 15, total >> 4]);
    }
    Ok(Circuit {
        category: CATEGORY,
        name: "ripple_carry_adder4",
        about: "Four full adder cells joined by abutment; tested exhaustively.",
        source: "research/redstone-eda/rca_cells.py",
        machine: load(&repo(EDA).join("rca4_cells.schem"))?,
        bake: false,
        ports: vec![
            input("a", "unsigned:4", cells((0, 1, 3), (0, 0, 13), 4)),
            input("b", "unsigned:4", cells((0, 1, 7), (0, 0, 13), 4)),
            input("cin", "bool", vec![(23, 1, 0)]),
            output("sum", "unsigned:4", cells((21, 1, 11), (0, 0, 13), 4)),
            output("cout", "bool", vec![(23, 1, 53)]),
        ],
        tests: vec![
            table("exhaustive", &ADD_IN, &ADD_OUT, Settle::Measured, rows),
            table(
                "vectors",
                &ADD_IN,
                &ADD_OUT,
                Settle::Measured,
                adder_rows(4, 23),
            ),
            carry_ripple(4),
        ],
        bench: replay(CATEGORY, 20_000, "vectors"),
    })
}

/// `bits` cells joined by abutment, from the four in the saved adder: the first
/// two, the third as often as needed, and the last.
fn ripple_carry(
    name: &'static str,
    about: &'static str,
    ty: &'static str,
    bits: i32,
) -> Result<Circuit, String> {
    const PITCH: i32 = 13;
    let four = Grid::from_schem(&repo(EDA).join("rca4_cells.schem"))?;
    let mut grid = Grid::new("stone");
    for (&(x, y, z), block) in &four.cells {
        let copies = match z / PITCH {
            0 | 1 => 0..=0,
            2 => 0..=bits - 4,
            _ => bits - 4..=bits - 4,
        };
        for k in copies {
            grid.put((x, y, z + PITCH * k), block.clone());
        }
    }
    let column = |x, z| cells((x, 1, z), (0, 0, PITCH), bits);
    Ok(Circuit {
        category: CATEGORY,
        name,
        about,
        source: "research/redstone-eda/rca_cells.py",
        machine: grid.schematic(name),
        bake: true,
        ports: vec![
            input("a", ty, column(0, 3)),
            input("b", ty, column(0, 7)),
            input("cin", "bool", vec![(23, 1, 0)]),
            output("sum", ty, column(21, 11)),
            output("cout", "bool", vec![(23, 1, PITCH * bits + 1)]),
        ],
        tests: adder_tests(bits as u32, 55),
        bench: replay(CATEGORY, 10_000, "vectors"),
    })
}

fn ripple_carry_adder8() -> Result<Circuit, String> {
    ripple_carry(
        "ripple_carry_adder8",
        "Eight full adder cells joined by abutment.",
        "unsigned:8",
        8,
    )
}

fn ripple_carry_adder16() -> Result<Circuit, String> {
    ripple_carry(
        "ripple_carry_adder16",
        "Sixteen full adder cells joined by abutment; the carry crosses all of them.",
        "unsigned:16",
        16,
    )
}

fn kogge_stone_adder32() -> Result<Circuit, String> {
    Ok(Circuit {
        category: CATEGORY,
        name: "kogge_stone_adder32",
        about: "32-bit Kogge-Stone parallel-prefix adder, over 150,000 blocks.",
        source: "research/redstone-eda/build_ppa.py",
        machine: load(&repo(EDA).join("kogge_stone_32bit.schem"))?,
        bake: false,
        ports: vec![
            input("a", "unsigned:32", cells((0, 1, 0), (17, 0, 0), 32)),
            input("b", "unsigned:32", cells((2, 1, 6), (17, 0, 0), 32)),
            input("cin", "bool", vec![(4, 1, 320)]),
            output("sum", "unsigned:32", cells((11, 7, 356), (17, 0, 0), 32)),
            output("cout", "bool", vec![(555, 7, 331)]),
        ],
        tests: adder_tests(32, 11),
        bench: replay(CATEGORY, 1_000, "vectors"),
    })
}

fn alu8() -> Result<Circuit, String> {
    let mut rng = Rng::new(0xA10);
    let mut operands = vec![
        (0, 0),
        (255, 255),
        (170, 85),
        (255, 1),
        (1, 255),
        (128, 127),
    ];
    for _ in 0..10 {
        operands.push((rng.below(256), rng.below(256)));
    }
    let mut rows = Vec::new();
    for (i, (a, b)) in operands.into_iter().enumerate() {
        let cin = i as u64 & 1;
        // cout is the adder's carry; for the logic operations it means nothing.
        let add = a + b + cin;
        let sub = a + (255 - b) + 1;
        rows.push(vec![a, b, cin, 1, add & 255]);
        rows.push(vec![a, b, cin, 2, sub & 255]);
        rows.push(vec![a, b, cin, 4, a & b]);
        rows.push(vec![a, b, cin, 8, a ^ b]);
    }
    let carry = [
        (200, 100, 1),
        (100, 100, 1),
        (100, 200, 2),
        (200, 100, 2),
        (7, 7, 2),
    ]
    .into_iter()
    .map(|(a, b, op): (u64, u64, u64)| {
        let total = if op == 1 { a + b } else { a + 256 - b };
        vec![a, b, 0, op, total & 255, total >> 8]
    })
    .collect();
    let ops = ["a", "b", "cin", "op"];
    Ok(Circuit {
        category: CATEGORY,
        name: "alu8",
        about: "8-bit ALU. op is one-hot: 1 add, 2 subtract, 4 and, 8 xor.",
        source: "research/redstone-eda/build_alu.py",
        machine: load(&repo(EDA).join("alu_8bit.schem"))?,
        bake: false,
        ports: vec![
            input("a", "unsigned:8", cells((84, 1, 23), (21, 0, 0), 8)),
            input("b", "unsigned:8", cells((84, 1, 0), (21, 0, 0), 8)),
            input("cin", "bool", vec![(63, 1, 15)]),
            input(
                "op",
                "unsigned:4",
                vec![(44, 1, 12), (42, 1, 6), (21, 1, 15), (0, 1, 12)],
            ),
            output("y", "unsigned:8", cells((97, 7, 207), (21, 0, 0), 8)),
            output("cout", "bool", vec![(265, 7, 170)]),
        ],
        tests: vec![
            table("vectors", &ops, &["y"], Settle::Measured, rows),
            table("carry_out", &ops, &["y", "cout"], Settle::Measured, carry),
        ],
        bench: replay(CATEGORY, 5_000, "vectors"),
    })
}

fn multiplier4x4() -> Result<Circuit, String> {
    let rows = (0..256u64)
        .map(|call| {
            let n = call * 151 % 256;
            let (a, b) = (n & 15, n >> 4);
            vec![a, b, a * b]
        })
        .collect();
    let worst = vec![
        vec![15, 15, 225],
        vec![0, 0, 0],
        vec![15, 1, 15],
        vec![15, 15, 225],
    ];
    Ok(Circuit {
        category: CATEGORY,
        name: "multiplier4x4",
        about: "4x4-bit array multiplier in four stacked planes; tested exhaustively.",
        source: "research/redstone-eda/mult4.py",
        machine: load(&repo(EDA).join("mult_4x4.schem"))?,
        bake: false,
        ports: vec![
            input("a", "unsigned:4", cells((0, 1, 0), (0, 0, 3), 4)),
            input("b", "unsigned:4", cells((2, 1, 12), (0, 0, 3), 4)),
            output(
                "p",
                "unsigned:8",
                vec![
                    (11, 7, 17),
                    (11, 19, 128),
                    (11, 31, 128),
                    (11, 43, 128),
                    (28, 43, 128),
                    (45, 43, 128),
                    (62, 43, 128),
                    (79, 43, 97),
                ],
            ),
        ],
        tests: vec![
            table("exhaustive", &["a", "b"], &["p"], Settle::Measured, rows),
            table("extremes", &["a", "b"], &["p"], Settle::Measured, worst),
        ],
        bench: replay(CATEGORY, 5_000, "exhaustive"),
    })
}
