//! Circuits written as registers and logic, and laid out by `nucleation-hdl`.
//!
//! Every expected value comes from a small software model next to the circuit.

use crate::circuit::{
    clocked, input, output, replay, row, steps, table, Circuit, Port, Settle, Test,
};
use crate::grid::Grid;
use crate::rtl::{Bus, Rtl};
use crate::{Build, Rng};
use nucleation_hdl::Value;
use serde_json::{json, Value as Json};

const COMBINATIONAL: &str = "combinational";
const SEQUENTIAL: &str = "sequential";

pub const ALL: &[(&str, Build)] = &[
    ("carry_lookahead_adder8", carry_lookahead_adder8),
    ("multiplier8x8", multiplier8x8),
    ("divider4", divider4),
    ("barrel_shifter8", barrel_shifter8),
    ("comparator8", comparator8),
    ("popcount8", popcount8),
    ("parity8", parity8),
    ("priority_encoder8", priority_encoder8),
    ("gray_decoder4", gray_decoder4),
    ("binary_to_bcd8", binary_to_bcd8),
    ("bcd_to_7seg", bcd_to_7seg),
    ("decoder3to8", decoder3to8),
    ("mux8to1", mux8to1),
    ("up_down_counter4", up_down_counter4),
    ("johnson_counter4", johnson_counter4),
    ("lfsr8", lfsr8),
    ("pwm4", pwm4),
    ("sequence_detector", sequence_detector),
    ("traffic_light", traffic_light),
    ("uart_tx8", uart_tx8),
    ("sequential_multiplier4", sequential_multiplier4),
    ("register_file4x4", register_file4x4),
    ("ram8x4", ram8x4),
    ("fifo4x4", fifo4x4),
];

/// Lay the design out and find its ports: one wire is a `bool`, more are an
/// unsigned word.
pub fn circuit(
    category: &'static str,
    name: &'static str,
    about: &'static str,
    design: Rtl,
    tests: Vec<Test>,
    bench: &'static str,
) -> Result<Circuit, String> {
    // One row of pins per port, bit 0 first; the clock below them.
    let mut panel = nucleation_hdl::PortLayout::new();
    let buses = design.inputs().values().chain(design.outputs().values());
    for (y, bus) in buses.enumerate() {
        for (x, net) in bus.iter().enumerate() {
            panel.insert(net.clone(), (x as i32, y as i32));
        }
    }
    if category == SEQUENTIAL {
        let below = design.inputs().len() + design.outputs().len();
        panel.insert("clk".to_string(), (0, below as i32));
    }
    let compiled = nucleation_hdl::compile_blif_with_layout(&design.blif(), name, &panel)
        .map_err(|e| e.to_string())?;
    let min = compiled.stats.bounds.0;
    let shift = |p: (i32, i32, i32)| (p.0 - min.0, p.1 - min.1, p.2 - min.2);
    let mut grid = Grid::new("stone");
    for (p, block) in &compiled.build.cells {
        grid.put(shift(*p), block.clone());
    }
    let lever = |net: &String| {
        let index = compiled.inputs.iter().position(|i| i == net);
        index
            .map(|i| shift(compiled.levers[i].1))
            .ok_or_else(|| format!("no lever for {net}"))
    };
    let probe = |net: &String| match compiled.outputs.iter().find(|(o, _)| o == net) {
        Some((_, Value::Vid(v))) => Ok(shift(compiled.probes[v])),
        other => Err(format!("output {net} is {other:?}")),
    };
    let ty = |bits: usize| -> &'static str {
        const TYPES: [&str; 17] = [
            "",
            "bool",
            "unsigned:2",
            "unsigned:3",
            "unsigned:4",
            "unsigned:5",
            "unsigned:6",
            "unsigned:7",
            "unsigned:8",
            "unsigned:9",
            "unsigned:10",
            "unsigned:11",
            "unsigned:12",
            "unsigned:13",
            "unsigned:14",
            "unsigned:15",
            "unsigned:16",
        ];
        TYPES.get(bits).copied().unwrap_or("unsigned:64")
    };
    let mut ports: Vec<Port> = Vec::new();
    for (name, bus) in design.inputs() {
        let cells = bus.iter().map(lever).collect::<Result<_, _>>()?;
        ports.push(input(name, ty(bus.len()), cells));
    }
    if category == SEQUENTIAL {
        let clock = compiled.clock.as_ref().ok_or("no register, no clock")?;
        ports.push(input("clk", "bool", vec![shift(clock.lever)]));
    }
    for (name, bus) in design.outputs() {
        let cells = bus.iter().map(probe).collect::<Result<_, _>>()?;
        ports.push(output(name, ty(bus.len()), cells));
    }
    let horizon = if compiled.build.cells.len() > 20_000 {
        2_000
    } else {
        10_000
    };
    Ok(Circuit {
        category,
        name,
        about,
        source: "gen_benchmark_schematics, laid out by crates/nucleation-hdl",
        machine: grid.schematic(name),
        bake: true,
        ports,
        tests,
        bench: replay(category, horizon, bench),
    })
}

/// `n` calls in an order that moves many bits at once; `n` is a power of two.
fn scrambled(n: u64) -> impl Iterator<Item = u64> {
    (0..n).map(move |call| call.wrapping_mul(151) % n)
}

