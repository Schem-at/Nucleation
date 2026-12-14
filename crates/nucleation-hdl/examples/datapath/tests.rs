use super::*;
use isa::{Op, Op::*};
use nucleation_hdl::blif::{fold, parse_blif};
use reference::State;

/// Test every byte, including ignored operand bits, on mixed register values,
/// zero, and the wrap boundary. All lanes must agree with integer arithmetic.
#[test]
fn every_instruction_and_pair_of_read_addresses() {
    for width in [8, 11, 16] {
        let parsed = parse_blif(&isa::blif(width, None)).unwrap();
        let (nodes, mut data) = fold(&parsed).unwrap();
        let mask = u16::MAX >> (16 - width);
        for code in 0..=255u8 {
            let pc = (code >> 3) & 7;
            let mut rom = [!code; 8];
            rom[pc as usize] = code;
            for (i, &word) in rom.iter().enumerate() {
                for bit in 0..8 {
                    data.insert(format!("sw{}", i * 8 + bit), (word >> bit) & 1);
                }
            }
            for regs in [
                [0; 4],
                [1, 2, 4, 8],
                [0, mask, 1, mask >> 1],
                [mask, 1, mask, 1],
            ] {
                let state = State { regs, pc };
                let step = state.step(width, &rom);
                let q = state.packed(width);
                for (i, latch) in parsed.latches.iter().enumerate() {
                    data.insert(latch.output.clone(), ((q >> i) & 1) as u8);
                }
                for (name, (args, table, _)) in &nodes {
                    let index = args
                        .iter()
                        .enumerate()
                        .fold(0, |n, (i, input)| n | (usize::from(data[input]) << i));
                    data.insert(name.clone(), u8::from(table[index]));
                }
                let read = |word: &str| {
                    (0..width).fold(0, |n, i| {
                        n | (u16::from(data[&format!("{word}[{i}]")]) << i)
                    })
                };
                for (word, value) in [
                    ("read_a", step.read_a),
                    ("read_b", step.read_b),
                    ("wb", step.wb),
                    ("out", step.read_a),
                ] {
                    assert_eq!(
                        read(word),
                        value,
                        "{word}, {width}-bit {state:?}, instruction {code:02x}"
                    );
                }
                let d = parsed
                    .latches
                    .iter()
                    .enumerate()
                    .fold(0, |n, (i, l)| n | (u128::from(data[&l.input]) << i));
                assert_eq!(
                    d,
                    step.next.packed(width),
                    "{width}-bit {state:?}, instruction {code:02x}"
                );
                assert_eq!(data["emit"] != 0, step.op == Op::Out);
                assert_eq!(data["halted"] != 0, step.op == Op::Halt);
            }
        }
    }
}

/// Evaluate the generated switch netlist for all 131,072 arithmetic cases.
/// Resolve names once so the exhaustive test only indexes small arrays.
#[test]
fn every_byte_addition_and_subtraction() {
    let parsed = parse_blif(&isa::blif(8, None)).unwrap();
    let (nodes, constants) = fold(&parsed).unwrap();
    let mut slots = std::collections::HashMap::new();
    let mut slot = |name: &str| {
        let next = slots.len();
        *slots.entry(name.to_owned()).or_insert(next)
    };
    let mut gates = Vec::new();
    for (name, (inputs, table, _)) in nodes {
        let pins: Vec<_> = inputs.iter().map(|s| slot(s)).collect();
        gates.push((slot(&name), pins, table));
    }
    let switches: [usize; 8] = std::array::from_fn(|i| slot(&format!("sw{i}")));
    let [a, b, wb] = ["r0", "r1", "wb"]
        .map(|word| std::array::from_fn::<_, 8, _>(|i| slot(&format!("{word}[{i}]"))));
    let mut data = vec![0u8; slots.len()];
    for (net, value) in constants {
        if let Some(&pin) = slots.get(&net) {
            data[pin] = value;
        }
    }

    for op in [Add, Sub] {
        for pair in 0..=u16::MAX {
            let [x, y] = pair.to_le_bytes();
            for i in 0..8 {
                data[switches[i]] = (op.word(0, 1) >> i) & 1;
                data[a[i]] = (x >> i) & 1;
                data[b[i]] = (y >> i) & 1;
            }
            for (out, inputs, table) in &gates {
                let index = inputs
                    .iter()
                    .rev()
                    .fold(0, |n, &pin| (n << 1) | usize::from(data[pin]));
                data[*out] = u8::from(table[index]);
            }
            let result = wb.iter().rev().fold(0u8, |v, &pin| (v << 1) | data[pin]);
            let expected = if op == Add {
                x.wrapping_add(y)
            } else {
                x.wrapping_sub(y)
            };
            assert_eq!(result, expected, "{op:?} {x} {y}");
        }
    }
}

