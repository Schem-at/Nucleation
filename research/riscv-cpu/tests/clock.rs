//! The sequencer: exact timing, and no lever flip at any tick can break a cycle.

use std::sync::LazyLock;
use std::thread;

use riscv_cpu::clock::{sequencer, ClockConfig, LEVELS, RELAUNCH_GT, STALL_SETUP_GT, STROBES};
use riscv_cpu::cpu::CpuConfig;
use riscv_cpu::{drc, BuiltTile, TileSim};

static FAST: LazyLock<BuiltTile> = LazyLock::new(|| sequencer(&ClockConfig::FASTEST).unwrap());
const PERIOD: u32 = ClockConfig::FASTEST.slots() + RELAUNCH_GT;

struct Bench {
    s: TileSim,
    ports: Vec<&'static str>,
    last: Vec<bool>,
    /// (tick, port, new value)
    trace: Vec<(u32, &'static str, bool)>,
}

impl Bench {
    fn new(t: &BuiltTile) -> Self {
        let mut s = TileSim::new(t).unwrap();
        let ports: Vec<&str> = STROBES.into_iter().chain(LEVELS).collect();
        let last = ports.iter().map(|p| s.read(p) == 1).collect();
        Self {
            s,
            ports,
            last,
            trace: Vec::new(),
        }
    }

    fn run(&mut self, gt: u32) {
        for _ in 0..gt {
            self.s.step().unwrap();
            for (i, p) in self.ports.iter().enumerate() {
                let v = self.s.read(p) == 1;
                if v != self.last[i] {
                    self.last[i] = v;
                    self.trace.push((self.s.now(), p, v));
                }
            }
        }
    }

    /// Run until `port` goes high.
    fn until(&mut self, port: &str) {
        let from = self.trace.len();
        for _ in 0..8 * PERIOD {
            self.run(1);
            if self.trace[from..].iter().any(|e| e.1 == port && e.2) {
                return;
            }
        }
        panic!("{port} never came");
    }

    fn level(&self, port: &str) -> bool {
        self.last[self.ports.iter().position(|p| *p == port).unwrap()]
    }

    /// The strobes since the last call, after checking that each was exactly one pulse wide and
    /// that they never overlapped.
    fn take(&mut self) -> Vec<&'static str> {
        let trace = std::mem::take(&mut self.trace);
        let edges: Vec<_> = trace.iter().filter(|e| STROBES.contains(&e.1)).collect();
        for pair in edges.chunks(2) {
            let [up, down] = pair else {
                panic!("strobe still high at the end: {pair:?}")
            };
            assert!(up.2 && !down.2 && up.1 == down.1, "overlap: {pair:?}");
            assert_eq!(down.0 - up.0, 8, "width of {}", up.1);
        }
        edges.iter().filter(|e| e.2).map(|e| e.1).collect()
    }
}

