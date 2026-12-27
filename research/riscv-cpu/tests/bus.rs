//! Buses: every bit arrives, alone and on the same game tick, in both engines.

use riscv_cpu::bus;
use riscv_cpu::contract::{check_ports, BusSpec};
use riscv_cpu::{drc, BuiltTile, TileSim};

const N: usize = 32;
const ONES: u64 = 0xFFFF_FFFF;

/// Bit patterns that expose crosstalk: every bit alone, neighbours, and mixed words.
fn words() -> Vec<u64> {
    let mut w: Vec<u64> = vec![ONES, 0, 0xAAAA_AAAA, 0x5555_5555, 0xDEAD_BEEF, 0x8000_0001];
    w.extend((0..N).map(|b| 1 << b));
    w.push(0);
    w
}

fn carries_every_word(t: &BuiltTile) {
    drc(t).assert_clean();
    let problems = check_ports(t, &[BusSpec::input("in", N), BusSpec::output("out", N)]);
    assert!(problems.is_empty(), "{}: {problems:?}", t.name);
    let mut s = TileSim::new(t).unwrap();
    for w in words() {
        let timing = s.measure(&[("in", w)], "out", 400).unwrap();
        assert_eq!(s.read("out"), w, "{}: sent {w:08x}", t.name);
        if timing.last > 0 {
            assert_eq!(
                (timing.first, timing.last),
                (t.latency_gt, t.latency_gt),
                "{} {w:08x}",
                t.name
            );
        }
    }
    println!(
        "{}: {} gt, {:?}, {} blocks",
        t.name,
        t.latency_gt,
        t.dims,
        t.blocks.len()
    );
}

#[test]
fn straight_run() {
    carries_every_word(&bus::straight(N, 60).unwrap());
}

#[test]
fn corner_left() {
    carries_every_word(&bus::corner(N, true).unwrap());
}

#[test]
fn corner_right() {
    carries_every_word(&bus::corner(N, false).unwrap());
}

#[test]
fn lift() {
    for h in [1, 2, 5, 12, 31] {
        carries_every_word(&bus::elevator(N, h).unwrap());
    }
}

#[test]
fn sink() {
    for h in [1, 2, 5, 12, 31] {
        carries_every_word(&bus::elevator(N, -h).unwrap());
    }
}

#[test]
fn twist_between_flat_and_stacked() {
    for (a, b) in [(false, false), (true, false), (true, true)] {
        carries_every_word(&bus::twist(N, a, b).unwrap());
    }
}
