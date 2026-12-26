//! User-defined combinational and clocked components built with ordinary Rust functions.
//!
//! A generator can take widths, constants, nested components, or any other
//! Rust parameters. Its returned definition can be instantiated repeatedly.
//! Only top-level ports need placement. Each instance shares the planner's
//! global placement and routing search.
//!
//! ```
//! use nucleation_hdl::{components::Component, HdlError, PortLayout};
//!
//! fn mask(width: usize) -> Result<Component, HdlError> {
//!     let mut c = Component::new("mask")?;
//!     let data = c.input("data", width)?;
//!     let enable = c.input("enable", 1)?;
//!     let mut y = Vec::new();
//!     for (i, bit) in data.into_iter().enumerate() {
//!         y.push(c.lut(&format!("gate{i}"), [bit, enable[0]], |[d, e]| d && e)?);
//!     }
//!     c.output("y", &y)?;
//!     Ok(c)
//! }
//!
//! let mut top = Component::new("example")?;
//! let d = top.input("d", 2)?;
//! let en = top.input("en", 1)?;
//! let masked = top.instance("left", &mask(2)?, [("data", &d), ("enable", &en)])?;
//! top.output("q", masked.output("y")?)?;
//! let pins = PortLayout::from([
//!     ("d[0]".into(), (0, 0)), ("d[1]".into(), (0, 1)),
//!     ("en".into(), (1, 0)),
//!     ("q[0]".into(), (2, 0)), ("q[1]".into(), (2, 1)),
//! ]);
//! let _circuit = top.compile(&pins)?;
//! # Ok::<(), HdlError>(())
//! ```

use crate::{compile_blif_with_layout, Compiled, HdlError, PortLayout};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};

/// A driven signal in one component. Bus slices list the least significant
/// bit first. Copying a bit connects another consumer to the same signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Bit {
    owner: u64,
    index: usize,
}

#[derive(Debug)]
struct Gate {
    inputs: Vec<Bit>,
    output: Bit,
    table: u8,
}

#[derive(Debug)]
struct Register {
    q: Vec<Bit>,
    init: Vec<bool>,
    next: Vec<Bit>,
}

/// A non-flattened custom hardware macro instance inside a [`Component`].
///
/// Unlike [`Component::instance`], which flattens a child into BLIF gates,
/// a custom instance stays opaque so [`crate::synth::BoardSynthesizer`] lowers
/// it directly through [`crate::synth::HardwareLibrary`] without running default
/// HDL synthesis.
#[derive(Debug, Clone)]
pub struct CustomInstance {
    /// Instance name within the parent component (e.g. `"u_reg0"`).
    pub name: String,
    /// Custom hardware tool kind in [`crate::synth::HardwareLibrary`] (e.g. `"register"`, `"mux"`).
    pub kind: String,
    /// Connected input buses `(port_name, bits)`.
    pub inputs: Vec<(String, Vec<Bit>)>,
    /// Driven output buses `(port_name, bits)`.
    pub outputs: Vec<(String, Vec<Bit>)>,
    /// Optional key-value parameters forwarded to the provider.
    pub params: BTreeMap<String, String>,
}

/// The named outputs of one child, wired into its parent's signal space.
#[derive(Debug)]
pub struct Instance {
    outputs: BTreeMap<String, Vec<Bit>>,
}

impl Instance {
    /// Get a child output for use in its parent.
    pub fn output(&self, name: &str) -> Result<&[Bit], HdlError> {
        self.outputs
            .get(name)
            .map(Vec::as_slice)
            .ok_or_else(|| HdlError::Parse(format!("unknown child output {name}")))
    }
}

