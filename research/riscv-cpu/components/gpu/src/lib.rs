use nucleation_hdl::pla::{repeater, DUST, LEVER_OFF, TORCH};
use std::collections::BTreeMap;
mod display;
pub use display::*;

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
const ROCK: &str = "minecraft:stone";
const GLASS: &str = "minecraft:glass";
impl BuiltTile {
    pub fn export(
        &self,
        path: impl AsRef<std::path::Path>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut s = nucleation::UniversalSchematic::new(self.name.clone());
        let lo = self
            .blocks
            .keys()
            .fold((i32::MAX, i32::MAX, i32::MAX), |(a, b, c), &(x, y, z)| {
                (a.min(x), b.min(y), c.min(z))
            });
        s.default_region = nucleation::Region::new("Main".into(), lo, self.dims);
        for (&(x, y, z), state) in &self.blocks {
            s.set_block_from_string(x, y, z, state)?;
        }
        std::fs::write(path, s.to_schematic()?)?;
        Ok(())
    }
    fn put(&mut self, p: Point, s: impl Into<String>) {
        let s = s.into();
        let support = s == GLASS || s == ROCK;
        if let Some(old) = self.blocks.insert(p, s) {
            assert!(
                support && old == self.blocks[&p],
                "overlap at {p:?} with {old}"
            );
        }
    }
    fn floor(&mut self, (x, y, z): Point, s: impl Into<String>) {
        self.put((x, y, z), s);
        if !self
            .blocks
            .get(&(x, y - 1, z))
            .is_some_and(|s| s.starts_with("minecraft:observer") || s == ROCK)
        {
            self.put((x, y - 1, z), GLASS);
        }
    }
    fn wire(&mut self, p: Point) {
        self.floor(p, DUST)
    }
    fn rep(&mut self, p: Point, from: &str) {
        self.floor(p, repeater(from))
    }
    fn inv(&mut self, p: Point, to: &str) {
        self.put(
            p,
            format!("minecraft:redstone_wall_torch[facing={to},lit=true]"),
        )
    }
    fn input(&mut self, name: &str, p: Point) {
        self.inputs.entry(name.into()).or_default().push(p);
        self.floor(p, LEVER_OFF)
    }
    fn finish(mut self, name: &str, latency_gt: u32) -> Self {
        self.name = name.to_string();
        self.latency_gt = latency_gt;
        let mut lo = [i32::MAX; 3];
        let mut hi = [i32::MIN; 3];
        for &(x, y, z) in self.blocks.keys() {
            for (i, v) in [x, y, z].into_iter().enumerate() {
                lo[i] = lo[i].min(v);
                hi[i] = hi[i].max(v);
            }
        }
        self.dims = (hi[0] - lo[0] + 1, hi[1] - lo[1] + 1, hi[2] - lo[2] + 1);
        self
    }
}
mod fold;
mod mmio;
pub use mmio::*;
mod line;
mod slice;
pub use line::*;
mod product;
pub use product::*;
mod table;
pub use table::*;
mod read;
mod regs;
mod stack;
fn integrated() -> BuiltTile {
    let mut a = slice::Board::new();
    a.registers();
    let (mut b, mut c) = a.lower();
    b.raster();
    b.lift(&mut c, 0);
    b.sext(39, 32, 40, 40);
    b.sext(51, 32, 40, 52);
    b.product(39, 40);
    b.lift(&mut c, 53);
    b.lift(&mut c, 54);
    c.readout();
    for (i, k) in [
        (1, "px"),
        (34, "py"),
        (36, "color"),
        (37, "clear"),
        (38, "plot"),
    ] {
        b.output(i, b.m(i), k)
    }
    let mut t = BuiltTile::default();
    for (brd, h) in [(a, 0), (b, 76), (c, 160)] {
        stack::mount(&mut t, brd, h)
    }
    // Last two repeaters before the transverse busy OR. Preserve the
    // existing CPU attachment positions as well as exposing named taps.
    for (name, z) in [("drawing", -240), ("multiplying", -24)] {
        let p = (-78, 168, z);
        assert!(t.blocks[&p].starts_with("minecraft:repeater"));
        t.outputs.insert(name.into(), vec![p]);
    }
    t.finish("combined", HALF_GT as u32)
}
