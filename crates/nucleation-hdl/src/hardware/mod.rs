//! Parametric hardware with a structural description and local physical implementations.
use crate::{components::Component, Build, HdlError};
use std::collections::BTreeMap;

mod alu;
mod arithmetic;
mod array;
mod banked;
mod barrel_display;
mod bitwise;
mod cache;
mod cache_phys;
mod cca;
mod clz;
mod control;
mod control_rom;
mod display;
mod feedback;
mod fwd_mux32;
mod infer;
mod inline_imm;
mod lookup;
mod memory;
mod mmio_barrel_display64;
mod mmio_display64;
mod mul32;
mod fp_mul;
mod multiplier;
mod mux;
mod oscillator;
mod parallel;
mod pipe_reg;
mod shifter;
pub mod staggered;
pub mod straight;
pub mod straight_ram;
mod strip;
mod vertical_bus;

pub use alu::Alu;
pub use banked::Banked;
pub use barrel_display::BarrelDisplay;
pub use bitwise::Bitwise;
pub use cache::Cache;
pub use cache_phys::CachePhys;
pub use cca::CarryCancelAdder;
pub use clz::Clz32;
pub use control_rom::ControlRom;
pub use display::ShiftDisplay;
pub use fwd_mux32::{FwdMux, FwdMux32, RegEq5};
pub use infer::InferredMemory;
pub use inline_imm::InlineImmGen32;
pub use lookup::Lookup;
pub use memory::Memory;
pub use mmio_barrel_display64::MmioBarrelDisplay64;
pub use mmio_display64::MmioDisplay64;
pub use mul32::{FoldedMul32, Mul24, Mul32};
pub use fp_mul::Fp32Mul;
pub use multiplier::Multiplier;
pub use mux::WordMux;
pub use oscillator::Oscillator;
pub use parallel::Parallel;
pub use pipe_reg::PipelineReg;
pub use shifter::BarrelShifter;
pub use strip::RegisterStrip;
pub use vertical_bus::VerticalBus;

/// Block coordinate in the component's local frame.
pub type Point = (i32, i32, i32);

/// Physical component with named buses. All bits are least significant first.
#[derive(Debug, Clone, Default)]
pub struct Tile {
    /// Blocks and any associated comparator state.
    pub build: Build,
    /// Lever contacts for each named input bus.
    pub inputs: BTreeMap<String, Vec<Point>>,
    /// Readable dust contacts for each output bus.
    pub outputs: BTreeMap<String, Vec<Point>>,
}

/// Pair a structural HDL component with a local, procedural implementation.
///
/// Pass `&hardware` to [`Component::instance`] to use the logical definition
/// inside a larger netlist. [`Self::tile`] emits the fixed internal layout
/// directly. The two representations share a checked interface.
pub struct Hardware {
    circuit: Component,
    generate: Box<dyn Fn() -> Result<Tile, HdlError> + Send + Sync>,
}

impl std::ops::Deref for Hardware {
    type Target = Component;
    fn deref(&self) -> &Self::Target {
        &self.circuit
    }
}

impl Hardware {
    /// Define a custom generator. Captured parameters may include other
    /// components. Geometry is generated lazily, once per call to `tile()`.
    pub fn new(
        circuit: Component,
        generate: impl Fn() -> Result<Tile, HdlError> + Send + Sync + 'static,
    ) -> Result<Self, HdlError> {
        circuit.complete()?;
        Ok(Self {
            circuit,
            generate: Box::new(generate),
        })
    }

    /// Decorate a generated tile while retaining its structural definition.
    /// This supports user-defined output hardware such as a lamp matrix.
    /// The port shape is rechecked on each call to [`Self::tile`].
    pub fn map_tile(
        self,
        transform: impl Fn(Tile) -> Result<Tile, HdlError> + Send + Sync + 'static,
    ) -> Self {
        let Self { circuit, generate } = self;
        Self {
            circuit,
            generate: Box::new(move || transform(generate()?)),
        }
    }

    /// Generate local geometry and verify that it implements the declared
    /// port shape. Use simulation to verify electrical behavior.
    pub fn tile(&self) -> Result<Tile, HdlError> {
        let tile = (self.generate)()?;
        tile.check(&self.circuit)?;
        Ok(tile)
    }
}