/// A structural definition. Inputs, gates, outputs and instances share a
/// namespace. Names follow `[A-Za-z_][A-Za-z0-9_]*`. Dots separate instance
/// paths and brackets select bits of a multi-bit port.
#[derive(Debug)]
pub struct Component {
    name: String,
    owner: u64,
    names: BTreeSet<String>,
    wires: Vec<String>,
    paths: BTreeMap<String, Bit>,
    inputs: Vec<(String, Vec<Bit>)>,
    outputs: Vec<(String, Vec<Bit>)>,
    gates: Vec<Gate>,
    clock: Option<Bit>,
    registers: Vec<Register>,
    customs: Vec<CustomInstance>,
}

fn identifier(name: &str) -> Result<(), HdlError> {
    if name.is_empty()
        || !name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
    {
        return Err(HdlError::Parse(format!("invalid identifier {name:?}")));
    }
    Ok(())
}

fn pin(name: &str, width: usize, i: usize) -> String {
    if width == 1 {
        name.to_owned()
    } else {
        format!("{name}[{i}]")
    }
}

impl Component {
    /// Start a new definition. Construction order determines the top-level
    /// bit order in the BLIF input and output lists.
    pub fn new(name: &str) -> Result<Self, HdlError> {
        identifier(name)?;
        // Bit handles from two independent builders must never alias. This
        // unique owner is local to the process and never enters the netlist.
        static NEXT_OWNER: AtomicU64 = AtomicU64::new(0);
        let owner = NEXT_OWNER.fetch_add(1, Ordering::Relaxed);
        Ok(Self {
            name: name.into(),
            owner,
            names: BTreeSet::new(),
            wires: Vec::new(),
            paths: BTreeMap::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            gates: Vec::new(),
            clock: None,
            registers: Vec::new(),
            customs: Vec::new(),
        })
    }

    fn reserve(&mut self, name: &str) -> Result<(), HdlError> {
        identifier(name)?;
        if !self.names.insert(name.into()) {
            return Err(HdlError::Parse(format!("duplicate name {name}")));
        }
        Ok(())
    }

    fn check(&self, bits: &[Bit]) -> Result<(), HdlError> {
        if bits.iter().any(|bit| bit.owner != self.owner) {
            return Err(HdlError::Parse(format!(
                "wire belongs to another component than {}",
                self.name
            )));
        }
        Ok(())
    }

    fn wire(&mut self, path: String) -> Bit {
        let bit = Bit {
            owner: self.owner,
            index: self.wires.len(),
        };
        self.paths.insert(path.clone(), bit);
        self.wires.push(path);
        bit
    }

    /// Add a scalar (width 1) or a vector input.
    pub fn input(&mut self, name: &str, width: usize) -> Result<Vec<Bit>, HdlError> {
        if width == 0 {
            return Err(HdlError::Parse(format!("empty input {name}")));
        }
        self.reserve(name)?;
        let bits: Vec<_> = (0..width).map(|i| self.wire(pin(name, width, i))).collect();
        self.inputs.push((name.into(), bits.clone()));
        Ok(bits)
    }

    /// Expose existing wires as a named output. Multiple ports may share a
    /// driver. The order of `bits` specifies the output bit order.
    pub fn output(&mut self, name: &str, bits: &[Bit]) -> Result<(), HdlError> {
        if bits.is_empty() {
            return Err(HdlError::Parse(format!("empty output {name}")));
        }
        self.check(bits)?;
        self.reserve(name)?;
        for (i, &bit) in bits.iter().enumerate() {
            self.paths.insert(pin(name, bits.len(), i), bit);
        }
        self.outputs.push((name.into(), bits.to_vec()));
        Ok(())
    }

    /// Evaluate a Boolean function once per assignment to build a lookup
    /// table. Use `[]` for a constant. Compose larger functions from these
    /// zero- to three-input gates.
    pub fn lut<const N: usize>(
        &mut self,
        name: &str,
        inputs: [Bit; N],
        f: impl Fn([bool; N]) -> bool,
    ) -> Result<Bit, HdlError> {
        if N > 3 {
            return Err(HdlError::Unsupported(format!(
                "LUT {name} has {N} inputs, maximum is 3"
            )));
        }
        self.check(&inputs)?;
        self.reserve(name)?;
        let mut table = 0;
        for m in 0..(1usize << N) {
            if f(std::array::from_fn(|i| m & (1 << i) != 0)) {
                table |= 1 << m;
            }
        }
        let output = self.wire(name.into());
        self.gates.push(Gate {
            inputs: inputs.to_vec(),
            output,
            table,
        });
        Ok(output)
    }

