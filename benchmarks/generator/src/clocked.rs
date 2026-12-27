//! Registers and logic, laid out by `nucleation-hdl`.
//!
//! Every expected value comes from a small software model next to the circuit.

use crate::arithmetic::{crc8_bit, life, HERE, HORIZON};
use crate::circuit::{clocked, replay, row, Circuit, Test};
use crate::compiled::{circuit, memory};
use crate::rtl::{Bus, Rtl};
use crate::{Build, Rng};
use serde_json::{json, Value as Json};

const CATEGORY: &str = "sequential";

pub const ALL: &[(&str, Build)] = &[
    ("gray_counter4", gray_counter4),
    ("bcd_counter2", bcd_counter2),
    ("fibonacci8", fibonacci8),
    ("lfsr16", lfsr16),
    ("crc8_serial", crc8_serial),
    ("serial_adder", serial_adder),
    ("debouncer", debouncer),
    ("combination_lock", combination_lock),
    ("universal_shift_register8", universal_shift_register8),
    ("stack4x4", stack4x4),
    ("mac4", mac4),
    ("gcd4", gcd4),
    ("uart_rx8", uart_rx8),
    ("uart_loopback8", uart_loopback8),
    ("life_torus4x4", life_torus4x4),
];

fn machine(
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

fn nets(bus: &[String]) -> Vec<&str> {
    bus.iter().map(String::as_str).collect()
}

fn gray_counter4() -> Result<Circuit, String> {
    let mut r = Rtl::new("gray_counter4");
    let (en, rst) = (r.input("en", 1), r.input("rst", 1));
    let n = r.state("n", 4);
    let next = r.increment(&n, &en[0]);
    r.reg_reset(&n, &next, &rst[0], 0);
    let mut gray: Bus = (0..3).map(|i| r.xor(&n[i], &n[i + 1])).collect();
    gray.push(n[3].clone());
    r.output("gray", &gray);
    let mut n = 0u64;
    let rows = (0..22)
        .map(|i| {
            let en = u64::from(!(5..8).contains(&i));
            n = (n + en) % 16;
            row(&[en, n ^ n >> 1])
        })
        .collect();
    machine(
        "gray_counter4",
        "4-bit counter in Gray code: one output bit changes per clock.",
        r,
        vec![clocked("one_turn", &["en"], &["gray"], rows)],
    )
}

fn bcd_counter2() -> Result<Circuit, String> {
    let mut r = Rtl::new("bcd_counter2");
    let (en, rst) = (r.input("en", 1), r.input("rst", 1));
    let mut enable = en[0].clone();
    for name in ["ones", "tens"] {
        let q = r.state(name, 4);
        let nine = r.table(&[&q[0], &q[3]], |v| v == 3);
        let wrap = r.and(&nine, &enable);
        let counted = r.increment(&q, &enable);
        let next: Bus = counted
            .iter()
            .map(|bit| r.table(&[bit, &wrap], |v| v == 1))
            .collect();
        r.reg_reset(&q, &next, &rst[0], 0);
        r.output(name, &q);
        enable = wrap;
    }
    let mut n = 0u64;
    let rows = (0..104)
        .map(|i| {
            let en = u64::from(i != 9 && i != 10);
            n = (n + en) % 100;
            row(&[en, n % 10, n / 10])
        })
        .collect();
    machine(
        "bcd_counter2",
        "Two decimal digits counting from 00 to 99.",
        r,
        vec![clocked("to_99_and_over", &["en"], &["ones", "tens"], rows)],
    )
}

fn fibonacci8() -> Result<Circuit, String> {
    let mut r = Rtl::new("fibonacci8");
    let rst = r.input("rst", 1);
    let (a, b) = (r.state("a", 8), r.state("b", 8));
    let zero = r.constant(0, 1).remove(0);
    let (sum, _) = r.add(&a, &b, &zero);
    r.reg_reset(&a, &b, &rst[0], 0);
    r.reg_reset(&b, &sum, &rst[0], 1);
    r.output("f", &a);
    let (mut a, mut b) = (0u64, 1u64);
    let rows = (0..30)
        .map(|_| {
            (a, b) = (b, (a + b) & 255);
            row(&[a])
        })
        .collect();
    machine(
        "fibonacci8",
        "Fibonacci numbers modulo 256, one per clock.",
        r,
        vec![clocked("first_30", &[], &["f"], rows)],
    )
}

fn lfsr16() -> Result<Circuit, String> {
    let mut r = Rtl::new("lfsr16");
    let rst = r.input("rst", 1);
    let q = r.state("q", 16);
    let feedback = r.lookup(&[&q[15], &q[14], &q[12], &q[3]], |v| {
        v.count_ones() & 1 == 1
    });
    let mut next = vec![feedback];
    next.extend_from_slice(&q[..15]);
    r.reg_reset(&q, &next, &rst[0], 1);
    r.output("q", &q);
    let step = |s: u64| (s << 1 | (s >> 15 ^ s >> 14 ^ s >> 12 ^ s >> 3) & 1) & 0xFFFF;
    let period = 1 + std::iter::successors(Some(step(1)), |&s| Some(step(s)))
        .position(|s| s == 1)
        .unwrap();
    assert_eq!(period, 65_535, "the taps must give the full period");
    let states = std::iter::successors(Some(step(1)), |&s| Some(step(s)));
    machine(
        "lfsr16",
        "16-bit linear feedback shift register, taps 16 15 13 4: period 65,535.",
        r,
        vec![clocked(
            "first_64",
            &[],
            &["q"],
            states.take(64).map(|s| row(&[s])).collect(),
        )],
    )
}

fn crc8_serial() -> Result<Circuit, String> {
    let mut r = Rtl::new("crc8_serial");
    let (bit, rst) = (r.input("bit", 1), r.input("rst", 1));
    let crc = r.state("crc", 8);
    let out = r.xor(&crc[7], &bit[0]);
    let next = vec![
        out.clone(),
        r.xor(&crc[0], &out),
        r.xor(&crc[1], &out),
        crc[2].clone(),
        crc[3].clone(),
        crc[4].clone(),
        crc[5].clone(),
        crc[6].clone(),
    ];
    r.reg_reset(&crc, &next, &rst[0], 0);
    r.output("crc", &crc);
    let mut crc = 0;
    let rows = b"123456789"
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |i| u64::from(byte >> i & 1)))
        .map(|bit| {
            crc = crc8_bit(crc, bit);
            row(&[bit, crc])
        })
        .collect();
    assert_eq!(crc, 0xF4, "published check value of CRC-8");
    machine(
        "crc8_serial",
        "CRC-8 of a serial message, polynomial 0x07, highest bit first.",
        r,
        vec![clocked("check_message", &["bit"], &["crc"], rows)],
    )
}

