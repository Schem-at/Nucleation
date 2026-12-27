//! Stateless logic, laid out by `nucleation-hdl`.
//!
//! Every expected value comes from a small software model next to the circuit.

use crate::circuit::{replay, table, Circuit, Settle, Test};
use crate::compiled::circuit;
use crate::rtl::{Bus, Rtl};
use crate::{Build, Rng};

const CATEGORY: &str = "combinational";
pub const HERE: &str = "gen_benchmark_schematics_ext, laid out by crates/nucleation-hdl";

/// Ticks per benchmark sample; at the speed of these circuits, 40 ms or more.
pub const HORIZON: u64 = 2_000;

pub const ALL: &[(&str, Build)] = &[
    ("carry_lookahead_adder16", carry_lookahead_adder16),
    ("carry_select_adder8", carry_select_adder8),
    ("add_sub_flags8", add_sub_flags8),
    ("saturating_adder8", saturating_adder8),
    ("bcd_adder", bcd_adder),
    ("bcd_to_binary", bcd_to_binary),
    ("arithmetic_shifter8", arithmetic_shifter8),
    ("signed_multiplier4", signed_multiplier4),
    ("square_root8", square_root8),
    ("sorting_network4x4", sorting_network4x4),
    ("crc8_byte", crc8_byte),
    ("hamming74_encoder", hamming74_encoder),
    ("hamming74_decoder", hamming74_decoder),
    ("life_rule", life_rule),
];

fn logic(
    name: &'static str,
    about: &'static str,
    design: Rtl,
    tests: Vec<Test>,
) -> Result<Circuit, String> {
    let bench = tests[0].name;
    let circuit = circuit(CATEGORY, name, about, design, tests, bench)?;
    Ok(Circuit {
        source: HERE,
        bench: replay(CATEGORY, HORIZON, bench),
        ..circuit
    })
}

/// Declare ports as two's complement numbers.
fn signed(mut circuit: Circuit, ports: &[&str]) -> Circuit {
    for port in &mut circuit.ports {
        if ports.contains(&port.name) {
            port.ty = match port.cells.len() {
                4 => "signed:4",
                8 => "signed:8",
                n => panic!("no signed type of {n} bits"),
            };
        }
    }
    circuit
}

/// The bits of `n` as a signed table cell: tables hold `u64`, so negative
/// values are patched in by [`signed_rows`].
fn signed_rows(mut test: Test, rows: Vec<Vec<i64>>) -> Test {
    if let crate::circuit::Body::Table { rows: cells, .. } = &mut test.body {
        *cells = rows
            .into_iter()
            .map(|r| r.into_iter().map(Into::into).collect())
            .collect();
    }
    test
}