impl Tile {
    /// Require exact bus names and widths, distinct input levers and a
    /// physical contact for each bit. Output aliases are allowed.
    pub fn check(&self, circuit: &Component) -> Result<(), HdlError> {
        let mut used = std::collections::BTreeSet::new();
        for (kind, bus, ports) in [
            (
                "input",
                &self.inputs,
                circuit.input_ports().collect::<Vec<_>>(),
            ),
            ("output", &self.outputs, circuit.output_ports().collect()),
        ] {
            if bus.len() != ports.len() {
                return Err(HdlError::Layout(format!(
                    "expected {} {kind} ports, got {}",
                    ports.len(),
                    bus.len()
                )));
            }
            for (name, width) in ports {
                let points = bus
                    .get(name)
                    .ok_or_else(|| HdlError::Layout(format!("missing {kind} {name}")))?;
                if points.len() != width {
                    return Err(HdlError::Layout(format!(
                        "{kind} {name} needs {width} contacts, got {}",
                        points.len()
                    )));
                }
                for &p in points {
                    let state = self.build.cells.get(&p).ok_or_else(|| {
                        HdlError::Layout(format!("missing {kind} {name} at {p:?}"))
                    })?;
                    let block = state.split('[').next().unwrap();
                    if kind == "input" && (block != "minecraft:lever" || !used.insert(p)) {
                        return Err(HdlError::Layout(format!(
                            "expected a dedicated lever for {name} at {p:?}"
                        )));
                    }
                    if kind == "output" && block != "minecraft:redstone_wire" {
                        return Err(HdlError::Layout(format!(
                            "expected output dust for {name} at {p:?}"
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    /// Place a child at a block offset. Contacts and wire labels become
    /// `instance.port`. Comparator signals survive translation. A collision
    /// or coordinate overflow leaves the parent unchanged. The caller owns
    /// interconnect and electrical clearance between child instances.
    pub fn place(&mut self, instance: &str, child: &Tile, offset: Point) -> Result<(), HdlError> {
        if instance.is_empty() || instance.contains('.') {
            return Err(HdlError::Parse(format!("invalid instance {instance:?}")));
        }
        let qualify = |key: &str| format!("{instance}.{key}");
        let translate = |(x, y, z): Point| -> Result<Point, HdlError> {
            let overflow = || HdlError::Layout("tile coordinate overflow".into());
            Ok((
                x.checked_add(offset.0).ok_or_else(overflow)?,
                y.checked_add(offset.1).ok_or_else(overflow)?,
                z.checked_add(offset.2).ok_or_else(overflow)?,
            ))
        };
        if self
            .inputs
            .keys()
            .chain(self.outputs.keys())
            .any(|k| k.split('.').next() == Some(instance))
        {
            return Err(HdlError::Layout(format!("duplicate instance {instance}")));
        }
        for &p in child.build.cells.keys() {
            let at = translate(p)?;
            if self.build.cells.contains_key(&at) {
                return Err(HdlError::Layout(format!(
                    "collision placing {instance} at {at:?}"
                )));
            }
        }
        for &p in child
            .inputs
            .values()
            .chain(child.outputs.values())
            .flatten()
            .chain(child.build.labels.keys())
            .chain(child.build.comparator_outputs.keys())
        {
            if !child.build.cells.contains_key(&p) {
                return Err(HdlError::Layout(format!(
                    "missing cell at {p:?} in {instance}"
                )));
            }
        }
        // The preflight covered every translated coordinate.
        let at = |p| translate(p).unwrap();
        for (parent, buses) in [
            (&mut self.inputs, &child.inputs),
            (&mut self.outputs, &child.outputs),
        ] {
            for (name, points) in buses {
                parent.insert(qualify(name), points.iter().copied().map(at).collect());
            }
        }
        self.build.cells.extend(
            child
                .build
                .cells
                .iter()
                .map(|(&p, state)| (at(p), state.clone())),
        );
        self.build.labels.extend(
            child
                .build
                .labels
                .iter()
                .map(|(&p, label)| (at(p), qualify(label))),
        );
        self.build.comparator_outputs.extend(
            child
                .build
                .comparator_outputs
                .iter()
                .map(|(&p, &power)| (at(p), power)),
        );
        Ok(())
    }
}