    fn check_clock(&self, clock: Bit) -> Result<(), HdlError> {
        if !self.inputs.iter().any(|(_, bus)| bus == &[clock]) {
            return Err(HdlError::Parse("clock must be a scalar input".into()));
        }
        if self.clock.is_some_and(|clk| clk != clock) {
            return Err(HdlError::Unsupported("multiple clock domains".into()));
        }
        Ok(())
    }

    /// Declare rising-edge state and return its current bits. All instances
    /// share one dedicated scalar clock input. Use [`Self::next`] to connect
    /// the data after building the logic that consumes the current bits.
    ///
    /// ```
    /// use nucleation_hdl::{components::Component, HdlError};
    /// let mut c = Component::new("toggle")?;
    /// let clock = c.input("clock", 1)?[0];
    /// let q = c.state("saved", clock, &[false])?;
    /// let d = c.lut("invert", [q[0]], |[b]| !b)?;
    /// c.next(&q, &[d])?;
    /// c.output("out", &q)?;
    /// assert!(c.blif()?.contains(".latch invert saved re clock 0"));
    /// # Ok::<(), HdlError>(())
    /// ```
    pub fn state(&mut self, name: &str, clock: Bit, init: &[bool]) -> Result<Vec<Bit>, HdlError> {
        if init.is_empty() {
            return Err(HdlError::Parse(format!("empty state {name}")));
        }
        self.check_clock(clock)?;
        self.reserve(name)?;
        self.clock = Some(clock);
        let q: Vec<_> = (0..init.len())
            .map(|i| self.wire(pin(name, init.len(), i)))
            .collect();
        self.registers.push(Register {
            q: q.clone(),
            init: init.to_vec(),
            next: Vec::new(),
        });
        Ok(q)
    }

    /// Bind the entire state bus once, in declaration order. A direct
    /// connection from a current bit to its own data input holds its value.
    pub fn next(&mut self, state: &[Bit], data: &[Bit]) -> Result<(), HdlError> {
        self.check(data)?;
        let reg = self
            .registers
            .iter_mut()
            .find(|r| r.q == state)
            .ok_or_else(|| HdlError::Parse("expected a complete local state bus".into()))?;
        let name = &self.wires[state[0].index];
        if !reg.next.is_empty() {
            return Err(HdlError::Parse(format!("state {name} already driven")));
        }
        if state.len() != data.len() {
            return Err(HdlError::Parse(format!(
                "state {name} expects {} bits, got {}",
                state.len(),
                data.len()
            )));
        }
        reg.next.extend_from_slice(data);
        Ok(())
    }

    /// Whether this definition or a nested instance has clocked state.
    pub fn is_sequential(&self) -> bool {
        self.clock.is_some()
    }

    /// Input port names and widths in declaration order, including the clock.
    pub fn input_ports(&self) -> impl Iterator<Item = (&str, usize)> {
        self.inputs
            .iter()
            .map(|(name, bits)| (name.as_str(), bits.len()))
    }

    /// Output port names and widths in declaration order.
    pub fn output_ports(&self) -> impl Iterator<Item = (&str, usize)> {
        self.outputs
            .iter()
            .map(|(name, bits)| (name.as_str(), bits.len()))
    }

    pub(crate) fn complete(&self) -> Result<(), HdlError> {
        if self.outputs.is_empty() {
            return Err(HdlError::Parse(format!("{} has no outputs", self.name)));
        }
        for reg in &self.registers {
            if reg.next.is_empty() {
                return Err(HdlError::Parse(format!(
                    "undriven state {}",
                    self.wires[reg.q[0].index]
                )));
            }
        }
        Ok(())
    }

