//! Cycle-accurate functional simulation of an elaborated component.
use super::{Bit, Component, HdlError};

/// Boolean simulator for a [Component]. Gates run in construction order,
/// so one pass settles a circuit of any depth. All state updates are atomic.
/// This model has no physical propagation delay. Use the tick engine to
/// establish timing margins after placement.
pub struct Simulator<'a> {
    circuit: &'a Component,
    values: Vec<u8>,
    pending: Vec<u8>,
    dirty: bool,
}

impl Component {
    /// Start at the declared register values with all external inputs low.
    /// The dedicated clock is pulsed by [Simulator::tick].
    pub fn simulator(&self) -> Result<Simulator<'_>, HdlError> {
        self.complete()?;
        let mut values = vec![0; self.wires.len()];
        let mut width = 0;
        for r in &self.registers {
            width += r.q.len();
            for (q, &v) in r.q.iter().zip(&r.init) {
                values[q.index] = u8::from(v);
            }
        }
        Ok(Simulator {
            circuit: self,
            values,
            pending: vec![0; width],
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
            self.values[p.index] = ((value >> i) & 1) as u8;
        }
        self.dirty = true;
        Ok(())
    }

    fn settle(&mut self) {
        if !self.dirty {
            return;
        }
        for g in &self.circuit.gates {
            let mut address = 0;
            for (i, v) in g.inputs.iter().enumerate() {
                address |= (self.values[v.index] as usize) << i;
            }
            self.values[g.output.index] = (g.table >> address) & 1;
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
        let mut pending = self.pending.iter_mut();
        for r in &self.circuit.registers {
            for d in &r.next {
                *pending.next().unwrap() = self.values[d.index];
            }
        }
        let mut pending = self.pending.iter();
        for r in &self.circuit.registers {
            for q in &r.q {
                self.values[q.index] = *pending.next().unwrap();
            }
        }
        self.dirty = true;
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
