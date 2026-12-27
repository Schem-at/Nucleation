//! Open any Anvil world, find every chest that carries a spec, and lift each
//! plot out of the chunks as a runnable structure.
//!
//! No coordinate list exists anywhere: the chests *are* the index.

use std::collections::BTreeMap;
use std::path::Path;

use mc_tick::{Pos, Structure};
use quartz_nbt::{NbtCompound, NbtList, NbtTag};

use super::anvil::{list, state_nbt, AnvilWorld};
use super::book::books_in;
use super::spec::{self, for_each_cell, sub, PlotSpec};
use crate::eval::GROUND;

/// What the ground around a plot is laid with; any inert full block would do.
const GROUND_BLOCK: &str = "minecraft:smooth_stone";

/// Everything a world's chests declare.
#[derive(Debug)]
pub struct Scan {
    /// The version the save was last written by.
    pub data_version: i32,
    /// Runnable plots, by id.
    pub plots: Vec<Plot>,
    /// Chests that claim to hold a spec and do not parse, with why.
    pub broken: Vec<([i32; 3], String)>,
}

/// One plot: its spec and the blocks standing in its box.
#[derive(Debug)]
pub struct Plot {
    /// What the book says.
    pub spec: PlotSpec,
    /// The box as a structure template, air included — the exact NBT a
    /// structure block would save.
    pub template: NbtCompound,
    /// The book's text, as read.
    pub book: String,
    /// Non-air states by plot-relative cell.
    blocks: BTreeMap<[i32; 3], String>,
    /// The cells around the box, level with its floor, that have a block.
    ground: Vec<[i32; 3]>,
}

impl Plot {
    /// The state saved at a plot-relative cell; air outside the box.
    pub fn block(&self, cell: [i32; 3]) -> String {
        self.blocks
            .get(&cell)
            .cloned()
            .unwrap_or_else(|| "minecraft:air".to_string())
    }

    /// `(cell, before, after)` for every cell that differs from `older`.
    pub fn changed_blocks(&self, older: &Self) -> Vec<([i32; 3], String, String)> {
        let cells: std::collections::BTreeSet<_> =
            older.blocks.keys().chain(self.blocks.keys()).collect();
        cells
            .into_iter()
            .map(|cell| (*cell, older.block(*cell), self.block(*cell)))
            .filter(|(_, was, now)| was != now)
            .collect()
    }

    /// The plot as mc-tick reads structures. `Err` names what it refuses.
    pub fn structure(&self) -> Result<Structure, String> {
        Structure::parse(&snbt(&NbtTag::Compound(self.template.clone()))).map_err(|e| e.to_string())
    }

    /// [`Self::structure`] on the ground it stands on. The world goes on past a
    /// plot's box, and water looks for a drop up to five blocks away: without
    /// this it would find one at the edge of the box, where the world has none.
    ///
    /// Only the floor is laid, as plain stone. What stands on it out there, a
    /// chest or the next plot, is no part of this one.
    pub fn grounded_structure(&self) -> Result<Structure, String> {
        let mut structure = self.structure()?;
        let stone = structure.palette.len();
        structure.palette.push(GROUND_BLOCK.to_string());
        let ground = self.ground.iter();
        structure
            .blocks
            .extend(ground.map(|&[x, y, z]| (Pos::new(x, y, z), stone)));
        Ok(structure)
    }

    /// The plot's structure template encoded as uncompressed Java NBT bytes,
    /// preserving blocks, block entities, and entities for rendering or export.
    pub fn template_nbt_bytes(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        quartz_nbt::io::write_nbt(&mut out, None, &self.template, quartz_nbt::io::Flavor::Uncompressed)
            .map_err(|e| format!("encoding plot template NBT: {e}"))?;
        Ok(out)
    }
}

/// Scan the world saved at `dir`.
pub fn scan(dir: &Path) -> Result<Scan, String> {
    scan_world(&AnvilWorld::open(dir)?)
}

/// Scan a world already in memory.
pub fn scan_world(world: &AnvilWorld) -> Result<Scan, String> {
    let mut out = Scan {
        data_version: world.data_version(),
        plots: Vec::new(),
        broken: Vec::new(),
    };
    let mut seen: BTreeMap<String, [i32; 3]> = BTreeMap::new();
    for (chest, nbt) in world.block_entities() {
        let text = books_in(nbt).join("\n");
        if !spec::is_spec(&text) {
            continue;
        }
        let parsed = spec::parse(&text, chest, &|pos| world.block(pos).to_string());
        match parsed {
            Err(why) => out.broken.push((chest, why)),
            Ok(spec) => match seen.insert(spec.id.clone(), chest) {
                Some(first) => out.broken.push((
                    chest,
                    format!(
                        "id {:?} is already taken by the chest at {first:?}",
                        spec.id
                    ),
                )),
                None => {
                    let template = lift(world, &spec, out.data_version);
                    let mut blocks = BTreeMap::new();
                    for_each_cell(spec.region, |pos| {
                        let state = world.block(pos);
                        if state != "minecraft:air" {
                            blocks.insert(sub(pos, spec.origin()), state.to_string());
                        }
                    });
                    let ground = ground(world, &spec);
                    out.plots.push(Plot {
                        spec,
                        template,
                        book: text,
                        blocks,
                        ground,
                    });
                }
            },
        }
    }
    if out.plots.is_empty() && out.broken.is_empty() {
        return Err("no oracle spec chests in this world".to_string());
    }
    out.plots.sort_by(|a, b| a.spec.id.cmp(&b.spec.id));
    Ok(out)
}

