//! Cycle-accurate functional simulation of an elaborated component.
use super::{Bit, Component, HdlError};

// LUT 0xe4 selects input 1 when input 0 is low and input 2 otherwise.
const MUX: u8 = 0xe4;
#[derive(Clone, Copy)]
struct Consumer {
    job: usize,
    select: Option<(usize, u8)>,
}

/// Boolean simulator for a [Component]. Gates run in construction order,
/// so one pass settles a circuit of any depth. All state updates are atomic.
/// This model has no physical propagation delay. Use the tick engine to
/// establish timing margins after placement.
pub struct Simulator<'a> {
    circuit: &'a Component,
    values: Vec<u8>,
    // The first words contain combinational gates in construction
    // order. Register D inputs occupy a separate, word-aligned suffix.
    users: Vec<Vec<Consumer>>,
    work: Vec<u64>,
    captures: Vec<(usize, usize)>,
    toggles: Vec<usize>,
    dirty: bool,
}

impl Component {
    /// Start at the declared register values with all external inputs low.
    /// The dedicated clock is pulsed by [Simulator::tick]. Custom hardware
    /// has no logical model, so a component containing any is refused.
    pub fn simulator(&self) -> Result<Simulator<'_>, HdlError> {
        self.complete()?;
        if let Some(custom) = self.customs.first() {
            return Err(HdlError::Unsupported(format!(
                "cannot simulate custom hardware instance {} ({})",
                custom.name, custom.kind
            )));
        }
        let mut values = vec![0; self.wires.len()];
        let mut users = vec![Vec::new(); self.wires.len()];
        for (i, gate) in self.gates.iter().enumerate() {
            for (pin, input) in gate.inputs.iter().enumerate() {
                // A broadcast data bit may drive thousands of memory
                // muxes. Only its selected branch can affect the output.
                // The selector itself always queues the gate, even when
                // data and select change during the same update.
                let selected = if gate.inputs.len() == 3 && gate.table == MUX && pin > 0 {
                    Some((gate.inputs[0].index, (pin - 1) as u8))
                } else {
                    None
                };
                users[input.index].push(Consumer {
                    job: i,
                    select: selected,
                });
            }
        }
        let offset = self.gates.len().next_multiple_of(64);
        let mut captures = Vec::new();
        for r in &self.registers {
            for ((q, d), &v) in r.q.iter().zip(&r.next).zip(&r.init) {
                values[q.index] = u8::from(v);
                users[d.index].push(Consumer {
                    job: offset + captures.len(),
                    select: None,
                });
                captures.push((q.index, d.index));
            }
        }
        // Evaluate every LUT (including constants) and D input once.
        let mut work = vec![0; (offset + captures.len()).div_ceil(64)];
        for i in (0..self.gates.len()).chain(offset..offset + captures.len()) {
            work[i / 64] |= 1 << (i % 64);
        }
        Ok(Simulator {
            circuit: self,
            values,
            users,
            work,
            captures,
            toggles: Vec::new(),
            dirty: true,
        })
    }
}

