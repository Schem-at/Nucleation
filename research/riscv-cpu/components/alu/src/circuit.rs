use crate::{layout::*, BuiltTile};

const BR: Track = 0;
const BR_INVERT: Track = 1;
const TAKEN: Track = 2;

const MISMATCH: Track = 3;
const LT: Track = 6;
const LTU: Track = 9;
const OP: Track = 20;

const RESULT: Track = 23;
const ZERO: Track = 22;
const SUB: Track = 10;
const XOR: Track = 12;
const A: Track = 13;
const B: Track = 14;
const B_PIN: Track = 18;
const ADD: Track = 15;
const AUX_AND: Track = 17;
const BIT_OR: Track = 19;
const RIGHT: Track = 27;
const LEFT: Track = 33;
const SIGN: Track = 26;
const ARITH: Track = 25;
const CONTROL: Track = 24;
impl Board {
    // Compare the packed control pins with a constant. A mismatch
    // inhibits the corresponding product term. br_op ends at bit 31.
    fn decode(&mut self, i: Track, branch: bool, code: u32) {
        let (lo, n) = if branch { (29, 3) } else { (0, 4) };
        let first = if branch || code == 6 { 1 } else { 0 };
        let l = self.lanes[i];
        let a = x(i);
        let z = l.z + 5;
        for k in first..n {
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
            if k > first {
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
                let l = self.lanes[i];
                // Route one bit until just before the collector. Only the
                // local part of each inhibit line needs a full 32-bit bus.
                let end = if matches!(code, 2 | 6) { 140 } else { 95 };
                if l.z < end {
                    let t = l.t + stations(end - l.z);
                    self.drive(i, 0, end, t);
                    self.set(i, end, t, 1);
                }
                self.broadcast(i, 0, 32);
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
    fn arithmetic(&mut self) {
        // Form all four input products. The disjoint 01 and 10 terms
        // drive borrow, and 11 and 00 drive addition.
        self.copy(A, SUB + 1);
        self.copy(B, SUB);
        self.copy(B, ADD + 1);
        self.copy(A, ADD);
        self.invert(SUB + 1);
        self.or(B, SUB + 1);
        self.invert(SUB + 1);
        self.invert(SUB);
        self.or(A, SUB);
        self.invert(SUB);

        self.or(A, ADD + 1);
        self.invert(ADD + 1);
        self.invert(ADD);
        self.invert(B);
        self.or(B, ADD);
        self.invert(ADD);
        self.drop_lane(A);
        self.drop_lane(B);

        self.copy(SUB, XOR);
        self.or(SUB + 1, XOR);
        self.copy(ADD + 1, BIT_OR);
        self.invert(BIT_OR);
        self.copy(ADD, AUX_AND);
        self.carry(SUB);
        self.carry(ADD);

        self.copy(XOR, SUB + 1);
        self.copy(XOR, ADD - 1);
        self.copy(SUB + 1, MISMATCH);
        self.any_bit(MISMATCH);
        self.send(SUB, LTU, MSB);
        self.send(SUB + 1, LT + 1, MSB);
        self.copy(LTU, LT);
        self.xor_pair(LT, LT);
        for d in [SUB, ADD] {
            self.shift(d, 1);
            self.extend(d);
        }
        self.xor_pair(SUB, SUB);
        self.xor_pair(ADD - 1, ADD);
    }

    fn branches(&mut self) {
        // Build the complement of the base comparison so all subtract
        // comparators start at zero. br_op[0] flips the final polarity.
        self.send(BR, BR_INVERT, 1 << 29);
        self.shift(BR_INVERT, 2);
        self.send(BR, 2, MSB);
        self.gate(MISMATCH, 2);
        self.drop_lane(2);
        self.copy(LTU, 5);
        self.copy(LT, 4);
        for (code, condition) in [(4, 4), (6, 5)] {
            self.copy(BR, 2);
            self.decode(2, true, code);
            self.or(2, condition);
            self.invert(condition);
            self.drop_lane(2);
            self.combine(condition, MISMATCH);
        }
        self.combine(MISMATCH, 2);
        self.xor_pair(BR_INVERT, TAKEN);
        self.invert(TAKEN);
    }

    fn selectors(&mut self) {
        for (src, dst) in [
            (20, 18),
            (18, 16),
            (16, 14),
            (14, 13),
            (13, 11),
            (11, 8),
            (8, 7),
        ] {
            self.copy(src, dst);
        }
        self.shift(LT, -31);
        self.shift(LTU, -31);
        for (i, code) in [(7, 3), (8, 4), (11, 1), (13, 5), (14, 0), (18, 9), (20, 8)] {
            self.decode(i, false, code);
        }
        self.copy(30, 32);
        self.copy(30, 28);
        self.decode(28, false, 6);
        self.decode(32, false, 2);
        // Collapse arithmetic and logic early. Only that single word
        // travels to the later shift and comparison collector.
        const EARLY: Track = 16;
        self.reduce(
            &[(SUB, 11), (XOR, 13), (ADD, 14), (AUX_AND, 18), (BIT_OR, 20)],
            EARLY,
            &[53, 69],
        );
        self.reduce(
            &[(LT, 7), (LTU, 8), (EARLY, EARLY), (RIGHT, 28), (LEFT, 32)],
            RESULT,
            &[39, 55, 71, 87, 101, 117],
        );
    }

    // The shift leaves the vacated positions unwired. Add grounded
    // (open rear) repeaters before treating them as Boolean inputs.
    fn extend(&mut self, i: Track) {
        let l = self.lanes[i];
        for b in bits(ALL ^ l.mask) {
            self.rep((x(i), y(b), l.z), 1);
        }
        self.lanes[i].mask = ALL;
    }
}

/// Build the complete combinational tile with settled, all-low inputs.
pub fn build_alu_32() -> BuiltTile {
    let mut w = Board::default();
    w.input(A, "a", ALL);
    w.input(B_PIN, "b", ALL);
    w.input(CONTROL, "op", 15);
    w.input(BR, "br_op", 7 << 29);
    w.send(B_PIN, 29, 31);
    w.copy(B_PIN, B);
    w.drop_lane(B_PIN);
    w.send(CONTROL, ARITH, 1);
    w.copy(CONTROL, OP);
    w.drop_lane(CONTROL);
    w.copy(29, 31);
    w.copy(OP, 30);
    w.copy(A, RIGHT);
    w.send(RIGHT, SIGN, MSB);
    w.copy(RIGHT, LEFT);

    w.lift(ARITH, 0, 31);
    w.invert(SIGN);
    w.invert(ARITH);
    w.send(ARITH, SIGN, MSB);
    w.invert(SIGN);
    w.drop_lane(ARITH);
    w.broadcast(SIGN, 31, 17);
    w.lanes[SIGN].mask &= !MSB;
    w.barrel(RIGHT, -1, 29);
    w.barrel(LEFT, 1, 31);
    w.arithmetic();
    w.branches();
    w.selectors();
    // Tap the same physical collector dust one tick before the result
    // buffer. The zero reduction provides its own first repeater.
    let result = w.lanes[RESULT];
    w.set(ZERO, result.z - 1, result.t - 1, ALL);
    w.any_bit(ZERO);
    w.invert(ZERO);
    w.finish([(RESULT, "y"), (TAKEN, "br_taken"), (ZERO, "zero")])
        .bake()
}
