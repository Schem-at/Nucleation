//! Physical RV32I datapath. Coordinates are (east, up, south).
use nucleation::UniversalSchematic;
use std::collections::BTreeMap;

mod barrel;
mod circuit;
mod compare;
mod gates;
mod layout;
mod output;
mod select;
mod word;
pub use circuit::build_alu_32;

pub type Point = (i32, i32, i32);
#[derive(Clone, Debug)]
pub struct PortPin {
    pub pos: Point,
    pub facing: &'static str,
}

#[derive(Default, Debug)]
pub struct BuiltTile {
    pub name: String,
    pub blocks: BTreeMap<Point, String>,
    pub inputs: BTreeMap<String, Vec<Point>>,
    pub outputs: BTreeMap<String, Vec<Point>>,
    pub latency_gt: u32,
    pub dims: Point,
}

impl BuiltTile {
    // Set the actual dust shapes and powered states, including initial BEQ
    // and zero, before exporting or composing with the next tile.
    fn bake(mut self) -> Self {
        use mc_tick::{embed::SimulationBuilder, Bounds, Pos};
        let (w, h, d) = self.dims;
        let mut builder = SimulationBuilder::new(Bounds::new(
            Pos::new(-2, -2, -2),
            Pos::new(w + 1, h + 1, d + 1),
        ));
        for (&(x, y, z), s) in &self.blocks {
            builder.set_block(Pos::new(x, y, z), s);
        }
        let mut sim = builder.build().expect("vanilla blocks");
        sim.discard_recording();
        sim.settle();
        sim.run_until_quiescent(2 * u64::from(self.latency_gt));
        assert!(sim.is_quiescent());
        // The idle state needs no nonzero comparator block entities.
        assert!(sim.comparator_outputs().values().all(|&v| v == 0));
        for (&(x, y, z), s) in &mut self.blocks {
            let state = sim.world().get(Pos::new(x, y, z));
            let baked = sim.registry().descriptor(state).unwrap();
            assert_eq!(
                s.split('[').next(),
                baked.split('[').next(),
                "block lost at {x},{y},{z}"
            );
            if baked != s {
                *s = baked.into();
            }
        }
        self
    }

    /// Sponge schematic bytes, using the same local coordinates as the pin maps.
    pub fn schem(&self) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut s = UniversalSchematic::new(self.name.clone());
        s.metadata.mc_version = Some(3955); // Java 1.21.1
        for (&(x, y, z), state) in &self.blocks {
            s.set_block_from_string(x, y, z, state)?;
        }
        Ok(nucleation::formats::schematic::to_schematic(&s)?)
    }
}
