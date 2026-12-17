//! Check the placed CPU in the tick engine. Drive only external levers.
use crate::{
    isa::{Op, Rom},
    reference::State,
};
use nucleation_hdl::{
    verify::{simulate, Sim},
    BusRun, Compiled, Value,
};

type Point = (i32, i32, i32);

fn check(sim: &Sim, point: Point, want: bool, name: &str, edge: usize) -> Result<(), String> {
    let (x, y, z) = point;
    let power = sim.power(x, y, z);
    if power < 0 || (power > 0) != want {
        return Err(format!(
            "edge {edge} {name} at {point:?}: expected {want}, power {power}"
        ));
    }
    Ok(())
}

pub fn run(
    c: &Compiled,
    runs: &[BusRun],
    width: usize,
    rom: &Rom,
    period: u64,
    limit: usize,
) -> Result<Vec<u16>, String> {
    let mut sim = simulate(&c.build, 30_000)?;
    sim.sim.discard_recording();
    for (i, &(_, (x, y, z))) in c.levers.iter().enumerate() {
        if rom[i / 8] & (1 << (i % 8)) != 0 {
            sim.use_block(x, y, z);
        }
    }
    if !sim.settle(30_000) {
        return Err("ROM did not settle before the first pulse".into());
    }
    let (cx, cy, cz) = c.clock.as_ref().unwrap().lever;
    let buses = ["read_a", "read_b", "wb"].map(|bus| {
        (0..width)
            .map(|i| {
                let name = format!("{bus}[{i}]");
                let id = c.comp.vid(&name, 1);
                (name, c.probes[&id])
            })
            .collect::<Vec<_>>()
    });
    let mut seen = vec![false; 3 * width];
    for run in runs {
        let name = &buses[run.bus][run.bit].0;
        if c.comp.vid(name, 1) != run.signal
            || std::mem::replace(&mut seen[width * run.bus + run.bit], true)
        {
            return Err(format!("unexpected bus run {run:?}"));
        }
    }
    assert_eq!(c.outputs.len(), width + 5);
    assert_eq!(c.latches.len(), width * 4 + 3);
    let mut state = State::default();
    let mut emitted = Vec::new();
    let mut stopped = false;
    let initial = sim.sim.tick_count();
    for edge in 0..=limit {
        let step = state.step(width, rom);
        // A register holding its old value can hide a bad write enable.
        // Inspect the fetched byte and decoded control signals directly.
        let control = |net: &str, want| {
            let point = c.probes[&c.comp.vid(net, 1)];
            check(&sim, point, want, net, edge)
        };
        let instruction = rom[usize::from(state.pc)];
        for bit in 0..8 {
            control(&format!("ir{bit}"), instruction & (1 << bit) != 0)?;
        }
        for r in 0..4 {
            let selected = ((instruction >> 3) & 3) == r;
            control(
                &format!("we{r}"),
                selected && instruction >> 5 <= Op::Xor as u8,
            )?;
        }
        control("jump", step.op == Op::Jnz && step.read_a != 0)?;
        let q = state.packed(width);
        let d = step.next.packed(width);
        for (i, ff) in c.latches.iter().enumerate() {
            check(&sim, ff.q_port, q & (1 << i) != 0, &ff.q, edge)?;
            check(&sim, ff.d_port, d & (1 << i) != 0, &ff.d, edge)?;
        }
        let words = [step.read_a, step.read_b, step.wb];
        for run in runs {
            let want = words[run.bus] & (1 << run.bit) != 0;
            check(&sim, run.start, want, &run.signal, edge)?;
            check(&sim, run.finish, want, &run.signal, edge)?;
        }
        for (bus, value) in buses.iter().zip(words) {
            for (i, (name, point)) in bus.iter().enumerate() {
                check(&sim, *point, value & (1 << i) != 0, name, edge)?;
            }
        }
        let expected = u32::from(step.read_a)
            | (u32::from(state.pc) << width)
            | (u32::from(step.op == Op::Out) << (width + 3))
            | (u32::from(step.op == Op::Halt) << (width + 4));
        let mut observed = 0u32;
        for (i, (name, val)) in c.outputs.iter().enumerate() {
            let Value::Vid(id) = val else {
                return Err(format!("expected a live signal for {name}"));
            };
            let point = c.probes[id];
            let want = expected & (1 << i) != 0;
            check(&sim, point, want, name, edge)?;
            let lamp = sim.block(0, point.1, point.2);
            let lit = match lamp {
                "minecraft:redstone_lamp[lit=true]" => true,
                "minecraft:redstone_lamp[lit=false]" => false,
                _ => return Err(format!("missing panel lamp for {name}, found {lamp}")),
            };
            if lit != want {
                return Err(format!(
                    "edge {edge} {name}: expected {want}, lamp lit={lit}"
                ));
            }
            observed |= u32::from(lit) << i;
        }
        if stopped {
            let ticks = sim.sim.tick_count() - initial;
            if u128::from(ticks) != edge as u128 * u128::from(period) {
                return Err("simulation stopped early".into());
            }
            println!(
                "HALT held. {edge} cycles, {ticks} gt, outputs {emitted:?}, final registers {:?}",
                state.regs
            );
            return Ok(emitted);
        }
        if edge == limit {
            break;
        }
        if observed & (1 << (width + 3)) != 0 {
            emitted.push((observed & ((1 << width) - 1)) as u16);
        }
        println!(
            "{edge:3} PC={} {:?} {:?} A={} B={} WB={}",
            state.pc, step.op, state.regs, step.read_a, step.read_b, step.wb
        );
        stopped = step.op == Op::Halt;
        sim.use_block(cx, cy, cz);
        sim.run_gt(period / 2);
        sim.use_block(cx, cy, cz);
        sim.run_gt(period - period / 2);
        state = step.next;
    }
    Err(format!("no confirmed HALT within {limit} cycles"))
}
