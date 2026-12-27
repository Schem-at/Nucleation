use crate::{layout::*, BuiltTile};

const BR: Track = 0;
const BR_SEL: Track = 1;
const TAKEN: Track = 2;
const TEST: Track = 3;
const EQ: Track = 4;
const LT: Track = 5;
const LTU: Track = 6;
const OP: Track = 7;
const SEL: Track = 8;
const RESULT: Track = 9;
const TMP: Track = 10;
const SUB: Track = 11;
const AUX_AND: Track = 12; // reuses the borrow cancel track
const BIT_OR: Track = B; // reuses operand B after carry preparation
const XOR: Track = 13;
const A: Track = 14;
const B: Track = 15;
const ADD: Track = 16;
const WORK: Track = 18;
const SHAMT: Track = 19;
const LEFT_ALT: Track = 20;
const LEFT: Track = 21;
const CTRL: Track = 22;
const RIGHT: Track = 23;
const RIGHT_ALT: Track = 24;
const FILL: Track = 25;
const ARITH: Track = 26;

impl Board {
    // Compare the packed control pins with a constant. A mismatch
    // inhibits the corresponding product term. br_op ends at bit 31.
    fn decode(&mut self, branch: bool, code: u32) {
        let (src, i, lo, n) = if branch {
            (BR, BR_SEL, 29, 3)
        } else {
            (OP, SEL, 0, 4)
        };
        let right = !branch && code == 6;
        if right {
            self.send(src, i, 14);
        } else {
            self.copy(src, i);
        }

        let l = self.lanes[i];
        let a = x(i);
        let z = l.z + 5;
        for k in u32::from(right)..n {
            let h = y(lo + k);
            if code & (1 << k) != 0 {
                self.rep((a, h, z - 4), 1);
                self.put((a, h, z - 3), SOLID);
                self.put(
                    (a, h, z - 2),
                    "minecraft:redstone_wall_torch[facing=south,lit=true]",
                );
            } else {
                self.rep((a, h, z - 4), 1);
                self.rep((a, h, z - 3), 1);
                self.dust((a, h, z - 2));
            }
            self.rep((a, h, z - 1), 1);
            self.device((a, h, z), DUST, GLASS);
            if k > u32::from(right) {
                self.device((a + 1, h - 1, z), DUST, GLASS);
            }
        }
        self.lanes[i] = Lane {
            z,
            t: l.t + 3,
            mask: 1 << (lo + n - 1),
        };
        if !branch {
            self.shift(i, -3);
            if !matches!(code, 3 | 4) {
                self.ladder(i, true);
            }
        }
    }

    // data &= !disable. The control is preserved.
    fn gate(&mut self, data: Track, disable: Track) {
        self.invert(data);
        self.or(disable, data);
        self.invert(data);
    }
    fn combine(&mut self, s: Track, d: Track) {
        self.or(s, d);
        self.drop_lane(s);
    }
    fn select(&mut self, code: u32, data: Track) {
        let data = if data > TMP {
            self.combine(data, TMP);
            TMP
        } else {
            data
        };
        self.decode(false, code);
        self.gate(data, SEL);
        self.drop_lane(SEL);
        self.combine(data, RESULT);
    }

    fn barrel(&mut self) {
        // Sign replication is enabled only for odd right-shift opcodes.
        self.invert(ARITH);
        self.ladder(ARITH, true);
        self.invert(FILL);
        self.send(ARITH, FILL, MSB);
        self.invert(FILL);
        self.drop_lane(ARITH);
        for k in 0..5 {
            let d = 1 << k;
            self.send(SHAMT, CTRL, 1 << k);
            self.shift(CTRL, -k);
            self.ladder(CTRL, true);
            self.copy(LEFT, LEFT_ALT);
            self.shift(LEFT_ALT, d);
            self.extend(LEFT_ALT);
            self.copy(RIGHT, RIGHT_ALT);
            self.shift(RIGHT_ALT, -d);
            if k > 0 {
                self.copy(FILL, ARITH);
                self.shift(ARITH, -d / 2);
                self.combine(ARITH, FILL);
            }
            self.or(FILL, RIGHT_ALT);
            self.gate(LEFT, CTRL);
            self.gate(RIGHT, CTRL);
            self.invert(CTRL);
            self.gate(LEFT_ALT, CTRL);
            self.gate(RIGHT_ALT, CTRL);
            self.combine(LEFT_ALT, LEFT);
            self.combine(RIGHT_ALT, RIGHT);
            self.drop_lane(CTRL);
        }
        self.drop_lane(FILL);
        self.drop_lane(SHAMT);
    }

