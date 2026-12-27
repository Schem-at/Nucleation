//! The contract every RV32I-G tile obeys: pins, tiles, ports and the static design-rule check.
//!
//! `BuiltTile` and `PortPin` have the same fields in every component crate, so a sibling tile
//! converts field by field. Everything else here is what the backplane needs to trust one.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use mc_tick::vanilla::is_collision_full_cube;
use mc_tick::wire::{connection_state, WireSide, WireWorld};
use mc_tick::{
    intern_companions, register_all, BehaviourTable, Bounds, Descriptor, Dir, Pos, StateId,
    StateRegistry, VanillaRules, World,
};

use nucleation::block_entity::BlockEntity;
use nucleation::block_position::BlockPosition;
use nucleation::nbt::NbtValue;

use crate::hash::{Map, Set};

pub type P3 = (i32, i32, i32);

/// Distance between neighbouring bits of every bus.
pub const BIT_PITCH: i32 = 2;
/// Dust cells allowed between two drivers. Vanilla would carry 15; one is kept in hand.
pub const MAX_DUST_RUN: i32 = 14;

pub const EAST: P3 = (1, 0, 0);
pub const WEST: P3 = (-1, 0, 0);
pub const SOUTH: P3 = (0, 0, 1);
pub const NORTH: P3 = (0, 0, -1);
pub const UP: P3 = (0, 1, 0);
pub const DOWN: P3 = (0, -1, 0);
pub(crate) const HORIZONTAL: [P3; 4] = [EAST, WEST, SOUTH, NORTH];
const ALL6: [P3; 6] = [EAST, WEST, SOUTH, NORTH, UP, DOWN];

pub const GLASS: &str = "minecraft:glass";
pub const SLAB: &str = "minecraft:smooth_stone_slab[type=top,waterlogged=false]";
pub const STONE: &str = "minecraft:smooth_stone";
const RAW_DUST: &str = "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]";

pub fn add(a: P3, b: P3) -> P3 {
    (a.0 + b.0, a.1 + b.1, a.2 + b.2)
}

pub fn scale(a: P3, k: i32) -> P3 {
    (a.0 * k, a.1 * k, a.2 * k)
}

pub fn neg(a: P3) -> P3 {
    scale(a, -1)
}

/// The horizontal direction to the right of `flow` when looking along it from above.
pub fn right_of(flow: P3) -> P3 {
    (-flow.2, 0, flow.0)
}

pub fn dir_name(d: P3) -> &'static str {
    match d {
        EAST => "east",
        WEST => "west",
        SOUTH => "south",
        NORTH => "north",
        UP => "up",
        DOWN => "down",
        _ => panic!("{d:?} is not a unit direction"),
    }
}

fn dir_vec(d: Dir) -> P3 {
    match d {
        Dir::East => EAST,
        Dir::West => WEST,
        Dir::South => SOUTH,
        Dir::North => NORTH,
        Dir::Up => UP,
        Dir::Down => DOWN,
    }
}

/// One physical pin. `facing` is the direction the signal travels through it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortPin {
    pub pos: P3,
    pub facing: &'static str,
}

/// A finished piece of redstone. Pin `b` of a port is bit `b`.
#[derive(Clone, Debug, Default)]
pub struct BuiltTile {
    pub name: String,
    pub blocks: BTreeMap<P3, String>,
    pub inputs: BTreeMap<String, Vec<P3>>,
    pub outputs: BTreeMap<String, Vec<P3>>,
    /// Worst data-input to output delay, in game ticks.
    pub latency_gt: u32,
    pub dims: P3,
    /// Dust that is 0 by design and that nothing drives, see [`crate::parts::pc_unit`]. The
    /// design-rule check counts it instead of calling it dead.
    pub always_zero: Vec<P3>,
    /// Dust and a source on the same net that fades before it gets there, by design, see
    /// [`crate::parts`]. The design-rule check counts these pairs and reports any other.
    pub faint: Vec<(P3, P3)>,
    /// What comparators put out in a tile that was saved at rest, if it is more than 0. The state of the
    /// block says only that it is.
    pub signals: BTreeMap<P3, u8>,
    /// Cells filled since the caller last emptied it, for [`crate::assembly`]. `None`: not kept.
    pub(crate) log: Option<Vec<P3>>,
    /// With a log, cells wanted twice are collected here instead of stopping at the first one.
    pub(crate) clashes: Vec<P3>,
}

