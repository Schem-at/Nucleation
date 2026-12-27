//! Building larger circuits out of ones the first generator already makes.

use crate::circuit::Circuit;
use crate::grid::{Grid, Pos};
use nucleation::block_position::BlockPosition;
use nucleation::UniversalSchematic;

/// The hand-built analog entry of that name in the first generator.
pub fn example(name: &str) -> Result<Circuit, String> {
    let entry = crate::analog::ALL.iter().find(|(entry, _)| *entry == name);
    entry.ok_or_else(|| format!("no example {name}"))?.1()
}

/// `at` moved by every offset.
pub fn shift(offsets: &[Pos], at: Pos) -> Vec<Pos> {
    let add = |o: &Pos| (o.0 + at.0, o.1 + at.1, o.2 + at.2);
    offsets.iter().map(add).collect()
}

/// Copies of a build, containers included.
pub fn repeat(name: &str, machine: &UniversalSchematic, offsets: &[Pos]) -> UniversalSchematic {
    let mut all = UniversalSchematic::new(name.to_string());
    for &(dx, dy, dz) in offsets {
        for (p, block) in machine.iter_blocks() {
            if block.name != "minecraft:air" {
                all.set_block(p.x + dx, p.y + dy, p.z + dz, block);
            }
        }
        for mut entity in machine.get_block_entities_as_list() {
            let (x, y, z) = entity.position;
            let (x, y, z) = (x + dx, y + dy, z + dz);
            entity.position = (x, y, z);
            all.set_block_entity(BlockPosition { x, y, z }, entity);
        }
    }
    all
}

impl Grid {
    /// The blocks of a build, without the contents of its containers.
    pub fn from_machine(machine: &UniversalSchematic) -> Self {
        let mut grid = Grid::new("stone");
        for (p, block) in machine.iter_blocks() {
            if block.name != "minecraft:air" {
                grid.cells.insert((p.x, p.y, p.z), block.to_string());
            }
        }
        grid
    }
}