fn exhaustive(ins: &[&'static str], outs: &[&'static str], rows: Vec<Vec<u64>>) -> Test {
    table("exhaustive", ins, outs, Settle::Measured, rows)
}

fn vectors(ins: &[&'static str], outs: &[&'static str], rows: Vec<Vec<u64>>) -> Test {
    table("vectors", ins, outs, Settle::Measured, rows)
}

// ------------------------------------------------------------ combinational

fn carry_lookahead_adder8() -> Result<Circuit, String> {
    let mut r = Rtl::new("carry_lookahead_adder8");
    let (a, b, cin) = (r.input("a", 8), r.input("b", 8), r.input("cin", 1));
    let mut carry = cin[0].clone();
    let mut sum = Bus::new();
    for group in 0..2 {
        let bits = 4 * group..4 * group + 4;
        let g: Bus = bits.clone().map(|i| r.and(&a[i], &b[i])).collect();
        let p: Bus = bits.map(|i| r.xor(&a[i], &b[i])).collect();
        // Every carry of the group directly from the carry into the group.
        let mut carries = vec![carry.clone()];
        for i in 0..4 {
            let mut terms = vec![g[i].clone()];
            for from in (0..=i).rev() {
                let source = if from == 0 { &carry } else { &g[from - 1] };
                let mut term = p[from..=i].to_vec();
                term.push(source.clone());
                terms.push(r.all(&term));
            }
            carries.push(r.any(&terms));
        }
        for i in 0..4 {
            sum.push(r.xor(&p[i], &carries[i]));
        }
        carry = carries[4].clone();
    }
    r.output("sum", &sum);
    r.output("cout", &[carry]);
    circuit(
        COMBINATIONAL,
        "carry_lookahead_adder8",
        "8-bit adder; two 4-bit groups compute all their carries at once.",
        r,
        crate::combinational::adder_tests(8, 91),
        "vectors",
    )
}

fn multiplier8x8() -> Result<Circuit, String> {
    let mut r = Rtl::new("multiplier8x8");
    let (a, b) = (r.input("a", 8), r.input("b", 8));
    // Carry-save rows: carries move to the next row, not along this one.
    let mut columns: Vec<Bus> = vec![Bus::new(); 16];
    for i in 0..8 {
        for j in 0..8 {
            let bit = r.and(&a[i], &b[j]);
            columns[i + j].push(bit);
        }
    }
    while columns.iter().any(|c| c.len() > 2) {
        let mut next: Vec<Bus> = vec![Bus::new(); 16];
        for (i, column) in columns.iter().enumerate() {
            for group in column.chunks(3) {
                if let [x, y, z] = group {
                    let (sum, carry) = r.full_add(x, y, z);
                    next[i].push(sum);
                    next[i + 1].push(carry);
                } else {
                    next[i].extend_from_slice(group);
                }
            }
        }
        columns = next;
    }
    let zero = r.constant(0, 1).remove(0);
    let word = |k: usize| -> Bus {
        let bit = |c: &Bus| c.get(k).unwrap_or(&zero).clone();
        columns.iter().map(bit).collect()
    };
    let (product, _) = r.add(&word(0), &word(1), &zero);
    r.output("p", &product);
    let mut rng = Rng::new(0x8E8);
    let mut calls = vec![
        (0, 0),
        (255, 255),
        (255, 1),
        (1, 255),
        (128, 128),
        (85, 170),
        (15, 17),
    ];
    calls.extend((0..8).map(|i| (1 << i, 255)));
    calls.extend((0..8).map(|i| (255, 1 << i)));
    calls.extend((0..41).map(|_| (rng.below(256), rng.below(256))));
    let rows = calls.into_iter().map(|(a, b)| vec![a, b, a * b]).collect();
    circuit(
        COMBINATIONAL,
        "multiplier8x8",
        "8x8-bit multiplier: a carry-save tree over 64 partial products.",
        r,
        vec![vectors(&["a", "b"], &["p"], rows)],
        "vectors",
    )
}

fn divider4() -> Result<Circuit, String> {
    let mut r = Rtl::new("divider4");
    let (n, d) = (r.input("n", 4), r.input("d", 4));
    let (zero, one) = (r.constant(0, 1).remove(0), r.constant(1, 1).remove(0));
    let mut inverted: Bus = d.iter().map(|bit| r.not(bit)).collect();
    inverted.push(one.clone());
    let mut rest: Bus = vec![zero; 4];
    let mut quotient = Bus::new();
    // Restoring division, one row per quotient bit from the top.
    for i in (0..4).rev() {
        let mut shifted = vec![n[i].clone()];
        shifted.extend_from_slice(&rest);
        let (difference, fits) = r.add(&shifted, &inverted, &one);
        rest = r.mux(&fits, &shifted[..4], &difference[..4]);
        quotient.insert(0, fits);
    }
    r.output("q", &quotient);
    r.output("r", &rest);
    // Dividing by zero gives the dividend back and an all-ones quotient.
    let rows = scrambled(256)
        .map(|x| {
            let (n, d) = (x & 15, x >> 4);
            vec![
                n,
                d,
                n.checked_div(d).unwrap_or(15),
                n.checked_rem(d).unwrap_or(n),
            ]
        })
        .collect();
    circuit(
        COMBINATIONAL,
        "divider4",
        "4-bit restoring divider: q = n / d, r = n mod d. d = 0 gives q = 15, r = n.",
        r,
        vec![exhaustive(&["n", "d"], &["q", "r"], rows)],
        "exhaustive",
    )
}