impl BuiltTile {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            ..Self::default()
        }
    }

    /// Place a block. Two different blocks in one cell is a generator bug, never a merge.
    pub fn set(&mut self, p: P3, block: &str) {
        if let Some(old) = self.blocks.get(&p) {
            if self.log.is_some() && old != block {
                self.clashes.push(p);
                return;
            }
            assert!(
                old == block,
                "{}: {p:?} already holds {old}, cannot place {block}",
                self.name
            );
            return;
        }
        self.blocks.insert(p, block.to_string());
        if let Some(log) = &mut self.log {
            log.push(p);
        }
    }

    pub fn is_free(&self, p: P3) -> bool {
        !self.blocks.contains_key(&p)
    }

    /// Dust on `support`. An already placed support is kept.
    pub fn dust(&mut self, p: P3, support: &str) {
        self.support(p, support);
        self.set(p, RAW_DUST);
    }

    /// A repeater carrying the signal towards `flow`, with a delay of `delay` × 2 gt.
    pub fn repeater(&mut self, p: P3, flow: P3, delay: u8, support: &str) {
        assert!((1..=4).contains(&delay), "repeater delay {delay}");
        self.support(p, support);
        let facing = dir_name(neg(flow));
        self.set(
            p,
            &format!(
                "minecraft:repeater[delay={delay},facing={facing},locked=false,powered=false]"
            ),
        );
    }

    /// A comparator in subtract mode carrying the signal towards `flow`: `rear − side`.
    pub fn subtractor(&mut self, p: P3, flow: P3, support: &str) {
        self.support(p, support);
        let facing = dir_name(neg(flow));
        self.set(
            p,
            &format!("minecraft:comparator[facing={facing},mode=subtract,powered=false]"),
        );
    }

    /// A torch on the side of the block at `p − away`, pointing `away` from it.
    pub fn wall_torch(&mut self, p: P3, away: P3, lit: bool) {
        self.set(
            p,
            &format!(
                "minecraft:redstone_wall_torch[facing={},lit={lit}]",
                dir_name(away)
            ),
        );
    }

    fn support(&mut self, p: P3, support: &str) {
        let below = add(p, DOWN);
        if self.is_free(below) {
            self.set(below, support);
        }
    }

    /// Copy `other` in at `offset`. Its ports appear as `prefix` + name; an empty prefix keeps
    /// them. Overlapping ports are a caller bug.
    pub fn place(&mut self, other: &BuiltTile, offset: P3, prefix: &str) {
        for (&p, block) in &other.blocks {
            self.set(add(p, offset), block);
        }
        self.always_zero
            .extend(other.always_zero.iter().map(|&p| add(p, offset)));
        let moved = |&(p, q): &(P3, P3)| (add(p, offset), add(q, offset));
        self.faint.extend(other.faint.iter().map(moved));
        for (from, to) in [
            (&other.inputs, &mut self.inputs),
            (&other.outputs, &mut self.outputs),
        ] {
            for (name, pins) in from {
                let moved = pins.iter().map(|&p| add(p, offset)).collect();
                let old = to.insert(format!("{prefix}{name}"), moved);
                assert!(old.is_none(), "port {prefix}{name} placed twice");
            }
        }
    }

    /// Give every dust cell the arms vanilla would, and record the bounding box.
    pub fn finish(mut self, latency_gt: u32) -> Self {
        for (p, block) in Geometry::new(&self.blocks).expected_wires() {
            self.blocks.insert(p, block);
        }
        self.latency_gt = latency_gt;
        self.dims = self.measure_dims();
        self
    }

    /// Settle the arms of the dust between `lo` and `hi`, after blocks there were exchanged.
    pub fn reshape(&mut self, (lo, hi): (P3, P3)) {
        let inside = |p: P3, m: i32| {
            (lo.0 - m..=hi.0 + m).contains(&p.0)
                && (lo.1 - m..=hi.1 + m).contains(&p.1)
                && (lo.2 - m..=hi.2 + m).contains(&p.2)
        };
        let from = (lo.0 - 2, i32::MIN, i32::MIN);
        let part: BTreeMap<P3, String> = self
            .blocks
            .range(from..=(hi.0 + 2, i32::MAX, i32::MAX))
            .filter(|(&p, _)| inside(p, 2))
            .map(|(&p, b)| (p, b.clone()))
            .collect();
        for (p, block) in Geometry::new(&part).expected_wires() {
            if inside(p, 0) {
                self.blocks.insert(p, block);
            }
        }
    }

    pub fn bounds(&self) -> (P3, P3) {
        let mut it = self.blocks.keys();
        let first = *it.next().expect("empty tile");
        it.fold((first, first), |(lo, hi), &p| {
            (
                (lo.0.min(p.0), lo.1.min(p.1), lo.2.min(p.2)),
                (hi.0.max(p.0), hi.1.max(p.1), hi.2.max(p.2)),
            )
        })
    }

    fn measure_dims(&self) -> P3 {
        if self.blocks.is_empty() {
            return (0, 0, 0);
        }
        let (lo, hi) = self.bounds();
        (hi.0 - lo.0 + 1, hi.1 - lo.1 + 1, hi.2 - lo.2 + 1)
    }

    /// The pin with its signal direction: known for repeaters, comparators, and dust with one
    /// free side in the plane.
    pub fn pin(&self, p: P3, input: bool) -> Option<PortPin> {
        let block = self.blocks.get(&p)?;
        let flow = match diode_flow(block) {
            Some(flow) => flow,
            None => {
                let open = *HORIZONTAL
                    .iter()
                    .find(|&&d| self.is_free(add(p, d)) && !self.is_free(add(p, neg(d))))?;
                if input {
                    neg(open)
                } else {
                    open
                }
            }
        };
        Some(PortPin {
            pos: p,
            facing: dir_name(flow),
        })
    }

    /// Write a Sponge v3 `.schem`.
    pub fn export_schem(&self, path: &Path) -> Result<usize, String> {
        let mut schem = nucleation::UniversalSchematic::new(self.name.clone());
        for (&(x, y, z), block) in &self.blocks {
            schem
                .set_block_from_string(x, y, z, block)
                .map_err(|e| format!("{block} at {:?}: {e}", (x, y, z)))?;
        }
        for (&(x, y, z), &strength) in &self.signals {
            let mut comparator = BlockEntity::new("minecraft:comparator".into(), (x, y, z));
            comparator
                .nbt_mut()
                .insert("OutputSignal".into(), NbtValue::Int(strength.into()));
            schem.set_block_entity(BlockPosition { x, y, z }, comparator);
        }
        let bytes = nucleation::formats::schematic::to_schematic(&schem)
            .map_err(|e| format!("write {}: {e}", self.name))?;
        std::fs::write(path, &bytes).map_err(|e| format!("save {}: {e}", path.display()))?;
        Ok(bytes.len())
    }

    /// Read a `.schem`, its lowest corner at `corner`: a tile without ports.
    pub fn import_schem(path: &Path, corner: P3) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let schem = nucleation::formats::schematic::from_schematic(&bytes)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let solid = || {
            schem
                .iter_blocks()
                .filter(|(_, b)| b.get_name() != "minecraft:air")
        };
        let low = |a: P3, p: P3| (a.0.min(p.0), a.1.min(p.1), a.2.min(p.2));
        let lowest = solid()
            .map(|(p, _)| (p.x, p.y, p.z))
            .reduce(low)
            .ok_or("an empty schematic")?;
        let shift = add(corner, neg(lowest));
        let mut tile = Self::new(&path.to_string_lossy());
        for (p, block) in solid() {
            let to = add((p.x, p.y, p.z), shift);
            tile.blocks.insert(to, block.to_string());
            if block.get_name() != "minecraft:comparator" {
                continue;
            }
            let entity = schem.get_block_entity(p);
            if let Some(NbtValue::Int(n)) = entity.and_then(|e| e.nbt.get("OutputSignal")) {
                tile.signals.insert(to, *n as u8);
            }
        }
        Ok(tile)
    }
}