fn serial_adder() -> Result<Circuit, String> {
    let mut r = Rtl::new("serial_adder");
    let (a, b, rst) = (r.input("a", 1), r.input("b", 1), r.input("rst", 1));
    let (sum, carry) = (r.state("sum", 1), r.state("carry", 1));
    let (s, c) = r.full_add(&a[0], &b[0], &carry[0]);
    r.reg_reset(&sum, &[s], &rst[0], 0);
    r.reg_reset(&carry, &[c], &rst[0], 0);
    r.output("sum", &sum);
    r.output("carry", &carry);
    // Two 16-bit additions, lowest bit first; the clear in between is `rst`.
    let mut rows = Vec::new();
    for (a, b) in [(0xFFFFu64, 0x0001u64), (0x5A3C, 0x27D9)] {
        for i in 0..16 {
            let below = (1u64 << (i + 1)) - 1;
            let carry = ((a & below) + (b & below)) >> (i + 1);
            rows.push(row(&[a >> i & 1, b >> i & 1, 0, (a + b) >> i & 1, carry]));
        }
        rows.push(row(&[1, 1, 1, 0, 0]));
    }
    machine(
        "serial_adder",
        "Adds two numbers of any length, one bit of each per clock, lowest first.",
        r,
        vec![clocked(
            "two_sums",
            &["a", "b", "rst"],
            &["sum", "carry"],
            rows,
        )],
    )
}

