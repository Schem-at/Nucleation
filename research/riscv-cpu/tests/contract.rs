//! The design-rule check must refuse what vanilla would drop, change or not power.

use std::collections::BTreeSet;

use riscv_cpu::contract::{check_ports, BusSpec, EAST, GLASS, SOUTH, STONE};
use riscv_cpu::machine::Engine;
use riscv_cpu::{drc, BuiltTile, TileSim, Violation, P3};

/// A legal wire: pin repeater, `n` dust, output repeater.
fn wire(n: i32) -> BuiltTile {
    let mut t = BuiltTile::new("wire");
    t.repeater((0, 1, 0), EAST, 1, STONE);
    (1..=n).for_each(|x| t.dust((x, 1, 0), STONE));
    t.repeater((n + 1, 1, 0), EAST, 1, STONE);
    t.inputs.insert("in".into(), vec![(0, 1, 0)]);
    t.outputs.insert("out".into(), vec![(n + 1, 1, 0)]);
    t
}

fn violations(t: BuiltTile) -> Vec<Violation> {
    drc(&t.finish(4)).violations
}

fn rejects(what: &str, t: BuiltTile, hit: impl Fn(&Violation) -> bool) {
    let found = violations(t);
    assert!(found.iter().any(hit), "{what}: {found:?}");
}

#[test]
fn accepts_a_legal_wire_and_measures_it() {
    let t = wire(14).finish(4);
    drc(&t).assert_clean();
    let mut s = TileSim::new(&t).unwrap();
    let d = s.measure(&[("in", 1)], "out", 40).unwrap();
    assert_eq!((d.first, d.last), (4, 4));
}

#[test]
fn repeater_chains_measure_exactly() {
    for settings in [&[1][..], &[2], &[4], &[1, 2, 3, 4]] {
        let mut t = BuiltTile::new("chain");
        for (i, &s) in settings.iter().enumerate() {
            t.repeater((2 * i as i32, 1, 0), EAST, s, STONE);
            t.dust((2 * i as i32 + 1, 1, 0), STONE);
        }
        let end = (2 * settings.len() as i32, 1, 0);
        t.repeater(end, EAST, 1, STONE);
        t.inputs.insert("in".into(), vec![(0, 1, 0)]);
        t.outputs.insert("out".into(), vec![end]);
        let gt = 2 * settings.iter().map(|&s| u32::from(s)).sum::<u32>() + 2;
        let t = t.finish(gt);
        drc(&t).assert_clean();
        let mut s = TileSim::new(&t).unwrap();
        for v in [1, 0, 1] {
            let d = s.measure(&[("in", v)], "out", 100).unwrap();
            assert_eq!((d.first, d.last), (gt, gt), "{settings:?}");
        }
    }
}

#[test]
fn rejects_every_floating_component() {
    let place: [fn(&mut BuiltTile, P3); 4] = [
        |t, p| t.dust(p, STONE),
        |t, p| t.repeater(p, EAST, 1, STONE),
        |t, p| t.subtractor(p, EAST, STONE),
        |t, p| t.set(p, "minecraft:redstone_torch[lit=true]"),
    ];
    let p = (3, 1, 0);
    for put in place {
        let mut t = wire(2);
        t.blocks.retain(|&q, _| q.0 != 3);
        t.outputs.clear();
        put(&mut t, p);
        // Air, then a bottom slab, whose upper face is too low.
        t.blocks.remove(&(3, 0, 0));
        rejects(
            "no support",
            t.clone(),
            |v| matches!(v, Violation::Floating { pos, .. } if *pos == p),
        );
        t.set(
            (3, 0, 0),
            "minecraft:smooth_stone_slab[type=bottom,waterlogged=false]",
        );
        rejects(
            "slab",
            t,
            |v| matches!(v, Violation::Floating { pos, .. } if *pos == p),
        );
    }
    for wall in [None, Some(GLASS)] {
        let mut t = wire(2);
        t.wall_torch((1, 3, 0), EAST, true);
        t.blocks.remove(&(0, 3, 0));
        if wall.is_some() {
            t.set(
                (0, 3, 0),
                "minecraft:smooth_stone_slab[type=top,waterlogged=false]",
            );
        }
        rejects("wall torch", t, |v| {
            matches!(v, Violation::Floating { pos: (1, 3, 0), .. })
        });
    }
}

#[test]
fn rejects_wires_that_are_too_long() {
    for n in [16, 17, 40] {
        rejects("long wire", wire(n), |v| {
            matches!(
                v,
                Violation::SourceTooFar { .. } | Violation::DeadDust { .. }
            )
        });
    }
}