fn barrel_shifter8() -> Result<Circuit, String> {
    let mut r = Rtl::new("barrel_shifter8");
    let (d, by, rotate) = (r.input("d", 8), r.input("by", 3), r.input("rotate", 1));
    let mut word = d;
    for (stage, bit) in by.iter().enumerate() {
        let distance = 1 << stage;
        let moved: Bus = (0..8)
            .map(|i| {
                if i >= distance {
                    word[i - distance].clone()
                } else {
                    // Bits leaving the top come back only when rotating.
                    r.and(&word[i + 8 - distance], &rotate[0])
                }
            })
            .collect();
        word = r.mux(bit, &word, &moved);
    }
    r.output("y", &word);
    let mut rng = Rng::new(0xBA5);
    let mut rows = Vec::new();
    for by in 0..8u32 {
        for d in [0x01, 0x80, 0xA5, rng.below(256), rng.below(256)] {
            for rotate in 0..2u64 {
                let y = if rotate == 1 {
                    u64::from((d as u8).rotate_left(by))
                } else {
                    d << by & 255
                };
                rows.push(vec![d, by.into(), rotate, y]);
            }
        }
    }
    circuit(
        COMBINATIONAL,
        "barrel_shifter8",
        "Shifts or rotates a byte left by 0 to 7 places.",
        r,
        vec![vectors(&["d", "by", "rotate"], &["y"], rows)],
        "vectors",
    )
}

fn comparator8() -> Result<Circuit, String> {
    let mut r = Rtl::new("comparator8");
    let (a, b) = (r.input("a", 8), r.input("b", 8));
    let mut pairs: Vec<(String, String)> = (0..8)
        .map(|i| {
            (
                r.table(&[&a[i], &b[i]], |v| v == 2),
                r.table(&[&a[i], &b[i]], |v| v == 0 || v == 3),
            )
        })
        .collect();
    // (less, equal) of two halves combine, the upper half deciding first.
    while pairs.len() > 1 {
        pairs = pairs
            .chunks(2)
            .map(|half| {
                let ((low_lt, low_eq), (high_lt, high_eq)) = (&half[0], &half[1]);
                let less = r.table(&[high_lt, high_eq, low_lt], |v| v & 1 == 1 || v == 6);
                (less, r.and(high_eq, low_eq))
            })
            .collect();
    }
    let (less, equal) = pairs.remove(0);
    let greater = r.table(&[&less, &equal], |v| v == 0);
    r.output("lt", &[less]);
    r.output("eq", &[equal]);
    r.output("gt", &[greater]);
    let mut rng = Rng::new(0xC38);
    let mut calls = vec![
        (0, 0),
        (255, 255),
        (0, 255),
        (255, 0),
        (127, 128),
        (128, 127),
    ];
    for i in 0..8 {
        calls.extend([(1 << i, 0), (255, 255 ^ (1 << i)), (170, 170 ^ (1 << i))]);
    }
    calls.extend((0..34).map(|_| (rng.below(256), rng.below(256))));
    let rows = calls
        .into_iter()
        .map(|(a, b): (u64, u64)| vec![a, b, (a < b).into(), (a == b).into(), (a > b).into()])
        .collect();
    circuit(
        COMBINATIONAL,
        "comparator8",
        "Unsigned magnitude comparator: lt, eq and gt of two bytes.",
        r,
        vec![vectors(&["a", "b"], &["lt", "eq", "gt"], rows)],
        "vectors",
    )
}

fn popcount8() -> Result<Circuit, String> {
    let mut r = Rtl::new("popcount8");
    let d = r.input("d", 8);
    let (s0, c0) = r.full_add(&d[0], &d[1], &d[2]);
    let (s1, c1) = r.full_add(&d[3], &d[4], &d[5]);
    let (s2, c2) = r.full_add(&d[6], &d[7], &s0);
    let one = r.xor(&s1, &s2);
    let c3 = r.and(&s1, &s2);
    let counts = [c0, c1, c2, c3];
    let pins: Vec<&str> = counts.iter().map(String::as_str).collect();
    let rest: Bus = (0..3)
        .map(|bit| r.lookup(&pins, |v| v.count_ones() >> bit & 1 == 1))
        .collect();
    let mut n = vec![one];
    n.extend(rest);
    r.output("n", &n);
    let rows = scrambled(256)
        .map(|d| vec![d, d.count_ones().into()])
        .collect();
    circuit(
        COMBINATIONAL,
        "popcount8",
        "Counts the ones in a byte.",
        r,
        vec![exhaustive(&["d"], &["n"], rows)],
        "exhaustive",
    )
}

fn parity8() -> Result<Circuit, String> {
    let mut r = Rtl::new("parity8");
    let d = r.input("d", 8);
    let mut level = d;
    while level.len() > 1 {
        level = level.chunks(2).map(|p| r.xor(&p[0], &p[1])).collect();
    }
    r.output("odd", &level);
    let rows = scrambled(256)
        .map(|d| vec![d, u64::from(d.count_ones() & 1)])
        .collect();
    circuit(
        COMBINATIONAL,
        "parity8",
        "Parity of a byte: odd is 1 when an odd number of bits are set.",
        r,
        vec![exhaustive(&["d"], &["odd"], rows)],
        "exhaustive",
    )
}

