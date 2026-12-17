use crate::{components::Component, verify::simulate, Banked, HdlError, PortLayout};

#[test]
fn clock_drives_four_word_feedback_and_read_only_pass() -> Result<(), HdlError> {
    for width in [8, 16] {
        // The first four writes use two earlier words as operands.
        // On the next four clocks the same addresses are read without writing.
        let mut c = Component::new("feedback")?;
        let clk = c.input("clk", 1)?[0];
        let a = c.input("q0", width)?;
        let b = c.input("q1", width)?;
        let step = c.state("step", clk, &[false; 3])?;
        let lo = c.lut("lo", [step[0]], |[x]| !x)?;
        let hi = c.lut("hi", [step[0], step[1]], |[x, y]| x ^ y)?;
        let pass = c.lut("pass", [step[0], step[1], step[2]], |[x, y, z]| {
            z ^ (x && y)
        })?;
        c.next(&step, &[lo, hi, pass])?;
        let prev = c.lut("previous", [step[0], step[1]], |[x, y]| (!x) ^ y)?;
        let other = c.lut("other", [step[1]], |[x]| !x)?;
        let enable = c.lut("write", [step[2]], |[x]| !x)?;
        c.output("write_addr", &step[..2])?;
        c.output("read_addr0", &[lo, prev])?;
        c.output("read_addr1", &[step[0], other])?;
        c.output("enable", &[enable])?;
        c.output("reading", &step[2..])?;
        // Rotate the first operand and XOR in the other and a seed.
        let data = (0..width)
            .map(|i| {
                let source = a[(i + width - 1) % width];
                c.lut(&format!("mix{i}"), [source, b[i]], |[x, y]| {
                    x ^ y ^ (0xa53c >> i & 1 != 0)
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        c.output("data", &data)?;

        let conflict = PortLayout::from([("data[0]".into(), (7, 0))]);
        assert!(
            matches!(Banked::compile(&c, &conflict), Err(HdlError::Layout(msg)) if msg.contains("shadows"))
        );
        let chip = Banked::compile(&c, &PortLayout::from([("reading".into(), (7, 0))]))?;
        let mut s = simulate(&chip.build, 3000).unwrap();
        s.sim.discard_recording();
        let (cx, cy, cz) = chip.clock;
        let mask = (1usize << width) - 1;
        let mut words = [0usize; 4];
        for i in 0..12 {
            let x = words[(i + 3) % 4];
            let y = words[(i + 2) % 4];
            let value = ((x << 1 | x >> (width - 1)) ^ y ^ 0xa53c) & mask;
            for (pins, expected) in [(&chip.reads[0], x), (&chip.reads[1], y)] {
                for (bit, &(u, v, w)) in pins.iter().enumerate() {
                    assert_eq!(
                        s.on(u, v, w),
                        expected >> bit & 1 != 0,
                        "read at {i} bit {bit}"
                    );
                }
            }
            for (bit, &(u, v, w)) in chip.data.iter().enumerate() {
                assert_eq!(
                    s.powered(u, v, w),
                    Some(value >> bit & 1 != 0),
                    "data at {i} bit {bit}"
                );
            }
            let (u, v, w) = chip.lamps["reading"];
            assert_eq!(s.block(u, v, w).contains("lit=true"), i & 4 != 0);
            if i & 4 == 0 {
                words[i % 4] = value;
            }
            for _ in 0..2 {
                s.use_block(cx, cy, cz);
                assert!(s.settle(3000));
            }
            for (word, &expected) in words.iter().enumerate() {
                for (bit, planes) in chip.storage[word].iter().enumerate() {
                    for &(u, v, w) in planes {
                        assert_eq!(
                            s.powered(u, v, w),
                            Some(expected >> bit & 1 != 0),
                            "storage at {i} r{word} bit {bit}"
                        );
                    }
                }
            }
        }
    }
    Ok(())
}
