//! The block map every slimestone tool reads, and the rigid motions over it.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use mc_tick::{
    register_all, BehaviourTable, Bounds, Dir, Movability, Pos, StateId, StateRegistry, Structure,
    VanillaRules, World,
};
use serde::{Deserialize, Serialize};

/// A block position as `[x, y, z]`, the shape every report serialises.
pub type Cell = [i32; 3];

/// Why a slimestone tool could not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlimestoneError {
    /// IR text or JSON that does not follow the notation.
    Parse {
        /// One-based line, or zero when the problem is not on one line.
        line: usize,
        /// What was wrong.
        reason: String,
    },
    /// No piston stands where one was asked for.
    NotAPiston(Cell),
    /// The simulator has no behaviour for some block, so a verdict would be a guess.
    Unsupported(String),
    /// A module cannot be built from the arguments given.
    InvalidModule(String),
    /// A solver looked and found no answer.
    Unsolvable(String),
}

impl std::fmt::Display for SlimestoneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parse { line: 0, reason } => write!(f, "slime IR: {reason}"),
            Self::Parse { line, reason } => write!(f, "slime IR line {line}: {reason}"),
            Self::NotAPiston(p) => write!(f, "no piston at {p:?}"),
            Self::Unsupported(what) => write!(f, "cannot simulate: {what}"),
            Self::InvalidModule(what) => write!(f, "invalid module: {what}"),
            Self::Unsolvable(why) => write!(f, "no solution: {why}"),
        }
    }
}

impl std::error::Error for SlimestoneError {}

pub(crate) fn cell(pos: Pos) -> Cell {
    [pos.x, pos.y, pos.z]
}

pub(crate) fn pos(cell: Cell) -> Pos {
    Pos::new(cell[0], cell[1], cell[2])
}

pub(crate) fn step(from: Cell, dir: Dir) -> Cell {
    let (x, y, z) = dir.delta();
    [from[0] + x, from[1] + y, from[2] + z]
}

/// The direction a `facing` value names.
pub fn parse_dir(name: &str) -> Option<Dir> {
    mc_tick::ALL_DIRS.into_iter().find(|d| d.name() == name)
}

/// `name` and sorted `key=value` pairs of a descriptor.
pub(crate) fn split_descriptor(text: &str) -> (&str, Vec<(&str, &str)>) {
    let text = text.trim();
    let Some((name, rest)) = text.split_once('[') else {
        return (text, Vec::new());
    };
    let mut props: Vec<(&str, &str)> = rest
        .trim_end_matches(']')
        .split(',')
        .filter_map(|pair| pair.split_once('='))
        .map(|(k, v)| (k.trim(), v.trim()))
        .collect();
    props.sort_unstable();
    (name.trim(), props)
}

pub(crate) fn prop<'a>(descriptor: &'a str, key: &str) -> Option<&'a str> {
    split_descriptor(descriptor).1.into_iter().find(|(k, _)| *k == key).map(|(_, v)| v)
}

pub(crate) fn facing(descriptor: &str) -> Option<Dir> {
    prop(descriptor, "facing").and_then(parse_dir)
}

pub(crate) fn name(descriptor: &str) -> &str {
    descriptor.split('[').next().unwrap_or(descriptor)
}

/// `Some(sticky)` for a piston base.
pub(crate) fn piston_kind(descriptor: &str) -> Option<bool> {
    match name(descriptor) {
        "minecraft:piston" => Some(false),
        "minecraft:sticky_piston" => Some(true),
        _ => None,
    }
}

fn join(name: &str, props: &[(&str, &str)]) -> String {
    if props.is_empty() {
        return name.to_string();
    }
    let body: Vec<String> = props.iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("{name}[{}]", body.join(","))
}

