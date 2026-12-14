//! The only input after loading is the clock lever. Inspect physical storage
//! before retiring the current instruction in the independent ISA model.
use super::{
    core::*,
    decode::*,
    isa::{self, Ins, Op},
    memory::{self, STORE},
    program::HALT_LAMP,
};
use crate::isa::Machine;
use nucleation_hdl::{
    hardware::Point,
    verify::{simulate, Sim},
    Tile,
};

use std::time::{Duration, Instant};

pub struct Report {
    pub edges: usize,
    pub elapsed: Duration,
    pub instructions: usize,
    pub lamps: u64,
}

fn read(s: &Sim, (x, y, z): Point) -> bool {
    s.powered(x, y, z).unwrap_or_else(|| s.on(x, y, z))
}
fn sample(s: &Sim, bits: &[Point]) -> u64 {
    bits.iter()
        .rev()
        .fold(0, |a, &p| a * 2 + u64::from(read(s, p)))
}
fn lit(s: &Sim, (x, y, z): Point) -> bool {
    match s.block(x, y, z) {
        "minecraft:redstone_lamp[lit=true]" => true,
        "minecraft:redstone_lamp[lit=false]" => false,
        state => panic!("expected lamp at ({x},{y},{z}), got {state}"),
    }
}

fn check_storage(s: &Sim, m: &Machine, edge: usize) -> u64 {
    for (j, &want) in m.regs.iter().enumerate() {
        for z in [2, -2] {
            let got = (0..8)
                .rev()
                .fold(0u8, |v, k| v * 2 + read(s, (j as i32 * 4, k * 2, z)) as u8);
            assert_eq!(got, want, "R{j} copy {z} at {edge}");
        }
    }
    for addr in 0..=255u8 {
        let got = (0..8)
            .rev()
            .fold(0u8, |v, k| v * 2 + read(s, memory::storage(addr, k)) as u8);
        assert_eq!(got, m.mem[addr as usize], "RAM[{addr}] at {edge}");
    }
    let mut lamps = 0;
    for col in 0..8 {
        for bit in (0..8).rev() {
            lamps = lamps * 2 + u64::from(lit(s, memory::lamp(col, bit)));
        }
    }
    let want = u64::from_be_bytes(m.mem[240..248].try_into().unwrap());
    assert_eq!(lamps, want, "display at {edge}");
    lamps
}

fn next_control(rows: &[Product], inputs: &[bool]) -> [bool; WIDTH] {
    let mut out = [false; WIDTH];
    for (pat, value) in rows {
        if pat
            .iter()
            .zip(inputs)
            .all(|(v, &b)| v.is_none() || *v == Some(b))
        {
            for (t, &x) in out.iter_mut().zip(value) {
                *t |= x;
            }
        }
    }
    out
}