fn priority_encoder8() -> Result<Circuit, String> {
    let mut r = Rtl::new("priority_encoder8");
    let d = r.input("d", 8);
    let half = |r: &mut Rtl, bits: &[String]| {
        let pins: Vec<&str> = bits.iter().map(String::as_str).collect();
        let top = |v: u32| v.checked_ilog2().unwrap_or(0);
        [
            r.table(&pins, |v| top(v) & 1 == 1),
            r.table(&pins, |v| top(v) >> 1 == 1),
            r.table(&pins, |v| v != 0),
        ]
    };
    let low = half(&mut r, &d[..4]);
    let high = half(&mut r, &d[4..]);
    let mut index = r.mux(&high[2], &low[..2], &high[..2]);
    index.push(high[2].clone());
    let any = r.or(&low[2], &high[2]);
    r.output("index", &index);
    r.output("valid", &[any]);
    let rows = scrambled(256)
        .map(|d| vec![d, d.checked_ilog2().unwrap_or(0).into(), (d != 0).into()])
        .collect();
    circuit(
        COMBINATIONAL,
        "priority_encoder8",
        "Index of the highest set bit of a byte; valid is 0 when there is none.",
        r,
        vec![exhaustive(&["d"], &["index", "valid"], rows)],
        "exhaustive",
    )
}

fn gray_decoder4() -> Result<Circuit, String> {
    let mut r = Rtl::new("gray_decoder4");
    let g = r.input("gray", 4);
    let bits: Bus = (0..4)
        .map(|i| {
            let pins: Vec<&str> = g[i..].iter().map(String::as_str).collect();
            r.lookup(&pins, |v| v.count_ones() & 1 == 1)
        })
        .collect();
    r.output("bin", &bits);
    let row = |n: u64| vec![n ^ n >> 1, n];
    circuit(
        COMBINATIONAL,
        "gray_decoder4",
        "Gray code to binary; consecutive codes differ in one bit.",
        r,
        vec![
            table(
                "counting",
                &["gray"],
                &["bin"],
                Settle::Measured,
                (0..16).map(row).collect(),
            ),
            exhaustive(
                &["gray"],
                &["bin"],
                (0..16).map(|n| row(n * 7 % 16)).collect(),
            ),
        ],
        "exhaustive",
    )
}

fn binary_to_bcd8() -> Result<Circuit, String> {
    let mut r = Rtl::new("binary_to_bcd8");
    let bin = r.input("bin", 8);
    let zero = r.constant(0, 1).remove(0);
    // Double dabble: shift bits in from the top, first adding 3 to every digit
    // that would reach ten.
    let mut digits: Vec<Bus> = vec![vec![zero; 4]; 3];
    for bit in bin.iter().rev() {
        let mut carry = bit.clone();
        for digit in &mut digits {
            let pins: Vec<&str> = digit.iter().map(String::as_str).collect();
            let adjusted: Bus = (0..4)
                .map(|b| r.lookup(&pins, |v| (if v >= 5 { v + 3 } else { v }) >> b & 1 == 1))
                .collect();
            let mut next = vec![carry];
            next.extend_from_slice(&adjusted[..3]);
            carry = adjusted[3].clone();
            *digit = next;
        }
    }
    r.output("ones", &digits[0]);
    r.output("tens", &digits[1]);
    r.output("hundreds", &digits[2][..2]);
    let row = |n: u64| vec![n, n % 10, n / 10 % 10, n / 100];
    let outs = ["ones", "tens", "hundreds"];
    circuit(
        COMBINATIONAL,
        "binary_to_bcd8",
        "Byte to three decimal digits by double dabble.",
        r,
        vec![
            exhaustive(&["bin"], &outs, scrambled(256).map(row).collect()),
            table(
                "digit_edges",
                &["bin"],
                &outs,
                Settle::Measured,
                [0, 9, 10, 99, 100, 199, 200, 255].map(row).to_vec(),
            ),
        ],
        "exhaustive",
    )
}

/// Lit segments per digit, `a` in bit 0 to `g` in bit 6.
const SEGMENTS: [u64; 10] = [
    0b011_1111, 0b000_0110, 0b101_1011, 0b100_1111, 0b110_0110, 0b110_1101, 0b111_1101, 0b000_0111,
    0b111_1111, 0b110_1111,
];

fn bcd_to_7seg() -> Result<Circuit, String> {
    let mut r = Rtl::new("bcd_to_7seg");
    let bcd = r.input("bcd", 4);
    let pins: Vec<&str> = bcd.iter().map(String::as_str).collect();
    let glyph = |n: u64| SEGMENTS.get(n as usize).copied().unwrap_or(0);
    let seg: Bus = (0..7)
        .map(|s| r.lookup(&pins, |n| glyph(n.into()) >> s & 1 == 1))
        .collect();
    r.output("seg", &seg);
    let row = |n: u64| vec![n, glyph(n)];
    circuit(
        COMBINATIONAL,
        "bcd_to_7seg",
        "Decimal digit to seven segments: bit 0 is segment a, bit 6 is g. Codes over 9 are blank.",
        r,
        vec![
            table(
                "digits",
                &["bcd"],
                &["seg"],
                Settle::Measured,
                (0..10).map(row).collect(),
            ),
            exhaustive(
                &["bcd"],
                &["seg"],
                (0..16).map(|n| row(n * 7 % 16)).collect(),
            ),
        ],
        "exhaustive",
    )
}