/// Which way a repeater, comparator or observer emits.
pub(crate) fn diode_flow(block: &str) -> Option<P3> {
    diode_flow_of(Some(&Descriptor::parse(block)))
}

fn diode_flow_of(d: Option<&Descriptor>) -> Option<P3> {
    let d = d?;
    let facing = d.facing().map(dir_vec)?;
    matches!(
        d.name.as_str(),
        "minecraft:repeater" | "minecraft:comparator" | "minecraft:observer"
    )
    .then(|| neg(facing))
}

/// The shape of a bus port, checked against a tile by [`check_ports`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BusSpec {
    pub name: &'static str,
    pub width: usize,
    pub input: bool,
}

impl BusSpec {
    pub const fn input(name: &'static str, width: usize) -> Self {
        Self {
            name,
            width,
            input: true,
        }
    }

    pub const fn output(name: &'static str, width: usize) -> Self {
        Self {
            name,
            width,
            input: false,
        }
    }
}

/// Compare a tile with the ports it promised: names, widths, two-block pitch, buffered outputs.
pub fn check_ports(tile: &BuiltTile, specs: &[BusSpec]) -> Vec<String> {
    let mut problems = Vec::new();
    for spec in specs {
        let ports = if spec.input {
            &tile.inputs
        } else {
            &tile.outputs
        };
        let Some(pins) = ports.get(spec.name) else {
            problems.push(format!("missing port {}", spec.name));
            continue;
        };
        if pins.len() != spec.width {
            problems.push(format!(
                "{}: {} pins, expected {}",
                spec.name,
                pins.len(),
                spec.width
            ));
        }
        let steps: BTreeSet<P3> = pins.windows(2).map(|w| add(w[1], neg(w[0]))).collect();
        let straight = steps.iter().all(|s| {
            let (x, y, z) = (s.0.abs(), s.1.abs(), s.2.abs());
            x + y + z == BIT_PITCH && x.max(y).max(z) == BIT_PITCH
        });
        if steps.len() > 1 || !straight {
            problems.push(format!(
                "{}: pins are not a straight 2-block-pitch row",
                spec.name
            ));
        }
        for (b, p) in pins.iter().enumerate() {
            let block = tile.blocks.get(p).map(String::as_str);
            let buffered = block.is_some_and(|s| s.starts_with("minecraft:repeater["));
            // A lever marks a cell that the driver of the finished machine takes over.
            let wire_or_lever = ["minecraft:redstone_wire[", "minecraft:lever["];
            let accepts =
                buffered || block.is_some_and(|s| wire_or_lever.iter().any(|w| s.starts_with(w)));
            if !(if spec.input { accepts } else { buffered }) {
                problems.push(format!(
                    "{}[{b}] at {p:?} is {}",
                    spec.name,
                    block.unwrap_or("air")
                ));
            }
        }
    }
    problems
}

