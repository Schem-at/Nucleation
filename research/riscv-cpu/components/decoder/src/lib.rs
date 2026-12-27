//! Standalone ASTRA instruction tiles. Coordinates are local, buses LSB first.
mod decoder;
mod immediate;
mod layout;

use mc_tick::{embed::SimulationBuilder, Bounds, Pos, Simulation};
use nucleation::{formats::schematic, UniversalSchematic};
use std::{collections::BTreeMap, error::Error, path::Path};

pub type Point = (i32, i32, i32);

#[derive(Clone, Copy, Debug)]
pub struct PortPin {
    pub pos: Point,
    pub facing: &'static str,
}

#[derive(Debug)]
pub struct BuiltTile {
    pub name: String,
    pub blocks: BTreeMap<Point, String>,
    pub inputs: BTreeMap<String, Vec<Point>>,
    pub outputs: BTreeMap<String, Vec<Point>>,
    pub latency_gt: u32,
    pub dims: Point,
}

impl BuiltTile {
    /// Load the actual blocks and let vanilla neighbour updates settle.
    pub fn simulation(&self) -> Simulation {
        let (x, y, z) = self.dims;
        let mut builder = SimulationBuilder::new(Bounds::new(
            Pos::new(-2, -2, -2),
            Pos::new(x + 1, y + 1, z + 1),
        ));
        for (&(x, y, z), state) in &self.blocks {
            builder.set_block(Pos::new(x, y, z), state);
        }
        let mut sim = builder.build().unwrap();
        sim.settle();
        sim.run_until_quiescent(128);
        assert!(sim.is_quiescent());
        sim
    }

    /// Save the same states and origin used for simulation.
    pub fn export_schem(&self, path: impl AsRef<Path>) -> Result<(), Box<dyn Error>> {
        let mut schematic = UniversalSchematic::new(self.name.clone());
        for (&(x, y, z), state) in &self.blocks {
            schematic.set_block_from_string(x, y, z, state)?;
        }
        std::fs::write(path, schematic::to_schematic(&schematic)?)?;
        Ok(())
    }
}

pub fn build_rv32i_decoder() -> BuiltTile {
    layout::build("rv32i_decoder", decoder::PLAN, 52)
}

pub fn build_imm_gen() -> BuiltTile {
    layout::build("imm_gen", immediate::PLAN, 44)
}
