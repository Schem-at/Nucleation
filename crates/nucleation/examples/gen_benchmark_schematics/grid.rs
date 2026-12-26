//! A small block-level builder: everything the hand-built circuits need.
//!
//! Components sit on `y`, with a support block placed under them. Directions
//! name where the signal goes, not Minecraft's `facing` (which, for diodes,
//! points back at the input).

use nucleation::block_entity::BlockEntity;
use nucleation::block_position::BlockPosition;
use nucleation::utils::{NbtMap, NbtValue};
use nucleation::UniversalSchematic;
use std::collections::BTreeMap;
use std::path::Path;

pub type Pos = (i32, i32, i32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    N,
    S,
    E,
    W,
}

impl Dir {
    fn name(self) -> &'static str {
        match self {
            Dir::N => "north",
            Dir::S => "south",
            Dir::E => "east",
            Dir::W => "west",
        }
    }

    fn opposite(self) -> Dir {
        match self {
            Dir::N => Dir::S,
            Dir::S => Dir::N,
            Dir::E => Dir::W,
            Dir::W => Dir::E,
        }
    }
}

/// Items in a container: `(slot, id, count)`.
pub type Items = Vec<(u8, &'static str, u8)>;

#[derive(Debug, Clone, Default)]
pub struct Grid {
    pub cells: BTreeMap<Pos, String>,
    pub items: BTreeMap<Pos, Items>,
    /// Support block used from here on.
    pub base: &'static str,
}

impl Grid {
    pub fn new(base: &'static str) -> Self {
        Grid {
            base,
            ..Grid::default()
        }
    }

    pub fn put(&mut self, p: Pos, block: impl Into<String>) {
        let block = block.into();
        if let Some(old) = self.cells.insert(p, block.clone()) {
            assert_eq!(old, block, "two different blocks at {p:?}");
        }
    }

    /// Block with the support block below it, unless something is there.
    fn on_base(&mut self, (x, y, z): Pos, block: String) {
        let base = format!("minecraft:{}", self.base);
        self.cells.entry((x, y - 1, z)).or_insert(base);
        self.put((x, y, z), block);
    }

    pub fn block(&mut self, p: Pos) {
        self.put(p, format!("minecraft:{}", self.base));
    }

    /// Dust; its connections are filled in when the grid is finished.
    pub fn dust(&mut self, p: Pos) {
        self.on_base(
            p,
            "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]".into(),
        );
    }

    /// A straight run of dust, both ends included.
    pub fn run(&mut self, from: Pos, to: Pos) {
        let step = |a: i32, b: i32| (b - a).signum();
        let d = (step(from.0, to.0), step(from.1, to.1), step(from.2, to.2));
        let mut p = from;
        loop {
            if !self.cells.contains_key(&p) {
                self.dust(p);
            }
            if p == to {
                break;
            }
            p = (p.0 + d.0, p.1 + d.1, p.2 + d.2);
        }
    }

    pub fn lever(&mut self, p: Pos) {
        self.on_base(
            p,
            "minecraft:lever[face=floor,facing=north,powered=false]".into(),
        );
    }

    /// `delay` in redstone ticks, 1 to 4.
    pub fn repeater(&mut self, p: Pos, to: Dir, delay: u8) {
        self.on_base(
            p,
            format!(
                "minecraft:repeater[delay={delay},facing={},locked=false,powered=false]",
                to.opposite().name()
            ),
        );
    }

    pub fn comparator(&mut self, p: Pos, to: Dir, mode: &str) {
        self.on_base(
            p,
            format!(
                "minecraft:comparator[facing={},mode={mode},powered=false]",
                to.opposite().name()
            ),
        );
    }

    /// Wall torch hanging on the side of the block opposite `out`.
    pub fn torch(&mut self, p: Pos, out: Dir) {
        self.put(
            p,
            format!(
                "minecraft:redstone_wall_torch[facing={},lit=true]",
                out.name()
            ),
        );
    }

    pub fn barrel(&mut self, p: Pos) {
        self.put(p, "minecraft:barrel[facing=up,open=false]");
        self.items.insert(p, Items::new());
    }

    /// Copy another grid in, shifted.
    pub fn stamp(&mut self, other: &Grid, (dx, dy, dz): Pos) {
        let shift = |p: &Pos| (p.0 + dx, p.1 + dy, p.2 + dz);
        for (p, block) in &other.cells {
            self.put(shift(p), block.clone());
        }
        for (p, items) in &other.items {
            self.items.insert(shift(p), items.clone());
        }
    }

    /// Read the blocks of an existing build, moved so its corner is the origin.
    pub fn from_schem(path: &Path) -> Result<Self, String> {
        let schem = load(path)?;
        let mut grid = Grid::new("stone");
        for (p, block) in schem.iter_blocks() {
            if block.name != "minecraft:air" {
                grid.cells.insert((p.x, p.y, p.z), block.to_string());
            }
        }
        Ok(grid)
    }

    pub fn schematic(&self, name: &str) -> UniversalSchematic {
        let mut schem = UniversalSchematic::new(name.to_string());
        for (&(x, y, z), block) in &self.cells {
            schem
                .set_block_from_string(x, y, z, block)
                .unwrap_or_else(|e| panic!("{block}: {e}"));
        }
        for (&(x, y, z), items) in &self.items {
            let name = self.cells[&(x, y, z)].split('[').next().unwrap_or_default();
            let mut entity = BlockEntity::new(name.to_string(), (x, y, z));
            let items = items.iter().map(|&(slot, id, count)| {
                let mut item = NbtMap::new();
                item.insert("Slot".to_string(), NbtValue::Byte(slot as i8));
                item.insert("id".to_string(), NbtValue::String(id.to_string()));
                item.insert("count".to_string(), NbtValue::Int(count.into()));
                NbtValue::Compound(item)
            });
            entity
                .nbt_mut()
                .insert("Items".to_string(), NbtValue::List(items.collect()));
            schem.set_block_entity(BlockPosition { x, y, z }, entity);
        }
        schem.fix_redstone_connectivity();
        schem
    }
}

/// Load a `.schem` and move its minimum corner to the origin.
pub fn load(path: &Path) -> Result<UniversalSchematic, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let schem = UniversalSchematic::from_schematic(&bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let (x, y, z) = schem.get_bounding_box().min;
    let mut moved = UniversalSchematic::new(
        path.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
    );
    for (p, block) in schem.iter_blocks() {
        if block.name != "minecraft:air" {
            moved.set_block(p.x - x, p.y - y, p.z - z, block);
        }
    }
    for mut entity in schem.get_block_entities_as_list() {
        let (ex, ey, ez) = entity.position;
        entity.position = (ex - x, ey - y, ez - z);
        let at = entity.position;
        moved.set_block_entity(
            BlockPosition {
                x: at.0,
                y: at.1,
                z: at.2,
            },
            entity,
        );
    }
    Ok(moved)
}
