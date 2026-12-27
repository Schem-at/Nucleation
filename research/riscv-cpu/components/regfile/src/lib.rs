//! Physical RV32I storage tiles. All timing constants are in game ticks.
use std::collections::BTreeMap;

use mc_tick::{intern_companions, register_all, Bounds, Pos, Simulation};
use nucleation::{formats::schematic, UniversalSchematic};

mod pc;
mod regfile;
mod tower;
pub use pc::*;
pub use regfile::*;
use tower::{tower, trim};

/// Verified input setup time before the rising edge.
pub const SETUP_GT: u32 = 32;
/// Width of the clock strobe for the level-sensitive latches.
pub const CLOCK_HIGH_GT: u32 = 8;

pub type Point = (i32, i32, i32);

pub struct PortPin {
    pub pos: Point,
    pub facing: &'static str,
}

pub struct BuiltTile {
    pub name: String,
    pub blocks: BTreeMap<Point, String>,
    pub inputs: BTreeMap<String, Vec<Point>>,
    pub outputs: BTreeMap<String, Vec<Point>>,
    pub latency_gt: u32,
    pub dims: Point,
}

const GLASS: &str = "minecraft:glass";
const SOLID: &str = "minecraft:blue_concrete";
const DUST: &str = "minecraft:redstone_wire[east=side,north=side,power=0,south=side,west=side]";
const EAST: &str = "west"; // Diode block states specify where the input comes from.
const WEST: &str = "east";
fn along_z(sign: i32) -> &'static str {
    if sign > 0 {
        "north"
    } else {
        "south"
    }
}

pub fn pos((x, y, z): Point) -> Pos {
    Pos::new(x, y, z)
}

impl BuiltTile {
    fn new(name: &str, latency_gt: u32) -> Self {
        Self {
            name: name.into(),
            blocks: BTreeMap::new(),
            inputs: BTreeMap::new(),
            outputs: BTreeMap::new(),
            latency_gt,
            dims: (0, 0, 0),
        }
    }
    fn put(&mut self, p: Point, block: &str) {
        assert!(
            self.blocks.insert(p, block.into()).is_none(),
            "overlap at {p:?} placing {block}"
        );
    }
    fn floor(&mut self, (x, y, z): Point, block: &str) {
        self.put((x, y - 1, z), GLASS);
        self.put((x, y, z), block);
    }
    fn wire(&mut self, p: Point) {
        self.floor(p, DUST);
    }
    fn rep(&mut self, p: Point, from: &str, d: i32) {
        assert!((1..=4).contains(&d));
        self.floor(
            p,
            &format!("minecraft:repeater[facing={from},delay={d},locked=false,powered=false]"),
        );
    }
    fn sub(&mut self, p: Point, from: &str) {
        self.floor(
            p,
            &format!("minecraft:comparator[facing={from},mode=subtract,powered=false]"),
        );
    }
    fn torch(&mut self, p: Point, facing: &str) {
        self.put(
            p,
            &format!("minecraft:redstone_wall_torch[facing={facing},lit=true]"),
        );
    }
    fn input(&mut self, name: &str, p: Point) {
        self.inputs.entry(name.into()).or_default().push(p);
        self.floor(p, "minecraft:lever[face=floor,facing=east,powered=false]");
    }
    fn output(&mut self, name: &str, p: Point, from: &str) {
        self.outputs.entry(name.into()).or_default().push(p);
        self.rep(p, from, 1);
    }

    /// Settle the actual blocks including dust shapes, lit torches and side locks.
    pub fn simulation(&self) -> Simulation {
        let (w, h, d) = self.dims;
        let mut sim = Simulation::new(Bounds::new(
            Pos::new(-3, -3, -3),
            Pos::new(w + 3, h + 3, d + 3),
        ));
        let mut placed = Vec::new();
        let mut palette = BTreeMap::new();
        for (&p, s) in &self.blocks {
            let id = *palette
                .entry(s)
                .or_insert_with(|| sim.registry_mut().intern(s).unwrap());
            placed.push((pos(p), id));
        }
        intern_companions(sim.registry_mut());
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
        assert!(sim.unknown_report().is_none());
        placed.sort_by_key(|(p, _)| p.y);
        let world = sim.world_mut();
        let order: Vec<_> = placed
            .into_iter()
            .map(|(p, id)| {
                world.set(p, id);
                p
            })
            .collect();
        sim.place_on_place(&order);
        sim.settle_with_order(&order);
        sim.run_until_quiescent(512);
        assert!(
            sim.is_quiescent(),
            "{} pending {:?}, refusal {:?}",
            self.name,
            sim.pending_ticks(),
            sim.refusal()
        );
        sim
    }

    fn finish(mut self) -> Self {
        let mut lo = (i32::MAX, i32::MAX, i32::MAX);
        let mut hi = (i32::MIN, i32::MIN, i32::MIN);
        for &(x, y, z) in self.blocks.keys() {
            lo = (lo.0.min(x), lo.1.min(y), lo.2.min(z));
            hi = (hi.0.max(x), hi.1.max(y), hi.2.max(z));
        }
        let shift = |(x, y, z): Point| (x - lo.0, y - lo.1, z - lo.2);
        self.dims = shift((hi.0 + 1, hi.1 + 1, hi.2 + 1));
        self.blocks = self
            .blocks
            .into_iter()
            .map(|(p, b)| (shift(p), b))
            .collect();
        for p in self
            .inputs
            .values_mut()
            .chain(self.outputs.values_mut())
            .flatten()
        {
            *p = shift(*p);
        }
        let sim = self.simulation();
        for (&p, state) in &mut self.blocks {
            let actual = sim.registry().descriptor(sim.world().get(pos(p))).unwrap();
            assert_eq!(
                state.split('[').next(),
                actual.split('[').next(),
                "lost block at {p:?}"
            );
            *state = actual.into();
        }
        self
    }

    pub fn schem(&self) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut s = UniversalSchematic::new(self.name.clone());
        s.metadata.mc_version = Some(3953); // Java 1.21
        s.set_default_region(nucleation::Region::new(
            self.name.clone(),
            (0, 0, 0),
            self.dims,
        ));
        for (&(x, y, z), state) in &self.blocks {
            s.set_block_from_string(x, y, z, state)?;
        }
        Ok(schematic::to_schematic(&s)?)
    }
}