    /// Inline a child definition at a named instance path. Every input
    /// must be connected exactly once, by name, to an equally wide bus.
    /// Binding errors leave the parent unchanged.
    pub fn instance<'a, B: AsRef<[Bit]>>(
        &mut self,
        name: &str,
        child: &Component,
        bindings: impl IntoIterator<Item = (&'a str, B)>,
    ) -> Result<Instance, HdlError> {
        child.complete()?;
        let mut unbound: BTreeMap<_, _> = child
            .inputs
            .iter()
            .map(|(n, bits)| (n.as_str(), bits))
            .collect();
        let mut map = BTreeMap::new();
        for (port, bus) in bindings {
            let pins = unbound.remove(port).ok_or_else(|| {
                HdlError::Parse(format!("unknown or duplicate input {name}.{port}"))
            })?;
            let bits = bus.as_ref();
            if bits.len() != pins.len() {
                return Err(HdlError::Parse(format!(
                    "input {name}.{port} expects {} bits, got {}",
                    pins.len(),
                    bits.len()
                )));
            }
            self.check(bits)?;
            map.extend(pins.iter().copied().zip(bits.iter().copied()));
        }
        if let Some((port, _)) = unbound.first_key_value() {
            return Err(HdlError::Parse(format!("undriven input {name}.{port}")));
        }
        let clock = child.clock.map(|clk| map[&clk]);
        if let Some(clk) = clock {
            self.check_clock(clk)?;
        }
        self.reserve(name)?;
        // A register cuts feedback. Allocate Q before mapping logic and
        // reconnect its data only when all child gates have been copied.
        if let Some(clk) = clock {
            self.clock = Some(clk);
            for q in child.registers.iter().flat_map(|r| &r.q) {
                map.insert(*q, self.wire(format!("{name}.{}", child.wires[q.index])));
            }
        }
        // Custom outputs come first because any gate may read them.
        for bit in child.customs.iter().flat_map(|c| &c.outputs).flat_map(|(_, bits)| bits) {
            map.insert(*bit, self.wire(format!("{name}.{}", child.wires[bit.index])));
        }
        // Gate arguments always refer to existing wires, so this single
        // pass is topological even for deeply nested components.
        for gate in &child.gates {
            let output = self.wire(format!("{name}.{}", child.wires[gate.output.index]));
            self.gates.push(Gate {
                inputs: gate.inputs.iter().map(|b| map[b]).collect(),
                output,
                table: gate.table,
            });
            map.insert(gate.output, output);
        }
        for reg in &child.registers {
            self.registers.push(Register {
                q: reg.q.iter().map(|b| map[b]).collect(),
                init: reg.init.clone(),
                next: reg.next.iter().map(|b| map[b]).collect(),
            });
        }
        for custom in &child.customs {
            self.customs.push(CustomInstance {
                name: format!("{name}.{}", custom.name),
                kind: custom.kind.clone(),
                inputs: custom
                    .inputs
                    .iter()
                    .map(|(p, bs)| (p.clone(), bs.iter().map(|b| map[b]).collect()))
                    .collect(),
                outputs: custom
                    .outputs
                    .iter()
                    .map(|(p, bs)| (p.clone(), bs.iter().map(|b| map[b]).collect()))
                    .collect(),
                params: custom.params.clone(),
            });
        }
        for (path, bit) in &child.paths {
            self.paths.insert(format!("{name}.{path}"), map[bit]);
        }
        let outputs = child
            .outputs
            .iter()
            .map(|(n, bits)| (n.clone(), bits.iter().map(|b| map[b]).collect()))
            .collect();
        Ok(Instance { outputs })
    }