fn decoder3to8() -> Result<Circuit, String> {
    let mut r = Rtl::new("decoder3to8");
    let (sel, en) = (r.input("sel", 3), r.input("en", 1));
    let y: Bus = (0..8)
        .map(|n| r.table(&[&sel[0], &sel[1], &sel[2], &en[0]], |v| v == 8 + n))
        .collect();
    r.output("y", &y);
    let rows = (0..16u64)
        .map(|call| {
            let n = call * 11 % 16;
            let (sel, en) = (n & 7, n >> 3);
            vec![sel, en, en << sel]
        })
        .collect();
    circuit(
        COMBINATIONAL,
        "decoder3to8",
        "3-to-8 line decoder with enable.",
        r,
        vec![
            exhaustive(&["sel", "en"], &["y"], rows),
            steps(
                "disabled_is_silent",
                vec![
                    json!({"in":{"sel":5,"en":true},"out":{"y":32}}),
                    json!({"in":{"en":false},"out":{"y":0}}),
                    json!({"in":{"sel":2},"out":{"y":0},"edges":{"y":0}}),
                ],
            ),
        ],
        "exhaustive",
    )
}

fn mux8to1() -> Result<Circuit, String> {
    let mut r = Rtl::new("mux8to1");
    let (d, sel) = (r.input("d", 8), r.input("sel", 3));
    let lanes: Vec<Bus> = d.into_iter().map(|bit| vec![bit]).collect();
    let y = r.select(&sel, &lanes);
    r.output("y", &y);
    let row = |d: u64, sel: u64| vec![d, sel, d >> sel & 1];
    let mut rows = Vec::new();
    for sel in 0..8 {
        rows.push(row(1 << sel, sel));
        rows.push(row(255 ^ (1 << sel), sel));
    }
    let mut rng = Rng::new(0x3C5);
    rows.extend((0..48).map(|_| row(rng.below(256), rng.below(8))));
    circuit(
        COMBINATIONAL,
        "mux8to1",
        "8-to-1 multiplexer: three levels of 2-to-1.",
        r,
        vec![vectors(&["d", "sel"], &["y"], rows)],
        "vectors",
    )
}

// --------------------------------------------------------------- sequential

fn up_down_counter4() -> Result<Circuit, String> {
    let mut r = Rtl::new("up_down_counter4");
    let (en, up, rst) = (r.input("en", 1), r.input("up", 1), r.input("rst", 1));
    let q = r.state("q", 4);
    // Add 1, or 15 to go down, or 0 while disabled.
    let down = r.table(&[&en[0], &up[0]], |v| v == 1);
    let step = vec![en[0].clone(), down.clone(), down.clone(), down];
    let zero = r.constant(0, 1).remove(0);
    let (next, _) = r.add(&q, &step, &zero);
    r.reg_reset(&q, &next, &rst[0], 0);
    r.output("q", &q);
    let mut rows = Vec::new();
    let mut count = 0u64;
    let mut rng = Rng::new(0x0D4);
    for i in 0..44 {
        let (en, up) = match i {
            0..=16 => (1, 1),
            17..=19 => (0, i & 1),
            20..=27 => (1, 0),
            _ => (rng.below(4).min(1), rng.below(2)),
        };
        count = (count + en * if up == 1 { 1 } else { 15 }) & 15;
        rows.push(row(&[en, up, count]));
    }
    circuit(
        SEQUENTIAL,
        "up_down_counter4",
        "4-bit counter with enable, direction and synchronous reset.",
        r,
        vec![
            clocked("counts_both_ways", &["en", "up"], &["q"], rows),
            clocked(
                "reset_wins",
                &["en", "up", "rst"],
                &["q"],
                [
                    [1, 1, 0, 1],
                    [1, 1, 0, 2],
                    [1, 1, 1, 0],
                    [1, 1, 1, 0],
                    [1, 0, 0, 15],
                ]
                .map(|r| row(&r))
                .to_vec(),
            ),
        ],
        "counts_both_ways",
    )
}

fn johnson_counter4() -> Result<Circuit, String> {
    let mut r = Rtl::new("johnson_counter4");
    let rst = r.input("rst", 1);
    let q = r.state("q", 4);
    let mut next = vec![r.not(&q[3])];
    next.extend_from_slice(&q[..3]);
    r.reg_reset(&q, &next, &rst[0], 0);
    r.output("q", &q);
    let mut state = 0u64;
    let rows = (0..18)
        .map(|_| {
            state = (state << 1 | (state >> 3 ^ 1)) & 15;
            row(&[state])
        })
        .collect();
    circuit(
        SEQUENTIAL,
        "johnson_counter4",
        "Twisted ring counter: eight states, one bit changing per clock.",
        r,
        vec![clocked("two_turns", &[], &["q"], rows)],
        "two_turns",
    )
}

