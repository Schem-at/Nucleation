//! Geometry, isolation and paired timing measurements for both MUL floorplans.
use nucleation_hdl::{routing::check_crosstalk, FoldedMul32, Mul32, Tile};

fn pair() -> Tile {
    let unit = FoldedMul32::new().build().unwrap().tile().unwrap();
    let mut t = Tile::default();
    t.place("a", &unit, (0, 0, 0)).unwrap();
    t.place("b", &unit, (0, 0, FoldedMul32::PITCH_Z)).unwrap();
    t
}

#[test]
fn independent_tiles_preserve_pitch_and_area() {
    let t = FoldedMul32::new().build().unwrap().tile().unwrap();
    let baseline = Mul32::new().build().unwrap().tile().unwrap();
    let area = |tile: &Tile| {
        let (lo, hi) = tile.build.bounds();
        (hi.0 - lo.0 + 1) * (hi.2 - lo.2 + 1)
    };
    assert!(area(&t) * 2 <= area(&baseline));
    assert!(t.build.cells.len() < 93_000);
    assert!(t.inputs["en"][0].1 < 0);
    for i in 0..32 {
        for bus in [&t.inputs["a"], &t.inputs["b"], &t.outputs["y"]] {
            assert_eq!(bus[i].1, 2 * i as i32);
        }
    }
    let issues = check_crosstalk(&pair());
    assert!(issues.is_empty(), "{:?}", issues.first());
}

#[cfg(feature = "mc-tick")]
mod physical {
    use super::*;
    use nucleation_hdl::verify::{simulate, Sim};

    fn drive(s: &mut Sim, t: &Tile, unit: &str, a: u32, b: u32, en: u32) {
        for (port, v) in [("a", a), ("b", b), ("en", en)] {
            for (i, &(x, y, z)) in t.inputs[&format!("{unit}{port}")].iter().enumerate() {
                if s.powered(x, y, z).unwrap() != (v & (1 << i) != 0) {
                    s.use_block(x, y, z)
                }
            }
        }
    }
    fn output(s: &Sim, t: &Tile, unit: &str) -> u32 {
        t.outputs[&format!("{unit}y")]
            .iter()
            .enumerate()
            .map(|(i, &(x, y, z))| {
                let v = s.power(x, y, z);
                assert!(matches!(v, 0 | 15), "non-digital bit {i} at {x},{y},{z}");
                u32::from(v == 15) << i
            })
            .sum()
    }
    #[test]
    fn adjacent_products_are_independent() {
        let t = pair();
        let mut s = simulate(&t.build, 500).unwrap();
        s.sim.discard_recording();
        for i in 0u32..32 {
            let a = 0x8000_0001u32.rotate_left(i);
            let b = 0xaaaa_aaaau32 ^ (1 << i);
            let enabled = u32::from(i % 3 != 0);
            drive(&mut s, &t, "a.", a, b, enabled);
            drive(&mut s, &t, "b.", !a, !b, 1);
            assert!(s.settle(240));
            assert_eq!(output(&s, &t, "a."), a.wrapping_mul(b) * enabled);
            assert_eq!(output(&s, &t, "b."), (!a).wrapping_mul(!b));
        }
    }

    #[test]
    fn paired_settle_time() {
        let mut cases = vec![
            (0, 0, 1),
            (1, 1, 1),
            (!0, !0, 1),
            (0xdeadbeef, 0xcafebabe, 1),
            (0x55555555, 0xaaaaaaaa, 1),
            (0x80000000, 3, 1),
            (3, 0xc0000000, 1),
            (!0, 0x80000001, 1),
            (0xffff, 0xffff, 1),
            (0x12345678, 0x9abcdef1, 1),
            (0x12345678, 0x9abcdef1, 0),
            (0x12345678, 0x9abcdef1, 1),
        ];
        let mut u = 112345u32;
        let mut rng = || {
            u ^= u << 13;
            u ^= u >> 17;
            u ^= u << 5;
            u
        };
        for _ in 0..128 {
            cases.push((rng(), rng(), 1));
        }
        for (name, t) in [
            ("reference", Mul32::new().build().unwrap().tile().unwrap()),
            (
                "folded",
                FoldedMul32::new().build().unwrap().tile().unwrap(),
            ),
        ] {
            let mut s = simulate(&t.build, 500).unwrap();
            s.sim.discard_recording();
            let mut times = Vec::new();
            for &(a, b, en) in &cases {
                drive(&mut s, &t, "", a, b, en);
                let start = s.sim.tick_count();
                assert!(s.settle(180), "{name}: {a:x} * {b:x}");
                times.push(s.sim.tick_count() - start);
                assert_eq!(
                    output(&s, &t, ""),
                    a.wrapping_mul(b) * en,
                    "{name}: {a:x} * {b:x} en={en}"
                );
            }
            times.sort_unstable();
            println!(
                "{name} n={} mean={:.2} p95={} max={} gt",
                times.len(),
                times.iter().sum::<u64>() as f64 / times.len() as f64,
                times[times.len() * 95 / 100],
                times.last().unwrap()
            );
        }
    }
}
