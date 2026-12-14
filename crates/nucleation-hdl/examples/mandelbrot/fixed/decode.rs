//! Fixed instruction decoder and the next-state logic of a two-stage
//! CPU. Only wires enter this generator. There is no program parameter.
use super::{
    core::*,
    datapath::ALU,
    isa::{self, Op, Op::*},
    memory::*,
};
pub const ORIGIN: i32 = -112;
pub const fn idx(x: i32) -> usize {
    ((x - ORIGIN) / 4) as usize
}
// The immediate byte follows the four adjacent ALU controls.
pub const LITERALS: [i32; 8] = [120, 124, 128, 132, 136, 140, 144, 148];
pub const WIDTH: usize = idx(LITERALS[7]) + 1;
pub const FETCH: usize = 0;
pub const FLUSH: usize = 8;
pub const STOP: usize = 9;
pub const ALT: usize = 10;
pub const RET: usize = 18;
pub const Z: usize = 19;
pub const C: usize = 20;
pub const N: usize = 21;
pub const V: usize = 22;
pub(super) const UPDATE: usize = 23;
const ARITH: usize = 24;
const MINUS: usize = 25;
pub const VALID: usize = 26;

// Inputs 0..7 receive the incrementer output. Inputs 8..25 are registered feedback.
// The remaining inputs come from the datapath and program ROM.
pub const NZ: usize = 26;
pub const WIDE: usize = 27;
pub const LINK: usize = 28;
pub const SIGN_A: usize = 36;
pub const SIGN_R: usize = 37;
pub const INST: usize = 38;
const A: usize = INST + 5;
const B: usize = A + 4;
pub const INPUTS: usize = B + 8;