pub fn verify(chip: &Tile, code: &[Ins], period: u64, limit: usize) -> Result<Report, String> {
    let image = isa::image(code)?;
    let rows = decoder();
    let mut s = simulate(&chip.build, 5000)?;
    s.sim.discard_recording();
    let q = &chip.outputs["issue.q"];
    let mut m = Machine::default();
    let mut expected = [false; WIDTH];
    let mut instructions = 0;
    let mut issued_pc = None;
    let start = Instant::now();
    let mut elapsed = Duration::ZERO;

    // One extra clock after HALT must preserve the machine state.
    for edge in 0..=limit {
        if edge > 0 {
            for ticks in [period / 2, period - period / 2] {
                s.use_block(LEVER.0, LEVER.1, LEVER.2);
                s.run_gt(ticks);
            }
        }
        let get = |p| read(&s, p);
        let val = |p: &[Point]| sample(&s, p);
        let pc = val(&q[..8]) as u8;
        let active = get(q[VALID]);
        let data = val(&chip.inputs["file.data"]);
        let a = val(&chip.outputs["file.q0"]);
        let b = val(&chip.outputs["file.q1"]);
        let word = val(&chip.outputs["program.q"]);

        for j in 0..WIDTH {
            // These two columns are clock tracks through the control strip.
            if ![idx(CLK), idx(RAMCLK)].contains(&j) {
                assert_eq!(get(q[j]), expected[j], "registered control {j} at {edge}");
            }
        }
        assert_eq!(val(&chip.inputs["program.addr"]), pc as u64, "PC at {edge}");
        assert_eq!(word, image[pc as usize], "fetched word at {edge}");
        for (k, want) in [(Z, m.z), (C, m.c), (N, m.n), (V, m.v)] {
            assert_eq!(get(q[k]), want, "flag {k} at {edge}");
        }
        let lamps = check_storage(&s, &m, edge);

        // Compare both ends of the long feedback wires. Then predict
        // what this physical decoder should latch on the next edge.
        let mut inputs = q[..NZ].iter().map(|&p| get(p)).collect::<Vec<_>>();
        inputs.extend([data != 0, get(chip.outputs["alu.y"][8])]);
        inputs.extend((0..8).map(|k| b >> k & 1 != 0));
        inputs.extend([a >= 128, data >= 128]);
        inputs.extend((0..17).map(|k| word >> k & 1 != 0));
        assert_eq!(inputs.len(), INPUTS);
        for (i, &p) in chip.inputs["decode.addr"].iter().enumerate() {
            assert_eq!(get(p), inputs[i], "decoder input {i} at {edge}");
        }
        expected = next_control(&rows, &inputs);
        for (j, &p) in chip.outputs["decode.q"].iter().enumerate() {
            assert_eq!(get(p), expected[j], "decoder output {j} at {edge}");
        }
        assert_eq!(lit(&s, HALT_LAMP), get(q[STOP]), "HALT lamp at {edge}");
        let write = get(q[idx(WRITE_ENABLE)]);
        let store = get(q[idx(STORE)]);
        if m.halted {
            assert!(get(q[STOP]) && !write && !store);
            return Ok(Report {
                edges: edge - 1,
                instructions,
                lamps,
                elapsed,
            });
        }

        assert_eq!(active, issued_pc.is_some(), "execute valid at {edge}");
        if let Some(address) = issued_pc {
            assert_eq!(address, m.pc, "executing at {edge}");
            let op = code.get(address as usize).copied().unwrap_or(Ins {
                op: Op::Halt,
                a: 0,
                b: 0,
            });
            let rhs = if op.op == Op::Ret {
                15
            } else {
                op.b as usize & 15
            };
            assert_eq!(a, m.regs[op.a as usize] as u64, "operand A at {edge}");
            assert_eq!(b, m.regs[rhs] as u64, "operand B at {edge}");
            assert_eq!(store, matches!(op.op, Op::St | Op::Str), "store at {edge}");
            let writes = matches!(
                op.op,
                Op::Ldi
                    | Op::Mov
                    | Op::Sqr
                    | Op::Add
                    | Op::Sub
                    | Op::Xor
                    | Op::Ld
                    | Op::Ldr
                    | Op::Call
            );
            assert_eq!(write, writes, "write enable at {edge}");
            m.step(code);
            instructions += 1;
            if write {
                let dest = if op.op == Op::Call { 15 } else { op.a as usize };
                assert_eq!(
                    val(&chip.inputs["file.write_addr"]),
                    dest as u64,
                    "destination at {edge}"
                );
                assert_eq!(data, m.regs[dest] as u64, "writeback at {edge}");
            }
        } else {
            assert!(!write && !store, "write during fill or flush at {edge}");
        }
        assert_eq!(m.halted, get(q[STOP]), "HALT at {edge}");
        if m.halted {
            elapsed = start.elapsed();
        } else if edge > 0 && edge % 1000 == 0 {
            eprintln!("{edge} clocks, {instructions} instructions, display {lamps:016x}");
        }
        issued_pc = (!get(q[FLUSH])).then_some(pc);
    }
    Err(format!(
        "edge limit {limit} reached before a verified HALT and hold"
    ))
}
