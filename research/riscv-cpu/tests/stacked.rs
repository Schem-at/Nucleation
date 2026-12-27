//! Selectors and latches of stacked buses, and tiles put down in all eight ways.

use riscv_cpu::assembly::{flipped, Flip};
use riscv_cpu::select::{inverter, latch, select, Control};
use riscv_cpu::wall::INVERTED_GT;
use riscv_cpu::{drc, parts, TileSim};

const WORDS: [u64; 6] = [
    0,
    0xFFFF_FFFF,
    0x5555_5555,
    0xDEAD_BEEF,
    0x8000_0001,
    0x7FFE_FFFE,
];

#[test]
fn four_sources_one_latch() {
    let sources = ["a", "b", "c", "d"].map(|n| (n, Control::Pass));
    let tile = select("mux4", 0..32, &sources, Some("en")).unwrap();
    drc(&tile).assert_clean();
    println!(
        "{:?} {} blocks {} gt",
        tile.dims,
        tile.blocks.len(),
        tile.latency_gt
    );
    let mut s = TileSim::new(&tile).unwrap();
    s.set("en", 1);
    let names = ["a", "b", "c", "d"];
    for (i, w) in WORDS.into_iter().enumerate() {
        for (k, n) in names.into_iter().enumerate() {
            s.set(n, WORDS[(i + k) % 6]);
        }
        for (k, n) in names.into_iter().enumerate() {
            names
                .iter()
                .for_each(|m| s.set(&format!("{m}.on"), u64::from(*m == n)));
            s.settle(200).unwrap();
            assert_eq!(s.read("out"), WORDS[(i + k) % 6], "{n}");
        }
        s.set("d", w);
        let t = s.settle(200).unwrap();
        assert!(t <= tile.latency_gt, "{t} gt");
        s.set("en", 0);
        s.settle(200).unwrap();
        s.set("d", !w & 0xFFFF_FFFF);
        s.settle(200).unwrap();
        assert_eq!(s.read("out"), w, "locked");
        s.set("en", 1);
        let t = s.settle(200).unwrap();
        assert!(
            t <= INVERTED_GT + tile.latency_gt,
            "{t} gt from the control"
        );
    }
}

#[test]
fn two_sources_of_a_field() {
    let sources = [("pc", Control::Kill), ("y", Control::Pass)];
    let tile = select("fetch", 2..13, &sources, None).unwrap();
    println!(
        "{:?} {} blocks {} gt",
        tile.dims,
        tile.blocks.len(),
        tile.latency_gt
    );
    let mut s = TileSim::new(&tile).unwrap();
    for w in WORDS {
        let (a, b) = (w & 0x7FF, !w & 0x7FF);
        s.set("pc", a);
        s.set("y", b);
        for on in [0, 1] {
            s.set("pc.on", on);
            s.set("y.on", on);
            s.settle(200).unwrap();
            assert_eq!(s.read("out"), [a, b][on as usize]);
        }
    }
}

#[test]
fn latch_and_inverter() {
    let tile = latch("ir", 0..32).unwrap();
    println!(
        "{:?} {} blocks {} gt",
        tile.dims,
        tile.blocks.len(),
        tile.latency_gt
    );
    let mut s = TileSim::new(&tile).unwrap();
    for w in WORDS {
        s.set("en", 1);
        s.set("in", w);
        s.settle(200).unwrap();
        s.set("en", 0);
        s.settle(200).unwrap();
        s.set("in", !w & 0xFFFF_FFFF);
        s.settle(200).unwrap();
        assert_eq!(s.read("out"), w);
    }
    let tile = inverter("rows", 0..32, 0..7).unwrap();
    println!(
        "{:?} {} blocks {} gt",
        tile.dims,
        tile.blocks.len(),
        tile.latency_gt
    );
    let mut s = TileSim::new(&tile).unwrap();
    for w in WORDS {
        for on in [0, 1] {
            s.set("in", w);
            s.set("flip.pass", on);
            s.set("flip.kill", on);
            s.settle(200).unwrap();
            assert_eq!(s.read("out"), w ^ (0x7F * on));
        }
    }
}

/// Redstone does not care which way it is put down: a component decodes the same in all eight
/// orientations.
#[test]
fn a_tile_works_in_every_orientation() {
    std::thread::scope(|scope| {
        for code in 0..8 {
            scope.spawn(move || {
                let flip = Flip::of(code);
                assert_eq!(flip.code(), code);
                let tile = flipped(parts::imm_gen(), flip);
                assert_eq!(tile.bounds().0, (0, 0, 0));
                assert_eq!(tile.dims, tile.clone().finish(0).dims);
                drc(&tile).assert_clean();
                let mut s = TileSim::new(&tile).unwrap();
                for (instr, imm) in [
                    (0xFFF0_0093, 0xFFFF_FFFF),
                    (0x1234_5037, 0x1234_5000),
                    (0x7FF1_0113, 0x7FF),
                    (0, 0),
                ] {
                    s.set("instr", instr);
                    s.run(tile.latency_gt + 2).unwrap();
                    assert_eq!(s.read("imm"), imm, "orientation {code}");
                }
            });
        }
    });
}

/// A stacked word becomes a flat one at the level of its highest bit, in either order.
#[test]
fn a_word_unfolds_upwards() {
    use riscv_cpu::bus::Bus;
    for mirrored in [false, true] {
        let bus = Bus::stacked((0, 1, 0), riscv_cpu::contract::EAST, 32).unstack_up(mirrored);
        let tile = bus.ahead(1).into_tile("unfold", None).unwrap();
        drc(&tile).assert_clean();
        println!("{:?} {} gt", tile.dims, tile.latency_gt);
        assert!(tile.latency_gt <= 20);
        assert!(tile.outputs["out"].iter().all(|p| p.1 == 63));
        let mut s = TileSim::new(&tile).unwrap();
        for w in WORDS {
            s.set("in", w);
            s.settle(200).unwrap();
            assert_eq!(s.read("out"), w);
        }
    }
}
