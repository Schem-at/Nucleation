//! Registers and logic, written out as BLIF for `nucleation-hdl`.
//!
//! A [`Bus`] is a list of net names, bit 0 first. Every operation appends
//! `.names` truth tables; [`Rtl::reg`] adds flip-flops on the one clock `clk`.
//! All registers are reset synchronously when the design has a reset input.

use std::collections::BTreeMap;
use std::fmt::Write;

pub type Bus = Vec<String>;

pub struct Rtl {
    name: &'static str,
    body: String,
    nets: usize,
    inputs: BTreeMap<&'static str, Bus>,
    outputs: BTreeMap<&'static str, Bus>,
    clocked: bool,
}

impl Rtl {
    pub fn new(name: &'static str) -> Self {
        Rtl {
            name,
            body: String::new(),
            nets: 0,
            inputs: BTreeMap::new(),
            outputs: BTreeMap::new(),
            clocked: false,
        }
    }

    fn fresh(&mut self) -> String {
        self.nets += 1;
        format!("n{}", self.nets)
    }

    pub fn input(&mut self, name: &'static str, bits: usize) -> Bus {
        let bus: Bus = (0..bits).map(|i| format!("{name}_{i}")).collect();
        self.inputs.insert(name, bus.clone());
        bus
    }

    pub fn output(&mut self, name: &'static str, bus: &[String]) {
        let mut out = Bus::new();
        for (i, net) in bus.iter().enumerate() {
            let pin = format!("{name}_{i}");
            let _ = writeln!(self.body, ".names {net} {pin}\n1 1");
            out.push(pin);
        }
        self.outputs.insert(name, out);
    }

    /// One net defined by a function of its inputs, as a truth table.
    pub fn table(&mut self, ins: &[&str], f: impl Fn(u32) -> bool) -> String {
        let out = self.fresh();
        let _ = writeln!(self.body, ".names {} {out}", ins.join(" "));
        for row in 0..1u32 << ins.len() {
            if f(row) {
                for bit in 0..ins.len() {
                    self.body.push(if row >> bit & 1 == 1 { '1' } else { '0' });
                }
                self.body.push_str(" 1\n");
            }
        }
        out
    }

    /// Any function of up to four nets. The layout takes only gates with few
    /// product terms, so this chooses between two functions of the first three.
    pub fn lookup(&mut self, ins: &[&str], f: impl Fn(u32) -> bool) -> String {
        let [low @ .., last] = ins else {
            return self.table(ins, f);
        };
        if ins.len() < 4 {
            return self.table(ins, f);
        }
        let clear = self.table(low, &f);
        let set = self.table(low, |row| f(row | 8));
        self.mux(last, &[clear], &[set]).remove(0)
    }

    pub fn constant(&mut self, value: u64, bits: usize) -> Bus {
        (0..bits)
            .map(|i| {
                let net = self.fresh();
                let row = if value >> i & 1 == 1 { "1\n" } else { "" };
                let _ = write!(self.body, ".names {net}\n{row}");
                net
            })
            .collect()
    }

    pub fn not(&mut self, a: &str) -> String {
        self.table(&[a], |r| r == 0)
    }

    /// Drive the net `to`, named before it was defined, from `from`.
    pub fn alias(&mut self, from: &str, to: &str) {
        let _ = writeln!(self.body, ".names {from} {to}\n1 1");
    }

    pub fn and(&mut self, a: &str, b: &str) -> String {
        self.table(&[a, b], |r| r == 3)
    }

    pub fn or(&mut self, a: &str, b: &str) -> String {
        self.table(&[a, b], |r| r != 0)
    }

    pub fn xor(&mut self, a: &str, b: &str) -> String {
        self.table(&[a, b], |r| r == 1 || r == 2)
    }

    /// AND of any number of nets, four at a time.
    pub fn all(&mut self, nets: &[String]) -> String {
        self.reduce(nets, |r, n| r == (1 << n) - 1)
    }

    /// OR of any number of nets, four at a time.
    pub fn any(&mut self, nets: &[String]) -> String {
        self.reduce(nets, |r, _| r != 0)
    }