pub type Product = (Vec<Option<bool>>, Vec<bool>);
type Test = Vec<(usize, bool)>;
// A conditional branch uses the flags being written on this edge.
// Z/N follow the current result. C is carry for ADD and no borrow
// for SUB/CMP. All four flags are retained when UPDATE is low.
fn flag(f: usize) -> Vec<Test> {
    let mut cases = vec![vec![(UPDATE, false), (f, true)]];
    match f {
        Z => cases.push(vec![(UPDATE, true), (NZ, false)]),
        N => cases.push(vec![(UPDATE, true), (SIGN_R, true)]),
        C => {
            for neg in [false, true] {
                cases.push(vec![(ARITH, true), (MINUS, neg), (WIDE, !neg)])
            }
        }
        V => {
            // For subtraction the incoming sign of B is complemented.
            for a in [false, true] {
                for neg in [false, true] {
                    cases.push(vec![
                        (ARITH, true),
                        (MINUS, neg),
                        (SIGN_A, a),
                        (LINK + 7, a ^ neg),
                        (SIGN_R, !a),
                    ]);
                }
            }
        }
        _ => unreachable!(),
    }
    cases
}
fn instruction(op: Op) -> Test {
    let code = isa::fetch_opcode(op);
    let mut tests = vec![(FLUSH, false), (STOP, false)];
    for bit in 0..5 {
        tests.push((INST + bit, code >> bit & 1 != 0))
    }
    tests
}
pub fn decoder() -> Vec<Product> {
    let mut rows = vec![];
    let mut emit = |when: &[(usize, bool)], out: &[usize]| {
        let mut row = (vec![None; INPUTS], vec![false; WIDTH]);
        for &(bit, val) in when {
            assert!(row.0[bit].replace(val).is_none())
        }
        for &bit in out {
            row.1[bit] = true;
        }
        rows.push(row)
    };
    let issue = [(FLUSH, false), (STOP, false)];
    emit(&[(FLUSH, false)], &[VALID]);
    emit(&[(STOP, true)], &[STOP]);
    // One wire in the physical opcode predicts direct transfers and
    // common loop branches. The other destination is retained for
    // recovery. RET alone must wait for the register read.
    let predict = INST + 4;
    for (i, &column) in LITERALS.iter().enumerate() {
        emit(&[(STOP, true), (FETCH + i, true)], &[FETCH + i]);
        for (base, ret) in [(ALT, false), (LINK, true)] {
            emit(&[(FLUSH, true), (RET, ret), (base + i, true)], &[FETCH + i]);
        }
        for taken in [false, true] {
            let mut fallthrough = issue.to_vec();
            fallthrough.push((predict, taken));
            // CALL uses the incremented PC for its link. Other predicted
            // transfers may also drive the literal bus since they disable
            // register and memory writes and all other bus drivers.
            let bits = if taken {
                vec![ALT + i, idx(column)]
            } else {
                vec![FETCH + i]
            };
            fallthrough.push((FETCH + i, true));
            emit(&fallthrough, &bits);
            let mut target = vec![if taken { FETCH } else { ALT } + i];
            // Only non-predicted instructions need B as an operand.
            // RET has its own row selecting R15 on the same read port.
            if !taken && i < 4 {
                target.push(idx(READ_B) + i);
            }
            emit(
                &[issue.as_slice(), &[(predict, taken), (B + i, true)]].concat(),
                &target,
            );
        }
        let mut literal = instruction(Ldi);
        literal.push((B + i, true));
        emit(&literal, &[idx(column)]);
        // LD and ST share an address bus. Their opcodes differ only in bit 0.
        let mut direct = instruction(Ld);
        direct.retain(|&(k, _)| k != INST);
        direct.push((B + i, true));
        emit(&direct, &[idx(ADDRESS) + i]);
    }
    for i in 0..4 {
        emit(
            &[(FLUSH, false), (STOP, false), (A + i, true)],
            &[idx(DESTINATION) - i, idx(READ_A) - i],
        );
    }
    for f in [Z, C, N, V] {
        for test in flag(f) {
            emit(&test, &[f]);
        }
    }
    // Pair complementary conditions with opposite predictions.
    // JZ and JNZ both need correction when Z is set, and likewise
    // JC and JNC when C is set. They differ only in the prediction bit.
    for (op, f, paired) in [(Jz, Z, true), (Jc, C, true), (Jn, N, false), (Jv, V, false)] {
        let mut branch = instruction(op);
        if paired {
            branch.retain(|&(k, _)| k != predict);
        }
        for test in flag(f) {
            emit(&[branch.as_slice(), &test].concat(), &[FLUSH]);
        }
    }
    let w = idx(WRITE_ENABLE);
    let alu = idx(ALU.mask);
    let sub = idx(ALU.sub);
    for (op, pins) in [
        (Halt, vec![STOP]),
        (Ldi, vec![w]),
        (Mov, vec![w, alu, idx(ALU.copy), idx(ALU.logic)]),
        (Add, vec![w, alu, ARITH, UPDATE]),
        (Sub, vec![w, alu, ARITH, UPDATE, MINUS, sub]),
        (Cmp, vec![alu, ARITH, UPDATE, MINUS, sub]),
        (Xor, vec![w, alu, UPDATE, idx(ALU.logic)]),
        (Ld, vec![w, idx(LOAD)]),
        (St, vec![idx(STORE)]),
        (Ldr, vec![w, idx(LOAD), idx(INDIRECT)]),
        (Str, vec![idx(STORE), idx(INDIRECT)]),
        (
            Call,
            vec![
                w,
                idx(DESTINATION),
                idx(DESTINATION) - 1,
                idx(DESTINATION) - 2,
                idx(DESTINATION) - 3,
            ],
        ),
        (
            Ret,
            vec![
                RET,
                idx(READ_B),
                idx(READ_B) + 1,
                idx(READ_B) + 2,
                idx(READ_B) + 3,
            ],
        ),
    ] {
        emit(&instruction(op), &pins);
    }
    emit(&instruction(Ret), &[FLUSH]);
    rows.sort_by_key(|(pins, out)| (!late(pins), std::cmp::Reverse(out.iter().rposition(|&v| v))));
    rows
}
// Place late-arriving inputs nearest the front of the folded array.
pub fn late(p: &[Option<bool>]) -> bool {
    p[NZ..INST].iter().any(Option::is_some)
}
// Physical pin columns relative to the left edge of the decoder.
// ROM outputs enter on the left. The incrementer sits on the PC axes.
// Return bits descend from the B bus in the gaps between address lines.
pub fn columns() -> Vec<i32> {
    (0..INPUTS)
        .map(|i| match i {
            0..LINK => i as i32,
            LINK..SIGN_A => (idx(ADDRESS) + i - LINK) as i32,
            SIGN_A => 29,
            SIGN_R => 28,
            _ => INST as i32 - i as i32 - 1,
        })
        .collect()
}