/// The cells level with the plot's floor and within [`GROUND`] of its box that
/// hold a block.
fn ground(world: &AnvilWorld, spec: &PlotSpec) -> Vec<[i32; 3]> {
    let [low, high] = spec.region;
    let around = [
        [low[0] - GROUND, low[1], low[2] - GROUND],
        [high[0] + GROUND, low[1], high[2] + GROUND],
    ];
    let mut cells = Vec::new();
    for_each_cell(around, |pos| {
        let inside = [0, 2].iter().all(|&i| (low[i]..=high[i]).contains(&pos[i]));
        if !inside && world.block(pos) != "minecraft:air" {
            cells.push(sub(pos, spec.origin()));
        }
    });
    cells
}

fn lift(world: &AnvilWorld, spec: &PlotSpec, data_version: i32) -> NbtCompound {
    let origin = spec.origin();
    let mut palette: Vec<String> = Vec::new();
    let mut blocks: Vec<NbtCompound> = Vec::new();
    for_each_cell(spec.region, |pos| {
        let state = world.block(pos);
        let index = palette.iter().position(|s| s == state).unwrap_or_else(|| {
            palette.push(state.to_string());
            palette.len() - 1
        });
        let mut block = NbtCompound::new();
        block.insert("pos", ints(sub(pos, origin)));
        block.insert("state", index as i32);
        if let Some(entity) = world.block_entity(pos) {
            let mut nbt = NbtCompound::new();
            for (key, value) in entity.inner() {
                if !matches!(key.as_str(), "x" | "y" | "z" | "keepPacked") {
                    nbt.insert(key.as_str(), value.clone());
                }
            }
            // An empty container and a container nobody described are the same
            // thing in a save, but not to the engine.
            let name = state.split('[').next().unwrap_or(state);
            if mc_tick::vanilla::container_slots(name).is_some() && !nbt.contains_key("Items") {
                nbt.insert("Items", NbtList::new());
            }
            block.insert("nbt", nbt);
        }
        blocks.push(block);
    });

    let [low, high] = spec.region;
    let chunks = (low[0] >> 4..=high[0] >> 4)
        .flat_map(|cx| (low[2] >> 4..=high[2] >> 4).map(move |cz| (cx, cz)));
    let entities = chunks
        .filter_map(|at| world.chunks.get(&at))
        .flat_map(|chunk| &chunk.entities)
        .filter_map(|nbt| {
            let Some(NbtTag::List(pos)) = nbt.inner().get("Pos") else {
                return None;
            };
            let at: Vec<f64> = pos.iter_map::<f64>().filter_map(Result::ok).collect();
            let inside = at.len() == 3
                && (0..3).all(|i| at[i] >= f64::from(low[i]) && at[i] < f64::from(high[i] + 1));
            inside.then(|| {
                let mut relative = NbtList::new();
                for i in 0..3 {
                    relative.push(at[i] - f64::from(origin[i]));
                }
                let mut entity = NbtCompound::new();
                entity.insert("pos", relative);
                entity.insert(
                    "blockPos",
                    ints(std::array::from_fn(|i| at[i].floor() as i32 - origin[i])),
                );
                entity.insert("nbt", nbt.clone());
                entity
            })
        });

    let mut template = NbtCompound::new();
    template.insert("DataVersion", data_version);
    template.insert("size", ints(spec.size()));
    template.insert("entities", list(entities.collect::<Vec<_>>()));
    template.insert(
        "palette",
        list(palette.iter().map(|state| state_nbt(state))),
    );
    template.insert("blocks", list(blocks));
    template
}

fn ints(values: [i32; 3]) -> NbtList {
    let mut out = NbtList::new();
    for value in values {
        out.push(value);
    }
    out
}

/// SNBT with every string quoted, which is what mc-tick's reader wants and
/// `quartz_nbt`'s writer does not do.
pub(crate) fn snbt(tag: &NbtTag) -> String {
    let join = |items: Vec<String>| items.join(",");
    let quote = |text: &str| {
        let text = text
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n");
        format!("\"{text}\"")
    };
    match tag {
        NbtTag::String(text) => quote(text),
        NbtTag::List(items) => format!("[{}]", join(items.iter().map(snbt).collect())),
        NbtTag::Compound(map) => {
            let fields = map
                .inner()
                .iter()
                .map(|(k, v)| format!("{}:{}", quote(k), snbt(v)));
            format!("{{{}}}", join(fields.collect()))
        }
        other => other.to_snbt(),
    }
}
