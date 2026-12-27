//! Multiplexers, gate, latch and fan-out: function, timing and zero skew.

use riscv_cpu::contract::{check_ports, BusSpec};
use riscv_cpu::{bus, drc, TileSim};

const N: usize = 32;
const ONES: u64 = 0xFFFF_FFFF;

#[test]
fn mux2_selects_without_skew() {
    let (t, timing) = bus::mux2(N);
    drc(&t).assert_clean();
    let specs = [
        BusSpec::input("a", N),
        BusSpec::input("b", N),
        BusSpec::output("out", N),
    ];
    assert!(check_ports(&t, &specs).is_empty());
    let mut s = TileSim::new(&t).unwrap();
    for (a, b) in [
        (ONES, 0),
        (0, ONES),
        (0xDEAD_BEEF, 0x1234_5678),
        (0xAAAA_AAAA, 0x5555_5555),
    ] {
        for sel in [0, 1] {
            s.set("a", a);
            s.set("b", b);
            s.set("sel", sel);
            s.settle(200).unwrap();
            assert_eq!(s.read("out"), [a, b][sel as usize], "{a:08x} {b:08x} {sel}");
        }
    }
    for bit in 0..N {
        for sel in [0, 1] {
            s.set("sel", sel);
            s.set("a", 1 << bit);
            s.set("b", ONES ^ 1 << bit);
            s.settle(200).unwrap();
            assert_eq!(s.read("out"), [1 << bit, ONES ^ 1 << bit][sel as usize]);
        }
    }
    s.set("sel", 0);
    s.set("a", 0);
    s.settle(200).unwrap();
    let d = s.measure(&[("a", ONES)], "out", 200).unwrap();
    assert_eq!((d.first, d.last), (timing.data_gt, timing.data_gt));
    s.set("b", 0);
    s.settle(200).unwrap();
    let c = s.measure(&[("sel", 1)], "out", 200).unwrap();
    assert_eq!((c.first, c.last), (timing.control_gt, timing.control_gt));
    println!("mux2 {timing:?} {:?} {} blocks", t.dims, t.blocks.len());
}

#[test]
fn mux4_selects_without_skew() {
    let (t, timing) = bus::mux4(N);
    drc(&t).assert_clean();
    let mut s = TileSim::new(&t).unwrap();
    let ports = ["a", "b", "c", "d"];
    for words in [
        [0x1111_1111, 0x2222_2222, 0x4444_4444, 0x8888_8888],
        [0xDEAD_BEEF, 0x0123_4567, 0x89AB_CDEF, 0xFFFF_0000],
        [ONES, 0, ONES, 0],
        [0, ONES, 0, ONES],
    ] {
        ports.iter().zip(words).for_each(|(p, w)| s.set(p, w));
        for sel in [0, 1, 2, 3, 1, 2, 0, 3] {
            s.set("sel", sel);
            s.settle(200).unwrap();
            assert_eq!(s.read("out"), words[sel as usize], "sel {sel}");
        }
    }
    for (i, p) in ports.iter().enumerate() {
        ports.iter().for_each(|p| s.set(p, 0));
        s.set("sel", i as u64);
        s.settle(200).unwrap();
        let d = s.measure(&[(p, ONES)], "out", 200).unwrap();
        assert_eq!((d.first, d.last), (timing.data_gt, timing.data_gt), "{p}");
        let other = (i as u64 + 1) % 4;
        let c = s.measure(&[("sel", other)], "out", 200).unwrap();
        assert_eq!(
            (c.first, c.last),
            (timing.control_gt, timing.control_gt),
            "{p}"
        );
    }
    println!("mux4 {timing:?} {:?} {} blocks", t.dims, t.blocks.len());
}

#[test]
fn gate_forces_zero() {
    let (t, timing) = bus::gate(N);
    drc(&t).assert_clean();
    let mut s = TileSim::new(&t).unwrap();
    let d = s.measure(&[("in", 0xCAFE_F00D)], "out", 200).unwrap();
    assert_eq!(
        (s.read("out"), d.first, d.last),
        (0xCAFE_F00D, timing.data_gt, timing.data_gt)
    );
    let c = s.measure(&[("kill", 1)], "out", 200).unwrap();
    assert_eq!(
        (s.read("out"), c.first, c.last),
        (0, timing.control_gt, timing.control_gt)
    );
}

#[test]
fn latch_holds_and_follows() {
    let (t, timing) = bus::latch(N);
    drc(&t).assert_clean();
    let specs = [BusSpec::input("in", N), BusSpec::output("out", N)];
    assert!(check_ports(&t, &specs).is_empty());
    let mut s = TileSim::new(&t).unwrap();
    for w in [
        ONES,
        0,
        0xDEAD_BEEF,
        0xAAAA_AAAA,
        0x5555_5555,
        1,
        0x8000_0000,
    ] {
        let held = s.read("out");
        s.set("in", w);
        s.settle(200).unwrap();
        assert_eq!(s.read("out"), held, "closed latch let {w:08x} through");
        let c = s.measure(&[("en", 1)], "out", 200).unwrap();
        assert_eq!(s.read("out"), w);
        assert_eq!(
            (c.first, c.last),
            (timing.control_gt, timing.control_gt),
            "{w:08x}"
        );
        let d = s.measure(&[("in", !w & ONES)], "out", 200).unwrap();
        assert_eq!(
            (d.first, d.last),
            (timing.data_gt, timing.data_gt),
            "{w:08x}"
        );
        s.set("in", w);
        s.settle(200).unwrap();
        s.set("en", 0);
        s.settle(200).unwrap();
        assert_eq!(s.read("out"), w);
    }
    println!("latch {timing:?} {:?} {} blocks", t.dims, t.blocks.len());
}

#[test]
fn fanout_reaches_all_bits_together() {
    let t = bus::fanout(N);
    drc(&t).assert_clean();
    let mut s = TileSim::new(&t).unwrap();
    for (v, all) in [(1, ONES), (0, 0)] {
        let f = s.measure(&[("in", v)], "out", 200).unwrap();
        assert_eq!(
            (s.read("out"), f.first, f.last),
            (all, t.latency_gt, t.latency_gt)
        );
    }
}