fn debouncer() -> Result<Circuit, String> {
    let mut r = Rtl::new("debouncer");
    let (noisy, rst) = (r.input("noisy", 1), r.input("rst", 1));
    let (seen, clean) = (r.state("seen", 3), r.state("clean", 1));
    let window = [&noisy[0], &seen[0], &seen[1], &seen[2]].map(String::as_str);
    let high = r.table(&window, |v| v == 15);
    let low = r.table(&window, |v| v == 0);
    let next = r.table(&[&high, &low, &clean[0]], |v| v & 1 == 1 || v == 4);
    r.reg_reset(&seen, &[noisy, seen[..2].to_vec()].concat(), &rst[0], 0);
    r.reg_reset(&clean, &[next], &rst[0], 0);
    r.output("clean", &clean);
    let (mut history, mut clean) = (0u64, 0u64);
    let rows = "1011101111011000100001001111100000"
        .chars()
        .map(|c| {
            let bit = u64::from(c == '1');
            history = (history << 1 | bit) & 15;
            clean = match history {
                15 => 1,
                0 => 0,
                _ => clean,
            };
            row(&[bit, clean])
        })
        .collect();
    machine(
        "debouncer",
        "Follows its input only after four equal samples in a row.",
        r,
        vec![clocked("ignores_bounces", &["noisy"], &["clean"], rows)],
    )
}

fn combination_lock() -> Result<Circuit, String> {
    const CODE: [u32; 4] = [7, 2, 9, 4];
    let mut r = Rtl::new("combination_lock");
    let (digit, enter, rst) = (r.input("digit", 4), r.input("enter", 1), r.input("rst", 1));
    // How many digits were right so far; 4 is open and stays open.
    let right = r.state("right", 3);
    let matches: Vec<Bus> = CODE
        .iter()
        .map(|&code| vec![r.table(&nets(&digit), |v| v == code)])
        .collect();
    let good = r.select(&right[..2], &matches).remove(0);
    let first = matches[0][0].clone();
    let one = r.constant(1, 1).remove(0);
    let zero = r.constant(0, 1).remove(0);
    let advanced = r.increment(&right, &one);
    // A wrong digit may be the first digit of a new attempt.
    let restart = vec![first, zero.clone(), zero];
    let after = r.mux(&good, &restart, &advanced);
    let take = r.table(&[&enter[0], &right[2]], |v| v == 1);
    let next = r.mux(&take, &right, &after);
    r.reg_reset(&right, &next, &rst[0], 0);
    r.output("open", &right[2..]);
    r.output("right", &right);
    let mut state = 0u64;
    let keys: [(u64, u64); 18] = [
        (7, 1),
        (2, 0), // shown, not entered
        (2, 1),
        (9, 1),
        (5, 1), // wrong
        (7, 1),
        (7, 1), // wrong, but a new first digit
        (2, 1),
        (7, 1), // the same, later
        (2, 1),
        (9, 1),
        (4, 0),
        (4, 1), // open
        (1, 1),
        (7, 1),
        (0, 0),
        (15, 1),
        (4, 1),
    ];
    let rows = keys
        .into_iter()
        .map(|(digit, enter)| {
            if enter == 1 && state < 4 {
                state = if digit == u64::from(CODE[state as usize]) {
                    state + 1
                } else {
                    u64::from(digit == u64::from(CODE[0]))
                };
            }
            row(&[digit, enter, state / 4, state])
        })
        .collect();
    machine(
        "combination_lock",
        "Opens after the digits 7 2 9 4 and stays open until reset; right counts the good ones.",
        r,
        vec![clocked(
            "attempts",
            &["digit", "enter"],
            &["open", "right"],
            rows,
        )],
    )
}

fn universal_shift_register8() -> Result<Circuit, String> {
    let mut r = Rtl::new("universal_shift_register8");
    let (mode, d) = (r.input("mode", 2), r.input("d", 8));
    let (bit, rst) = (r.input("bit", 1), r.input("rst", 1));
    let q = r.state("q", 8);
    let up = [&bit[..], &q[..7]].concat();
    let down = [&q[1..], &bit[..]].concat();
    let next = r.select(&mode, &[q.clone(), up, down, d]);
    r.reg_reset(&q, &next, &rst[0], 0);
    r.output("q", &q);
    let mut q = 0u64;
    let mut rng = Rng::new(0x194);
    let rows = (0..48)
        .map(|i| {
            let mode = match i {
                0 => 3,
                1..=8 => 1,
                9 => 0,
                10 => 3,
                11..=18 => 2,
                _ => rng.below(4),
            };
            let (d, bit) = (rng.below(256), rng.below(2));
            q = match mode {
                0 => q,
                1 => (q << 1 | bit) & 255,
                2 => q >> 1 | bit << 7,
                _ => d,
            };
            row(&[mode, d, bit, q])
        })
        .collect();
    machine(
        "universal_shift_register8",
        "Register that holds, shifts up, shifts down or loads: mode 0, 1, 2, 3.",
        r,
        vec![clocked("every_mode", &["mode", "d", "bit"], &["q"], rows)],
    )
}