fn lfsr8() -> Result<Circuit, String> {
    let mut r = Rtl::new("lfsr8");
    let rst = r.input("rst", 1);
    let q = r.state("q", 8);
    let feedback = r.lookup(&[&q[7], &q[5], &q[4], &q[3]], |v| v.count_ones() & 1 == 1);
    let mut next = vec![feedback];
    next.extend_from_slice(&q[..7]);
    r.reg_reset(&q, &next, &rst[0], 1);
    r.output("q", &q);
    let mut state = 1u64;
    let mut seen = std::collections::BTreeSet::new();
    let rows: Vec<Vec<Json>> = (0..256)
        .map(|_| {
            let bit = (state >> 7 ^ state >> 5 ^ state >> 4 ^ state >> 3) & 1;
            state = (state << 1 | bit) & 255;
            seen.insert(state);
            row(&[state])
        })
        .collect();
    assert_eq!(seen.len(), 255, "the taps must give the full period");
    circuit(
        SEQUENTIAL,
        "lfsr8",
        "Pseudo-random bytes from a linear feedback shift register, taps 8 6 5 4: period 255.",
        r,
        vec![
            clocked("first_32", &[], &["q"], rows[..32].to_vec()),
            clocked("full_period", &[], &["q"], rows),
        ],
        "first_32",
    )
}

fn pwm4() -> Result<Circuit, String> {
    let mut r = Rtl::new("pwm4");
    let (duty, rst) = (r.input("duty", 4), r.input("rst", 1));
    let (one, phase) = (r.constant(1, 1).remove(0), r.state("phase", 4));
    let next = r.increment(&phase, &one);
    r.reg_reset(&phase, &next, &rst[0], 0);
    // phase < duty, as the carry out of duty + !phase.
    let inverted: Bus = phase.iter().map(|b| r.not(b)).collect();
    let zero = r.constant(0, 1).remove(0);
    let (_, on) = r.add(&duty, &inverted, &zero);
    r.output("out", &[on]);
    r.output("phase", &phase);
    let mut rows = Vec::new();
    for (i, duty) in [5u64, 0, 15].into_iter().enumerate() {
        for tick in 1..=16u64 {
            let phase = (16 * i as u64 + tick) % 16;
            rows.push(row(&[duty, (phase < duty).into(), phase]));
        }
    }
    circuit(
        SEQUENTIAL,
        "pwm4",
        "Pulse-width modulator: out is high for duty of every 16 clocks.",
        r,
        vec![clocked(
            "three_duty_cycles",
            &["duty"],
            &["out", "phase"],
            rows,
        )],
        "three_duty_cycles",
    )
}

fn sequence_detector() -> Result<Circuit, String> {
    let mut r = Rtl::new("sequence_detector");
    let (bit, rst) = (r.input("bit", 1), r.input("rst", 1));
    let last = r.state("last", 4);
    let mut next = bit;
    next.extend_from_slice(&last[..3]);
    r.reg_reset(&last, &next, &rst[0], 0);
    let pins: Vec<&str> = last.iter().map(String::as_str).collect();
    let hit = r.table(&pins, |v| v == 0b1011);
    r.output("hit", &[hit]);
    let mut last = 0u64;
    let mut rng = Rng::new(0x1011);
    let rows = (0..40)
        .map(|i| {
            // Starts with 1011011: two hits sharing a one.
            let bit = [1, 0, 1, 1, 0, 1, 1].get(i).copied();
            let bit = bit.unwrap_or_else(|| rng.below(2));
            last = (last << 1 | bit) & 15;
            row(&[bit, (last == 0b1011).into()])
        })
        .collect();
    circuit(
        SEQUENTIAL,
        "sequence_detector",
        "Raises hit when the last four bits were 1011; matches may overlap.",
        r,
        vec![clocked("finds_1011", &["bit"], &["hit"], rows)],
        "finds_1011",
    )
}

fn traffic_light() -> Result<Circuit, String> {
    // Main green (waits for a car), main yellow, side green, side yellow.
    const MAIN: [u64; 4] = [4, 2, 1, 1];
    const SIDE: [u64; 4] = [1, 1, 4, 2];
    let mut r = Rtl::new("traffic_light");
    let (car, rst) = (r.input("car", 1), r.input("rst", 1));
    let s = r.state("state", 2);
    let go = r.table(&[&s[0], &s[1], &car[0]], |v| v != 0);
    let next = r.increment(&s, &go);
    r.reg_reset(&s, &next, &rst[0], 0);
    for (name, colours) in [("main", MAIN), ("side", SIDE)] {
        let lamps: Bus = (0..3)
            .map(|c| r.table(&[&s[0], &s[1]], |v| colours[v as usize] >> c & 1 == 1))
            .collect();
        r.output(name, &lamps);
    }
    let mut state = 0usize;
    let rows = [0, 0, 1, 0, 0, 0, 0, 1, 1, 1, 1, 1, 0, 0, 0, 0]
        .into_iter()
        .map(|car| {
            if state != 0 || car == 1 {
                state = (state + 1) % 4;
            }
            row(&[car, MAIN[state], SIDE[state]])
        })
        .collect();
    circuit(
        SEQUENTIAL,
        "traffic_light",
        "Crossing controller; the main road stays green until a car waits. 1 red, 2 yellow, 4 green.",
        r,
        vec![clocked("two_rounds", &["car"], &["main", "side"], rows)],
        "two_rounds",
    )
}

