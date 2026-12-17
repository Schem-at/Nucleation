//! Small word-level helpers for generating the processor. Each operation
//! expands into ordinary Component gates with at most three inputs.
use nucleation_hdl::components::{Bit, Component};
use std::collections::BTreeMap;

pub type Byte = [Bit; 8];
pub struct Adder {
    pub sum: Byte,
    pub second: Byte,
    pub carries: Byte,
    pub overflow: Bit,
}

pub struct Logic {
    pub c: Component,
    pub clk: Bit,
    pub lo: Bit,
    pub hi: Bit,
    gates: BTreeMap<(Vec<Bit>, u8), Bit>,
}

impl Logic {
    pub fn new() -> Self {
        let mut c = Component::new("processor").unwrap();
        let clk = c.input("clk", 1).unwrap()[0];
        let lo = c.lut("zero", [], |[]| false).unwrap();
        let hi = c.lut("one", [], |[]| true).unwrap();
        Self {
            c,
            clk,
            lo,
            hi,
            gates: BTreeMap::new(),
        }
    }
    pub fn state<const N: usize>(&mut self, name: &str) -> [Bit; N] {
        self.c
            .state(name, self.clk, &[false; N])
            .unwrap()
            .try_into()
            .unwrap()
    }
    // Intern truth tables and fold trivial cofactors. This also shares
    // small common functions across bits of a constant ROM.
    fn gate<const N: usize>(&mut self, inputs: [Bit; N], tt: u8) -> Bit {
        let mask = ((1u16 << (1 << N)) - 1) as u8;
        if tt == 0 {
            return self.lo;
        }
        if tt == mask {
            return self.hi;
        }
        for (j, &v) in inputs.iter().enumerate() {
            if tt == [0xaa, 0xcc, 0xf0][j] & mask {
                return v;
            }
        }
        let key = (inputs.to_vec(), tt);
        let id = self.gates.len();
        *self.gates.entry(key).or_insert_with(|| {
            self.c
                .lut(&format!("g{id}"), inputs, |bits| {
                    let n = bits.iter().rev().fold(0, |n, &b| 2 * n + u8::from(b));
                    (tt >> n) & 1 != 0
                })
                .unwrap()
        })
    }
    pub fn not(&mut self, a: Bit) -> Bit {
        self.gate([a], 1)
    }
    pub fn and(&mut self, a: Bit, b: Bit) -> Bit {
        if a == self.lo || b == self.lo {
            return self.lo;
        }
        if a == self.hi || a == b {
            return b;
        }
        if b == self.hi {
            return a;
        }
        self.gate([a, b], 8)
    }
    pub fn xor(&mut self, a: Bit, b: Bit) -> Bit {
        self.gate([a, b], 6)
    }
    pub fn select(&mut self, s: Bit, a: Bit, b: Bit) -> Bit {
        if a == b || s == self.lo {
            return a;
        }
        if s == self.hi {
            return b;
        }
        if a == self.lo {
            return self.and(s, b);
        }
        if b == self.lo {
            return self.gate([s, a], 4);
        }
        self.gate([s, a, b], 0xe4)
    }
    pub fn mux(&mut self, s: Bit, a: Byte, b: Byte) -> Byte {
        std::array::from_fn(|i| self.select(s, a[i], b[i]))
    }
    pub fn or(&mut self, bits: &[Bit]) -> Bit {
        let mut level: Vec<_> = bits.iter().copied().filter(|&b| b != self.lo).collect();
        while level.len() > 1 {
            level = level
                .chunks(3)
                .map(|chunk| match *chunk {
                    [a, b, c] => self.gate([a, b, c], 0xfe),
                    [a, b] => self.gate([a, b], 14),
                    [a] => a,
                    _ => unreachable!(),
                })
                .collect();
        }
        level.first().copied().unwrap_or(self.lo)
    }
    pub fn bus(&mut self, sources: &[(Bit, Byte)]) -> Byte {
        std::array::from_fn(|i| {
            let terms: Vec<_> = sources.iter().map(|&(en, q)| self.and(en, q[i])).collect();
            self.or(&terms)
        })
    }
    pub fn add(&mut self, a: Byte, b: Byte, subtract: Bit) -> Adder {
        let mut second = [self.lo; 8];
        let mut carries = [self.lo; 8];
        let mut carry = subtract;
        let mut into_sign = carry;
        let sum = std::array::from_fn(|i| {
            let y = self.xor(b[i], subtract);
            second[i] = y;
            let bits = [a[i], y, carry];
            into_sign = carry;
            carry = self.gate(bits, 0xe8);
            carries[i] = carry;
            self.gate(bits, 0x96)
        });
        let v = self.xor(into_sign, carry);
        Adder {
            sum,
            second,
            carries,
            overflow: v,
        }
    }
    pub fn inc(&mut self, a: Byte) -> Byte {
        let mut carry = self.hi;
        std::array::from_fn(|i| {
            let v = self.xor(a[i], carry);
            carry = self.and(a[i], carry);
            v
        })
    }
    pub fn eq(&mut self, x: &[Bit], k: usize) -> Bit {
        if x.len() <= 3 {
            let table = 1 << k;
            return match *x {
                [a, b, c] => self.gate([a, b, c], table),
                [a, b] => self.gate([a, b], table),
                [a] => self.gate([a], table),
                _ => self.hi,
            };
        }
        let l = self.eq(&x[..3], k & 7);
        let h = self.eq(&x[3..], k >> 3);
        self.and(l, h)
    }
    fn table(&mut self, x: &[Bit], data: &[u8], i: usize) -> Bit {
        if x.len() == 3 {
            let t = data.iter().rev().fold(0, |t, &d| (t << 1) | ((d >> i) & 1));
            return self.gate([x[0], x[1], x[2]], t);
        }
        let (s, rest) = x.split_last().unwrap();
        let (l, h) = data.split_at(data.len() / 2);
        let a = self.table(rest, l, i);
        let b = self.table(rest, h, i);
        self.select(*s, a, b)
    }
    pub fn square(&mut self, x: Byte) -> Byte {
        let image: [u8; 256] = std::array::from_fn(|v| {
            let n = v as i8 as i32;
            ((n * n + 8) / 16).min(127) as u8
        });
        std::array::from_fn(|i| self.table(&x, &image, i))
    }
}