fn stack4x4() -> Result<Circuit, String> {
    let mut r = Rtl::new("stack4x4");
    let (push, pop) = (r.input("push", 1), r.input("pop", 1));
    let (d, rst) = (r.input("d", 4), r.input("rst", 1));
    let count = r.state("count", 3);
    let any = r.any(&count);
    let write = r.table(&[&push[0], &count[2]], |v| v == 1);
    // A push wins over a pop in the same clock.
    let read = r.table(&[&push[0], &pop[0], &any], |v| v == 6);
    let words = memory(&mut r, 4, &write, &count[..2], &d, &rst[0]);
    // The top is at count - 1.
    let top = vec![
        r.not(&count[0]),
        r.table(&nets(&count[..2]), |v| v == 0 || v == 3),
    ];
    let q = r.select(&top, &words);
    let change = r.or(&write, &read);
    let zero = r.constant(0, 1).remove(0);
    let (next, _) = r.add(&count, &[change, read.clone(), read], &zero);
    r.reg_reset(&count, &next, &rst[0], 0);
    r.output("q", &q);
    r.output("count", &count);
    let mut stack: Vec<u64> = Vec::new();
    let mut rng = Rng::new(0x57A);
    let rows = (0..48)
        .map(|i| {
            let (push, pop) = match i {
                0..=5 => (1, 0),  // two more than fit
                6..=11 => (0, 1), // two more than there are
                12..=14 => (1, 1),
                _ => (rng.below(2), rng.below(2)),
            };
            let d = rng.below(16);
            if push == 1 {
                if stack.len() < 4 {
                    stack.push(d);
                }
            } else if pop == 1 {
                stack.pop();
            }
            // With nothing stored, q means nothing.
            let top = stack.last().map_or(Json::Null, |&q| q.into());
            let mut cells = row(&[push, pop, d]);
            cells.extend([top, stack.len().into()]);
            cells
        })
        .collect();
    machine(
        "stack4x4",
        "Last-in first-out stack of four 4-bit words. Ignores a push when full, a pop when empty.",
        r,
        vec![clocked(
            "traffic",
            &["push", "pop", "d"],
            &["q", "count"],
            rows,
        )],
    )
}

fn mac4() -> Result<Circuit, String> {
    let mut r = Rtl::new("mac4");
    let (a, b) = (r.input("a", 4), r.input("b", 4));
    let (en, rst) = (r.input("en", 1), r.input("rst", 1));
    let acc = r.state("acc", 8);
    let zero = r.constant(0, 1).remove(0);
    // The accumulator is the first row; every partial product adds to it.
    let mut sum = acc.clone();
    for (j, bit) in b.iter().enumerate() {
        let gate = r.and(bit, &en[0]);
        let mut partial = vec![zero.clone(); j];
        partial.extend(a.iter().map(|a| r.and(a, &gate)));
        partial.resize(8, zero.clone());
        sum = r.add(&sum, &partial, &zero).0;
    }
    r.reg_reset(&acc, &sum, &rst[0], 0);
    r.output("acc", &acc);
    let mut acc = 0u64;
    let mut rng = Rng::new(0x3AC);
    let rows = (0..36)
        .map(|i| {
            let (a, b, en) = match i {
                0 => (15, 15, 1),
                1 => (15, 15, 1), // wraps
                2 => (9, 9, 0),
                _ => (rng.below(16), rng.below(16), rng.below(4).min(1)),
            };
            acc = (acc + a * b * en) & 255;
            row(&[a, b, en, acc])
        })
        .collect();
    machine(
        "mac4",
        "Multiply-accumulate: acc += a * b modulo 256 on every enabled clock.",
        r,
        vec![clocked("dot_product", &["a", "b", "en"], &["acc"], rows)],
    )
}