    // Two disjoint products. With a,b as inputs these are also
    // the generate and cancel events for unsigned borrow.
    fn differences(&mut self, a: Track, b: Track, g: Track, k: Track) {
        self.copy(a, g);
        self.invert(b);
        self.or(b, g);
        self.invert(g);
        self.invert(b);
        self.copy(b, k);
        self.invert(a);
        self.or(a, k);
        self.invert(k);
        self.invert(a);
    }
    fn xor_into(&mut self, d: Track, b: Track, tmp: Track) {
        self.copy(d, tmp);
        self.invert(b);
        self.or(b, tmp);
        self.invert(tmp);
        self.invert(b);
        self.invert(d);
        self.or(b, d);
        self.invert(d);
        self.combine(tmp, d);
    }

    fn arithmetic(&mut self) {
        self.differences(A, B, SUB, SUB + 1);
        self.copy(SUB, XOR);
        self.or(SUB + 1, XOR);
        self.carry(SUB);
        self.send(SUB, LTU, MSB);
        self.send(XOR, LT, MSB);
        self.xor_into(LT, LTU, EQ);
        self.copy(XOR, EQ);
        self.ladder(EQ, false);
        self.invert(EQ);

        self.copy(A, ADD + 1);
        self.or(B, ADD + 1);
        self.invert(ADD + 1); // neither
        self.invert(A);
        self.invert(B);
        self.copy(A, ADD);
        self.or(B, ADD);
        self.invert(ADD); // both
        self.drop_lane(A);
        self.drop_lane(B);
        self.copy(ADD, AUX_AND);
        self.copy(ADD + 1, B);
        self.invert(B);
        self.carry(ADD);
        for d in [SUB, ADD] {
            self.shift(d, 1);
            self.extend(d);
            self.xor_into(d, XOR, WORK);
        }
    }

    fn branches(&mut self) {
        for (code, condition) in [(0, EQ), (4, LT), (6, LTU)] {
            for neg in 0..=1 {
                self.decode(true, code + neg);
                self.copy(condition, TEST);
                if neg != 0 {
                    self.invert(TEST);
                }
                self.gate(TEST, BR_SEL);
                self.drop_lane(BR_SEL);
                self.combine(TEST, TAKEN);
            }
        }
        self.drop_lane(EQ);
    }

    // The shift leaves the vacated positions unwired. Add grounded
    // (open rear) repeaters before treating them as Boolean inputs.
    fn extend(&mut self, i: Track) {
        let l = self.lanes[i];
        for b in bits(!l.mask) {
            self.rep((x(i), y(b), l.z), 1);
        }
        self.lanes[i].mask = ALL;
    }
}

/// Build the complete combinational tile with settled, all-low inputs.
pub fn build_alu_32() -> BuiltTile {
    let mut w = Board::default();
    w.input(A, "a", ALL);
    w.input(B, "b", ALL);
    w.input(OP, "op", 15);
    w.input(BR, "br_op", 7 << 29);
    w.send(OP, ARITH, 1);
    w.send(B, SHAMT, 31);
    w.copy(A, LEFT);
    w.copy(A, RIGHT);
    w.send(A, FILL, MSB);
    w.barrel();
    w.arithmetic();
    w.branches();

    for i in [LT, LTU] {
        w.shift(i, -31);
    }
    for (code, i) in [
        (1, SUB),
        (9, AUX_AND),
        (5, XOR),
        (8, BIT_OR),
        (0, ADD),
        (3, LT),
        (4, LTU),
        (6, RIGHT),
        (2, LEFT),
    ] {
        w.select(code, i);
    }

    w.copy(RESULT, TMP);
    w.ladder(TMP, false);
    w.invert(TMP);
    w.finish([(RESULT, "y"), (TAKEN, "br_taken"), (TMP, "zero")])
        .bake()
}
