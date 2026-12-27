use astra_regfile::*;
use mc_tick::Simulation as TickEngine;
use mc_tick_jit::{NativeTickGraph as JitSim, TickGraph};
use std::collections::BTreeMap;

struct Rig {
    t: BuiltTile,
    sim: TickEngine,
    jit: JitSim,
    driven: BTreeMap<String, u32>,
    time: u32,
}

impl Rig {
    fn new(t: BuiltTile) -> Self {
        let mut sim = t.simulation();
        sim.set_compiled_tick_suppressed(true);
        let graph = TickGraph::compile(&sim).unwrap();
        eprintln!(
            "{}: {} gates, {} nodes",
            t.name,
            graph.total_gate_count(),
            graph.node_count()
        );
        let jit = JitSim::compile(graph, usize::MAX).unwrap();
        assert_eq!(jit.jit_node_count(), jit.node_count());
        assert!(jit.code_bytes() > 0);
        Self {
            t,
            sim,
            jit,
            driven: BTreeMap::new(),
            time: 0,
        }
    }
    fn set(&mut self, name: &str, value: u32) {
        let change = self.driven.insert(name.into(), value).unwrap_or(0) ^ value;
        for (b, &p) in self.t.inputs[name].iter().enumerate() {
            if change >> b & 1 == 1 {
                self.sim.use_block(pos(p));
                self.jit.use_block(pos(p)).unwrap();
            }
        }
    }
    fn tick(&mut self) {
        assert_eq!(self.sim.step(), mc_tick::StopReason::Completed);
        self.jit.step();
        self.time += 1;
    }
    fn read(&self, name: &str) -> u32 {
        let mut word = 0;
        for (b, &p) in self.t.outputs[name].iter().enumerate() {
            let state = self
                .sim
                .registry()
                .descriptor(self.sim.world().get(pos(p)))
                .unwrap();
            assert!(state.starts_with("minecraft:repeater"));
            let level = if state.contains("powered=true") {
                15
            } else {
                0
            };
            assert_eq!(
                self.jit.read_pos(pos(p)),
                Some(level),
                "{} gt {name}[{b}] {p:?}",
                self.time
            );
            if level == 15 {
                word |= 1 << b;
            }
        }
        word
    }
    fn check(&self, names: [&str; 2], want: [u32; 2]) {
        let got = names.map(|name| self.read(name));
        assert_eq!(
            got, want,
            "{} gt {names:?} got {got:08x?} expected {want:08x?} inputs {:?}",
            self.time, self.driven
        );
    }
    fn rf_wait(&mut self, n: u32, want: [u32; 2]) {
        for _ in 0..n {
            self.tick();
            self.check(["rs1_data", "rs2_data"], want);
        }
    }
    fn select(&mut self, regs: &[u32; 32], a: usize, b: usize) {
        let old = ["rs1_data", "rs2_data"].map(|name| self.read(name));
        self.set("rs1_addr", a as u32);
        self.set("rs2_addr", b as u32);
        self.rf_wait(RF_READ_GT - 1, old);
        self.rf_wait(1, [regs[a], regs[b]]);
    }
    fn write(&mut self, regs: &mut [u32; 32], rd: usize, data: u32, en: bool, reset: bool) {
        let a = self.driven["rs1_addr"] as usize;
        let b = self.driven["rs2_addr"] as usize;
        let old = [regs[a], regs[b]];
        self.set("rd_addr", rd as u32);
        self.set("rd_data", data);
        self.set("rd_we", en as u32);
        self.set("reset", reset as u32);
        self.rf_wait(RF_SETUP_GT, old);
        self.set("clk", 1);
        self.rf_wait(CLOCK_HIGH_GT, old);
        self.set("clk", 0);
        self.rf_wait(RF_CLOCK_TO_READ_GT - CLOCK_HIGH_GT - 1, old);
        if reset {
            regs.fill(0);
        } else if en && rd != 0 {
            regs[rd] = data;
        }
        self.rf_wait(1, [regs[a], regs[b]]);
    }
}