fn gcd4() -> Result<Circuit, String> {
    let mut r = Rtl::new("gcd4");
    let (a, b) = (r.input("a", 4), r.input("b", 4));
    let (load, rst) = (r.input("load", 1), r.input("rst", 1));
    let (x, y) = (r.state("x", 4), r.state("y", 4));
    let one = r.constant(1, 1).remove(0);
    let minus = |r: &mut Rtl, p: &Bus, q: &Bus| {
        let inverted: Bus = q.iter().map(|bit| r.not(bit)).collect();
        r.add(p, &inverted, &one)
    };
    // The carry out of p - q says p >= q.
    let (xy, x_ge) = minus(&mut r, &x, &y);
    let (yx, y_ge) = minus(&mut r, &y, &x);
    let (x_greater, y_greater) = (r.not(&y_ge), r.not(&x_ge));
    let step = r.mux(&x_greater, &x, &xy);
    let next = r.mux(&load[0], &step, &a);
    r.reg_reset(&x, &next, &rst[0], 1);
    let step = r.mux(&y_greater, &y, &yx);
    let next = r.mux(&load[0], &step, &b);
    r.reg_reset(&y, &next, &rst[0], 1);
    let done = r.and(&x_ge, &y_ge);
    r.output("g", &x);
    r.output("done", &[done]);
    let mut rows = Vec::new();
    for (a, b) in [(12u64, 8u64), (15, 10), (7, 7), (9, 14), (1, 6), (14, 4)] {
        let (mut x, mut y) = (a, b);
        rows.push(row(&[a, b, 1, x, (x == y).into()]));
        while x != y {
            if x > y {
                x -= y;
            } else {
                y -= x;
            }
            // The operands may change once they are loaded.
            rows.push(row(&[15 - a, 15 - b, 0, x, (x == y).into()]));
        }
        rows.push(row(&[0, 0, 0, x, 1]));
    }
    machine(
        "gcd4",
        "Greatest common divisor of two numbers from 1 to 15 by repeated subtraction.",
        r,
        vec![clocked("euclid", &["a", "b", "load"], &["g", "done"], rows)],
    )
}

/// Serial receiver on `rx`: `(data, valid, error)`.
fn receiver(r: &mut Rtl, rx: &str, rst: &str) -> (Bus, String, String) {
    let (word, left, done) = (r.state("word", 9), r.state("left", 4), r.state("done", 1));
    let zero = r.constant(0, 1).remove(0);
    let busy = r.any(&left);
    // While busy, bits enter at the top: eight of data, then the stop bit.
    let shifted = [&word[1..], &[rx.to_string()]].concat();
    let next = r.mux(&busy, &word, &shifted);
    r.reg_reset(&word, &next, rst, 0);
    let (fewer, _) = r.add(&left, &vec![busy.clone(); 4], &zero);
    let begin = r.table(&[&busy, rx], |v| v == 0);
    let nine = r.constant(9, 4);
    let next = r.mux(&begin, &fewer, &nine);
    r.reg_reset(&left, &next, rst, 0);
    let last = r.table(&nets(&left), |v| v == 1);
    r.reg_reset(&done, &[last], rst, 0);
    let valid = r.and(&done[0], &word[8]);
    let error = r.table(&[&done[0], &word[8]], |v| v == 1);
    (word[..8].to_vec(), valid, error)
}

fn uart_rx8() -> Result<Circuit, String> {
    let mut r = Rtl::new("uart_rx8");
    let (rx, rst) = (r.input("rx", 1), r.input("rst", 1));
    let (d, valid, error) = receiver(&mut r, &rx[0], &rst[0]);
    r.output("d", &d);
    r.output("valid", &[valid]);
    r.output("error", &[error]);
    let mut rows = vec![vec![json!(1), Json::Null, json!(0), json!(0)]; 2];
    // Byte, stop bit, idle bits after it.
    for (byte, stop, idle) in [(0x55u64, 1u64, 1), (0x00, 1, 0), (0xE3, 0, 2), (0xA6, 1, 1)] {
        for i in 0..9 {
            // The start bit, then the data, lowest bit first.
            let bit = if i == 0 { 0 } else { byte >> (i - 1) & 1 };
            rows.push(vec![json!(bit), Json::Null, json!(0), json!(0)]);
        }
        rows.push(row(&[stop, byte, stop, 1 - stop]));
        for _ in 0..idle {
            rows.push(row(&[1, byte, 0, 0]));
        }
    }
    machine(
        "uart_rx8",
        "Serial receiver, one bit per clock: valid for one clock per byte, error if no stop bit.",
        r,
        vec![clocked(
            "four_frames",
            &["rx"],
            &["d", "valid", "error"],
            rows,
        )],
    )
}