// Move an all-ones value through all three buses, then wrap back to zero.
const WRAP: Rom = [
    Ldi.word(0, 1),
    Sub.word(1, 0),
    Mov.word(2, 1),
    Add.word(3, 2),
    Out.word(3, 0),
    Add.word(3, 0),
    Out.word(3, 0),
    Halt.word(0, 0),
];

#[test]
fn rom_encoding() {
    assert_eq!(parse_rom("040d1159d862a3e0").unwrap(), isa::PRODUCT);
    assert_eq!(parse_rom("0509309ad871b3e0").unwrap(), isa::PREFIX);
    assert_eq!(parse_rom("0168315ad858d8e0").unwrap(), WRAP);
    assert!(parse_rom("+168315ad858d8e0").is_err());
    assert!(parse_rom("ff").is_err());
}

#[cfg(feature = "mc-tick")]
#[test]
fn fixed_product_and_three_programs_on_one_switch_design() {
    let text = isa::blif(8, Some(&isa::PRODUCT));
    let (fixed, r) = compile(&text, 8, false, false).unwrap();
    assert_eq!(
        r.carry_stacks.iter().map(Vec::len).collect::<Vec<_>>(),
        [3, 3]
    );
    assert!(fixed.levers.is_empty());
    assert_eq!(
        verify::run(&fixed, &r.runs, 8, &isa::PRODUCT, 600, 20).unwrap(),
        [5, 10, 15, 20]
    );
    let text = isa::blif(8, None);
    let (switch, r) = compile(&text, 8, true, false).unwrap();
    check_switch_programs(&switch, &r, 600);
}

#[cfg(feature = "mc-tick")]
fn check_switch_programs(switch: &Compiled, r: &PlanReport, period: u64) {
    assert_eq!(switch.levers.len(), 64);
    assert_eq!(r.runs.len(), 24);
    for (program, cycles, expected) in [
        (isa::PRODUCT, 20, vec![5, 10, 15, 20]),
        (isa::PREFIX, 24, vec![5, 1, 2, 0, 1]),
        (WRAP, 8, vec![255, 0]),
    ] {
        assert_eq!(
            verify::run(switch, &r.runs, 8, &program, period, cycles).unwrap(),
            expected
        );
    }
}

// Both scored portfolios search every pitch and register mapping.
// Run the full search in release mode to keep the debug suite fast.
#[cfg(feature = "mc-tick")]
#[cfg_attr(debug_assertions, ignore = "full placement search, run with --release")]
#[test]
fn scored_layouts_run_all_three_switch_programs() {
    let text = isa::blif(8, None);
    for (objective, period, volume) in [
        (Objective::Speed, 122, 509_600),
        (Objective::Volume, 146, 378_632),
    ] {
        let options = PlanOptions {
            objective,
            ..Default::default()
        };
        let (c, r) = compile_with(&text, 8, true, false, options).unwrap();
        let layout = &r.candidates[r.selected];
        assert!(
            layout.volume <= volume,
            "{objective:?} exceeded the volume budget"
        );
        check_switch_programs(&c, &r, period);
    }
}

/// Each byte contains one high bit, so none can branch or halt. Rotating
/// that bit through all eight positions exercises each switch as both 0
/// and 1 and distinguishes the two address lines of every paired selector.
#[cfg(feature = "mc-tick")]
#[test]
fn all_switches_reach_the_correct_instruction_bit() {
    use nucleation_hdl::verify::{simulate, Levers};
    let (c, _) = compile(&isa::blif(8, None), 8, true, false).unwrap();
    let mut sim = simulate(&c.build, 30_000).unwrap();
    sim.sim.discard_recording();
    let mut program = Levers::new(&sim, c.levers.iter().map(|v| v.1).collect());
    let clock = c.clock.as_ref().unwrap();
    let (x, y, z) = clock.lever;
    let period = u64::from(clock.est_min_period_gt);
    let ir: [_; 8] = std::array::from_fn(|i| c.probes[&c.comp.vid(&format!("ir{i}"), 1)]);

    for shift in 0..8 {
        let bits: [_; 64] = std::array::from_fn(|i| i % 8 == (i / 8 + shift) % 8);
        assert!(program.set(&mut sim, &bits, 30_000));
        for pc in 0..8 {
            for (i, &(a, b, d)) in ir.iter().enumerate() {
                let power = sim.power(a, b, d);
                assert!(power >= 0);
                assert_eq!(power > 0, bits[pc * 8 + i], "shift {shift} PC {pc} bit {i}");
            }
            sim.use_block(x, y, z);
            sim.run_gt(period / 2);
            sim.use_block(x, y, z);
            sim.run_gt(period - period / 2);
        }
    }
}