#[test]
fn rejects_dust_without_a_driver() {
    let mut t = wire(3);
    t.dust((2, 1, 5), STONE);
    rejects("dead dust", t, |v| {
        *v == Violation::DeadDust { pos: (2, 1, 5) }
    });
}

#[test]
fn rejects_wrong_wire_shapes() {
    let mut t = wire(3).finish(4);
    let block = t.blocks[&(2, 1, 0)].replace("side", "none");
    t.blocks.insert((2, 1, 0), block);
    let found = drc(&t).violations;
    assert!(
        found
            .iter()
            .any(|v| matches!(v, Violation::WireShape { pos: (2, 1, 0), .. })),
        "{found:?}"
    );
}

#[test]
fn rejects_blocks_outside_the_palette() {
    for block in [
        "minecraft:sticky_piston[extended=false,facing=up]",
        "minecraft:slime_block",
        "minecraft:sand",
        "minecraft:hopper[enabled=true,facing=down]",
    ] {
        let mut t = wire(3);
        t.set((2, 4, 0), block);
        rejects(block, t, |v| {
            matches!(v, Violation::IllegalBlock { pos: (2, 4, 0), .. })
        });
    }
}

#[test]
fn rejects_two_pins_on_one_net() {
    let mut t = wire(6);
    t.inputs.insert("other".into(), vec![(4, 1, 0)]);
    t.inputs.insert("third".into(), vec![(5, 1, 0)]);
    rejects("pin short", t, |v| matches!(v, Violation::PinShort { .. }));
}

#[test]
fn checks_ports_against_their_specification() {
    let mut t = BuiltTile::new("ports");
    let row = |x: i32, zs: &[i32]| zs.iter().map(|&z| (x, 1, z)).collect::<Vec<P3>>();
    for z in [0, 2, 4, 7] {
        t.repeater((0, 1, z), EAST, 1, STONE);
        t.dust((1, 1, z), STONE);
    }
    t.inputs.insert("good".into(), row(0, &[0, 2, 4]));
    t.inputs.insert("bent".into(), row(0, &[0, 2, 4, 7]));
    t.outputs.insert("bare".into(), row(1, &[0, 2]));
    t.outputs.insert("none".into(), vec![(9, 1, 9)]);
    let ok = |spec| check_ports(&t, &[spec]).is_empty();
    assert!(ok(BusSpec::input("good", 3)));
    assert!(!ok(BusSpec::input("good", 4)), "width");
    assert!(!ok(BusSpec::input("bent", 4)), "pitch");
    assert!(!ok(BusSpec::output("bare", 2)), "unbuffered output");
    assert!(!ok(BusSpec::output("none", 1)), "no block");
    assert!(!ok(BusSpec::output("absent", 1)), "missing port");
}

#[test]
#[should_panic(expected = "(2, 1, 0)")]
fn refuses_to_overwrite_a_block() {
    wire(3).repeater((2, 1, 0), SOUTH, 1, STONE);
}

/// A comparator puts out more than on or off. A machine saved at rest has to keep how much, since nothing
/// asks its comparators again when it is loaded, and a `.schem` has to hold it.
#[test]
fn a_saved_machine_keeps_its_signal_strengths() {
    let mut t = BuiltTile::new("strengths");
    t.set((0, 0, 0), STONE);
    t.set((0, 1, 0), "minecraft:composter[level=8]");
    t.subtractor((1, 1, 0), EAST, STONE);
    // Eight, seven, six.
    for x in 2..5 {
        t.dust((x, 1, 0), STONE);
    }
    t.subtractor((5, 1, 0), EAST, STONE);
    t.dust((6, 1, 0), STONE);
    let t = t.finish(4);
    let mut machine = Engine::load(&t.blocks).unwrap();
    let mut saved = t.clone();
    machine.save(&mut saved);
    let strengths = [((1, 1, 0), 8), ((5, 1, 0), 6)];
    assert_eq!(saved.signals, strengths.into());

    let file = std::env::temp_dir().join(format!("strengths_{}.schem", std::process::id()));
    saved.export_schem(&file).unwrap();
    let read = BuiltTile::import_schem(&file, saved.bounds().0).unwrap();
    std::fs::remove_file(&file).unwrap();
    assert_eq!(read.signals, saved.signals);
    assert_eq!(read.blocks.len(), saved.blocks.len());

    let mut machine = Engine::resume(&read, &BTreeSet::new()).unwrap();
    machine.tick(20);
    let mut later = read.clone();
    machine.save(&mut later);
    assert_eq!((later.signals, later.blocks), (read.signals, read.blocks));
}