    /// Instantiate a reusable custom hardware block without flattening it into
    /// gate-level BLIF. Use [`crate::synth::BoardSynthesizer`] to resolve `kind`
    /// via [`crate::synth::HardwareLibrary`] and autobuss it with [`crate::AutoBoardPlanner`].
    pub fn custom_instance<'a, B: AsRef<[Bit]>>(
        &mut self,
        name: &str,
        kind: &str,
        inputs: impl IntoIterator<Item = (&'a str, B)>,
        outputs: impl IntoIterator<Item = (&'a str, usize)>,
        params: BTreeMap<String, String>,
    ) -> Result<Instance, HdlError> {
        identifier(name)?;
        if kind.is_empty() {
            return Err(HdlError::Parse("custom instance kind must be non-empty".into()));
        }
        // The kind is one word of a `.subckt` line.
        if kind.contains(|c: char| c.is_whitespace() || c == '#') {
            return Err(HdlError::Parse(format!("invalid custom instance kind {kind:?}")));
        }
        let mut bound_in = Vec::new();
        let mut seen_in = BTreeSet::new();
        for (port, bus) in inputs {
            identifier(port)?;
            if !seen_in.insert(port.to_owned()) {
                return Err(HdlError::Parse(format!("duplicate input {name}.{port}")));
            }
            let bits = bus.as_ref();
            if bits.is_empty() {
                return Err(HdlError::Parse(format!("empty input {name}.{port}")));
            }
            self.check(bits)?;
            bound_in.push((port.to_owned(), bits.to_vec()));
        }
        let mut out_specs = Vec::new();
        let mut seen_out = BTreeSet::new();
        for (port, width) in outputs {
            identifier(port)?;
            if width == 0 {
                return Err(HdlError::Parse(format!("zero-width output {name}.{port}")));
            }
            if !seen_out.insert(port.to_owned()) {
                return Err(HdlError::Parse(format!("duplicate output {name}.{port}")));
            }
            out_specs.push((port.to_owned(), width));
        }
        if out_specs.is_empty() {
            return Err(HdlError::Parse(format!(
                "custom instance {name} requires at least one output port"
            )));
        }
        self.reserve(name)?;
        let mut out_map = BTreeMap::new();
        let mut out_vec = Vec::new();
        for (port, width) in out_specs {
            let bits: Vec<Bit> = (0..width)
                .map(|i| {
                    let net = format!("{name}.{}", pin(&port, width, i));
                    let bit = self.wire(net.clone());
                    self.paths.insert(net, bit);
                    bit
                })
                .collect();
            out_map.insert(port.clone(), bits.clone());
            out_vec.push((port, bits));
        }
        self.customs.push(CustomInstance {
            name: name.to_owned(),
            kind: kind.to_owned(),
            inputs: bound_in,
            outputs: out_vec,
            params,
        });
        Ok(Instance { outputs: out_map })
    }

    /// Custom (non-flattened) hardware instances declared in this component.
    pub fn custom_instances(&self) -> &[CustomInstance] {
        &self.customs
    }

    /// Component name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Resolve a hierarchical pin or gate path such as `left.y[0]`.
    /// Input and output aliases return the underlying driver.
    pub fn signal(&self, path: &str) -> Option<Bit> {
        self.paths.get(path).copied()
    }

    /// LUT inputs in declaration order. Inputs, state bits and wires
    /// belonging to another component have no local combinational driver.
    /// Output aliases and child gates use the same underlying bit IDs.
    pub fn gate_inputs(&self, output: Bit) -> Option<&[Bit]> {
        self.gates
            .iter()
            .find(|gate| gate.output == output)
            .map(|gate| gate.inputs.as_slice())
    }

    /// Get a wire's canonical driver name in the flattened BLIF.
    pub fn net_name(&self, bit: Bit) -> Result<&str, HdlError> {
        self.check(&[bit])?;
        Ok(&self.wires[bit.index])
    }

    /// Emit flat BLIF. Fails if the component contains non-flattened
    /// [`Self::custom_instance`] blocks — use [`Self::blif_hierarchical`] or
    /// [`crate::synth::BoardSynthesizer`] for designs with custom hardware.
    pub fn blif(&self) -> Result<String, HdlError> {
        if !self.customs.is_empty() {
            let names: Vec<&str> = self.customs.iter().map(|c| c.name.as_str()).collect();
            return Err(HdlError::Unsupported(format!(
                "component {} contains custom hardware instances ({}); use blif_hierarchical() or BoardSynthesizer instead of flat BLIF",
                self.name,
                names.join(", ")
            )));
        }
        self.emit_blif(false)
    }

    /// Emit hierarchical BLIF preserving [`Self::custom_instance`] blocks as
    /// `.subckt <kind> <formal>=<actual> ...` records so default HDL synthesis
    /// never flattens them.
    pub fn blif_hierarchical(&self) -> Result<String, HdlError> {
        self.emit_blif(true)
    }

    fn emit_blif(&self, allow_subckt: bool) -> Result<String, HdlError> {
        self.complete()?;
        let mut text = format!(".model {}\n.inputs", self.name);
        for (_, bus) in &self.inputs {
            for bit in bus {
                text.push(' ');
                text.push_str(&self.wires[bit.index]);
            }
        }
        text.push_str("\n.outputs");
        let mut aliases = String::new();
        for (name, bus) in &self.outputs {
            for (i, bit) in bus.iter().enumerate() {
                let out = pin(name, bus.len(), i);
                text.push(' ');
                text.push_str(&out);
                aliases.push_str(&format!(".names {} {out}\n1 1\n", self.wires[bit.index]));
            }
        }
        text.push('\n');
        for gate in &self.gates {
            text.push_str(".names");
            for bit in gate.inputs.iter().chain([&gate.output]) {
                text.push(' ');
                text.push_str(&self.wires[bit.index]);
            }
            text.push('\n');
            for m in 0..(1 << gate.inputs.len()) {
                if gate.table & (1 << m) != 0 {
                    for i in 0..gate.inputs.len() {
                        text.push(if m & (1 << i) == 0 { '0' } else { '1' });
                    }
                    if !gate.inputs.is_empty() {
                        text.push(' ');
                    }
                    text.push_str("1\n");
                }
            }
        }
        if allow_subckt {
            for custom in &self.customs {
                text.push_str(".subckt ");
                text.push_str(&custom.kind);
                for (port, bits) in &custom.inputs {
                    for (i, bit) in bits.iter().enumerate() {
                        text.push(' ');
                        text.push_str(&pin(port, bits.len(), i));
                        text.push('=');
                        text.push_str(&self.wires[bit.index]);
                    }
                }
                for (port, bits) in &custom.outputs {
                    for (i, bit) in bits.iter().enumerate() {
                        text.push(' ');
                        text.push_str(&pin(port, bits.len(), i));
                        text.push('=');
                        text.push_str(&self.wires[bit.index]);
                    }
                }
                text.push('\n');
            }
        }
        if let Some(clk) = self.clock {
            for reg in &self.registers {
                for ((q, d), &init) in reg.q.iter().zip(&reg.next).zip(&reg.init) {
                    text.push_str(&format!(
                        ".latch {} {} re {} {}\n",
                        self.wires[d.index],
                        self.wires[q.index],
                        self.wires[clk.index],
                        u8::from(init)
                    ));
                }
            }
        }
        text.push_str(&aliases);
        text.push_str(".end\n");
        Ok(text)
    }

    /// Compile with the same pin constraints and optimization path as
    /// [`crate::compile_blif_with_layout`].
    pub fn compile(&self, pins: &PortLayout) -> Result<Compiled, HdlError> {
        compile_blif_with_layout(&self.blif()?, &self.name, pins)
    }
}

mod simulation;
pub use simulation::Simulator;
