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
    assert!(fixed.levers.is_empty());
    assert_eq!(
        verify::run(&fixed, &r.runs, 8, &isa::PRODUCT, 600, 20).unwrap(),
        [5, 10, 15, 20]
    );
    let text = isa::blif(8, None);
    let (switch, r) = compile(&text, 8, true, false).unwrap();
    assert_eq!(switch.levers.len(), 64);
    assert_eq!(r.runs.len(), 24);
    for (program, cycles, expected) in [
        (isa::PRODUCT, 20, vec![5, 10, 15, 20]),
        (isa::PREFIX, 24, vec![5, 1, 2, 0, 1]),
        (WRAP, 8, vec![255, 0]),
    ] {
        assert_eq!(
            verify::run(&switch, &r.runs, 8, &program, 600, cycles).unwrap(),
            expected
        );
    }
}

#[cfg(feature = "mc-tick")]
#[test]
fn full_width_borrow_then_carry() {
    let text = isa::blif(16, None);
    let (c, r) = compile(&text, 16, true, false).unwrap();
    assert_eq!(r.runs.len(), 48);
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