fn uart_loopback8() -> Result<Circuit, String> {
    let mut r = Rtl::new("uart_loopback8");
    let (d, start, rst) = (r.input("d", 8), r.input("start", 1), r.input("rst", 1));
    let (frame, left) = (r.state("frame", 9), r.state("tx_left", 4));
    let (zero, one) = (r.constant(0, 1).remove(0), r.constant(1, 1).remove(0));
    let busy = r.any(&left);
    let load = r.table(&[&start[0], &busy], |v| v == 1);
    let shifted = [&frame[1..], &[one]].concat();
    let word = [std::slice::from_ref(&zero), &d[..]].concat();
    let next = r.mux(&load, &shifted, &word);
    r.reg_reset(&frame, &next, &rst[0], 0x1FF);
    let (fewer, _) = r.add(&left, &vec![busy.clone(); 4], &zero);
    let ten = r.constant(10, 4);
    let next = r.mux(&load, &fewer, &ten);
    r.reg_reset(&left, &next, &rst[0], 0);
    let line = frame[0].clone();
    let (q, valid, _) = receiver(&mut r, &line, &rst[0]);
    r.output("line", &[line]);
    r.output("busy", &[busy]);
    r.output("q", &q);
    r.output("valid", &[valid]);
    let mut rows = Vec::new();
    for byte in [0x4Eu64, 0xFF, 0x00, 0xB1] {
        // Clock 0 takes the byte and puts the start bit on the line; bit i
        // follows on clock i + 1, the stop bit on clock 9. The receiver is one
        // clock behind.
        for clock in 0..11 {
            let line = match clock {
                0 => 0,
                1..=8 => byte >> (clock - 1) & 1,
                _ => 1,
            };
            let done = clock == 10;
            let mut cells = row(&[
                if clock == 0 { byte } else { byte ^ 255 },
                u64::from(clock == 0),
                line,
                u64::from(clock < 10),
            ]);
            cells.push(if done { byte.into() } else { Json::Null });
            cells.push(u64::from(done).into());
            rows.push(cells);
        }
    }
    machine(
        "uart_loopback8",
        "Serial transmitter and receiver on one line: a byte in, ten bits across, a byte out.",
        r,
        vec![clocked(
            "four_bytes",
            &["d", "start"],
            &["line", "busy", "q", "valid"],
            rows,
        )],
    )
}

fn life_torus4x4() -> Result<Circuit, String> {
    // The eight neighbours of a cell on a 4x4 board without edges.
    let around = |cell: usize| {
        let (x, y) = (cell % 4, cell / 4);
        let offsets = (0..9).filter(|&n| n != 4);
        offsets.map(move |n| (x + n % 3 + 3) % 4 + (y + n / 3 + 3) % 4 * 4)
    };
    let mut r = Rtl::new("life_torus4x4");
    let (d, load) = (r.input("d", 16), r.input("load", 1));
    let q = r.state("q", 16);
    let next: Bus = (0..16)
        .map(|cell| {
            let near: Bus = around(cell).map(|n| q[n].clone()).collect();
            life(&mut r, &near, &q[cell])
        })
        .collect();
    let next = r.mux(&load[0], &next, &d);
    r.reg(&q, &next, 0);
    r.output("q", &q);
    let step = |board: u64| {
        (0..16).fold(0, |next, cell| {
            let count: u64 = around(cell).map(|n| board >> n & 1).sum();
            let alive = board >> cell & 1 == 1;
            next | u64::from(count == 3 || count == 2 && alive) << cell
        })
    };
    let mut rows = Vec::new();
    // A glider, a blinker, a block, and noise.
    for (board, clocks) in [(0x0E42u64, 16), (0x00E0, 3), (0x0660, 2), (0x5B31, 6)] {
        rows.push(row(&[board, 1, board]));
        let mut board = board;
        for _ in 0..clocks {
            board = step(board);
            rows.push(row(&[0, 0, board]));
        }
    }
    let mut test = clocked("four_boards", &["d", "load"], &["q"], rows);
    if let crate::circuit::Body::Clocked { reset, .. } = &mut test.body {
        // Loading a board is the reset.
        *reset = false;
    }
    let torus = machine(
        "life_torus4x4",
        "Conway's Game of Life on 16 cells without edges, one generation per clock.",
        r,
        vec![test],
    )?;
    Ok(Circuit {
        category: "stress",
        ..torus
    })
}