/// The one spelling of a block state this module compares by.
///
/// Adds the `minecraft:` namespace, sorts properties, and fills in the default
/// of any property a slimestone block leaves out, so `observer[facing=east]`
/// and `minecraft:observer[facing=east,powered=false]` are the same block.
/// Blocks with no slimestone role keep exactly the properties they were given.
pub fn canonical_descriptor(text: &str) -> String {
    let (raw_name, mut props) = split_descriptor(text);
    let name = if raw_name.contains(':') {
        raw_name.to_string()
    } else {
        format!("minecraft:{raw_name}")
    };
    let defaults: &[(&str, &str)] = match name.as_str() {
        "minecraft:piston" | "minecraft:sticky_piston" => {
            &[("extended", "false"), ("facing", "north")]
        }
        "minecraft:observer" => &[("facing", "south"), ("powered", "false")],
        "minecraft:piston_head" => &[("facing", "north"), ("short", "false"), ("type", "normal")],
        "minecraft:redstone_lamp" => &[("lit", "false")],
        "minecraft:note_block" => &[("instrument", "harp"), ("note", "0"), ("powered", "false")],
        "minecraft:tnt" => &[("unstable", "false")],
        n if n.ends_with("_glazed_terracotta") => &[("facing", "north")],
        _ => &[],
    };
    for &(key, value) in defaults {
        if !props.iter().any(|(k, _)| *k == key) {
            props.push((key, value));
        }
    }
    props.sort_unstable();
    join(&name, &props)
}

fn is_air(descriptor: &str) -> bool {
    matches!(name(descriptor), "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")
}

/// A sparse contraption: position to canonical block state. Air is never stored.
///
/// Block states only. Container contents, signs, and entities are not kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockMap {
    cells: BTreeMap<Cell, String>,
}

impl BlockMap {
    /// An empty map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Put a block, replacing what stood there. Air clears the cell.
    pub fn set(&mut self, at: Cell, descriptor: &str) {
        let canonical = canonical_descriptor(descriptor);
        if is_air(&canonical) {
            self.cells.remove(&at);
        } else {
            self.cells.insert(at, canonical);
        }
    }

    /// The block at `at`, or `None` for air.
    pub fn get(&self, at: Cell) -> Option<&str> {
        self.cells.get(&at).map(String::as_str)
    }

    /// Clear a cell, returning what stood there.
    pub fn remove(&mut self, at: Cell) -> Option<String> {
        self.cells.remove(&at)
    }

