//! Synthesize a horizontal control word and the feedback logic that issues it.
//! Columns 0..20 are local controller state. Higher columns line up with
//! the functional units. Two unprogrammed columns carry the memory clocks.
//! Wildcards let the same physical row serve all irrelevant flag values.
use super::{
    super::isa::{Ins, Op::*},
    core::*,
    wire::*,
};
use nucleation_hdl::{
    pla::{repeater, DUST},
    ControlRom, RegisterStrip,
};

// The 4-block spacing matches both the ROM outputs and register strip.
pub const ORIGIN: i32 = -88;
const HEIGHT: i32 = BASE - 8;
pub const LEVER: (i32, i32, i32) = (48, -51, 93);
pub const fn idx(x: i32) -> usize {
    ((x - ORIGIN) / 4) as usize
}
pub const WIDTH: usize = idx(IMM + 28) + 1;

// The first 20 outputs also feed the next control decision.
const FETCH: usize = 0;
const FLUSH: usize = 6;
pub const STOP: usize = 7;
const ALT: usize = 8;
const RET: usize = 19;
pub const ZERO: usize = 14;
pub const CARRY: usize = 15;
const FLAGS: usize = 16;
const NEG: usize = 17;
const ADDER: usize = 18;
pub const FEEDBACK: usize = 20;
pub const VALID: usize = 20;
pub const HALT_LAMP: (i32, i32, i32) = (ORIGIN + 4 * STOP as i32 - 2, BASE, FRONT);