/// Split a sequence of strobes into whole cycles; `None` if it is anything else.
fn cycles(strobes: &[&str], kinds: &[&[&'static str]]) -> Option<Vec<usize>> {
    let mut rest = strobes;
    let mut out = Vec::new();
    while !rest.is_empty() {
        let k = kinds.iter().position(|k| rest.starts_with(k))?;
        rest = &rest[kinds[k].len()..];
        out.push(k);
    }
    Some(out)
}

/// Run `test` for every tick of a cycle, spread over a few threads.
fn every_tick(test: impl Fn(&mut Bench, u32) + Sync) {
    const THREADS: u32 = 6;
    thread::scope(|scope| {
        for k in 0..THREADS {
            let test = &test;
            scope.spawn(move || {
                let mut b = Bench::new(&FAST);
                (k..PERIOD)
                    .step_by(THREADS as usize)
                    .for_each(|t| test(&mut b, t));
            });
        }
    });
}

/// The clocks of the machines that are built.
fn machines() -> [ClockConfig; 5] {
    [
        (64, 64, false),
        (64, 2048, false),
        (2048, 2048, false),
        (512, 256, true),
        (2048, 2048, true),
    ]
    .map(|(imem, dmem, gpu)| CpuConfig::of(imem, dmem, gpu).clock)
}

#[test]
fn passes_the_design_rules() {
    drc(&FAST).assert_clean();
    println!("sequencer {:?} {} blocks", FAST.dims, FAST.blocks.len());
}

#[test]
fn strobes_are_exact() {
    thread::scope(|scope| {
        for cfg in [
            ClockConfig::FASTEST,
            ClockConfig {
                fetch: 130,
                exec: 222,
                mem: 80,
                wb: 50,
                tail: 90,
                pulse: 16,
            },
            ClockConfig {
                fetch: 100,
                exec: 240,
                mem: 180,
                wb: 70,
                tail: 60,
                pulse: 24,
            },
            ClockConfig {
                fetch: 260,
                exec: 40,
                mem: 90,
                wb: 44,
                tail: 200,
                pulse: 12,
            },
            ClockConfig::CORE,
            ClockConfig::WITH_GPU,
        ]
        .into_iter()
        .chain(machines())
        {
            scope.spawn(move || check_timing(cfg));
        }
    });
}

fn check_timing(cfg: ClockConfig) {
    let t = sequencer(&cfg).unwrap();
    drc(&t).assert_clean();
    let (x, y, z) = t.dims;
    assert!(x <= 42 && y <= 16 && z <= 42, "{x} × {y} × {z}");
    let mut b = Bench::new(&t);
    b.run(50);
    assert!(b.trace.is_empty(), "idle machine moved: {:?}", b.trace);
    b.s.set("run", 1);
    let period = cfg.slots() + RELAUNCH_GT;
    b.run(4 * period);
    let edges = |p: &str, up| -> Vec<u32> {
        b.trace
            .iter()
            .filter(|e| e.1 == p && e.2 == up)
            .map(|e| e.0)
            .collect()
    };
    let first = edges("fetch", true)[0];
    for n in 0..3 {
        let fetch = first + n * period;
        let mut at = fetch;
        for (p, gap) in STROBES.into_iter().zip([cfg.exec, cfg.mem, cfg.wb, 0]) {
            assert_eq!(edges(p, true)[n as usize], at, "{cfg:?} {p} of cycle {n}");
            assert_eq!(
                edges(p, false)[n as usize],
                at + cfg.pulse,
                "{cfg:?} end of {p}"
            );
            at += gap;
        }
        let (on, off) = (
            edges("data", true)[n as usize],
            edges("data", false)[n as usize],
        );
        assert!(
            (fetch..fetch + 30).contains(&on) && (at..at + 40).contains(&off),
            "{on} {off}"
        );
    }
}

#[test]
fn run_lever_at_every_tick() {
    every_tick(|b, t| {
        b.s.set("run", 1);
        b.until("fetch");
        b.run(t);
        b.s.set("run", 0);
        b.run(2 * PERIOD);
        let seen = b.take();
        assert!(b.level("parked") && b.s.is_quiet(), "not at rest, t = {t}");
        assert!(
            cycles(&seen, &[&STROBES]).is_some_and(|c| c.len() <= 2),
            "t = {t}: {seen:?}"
        );
        b.run(200);
        assert!(b.take().is_empty(), "moved while stopped, t = {t}");
    });
}

#[test]
fn run_lever_flicker_at_every_tick() {
    every_tick(|b, t| {
        b.s.set("run", 1);
        b.until("fetch");
        b.run(t);
        for gap in [1, 2, 5, 9] {
            b.s.set("run", 0);
            b.run(gap);
            b.s.set("run", 1);
            b.run(gap);
        }
        b.run(PERIOD);
        b.s.set("run", 0);
        b.run(2 * PERIOD);
        let seen = b.take();
        assert!(cycles(&seen, &[&STROBES]).is_some(), "t = {t}: {seen:?}");
        assert!(b.level("parked"), "t = {t}");
    });
}

#[test]
fn stall_at_every_tick() {
    every_tick(|b, t| {
        b.s.set("run", 1);
        b.until("fetch");
        b.run(t);
        b.s.set("stall", 1);
        b.run(2 * PERIOD);
        assert!(b.level("parked"), "stall ignored, t = {t}");
        b.s.set("stall", 0);
        b.run(PERIOD);
        b.s.set("run", 0);
        b.run(2 * PERIOD);
        let seen = b.take();
        assert!(cycles(&seen, &[&STROBES]).is_some(), "t = {t}: {seen:?}");
    });
}

#[test]
fn reset_at_every_tick_is_one_whole_cycle() {
    every_tick(|b, t| {
        b.s.set("run", 1);
        b.until("fetch");
        b.run(t);
        // A tap on the lever, held between 1 and 30 ticks.
        b.s.set("reset", 1);
        b.run(1 + t % 30);
        b.s.set("reset", 0);
        b.run(3 * PERIOD);
        b.s.set("run", 0);
        b.run(2 * PERIOD);
        let seen = b.take();
        let kinds = cycles(&seen, &[&STROBES, &["fetch", "wb"]]);
        let resets = kinds
            .as_ref()
            .map(|k| k.iter().filter(|k| **k == 1).count());
        assert_eq!(resets, Some(1), "t = {t}: {seen:?}");
        assert!(b.level("parked") && !b.level("rst"), "t = {t}");
    });
}

#[test]
fn reset_level_covers_its_writeback() {
    let mut b = Bench::new(&FAST);
    // A stopped machine resets too, and then stays stopped.
    b.s.set("reset", 1);
    b.run(10);
    b.s.set("reset", 0);
    b.run(3 * PERIOD);
    let at = |b: &Bench, p: &str, up| b.trace.iter().find(|e| e.1 == p && e.2 == up).unwrap().0;
    let (on, off) = (at(&b, "rst", true), at(&b, "rst", false));
    let wb = at(&b, "wb", true);
    println!("rst from {} before WB to {} after", wb - on, off - wb);
    assert!(wb - on >= 100 && off - wb >= ClockConfig::FASTEST.tail);
    assert_eq!(b.take(), ["fetch", "wb"]);
    assert!(b.level("parked") && b.s.is_quiet());
}

#[test]
fn halt_freezes_until_reset() {
    let mut b = Bench::new(&FAST);
    b.s.set("run", 1);
    b.until("wb");
    b.s.set("halt_req", 1);
    b.run(2 * PERIOD);
    assert!(b.level("halted") && b.level("parked"));
    // HALT must be up well before the MEM strobe it suppresses.
    let rise = |p: &str| b.trace.iter().rev().find(|e| e.1 == p && e.2).unwrap().0;
    let margin = (rise("exec") + ClockConfig::FASTEST.mem) - rise("halted");
    println!("halted {margin} gt before MEM would come");
    assert!(margin >= 10);
    assert_eq!(b.take(), ["fetch", "exec", "mem", "wb", "fetch", "exec"]);
    assert!(b.s.is_quiet(), "a halted machine has nothing scheduled");
    // Neither RUN nor time gets it going again.
    for v in [0, 1, 0, 1] {
        b.s.set("run", v);
        b.run(PERIOD);
    }
    assert!(b.take().is_empty() && b.level("halted"));
    // Reset clears it although the decoder still asks for the halt.
    b.s.set("reset", 1);
    b.run(20);
    b.s.set("reset", 0);
    b.until("wb");
    b.s.set("halt_req", 0);
    b.run(2 * PERIOD);
    b.s.set("run", 0);
    b.run(2 * PERIOD);
    let seen = b.take();
    assert_eq!(seen[..2], ["fetch", "wb"]);
    assert!(
        cycles(&seen[2..], &[&STROBES]).is_some_and(|c| c.len() >= 2),
        "{seen:?}"
    );
    assert!(!b.level("halted"));
}

#[test]
fn bad_configurations_are_refused() {
    for bad in [
        ClockConfig {
            fetch: ClockConfig::FASTEST.fetch - 2,
            ..ClockConfig::FASTEST
        },
        ClockConfig {
            exec: 41,
            ..ClockConfig::FASTEST
        },
        ClockConfig {
            pulse: 6,
            ..ClockConfig::FASTEST
        },
        ClockConfig {
            pulse: 40,
            ..ClockConfig::FASTEST
        },
    ] {
        assert!(sequencer(&bad).is_err(), "{bad:?}");
    }
}

/// `stall` holds the next instruction back if it comes `STALL_SETUP_GT` before the end of the last
/// slot. A few ticks later is too late.
#[test]
fn stall_is_heard_in_time() {
    thread::scope(|scope| {
        for cfg in [ClockConfig::FASTEST].into_iter().chain(machines()) {
            scope.spawn(move || {
                let held = |setup: u32| {
                    let mut b = Bench::new(&sequencer(&cfg).unwrap());
                    b.s.set("run", 1);
                    // The second cycle, which follows another one.
                    b.run(cfg.period());
                    b.until("mem");
                    b.run(cfg.wb + cfg.tail - setup);
                    b.s.set("stall", 1);
                    b.trace.clear();
                    b.run(cfg.period());
                    !b.trace.iter().any(|e| e.1 == "fetch")
                };
                for setup in (STALL_SETUP_GT..STALL_SETUP_GT + 30).step_by(6) {
                    assert!(held(setup), "stall {setup} gt before the end, {cfg:?}");
                }
                assert!(!held(0), "the setup time could be shorter");
            });
        }
    });
}