fn measured(
    name: &'static str,
    ins: &[&'static str],
    outs: &[&'static str],
    rows: Vec<Vec<u64>>,
) -> Test {
    table(name, ins, outs, Settle::Measured, rows)
}

/// `n` calls in an order that moves many bits at once; `n` is a power of two.
fn scrambled(n: u64) -> impl Iterator<Item = u64> {
    (0..n).map(move |call| call.wrapping_mul(309) % n)
}

/// Generate and propagate of a run of bits, and the carries inside it.
struct Lookahead {
    generate: String,
    propagate: String,
    /// Carry into each position.
    carries: Bus,
}

/// All carries of up to four positions straight from `carry`.
fn lookahead(r: &mut Rtl, g: &[String], p: &[String], carry: &str) -> Lookahead {
    let mut carries = vec![carry.to_string()];
    let mut generate = String::new();
    for i in 0..g.len() {
        // g[i], or a lower generate that every position above it propagates.
        let mut terms = vec![g[i].clone()];
        for from in (1..=i).rev() {
            let mut term = p[from..=i].to_vec();
            term.push(g[from - 1].clone());
            terms.push(r.all(&term));
        }
        generate = r.any(&terms);
        let through = r.all(&p[..=i]);
        carries.push(r.table(&[&generate, &through, carry], |v| v & 1 == 1 || v == 6));
    }
    Lookahead {
        generate,
        propagate: r.all(p),
        carries,
    }
}

fn carry_lookahead_adder16() -> Result<Circuit, String> {
    let mut r = Rtl::new("carry_lookahead_adder16");
    let (a, b, cin) = (r.input("a", 16), r.input("b", 16), r.input("cin", 1));
    let g: Bus = (0..16).map(|i| r.and(&a[i], &b[i])).collect();
    let p: Bus = (0..16).map(|i| r.xor(&a[i], &b[i])).collect();
    let zero = r.constant(0, 1).remove(0);
    // Generate and propagate of each nibble do not need its carry.
    let groups: Vec<Lookahead> = (0..4)
        .map(|n| lookahead(&mut r, &g[4 * n..4 * n + 4], &p[4 * n..4 * n + 4], &zero))
        .collect();
    let gg: Bus = groups.iter().map(|x| x.generate.clone()).collect();
    let gp: Bus = groups.iter().map(|x| x.propagate.clone()).collect();
    let top = lookahead(&mut r, &gg, &gp, &cin[0]);
    let mut sum = Bus::new();
    for (n, carry) in top.carries[..4].iter().enumerate() {
        let bits = 4 * n..4 * n + 4;
        let inside = lookahead(&mut r, &g[bits.clone()], &p[bits.clone()], carry);
        for (i, bit) in bits.enumerate() {
            sum.push(r.xor(&p[bit], &inside.carries[i]));
        }
    }
    r.output("sum", &sum);
    r.output("cout", &top.carries[4..]);
    logic(
        "carry_lookahead_adder16",
        "16-bit adder with two levels of carry lookahead, over bits and over nibbles.",
        r,
        crate::combinational::adder_tests(16, 55),
    )
}

fn carry_select_adder8() -> Result<Circuit, String> {
    let mut r = Rtl::new("carry_select_adder8");
    let (a, b, cin) = (r.input("a", 8), r.input("b", 8), r.input("cin", 1));
    let (zero, one) = (r.constant(0, 1).remove(0), r.constant(1, 1).remove(0));
    let (mut sum, carry) = r.add(&a[..4], &b[..4], &cin[0]);
    // The upper half is ready for either carry before the real one arrives.
    let (mut without, c0) = r.add(&a[4..], &b[4..], &zero);
    let (mut with, c1) = r.add(&a[4..], &b[4..], &one);
    without.push(c0);
    with.push(c1);
    let mut high = r.mux(&carry, &without, &with);
    let cout = high.remove(4);
    sum.extend(high);
    r.output("sum", &sum);
    r.output("cout", &[cout]);
    logic(
        "carry_select_adder8",
        "8-bit adder that computes its upper half for both carries, then picks one.",
        r,
        crate::combinational::adder_tests(8, 87),
    )
}

/// Operand pairs around the edges of the signed range, then random ones.
fn signed_pairs(random: usize) -> Vec<(i64, i64)> {
    let mut rng = Rng::new(0x516);
    let edges = [127, 1, 0, -1, -127, -128];
    let mut pairs: Vec<(i64, i64)> = edges
        .iter()
        .flat_map(|&a| edges.iter().map(move |&b| (a, b)))
        .collect();
    let mut byte = || rng.below(256) as i64 - 128;
    pairs.extend((0..random).map(|_| (byte(), byte())));
    pairs
}

fn add_sub_flags8() -> Result<Circuit, String> {
    let mut r = Rtl::new("add_sub_flags8");
    let (a, b, sub) = (r.input("a", 8), r.input("b", 8), r.input("sub", 1));
    let operand: Bus = b.iter().map(|bit| r.xor(bit, &sub[0])).collect();
    let (y, _) = r.add(&a, &operand, &sub[0]);
    // Operands of one sign cannot give a result of the other.
    let overflow = r.table(&[&a[7], &operand[7], &y[7]], |v| v == 3 || v == 4);
    let any = r.any(&y);
    let zero = r.not(&any);
    r.output("y", &y);
    r.output("overflow", &[overflow]);
    r.output("zero", &[zero]);
    let rows = signed_pairs(28)
        .into_iter()
        .enumerate()
        .flat_map(|(i, (a, b))| {
            let order = if i % 2 == 0 { [0, 1] } else { [1, 0] };
            order.map(|sub| {
                let exact = if sub == 1 { a - b } else { a + b };
                let y = i64::from(exact as i8);
                vec![a, b, sub, y, (y != exact).into(), (y == 0).into()]
            })
        })
        .collect();
    let vectors = measured(
        "vectors",
        &["a", "b", "sub"],
        &["y", "overflow", "zero"],
        vec![],
    );
    let circuit = logic(
        "add_sub_flags8",
        "Signed 8-bit adder and subtractor with overflow and zero flags.",
        r,
        vec![signed_rows(vectors, rows)],
    )?;
    Ok(signed(circuit, &["a", "b", "y"]))
}

fn saturating_adder8() -> Result<Circuit, String> {
    let mut r = Rtl::new("saturating_adder8");
    let (a, b) = (r.input("a", 8), r.input("b", 8));
    let zero = r.constant(0, 1).remove(0);
    let (sum, _) = r.add(&a, &b, &zero);
    let overflow = r.table(&[&a[7], &b[7], &sum[7]], |v| v == 3 || v == 4);
    // 127 or -128, by the sign both operands had.
    let mut limit: Bus = vec![r.not(&a[7]); 7];
    limit.push(a[7].clone());
    let y = r.mux(&overflow, &sum, &limit);
    r.output("y", &y);
    let rows = signed_pairs(60)
        .into_iter()
        .map(|(a, b)| vec![a, b, (a + b).clamp(-128, 127)])
        .collect();
    let vectors = measured("vectors", &["a", "b"], &["y"], vec![]);
    let circuit = logic(
        "saturating_adder8",
        "Signed 8-bit adder that stops at -128 and 127 instead of wrapping.",
        r,
        vec![signed_rows(vectors, rows)],
    )?;
    Ok(signed(circuit, &["a", "b", "y"]))
}

fn bcd_adder() -> Result<Circuit, String> {
    let mut r = Rtl::new("bcd_adder");
    let (a, b, cin) = (r.input("a", 4), r.input("b", 4), r.input("cin", 1));
    let (s, carry) = r.add(&a, &b, &cin[0]);
    // Ten or more: skip the six codes that are not digits.
    let over = r.table(&[&s[1], &s[2], &s[3]], |v| v >= 5);
    let cout = r.or(&carry, &over);
    let zero = r.constant(0, 1).remove(0);
    let six = vec![zero.clone(), cout.clone(), cout.clone(), zero.clone()];
    let (sum, _) = r.add(&s, &six, &zero);
    r.output("sum", &sum);
    r.output("cout", &[cout]);
    let rows = (0..200u64)
        .map(|call| {
            let n = call * 77 % 200;
            let (a, b, cin) = (n % 10, n / 10 % 10, n / 100);
            let total = a + b + cin;
            vec![a, b, cin, total % 10, total / 10]
        })
        .collect();
    logic(
        "bcd_adder",
        "Adds two decimal digits and a carry; tested on all 200 valid inputs.",
        r,
        vec![measured(
            "all_digits",
            &["a", "b", "cin"],
            &["sum", "cout"],
            rows,
        )],
    )
}

fn bcd_to_binary() -> Result<Circuit, String> {
    let mut r = Rtl::new("bcd_to_binary");
    let (tens, ones) = (r.input("tens", 4), r.input("ones", 4));
    let zero = r.constant(0, 1).remove(0);
    let pad = |bits: &[String], below: usize| -> Bus {
        let mut bus = vec![zero.clone(); below];
        bus.extend_from_slice(bits);
        bus.resize(7, zero.clone());
        bus
    };
    // 10 t + o = 8 t + 2 t + o.
    let (ten, _) = r.add(&pad(&tens, 3), &pad(&tens, 1), &zero);
    let (bin, _) = r.add(&ten, &pad(&ones, 0), &zero);
    r.output("bin", &bin);
    let rows = (0..100u64)
        .map(|call| {
            let n = call * 37 % 100;
            vec![n / 10, n % 10, n]
        })
        .collect();
    logic(
        "bcd_to_binary",
        "Two decimal digits to a binary number from 0 to 99.",
        r,
        vec![measured("exhaustive", &["tens", "ones"], &["bin"], rows)],
    )
}

fn arithmetic_shifter8() -> Result<Circuit, String> {
    let mut r = Rtl::new("arithmetic_shifter8");
    let (d, by) = (r.input("d", 8), r.input("by", 3));
    let (right, arith) = (r.input("right", 1), r.input("arith", 1));
    // One right shifter; a left shift goes through it back to front.
    let reversed = |bus: &Bus| -> Bus { bus.iter().rev().cloned().collect() };
    let fill = r.all(&[d[7].clone(), right[0].clone(), arith[0].clone()]);
    let mut word = r.mux(&right[0], &reversed(&d), &d);
    for (stage, bit) in by.iter().enumerate() {
        let distance = 1 << stage;
        let mut moved = word[distance..].to_vec();
        moved.resize(8, fill.clone());
        word = r.mux(bit, &word, &moved);
    }
    let y = r.mux(&right[0], &reversed(&word), &word);
    r.output("y", &y);
    let mut rng = Rng::new(0xA58);
    let mut rows = Vec::new();
    for by in 0..8u64 {
        for d in [0x81, 0x5A, rng.below(128) + 128, rng.below(256)] {
            for (right, arith) in [(0, 0), (1, 0), (1, 1)] {
                let y = match (right, arith) {
                    (0, _) => d << by & 255,
                    (_, 0) => d >> by,
                    _ => u64::from((d as u8 as i8 >> by) as u8),
                };
                rows.push(vec![d, by, right, arith, y]);
            }
        }
    }
    logic(
        "arithmetic_shifter8",
        "Shifts a byte left, right, or right keeping its sign, by 0 to 7 places.",
        r,
        vec![measured(
            "vectors",
            &["d", "by", "right", "arith"],
            &["y"],
            rows,
        )],
    )
}

fn signed_multiplier4() -> Result<Circuit, String> {
    let mut r = Rtl::new("signed_multiplier4");
    let (a, b) = (r.input("a", 4), r.input("b", 4));
    let (zero, one) = (r.constant(0, 1).remove(0), r.constant(1, 1).remove(0));
    // Baugh-Wooley: products with exactly one sign bit are inverted, and ones
    // are added in columns 4 and 7.
    let mut rows: Vec<Bus> = (0..4)
        .map(|j| {
            let mut row = vec![zero.clone(); 8];
            for i in 0..4 {
                let inverted = (i == 3) != (j == 3);
                row[i + j] = r.table(&[&a[i], &b[j]], |v| (v == 3) != inverted);
            }
            row
        })
        .collect();
    rows[0][4] = one.clone();
    rows[0][7] = one;
    let mut product = rows.remove(0);
    for row in rows {
        product = r.add(&product, &row, &zero).0;
    }
    r.output("p", &product);
    let rows = scrambled(256)
        .map(|n| {
            let signed = |v: u64| (v as i64 ^ 8) - 8;
            let (a, b) = (signed(n & 15), signed(n >> 4));
            vec![a, b, a * b]
        })
        .collect();
    let test = measured("exhaustive", &["a", "b"], &["p"], vec![]);
    let circuit = logic(
        "signed_multiplier4",
        "Two's complement 4x4-bit multiplier (Baugh-Wooley); tested exhaustively.",
        r,
        vec![signed_rows(test, rows)],
    )?;
    Ok(signed(circuit, &["a", "b", "p"]))
}

fn square_root8() -> Result<Circuit, String> {
    let mut r = Rtl::new("square_root8");
    let n = r.input("n", 8);
    let (zero, one) = (r.constant(0, 1).remove(0), r.constant(1, 1).remove(0));
    let mut rest: Bus = vec![zero.clone(); 6];
    let mut root = Bus::new();
    // Two digits of n per root bit: try to subtract 4 * root + 1.
    for i in (0..4).rev() {
        let mut shifted = vec![n[2 * i].clone(), n[2 * i + 1].clone()];
        shifted.extend_from_slice(&rest[..4]);
        let mut trial = vec![one.clone(), zero.clone()];
        trial.extend_from_slice(&root);
        trial.resize(6, zero.clone());
        let inverted: Bus = trial.iter().map(|bit| r.not(bit)).collect();
        let (difference, fits) = r.add(&shifted, &inverted, &one);
        rest = r.mux(&fits, &shifted, &difference);
        root.insert(0, fits);
    }
    r.output("root", &root);
    r.output("rem", &rest[..5]);
    let rows = scrambled(256)
        .map(|n| {
            let root = n.isqrt();
            vec![n, root, n - root * root]
        })
        .collect();
    logic(
        "square_root8",
        "Integer square root of a byte: n = root * root + rem; tested exhaustively.",
        r,
        vec![measured("exhaustive", &["n"], &["root", "rem"], rows)],
    )
}

fn sorting_network4x4() -> Result<Circuit, String> {
    const NAMES: [&str; 4] = ["a", "b", "c", "d"];
    const SORTED: [&str; 4] = ["y0", "y1", "y2", "y3"];
    let mut r = Rtl::new("sorting_network4x4");
    let mut words: Vec<Bus> = NAMES.iter().map(|name| r.input(name, 4)).collect();
    for (low, high) in [(0, 1), (2, 3), (0, 2), (1, 3), (1, 2)] {
        let (x, y) = (words[low].clone(), words[high].clone());
        // x > y, decided by the highest bit where they differ.
        let mut greater = r.table(&[&x[0], &y[0]], |v| v == 1);
        for bit in 1..4 {
            greater = r.table(&[&x[bit], &y[bit], &greater], |v| {
                let (x, y) = (v & 1, v >> 1 & 1);
                x > y || x == y && v & 4 != 0
            });
        }
        words[low] = r.mux(&greater, &x, &y);
        words[high] = r.mux(&greater, &y, &x);
    }
    for (name, word) in SORTED.iter().zip(&words) {
        r.output(name, word);
    }
    let mut rng = Rng::new(0x504);
    let mut calls: Vec<[u64; 4]> = vec![
        [0, 5, 10, 15],
        [15, 10, 5, 0],
        [7, 7, 7, 7],
        [8, 7, 8, 7],
        [1, 0, 0, 0],
        [15, 15, 14, 15],
    ];
    // Zero-one principle: a network that sorts these sorts everything.
    calls.extend((0..16u64).map(|n| [0, 1, 2, 3].map(|i| ((n * 7 % 16) >> i & 1) * 15)));
    calls.extend((0..34).map(|_| [0; 4].map(|_: u64| rng.below(16))));
    let rows = calls
        .into_iter()
        .map(|call| {
            let mut sorted = call;
            sorted.sort_unstable();
            [call, sorted].concat()
        })
        .collect();
    logic(
        "sorting_network4x4",
        "Sorts four 4-bit numbers with five compare-and-swap units; y0 is the smallest.",
        r,
        vec![measured("vectors", &NAMES, &SORTED, rows)],
    )
}

/// One bit of CRC-8 with polynomial x^8 + x^2 + x + 1, highest bit first.
pub fn crc8_bit(crc: u64, bit: u64) -> u64 {
    let out = crc >> 7 ^ bit;
    ((crc << 1) ^ (out * 0x07)) & 255
}

/// XOR of any number of nets, two at a time.
fn parity(r: &mut Rtl, nets: &[&String]) -> String {
    let mut level: Bus = nets.iter().map(|n| n.to_string()).collect();
    while level.len() > 1 {
        level = level
            .chunks(2)
            .map(|pair| match pair {
                [a, b] => r.xor(a, b),
                one => one[0].clone(),
            })
            .collect();
    }
    level.remove(0)
}

fn crc8_byte() -> Result<Circuit, String> {
    let step = |crc: u64, d: u64| (0..8).rev().fold(crc, |crc, i| crc8_bit(crc, d >> i & 1));
    let mut r = Rtl::new("crc8_byte");
    let (crc, d) = (r.input("crc", 8), r.input("d", 8));
    let mixed: Bus = (0..8).map(|i| r.xor(&crc[i], &d[i])).collect();
    // The step is linear: bit i of the mix flips a fixed set of result bits.
    let next: Bus = (0..8)
        .map(|out| {
            let taps = (0..8).filter(|i| step(1 << i, 0) >> out & 1 == 1);
            let taps: Vec<&String> = taps.map(|i| &mixed[i]).collect();
            parity(&mut r, &taps)
        })
        .collect();
    r.output("next", &next);
    let mut crc = 0;
    let mut message = Vec::new();
    for d in *b"123456789" {
        let next = step(crc, d.into());
        message.push(vec![crc, d.into(), next]);
        crc = next;
    }
    assert_eq!(crc, 0xF4, "published check value of CRC-8");
    let mut rng = Rng::new(0xC8C);
    let mut rows: Vec<Vec<u64>> = (0..8).map(|i| vec![0, 1 << i, step(0, 1 << i)]).collect();
    rows.extend((0..56).map(|_| {
        let (crc, d) = (rng.below(256), rng.below(256));
        vec![crc, d, step(crc, d)]
    }));
    let ins = ["crc", "d"];
    logic(
        "crc8_byte",
        "CRC-8 of one more byte in a single step, polynomial 0x07.",
        r,
        vec![
            measured("vectors", &ins, &["next"], rows),
            measured("check_value", &ins, &["next"], message),
        ],
    )
}

/// Hamming(7,4): positions 1, 2 and 4 hold parity, 3, 5, 6 and 7 data.
fn hamming74(d: u64) -> u64 {
    let word = (d & 1) << 2 | (d >> 1) << 4;
    [1u64, 2, 4].into_iter().fold(word, |word, parity| {
        let ones = (1..8u64).filter(|p| p & parity != 0 && word >> (p - 1) & 1 == 1);
        word | (ones.count() as u64 & 1) << (parity - 1)
    })
}

fn hamming74_encoder() -> Result<Circuit, String> {
    let mut r = Rtl::new("hamming74_encoder");
    let d = r.input("d", 4);
    let p1 = parity(&mut r, &[&d[0], &d[1], &d[3]]);
    let p2 = parity(&mut r, &[&d[0], &d[2], &d[3]]);
    let p4 = parity(&mut r, &[&d[1], &d[2], &d[3]]);
    let data = |i: usize| d[i].clone();
    r.output("code", &[p1, p2, data(0), p4, data(1), data(2), data(3)]);
    let rows = |step: u64| (0..16).map(move |n| n * step % 16);
    let rows = rows(1).chain(rows(7)).map(|d| vec![d, hamming74(d)]);
    logic(
        "hamming74_encoder",
        "Adds three parity bits to four data bits so that any one wrong bit can be found.",
        r,
        vec![measured("every_value", &["d"], &["code"], rows.collect())],
    )
}

fn hamming74_decoder() -> Result<Circuit, String> {
    let mut r = Rtl::new("hamming74_decoder");
    let code = r.input("code", 7);
    let position: Bus = [1usize, 2, 4]
        .iter()
        .map(|bit| {
            let covered: Vec<&String> = (1..8)
                .filter(|p| p & bit != 0)
                .map(|p| &code[p - 1])
                .collect();
            parity(&mut r, &covered)
        })
        .collect();
    let pins: Vec<&str> = position.iter().map(String::as_str).collect();
    let d: Bus = [3u32, 5, 6, 7]
        .iter()
        .map(|&p| {
            let wrong = r.table(&pins, |v| v == p);
            r.xor(&code[p as usize - 1], &wrong)
        })
        .collect();
    r.output("d", &d);
    r.output("error", &position);
    // Sixteen code words, each intact or with one of seven bits flipped, are
    // all 128 inputs there are.
    let rows: Vec<Vec<u64>> = scrambled(128)
        .map(|n| {
            let (d, wrong) = (n & 15, n >> 4);
            let flip = if wrong == 0 { 0 } else { 1 << (wrong - 1) };
            vec![hamming74(d) ^ flip, d, wrong]
        })
        .collect();
    let distinct: std::collections::BTreeSet<u64> = rows.iter().map(|r| r[0]).collect();
    assert_eq!(distinct.len(), 128);
    logic(
        "hamming74_decoder",
        "Corrects any single wrong bit of a Hamming(7,4) word; error is its position, or 0.",
        r,
        vec![measured("exhaustive", &["code"], &["d", "error"], rows)],
    )
}

/// Conway's rule for one cell: 3 live neighbours, or 2 and already alive.
pub fn life(r: &mut Rtl, near: &[String], alive: &str) -> String {
    let (s0, c0) = r.full_add(&near[0], &near[1], &near[2]);
    let (s1, c1) = r.full_add(&near[3], &near[4], &near[5]);
    let (s2, c2) = r.full_add(&near[6], &near[7], &s0);
    let ones = r.xor(&s1, &s2);
    let c3 = r.and(&s1, &s2);
    // Exactly one of the four carries of weight two: a count of 2 or 3.
    let pins = [&c0, &c1, &c2, &c3].map(String::as_str);
    let two = r.table(&pins, |v| v.count_ones() == 1);
    r.table(&[&two, &ones, alive], |v| v & 1 == 1 && v != 1)
}

fn life_rule() -> Result<Circuit, String> {
    let mut r = Rtl::new("life_rule");
    let (near, alive) = (r.input("near", 8), r.input("alive", 1));
    let next = life(&mut r, &near, &alive[0]);
    r.output("next", &[next]);
    let rows = scrambled(512)
        .map(|n| {
            let (near, alive) = (n & 255, n >> 8);
            let count = near.count_ones();
            vec![near, alive, (count == 3 || count == 2 && alive == 1).into()]
        })
        .collect();
    logic(
        "life_rule",
        "Conway's Game of Life for one cell and its eight neighbours; tested exhaustively.",
        r,
        vec![measured("exhaustive", &["near", "alive"], &["next"], rows)],
    )
}