/// Something the design-rule check rejects.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Violation {
    /// The block would pop off: nothing sturdy holds it.
    Floating { pos: P3, block: String },
    /// Not one of the pure-redstone blocks `mc-tick-jit` compiles.
    IllegalBlock { pos: P3, block: String },
    /// Dust no driver reaches with a strength of at least 1.
    DeadDust { pos: P3 },
    /// A gate reads this dust, but `source` is more than 15 blocks away along it.
    SourceTooFar { pos: P3, source: P3, dust: i32 },
    /// Dust saved with arms vanilla would change on the first update.
    WireShape {
        pos: P3,
        found: String,
        expected: String,
    },
    /// Two input pins sit on one piece of dust.
    PinShort { a: String, b: String },
}

#[derive(Clone, Debug, Default)]
pub struct DrcReport {
    pub tile: String,
    pub violations: Vec<Violation>,
    pub blocks: usize,
    pub dust: usize,
    pub gates: usize,
    pub nets: usize,
    /// Dust without a driver that the tile declares as 0 by design.
    pub always_zero: usize,
    /// Sources too far away that the tile declares as such by design.
    pub faint: usize,
}

impl DrcReport {
    pub fn is_clean(&self) -> bool {
        self.violations.is_empty()
    }

    #[track_caller]
    pub fn assert_clean(&self) {
        assert!(
            self.is_clean(),
            "{}: {} design-rule violations, first: {:#?}",
            self.tile,
            self.violations.len(),
            &self.violations[..self.violations.len().min(6)]
        );
    }
}

/// A read-only copy of the blocks with vanilla's own connection and conduction rules.
struct Geometry<'a> {
    blocks: &'a BTreeMap<P3, String>,
    world: World,
    registry: StateRegistry,
    rules: VanillaRules,
    /// By state id; the state of every block is in `world`.
    kinds: Vec<Option<Kind>>,
}

/// What the checks ask about a block state.
#[derive(Clone)]
struct Kind {
    desc: Descriptor,
    wire: bool,
    gate: bool,
    legal: bool,
}

impl Kind {
    fn new(block: &str) -> Self {
        let desc = Descriptor::parse(block);
        Self {
            wire: desc.name == "minecraft:redstone_wire",
            gate: GATES.iter().any(|g| desc.name.ends_with(g)),
            legal: is_legal(&desc, block),
            desc,
        }
    }
}

/// Map `f` over `items` on several threads, in order.
fn in_parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    const SMALL: usize = 20_000;
    let threads = if items.len() < SMALL { 1 } else { 6 };
    let f = &f;
    std::thread::scope(|scope| {
        let parts: Vec<_> = items
            .chunks(items.len().div_ceil(threads).max(1))
            .map(|part| scope.spawn(move || part.iter().map(f).collect::<Vec<R>>()))
            .collect();
        let parts = parts
            .into_iter()
            .map(|p| p.join().expect("a checking thread"));
        parts.flatten().collect()
    })
}

fn at(p: P3) -> Pos {
    Pos::new(p.0, p.1, p.2)
}

