//! Start the oscillator once, or use external clock pulses. Inspect storage
//! before retiring the current instruction in the independent ISA model.
use super::{
    core::*,
    decode::*,
    isa::{self, Ins, Op},
    memory::{self, MEMORY_CLOCK, STORE},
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
    pub mispredictions: usize,
    pub returns: usize,
    pub lamps: u64,
    pub panel: Option<super::panel::Frame>,
    pub shifts: usize,
}

fn read(s: &Sim, (x, y, z): Point) -> bool {
    s.powered(x, y, z).unwrap_or_else(|| s.on(x, y, z))
}
pub(super) fn sample(s: &Sim, bits: &[Point]) -> u64 {
    bits.iter()
        .rev()
        .fold(0, |a, &p| a * 2 + u64::from(read(s, p)))
}
pub(super) fn lit(s: &Sim, (x, y, z): Point) -> bool {
    match s.block(x, y, z) {
        "minecraft:redstone_lamp[lit=true]" => true,
        "minecraft:redstone_lamp[lit=false]" => false,
        state => panic!("expected lamp at ({x},{y},{z}), got {state}"),
    }
}

fn check_storage(s: &Sim, m: &Machine, edge: usize) -> u64 {
    for (j, &want) in m.regs.iter().enumerate() {
        for z in [2, -2] {
            let got = (0..8).rev().fold(0u8, |v, k| {
                v * 2 + read(s, (super::datapath::FILE_X + j as i32 * 3, k * 2, z)) as u8
            });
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
    let image = isa::fetch_words(code)?;
    let rows = decoder();
    let mut s = simulate(&chip.build, 5000)?;
    s.sim.discard_recording();
    let q = &chip.outputs["issue.q"];
    let stores: [[Point; 8]; 8] = std::array::from_fn(|bank| {
        std::array::from_fn(|bit| memory::store_input(bank as i32, bit as i32))
    });
    let address: [Point; 8] = std::array::from_fn(|i| memory::address_output(i as i32));
    let result: [Point; 8] = std::array::from_fn(|bit| {
        (
            super::datapath::WRITE_END,
            2 * bit as i32,
            super::datapath::RETURN_Z,
        )
    });
    let mut m = if chip.outputs.contains_key("square.q") {
        Machine::with_square(super::peripheral::ADDRESS)
    } else {
        Machine::default()
    };
    let mut display = super::panel::Monitor::new(chip);
    let mut expected = [false; WIDTH];
    let mut instructions = 0;
    let mut mispredictions = 0;
    let mut returns = 0;
    let mut issued_pc: Option<u8> = None;
    let start = Instant::now();
    let mut elapsed = Duration::ZERO;

    // A single lever transition starts the on-board oscillator. Check
    // its actual waveform and the extra quiet period following HALT.
    let clock = chip.inputs.get("osc.enable").map(|v| v[0]);
    for edge in 0..=limit {
        if edge > 0 {
            if let Some((x, y, z)) = clock {
                if edge == 1 {
                    s.use_block(x, y, z);
                    s.run_gt(3);
                }
                let (cx, cy, cz) = chip.outputs["osc.clk"][0];
                s.run_gt(1);
                assert_eq!(
                    s.power(cx, cy, cz),
                    if m.halted { 0 } else { 15 },
                    "clock at {edge}"
                );
                s.run_gt(period / 2 - 1);
                assert_eq!(
                    s.power(cx, cy, cz),
                    if m.halted { 0 } else { 15 },
                    "clock high at {edge}"
                );
                s.run_gt(1);
                assert_eq!(s.power(cx, cy, cz), 0, "falling clock at {edge}");
                s.run_gt(period / 2 - 1);
                assert_eq!(s.power(cx, cy, cz), 0, "clock low at {edge}");
            } else {
                for ticks in [period / 2, period - period / 2] {
                    s.use_block(LEVER.0, LEVER.1, LEVER.2);
                    s.run_gt(ticks);
                }
            }
        }
        let get = |p| read(&s, p);
        let val = |p: &[Point]| sample(&s, p);
        let pc = val(&q[..8]) as u8;
        let active = get(q[VALID]);
        let data = val(&chip.inputs["file.data"]);
        // The two result flags now sample the ALU/literal rail. Check
        // both sources and the physical rail even when flags are retained.
        let literal = LITERALS
            .iter()
            .rev()
            .fold(0u64, |v, &x| 2 * v + u64::from(get(q[idx(x)])));
        let enabled = get(q[idx(super::datapath::ALU.mask)]);
        let flags = if enabled {
            assert_eq!(literal, 0, "literal and ALU both driving at {edge}");
            val(&chip.outputs["alu.y"][..8])
        } else {
            literal
        };
        assert_eq!(val(&result), flags, "result before load at {edge}");
        if get(q[UPDATE]) {
            assert!(enabled, "flag update without ALU result at {edge}");
            assert_eq!(data, flags, "flag source at {edge}");
        }
        let a = val(&chip.outputs["file.q0"]);
        let b = val(&chip.outputs["file.q1"]);
        // A side tap next to a repeater can silently lose one bit.
        // Check both endpoints even for instructions that bypass the ALU.
        assert_eq!(val(&chip.inputs["alu.a"][..8]), a, "ALU A at {edge}");
        assert_eq!(val(&chip.inputs["alu.b"][..8]), b, "ALU B at {edge}");
        // Probe the far side of each fork, even on cycles with writes disabled.
        // A short on an isolated bank can otherwise hide until a later store.
        for (bank, pins) in stores.iter().enumerate() {
            assert_eq!(val(pins), a, "store data at bank {bank} on edge {edge}");
        }
        let direct = val(&q[idx(memory::ADDRESS)..idx(memory::ADDRESS) + 8]);
        let indirect = get(q[idx(memory::INDIRECT)]);
        assert!(!indirect || direct == 0, "address conflict at {edge}");
        assert_eq!(
            val(&address),
            if indirect { b } else { direct },
            "address mux at {edge}"
        );
        let word = val(&chip.outputs["program.q"]);

        for j in 0..WIDTH {
            // These two columns are clock tracks through the control strip.
            if ![idx(CLK), idx(MEMORY_CLOCK)].contains(&j) {
                assert_eq!(get(q[j]), expected[j], "registered control {j} at {edge}");
            }
        }
        assert_eq!(val(&chip.inputs["program.addr"]), pc as u64, "PC at {edge}");
        assert_eq!(word, image[pc as usize], "fetched word at {edge}");
        for (k, want) in [(Z, m.z), (C, m.c), (N, m.n), (V, m.v)] {
            assert_eq!(get(q[k]), want, "flag {k} at {edge}");
        }
        let lamps = check_storage(&s, &m, edge);
        display.check(&s, edge);

        // Compare both ends of the long feedback wires. Then predict
        // what this physical decoder should latch on the next edge.
        let hold = get(q[STOP]);
        assert_eq!(
            val(&chip.inputs["inc.addr"]),
            pc as u64 | (u64::from(hold) << 8),
            "counter at {edge}"
        );
        let increment = pc.wrapping_add(u8::from(!hold));
        assert_eq!(
            val(&chip.outputs["inc.q"]),
            increment as u64,
            "increment at {edge}"
        );
        let mut inputs = (0..8).map(|i| increment >> i & 1 != 0).collect::<Vec<_>>();
        inputs.extend(q[FLUSH..NZ].iter().map(|&p| get(p)));
        inputs.extend([flags != 0, get(chip.outputs["alu.y"][8])]);
        inputs.extend((0..8).map(|k| b >> k & 1 != 0));
        inputs.extend([a >= 128, flags >= 128]);
        inputs.extend((0..17).map(|k| word >> k & 1 != 0));
        assert_eq!(inputs.len(), INPUTS);
        for (i, &p) in chip.inputs["decode.addr"].iter().enumerate() {
            assert_eq!(get(p), inputs[i], "decoder input {i} at {edge}");
            let bottom = (p.0, p.1 - super::program::DROP as i32, p.2 - 8);
            assert_eq!(
                get(bottom),
                inputs[i],
                "address after descent {i} at {edge}"
            );
        }
        expected = next_control(&rows, &inputs);
        for (j, &p) in chip.outputs["decode.q"].iter().enumerate() {
            let bottom = (p.0, p.1 - super::program::DROP as i32, p.2 - 3);
            assert_eq!(
                get(bottom),
                expected[j],
                "control before rise {j} at {edge}"
            );
            assert_eq!(get(p), expected[j], "decoder output {j} at {edge}");
        }
        assert_eq!(lit(&s, HALT_LAMP), get(q[STOP]), "HALT lamp at {edge}");
        if clock.is_some() {
            let (x, y, z) = LEVER;
            assert_eq!(
                s.powered(x - 1, y, z + 2),
                Some(get(q[STOP])),
                "clock inhibit at {edge}"
            );
        }
        let write = get(q[idx(WRITE_ENABLE)]);
        let store = get(q[idx(STORE)]);
        if m.halted {
            assert!(get(q[STOP]) && !write && !store);
            assert_eq!(edge - 1, instructions + mispredictions + returns);
            if clock.is_some() {
                assert!(s.sim.is_quiescent(), "oscillator still active after HALT");
            }
            return Ok(Report {
                edges: edge - 1,
                instructions,
                mispredictions,
                returns,
                lamps,
                shifts: display.shifts(),
                panel: display.frame(&s),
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
            // Independently check the speculative PC and the reason for
            // each discarded fetch, including targets equal to PC + 1.
            let prediction = match op.op {
                Op::Jmp | Op::Call | Op::Jnc | Op::Jnz => op.b,
                Op::Ret => 0,
                _ => address.wrapping_add(1),
            };
            let miss = match op.op {
                Op::Jz | Op::Jnz => m.z,
                Op::Jc | Op::Jnc => m.c,
                Op::Jn => m.n,
                Op::Jv => m.v,
                _ => false,
            };
            assert_eq!(pc, prediction, "speculative PC at {edge}");
            assert_eq!(get(q[FLUSH]), miss || op.op == Op::Ret, "flush at {edge}");
            mispredictions += usize::from(miss);
            returns += usize::from(op.op == Op::Ret);
            let rhs = match op.op {
                Op::Ret => 15,
                Op::Jmp | Op::Call | Op::Jnc | Op::Jnz => 0,
                _ => op.b as usize & 15,
            };
            assert_eq!(a, m.regs[op.a as usize] as u64, "operand A at {edge}");
            assert_eq!(b, m.regs[rhs] as u64, "operand B at {edge}");
            assert_eq!(store, matches!(op.op, Op::St | Op::Str), "store at {edge}");
            let writes = matches!(
                op.op,
                Op::Ldi | Op::Mov | Op::Add | Op::Sub | Op::Xor | Op::Ld | Op::Ldr | Op::Call
            );
            assert_eq!(write, writes, "write enable at {edge}");
            display.issue(op, &m);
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