    fn reduce(&mut self, nets: &[String], f: fn(u32, usize) -> bool) -> String {
        let mut level: Bus = nets.to_vec();
        while level.len() > 1 {
            level = level
                .chunks(4)
                .map(|c| {
                    let ins: Vec<&str> = c.iter().map(String::as_str).collect();
                    self.table(&ins, |r| f(r, c.len()))
                })
                .collect();
        }
        level.remove(0)
    }

    /// `sel ? b : a`, bit by bit.
    pub fn mux(&mut self, sel: &str, a: &[String], b: &[String]) -> Bus {
        a.iter()
            .zip(b)
            .map(|(a, b)| {
                self.table(&[sel, a, b], |r| {
                    if r & 1 == 1 {
                        r & 4 != 0
                    } else {
                        r & 2 != 0
                    }
                })
            })
            .collect()
    }

    /// Word `sel` of `words` (a power of two of them).
    pub fn select(&mut self, sel: &[String], words: &[Bus]) -> Bus {
        let mut level = words.to_vec();
        for bit in sel {
            level = level
                .chunks(2)
                .map(|pair| self.mux(bit, &pair[0], &pair[1]))
                .collect();
        }
        level.remove(0)
    }

    /// One line per value of `sel`; only the selected one is high.
    pub fn decode(&mut self, sel: &[String]) -> Bus {
        let ins: Vec<&str> = sel.iter().map(String::as_str).collect();
        (0..1u32 << sel.len())
            .map(|n| self.table(&ins, |r| r == n))
            .collect()
    }

    pub fn full_add(&mut self, a: &str, b: &str, c: &str) -> (String, String) {
        (
            self.table(&[a, b, c], |r| r.count_ones() & 1 == 1),
            self.table(&[a, b, c], |r| r.count_ones() >= 2),
        )
    }

    /// Ripple sum and carry out.
    pub fn add(&mut self, a: &[String], b: &[String], carry: &str) -> (Bus, String) {
        let (mut sum, mut carry) = (Bus::new(), carry.to_string());
        for (a, b) in a.iter().zip(b) {
            let (s, c) = self.full_add(a, b, &carry);
            sum.push(s);
            carry = c;
        }
        (sum, carry)
    }

    /// `a + enable`.
    pub fn increment(&mut self, a: &[String], enable: &str) -> Bus {
        let mut carry = enable.to_string();
        a.iter()
            .map(|bit| {
                let sum = self.xor(bit, &carry);
                carry = self.and(bit, &carry);
                sum
            })
            .collect()
    }

    /// Names for register outputs, usable before [`Rtl::reg`] defines them.
    pub fn state(&mut self, name: &str, bits: usize) -> Bus {
        (0..bits).map(|i| format!("{name}_q{i}")).collect()
    }

    /// Flip-flops: `q` takes `next` on every rising edge of `clk`.
    pub fn reg(&mut self, q: &[String], next: &[String], init: u64) {
        self.clocked = true;
        for (i, (q, d)) in q.iter().zip(next).enumerate() {
            let _ = writeln!(self.body, ".latch {d} {q} re clk {}", init >> i & 1);
        }
    }

    /// Flip-flops with a synchronous reset to `init`.
    pub fn reg_reset(&mut self, q: &[String], next: &[String], reset: &str, init: u64) {
        let next: Bus = next
            .iter()
            .enumerate()
            .map(|(i, d)| {
                let one = init >> i & 1 == 1;
                self.table(&[d, reset], |r| if r & 2 != 0 { one } else { r & 1 == 1 })
            })
            .collect();
        self.reg(q, &next, init);
    }

    pub fn blif(&self) -> String {
        let pins = |ports: &BTreeMap<_, Bus>| -> String {
            ports.values().flatten().map(|n| format!(" {n}")).collect()
        };
        let clock = if self.clocked { " clk" } else { "" };
        format!(
            ".model {}\n.inputs{}{clock}\n.outputs{}\n{}.end\n",
            self.name,
            pins(&self.inputs),
            pins(&self.outputs),
            self.body
        )
    }

    pub fn inputs(&self) -> &BTreeMap<&'static str, Bus> {
        &self.inputs
    }

    pub fn outputs(&self) -> &BTreeMap<&'static str, Bus> {
        &self.outputs
    }
}
