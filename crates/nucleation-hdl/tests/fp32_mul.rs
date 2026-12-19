//! Check the structural netlist and the redstone independently.
use nucleation_hdl::Fp32Mul;

const CASES: &[(u32, u32)] = &[
    (0x3fc00000, 0xc0200000),
    (0x3fe00000, 0x3fc00000),
    (0x3f800003, 0x3fc00000),
    (0x3f800001, 0x3fc00000),
    (0x3fffffff, 0x3f800001),
    (1, 0x3f800000),
    (1, 0x3f000000),
    (3, 0x3f000000),
    (0x007fffff, 0x007fffff),
    (0x00ffffff, 0x3f000000),
    (0x7f7fffff, 0x00800000),
    (0x7f7fffff, 0x40000000),
    (0x7f7fffff, 1),
    (0x80000000, 0x40400000),
    (0xff800000, 0),
    (0x7f800000, 0x80000001),
    (0x7fa00001, 0x3fc00000),
    (0, 0xffc00000),
];

fn reference(a: u32, b: u32) -> u32 {
    let y = f32::from_bits(a) * f32::from_bits(b);
    if y.is_nan() {
        0x7fc00000
    } else {
        y.to_bits()
    }
}

fn random() -> impl FnMut() -> u32 {
    let mut r = 5321u32;
    move || {
        r ^= r << 13;
        r ^= r >> 17;
        r ^= r << 5;
        r
    }
}

#[test]
fn binary32_matches_round_to_nearest_even() {
    let top = Fp32Mul::new().build().unwrap();
    let mut sim = top.simulator().unwrap();
    let mut check = |a: u32, b: u32| {
        sim.drive("a", a as u64).unwrap();
        sim.drive("b", b as u64).unwrap();
        assert_eq!(
            sim.read("y").unwrap() as u32,
            reference(a, b),
            "{a:08x} × {b:08x}"
        );
    };
    for &(a, b) in CASES {
        check(a, b);
        check(b, a);
    }
    let mut next = random();
    for _ in 0..5000 {
        let (a, b) = (next(), next());
        check(a, b);
        check(a & 0x807fffff, b);
        // Dense coverage near gradual underflow and overflow.
        let e = (a >> 23) & 255;
        let f = if e < 128 { 127 - e } else { 381 - e };
        check(a, (b & 0x807fffff) | (f << 23));
    }
}

#[cfg(feature = "mc-tick")]
mod physical {
    use super::*;
    use nucleation_hdl::{
        routing::check_crosstalk,
        verify::{pulse, simulate, Sim},
        Mul24, Tile,
    };

    fn drive(t: &Tile, s: &mut Sim, (a, b): (u32, u32)) {
        for (key, v) in [("a", a), ("b", b)] {
            for (i, &(x, y, z)) in t.inputs[key].iter().enumerate() {
                if s.powered(x, y, z).unwrap() != (v & (1 << i) != 0) {
                    s.use_block(x, y, z)
                }
            }
        }
    }

    #[test]
    fn full_product_every_game_tick() {
        const STEP: usize = Mul24::INTERVAL_GT;
        const LAT: usize = Mul24::LATENCY_GT;
        let t = Mul24::new().build().unwrap().tile().unwrap();
        assert!(check_crosstalk(&t).is_empty());
        assert_eq!(t.outputs["product"].len(), 48);
        let mut s = simulate(&t.build, 500).unwrap();
        s.sim.discard_recording();
        let mut frames = vec![
            (1, 1),
            (3, 7),
            (0xffffff, 0xffffff),
            (0, 0),
            (0x555555, 0xaaaaaa),
        ];
        for i in 0..24 {
            frames.push((1 << i, 0xffffff));
            frames.push((0xffffff, 1 << i));
        }
        let mut next = random();
        for _ in 0..64 {
            frames.push((next() & 0xffffff, next() & 0xffffff));
        }
        for n in 0..frames.len() * STEP + LAT + 40 {
            if n % STEP == 0 {
                drive(
                    &t,
                    &mut s,
                    frames.get(n / STEP).copied().unwrap_or_default(),
                );
            }
            s.run_gt(1);
            let got = pulse::sample(&s, &t.outputs["product"]).unwrap();
            let (a, b) = (n + 1)
                .checked_sub(LAT)
                .and_then(|i| frames.get(i / STEP))
                .copied()
                .unwrap_or_default();
            assert_eq!(got, a as u64 * b as u64, "gt {} {a:06x} × {b:06x}", n + 1);
        }
    }