impl<'a> Geometry<'a> {
    fn new(blocks: &'a BTreeMap<P3, String>) -> Self {
        let mut registry = StateRegistry::new();
        let mut ids: Map<&str, StateId> = Map::default();
        let mut cells = Vec::with_capacity(blocks.len());
        let (mut lo, mut hi) = ((0, 0, 0), (0, 0, 0));
        for (i, (&p, block)) in blocks.iter().enumerate() {
            if i == 0 {
                (lo, hi) = (p, p);
            }
            lo = (lo.0.min(p.0), lo.1.min(p.1), lo.2.min(p.2));
            hi = (hi.0.max(p.0), hi.1.max(p.1), hi.2.max(p.2));
            let id = *ids.entry(block).or_insert_with(|| {
                registry
                    .intern(block)
                    .unwrap_or_else(|e| panic!("{block} at {p:?}: {e:?}"))
            });
            cells.push((p, id));
        }
        intern_companions(&mut registry);
        let rules = register_all(&mut registry, &mut BehaviourTable::new());
        let mut world = World::new(Bounds::new(
            at(add(lo, (-3, -3, -3))),
            at(add(hi, (3, 3, 3))),
        ));
        for (p, id) in cells {
            world.set(at(p), id);
        }
        let size = ids.values().map(|id| id.0 as usize + 1).max().unwrap_or(0);
        let mut kinds = vec![None; size];
        for (block, id) in ids {
            kinds[id.0 as usize] = Some(Kind::new(block));
        }
        Self {
            blocks,
            world,
            registry,
            rules,
            kinds,
        }
    }

    fn kind(&self, p: P3) -> Option<&Kind> {
        self.kinds.get(self.world.get(at(p)).0 as usize)?.as_ref()
    }

    fn desc(&self, p: P3) -> Option<&Descriptor> {
        self.kind(p).map(|k| &k.desc)
    }

    fn name(&self, p: P3) -> &str {
        self.desc(p).map_or("", |d| d.name.as_str())
    }

    fn is_wire(&self, p: P3) -> bool {
        self.kind(p).is_some_and(|k| k.wire)
    }

    fn conducts(&self, p: P3) -> bool {
        self.rules.conductor(&self.world, at(p))
    }

    fn sturdy_top(&self, p: P3) -> bool {
        self.rules.sturdy_up(&self.world, at(p))
    }

    /// Every wire with the state vanilla would settle it into, power kept.
    fn expected_wires(&self) -> Vec<(P3, String)> {
        in_parallel(&self.wires(), |&p| {
            let (power, now) = self.rules.wire_shape(&self.world, at(p))?;
            // An isolated cell keeps the cross it is placed with, so start from the cross.
            let cross = [WireSide::Side; 4];
            let sides = connection_state(&self.rules, &self.world, at(p), cross);
            let none = now.iter().all(|s| !s.connected());
            let isolated = none && sides == cross && !self.has_wire_neighbour(p);
            let id = self
                .rules
                .wire_with_shape(power, if isolated { cross } else { sides })?;
            Some((p, self.registry.descriptor(id)?.to_string()))
        })
        .into_iter()
        .flatten()
        .collect()
    }

    fn wires(&self) -> Vec<P3> {
        self.blocks
            .keys()
            .copied()
            .filter(|&p| self.is_wire(p))
            .collect()
    }

    fn has_wire_neighbour(&self, p: P3) -> bool {
        HORIZONTAL.iter().any(|&d| self.is_wire(add(p, d)))
    }

    /// The dust cells whose strength reaches `p` with a loss of one.
    fn wire_inputs(&self, p: P3) -> Vec<P3> {
        let covered = self.conducts(add(p, UP));
        let mut out = Vec::new();
        for d in HORIZONTAL {
            let side = add(p, d);
            if self.is_wire(side) {
                out.push(side);
            } else if self.conducts(side) {
                if !covered && self.is_wire(add(side, UP)) {
                    out.push(add(side, UP));
                }
            } else if self.is_wire(add(side, DOWN)) {
                out.push(add(side, DOWN));
            }
        }
        out
    }

    /// The side of a lever or button the block it hangs on is.
    fn attached(&self, p: P3) -> Option<P3> {
        let d = self.desc(p)?;
        let facing = d.facing().map(dir_vec);
        match d.name.as_str() {
            "minecraft:redstone_torch" => Some(DOWN),
            "minecraft:redstone_wall_torch" => facing.map(neg),
            n if n.ends_with("lever") || n.ends_with("_button") => match d.get("face") {
                Some("floor") => Some(DOWN),
                Some("ceiling") => Some(UP),
                _ => facing.map(neg),
            },
            _ => None,
        }
    }