    /// Every block in `(x, y, z)` order.
    pub fn iter(&self) -> impl Iterator<Item = (Cell, &str)> + '_ {
        self.cells.iter().map(|(at, d)| (*at, d.as_str()))
    }

    /// Number of blocks.
    pub fn len(&self) -> usize {
        self.cells.len()
    }

    /// Whether there are no blocks.
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// Lowest and highest occupied corner, or `None` when empty.
    pub fn bounds(&self) -> Option<(Cell, Cell)> {
        let first = *self.cells.keys().next()?;
        Some(self.cells.keys().fold((first, first), |(mut lo, mut hi), at| {
            for axis in 0..3 {
                lo[axis] = lo[axis].min(at[axis]);
                hi[axis] = hi[axis].max(at[axis]);
            }
            (lo, hi)
        }))
    }

    /// Every piston base, with its facing and whether it is sticky.
    pub fn pistons(&self) -> impl Iterator<Item = (Cell, Dir, bool)> + '_ {
        self.iter()
            .filter_map(|(at, d)| Some((at, facing(d)?, piston_kind(d)?)))
    }

    /// The same blocks, moved.
    pub fn translated(&self, by: Cell) -> Self {
        let cells = self
            .cells
            .iter()
            .map(|(at, d)| ([at[0] + by[0], at[1] + by[1], at[2] + by[2]], d.clone()))
            .collect();
        Self { cells }
    }

    /// The same blocks turned from the canonical east-facing frame into `frame`.
    pub fn oriented(&self, frame: Frame) -> Self {
        let cells = self
            .cells
            .iter()
            .map(|(at, d)| (frame.cell(*at), frame.descriptor(d)))
            .collect();
        Self { cells }
    }

    /// Lay `other` over this map; its blocks win where both have one.
    pub fn merge(&mut self, other: &BlockMap) {
        for (at, d) in &other.cells {
            self.cells.insert(*at, d.clone());
        }
    }

    /// Read the blocks of a loaded schematic.
    pub fn from_structure(structure: &Structure) -> Self {
        structure
            .blocks
            .iter()
            .filter_map(|(at, entry)| Some((cell(*at), structure.palette.get(*entry)?)))
            .collect()
    }

    /// Read structure SNBT.
    pub fn from_snbt(text: &str) -> Result<Self, SlimestoneError> {
        Structure::parse(text)
            .map(|s| Self::from_structure(&s))
            .map_err(|e| SlimestoneError::Parse { line: 0, reason: e.to_string() })
    }

    /// Write structure SNBT, with the lowest corner at the origin.
    ///
    /// Also returns the offset that was subtracted: a structure file cannot hold
    /// negative positions, so the caller needs it to put the build back.
    pub fn to_snbt(&self) -> (String, Cell) {
        use std::fmt::Write as _;
        let (lo, hi) = self.bounds().unwrap_or(([0; 3], [0; 3]));
        let mut palette: Vec<&str> = Vec::new();
        let mut index: HashMap<&str, usize> = HashMap::new();
        let mut blocks = String::new();
        for (at, d) in self.iter() {
            let entry = *index.entry(d).or_insert_with(|| {
                palette.push(d);
                palette.len() - 1
            });
            let sep = if blocks.is_empty() { "" } else { ", " };
            let _ = write!(
                blocks,
                "{sep}{{pos: [{}, {}, {}], state: {entry}}}",
                at[0] - lo[0],
                at[1] - lo[1],
                at[2] - lo[2]
            );
        }
        let entries: Vec<String> = palette
            .iter()
            .map(|d| {
                let (name, props) = split_descriptor(d);
                if props.is_empty() {
                    return format!("{{Name: \"{name}\"}}");
                }
                let body: Vec<String> =
                    props.iter().map(|(k, v)| format!("{k}: \"{v}\"")).collect();
                format!("{{Name: \"{name}\", Properties: {{{}}}}}", body.join(", "))
            })
            .collect();
        let size = [hi[0] - lo[0] + 1, hi[1] - lo[1] + 1, hi[2] - lo[2] + 1];
        let text = format!(
            "{{DataVersion: 4903, size: [{}, {}, {}], palette: [{}], blocks: [{blocks}], entities: []}}",
            size[0],
            size[1],
            size[2],
            entries.join(", ")
        );
        (text, lo)
    }
}

impl<S: AsRef<str>> FromIterator<(Cell, S)> for BlockMap {
    fn from_iter<T: IntoIterator<Item = (Cell, S)>>(iter: T) -> Self {
        let mut map = Self::new();
        for (at, d) in iter {
            map.set(at, d.as_ref());
        }
        map
    }
}

impl<'a> IntoIterator for &'a BlockMap {
    type Item = (Cell, &'a str);
    type IntoIter = Box<dyn Iterator<Item = Self::Item> + 'a>;

    fn into_iter(self) -> Self::IntoIter {
        Box::new(self.iter())
    }
}

impl Serialize for BlockMap {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for BlockMap {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Vec::<(Cell, String)>::deserialize(deserializer)?.into_iter().collect())
    }
}

/// A rotation from the canonical frame (travel `+x`, up `+y`) into the world.
///
/// Proper rotations only: a mirrored machine is a different machine, because
/// vanilla's update order is not mirror-symmetric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    forward: Dir,
    up: Dir,
}

impl Frame {
    /// The frame whose `+x` points along `forward` and `+y` along `up`, or
    /// `None` when the two share an axis.
    pub fn new(forward: Dir, up: Dir) -> Option<Self> {
        (forward.axis() != up.axis()).then_some(Self { forward, up })
    }

