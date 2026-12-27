//! The closed 32-bit loop: sequencer, latches, gate, corners and routed strobes in one build.

use std::sync::LazyLock;

use riscv_cpu::clock::{ClockConfig, RELAUNCH_GT};
use riscv_cpu::dataloop::{build, next_state, DataLoop};
use riscv_cpu::{drc, TileSim};

const CFG: ClockConfig = ClockConfig {
    fetch: 100,
    exec: 40,
    mem: 80,
    wb: 220,
    tail: 40,
    pulse: 8,
};
const PERIOD: u32 = CFG.slots() + RELAUNCH_GT;
static LOOP: LazyLock<DataLoop> = LazyLock::new(|| build(&CFG).unwrap());

/// Run for `gt` ticks. Every new state must follow from the one before, in a single tick, and
/// with `period` set exactly that long after it. Returns the states.
fn follow(s: &mut TileSim, gt: u32, period: Option<u32>) -> Vec<u64> {
    let mut states = vec![s.read("state")];
    let mut changed = None;
    for _ in 0..gt {
        s.step().unwrap();
        let (now, old) = (s.read("state"), *states.last().unwrap());
        if now != old {
            assert_eq!(now, next_state(old), "after {old:08x} at {}", s.now());
            if let (Some(p), Some(at)) = (period, changed) {
                assert_eq!(s.now() - at, p, "period");
            }
            changed = Some(s.now());
            states.push(now);
        }
    }
    states
}

fn reset(s: &mut TileSim) {
    s.set("reset", 1);
    s.run(20).unwrap();
    s.set("reset", 0);
    s.run(2 * PERIOD).unwrap();
    assert_eq!(s.read("state"), 0);
}

#[test]
fn passes_the_design_rules() {
    drc(&LOOP.tile).assert_clean();
    println!(
        "data loop {:?} {} blocks, way back {} gt",
        LOOP.tile.dims,
        LOOP.tile.blocks.len(),
        LOOP.way_back_gt
    );
    assert!(LOOP.way_back_gt + 40 <= CFG.wb, "setup margin");
}

#[test]
fn counts_through_all_states() {
    let mut s = TileSim::new(&LOOP.tile).unwrap();
    // The latches start with whatever they caught while the build settled.
    reset(&mut s);
    s.set("run", 1);
    let states = follow(&mut s, 66 * PERIOD, Some(PERIOD));
    println!("{} cycles, {} gates", states.len() - 1, s.gate_count());
    assert!(states.len() > 65);
    assert_eq!((states[32], states[64]), (0xFFFF_FFFF, 0));
}

#[test]
fn halt_freezes_and_reset_clears() {
    let mut s = TileSim::new(&LOOP.tile).unwrap();
    s.set("run", 1);
    let before = *follow(&mut s, 5 * PERIOD, Some(PERIOD)).last().unwrap();
    assert!(before != 0);
    s.set("halt_req", 1);
    let frozen = *follow(&mut s, 2 * PERIOD, None).last().unwrap();
    assert_eq!(s.read("halted"), 1);
    assert!(s.is_quiet());
    assert_eq!(follow(&mut s, 3 * PERIOD, None), [frozen]);
    s.set("halt_req", 0);
    assert_eq!(
        follow(&mut s, 2 * PERIOD, None),
        [frozen],
        "HALT outlives its request"
    );

    s.set("run", 0);
    reset(&mut s);
    assert_eq!(
        (s.read("state"), s.read("halted"), s.read("parked")),
        (0, 0, 1)
    );
    s.set("run", 1);
    let again = follow(&mut s, 4 * PERIOD, Some(PERIOD));
    assert_eq!(again[..3], [0, 1, 3], "restart from zero");
}