    /// Whether the block at `p` can put power into the cell at `p + d`, and whether that power
    /// is strong enough to come back out of a solid block there.
    fn emits(&self, p: P3, d: P3) -> (bool, bool) {
        let Some(desc) = self.desc(p) else {
            return (false, false);
        };
        match desc.name.as_str() {
            "minecraft:repeater" | "minecraft:comparator" | "minecraft:observer" => {
                let on = desc.facing().map(dir_vec).map(neg) == Some(d);
                (on, on)
            }
            "minecraft:redstone_torch" | "minecraft:redstone_wall_torch" => {
                (self.attached(p) != Some(d), d == UP)
            }
            "minecraft:redstone_block" => (true, false),
            n if n.ends_with("lever") || n.ends_with("_button") => {
                (true, self.attached(p) == Some(d))
            }
            _ => (false, false),
        }
    }

    /// The gates that drive the dust at `p` directly or through one solid block.
    fn sources(&self, p: P3) -> BTreeSet<P3> {
        let mut out = BTreeSet::new();
        for d in ALL6 {
            let n = add(p, d);
            if self.emits(n, neg(d)).0 {
                out.insert(n);
            }
            if self.conducts(n) {
                for e in ALL6 {
                    let s = add(n, e);
                    if s != p && self.emits(s, neg(e)).1 {
                        out.insert(s);
                    }
                }
            }
        }
        out
    }

    /// Whether a gate reads the dust at `p`, directly or through the block it powers.
    fn is_read(&self, p: P3) -> bool {
        let reads = |cell: P3, from: P3| -> bool {
            let Some(d) = self.desc(cell) else {
                return false;
            };
            let rear = d.facing().map(dir_vec);
            match d.name.as_str() {
                "minecraft:repeater" => rear == Some(from),
                "minecraft:comparator" => rear.is_some_and(|r| r != neg(from)) && from.1 == 0,
                "minecraft:redstone_lamp" => true,
                n => n.ends_with("copper_bulb"),
            }
        };
        let Some(sides) = self.desc(p) else {
            return false;
        };
        ALL6.iter().any(|&d| {
            let n = add(p, d);
            if d != UP && reads(n, neg(d)) {
                return true;
            }
            let points = d == DOWN || (d.1 == 0 && sides.get(dir_name(d)) != Some("none"));
            points
                && d != UP
                && self.conducts(n)
                && ALL6.iter().any(|&e| {
                    let c = add(n, e);
                    self.attached(c) == Some(neg(e)) && self.name(c).contains("torch")
                        || reads(c, neg(e)) && c != p
                })
        })
    }

    /// The cells whose signal a gate at `reader` sees in the neighbouring cell `c`.
    fn seen_in(&self, c: P3, reader: P3) -> Vec<P3> {
        let toward = add(reader, neg(c));
        if self.is_wire(c) || self.emits(c, toward).0 {
            return vec![c];
        }
        if !self.conducts(c) {
            return Vec::new();
        }
        let powers = |&d: &P3| {
            let n = add(c, d);
            let from_wire = self.is_wire(n)
                && (d == UP
                    || d.1 == 0
                        && self
                            .desc(n)
                            .is_some_and(|w| w.get(dir_name(neg(d))) != Some("none")));
            n != reader && (from_wire || self.emits(n, neg(d)).1)
        };
        ALL6.iter()
            .filter(|d| powers(d))
            .map(|&d| add(c, d))
            .collect()
    }