    fn assert_ports(t: &Tile) {
        let (lo, hi) = t.build.bounds();
        for (name, x) in [("a", 18), ("b", 4)] {
            assert_eq!(
                t.inputs[name],
                (0..32).map(|i| (x, 2 * i, lo.2)).collect::<Vec<_>>()
            );
        }
        assert_eq!(
            t.outputs["y"],
            (0..32).map(|i| (101, 62 + 2 * i, hi.2)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn binary32_pulses_every_game_tick() {
        const STEP: usize = Fp32Mul::PULSE_INTERVAL_GT;
        const LAT: usize = Fp32Mul::PULSE_LATENCY_GT;
        const WIDTH: usize = Fp32Mul::PULSE_WIDTH_GT;
        let t = Fp32Mul::new().synchronized().unwrap().tile().unwrap();
        assert_ports(&t);
        assert!(check_crosstalk(&t).is_empty());
        let mut sim = simulate(&t.build, 1300).unwrap();
        sim.sim.discard_recording();
        let mut frames = CASES.to_vec();
        for i in 0..32 {
            frames.extend([
                (1 << i, 0),
                (0, 1 << i),
                (1 << i, 0x3f800000),
                (0x3f800000, 1 << i),
            ]);
        }
        let mut next = random();
        frames.extend((0..24).map(|_| (next(), next())));
        for t0 in 0..frames.len() * STEP + LAT + STEP {
            let ab = frames.get(t0 / STEP).copied().unwrap_or_default();
            match t0 % STEP {
                0 => drive(&t, &mut sim, ab),
                WIDTH => drive(&t, &mut sim, (0, 0)),
                _ => {}
            }
            sim.run_gt(1);
            let gt = t0 + 1;
            let phase = t0 % STEP + 1;
            // Check the launch edge even for operands that multiply to zero.
            if phase < 64 {
                assert_eq!(
                    sim.on(26, 64, -59),
                    ab != (0, 0) && (22..22 + WIDTH).contains(&phase),
                    "launch at {gt}"
                );
            }
            let (a, b) = gt
                .checked_sub(LAT)
                .filter(|n| n % STEP < WIDTH)
                .and_then(|n| frames.get(n / STEP))
                .copied()
                .unwrap_or_default();
            assert_eq!(
                pulse::sample(&sim, &t.outputs["y"]).unwrap() as u32,
                reference(a, b),
                "output at {gt} gt, {a:08x} × {b:08x}"
            );
        }
        assert!(sim.sim.is_quiescent());
    }
    #[test]
    fn binary32_settles_to_reference() {
        let t = Fp32Mul::new().build().unwrap().tile().unwrap();
        let issues = check_crosstalk(&t);
        assert!(issues.is_empty(), "{:?}", issues.first());
        // The exponent bank, control wiring and both inputs must fit
        // beside the core. Keep the output bus on the exposed rear face.
        let (lo, hi) = t.build.bounds();
        assert!(hi.0 - lo.0 + 1 <= 139 && hi.1 - lo.1 + 1 <= 132 && hi.2 - lo.2 + 1 <= 212);
        assert_ports(&t);
        let mut s = simulate(&t.build, 1000).unwrap();
        s.sim.discard_recording();
        let mut cases = CASES.to_vec();
        for i in 0..8 {
            cases.push((1 << (23 + i), 1 << (30 - i)));
        }
        let mut next = random();
        for _ in 0..8 {
            cases.push((next(), next()));
        }
        // Walk the leading one across the product, then force every
        // subnormal distance through the last guard position.
        for i in 0..24 {
            cases.push((1 << i, 0x7f7fffff));
        }
        for i in 0..25 {
            cases.push((0xffffff, ((126 - i) << 23) | 0x621abc));
        }
        for i in 0..8 {
            for e in [1 << i, 255 ^ (1 << i)] {
                cases.push((e << 23, 0x3f800000));
                cases.push((0x3f800000, e << 23));
            }
        }
        // Rounding the all-ones fraction must carry through the exponent
        // without ever changing the sign.
        for e in [1, 3, 7, 15, 31, 63, 127, 254] {
            cases.push(((e << 23) | 0x807fffff, 0x3f800001));
        }
        // Exercise every wire into the two fraction ORs. Even the
        // lowest payload bit must turn infinity into a positive quiet NaN.
        for i in 0..23 {
            let nan = 0xff800000 | (1 << i);
            cases.push((nan, 0x3f800000));
            cases.push((0x7f800000, 0xbf800000));
            cases.push((0x3f800000, nan));
        }
        // Cross zero, signed finite, infinity and NaN in both operand
        // positions. Check the whole overflow decoder one missing bit
        // at a time, then cross the -64 distance cutoff and both wraps.
        for a in [
            0, 0x80000000, 1, 0xbf800000, 0x7f800000, 0xff800000, 0xffc00001,
        ] {
            for b in [
                0, 0x80000000, 1, 0x3f800000, 0x7f800000, 0xff800000, 0x7fa00001,
            ] {
                cases.push((a, b));
            }
        }
        for sum in [
            2, 23, 24, 87, 88, 89, 126, 127, 128, 150, 151, 152, 381, 382, 383, 509, 510,
        ] {
            let ea = (sum / 2) as u32;
            cases.push((ea << 23, (sum as u32 - ea) << 23));
        }
        let controls = Fp32Mul::control_probes();
        let taps = Fp32Mul::exponent_probes();
        let stages = Fp32Mul::shift_stage_probes();
        let [(_, sh), (_, lost), (_, window)] = Fp32Mul::shift_probes();
        for (a, b) in cases {
            drive(&t, &mut s, (a, b));
            assert!(s.settle(2000), "{a:08x} × {b:08x} did not settle");
            let got = pulse::sample(&s, &t.outputs["y"]).unwrap() as u32;
            let sig =
                |x: u32| u64::from((x & 0x7fffff) | if x & 0x7f800000 != 0 { 1 << 23 } else { 0 });
            let padded = sig(a) * sig(b) * 2;
            let ea = (a >> 23) & 255;
            let eb = (b >> 23) & 255;
            let sum = ea.max(1) + eb.max(1);
            let clz = ((padded >> 24) as u32).leading_zeros();
            let expected = [
                ea,
                eb,
                ea.max(1),
                eb.max(1),
                sum,
                (sum + 1024 - 152) & 1023,
                clz,
                (sum + 1024 - 151 + (!clz & 31)) & 1023,
            ];
            for ((name, pins), want) in taps.iter().zip(expected) {
                assert_eq!(
                    pulse::sample(&s, pins).unwrap() as u32,
                    want,
                    "{name} {a:08x} × {b:08x}"
                );
            }
            let shift = pulse::sample(&s, &sh).unwrap();
            let em1 = expected[7];
            let sub = em1 >= 512;
            assert_eq!(shift as u32, if sub { (151 - sum) & 63 } else { !clz & 31 });
            // Check each local collector even when another stage or the
            // final output mask would hide a missing discard signal.
            let dropped = pulse::sample(&s, &lost).unwrap();
            let mut remaining = padded;
            for i in (0..6).rev() {
                let width = 1 << i;
                assert_eq!(
                    (dropped >> i) & 1,
                    u64::from(remaining & ((1u64 << width) - 1) != 0),
                    "discard {width} at {a:08x} × {b:08x}"
                );
                if shift & width != 0 {
                    remaining >>= width;
                }
                let mask = (1u64 << stages[i].len()) - 1;
                assert_eq!(
                    pulse::sample(&s, &stages[i]).unwrap(),
                    remaining & mask,
                    "stage {width} at {a:08x} × {b:08x}"
                );
            }
            let sticky = dropped & shift != 0;
            assert_eq!(
                pulse::sample(&s, &window).unwrap(),
                (padded >> shift) & 0xffffff,
                "window at shift {shift}"
            );
            assert_eq!(
                sticky,
                padded & ((1u64 << shift) - 1) != 0,
                "sticky at shift {shift}"
            );
            let tiny = sub && sum < 88;
            let overflow = !sub && em1 >= 254;
            let saturate = overflow || ea == 255 || eb == 255;
            let clear = saturate || clz == 32 || tiny;
            let nan = reference(a, b) == 0x7fc00000;
            let window = padded >> shift;
            let hold = clear || window & 1 == 0 || (window & 2 == 0 && !sticky);
            let sign = !nan && (a ^ b) >> 31 != 0;
            for ((name, pins), expected) in controls.iter().zip([
                sticky,
                sub,
                tiny,
                overflow,
                clear,
                hold,
                nan,
                clear || sub,
                saturate,
                sign,
            ]) {
                assert_eq!(
                    pulse::sample(&s, pins).unwrap(),
                    u64::from(expected),
                    "{name} {a:08x} × {b:08x}"
                );
            }
            assert_eq!(got, reference(a, b), "{a:08x} × {b:08x}");
        }
    }
}