// External feedback starts where the registered columns end.
const NZ: usize = FEEDBACK;
const WIDE: usize = 21;
const LINK: usize = 22;
const INPUTS: usize = 28;
pub type Product = (Vec<Option<bool>>, Vec<bool>);
fn blank() -> Product {
    (vec![None; INPUTS], vec![false; WIDTH])
}
fn word(d: &mut [bool], start: usize, value: u8, width: usize) {
    for i in 0..width {
        d[start + i] = (value >> i) & 1 != 0;
    }
}
// The arithmetic decision of the current instruction is forwarded to
// a conditional transfer being fetched. Also capture it for later use.
fn flag(flag: usize, want: bool) -> Vec<Vec<(usize, bool)>> {
    let mut cases = vec![vec![(FLAGS, false), (flag, want)]];
    if flag == ZERO {
        cases.push(vec![(FLAGS, true), (NZ, !want)]);
    } else {
        for sub in [false, true] {
            cases.push(vec![(ADDER, true), (NEG, sub), (WIDE, want ^ sub)]);
        }
        if !want {
            cases.push(vec![(FLAGS, true), (ADDER, false)]);
        }
    }
    cases
}
pub fn terms(rom: &[Ins]) -> WiringResult<Vec<Product>> {
    if rom.is_empty() || rom.len() > 64 {
        return Err(err("control store requires 1..=64 words"));
    }
    let mut rows = vec![];
    for (pc, &Ins { op, a, b }) in rom.iter().enumerate() {
        let (mut cond, mut data) = blank();
        for (i, pin) in cond[FETCH..FETCH + 6].iter_mut().enumerate() {
            *pin = Some(pc >> i & 1 != 0);
        }
        cond[FLUSH] = Some(false);
        cond[STOP] = Some(false);
        let pred = match op {
            Call | Jmp => true,
            Jc | Jnc | Jnz | Jz => usize::from(b) < pc,
            _ => false,
        };
        let branch = matches!(op, Jc | Jnc | Jnz | Jz);
        let fall = pc as u8 + 1;
        let next = if pred { b } else { fall };
        if (branch || matches!(op, Call | Jmp)) && b as usize >= rom.len()
            || (fall >= rom.len() as u8 && !matches!(op, Ret | Halt | Jmp))
        {
            return Err(err(format!("out of range transfer at {pc}")));
        }
        word(&mut data, FETCH, next, 6);
        data[VALID] = true;
        data[STOP] = op == Halt;
        data[RET] = op == Ret;
        data[FLUSH] = op == Ret;
        if branch {
            word(&mut data, ALT, if pred { fall } else { b }, 6);
            let which = if matches!(op, Jz | Jnz) { ZERO } else { CARRY };
            let want = matches!(op, Jz | Jc) ^ pred;
            for c in flag(which, want) {
                let mut when = cond.clone();
                for (j, v) in c {
                    when[j] = Some(v);
                }
                let mut issue = vec![false; WIDTH];
                issue[FLUSH] = true;
                rows.push((when, issue));
            }
        }
        let adder = matches!(op, Add | Sub | Cmp);
        let arithmetic = adder || matches!(op, Xor | Sqr);
        let write = matches!(op, Ldi | Mov | Add | Sub | Xor | Sqr | Ld | Call);
        let first = if arithmetic || op == St { a } else { 0 };
        let second = if op == Ret {
            15
        } else if adder || matches!(op, Mov | Xor) {
            b
        } else {
            0
        };
        let target = if op == Call { 15 } else { a };
        data[FLAGS] = arithmetic;
        data[ADDER] = adder;
        data[NEG] = matches!(op, Sub | Cmp);
        data[idx(SUB)] = data[NEG];
        data[idx(COPY)] = op == Mov;
        data[idx(LOGIC)] = matches!(op, Mov | Xor);
        data[idx(MASK)] = adder || matches!(op, Mov | Xor);
        data[idx(SQUARE)] = op == Sqr;
        for bit in 0..4 {
            data[idx(DESTINATION - 4 * bit)] = target >> bit & 1 != 0;
            data[idx(READ_A - 4 * bit)] = first >> bit & 1 != 0;
            data[idx(READ_B + 4 * bit)] = second >> bit & 1 != 0;
        }
        data[idx(WRITE_ENABLE)] = write;
        match op {
            Ldi | Call => word(&mut data, idx(IMM), if op == Call { fall } else { b }, 8),
            Ld if b <= 1 => data[idx(RAMCLK + 40 + 8 * b as i32)] = true,
            St if b <= 1 => data[idx(RAMCLK + 36 + 8 * b as i32)] = true,
            St if (240..248).contains(&b) => data[idx(RAMCLK + 4 + 4 * (b as i32 - 240))] = true,
            Add | Sub | Cmp | Mov | Jc | Jnc | Jnz | Jz | Jmp | Sqr | Xor | Ret | Halt => {}
            _ => return Err(err(format!("unsupported instruction {pc}: {op:?}"))),
        }
        // Keep the speculative fetch address stable at HALT even
        // when the external clock continues to run.
        if op == Halt {
            let mut hold = cond.clone();
            hold[STOP] = Some(true);
            for (i, pin) in hold[FETCH..FETCH + 6].iter_mut().enumerate() {
                *pin = Some(next >> i & 1 != 0);
            }
            rows.push((hold, data.clone()));
        }
        rows.push((cond, data));
    }
    for f in [ZERO, CARRY] {
        for v in flag(f, true) {
            let (mut test, mut out) = blank();
            for (i, b) in v {
                test[i] = Some(b);
            }
            out[f] = true;
            rows.push((test, out));
        }
    }
    // Discard the speculative word. Select either the saved alternative
    // or the second operand, which for a return addresses register 15.
    for bit in 0..6 {
        for ret in [false, true] {
            let (mut test, mut out) = blank();
            test[FLUSH] = Some(true);
            test[RET] = Some(ret);
            test[(if ret { LINK } else { ALT }) + bit] = Some(true);
            out[bit] = true;
            rows.push((test, out));
        }
    }
    // Flag and return paths arrive after the register reads and ALU.
    // Place their terms closest to the output. Break ties by giving the
    // widest masks the shortest columns.
    rows.sort_by_key(|(cond, data)| {
        (
            !cond[NZ..].iter().any(Option::is_some),
            std::cmp::Reverse(data.iter().rposition(|&v| v)),
        )
    });
    Ok(rows)
}
impl Board {
    pub fn control(&mut self, design: Vec<Product>) -> WiringResult {
        // Only fetch, flush and stop qualify the wide instruction rows.
        // The remaining conditions each drive a single output, so we can
        // tuck their inputs underneath the word. Reverse the return pins
        // to preserve the order of the six taps from read port B.
        let columns: Vec<_> = (0..INPUTS)
            .map(|i| match i {
                0..ALT => -(i as i32 + 1),
                ALT..LINK => i as i32,
                _ => (INPUTS - 1 - i) as i32,
            })
            .collect();
        let fixed = design
            .iter()
            .take_while(|(p, _)| p[NZ..].iter().any(Option::is_some))
            .count();
        let bits = ControlRom::patterns(INPUTS, design)?
            .folded(5, &columns, fixed)?
            .tile()?;
        let store = RegisterStrip::new(WIDTH)
            .center_clock(true)
            .build()?
            .tile()?;
        let z = FRONT + 10;
        self.0.place("rom", &bits, (ORIGIN, BASE, z))?;
        self.0.place("issue", &store, (ORIGIN, BASE, FRONT + 4))?;
        for i in 0..WIDTH {
            let x = ORIGIN + 4 * i as i32;
            self.path(
                "instruction",
                &[(x, BASE, z), (x, BASE, FRONT + 4)],
                false,
                true,
            )?;
        }
        for i in 0..FEEDBACK as i32 {
            let x = ORIGIN + 4 * i;
            // A short U-turn feeds the input directly below this output.
            if i >= ALT as i32 {
                self.path(
                    "feedback",
                    &[
                        (x, BASE, FRONT),
                        (x, BASE, FRONT - 2),
                        (x, BASE - 4, FRONT - 6),
                        (x, BASE - 4, FRONT - 9),
                        (x - 2, BASE - 4, FRONT - 9),
                        (x - 2, BASE - 4, FRONT - 5),
                        (x - 2, HEIGHT, FRONT - 1),
                        (x - 2, HEIGHT, FRONT + 2),
                        (x, HEIGHT, FRONT + 2),
                        (x, HEIGHT, z),
                    ],
                    true,
                    true,
                )?;
                continue;
            }
            let to = self.0.inputs["rom.addr"][i as usize].0;
            let bend = FRONT - 14 - 3 * i;
            self.path(
                "feedback",
                &[
                    (x, BASE, FRONT),
                    (x, BASE, FRONT - 2),
                    (x, HEIGHT, FRONT - 10),
                    (x, HEIGHT, bend),
                    (to, HEIGHT, bend),
                    (to, HEIGHT, z),
                ],
                true,
                true,
            )?;
        }
        let lamp = HALT_LAMP;
        self.rep((lamp.0 + 1, BASE, FRONT), "east")?;
        self.put(lamp, "minecraft:redstone_lamp[lit=false]")?;
        self.clock()?;
        Ok(())
    }
    // The two memories capture on the first pulse. Delay the control
    // register until both memory write windows have closed.
    fn clock(&mut self) -> WiringResult {
        self.input("clk", LEVER)?;
        self.on((48, -51, 92), DUST)?;
        for (x, step) in [(CLK, 1), (RAMCLK, -1)] {
            self.path("clk", &[(48, -51, 92), (x + 4 * step, -51, 92)], true, true)?;
            // The first stair climbs 13 blocks, the second climbs four.
            // A single repeater between them restores full power, delivering
            // the memory strobe before the next instruction changes enable.
            self.riser((x + 3 * step, -51, 92), -step, 0, 13)?;
            self.rep((x + step, -38, 92), if step > 0 { "east" } else { "west" })?;
            self.riser((x, -38, 92), -step, 0, 3)?;
            // Replace the original support so the last diagonal step
            // can power the contact without shorting the register output.
            let floor = self
                .0
                .build
                .cells
                .get_mut(&(x, BASE - 1, FRONT))
                .ok_or_else(|| err("missing memory clock contact"))?;
            *floor = GLASS.into();
        }
        let (x, h, z) = self.0.inputs["issue.clk"][0];
        self.climb("phase", 48, (-51, 92), (h, 73), false)?;
        self.path(
            "phase",
            &[(48, h, 73), (x - 4, h, 73), (x - 4, h, z), (x - 1, h, z)],
            true,
            true,
        )?;
        self.replace((x, h, z), DUST)?;
        for i in 0..2 {
            let p = (50 + i * 2, h, 73);
            let block = self
                .0
                .build
                .cells
                .get_mut(&p)
                .ok_or_else(|| err("missing clock delay track"))?;
            if block != DUST {
                return Err(err(format!("expected a clock wire at {p:?}")));
            }
            *block = repeater("west").replace("delay=1", "delay=4");
            self.0.build.labels.remove(&p);
        }
        Ok(())
    }
    pub fn feedback(&mut self) -> WiringResult {
        for pin in [NZ, WIDE] {
            self.replace(self.0.inputs["rom.addr"][pin], &repeater("north"))?;
        }
        // Offset the descending wires by half a column until they
        // clear the feedback turns and the instruction clock.
        for i in 0..6 {
            let x = self.0.inputs["rom.addr"][LINK + i].0 + 2;
            self.path(
                "return",
                &[
                    (x, -12, 52),
                    (x, -12, 54),
                    (x, -22, 64),
                    (x, -22, 67),
                    (x, -32, 77),
                    (x, -32, 80),
                    (x, -42, 90),
                    (x, -42, 99),
                    (x - 2, -42, 99),
                    (x - 2, -42, FRONT + 10),
                ],
                true,
                true,
            )?;
        }
        Ok(())
    }
}