    /// Every cell whose signal reaches the wire or gate at `p` without another gate between.
    fn listens_to(&self, p: P3) -> Vec<P3> {
        let Some(Kind { desc: d, .. }) = self.kind(p).filter(|k| k.wire || k.gate) else {
            return Vec::new();
        };
        let facing = d.facing().map(dir_vec);
        match d.name.trim_start_matches("minecraft:") {
            "redstone_wire" => {
                let mut all = self.wire_inputs(p);
                all.extend(self.sources(p));
                all
            }
            kind @ ("repeater" | "comparator") => {
                let rear = facing.expect("a diode without facing");
                let mut all = self.seen_in(add(p, rear), p);
                for side in [right_of(rear), neg(right_of(rear))] {
                    let n = add(p, side);
                    let diode = diode_flow_of(self.desc(n)) == Some(neg(side));
                    let wire = kind == "comparator"
                        && (self.is_wire(n) || self.name(n) == "minecraft:redstone_block");
                    if diode || wire {
                        all.push(n);
                    }
                }
                all
            }
            "redstone_torch" | "redstone_wall_torch" => {
                let held = add(p, self.attached(p).expect("a torch hangs on something"));
                self.seen_in(held, p)
            }
            n if n == "redstone_lamp" || n.ends_with("copper_bulb") => ALL6
                .iter()
                .flat_map(|&e| self.seen_in(add(p, e), p))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn support_problem(&self, p: P3, d: &Descriptor) -> bool {
        match d.name.as_str() {
            "minecraft:redstone_wire" | "minecraft:repeater" | "minecraft:comparator" => {
                !self.sturdy_top(add(p, DOWN))
            }
            _ => match self.attached(p) {
                Some(DOWN) => !self.sturdy_top(add(p, DOWN)),
                Some(side) => !self
                    .blocks
                    .get(&add(p, side))
                    .is_some_and(|b| is_collision_full_cube(b)),
                None => false,
            },
        }
    }
}

const GATES: [&str; 8] = [
    "repeater",
    "comparator",
    "redstone_torch",
    "redstone_wall_torch",
    "observer",
    "redstone_lamp",
    "lever",
    "copper_bulb",
];

/// The pure-redstone palette: gates, dust, full opaque cubes, glass and top slabs.
fn is_legal(d: &Descriptor, block: &str) -> bool {
    let n = d.name.trim_start_matches("minecraft:");
    n == "redstone_wire"
        || n == "redstone_block"
        || n == "target"
        // A comparator reads its level, which nothing in the machine changes: a constant source.
        || n == "composter"
        || n.ends_with("_button")
        || GATES.iter().any(|g| n.ends_with(g))
        || n.ends_with("_slab") && matches!(d.get("type"), Some("top" | "double"))
        || n.ends_with("glass")
        || [
            "_wool",
            "_concrete",
            "_terracotta",
            "_planks",
            "_bricks",
            "_block",
        ]
        .iter()
        .any(|s| n.ends_with(s))
            && !n.contains("slime")
            && !n.contains("honey")
            && !n.contains("moving")
        || n.contains("stone") && is_collision_full_cube(block)
}

/// Static design-rule check. Input pins count as driven at strength 15.
pub fn drc(tile: &BuiltTile) -> DrcReport {
    check(tile, &Geometry::new(&tile.blocks))
}

/// [`crosstalk`], and [`drc`] if there is none.
pub fn audit(
    tile: &BuiltTile,
    owner: &Map<P3, u32>,
    contacts: &Set<P3>,
) -> Result<DrcReport, Vec<(P3, P3)>> {
    let geo = Geometry::new(&tile.blocks);
    let shorts = listeners(tile, &geo, owner, contacts);
    if shorts.is_empty() {
        Ok(check(tile, &geo))
    } else {
        Err(shorts)
    }
}

fn check(tile: &BuiltTile, geo: &Geometry) -> DrcReport {
    let mut report = DrcReport {
        tile: tile.name.clone(),
        blocks: tile.blocks.len(),
        ..DrcReport::default()
    };
    let out = &mut report.violations;

    for (&p, block) in &tile.blocks {
        let Some(kind) = geo.kind(p) else { continue };
        if !kind.legal {
            out.push(Violation::IllegalBlock {
                pos: p,
                block: block.clone(),
            });
        }
        let hangs = kind.wire || kind.gate || kind.desc.name.ends_with("_button");
        if hangs && geo.support_problem(p, &kind.desc) {
            out.push(Violation::Floating {
                pos: p,
                block: block.clone(),
            });
        }
        report.gates += usize::from(kind.gate);
    }
    for (pos, expected) in geo.expected_wires() {
        let found = &tile.blocks[&pos];
        if *found == expected {
            continue;
        }
        let strip = |s: &str| {
            let d = Descriptor::parse(s);
            HORIZONTAL.map(|h| d.get(dir_name(h)).unwrap_or("none").to_string())
        };
        if strip(found) != strip(&expected) {
            out.push(Violation::WireShape {
                pos,
                found: found.clone(),
                expected,
            });
        }
    }

    // Directed dust graph: an edge runs from a cell to each cell it powers.
    let wires = geo.wires();
    report.dust = wires.len();
    let mut feeds: Map<P3, Vec<P3>> = Map::default();
    let mut entries: BTreeMap<P3, Vec<P3>> = BTreeMap::new();
    let driven = in_parallel(&wires, |&p| (geo.wire_inputs(p), geo.sources(p)));
    for (&p, (near, sources)) in wires.iter().zip(driven) {
        for q in near {
            feeds.entry(q).or_default().push(p);
        }
        for s in sources {
            entries.entry(s).or_default().push(p);
        }
    }
    let mut pin_net: BTreeMap<P3, String> = BTreeMap::new();
    let mut shorts: BTreeSet<(String, String)> = BTreeSet::new();
    for (name, pins) in &tile.inputs {
        for (b, &p) in pins.iter().enumerate().filter(|(_, p)| geo.is_wire(**p)) {
            entries.entry(p).or_default().push(p);
            for q in flood(p, &feeds) {
                let label = format!("{name}[{b}]");
                if let Some(other) = pin_net.insert(q, label.clone()) {
                    shorts.insert((other, label));
                }
            }
        }
    }
    out.extend(
        shorts
            .into_iter()
            .map(|(a, b)| Violation::PinShort { a, b }),
    );

    let mut best: Map<P3, i32> = Map::default();
    let mut far: Map<P3, (P3, i32)> = Map::default();
    let faint: Set<(P3, P3)> = tile.faint.iter().copied().collect();
    for (&source, first) in &entries {
        let mut reach: Map<P3, i32> = Map::default();
        let mut queue: VecDeque<P3> = VecDeque::new();
        for &p in first {
            reach.insert(p, 1);
            queue.push_back(p);
        }
        while let Some(p) = queue.pop_front() {
            let n = reach[&p] + 1;
            for &q in feeds.get(&p).into_iter().flatten() {
                reach.entry(q).or_insert_with(|| {
                    queue.push_back(q);
                    n
                });
            }
        }
        for (p, n) in reach {
            let b = best.entry(p).or_insert(n);
            *b = (*b).min(n);
            if n > 15 && geo.is_read(p) {
                if faint.contains(&(p, source)) {
                    report.faint += 1;
                } else {
                    far.entry(p).or_insert((source, n));
                }
            }
        }
    }
    for &pos in &wires {
        if best.get(&pos).is_none_or(|&n| n > 15) {
            if tile.always_zero.contains(&pos) {
                report.always_zero += 1;
                continue;
            }
            out.push(Violation::DeadDust { pos });
        } else if let Some(&(source, dust)) = far.get(&pos) {
            out.push(Violation::SourceTooFar { pos, source, dust });
        }
    }

    let mut seen: Set<P3> = Set::default();
    let mut both = feeds.clone();
    for (&a, to) in &feeds {
        for &b in to {
            both.entry(b).or_default().push(a);
        }
    }
    for &p in &wires {
        if !seen.contains(&p) {
            report.nets += 1;
            seen.extend(flood(p, &both));
        }
    }
    report.violations.sort();
    report
}

/// Signals that pass between two parts anywhere but at a declared contact: shorts and crosstalk.
///
/// `owner` names the part each cell belongs to. A part is one component, or one bit of one bus.
/// Two parts may only touch in `contacts`, the first and last cells of wires and the pins of
/// tiles, and only the way a signal is handed over: a repeater drives the cell in front of it or
/// reads the one behind it. Returns listener, speaker. The wires must have their final shapes.
pub fn crosstalk(tile: &BuiltTile, owner: &Map<P3, u32>, contacts: &Set<P3>) -> Vec<(P3, P3)> {
    listeners(tile, &Geometry::new(&tile.blocks), owner, contacts)
}

fn listeners(
    tile: &BuiltTile,
    geo: &Geometry,
    owner: &Map<P3, u32>,
    contacts: &Set<P3>,
) -> Vec<(P3, P3)> {
    let handover = |p: P3, q: P3| {
        let ahead = |a: P3| diode_flow_of(geo.desc(a)).map(|flow| add(a, flow));
        let behind = |a: P3| diode_flow_of(geo.desc(a)).map(|flow| add(a, neg(flow)));
        (contacts.contains(&p) || contacts.contains(&q))
            && (ahead(q) == Some(p) || behind(p) == Some(q))
    };
    let cells: Vec<P3> = tile.blocks.keys().copied().collect();
    let shorts = in_parallel(&cells, |&p| {
        let heard = geo.listens_to(p).into_iter();
        heard
            .filter(|q| owner.get(&p) != owner.get(q) && !handover(p, *q))
            .map(|q| (p, q))
            .collect::<Vec<_>>()
    });
    shorts.into_iter().flatten().collect()
}

fn flood(start: P3, edges: &Map<P3, Vec<P3>>) -> Vec<P3> {
    let mut seen: Set<P3> = Set::from_iter([start]);
    let mut all = vec![start];
    let mut next = 0;
    while let Some(&p) = all.get(next) {
        next += 1;
        for &q in edges.get(&p).into_iter().flatten() {
            if seen.insert(q) {
                all.push(q);
            }
        }
    }
    all
}