fn uart_tx8() -> Result<Circuit, String> {
    let mut r = Rtl::new("uart_tx8");
    let (d, start, rst) = (r.input("d", 8), r.input("start", 1), r.input("rst", 1));
    let (frame, left) = (r.state("frame", 9), r.state("left", 4));
    let (zero, one) = (r.constant(0, 1).remove(0), r.constant(1, 1).remove(0));
    let busy = r.any(&left);
    let load = r.table(&[&start[0], &busy], |v| v == 1);
    // Start bit first, then the byte; ones shifted in behind are the stop bit.
    let mut shifted = frame[1..].to_vec();
    shifted.push(one.clone());
    let mut word = vec![zero.clone()];
    word.extend(d);
    let next = r.mux(&load, &shifted, &word);
    r.reg_reset(&frame, &next, &rst[0], 0x1FF);
    // Minus one while busy; ten bits to send after a load.
    let minus: Bus = vec![busy.clone(); 4];
    let (fewer, _) = r.add(&left, &minus, &zero);
    let ten = r.constant(10, 4);
    let next = r.mux(&load, &fewer, &ten);
    r.reg_reset(&left, &next, &rst[0], 0);
    r.output("tx", &frame[..1]);
    r.output("busy", &[busy]);
    let mut rows = vec![row(&[0, 0, 1, 0])];
    for byte in [0x55u64, 0x00, 0xC3] {
        rows.push(row(&[byte, 1, 0, 1]));
        for i in 0..9 {
            // The input may change once the byte is taken.
            rows.push(row(&[
                byte ^ 255,
                1,
                if i < 8 { byte >> i & 1 } else { 1 },
                1,
            ]));
        }
        rows.push(row(&[0, 0, 1, 0]));
    }
    circuit(
        SEQUENTIAL,
        "uart_tx8",
        "Serial transmitter: one start bit, eight data bits, one stop bit, one bit per clock.",
        r,
        vec![clocked(
            "three_bytes",
            &["d", "start"],
            &["tx", "busy"],
            rows,
        )],
        "three_bytes",
    )
}

fn sequential_multiplier4() -> Result<Circuit, String> {
    let mut r = Rtl::new("sequential_multiplier4");
    let (a, b) = (r.input("a", 4), r.input("b", 4));
    let (start, rst) = (r.input("start", 1), r.input("rst", 1));
    let (p, m, left) = (r.state("p", 8), r.state("m", 4), r.state("left", 3));
    let zero = r.constant(0, 1).remove(0);
    let busy = r.any(&left);
    // The multiplier sits in the low half and leaves one bit per step.
    let addend: Bus = m.iter().map(|bit| r.and(bit, &p[0])).collect();
    let (mut step, carry) = r.add(&p[4..], &addend, &zero);
    step.push(carry);
    let mut stepped = p[1..4].to_vec();
    stepped.extend(step);
    let idle_or_step = r.mux(&busy, &p, &stepped);
    let load = r.table(&[&start[0], &busy], |v| v == 1);
    let mut operand = b;
    operand.extend(vec![zero.clone(); 4]);
    let next = r.mux(&load, &idle_or_step, &operand);
    r.reg_reset(&p, &next, &rst[0], 0);
    let next = r.mux(&load, &m, &a);
    r.reg_reset(&m, &next, &rst[0], 0);
    let (fewer, _) = r.add(&left, &vec![busy.clone(); 3], &zero);
    let four = r.constant(4, 3);
    let next = r.mux(&load, &fewer, &four);
    r.reg_reset(&left, &next, &rst[0], 0);
    r.output("p", &p);
    r.output("busy", &[busy]);
    let mut rows = Vec::new();
    for (a, b) in [(15u64, 15u64), (0, 9), (9, 1), (7, 12), (10, 5), (1, 15)] {
        rows.push(vec![a.into(), b.into(), 1.into(), Json::Null, 1.into()]);
        for left in (0..4).rev() {
            // The operands may change once they are taken.
            let p = if left == 0 { json!(a * b) } else { Json::Null };
            let busy = u64::from(left != 0);
            rows.push(vec![
                (15 - a).into(),
                (15 - b).into(),
                0.into(),
                p,
                busy.into(),
            ]);
        }
    }
    circuit(
        SEQUENTIAL,
        "sequential_multiplier4",
        "Shift-and-add multiplier: 4 x 4 bits in four clocks after start, with one adder.",
        r,
        vec![clocked(
            "products",
            &["a", "b", "start"],
            &["p", "busy"],
            rows,
        )],
        "products",
    )
}

/// `words` registers of `width` bits with one write port. Returns their outputs.
pub fn memory(
    r: &mut Rtl,
    words: usize,
    write: &str,
    addr: &[String],
    data: &[String],
    rst: &str,
) -> Vec<Bus> {
    const NAMES: [&str; 8] = ["w0", "w1", "w2", "w3", "w4", "w5", "w6", "w7"];
    let lines = r.decode(addr);
    (0..words)
        .map(|i| {
            let q = r.state(NAMES[i], data.len());
            let enable = r.and(&lines[i], write);
            let next = r.mux(&enable, &q, data);
            r.reg_reset(&q, &next, rst, 0);
            q
        })
        .collect()
}