impl Simulator<'_> {
    /// Set a scalar input or an entire bus of at most 64 bits, LSB first.
    /// Invalid assignments leave the inputs unchanged.
    pub fn drive(&mut self, name: &str, value: u64) -> Result<(), HdlError> {
        let (_, pins) = self
            .circuit
            .inputs
            .iter()
            .find(|(n, _)| n == name)
            .ok_or_else(|| HdlError::Parse(format!("no input {name}")))?;
        if Some(pins[0]) == self.circuit.clock
            || pins.len() > 64
            || (pins.len() < 64 && value >> pins.len() != 0)
        {
            return Err(HdlError::Parse(format!("cannot drive {name} with {value}")));
        }
        for (i, p) in pins.iter().enumerate() {
            if self.values[p.index] != ((value >> i) & 1) as u8 {
                self.toggle(p.index);
            }
        }
        self.dirty = true;
        Ok(())
    }

    #[inline]
    fn toggle(&mut self, index: usize) {
        self.values[index] ^= 1;
        for &Consumer { job, select: guard } in &self.users[index] {
            if guard.is_none_or(|(select, value)| self.values[select] == value) {
                self.work[job / 64] |= 1 << (job % 64);
            }
        }
    }

    fn settle(&mut self) {
        if !self.dirty {
            return;
        }
        // A gate can only schedule later gates. Traversing the set bits
        // in ascending order visits a dirty gate once even after fan-in.
        for k in 0..self.circuit.gates.len().div_ceil(64) {
            while self.work[k] != 0 {
                let i = 64 * k + self.work[k].trailing_zeros() as usize;
                self.work[k] &= self.work[k] - 1;
                let g = &self.circuit.gates[i];
                let mut address = 0;
                for (j, input) in g.inputs.iter().enumerate() {
                    address |= self.values[input.index] << j;
                }
                if self.values[g.output.index] != ((g.table >> address) & 1) {
                    self.toggle(g.output.index);
                }
            }
        }
        self.dirty = false;
    }

    /// Read a previously resolved handle, settling any pending changes.
    pub fn bit(&mut self, bit: Bit) -> Result<bool, HdlError> {
        self.circuit.check(&[bit])?;
        self.settle();
        Ok(self.values[bit.index] != 0)
    }

    /// Sample an input, gate, register or output by hierarchical path.
    /// Both `child.q` (up to 64 bits) and `child.q[3]` are valid.
    pub fn read(&mut self, name: &str) -> Result<u64, HdlError> {
        self.settle();
        if let Some(v) = self.circuit.signal(name) {
            return Ok(self.values[v.index] as u64);
        }
        let mut word = 0;
        for i in 0..=64 {
            let Some(v) = self.circuit.signal(&format!("{name}[{i}]")) else {
                if i != 0 {
                    return Ok(word);
                }
                return Err(HdlError::Parse(format!("unknown signal {name}")));
            };
            if i == 64 {
                return Err(HdlError::Unsupported(format!("{name} exceeds 64 bits")));
            }
            word |= (self.values[v.index] as u64) << i;
        }
        unreachable!()
    }

    /// Capture all D inputs on a single rising edge, then lower the clock.
    pub fn tick(&mut self) {
        self.settle();
        let offset = self.circuit.gates.len().div_ceil(64);
        for (k, word) in self.work[offset..].iter_mut().enumerate() {
            while *word != 0 {
                let i = 64 * k + word.trailing_zeros() as usize;
                *word &= *word - 1;
                let (q, d) = self.captures[i];
                if self.values[d] != self.values[q] {
                    self.toggles.push(q);
                }
            }
        }
        // Only now may a changed Q schedule work for the next edge.
        self.dirty = !self.toggles.is_empty();
        while let Some(q) = self.toggles.pop() {
            self.toggle(q);
        }
    }
}

#[test]
fn simultaneous_capture_and_hierarchy() -> Result<(), HdlError> {
    let mut c = Component::new("shift")?;
    let clk = c.input("clk", 1)?[0];
    let d = c.input("data", 1)?[0];
    let q = c.state("stored", clk, &[true, false])?;
    c.next(&q, &[d, q[0]])?;
    c.output("out", &q)?;
    let mut top = Component::new("probe")?;
    let clock = top.input("clock", 1)?;
    let data = top.input("d", 1)?;
    let i = top.instance("reg", &c, [("clk", &clock), ("data", &data)])?;
    top.output("result", i.output("out")?)?;
    let mut s = top.simulator()?;
    assert_eq!(s.read("reg.stored")?, 1);
    assert!(s.drive("clock", 1).is_err());
    assert!(s.drive("d", 2).is_err());
    assert!(s.bit(d).is_err());
    s.tick();
    assert_eq!(s.read("result")?, 2);
    s.drive("d", 1)?;
    s.tick();
    assert_eq!(s.read("reg.out[0]")?, 1);
    assert_eq!(s.read("result")?, 1);
    Ok(())
}

#[test]
fn changed_select_and_data_settle_independently_of_update_order() -> Result<(), HdlError> {
    let mut c = Component::new("select")?;
    let clk = c.input("clk", 1)?[0];
    let a = c.input("a", 1)?[0];
    let b = c.input("b", 1)?[0];
    let sel = c.input("sel", 1)?[0];
    let q = c.state("q", clk, &[false; 130])?;
    let mut d = Vec::new();
    for i in 0..130 {
        let y = c.lut(
            &format!("gate{i}"),
            [sel, a, b],
            |[s, l, h]| if s { h } else { l },
        )?;
        d.push(y);
    }
    c.next(&q, &d)?;
    c.output("out", &q)?;
    let mut s = c.simulator()?;
    for old in 0..8 {
        for new in 0..8 {
            for word in [old, new] {
                let mut inputs = [("sel", word & 1), ("a", word >> 1 & 1), ("b", word >> 2)];
                if word == new {
                    inputs.reverse()
                }
                for (name, v) in inputs {
                    s.drive(name, v)?;
                }
                s.tick();
                let expected = word >> (1 + (word & 1)) & 1 != 0;
                for &bit in &q {
                    assert_eq!(s.bit(bit)?, expected);
                }
                s.tick();
                assert_eq!(s.bit(q[129])?, expected);
            }
        }
    }
    Ok(())
}