#[cfg(feature = "mc-tick")]
#[test]
fn full_width_borrow_then_carry() {
    let text = isa::blif(16, None);
    let (c, r) = compile(&text, 16, true, false).unwrap();
    assert_eq!(r.runs.len(), 48);
    assert_eq!(
        r.carry_stacks.iter().map(Vec::len).collect::<Vec<_>>(),
        [3, 3, 3, 3, 2]
    );
    assert_eq!(
        verify::run(&c, &r.runs, 16, &WRAP, 600, 8).unwrap(),
        [65535, 0]
    );
}

/// Inspect the real block map, independently of any viewer grouping.
#[test]
fn register_columns_and_an_exclusive_three_word_channel() {
    for switches in [false, true] {
        let text = isa::blif(8, (!switches).then_some(&isa::PRODUCT));
        let (c, r) = compile(&text, 8, switches, false).unwrap();
        let site = |word: &str, bit| {
            let id = c.comp.vid(&format!("{word}[{bit}]"), 1);
            r.sites.iter().find(|s| s.signal == id).unwrap()
        };
        let z0 = r.runs[0].start.2;
        let z1 = r.runs[0].finish.2;
        assert!(z1 - z0 >= 6);
        let a = r.runs[0].start.0;
        let b = r.runs[8].start.0;
        let wb = r.runs[16].start.0;
        assert_eq!(a.abs_diff(b), 4);
        assert_eq!(a.abs_diff(wb), 2);
        assert_eq!(b.abs_diff(wb), 2);
        assert_eq!(r.candidates[r.selected].row_pitch, 4);
        for bit in 0..8 {
            assert_eq!(r.runs[bit].start.1 - r.runs[0].start.1, bit as i32 * 4);
            for word in ["r0", "r1", "r2", "r3", "read_a", "read_b"] {
                let cell = site(word, bit);
                let base = site(word, 0);
                assert_eq!(cell.group.unwrap().0, 0);
                assert_eq!((cell.min.0, cell.min.2), (base.min.0, base.min.2));
                assert_eq!(
                    cell.min.1 - base.min.1,
                    r.runs[bit].start.1 - r.runs[0].start.1
                );
                assert!(cell.max.2 < z0);
            }
            for word in ["lhs", "rhs", "partial", "wb"] {
                let cell = site(word, bit);
                assert_eq!(cell.group.unwrap().0, 1);
                assert!(cell.min.2 > z1);
            }
        }
        let mut channel = std::collections::BTreeSet::new();
        assert_eq!(r.runs.len(), 24);
        for run in &r.runs {
            let (x, y, z) = run.start;
            assert_eq!(x, [a, b, wb][run.bus]);
            assert_eq!(y, r.runs[run.bit].start.1);
            let (a, b) = if run.bus == 2 { (z1, z0) } else { (z0, z1) };
            assert_eq!((z, run.finish), (a, (x, y, b)));
            let material = [
                "minecraft:yellow_concrete",
                "minecraft:orange_concrete",
                "minecraft:magenta_concrete",
            ][run.bus];
            for z in z0..=z1 {
                assert!(channel.insert((x, y, z)));
                assert!(channel.insert((x, y - 1, z)));
                assert_eq!(c.build.cells[&(x, y - 1, z)], material);
                let block = &c.build.cells[&(x, y, z)];
                assert!(
                    block.starts_with("minecraft:redstone_wire")
                        || block.starts_with("minecraft:repeater")
                );
            }
        }
        // Include both ends. The bends belong outside the compact channel.
        let xs = r.runs.iter().map(|r| r.start.0);
        let ys = r.runs.iter().map(|r| r.start.1);
        let dx = xs.clone().min().unwrap()..=xs.max().unwrap();
        let dy = ys.clone().min().unwrap() - 1..=ys.max().unwrap();
        for &(x, y, z) in c.build.cells.keys() {
            if dx.contains(&x) && dy.contains(&y) && (z0..=z1).contains(&z) {
                assert!(
                    channel.contains(&(x, y, z)),
                    "unexpected block at {x},{y},{z}"
                );
            }
        }
    }
}

#[cfg(feature = "mc-tick")]
#[test]
fn multiplication_meets_a_shorter_clock_budget_at_both_widths() {
    for (width, switches, period) in [
        (8, false, 140),
        (8, true, 130),
        (16, false, 160),
        (16, true, 130),
    ] {
        let text = isa::blif(width, (!switches).then_some(&isa::PRODUCT));
        let (c, r) = compile(&text, width, switches, false).unwrap();
        let layout = &r.candidates[r.selected];
        assert_eq!(layout.row_pitch, 4);
        if switches {
            assert!(layout.volume <= if width == 8 { 410_000 } else { 750_000 });
            let rear = c.stats.bounds.1 .0;
            assert!(c.levers.iter().all(|(_, p)| p.0 == rear));
        }
        assert_eq!(
            verify::run(&c, &r.runs, width, &isa::PRODUCT, period, 20).unwrap(),
            [5, 10, 15, 20]
        );
    }
}