    /// Travel along `dir` with the usual side up: world up for level flight, and
    /// west for a machine going up or down.
    pub fn travelling(dir: Dir) -> Self {
        let up = if dir.axis() == Dir::Up.axis() { Dir::West } else { Dir::Up };
        Self { forward: dir, up }
    }

    /// Where a canonical position lands.
    pub fn cell(self, at: Cell) -> Cell {
        let (f, u) = (vector(self.forward), vector(self.up));
        // forward x up, so (forward, up, side) stays right-handed like (x, y, z).
        let s = [
            f[1] * u[2] - f[2] * u[1],
            f[2] * u[0] - f[0] * u[2],
            f[0] * u[1] - f[1] * u[0],
        ];
        std::array::from_fn(|i| at[0] * f[i] + at[1] * u[i] + at[2] * s[i])
    }

    /// Where a canonical direction points.
    pub fn dir(self, dir: Dir) -> Dir {
        let turned = self.cell(vector(dir));
        mc_tick::ALL_DIRS
            .into_iter()
            .find(|d| vector(*d) == turned)
            .expect("a rotation maps axes to axes")
    }

    /// Turn a block state's `facing` and `axis`.
    ///
    /// A block that cannot point vertically (glazed terracotta, a repeater)
    /// keeps its own facing when the turn would ask it to.
    pub fn descriptor(self, descriptor: &str) -> String {
        let (name, mut props) = split_descriptor(descriptor);
        for (key, value) in &mut props {
            match *key {
                "facing" => {
                    let Some(dir) = parse_dir(value) else { continue };
                    let turned = self.dir(dir);
                    if turned.axis() != Dir::Up.axis() || points_vertically(name) {
                        *value = turned.name();
                    }
                }
                "axis" => {
                    let along = match *value {
                        "x" => Dir::East,
                        "y" => Dir::Up,
                        _ => Dir::South,
                    };
                    *value = ["x", "y", "z"][usize::from(self.dir(along).axis())];
                }
                _ => {}
            }
        }
        join(name, &props)
    }
}

fn vector(dir: Dir) -> Cell {
    let (x, y, z) = dir.delta();
    [x, y, z]
}

fn points_vertically(name: &str) -> bool {
    matches!(
        name,
        "minecraft:piston"
            | "minecraft:sticky_piston"
            | "minecraft:piston_head"
            | "minecraft:moving_piston"
            | "minecraft:observer"
            | "minecraft:dispenser"
            | "minecraft:dropper"
            | "minecraft:barrel"
            | "minecraft:end_rod"
            | "minecraft:lightning_rod"
    ) || name.ends_with("shulker_box")
}

/// What a piston sees in one block state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Traits {
    pub empty: bool,
    pub movable: bool,
    pub breaks: bool,
    pub push_only: bool,
    pub sticky: Option<mc_tick::piston::Sticky>,
}

const AIR: Traits =
    Traits { empty: true, movable: false, breaks: false, push_only: false, sticky: None };

/// [`Traits`] for every interned state, read out of the vanilla rules.
#[derive(Debug, Clone)]
pub(crate) struct TraitTable(Vec<Traits>);

impl TraitTable {
    pub fn new(registry: &StateRegistry, rules: &VanillaRules) -> Self {
        let origin = Pos::new(0, 0, 0);
        let mut probe = World::new(Bounds::new(origin, origin));
        let rows = (0..registry.len())
            .map(|raw| {
                probe.set(origin, StateId(raw as u16));
                Traits {
                    empty: rules.is_empty(&probe, origin),
                    movable: rules.is_movable(&probe, origin),
                    breaks: rules.destroys(&probe, origin),
                    push_only: rules.push_only(&probe, origin),
                    sticky: rules.sticky(&probe, origin),
                }
            })
            .collect();
        Self(rows)
    }

    pub fn of(&self, state: StateId) -> Traits {
        self.0.get(usize::from(state.raw())).copied().unwrap_or(AIR)
    }
}