fn register_file4x4() -> Result<Circuit, String> {
    let mut r = Rtl::new("register_file4x4");
    let (we, rd, d) = (r.input("we", 1), r.input("rd", 2), r.input("d", 4));
    let (ra, rb, rst) = (r.input("ra", 2), r.input("rb", 2), r.input("rst", 1));
    let words = memory(&mut r, 4, &we[0], &rd, &d, &rst[0]);
    let a = r.select(&ra, &words);
    let b = r.select(&rb, &words);
    r.output("a", &a);
    r.output("b", &b);
    let mut words = [0u64; 4];
    let mut rng = Rng::new(0x4F4);
    let rows = (0..48u64)
        .map(|i| {
            // Fill, read back every pair, then random traffic.
            let (we, rd, d) = match i {
                0..=3 => (1, i, [9, 6, 15, 1][i as usize]),
                4..=11 => (0, rng.below(4), rng.below(16)),
                _ => (rng.below(2), rng.below(4), rng.below(16)),
            };
            let (ra, rb) = if i < 12 {
                (i % 4, 3 - i % 4)
            } else {
                (rng.below(4), rng.below(4))
            };
            if we == 1 {
                words[rd as usize] = d;
            }
            row(&[we, rd, d, ra, rb, words[ra as usize], words[rb as usize]])
        })
        .collect();
    circuit(
        SEQUENTIAL,
        "register_file4x4",
        "Four 4-bit registers: one write port, two independent read ports.",
        r,
        vec![clocked(
            "write_and_read",
            &["we", "rd", "d", "ra", "rb"],
            &["a", "b"],
            rows,
        )],
        "write_and_read",
    )
}

fn ram8x4() -> Result<Circuit, String> {
    let mut r = Rtl::new("ram8x4");
    let (we, addr, d, rst) = (
        r.input("we", 1),
        r.input("addr", 3),
        r.input("d", 4),
        r.input("rst", 1),
    );
    let words = memory(&mut r, 8, &we[0], &addr, &d, &rst[0]);
    let q = r.select(&addr, &words);
    r.output("q", &q);
    let mut words = [0u64; 8];
    let mut rng = Rng::new(0x8A4);
    let mut rows = Vec::new();
    let mut access = |we: u64, addr: u64, d: u64| {
        if we == 1 {
            words[addr as usize] = d;
        }
        rows.push(row(&[we, addr, d, words[addr as usize]]));
    };
    // March: every word written up, checked and inverted down, checked again.
    (0..8).for_each(|a| access(1, a, a * 5 % 16));
    for a in (0..8).rev() {
        access(0, a, 0);
        access(1, a, 15 - a * 5 % 16);
    }
    (0..8).for_each(|a| access(0, a, 15));
    (0..16).for_each(|_| access(rng.below(2), rng.below(8), rng.below(16)));
    circuit(
        SEQUENTIAL,
        "ram8x4",
        "Eight words of four bits with a shared read and write address.",
        r,
        vec![clocked("march", &["we", "addr", "d"], &["q"], rows)],
        "march",
    )
}

fn fifo4x4() -> Result<Circuit, String> {
    let mut r = Rtl::new("fifo4x4");
    let (push, pop) = (r.input("push", 1), r.input("pop", 1));
    let (d, rst) = (r.input("d", 4), r.input("rst", 1));
    let (head, tail, count) = (r.state("head", 2), r.state("tail", 2), r.state("count", 3));
    let zero = r.constant(0, 1).remove(0);
    let any = r.any(&count);
    let empty = r.not(&any);
    let full = count[2].clone();
    let write = r.table(&[&push[0], &full], |v| v == 1);
    let read = r.and(&pop[0], &any);
    let words = memory(&mut r, 4, &write, &tail, &d, &rst[0]);
    let q = r.select(&head, &words);
    let next = r.increment(&tail, &write);
    r.reg_reset(&tail, &next, &rst[0], 0);
    let next = r.increment(&head, &read);
    r.reg_reset(&head, &next, &rst[0], 0);
    let change = r.xor(&write, &read);
    let down = r.table(&[&read, &write], |v| v == 1);
    let (next, _) = r.add(&count, &[change, down.clone(), down], &zero);
    r.reg_reset(&count, &next, &rst[0], 0);
    r.output("q", &q);
    r.output("count", &count);
    r.output("empty", &[empty]);
    let mut queue = std::collections::VecDeque::new();
    let mut rng = Rng::new(0xF1F0);
    let rows = (0..56)
        .map(|i| {
            let (push, pop) = match i {
                0..=5 => (1, 0),  // two more than fit
                6..=11 => (0, 1), // two more than there are
                12..=13 => (1, 0),
                14..=19 => (1, 1), // both at once, around the wrap
                _ => (rng.below(2), rng.below(2)),
            };
            let d = rng.below(16);
            let (write, read) = (push == 1 && queue.len() < 4, pop == 1 && !queue.is_empty());
            if read {
                queue.pop_front();
            }
            if write {
                queue.push_back(d);
            }
            // With nothing queued, q means nothing.
            let head = queue.front().map_or(Json::Null, |&q| q.into());
            let mut cells = row(&[push, pop, d]);
            cells.extend([head, queue.len().into(), u64::from(queue.is_empty()).into()]);
            cells
        })
        .collect();
    circuit(
        SEQUENTIAL,
        "fifo4x4",
        "First-in first-out queue of four 4-bit words. Ignores a push when full, a pop when empty.",
        r,
        vec![clocked(
            "traffic",
            &["push", "pop", "d"],
            &["q", "count", "empty"],
            rows,
        )],
        "traffic",
    )
}
