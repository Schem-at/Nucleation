//! Physical pipeline regressions. Never settle between words in the stream.
#![cfg(feature = "mc-tick")]
use nucleation_hdl::{
    routing::check_crosstalk,
    verify::{pulse, simulate, Sim},
    FoldedMul32 as M, Tile,
};
const LAT: usize = M::SYNC_LATENCY_GT;
const STEP: usize = M::SYNC_INTERVAL_GT;

fn drive(s: &mut Sim, t: &Tile, (a, b, en): (u32, u32, bool)) {
    for (key, v) in [("a", a), ("b", b), ("en", en as u32)] {
        for (i, &(x, y, z)) in t.inputs[key].iter().enumerate() {
            if s.powered(x, y, z).unwrap() != (v & (1 << i) != 0) {
                s.use_block(x, y, z)
            }
        }
    }
}
fn setup() -> (Tile, Sim) {
    let t = M::new().synchronized().unwrap().tile().unwrap();
    assert!(check_crosstalk(&t).is_empty());
    let (lo, hi) = t.build.bounds();
    assert_eq!(
        (hi.0 - lo.0 + 1, hi.1 - lo.1 + 1, hi.2 - lo.2 + 1),
        (75, 68, 127)
    );
    let mut s = simulate(&t.build, 500).unwrap();
    s.sim.discard_recording();
    (t, s)
}

#[test]
fn internal_pulses_match_held_references() {
    let (t, mut s) = setup();
    let probes = M::sync_probes();
    for (a, b) in [
        (1u32, 1u32),
        (3, 7),
        (!0, !0),
        (1, 0x8000_0000),
        (3, 0xc000_0000),
        (0xdeadbeef, 0xcafebabe),
        (0xaaaa5555, 0x5555aaaa),
    ] {
        let faults = pulse::characterize(&mut s, &probes, STEP, 190, |s, on| {
            drive(s, &t, if on { (a, b, true) } else { (0, 0, false) });
        })
        .unwrap();
        assert!(
            faults.is_empty(),
            "{a:x} * {b:x} had {} bad probes, first {:#?}",
            faults.len(),
            faults.first()
        );
    }
    eprintln!("{} internal and output probes", probes.len());
}

#[test]
fn every_game_tick_matches_for_continuous_and_gapped_words() {
    let (t, mut s) = setup();
    let mut cases = vec![
        (1, 1, true),
        (0, 0, true),
        (3, 7, true),
        (!0, !0, true),
        (0xdeadbeef, 0xcafebabe, true),
        (0xaaaa5555, 0x5555aaaa, true),
        (1, !0, false),
        (65535, 65535, true),
        (0x80000000, 1, true),
        (1, !0, true),
        (1, !0, false),
        (1, !0, true),
    ];
    for i in 0..32 {
        cases.push((1 << i, 1, true));
        cases.push((1, 1 << i, true));
        cases.push((1 << i, 1 << (31 - i), true));
    }
    let mut seed = 99999u32;
    let mut rng = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    for i in 0..32 {
        cases.push((rng(), rng(), i % 4 != 3));
    }
    for interval in [STEP, 2 * STEP] {
        for n in 0..cases.len() * interval + LAT + 40 {
            if n % interval == 0 {
                drive(
                    &mut s,
                    &t,
                    cases.get(n / interval).copied().unwrap_or_default(),
                );
            } else if n % interval == STEP {
                drive(&mut s, &t, (0, 0, false));
            }
            s.run_gt(1);
            let got = pulse::sample(&s, &t.outputs["y"]).unwrap();
            let expected = (n + 1)
                .checked_sub(LAT)
                .filter(|t| t % interval < STEP)
                .and_then(|t| cases.get(t / interval))
                .map_or(0, |&(a, b, en)| if en { a.wrapping_mul(b) } else { 0 });
            assert_eq!(
                got,
                expected as u64,
                "gt {} interval {interval} XOR {:08x}",
                n + 1,
                got ^ expected as u64
            );
        }
    }
}