/// A block map with its states interned and their traits looked up.
///
/// Cloned once per piston to try a stroke out, so the tables are shared.
#[derive(Debug, Clone)]
pub(crate) struct Grid {
    pub cells: HashMap<Pos, StateId>,
    pub registry: Arc<StateRegistry>,
    pub traits: Arc<TraitTable>,
}

impl Grid {
    pub fn new(blocks: &BlockMap) -> Result<Self, SlimestoneError> {
        let mut registry = StateRegistry::new();
        let mut cells = HashMap::with_capacity(blocks.len());
        for (at, d) in blocks.iter() {
            cells.insert(pos(at), intern(&mut registry, d)?);
        }
        let rules = register_all(&mut registry, &mut BehaviourTable::new());
        let traits = Arc::new(TraitTable::new(&registry, &rules));
        Ok(Self { cells, registry: Arc::new(registry), traits })
    }

    pub fn traits_at(&self, at: Pos) -> Traits {
        self.cells.get(&at).map_or(AIR, |s| self.traits.of(*s))
    }

    pub fn descriptor(&self, at: Pos) -> &str {
        self.cells
            .get(&at)
            .and_then(|s| self.registry.descriptor(*s))
            .unwrap_or("minecraft:air")
    }
}

pub(crate) fn intern(registry: &mut StateRegistry, d: &str) -> Result<StateId, SlimestoneError> {
    registry
        .intern(d)
        .map_err(|e| SlimestoneError::Unsupported(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptors_have_one_spelling() {
        assert_eq!(
            canonical_descriptor("observer[facing=east]"),
            "minecraft:observer[facing=east,powered=false]"
        );
        assert_eq!(
            canonical_descriptor("minecraft:piston[facing=up,extended=true]"),
            "minecraft:piston[extended=true,facing=up]"
        );
        assert_eq!(canonical_descriptor(" slime_block "), "minecraft:slime_block");
        let once = canonical_descriptor("white_glazed_terracotta");
        assert_eq!(canonical_descriptor(&once), once);
    }

    #[test]
    fn every_frame_is_a_proper_rotation() {
        let mut seen = std::collections::BTreeSet::new();
        for forward in mc_tick::ALL_DIRS {
            for up in mc_tick::ALL_DIRS {
                let Some(frame) = Frame::new(forward, up) else {
                    assert_eq!(forward.axis(), up.axis());
                    continue;
                };
                assert_eq!(frame.dir(Dir::East), forward);
                assert_eq!(frame.dir(Dir::Up), up);
                assert_eq!(frame.dir(Dir::West), forward.opposite());
                let m = [[1, 0, 0], [0, 1, 0], [0, 0, 1]].map(|c| frame.cell(c));
                let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
                    - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
                    + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
                assert_eq!(det, 1);
                seen.insert(m);
            }
        }
        assert_eq!(seen.len(), 24);
    }

    #[test]
    fn snbt_round_trips_through_the_offset() {
        let map: BlockMap = [
            ([-3, 5, 2], "slime_block"),
            ([1, 4, -7], "sticky_piston[facing=down]"),
        ]
        .into_iter()
        .collect();
        let (text, offset) = map.to_snbt();
        assert_eq!(BlockMap::from_snbt(&text).unwrap().translated(offset), map);
    }

    #[test]
    fn blocks_that_cannot_look_up_keep_their_facing() {
        let frame = Frame::travelling(Dir::Up);
        assert_eq!(
            frame.descriptor("minecraft:piston[extended=false,facing=east]"),
            "minecraft:piston[extended=false,facing=up]"
        );
        assert_eq!(
            frame.descriptor("minecraft:lime_glazed_terracotta[facing=east]"),
            "minecraft:lime_glazed_terracotta[facing=east]"
        );
        assert_eq!(frame.descriptor("minecraft:oak_log[axis=x]"), "minecraft:oak_log[axis=y]");
    }
}