#[test]
fn regfile_mc_tick_and_native() {
    let mut r = Rig::new(build_regfile_32x32());
    let mut regs = [0u32; 32];
    r.select(&regs, 0, 0);
    r.write(&mut regs, 0, u32::MAX, true, false);
    for i in 1..32 {
        r.select(&regs, i, i - 1);
        r.write(
            &mut regs,
            i,
            if i == 1 {
                u32::MAX
            } else {
                (i as u32).wrapping_mul(0x9e37_79b9)
            },
            true,
            false,
        );
    }
    // Attempt x0 again with all other rows live, then exercise the
    // complete Cartesian product of the two read addresses.
    r.select(&regs, 0, 31);
    r.write(&mut regs, 0, u32::MAX, true, false);
    for offset in 0..32 {
        for i in 0..32 {
            r.select(&regs, i, (i + offset) % 32);
        }
    }
    // Change both addresses and write simultaneously, with no quiet
    // ticks between cycles. Toggle bit 4 to test lines sharing an OR tap.
    for n in 0..64 {
        let dst = (n / 2 % 16) + 16 * (n % 2);
        let peer = dst ^ 16;
        let old = ["rs1_data", "rs2_data"].map(|name| r.read(name));
        let data = !regs[dst];
        r.set("rs1_addr", dst as u32);
        r.set("rs2_addr", peer as u32);
        r.set("rd_addr", dst as u32);
        r.set("rd_data", data);
        r.set("rd_we", 1);
        for gt in 1..=RF_PERIOD_GT {
            if gt == RF_SETUP_GT + 1 {
                r.set("clk", 1);
            }
            if gt == RF_SETUP_GT + CLOCK_HIGH_GT + 1 {
                r.set("clk", 0);
            }
            if gt == RF_SETUP_GT + RF_CLOCK_TO_READ_GT && dst != 0 {
                regs[dst] = data;
            }
            r.tick();
            let want = if gt < RF_READ_GT {
                old
            } else {
                [regs[dst], regs[peer]]
            };
            r.check(["rs1_data", "rs2_data"], want);
        }
    }
    r.select(&regs, 5, 5);
    let start = r.time;
    for _ in 0..10 {
        let next = (!r.read("rs1_data"))
            .rotate_left(7)
            .wrapping_add(0x4bbe_c311);
        r.write(&mut regs, 5, next, true, false);
    }
    assert_eq!(r.time - start, 10 * RF_PERIOD_GT);
    r.write(&mut regs, 5, 0, false, false);
    for i in 0..32 {
        r.select(&regs, i, (i + 7) % 32);
    }
    // Force both polarities through every physical cell in both banks.
    for data in [0, u32::MAX] {
        for i in 1..32 {
            r.select(&regs, i, i);
            r.write(&mut regs, i, data, true, false);
        }
    }
    r.write(&mut regs, 1, u32::MAX, false, true);
    for i in 0..32 {
        r.select(&regs, i, 31 - i);
    }
    // Repeatedly change the enables and reset at the cycle boundary,
    // including the nearest and farthest taps of every control rail.
    for i in [1, 16, 5, 20, 10, 24, 15, 31] {
        r.select(&regs, i, i);
        r.write(&mut regs, i, 0, true, false);
        r.write(&mut regs, i, u32::MAX, false, false);
        r.write(&mut regs, i, u32::MAX, true, false);
        r.write(&mut regs, i, u32::MAX, false, true);
        r.write(&mut regs, i, u32::MAX, true, false);
    }
}

#[test]
fn pc_mc_tick_and_native() {
    let mut r = Rig::new(build_pc_unit_32());
    let mut pc = 0u32;
    let names = ["pc", "pc_plus4"];
    let mut previous_sum = 4;
    let mut cycle = |target: u32, src: bool, we: bool, reset: bool| {
        // Stage the next inputs before the previous sum reaches the pin.
        // Neither output may change when just the controls change.
        r.set("next_pc", target);
        r.set("pc_src", src as u32);
        r.set("pc_we", we as u32);
        r.set("reset", reset as u32);
        let next = if reset {
            0
        } else if !we {
            pc
        } else if src {
            target
        } else {
            pc.wrapping_add(4)
        };
        for gt in 1..=PC_SETUP_GT {
            r.tick();
            if gt == PC_SETUP_GT {
                previous_sum = pc.wrapping_add(4);
            }
            r.check(names, [pc, previous_sum]);
        }
        r.set("clk", 1);
        for gt in 1..=PC_HOLD_GT {
            if gt == CLOCK_HIGH_GT + 1 {
                r.set("clk", 0);
            }
            r.tick();
            r.check(names, [if gt < PC_Q_GT { pc } else { next }, previous_sum]);
        }
        pc = next;
    };
    cycle(u32::MAX, true, false, true);
    for _ in 0..20 {
        cycle(u32::MAX, false, true, false);
    }
    for target in [
        0x9876_5432,
        0xdead_beef,
        0xffff_fffc,
        0xffff_ffff,
        0xaaaaaaaa,
        0x55555555,
    ] {
        cycle(target, true, true, false);
        cycle(!target, true, false, false);
        cycle(!target, false, true, false);
    }
    for len in 2..32 {
        let target = (1u32 << len) - 1;
        cycle(target, true, true, false);
        cycle(0, false, true, false);
    }
    // Only one low bit can kill this carry. Exercise each injection
    // including those immediately after the vertical repeaters.
    for bit in 2..32 {
        cycle(!(1u32 << bit), true, true, false);
    }
    let mut v = 0xe716_4571u32;
    for _ in 0..128 {
        v = v.wrapping_mul(1664525).wrapping_add(1013904223);
        cycle(v, true, true, false);
    }
    // Exercise the short period with all controls changing.
    for i in 0..128 {
        v = v.wrapping_mul(1664525).wrapping_add(1013904223);
        cycle(v, v & 1 != 0, v & 2 != 0, i % 13 == 0);
    }
    cycle(u32::MAX, true, false, true);
    cycle(0, false, true, false);
    cycle(u32::MAX, true, true, true);
    // Drain the final sum, including the tick before its arrival.
    for gt in 1..=PC_SETUP_GT {
        r.tick();
        r.check(
            names,
            [
                pc,
                if gt == PC_SETUP_GT {
                    pc.wrapping_add(4)
                } else {
                    previous_sum
                },
            ],
        );
    }
}
