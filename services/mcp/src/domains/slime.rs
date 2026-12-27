//! `slime.*` domain: slimestone and flying machines.
//!
//! Compact oriented layer strings in both directions, exact push and pull previews, verified
//! engine modules, flight tests and first-failure diagnosis. Whether a piston can move, what
//! it moves and what happens next all come from `mc-tick`. [`Walk`] repeats the engine's
//! structure search only to say *why* a stroke is refused, which the engine does not report;
//! the tests hold the two to the same answer on random structures.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use mc_tick::piston::{Sticky, TRIGGER_CONTRACT, TRIGGER_DROP};
use mc_tick::{
    resolve_push, Dir, Movability, Pos, PowerSource, Simulation, StateId, StateRegistry,
    StopReason, VanillaRules, World, ALL_DIRS, MAX_PUSH_DEPTH,
};
use nucleation::tick::{from_schematic_cropped, TickSettleMode};
use nucleation::UniversalSchematic;
use serde_json::{json, Map, Value};

use crate::domains::{add_p3, parse_p3};
use crate::registry::{OpRegistry, OpSpec};
use crate::session::{LiveSimState, SessionManager, Workspace};

type P = (i32, i32, i32);

/// Cells one `inspect` or `from_layers` call may cover.
const MAX_CELLS: i64 = 100_000;
/// Longest flight one call may simulate.
const MAX_FLIGHT: u64 = 5_000;
/// Ticks each candidate trigger gets when none was given.
const PROBE: u64 = 200;
/// How far from the machine a trigger may be.
const REACH: i32 = 256;
/// Cells the search for a refused structure's full size may collect.
const FULL_LOAD_CAP: usize = 4_096;
/// Pistons reported one by one. The totals always cover every piston.
const MAX_LISTED: usize = 64;

// ---------------------------------------------------------------- layer notation

/// Tokens without a direction.
const PLAIN: [(&str, &str); 10] = [
    ("S", "minecraft:slime_block"),
    ("H", "minecraft:honey_block"),
    ("G", "minecraft:white_glazed_terracotta[facing=north]"),
    ("#", "minecraft:obsidian"),
    ("R", "minecraft:redstone_block"),
    (
        "N",
        "minecraft:note_block[instrument=harp,note=0,powered=false]",
    ),
    ("C", "minecraft:stone"),
    ("T", "minecraft:tnt[unstable=false]"),
    ("L", "minecraft:redstone_lamp[lit=false]"),
    ("I", "minecraft:glass"),
];

const NOTATION: &str = "tokens: . air, _ keep, S slime, H honey, G glazed terracotta, # obsidian, \
R redstone block, N note block, C stone, T tnt, L lamp, I glass; direction first: >S sticky piston, \
>P piston, >O observer (points at the block it watches), >| head, >$ sticky head; \
> east, < west, ^ north, v south, u up, d down; * = extended or powered";

fn glyph(dir: Dir) -> char {
    match dir {
        Dir::East => '>',
        Dir::West => '<',
        Dir::North => '^',
        Dir::South => 'v',
        Dir::Up => 'u',
        Dir::Down => 'd',
    }
}

fn dir_of_glyph(c: char) -> Option<Dir> {
    ALL_DIRS.into_iter().find(|&d| glyph(d) == c)
}

fn dir_of_name(name: &str) -> Option<Dir> {
    ALL_DIRS.into_iter().find(|d| d.name() == name)
}

fn token_state(token: &str) -> Option<String> {
    if let Some((_, state)) = PLAIN.iter().find(|(t, _)| *t == token) {
        return Some((*state).into());
    }
    let mut chars = token.chars();
    let facing = dir_of_glyph(chars.next()?)?.name();
    let kind = chars.next()?;
    let on = match chars.as_str() {
        "" => false,
        "*" if matches!(kind, 'S' | 'P' | 'O') => true,
        _ => return None,
    };
    Some(match kind {
        'S' => format!("minecraft:sticky_piston[extended={on},facing={facing}]"),
        'P' => format!("minecraft:piston[extended={on},facing={facing}]"),
        'O' => format!("minecraft:observer[facing={facing},powered={on}]"),
        '|' => format!("minecraft:piston_head[facing={facing},short=false,type=normal]"),
        '$' => format!("minecraft:piston_head[facing={facing},short=false,type=sticky]"),
        _ => return None,
    })
}

fn state_token(state: &str) -> Option<String> {
    if let Some((token, _)) = PLAIN.iter().find(|(_, s)| *s == state) {
        return Some((*token).into());
    }
    let dir = glyph(facing_of(state)?);
    let kind = match block_name(state) {
        "minecraft:sticky_piston" => 'S',
        "minecraft:piston" => 'P',
        "minecraft:observer" => 'O',
        "minecraft:piston_head" if prop(state, "type") == Some("sticky") => '$',
        "minecraft:piston_head" => '|',
        _ => return None,
    };
    let on = prop(state, "extended").or(prop(state, "powered")) == Some("true");
    let token = format!("{dir}{kind}{}", if on { "*" } else { "" });
    (token_state(&token).as_deref() == Some(state)).then_some(token)
}

fn prop<'a>(state: &'a str, key: &str) -> Option<&'a str> {
    LiveSimState::prop(state, key)
}

fn block_name(state: &str) -> &str {
    state.split('[').next().unwrap_or(state)
}

fn facing_of(state: &str) -> Option<Dir> {
    dir_of_name(prop(state, "facing")?)
}

fn short(state: &str) -> &str {
    state.strip_prefix("minecraft:").unwrap_or(state)
}

/// A complete, known block state. Properties left out take the block's defaults, so what is
/// written is what a later read returns.
fn full_state(raw: &str) -> Result<String, String> {
    let (name, props) = match raw.split_once('[') {
        None => (raw, ""),
        Some((name, rest)) => (
            name,
            rest.strip_suffix(']')
                .ok_or_else(|| format!("{raw:?} has no closing bracket"))?,
        ),
    };
    let id = if name.contains(':') {
        name.to_string()
    } else {
        format!("minecraft:{name}")
    };
    let facts =
        nucleation::blockpedia::get_block(&id).ok_or_else(|| format!("unknown block {id:?}"))?;
    let mut state: BTreeMap<&str, &str> =
        facts.default_state.iter().map(|&(k, v)| (k, v)).collect();
    for pair in props.split(',').filter(|p| !p.trim().is_empty()) {
        let (key, value) = pair
            .split_once('=')
            .map(|(k, v)| (k.trim(), v.trim()))
            .ok_or_else(|| format!("{raw:?}: expected property=value, got {pair:?}"))?;
        let (key, values) = facts
            .properties
            .iter()
            .find(|(k, _)| *k == key)
            .ok_or_else(|| format!("{id} has no property {key:?}"))?;
        let value = values
            .iter()
            .find(|v| **v == value)
            .ok_or_else(|| format!("{id}: {key} must be one of {values:?}, got {value:?}"))?;
        state.insert(key, value);
    }
    if state.is_empty() {
        return Ok(id);
    }
    let props: Vec<String> = state.iter().map(|(k, v)| format!("{k}={v}")).collect();
    Ok(format!("{id}[{}]", props.join(",")))
}

/// Which world axis successive layers step along. Rows and columns cover the other two.
#[derive(Clone, Copy, PartialEq)]
enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    fn parse(args: &Value) -> Result<Self, String> {
        match args["axis"].as_str().unwrap_or("y") {
            "x" => Ok(Self::X),
            "y" => Ok(Self::Y),
            "z" => Ok(Self::Z),
            other => Err(format!("`axis` must be x, y or z, got {other:?}")),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::X => "x",
            Self::Y => "y",
            Self::Z => "z",
        }
    }

    /// Offset of a cell. Side views put the highest row first, so the last row is the floor.
    fn cell(self, layer: usize, row: usize, rows: usize, col: usize) -> P {
        let (l, r, c) = (layer as i32, row as i32, col as i32);
        let up = rows as i32 - 1 - r;
        match self {
            Self::Y => (c, l, r),
            Self::Z => (c, up, l),
            Self::X => (l, up, c),
        }
    }

    fn reading(self) -> &'static str {
        match self {
            Self::Y => "layers go up in y; rows go south (+z), columns east (+x)",
            Self::Z => "layers go south in z; rows go down in y, columns east (+x)",
            Self::X => "layers go east in x; rows go down in y, columns south (+z)",
        }
    }
}

// ---------------------------------------------------------------- the world a stroke sees

/// Blocks as the engine holds them, with the vanilla rules that classify them.
struct Rig {
    world: World,
    registry: StateRegistry,
    rules: VanillaRules,
    offset: P,
}

#[derive(Clone, Copy, Debug)]
struct Base {
    pos: Pos,
    facing: Dir,
    sticky: bool,
    extended: bool,
}

impl Base {
    fn of(pos: Pos, state: &str) -> Option<Self> {
        let sticky = match block_name(state) {
            "minecraft:sticky_piston" => true,
            "minecraft:piston" => false,
            _ => return None,
        };
        Some(Self {
            pos,
            facing: facing_of(state)?,
            sticky,
            extended: prop(state, "extended") == Some("true"),
        })
    }
}

fn rules_for(registry: &StateRegistry) -> VanillaRules {
    let mut scratch = registry.clone();
    let mut table = mc_tick::BehaviourTable::default();
    mc_tick::register_all_at(&mut scratch, &mut table, Pos::new(0, 0, 0))
}

impl Rig {
    fn of(sim: &Simulation, offset: P) -> Self {
        Self {
            world: sim.world().clone(),
            registry: sim.registry().clone(),
            rules: rules_for(sim.registry()),
            offset,
        }
    }

    /// The live simulation's blocks, or the workspace's own.
    fn open(sessions: &SessionManager, ws: &str, live: bool) -> Result<Self, String> {
        if live {
            return sessions.with_ws(ws, |w| {
                let s = w
                    .sim
                    .as_ref()
                    .ok_or("simulation not loaded; call `sim.load` first")?;
                Ok(Self::of(&s.sim, s.offset))
            });
        }
        let (sim, offset) = load(&blocks_of(sessions, ws)?, TickSettleMode::InWorld, &[])?;
        Ok(Self::of(&sim, offset))
    }

    fn state(&self, pos: Pos) -> &str {
        self.registry
            .descriptor(self.world.get(pos))
            .unwrap_or("minecraft:air")
    }

    fn at(&self, pos: Pos) -> [i32; 3] {
        outside(self.offset, pos)
    }

    fn bases(&self) -> Vec<Base> {
        self.world
            .iter_non_air()
            .filter_map(|(pos, id)| Base::of(pos, self.registry.descriptor(id)?))
            .collect()
    }

    fn view(&self) -> View<'_> {
        View {
            world: &self.world,
            rules: &self.rules,
            over: HashMap::new(),
        }
    }
}

fn outside(offset: P, pos: Pos) -> [i32; 3] {
    [
        pos.x.saturating_add(offset.0),
        pos.y.saturating_add(offset.1),
        pos.z.saturating_add(offset.2),
    ]
}

fn inside(offset: P, p: P) -> Pos {
    Pos::new(
        p.0.saturating_sub(offset.0),
        p.1.saturating_sub(offset.1),
        p.2.saturating_sub(offset.2),
    )
}

fn blocks_of(sessions: &SessionManager, ws: &str) -> Result<UniversalSchematic, String> {
    sessions.with_ws(ws, |w| {
        if w.block_count() == 0 {
            return Err("the workspace is empty; author a machine with slime.from_layers or slime.place_module".into());
        }
        w.materialized_schematic()
    })
}

fn load(
    schematic: &UniversalSchematic,
    settle: TickSettleMode,
    extra: &[&str],
) -> Result<(Simulation, P), String> {
    let (mut sim, o) =
        from_schematic_cropped(schematic, settle, extra).map_err(|e| e.to_string())?;
    sim.discard_recording();
    Ok((sim, (o.x, o.y, o.z)))
}

/// How a block answers a piston.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Cell {
    Air,
    /// Refuses every stroke.
    Fixed,
    /// Breaks in front of a stroke and never sticks.
    Breaks,
    /// Glazed terracotta: pushed, never dragged.
    PushOnly,
    Slime,
    Honey,
    Plain,
}

impl Cell {
    fn sticky(self) -> bool {
        matches!(self, Cell::Slime | Cell::Honey)
    }

    fn adheres(self, other: Cell) -> bool {
        match (self.sticky(), other.sticky()) {
            (false, false) => false,
            (true, true) => self == other,
            _ => true,
        }
    }

    fn other_kind(self) -> Cell {
        if self == Cell::Slime {
            Cell::Honey
        } else {
            Cell::Slime
        }
    }
}

/// A world with some cells replaced, for asking what a different build would do.
struct View<'a> {
    world: &'a World,
    rules: &'a VanillaRules,
    over: HashMap<Pos, Cell>,
}

impl View<'_> {
    fn cell(&self, pos: Pos) -> Cell {
        if let Some(&c) = self.over.get(&pos) {
            return c;
        }
        let (w, r) = (self.world, self.rules);
        if r.is_empty(w, pos) {
            Cell::Air
        } else if r.destroys(w, pos) {
            Cell::Breaks
        } else if !r.is_movable(w, pos) {
            Cell::Fixed
        } else if let Some(kind) = r.sticky(w, pos) {
            if kind == Sticky::Slime {
                Cell::Slime
            } else {
                Cell::Honey
            }
        } else if r.push_only(w, pos) {
            Cell::PushOnly
        } else {
            Cell::Plain
        }
    }

    /// The same view after `plan` has moved its blocks one step along `dir`.
    fn after(&self, plan: &Plan, dir: Dir) -> View<'_> {
        let mut over = self.over.clone();
        for &p in plan.cells.iter().chain(&plan.breaks) {
            over.insert(p, Cell::Air);
        }
        for &p in &plan.cells {
            over.insert(p.offset(dir), self.cell(p));
        }
        View {
            world: self.world,
            rules: self.rules,
            over,
        }
    }
}

// ---------------------------------------------------------------- why a stroke is refused

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stop {
    Limit,
    Fixed,
}

/// How a block came to be part of a structure.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Via {
    Pushed,
    Dragged,
    Stuck,
}

#[derive(Clone, Copy, Debug)]
struct Halt {
    stop: Stop,
    /// The cell that cannot move, or the first one past the limit.
    cell: Pos,
    /// The block that ran into it.
    from: Pos,
    via: Via,
}

/// `PistonStructureResolver`, remembering how it reached every block.
struct Walk<'a> {
    view: &'a View<'a>,
    piston: Pos,
    dir: Dir,
    limit: usize,
    /// Count the whole structure: note an immovable cell and keep going.
    census: bool,
    cells: Vec<Pos>,
    breaks: Vec<Pos>,
    came: HashMap<Pos, (Pos, Via)>,
}

impl<'a> Walk<'a> {
    fn new(view: &'a View<'a>, piston: Pos, dir: Dir, census: bool) -> Self {
        Self {
            view,
            piston,
            dir,
            limit: if census {
                FULL_LOAD_CAP
            } else {
                MAX_PUSH_DEPTH
            },
            census,
            cells: Vec::new(),
            breaks: Vec::new(),
            came: HashMap::new(),
        }
    }

    fn full(&self, extra: usize, cell: Pos, from: Pos, via: Via) -> Result<(), Halt> {
        if self.cells.len() + extra > self.limit {
            return Err(Halt {
                stop: Stop::Limit,
                cell,
                from,
                via,
            });
        }
        Ok(())
    }

    fn line(&mut self, origin: Pos, face: Dir, from: Pos, via: Via) -> Result<(), Halt> {
        let kind = self.view.cell(origin);
        if matches!(kind, Cell::Air | Cell::Fixed | Cell::Breaks)
            || (kind == Cell::PushOnly && face != self.dir)
            || origin == self.piston
            || self.cells.contains(&origin)
        {
            return Ok(());
        }
        self.full(1, origin, from, via)?;
        self.came.entry(origin).or_insert((from, via));
        // What a sticky block drags along behind it.
        let mut chain = vec![origin];
        let (mut at, mut kind) = (origin, kind);
        while kind.sticky() {
            let back = at.offset(self.dir.opposite());
            let next = self.view.cell(back);
            if matches!(
                next,
                Cell::Air | Cell::Fixed | Cell::Breaks | Cell::PushOnly
            ) || !kind.adheres(next)
                || back == self.piston
            {
                break;
            }
            self.full(chain.len() + 1, back, at, Via::Dragged)?;
            self.came.entry(back).or_insert((at, Via::Dragged));
            chain.push(back);
            (at, kind) = (back, next);
        }
        let mut added = chain.len();
        self.cells.extend(chain.into_iter().rev());
        // What is shoved ahead of it.
        let mut at = origin;
        loop {
            let next = at.offset(self.dir);
            if let Some(met) = self.cells.iter().position(|&p| p == next) {
                self.cells[met..].rotate_right(added);
                for i in 0..=(met + added).min(self.cells.len() - 1) {
                    self.branch(self.cells[i])?;
                }
                return Ok(());
            }
            match self.view.cell(next) {
                Cell::Air => return Ok(()),
                kind if kind == Cell::Fixed || next == self.piston => {
                    if self.census {
                        return Ok(());
                    }
                    return Err(Halt {
                        stop: Stop::Fixed,
                        cell: next,
                        from: at,
                        via: Via::Pushed,
                    });
                }
                Cell::Breaks => {
                    if !self.breaks.contains(&next) {
                        self.breaks.push(next);
                    }
                    return Ok(());
                }
                _ => {}
            }
            self.full(1, next, at, Via::Pushed)?;
            self.came.entry(next).or_insert((at, Via::Pushed));
            self.cells.push(next);
            added += 1;
            at = next;
        }
    }

    fn branch(&mut self, pos: Pos) -> Result<(), Halt> {
        let kind = self.view.cell(pos);
        if !kind.sticky() {
            return Ok(());
        }
        for dir in ALL_DIRS {
            let side = pos.offset(dir);
            if dir.axis() != self.dir.axis() && kind.adheres(self.view.cell(side)) {
                self.line(side, dir, pos, Via::Stuck)?;
            }
        }
        Ok(())
    }

    fn run(&mut self, start: Pos, face: Dir) -> Result<(), Halt> {
        match self.view.cell(start) {
            Cell::Breaks => {
                self.breaks.push(start);
                return Ok(());
            }
            Cell::Fixed => {
                return Err(Halt {
                    stop: Stop::Fixed,
                    cell: start,
                    from: self.piston,
                    via: Via::Pushed,
                })
            }
            _ => {}
        }
        self.line(start, face, self.piston, Via::Pushed)?;
        let mut i = 0;
        while i < self.cells.len() {
            self.branch(self.cells[i])?;
            i += 1;
        }
        Ok(())
    }
}

/// One stroke of one piston.
struct Plan {
    /// Nothing in front to move, or nothing the head can hold.
    idle: bool,
    cells: Vec<Pos>,
    breaks: Vec<Pos>,
    /// Size of the whole structure, past the limit too.
    load: usize,
    halt: Option<Halt>,
    came: HashMap<Pos, (Pos, Via)>,
}

impl Plan {
    fn ok(&self) -> bool {
        self.halt.is_none()
    }

    /// From the piston to `cell`, each block that led to the next.
    fn path(&self, base: Pos) -> Vec<Pos> {
        let Some(halt) = self.halt else {
            return Vec::new();
        };
        let mut path = vec![halt.cell];
        let mut at = halt.from;
        while at != base && path.len() < 64 {
            path.push(at);
            match self.came.get(&at) {
                Some(&(from, _)) => at = from,
                None => break,
            }
        }
        path.reverse();
        path
    }
}

fn plan(view: &View<'_>, base: Base, pull: bool) -> Plan {
    let (start, dir, face) = if pull {
        (
            base.pos.offset(base.facing).offset(base.facing),
            base.facing.opposite(),
            base.facing,
        )
    } else {
        (base.pos.offset(base.facing), base.facing, base.facing)
    };
    let kind = view.cell(start);
    if kind == Cell::Air || (pull && matches!(kind, Cell::Fixed | Cell::PushOnly | Cell::Breaks)) {
        return Plan {
            idle: true,
            cells: Vec::new(),
            breaks: Vec::new(),
            load: 0,
            halt: None,
            came: HashMap::new(),
        };
    }
    let mut walk = Walk::new(view, base.pos, dir, false);
    let halt = walk.run(start, face).err();
    let (cells, breaks, came) = (walk.cells, walk.breaks, walk.came);
    let mut plan = Plan {
        idle: false,
        load: cells.len(),
        cells,
        breaks,
        halt,
        came,
    };
    if halt.is_some() {
        let mut census = Walk::new(view, base.pos, dir, true);
        let _ = census.run(start, face);
        plan.load = census.cells.len();
        for (cell, from) in census.came {
            plan.came.entry(cell).or_insert(from);
        }
    }
    plan
}

/// Two lanes, each with its own piston, held together by one kind of sticky block.
#[derive(Clone, Debug)]
struct Fused {
    a: Pos,
    b: Pos,
    lane: Vec<Pos>,
    to: Cell,
}

/// Whether changing the sticky block of a neighbouring lane would let the stroke through.
/// Only lanes with a piston of their own count: a passive one is cargo, not a second lane.
fn fused(view: &View<'_>, base: Base, pull: bool, plan: &Plan, bases: &[Base]) -> Option<Fused> {
    plan.halt?;
    let mut stuck: Vec<(Pos, Pos)> = plan
        .came
        .iter()
        .filter(|(_, (_, via))| *via == Via::Stuck)
        .map(|(&b, &(a, _))| (a, b))
        .filter(|&(a, b)| view.cell(b).sticky() && view.cell(a) == view.cell(b))
        .collect();
    stuck.sort();
    for (a, b) in stuck {
        let kind = view.cell(b);
        // Everything of that kind on the far side of the joint.
        let (dx, dy, dz) = (b.x - a.x, b.y - a.y, b.z - a.z);
        let depth = |p: Pos| (p.x - b.x) * dx + (p.y - b.y) * dy + (p.z - b.z) * dz;
        let mut lane = vec![b];
        let mut known = HashSet::from([b]);
        let mut i = 0;
        while i < lane.len() && lane.len() < FULL_LOAD_CAP {
            for dir in ALL_DIRS {
                let p = lane[i].offset(dir);
                if depth(p) >= 0 && view.cell(p) == kind && known.insert(p) {
                    lane.push(p);
                }
            }
            i += 1;
        }
        lane.sort();
        if known.contains(&base.pos.offset(base.facing)) {
            continue;
        }
        let driven = bases.iter().any(|q| {
            q.pos != base.pos
                && (lane.contains(&q.pos.offset(q.facing))
                    || (q.extended && lane.contains(&q.pos.offset(q.facing).offset(q.facing))))
        });
        if !driven {
            continue;
        }
        let mut over = view.over.clone();
        over.extend(lane.iter().map(|&p| (p, kind.other_kind())));
        let changed = View {
            world: view.world,
            rules: view.rules,
            over,
        };
        if self::plan(&changed, base, pull).ok() {
            return Some(Fused {
                a,
                b,
                lane,
                to: kind.other_kind(),
            });
        }
    }
    None
}

fn why_fixed(state: &str) -> &'static str {
    match block_name(state) {
        "minecraft:moving_piston" => "is still in flight",
        "minecraft:piston" | "minecraft:sticky_piston" => "is extended",
        "minecraft:piston_head" => "is the head of an extended piston",
        "minecraft:obsidian"
        | "minecraft:crying_obsidian"
        | "minecraft:bedrock"
        | "minecraft:respawn_anchor"
        | "minecraft:reinforced_deepslate" => "never moves",
        _ => "is immovable (block entity or unbreakable)",
    }
}

/// A refusal in one sentence, and the same facts as fields.
fn halt_json(rig: &Rig, base: Base, plan: &Plan) -> Value {
    let Some(halt) = plan.halt else {
        return Value::Null;
    };
    let state = short(rig.state(halt.cell));
    let how = match halt.via {
        Via::Pushed if halt.from == base.pos => "directly in front of the piston".to_string(),
        via => {
            let verb = match via {
                Via::Pushed => "is pushed by",
                Via::Dragged => "is dragged behind",
                Via::Stuck => "sticks to",
            };
            format!(
                "{verb} {} at {:?}",
                short(rig.state(halt.from)),
                rig.at(halt.from)
            )
        }
    };
    let explain = match halt.stop {
        Stop::Limit => format!(
            "the structure has {} blocks, {} over the limit of {MAX_PUSH_DEPTH}; {state} at {:?} is the first one too many and {how}",
            plan.load,
            plan.load.saturating_sub(MAX_PUSH_DEPTH),
            rig.at(halt.cell)
        ),
        Stop::Fixed if halt.cell == base.pos => {
            format!("the structure reaches round to the piston that pushes it: it {how}")
        }
        Stop::Fixed => {
            let at = rig.at(halt.cell);
            if halt.from == base.pos {
                format!("{state} at {at:?} {} and is {how}", why_fixed(rig.state(halt.cell)))
            } else {
                format!("{state} at {at:?} {}; it {how}", why_fixed(rig.state(halt.cell)))
            }
        }
    };
    json!({
        "cause": cause_name(halt),
        "pos": rig.at(halt.cell),
        "state": state,
        "path": plan.path(base.pos).into_iter().map(|p| rig.at(p)).collect::<Vec<_>>(),
        "explain": explain
    })
}

fn cause_name(halt: Halt) -> &'static str {
    match halt.stop {
        Stop::Limit => "push_limit",
        Stop::Fixed => "immovable_anchor",
    }
}

fn stroke_json(rig: &Rig, base: Base, stroke: &str, plan: &Plan, cells: bool) -> Value {
    let mut out = json!({
        "stroke": stroke,
        "can_move": plan.ok(),
        "load": plan.load,
        "headroom": MAX_PUSH_DEPTH as i64 - plan.load as i64
    });
    if plan.idle {
        out["moves_nothing"] = json!(true);
    }
    if cells && !plan.cells.is_empty() {
        let mut moved: Vec<_> = plan.cells.iter().map(|&p| rig.at(p)).collect();
        moved.sort();
        out["blocks"] = json!(moved);
    }
    if !plan.breaks.is_empty() {
        out["breaks"] = plan
            .breaks
            .iter()
            .map(|&p| json!({ "pos": rig.at(p), "state": short(rig.state(p)) }))
            .collect();
    }
    if plan.halt.is_some() {
        out["blocker"] = halt_json(rig, base, plan);
    }
    out
}

/// The next stroke of a piston, and for a sticky one the retraction that follows it.
fn preview(rig: &Rig, base: Base, bases: &[Base], cells: bool) -> (Value, bool) {
    let view = rig.view();
    let mut out = json!({
        "pos": rig.at(base.pos),
        "piston": format!("{}{}", glyph(base.facing), if base.sticky { "S" } else { "P" }),
        "extended": base.extended
    });
    let fields = out.as_object_mut().unwrap();
    let mut add = |stroke: &str, view: &View<'_>, pull: bool| {
        let plan = plan(view, base, pull);
        let mut v = stroke_json(rig, base, stroke, &plan, cells);
        if let Some(f) = fused(view, base, pull, &plan, bases) {
            v["blocker"]["cause"] = json!("cross_adhesion");
            v["blocker"]["fix"] = json!(fused_fix(rig, &f));
        }
        fields.insert(stroke.into(), v);
        plan
    };
    if base.extended {
        let ok = !base.sticky || {
            let mut open = rig.view();
            open.over.insert(base.pos.offset(base.facing), Cell::Air);
            add("pull", &open, true).ok()
        };
        return (out, ok);
    }
    let push = add("push", &view, false);
    let mut ok = push.ok();
    if ok && base.sticky {
        ok &= add("pull", &view.after(&push, base.facing), true).ok();
    }
    (out, ok)
}

fn fused_fix(rig: &Rig, f: &Fused) -> String {
    format!(
        "{:?} sticks to {:?} and joins two lanes that have their own pistons; make {:?} {}",
        rig.at(f.a),
        rig.at(f.b),
        f.lane
            .iter()
            .take(MAX_LISTED)
            .map(|&p| rig.at(p))
            .collect::<Vec<_>>(),
        if f.to == Cell::Honey {
            "honey_block"
        } else {
            "slime_block"
        }
    )
}

// ---------------------------------------------------------------- inspect

/// Sticky blocks of one kind that move as one, with everything they hold.
fn islands(rig: &Rig, area: Option<(P, P)>) -> (Vec<String>, Vec<String>) {
    let view = rig.view();
    let sticky: Vec<Pos> = rig
        .world
        .iter_non_air()
        .map(|(p, _)| p)
        .filter(|&p| view.cell(p).sticky())
        .collect();
    let mut seen: HashSet<Pos> = HashSet::new();
    let mut held: BTreeMap<Pos, BTreeSet<usize>> = BTreeMap::new();
    let mut out = Vec::new();
    let mut id = 0;
    for start in sticky {
        if !seen.insert(start) {
            continue;
        }
        id += 1;
        let kind = view.cell(start);
        let (mut group, mut drags) = (vec![start], BTreeSet::new());
        let mut i = 0;
        while i < group.len() {
            for dir in ALL_DIRS {
                let p = group[i].offset(dir);
                match view.cell(p) {
                    c if c == kind => {
                        if seen.insert(p) {
                            group.push(p);
                        }
                    }
                    Cell::Plain => {
                        drags.insert(p);
                        held.entry(p).or_default().insert(id);
                    }
                    _ => {}
                }
            }
            i += 1;
        }
        let (mut lo, mut hi) = (start, start);
        for p in &group {
            lo = Pos::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
            hi = Pos::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
        }
        if !group.iter().any(|&p| within(rig.at(p).into(), area)) {
            continue;
        }
        out.push(format!(
            "#{id} {} x{} holds {} {:?}..{:?}",
            if kind == Cell::Slime {
                "slime"
            } else {
                "honey"
            },
            group.len(),
            drags.len(),
            rig.at(lo),
            rig.at(hi)
        ));
    }
    let shared = held
        .into_iter()
        .filter(|(p, ids)| ids.len() > 1 && within(rig.at(*p).into(), area))
        .map(|(p, ids)| {
            let ids: Vec<String> = ids.iter().map(|i| format!("#{i}")).collect();
            format!(
                "{} {:?} {}",
                block_name(short(rig.state(p))),
                rig.at(p),
                ids.join("+")
            )
        })
        .collect();
    (out, shared)
}

fn region(args: &Value) -> Result<Option<(P, P)>, String> {
    let read = |key: &str| match &args[key] {
        Value::Null => Ok(None),
        v => parse_p3(v, key).map(Some),
    };
    match (read("min")?, read("max")?) {
        (None, None) => Ok(None),
        (Some(a), Some(b)) => Ok(Some((
            (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2)),
            (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2)),
        ))),
        _ => Err("give both `min` and `max`, or neither".into()),
    }
}

fn within(p: P, area: Option<(P, P)>) -> bool {
    area.is_none_or(|(a, b)| {
        p.0 >= a.0 && p.1 >= a.1 && p.2 >= a.2 && p.0 <= b.0 && p.1 <= b.1 && p.2 <= b.2
    })
}

fn inspect(sessions: &SessionManager, ws: &str, args: &Value) -> Result<Value, String> {
    let axis = Axis::parse(args)?;
    let live = args["live"].as_bool().unwrap_or(false);
    let area = region(args)?;
    let mut cells = sessions.with_ws(ws, |w| {
        if !live {
            return Ok(w.snapshot_cells());
        }
        let s = w
            .sim
            .as_ref()
            .ok_or("simulation not loaded; call `sim.load` first")?;
        Ok(s.snapshot_cells())
    })?;
    cells.retain(|&p, _| within(p, area));
    if cells.is_empty() {
        return Ok(json!({ "blocks": 0, "layers": [], "legend": {}, "summary": "no blocks here" }));
    }
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    for &(x, y, z) in cells.keys() {
        for (i, v) in [x, y, z].into_iter().enumerate() {
            lo[i] = lo[i].min(v);
            hi[i] = hi[i].max(v);
        }
    }
    let size = [0, 1, 2].map(|i| i64::from(hi[i]) - i64::from(lo[i]) + 1);
    let volume: i128 = size.iter().map(|&n| i128::from(n)).product();
    if volume > i128::from(MAX_CELLS) {
        return Err(format!(
            "{}x{}x{} is over {MAX_CELLS} cells; pass `min` and `max` around the machine",
            size[0], size[1], size[2]
        ));
    }
    // Other blocks get the next free letter, and the legend says which.
    let mut names: HashMap<&str, String> = HashMap::new();
    let mut legend = Map::new();
    let mut spare = (0..).flat_map(|n: u32| {
        ('a'..='z')
            .filter(|c| dir_of_glyph(*c).is_none())
            .map(move |c| {
                if n == 0 {
                    c.to_string()
                } else {
                    format!("{c}{n}")
                }
            })
    });
    for state in cells.values() {
        if !names.contains_key(state.as_str()) {
            let token = state_token(state).unwrap_or_else(|| spare.next().unwrap());
            legend.insert(token.clone(), json!(short(state)));
            names.insert(state, token);
        }
    }
    let n = size.map(|v| v as usize);
    let (count, rows, cols) = match axis {
        Axis::Y => (n[1], n[2], n[0]),
        Axis::Z => (n[2], n[1], n[0]),
        Axis::X => (n[0], n[1], n[2]),
    };
    let token = |layer: usize, row: usize, col: usize| {
        let d = axis.cell(layer, row, rows, col);
        let state = cells.get(&(lo[0] + d.0, lo[1] + d.1, lo[2] + d.2))?;
        Some(names[state.as_str()].as_str())
    };
    // Columns line up across every layer, each as wide as its widest token.
    let widths: Vec<usize> = (0..cols)
        .map(|c| {
            (0..count)
                .flat_map(|l| (0..rows).map(move |r| (l, r)))
                .filter_map(|(l, r)| token(l, r, c))
                .map(str::len)
                .max()
                .unwrap_or(1)
        })
        .collect();
    let layers: Vec<Vec<String>> = (0..count)
        .map(|l| {
            if (0..rows).all(|r| (0..cols).all(|c| token(l, r, c).is_none())) {
                return Vec::new();
            }
            (0..rows)
                .map(|r| {
                    let line: Vec<String> = widths
                        .iter()
                        .enumerate()
                        .map(|(c, &w)| format!("{:<w$}", token(l, r, c).unwrap_or(".")))
                        .collect();
                    line.join(" ").trim_end().to_string()
                })
                .collect()
        })
        .collect();
    let mut out = json!({
        "origin": lo,
        "size": size,
        "axis": axis.name(),
        "reading": axis.reading(),
        "blocks": cells.len(),
        "layers": layers,
        "legend": legend
    });
    match Rig::open(sessions, ws, live) {
        Ok(rig) => {
            let (list, shared) = islands(&rig, area);
            let bases = rig.bases();
            let mut pistons = Vec::new();
            let (mut total, mut blocked) = (0, 0);
            for &base in bases.iter().filter(|b| within(rig.at(b.pos).into(), area)) {
                total += 1;
                let (v, ok) = preview(&rig, base, &bases, false);
                blocked += usize::from(!ok);
                if pistons.len() < MAX_LISTED {
                    pistons.push(json!(piston_line(&v)));
                }
            }
            out["summary"] = json!(format!(
                "{} blocks, {total} pistons ({blocked} blocked), {} adhesion islands",
                cells.len(),
                list.len()
            ));
            out["pistons"] = json!(pistons);
            out["islands"] = list.into_iter().take(MAX_LISTED).collect();
            if !shared.is_empty() {
                out["shared_blocks"] = json!(&shared[..shared.len().min(16)]);
                out["shared_total"] = json!(shared.len());
            }
        }
        // The drawing does not need the engine, so an unsupported block only costs the analysis.
        Err(e) => out["analysis_unavailable"] = json!(e),
    }
    Ok(out)
}

/// `>S [2,0,1] push 2/12, pull 5/12`.
fn piston_line(v: &Value) -> String {
    let mut line = format!("{} {}", v["piston"].as_str().unwrap_or("?"), v["pos"]);
    if v["extended"] == true {
        line += " extended";
    }
    for stroke in ["push", "pull"] {
        let s = &v[stroke];
        if s.is_null() {
            continue;
        }
        line += &format!(" {stroke} {}/{MAX_PUSH_DEPTH}", s["load"]);
        if s["can_move"] == false {
            line += &format!(
                " BLOCKED {} at {}",
                s["blocker"]["cause"].as_str().unwrap_or("?"),
                s["blocker"]["pos"]
            );
        }
    }
    line
}

// ---------------------------------------------------------------- from_layers

fn layer_rows(v: &Value, i: usize) -> Result<Vec<String>, String> {
    match v {
        Value::String(s) if s.trim().is_empty() => Ok(Vec::new()),
        Value::String(s) => Ok(s.split(['\n', '/']).map(ToOwned::to_owned).collect()),
        Value::Array(rows) => rows
            .iter()
            .map(|r| {
                r.as_str()
                    .map(ToOwned::to_owned)
                    .ok_or_else(|| format!("layer {i}: every row must be a string"))
            })
            .collect(),
        _ => Err(format!(
            "layer {i} must be a string or an array of row strings"
        )),
    }
}

fn from_layers(sessions: &SessionManager, ws: &str, args: &Value) -> Result<Value, String> {
    let axis = Axis::parse(args)?;
    let origin = match &args["origin"] {
        Value::Null => (0, 0, 0),
        v => parse_p3(v, "origin")?,
    };
    let layers = args["layers"]
        .as_array()
        .ok_or("missing `layers`: one entry per layer")?;
    let mut legend: HashMap<&str, String> = HashMap::new();
    let mut errors = Vec::new();
    for (token, state) in args["legend"].as_object().into_iter().flatten() {
        if matches!(token.as_str(), "." | "_")
            || token.is_empty()
            || token.contains(char::is_whitespace)
        {
            errors.push(format!("legend: {token:?} cannot be a token"));
            continue;
        }
        match state
            .as_str()
            .ok_or_else(|| "expected a block state string".to_string())
            .and_then(full_state)
        {
            Ok(s) => {
                legend.insert(token, s);
            }
            Err(e) => errors.push(format!("legend {token:?}: {e}")),
        }
    }
    let mut writes: Vec<(P, String)> = Vec::new();
    let (mut kept, mut visited) = (0usize, 0i64);
    for (l, layer) in layers.iter().enumerate() {
        let rows = layer_rows(layer, l)?;
        let mut width = None;
        for (r, row) in rows.iter().enumerate() {
            let tokens: Vec<&str> = row.split_whitespace().collect();
            visited += tokens.len() as i64;
            if visited > MAX_CELLS {
                return Err(format!("one call may write at most {MAX_CELLS} cells"));
            }
            if *width.get_or_insert(tokens.len()) != tokens.len() {
                errors.push(format!(
                    "layer {l} row {r}: {} cells, but row 0 has {}; separate every cell with a space",
                    tokens.len(),
                    width.unwrap_or(0)
                ));
            }
            for (c, token) in tokens.into_iter().enumerate() {
                if token == "_" {
                    kept += 1;
                    continue;
                }
                let state = if token == "." {
                    Some("minecraft:air".into())
                } else {
                    legend.get(token).cloned().or_else(|| token_state(token))
                };
                match state {
                    Some(s) => writes.push((add_p3(origin, axis.cell(l, r, rows.len(), c))?, s)),
                    None if errors.len() < 8 => {
                        errors.push(format!(
                            "layer {l} row {r} column {c}: unknown token {token:?}"
                        ));
                    }
                    None => {}
                }
            }
        }
    }
    if !errors.is_empty() {
        errors.truncate(8);
        return Err(format!(
            "{}. Nothing was placed. {NOTATION}. Name other blocks in `legend`.",
            errors.join("; ")
        ));
    }
    if writes.is_empty() {
        return Err("`layers` holds no cells".into());
    }
    let written: HashSet<P> = writes.iter().map(|(p, _)| *p).collect();
    let cleared = writes.iter().filter(|(_, s)| s == "minecraft:air").count();
    let schematic = sessions.with_ws_mut(ws, |w| {
        if args["clear"].as_bool().unwrap_or(false) {
            for p in w
                .snapshot_cells()
                .into_keys()
                .filter(|p| !written.contains(p))
            {
                w.put(p, "minecraft:air")?;
            }
        }
        put_all(w, &writes)?;
        w.materialized_schematic()
    })?;
    let strict = args["require_movable"].as_bool().unwrap_or(false);
    let mut out = json!({
        "placed": writes.len() - cleared,
        "air": cleared,
        "kept": kept,
        "origin": [origin.0, origin.1, origin.2]
    });
    match check(&schematic, &written) {
        Ok((pistons, blocked)) => {
            if strict && !blocked.is_empty() {
                return Err(format!(
                    "blocked pistons, nothing was placed: {}",
                    blocked.join("; ")
                ));
            }
            out["pistons"] = json!(pistons);
            out["blocked"] = json!(blocked.len());
        }
        Err(e) if strict => {
            return Err(format!("cannot check the pistons, nothing was placed: {e}"))
        }
        Err(e) => out["analysis_unavailable"] = json!(e),
    }
    Ok(out)
}

fn put_all(w: &mut Workspace, writes: &[(P, String)]) -> Result<(), String> {
    for (p, state) in writes {
        w.put(*p, state)?;
    }
    Ok(())
}

/// Preview every piston among `cells`: one line each, and the refusals spelled out.
fn check(
    schematic: &UniversalSchematic,
    cells: &HashSet<P>,
) -> Result<(Vec<String>, Vec<String>), String> {
    if schematic
        .iter_blocks()
        .all(|(_, s)| s.name == "minecraft:air")
    {
        return Ok((Vec::new(), Vec::new()));
    }
    let (sim, offset) = load(schematic, TickSettleMode::InWorld, &[])?;
    let rig = Rig::of(&sim, offset);
    let bases = rig.bases();
    let (mut lines, mut blocked) = (Vec::new(), Vec::new());
    for &base in bases
        .iter()
        .filter(|b| cells.contains(&rig.at(b.pos).into()))
    {
        let (v, ok) = preview(&rig, base, &bases, false);
        if !ok {
            let s = if v["push"]["can_move"] == false {
                &v["push"]
            } else {
                &v["pull"]
            };
            blocked.push(format!(
                "{} at {}: {}",
                v["piston"].as_str().unwrap_or("?"),
                v["pos"],
                s["blocker"]["explain"].as_str().unwrap_or("?")
            ));
        }
        if lines.len() < MAX_LISTED {
            lines.push(piston_line(&v));
        }
    }
    Ok((lines, blocked))
}

// ---------------------------------------------------------------- place_module

/// A design in its own frame: columns run forward, rows to the right. `f`, `b` and `r` point
/// forward, back and right, `K` is the chosen sticky block and `J` the other one.
struct Module {
    name: &'static str,
    rows: &'static [&'static str],
    /// Forward and side offset of the first cell. The origin is the rear observer of an
    /// engine, or the cell an engine's observer watches for a station or starter.
    first: (i32, i32),
    /// Cells to trigger, as (kind, forward, side): departures, then the way back.
    go: &'static [(&'static str, i32, i32)],
    back: &'static [(&'static str, i32, i32)],
    vertical: Option<bool>,
}

/// Observers touch the backs of their pistons. Engines that send the pulse through the slime
/// block instead are two blocks smaller, but honey does not conduct and stops them dead.
const MODULES: [Module; 6] = [
    Module {
        name: "one_way_engine",
        rows: &["bO fP K .", "K K bS fO"],
        first: (0, 0),
        go: &[("update", -1, 0)],
        back: &[],
        vertical: None,
    },
    Module {
        name: "two_way_engine",
        rows: &["bO fS K K", "K K bS fO"],
        first: (0, 0),
        go: &[("update", -1, 0)],
        back: &[("update", 4, 1)],
        vertical: None,
    },
    Module {
        name: "dual_lane_engine",
        rows: &["K K bS fO", "bO fS K K", "bO fS J J", "J J bS fO"],
        first: (0, -1),
        go: &[("update", -1, 0), ("update", -1, 1)],
        back: &[("update", 4, -1), ("update", 4, 2)],
        vertical: None,
    },
    Module {
        name: "vertical_elevator",
        rows: &["bO fS K K", "K K bS fO"],
        first: (0, 0),
        go: &[("update", -1, 0)],
        back: &[("update", 4, 1)],
        vertical: Some(true),
    },
    Module {
        name: "return_station",
        rows: &["D C V"],
        first: (0, 0),
        go: &[("use", 2, 0)],
        back: &[],
        vertical: None,
    },
    Module {
        name: "observer_starter",
        rows: &["rO", "N"],
        first: (0, 0),
        go: &[("use", 0, 1)],
        back: &[],
        vertical: None,
    },
];

fn module_state(token: &str, forward: Dir, right: Dir, honey: bool) -> Option<String> {
    let sticky = |honey: bool| token_state(if honey { "H" } else { "S" });
    match token {
        "K" => sticky(honey),
        "J" => sticky(!honey),
        // A hopper refuses to move, and redstone changes its state for the observer to see.
        // Unlike a dispenser it does not conduct, so a piston hanging below it stays unpowered.
        "D" => Some("minecraft:hopper[enabled=true,facing=down]".into()),
        "V" => Some(match forward {
            Dir::Up => "minecraft:lever[face=floor,facing=north,powered=false]".into(),
            Dir::Down => "minecraft:lever[face=ceiling,facing=north,powered=false]".into(),
            d => format!(
                "minecraft:lever[face=wall,facing={},powered=false]",
                d.name()
            ),
        }),
        _ => {
            let dir = match token.chars().next()? {
                'f' => forward,
                'b' => forward.opposite(),
                'r' => right,
                _ => return token_state(token),
            };
            token_state(&format!("{}{}", glyph(dir), &token[1..]))
        }
    }
}

fn place_module(sessions: &SessionManager, ws: &str, args: &Value) -> Result<Value, String> {
    let names = || {
        MODULES
            .iter()
            .map(|m| m.name)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let name = args["module"]
        .as_str()
        .ok_or_else(|| format!("missing `module`: {}", names()))?;
    let module = MODULES
        .iter()
        .find(|m| m.name == name)
        .ok_or_else(|| format!("unknown module {name:?}: {}", names()))?;
    let origin = match &args["origin"] {
        Value::Null => (0, 0, 0),
        v => parse_p3(v, "origin")?,
    };
    let default = if module.vertical == Some(true) {
        "up"
    } else {
        "east"
    };
    let facing = args["facing"].as_str().unwrap_or(default);
    let forward = dir_of_name(facing).ok_or_else(|| format!("unknown facing {facing:?}"))?;
    if module.vertical.is_some_and(|v| v != (forward.axis() == 1)) {
        return Err(format!("{name} faces up or down, got {facing:?}"));
    }
    let honey = match args["sticky"].as_str().unwrap_or("slime") {
        "slime" => false,
        "honey" => true,
        other => return Err(format!("`sticky` must be slime or honey, got {other:?}")),
    };
    // To the right of travel, so lanes keep their order when the module turns.
    let right = match forward {
        // A starter turns its second row up instead, or the hull would drag it away.
        Dir::Up | Dir::Down if name == "observer_starter" => Dir::North,
        _ if name == "observer_starter" => Dir::Up,
        Dir::East => Dir::South,
        Dir::South => Dir::West,
        Dir::West => Dir::North,
        _ => Dir::East,
    };
    let at = |along: i32, side: i32| -> Result<P, String> {
        let ((a, b, c), (x, y, z)) = (forward.delta(), right.delta());
        add_p3(
            origin,
            (
                a * along + x * side,
                b * along + y * side,
                c * along + z * side,
            ),
        )
    };
    let mut writes = Vec::new();
    for (row, line) in module.rows.iter().enumerate() {
        for (col, token) in line.split(' ').enumerate().filter(|(_, t)| *t != ".") {
            let state =
                module_state(token, forward, right, honey).expect("module tokens are known");
            writes.push((
                at(module.first.0 + col as i32, module.first.1 + row as i32)?,
                state,
            ));
        }
    }
    let cells: HashSet<P> = writes.iter().map(|(p, _)| *p).collect();
    let mut trial = sessions.with_ws(ws, |w| {
        if !args["overwrite"].as_bool().unwrap_or(false) {
            let taken: Vec<String> = writes
                .iter()
                .filter_map(|(p, _)| {
                    Some(format!(
                        "{} at {p:?}",
                        short(&w.cell_state(p.0, p.1, p.2, false)?)
                    ))
                })
                .take(4)
                .collect();
            if !taken.is_empty() {
                return Err(format!(
                    "{name} would replace {}; move `origin` or pass overwrite:true",
                    taken.join(", ")
                ));
            }
        }
        w.materialized_schematic()
    })?;
    for (p, state) in &writes {
        trial
            .set_block_from_string(p.0, p.1, p.2, state)
            .map_err(|e| format!("{p:?}: {e}"))?;
    }
    let (pistons, blocked) = check(&trial, &cells)?;
    if !blocked.is_empty() && !args["force"].as_bool().unwrap_or(false) {
        return Err(format!(
            "{name} could not move here, nothing was placed: {}",
            blocked.join("; ")
        ));
    }
    sessions.with_ws_mut(ws, |w| put_all(w, &writes))?;
    let trigger = |&(kind, along, side): &(&'static str, i32, i32)| -> Result<Value, String> {
        Ok(Trigger::new(kind, at(along, side)?).json())
    };
    let go = module
        .go
        .iter()
        .map(trigger)
        .collect::<Result<Vec<_>, _>>()?;
    let back = module
        .back
        .iter()
        .map(trigger)
        .collect::<Result<Vec<_>, _>>()?;
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    for p in &cells {
        for (i, v) in [p.0, p.1, p.2].into_iter().enumerate() {
            lo[i] = lo[i].min(v);
            hi[i] = hi[i].max(v);
        }
    }
    let mut out = json!({
        "module": name,
        "facing": forward.name(),
        "placed": writes.len(),
        "min": lo,
        "max": hi,
        "pistons": pistons,
        "blocked": blocked.len(),
        "trigger": go[0]
    });
    if go.len() > 1 {
        out["then"] = json!(go[1..]);
    }
    if !back.is_empty() {
        out["reverse"] = json!(back);
    }
    if module.rows.len() > 1 {
        // Where a return_station or observer_starter goes, before adding travel distance.
        let side = module.first.1
            + module
                .rows
                .iter()
                .position(|r| r.ends_with("fO"))
                .unwrap_or(0) as i32;
        let (nose, tail) = (at(4, side)?, at(-1, 0)?);
        out["nose"] = json!([nose.0, nose.1, nose.2]);
        out["tail"] = json!([tail.0, tail.1, tail.2]);
    }
    Ok(out)
}

// ---------------------------------------------------------------- push_preview

fn push_preview(sessions: &SessionManager, ws: &str, args: &Value) -> Result<Value, String> {
    let rig = Rig::open(sessions, ws, args["live"].as_bool().unwrap_or(false))?;
    let bases = rig.bases();
    if let Value::Null = args["pos"] {
        let (mut pistons, mut blocked, mut most) = (Vec::new(), 0, 0);
        for &base in &bases {
            let (v, ok) = preview(&rig, base, &bases, false);
            blocked += usize::from(!ok);
            most = ["push", "pull"]
                .iter()
                .filter_map(|s| v[s]["load"].as_u64())
                .max()
                .unwrap_or(0)
                .max(most);
            if pistons.len() < MAX_LISTED {
                pistons.push(v);
            }
        }
        return Ok(json!({
            "summary": format!("{} pistons, {blocked} blocked, heaviest stroke {most}/{MAX_PUSH_DEPTH}", bases.len()),
            "limit": MAX_PUSH_DEPTH,
            "total": bases.len(),
            "blocked": blocked,
            "pistons": pistons
        }));
    }
    let pos = inside(rig.offset, parse_p3(&args["pos"], "pos")?);
    let base = bases
        .iter()
        .copied()
        .find(|b| b.pos == pos)
        .ok_or_else(|| {
            let near: Vec<_> = bases.iter().take(8).map(|b| rig.at(b.pos)).collect();
            format!(
                "no piston at {}, that is {}; pistons are at {near:?}",
                args["pos"],
                short(rig.state(pos))
            )
        })?;
    let (v, ok) = preview(&rig, base, &bases, true);
    Ok(json!({
        "summary": piston_line(&v),
        "limit": MAX_PUSH_DEPTH,
        "total": 1,
        "blocked": usize::from(!ok),
        "pistons": [v]
    }))
}

// ---------------------------------------------------------------- triggers

const STONE: &str = "minecraft:stone";
const REDSTONE: &str = "minecraft:redstone_block";

#[derive(Clone, Debug, PartialEq)]
struct Trigger {
    kind: &'static str,
    pos: P,
    state: Option<String>,
    tick: u64,
    ticks: u64,
}

/// One input before a tick. No state means a right click.
#[derive(Clone, Debug)]
struct Act {
    tick: u64,
    pos: P,
    state: Option<String>,
    /// Take the block back only if it is still there.
    undo_of: Option<String>,
    /// Refuse to overwrite a block.
    needs_air: bool,
}

impl Trigger {
    fn new(kind: &'static str, pos: P) -> Self {
        let (state, ticks) = match kind {
            "update" => (Some(STONE.into()), 1),
            "pulse" => (Some(REDSTONE.into()), 2),
            _ => (None, 1),
        };
        Self {
            kind,
            pos,
            state,
            tick: 1,
            ticks,
        }
    }

    fn parse(v: &Value) -> Result<Self, String> {
        let kind = match v["kind"].as_str().unwrap_or("update") {
            "update" => "update",
            "pulse" => "pulse",
            "use" => "use",
            "set" => "set",
            "none" => return Ok(Self::new("none", (0, 0, 0))),
            other => {
                return Err(format!(
                    "trigger kind {other:?}: expected update, pulse, use, set or none"
                ))
            }
        };
        let mut t = Self::new(kind, parse_p3(&v["pos"], "trigger.pos")?);
        if kind == "set" {
            let state = v["state"].as_str().ok_or("a `set` trigger needs `state`")?;
            t.state = Some(full_state(state)?);
        }
        let count = |key: &str, default: u64| match &v[key] {
            Value::Null => Ok(default),
            n => n
                .as_u64()
                .filter(|&n| n < MAX_FLIGHT)
                .ok_or_else(|| format!("trigger.{key} must be 0..{MAX_FLIGHT}")),
        };
        t.tick = count("tick", t.tick)?;
        t.ticks = count("ticks", t.ticks)?.max(1);
        Ok(t)
    }

    fn json(&self) -> Value {
        if self.kind == "none" {
            return json!({ "kind": "none" });
        }
        let mut out = json!({ "kind": self.kind, "pos": [self.pos.0, self.pos.1, self.pos.2], "tick": self.tick });
        if matches!(self.kind, "update" | "pulse") {
            out["ticks"] = json!(self.ticks);
        }
        if self.kind == "set" {
            out["state"] = json!(self.state);
        }
        out
    }

    fn acts(&self, out: &mut Vec<Act>) {
        let act = |tick, state, undo_of, needs_air| Act {
            tick,
            pos: self.pos,
            state,
            undo_of,
            needs_air,
        };
        match self.kind {
            "none" => {}
            "use" => out.push(act(self.tick, None, None, false)),
            "set" => out.push(act(self.tick, self.state.clone(), None, false)),
            _ => {
                out.push(act(self.tick, self.state.clone(), None, true));
                let end = Some("minecraft:air".to_string());
                out.push(act(self.tick + self.ticks, end, self.state.clone(), false));
            }
        }
    }
}

/// Inputs worth trying on a machine nobody described, best guess first.
fn guesses(rig: &Rig) -> Vec<Trigger> {
    let mut out = Vec::new();
    let of = |p: Pos| -> P { rig.at(p).into() };
    let mut add = |t: Trigger| {
        if !out.contains(&t) {
            out.push(t);
        }
    };
    let blocks: Vec<(Pos, &str)> = rig
        .world
        .iter_non_air()
        .map(|(p, _)| (p, rig.state(p)))
        .collect();
    for (p, s) in &blocks {
        if block_name(s) == "minecraft:lever" || block_name(s).ends_with("_button") {
            add(Trigger::new("use", of(*p)));
        }
    }
    for (p, s) in &blocks {
        if block_name(s) != "minecraft:observer" {
            continue;
        }
        let Some(dir) = facing_of(s) else { continue };
        let watched = p.offset(dir);
        match block_name(rig.state(watched)) {
            "minecraft:air" => add(Trigger::new("update", of(watched))),
            "minecraft:note_block" => add(Trigger::new("use", of(watched))),
            _ => {}
        }
    }
    for base in rig.bases().into_iter().filter(|b| !b.extended) {
        if let Some(side) = ALL_DIRS
            .into_iter()
            .rev()
            .filter(|&d| d != base.facing)
            .map(|d| base.pos.offset(d))
            .find(|&p| rig.world.get(p) == StateId::AIR)
        {
            add(Trigger::new("pulse", of(side)));
        }
    }
    out.truncate(24);
    out
}

// ---------------------------------------------------------------- flight

/// One block followed from where it was built to wherever pistons took it.
struct Body {
    start: Pos,
    state: StateId,
    at: Pos,
    moved: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fault {
    /// Powered, and the push is refused.
    Jam,
    /// Retracted and left its load behind because the pull is refused.
    LostPull,
    /// Retracted before the block it pushed had landed, which lets go of it.
    ShortPulse,
}

struct Failure {
    fault: Fault,
    tick: u64,
    last: u64,
    body: u32,
    base: Base,
    load: usize,
    /// `Rig` belongs to one moment, so everything it knows is written out here.
    blocker: Value,
    blocker_cell: Option<Pos>,
    cause: &'static str,
    fix: Option<String>,
    /// What the stroke would have moved.
    held: Vec<u32>,
}

struct Flight {
    bodies: Vec<Body>,
    /// Every one-block move, by tick.
    moves: Vec<(u64, u32, Dir)>,
    /// Bodies that fired, by tick.
    strokes: Vec<(u64, u32, u8)>,
    failures: Vec<Failure>,
    quiet: bool,
    ticks: u64,
    offset: P,
}

fn fly(
    sim: &mut Simulation,
    rig: &Rig,
    triggers: &[Trigger],
    ticks: u64,
) -> Result<Flight, String> {
    let mut acts = Vec::new();
    for t in triggers {
        t.acts(&mut acts);
    }
    acts.sort_by_key(|a| a.tick);
    let mut acts = acts.into_iter().peekable();
    let mut bodies = Vec::new();
    let mut who: HashMap<Pos, u32> = HashMap::new();
    for (pos, id) in rig.world.iter_non_air() {
        let state = rig.registry.descriptor(id).unwrap_or_default();
        if !matches!(
            block_name(state),
            "minecraft:piston_head" | "minecraft:moving_piston"
        ) {
            who.insert(pos, bodies.len() as u32);
            bodies.push(Body {
                start: pos,
                state: id,
                at: pos,
                moved: 0,
            });
        }
    }
    let pistons: Vec<u32> = (0..bodies.len() as u32)
        .filter(|&i| Base::of(Pos::new(0, 0, 0), rig.state(bodies[i as usize].start)).is_some())
        .collect();
    let mut flight = Flight {
        bodies,
        moves: Vec::new(),
        strokes: Vec::new(),
        failures: Vec::new(),
        quiet: false,
        ticks,
        offset: rig.offset,
    };
    let mut seen: HashSet<(Pos, Pos, u64)> = HashSet::new();
    let (mut checked, mut jammed) = (None, Vec::new());
    sim.set_record_block_events(true);
    for tick in 0..ticks {
        while let Some(act) = acts.next_if(|a| a.tick <= tick) {
            input(sim, rig.offset, &act)?;
        }
        let stop = sim.step();
        if let Some(e) = sim.refusal() {
            return Err(format!("the engine stopped at tick {tick}: {e}"));
        }
        if stop == StopReason::EventChainLimit {
            return Err(format!("endless piston events at tick {tick}"));
        }
        let events: Vec<_> = sim.drain_recorded_block_events().collect();
        for e in &events {
            if let Some(&id) = who.get(&e.pos) {
                flight.strokes.push((tick, id, e.id));
            }
        }
        // Lift every block that set off this tick, then set them all down one cell along.
        let fresh: Vec<_> = sim
            .moving_blocks()
            .into_iter()
            .filter(|m| !m.source_piston && seen.insert((m.to, m.from, m.started_on)))
            .collect();
        let lifted: Vec<_> = fresh
            .iter()
            .filter_map(|m| Some((who.remove(&m.from)?, m.to, m.travel)))
            .collect();
        for (id, to, dir) in lifted {
            let body = &mut flight.bodies[id as usize];
            body.at = to;
            body.moved += 1;
            who.insert(to, id);
            flight.moves.push((tick, id, dir));
        }
        if seen.len() > 4096 {
            seen.retain(|s| s.2 + 8 > tick);
        }
        // A refused push changes nothing, so the answers hold until some block does.
        let gen = sim.world().state_gen();
        if checked != Some(gen) {
            checked = Some(gen);
            jammed.clear();
            // Asking about power fills the world's caches, so ask a copy.
            let mut copy = None;
            for &id in &pistons {
                let pos = flight.bodies[id as usize].at;
                let Some(base) = Base::of(pos, state_of(sim, pos)).filter(|b| !b.extended) else {
                    continue;
                };
                if resolve_push(sim.world(), &rig.rules, pos, base.facing).possible {
                    continue;
                }
                let now = copy.get_or_insert_with(|| sim.world().clone());
                if rig
                    .rules
                    .piston_is_powered(now, sim.comparator_outputs(), pos, base.facing)
                {
                    note(
                        &mut flight.failures,
                        sim,
                        rig,
                        &who,
                        Fault::Jam,
                        tick,
                        id,
                        base,
                    );
                    jammed.push(id);
                }
            }
        } else {
            for f in flight
                .failures
                .iter_mut()
                .filter(|f| f.fault == Fault::Jam && f.last + 1 == tick)
            {
                if jammed.contains(&f.body) {
                    f.last = tick;
                }
            }
        }
        for e in &events {
            let Some(&id) = who.get(&e.pos) else { continue };
            let state = rig_state(sim, e.state);
            let Some(base) = Base::of(e.pos, state).filter(|b| b.sticky) else {
                continue;
            };
            let left = e.pos.offset(base.facing).offset(base.facing);
            if !matches!(e.id, TRIGGER_CONTRACT | TRIGGER_DROP)
                || sim.world().get(left) == StateId::AIR
                || block_name(state_of(sim, left)) == "minecraft:moving_piston"
            {
                continue;
            }
            note(
                &mut flight.failures,
                sim,
                rig,
                &who,
                Fault::LostPull,
                tick,
                id,
                base,
            );
        }
    }
    sim.set_record_block_events(false);
    flight.quiet = sim.is_quiescent();
    Ok(flight)
}

fn rig_state(sim: &Simulation, id: StateId) -> &str {
    sim.registry().descriptor(id).unwrap_or("minecraft:air")
}

fn state_of(sim: &Simulation, pos: Pos) -> &str {
    rig_state(sim, sim.world().get(pos))
}

fn input(sim: &mut Simulation, offset: P, act: &Act) -> Result<(), String> {
    let pos = inside(offset, act.pos);
    let Some(state) = &act.state else {
        if sim.world().get(pos) == StateId::AIR {
            return Err(format!("there is nothing to use at {:?}", act.pos));
        }
        sim.use_block(pos);
        return Ok(());
    };
    let there = state_of(sim, pos);
    if act.needs_air && there != "minecraft:air" {
        return Err(format!(
            "the trigger cell {:?} holds {}; choose an air cell, or use kind `use` or `set`",
            act.pos,
            short(there)
        ));
    }
    if act.undo_of.as_ref().is_some_and(|s| s != there) {
        return Ok(());
    }
    let id = sim
        .registry_mut()
        .intern(state)
        .map_err(|e| format!("{state}: {e}"))?;
    sim.place_block(pos, id);
    Ok(())
}

/// Record a failed stroke. The same failure on following ticks extends the first entry.
#[allow(clippy::too_many_arguments)]
fn note(
    failures: &mut Vec<Failure>,
    sim: &Simulation,
    rig: &Rig,
    who: &HashMap<Pos, u32>,
    fault: Fault,
    tick: u64,
    body: u32,
    base: Base,
) {
    let now = Rig {
        world: sim.world().clone(),
        registry: sim.registry().clone(),
        rules: rules_for(sim.registry()),
        offset: rig.offset,
    };
    let mut view = now.view();
    let pull = fault != Fault::Jam;
    if pull {
        view.over.insert(base.pos.offset(base.facing), Cell::Air);
    }
    let plan = plan(&view, base, pull);
    if plan.idle {
        return; // An immovable or push-only block is left behind by design.
    }
    let cell = plan.halt.map(|h| h.cell);
    if let Some(f) = failures.iter_mut().rev().find(|f| {
        f.body == body && f.fault == fault && f.blocker_cell == cell && f.last + 1 >= tick
    }) {
        f.last = tick;
        return;
    }
    if failures.len() >= 256 {
        return;
    }
    let bases = now.bases();
    let joined = fused(&view, base, pull, &plan, &bases);
    let moving = cell.is_some_and(|c| block_name(now.state(c)) == "minecraft:moving_piston");
    let (fault, cause) = match plan.halt {
        None => (Fault::ShortPulse, "observer_order"),
        Some(_) if joined.is_some() => (fault, "cross_adhesion"),
        Some(_) if moving => (fault, "observer_order"),
        Some(h) => (fault, cause_name(h)),
    };
    failures.push(Failure {
        fault,
        tick,
        last: tick,
        body,
        base,
        load: plan.load,
        blocker: halt_json(&now, base, &plan),
        blocker_cell: cell,
        cause,
        fix: joined.map(|f| fused_fix(&now, &f)),
        held: plan
            .cells
            .iter()
            .filter_map(|p| who.get(p).copied())
            .collect(),
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Verdict {
    Stalled,
    Oscillating,
    Split,
    Flying,
}

impl Verdict {
    fn name(self) -> &'static str {
        match self {
            Self::Stalled => "stalled",
            Self::Oscillating => "oscillating",
            Self::Split => "split",
            Self::Flying => "flying",
        }
    }
}

struct Outcome {
    verdict: Verdict,
    net: [i32; 3],
    /// The repeating cycle and how far the machine gets in one.
    cycle: Option<(u64, [i32; 3])>,
    core: usize,
    sheared: Vec<u32>,
    first: Option<u64>,
    last: Option<u64>,
}

fn delta(b: &Body) -> [i32; 3] {
    [b.at.x - b.start.x, b.at.y - b.start.y, b.at.z - b.start.z]
}

fn gap(a: [i32; 3], b: [i32; 3]) -> i32 {
    (0..3).map(|i| (a[i] - b[i]).abs()).max().unwrap_or(0)
}

fn length(d: [i32; 3]) -> i32 {
    d.iter().map(|v| v.abs()).sum()
}

/// Bodies that sticky blocks hold to the moving ones when the machine is built. The hold may be
/// one-sided: slime resting on moving stone counts, because it was built in and gets left.
fn coupled(rig: &Rig, bodies: &[Body], from: impl Iterator<Item = u32>) -> HashSet<u32> {
    let view = rig.view();
    let who: HashMap<Pos, u32> = bodies
        .iter()
        .enumerate()
        .map(|(i, b)| (b.start, i as u32))
        .collect();
    let mut seen: HashSet<u32> = from.collect();
    let mut queue: Vec<u32> = seen.iter().copied().collect();
    while let Some(i) = queue.pop() {
        let pos = bodies[i as usize].start;
        let kind = view.cell(pos);
        for dir in ALL_DIRS {
            let p = pos.offset(dir);
            let other = view.cell(p);
            if matches!(other, Cell::Slime | Cell::Honey | Cell::Plain) && kind.adheres(other) {
                if let Some(&j) = who.get(&p) {
                    if seen.insert(j) {
                        queue.push(j);
                    }
                }
            }
        }
    }
    seen
}

fn judge(rig: &Rig, f: &Flight) -> Outcome {
    let movers: Vec<u32> = (0..f.bodies.len() as u32)
        .filter(|&i| f.bodies[i as usize].moved > 0)
        .collect();
    let mut out = Outcome {
        verdict: Verdict::Stalled,
        net: [0; 3],
        cycle: None,
        core: 0,
        sheared: Vec::new(),
        first: f.moves.first().map(|m| m.0),
        last: f.moves.last().map(|m| m.0),
    };
    let (Some(first), Some(last)) = (out.first, out.last) else {
        return out;
    };
    // The machine is the largest group within a block of each other: mid-cycle halves lag by one.
    let mut counts: BTreeMap<[i32; 3], usize> = BTreeMap::new();
    for &i in &movers {
        *counts.entry(delta(&f.bodies[i as usize])).or_default() += 1;
    }
    let near = |d: [i32; 3]| {
        counts
            .iter()
            .filter(|(e, _)| gap(d, **e) <= 1)
            .map(|(_, n)| n)
            .sum::<usize>()
    };
    let net = *counts
        .keys()
        .max_by_key(|d| (near(**d), counts[*d], length(**d)))
        .expect("a moved body has a displacement");
    out.net = net;
    out.core = near(net);
    if length(net) >= 2 {
        let part = coupled(rig, &f.bodies, movers.iter().copied());
        out.sheared = (0..f.bodies.len() as u32)
            .filter(|i| part.contains(i) && gap(delta(&f.bodies[*i as usize]), net) >= 2)
            .collect();
    }
    // A cycle is the shortest span the last two of which moved the same blocks the same way.
    let mut by_tick: Vec<Vec<(u32, Dir)>> = vec![Vec::new(); f.ticks as usize];
    for &(t, i, d) in &f.moves {
        by_tick[t as usize].push((i, d));
    }
    for t in &mut by_tick {
        t.sort_by_key(|&(i, d)| (i, d as u8));
    }
    let n = by_tick.len();
    let lead = movers
        .iter()
        .copied()
        .find(|&i| delta(&f.bodies[i as usize]) == net)
        .unwrap();
    out.cycle = (2..=n / 3)
        .find(|&p| {
            by_tick[n - p..].iter().any(|t| !t.is_empty())
                && (n - 2 * p..n).all(|t| by_tick[t] == by_tick[t - p])
        })
        .map(|p| {
            let mut drift = [0; 3];
            for &(_, d) in by_tick[n - p..]
                .iter()
                .flatten()
                .filter(|(i, _)| *i == lead)
            {
                let (x, y, z) = d.delta();
                drift = [drift[0] + x, drift[1] + y, drift[2] + z];
            }
            (p as u64, drift)
        });
    // Without a cycle, a machine still counts as running while its rests stay as short as before.
    let mut times: Vec<u64> = f.moves.iter().map(|m| m.0).collect();
    times.dedup();
    let rest = times.windows(2).map(|w| w[1] - w[0]).max().unwrap_or(8);
    let running = !f.quiet && (out.cycle.is_some() || f.ticks - last <= 2 * rest + 4);
    let travels = match out.cycle {
        Some((_, drift)) => length(drift) > 0,
        None => length(net) >= 2 && last > first,
    };
    out.verdict = if !out.sheared.is_empty() {
        Verdict::Split
    } else if running && travels {
        Verdict::Flying
    } else if running && f.strokes.len() > 1 {
        Verdict::Oscillating
    } else {
        Verdict::Stalled
    };
    out
}

fn heading(d: [i32; 3]) -> &'static str {
    let axis = (0..3).max_by_key(|&i| d[i].abs()).unwrap_or(0);
    match (axis, d[axis].signum()) {
        (_, 0) => "none",
        (0, 1) => "east",
        (0, _) => "west",
        (1, 1) => "up",
        (1, _) => "down",
        (_, 1) => "south",
        _ => "north",
    }
}

/// Where the machine is going now, which after a return trip is not where it ended up.
fn course(o: &Outcome) -> &'static str {
    match o.cycle {
        Some((_, drift)) if o.verdict == Verdict::Flying => heading(drift),
        _ => heading(o.net),
    }
}

fn speed(o: &Outcome) -> Option<f64> {
    let (blocks, ticks) = match o.cycle {
        Some((p, d)) => (length(d), p),
        None => (length(o.net), o.last? - o.first? + 1),
    };
    Some((f64::from(blocks) * 20.0 / ticks as f64 * 1000.0).round() / 1000.0)
}

fn failure_json(f: &Failure, flight: &Flight) -> Value {
    let start = flight.bodies[f.body as usize].start;
    json!({
        "tick": f.tick,
        "pos": outside(flight.offset, f.base.pos),
        "built_at": outside(flight.offset, start),
        "piston": format!("{}{}", glyph(f.base.facing), if f.base.sticky { "S" } else { "P" }),
        "stroke": if f.fault == Fault::Jam { "push" } else { "pull" },
        "cause": f.cause,
        "load": f.load,
        "limit": MAX_PUSH_DEPTH,
        "blocked_ticks": f.last - f.tick + 1,
        "blocker": f.blocker
    })
}

fn summary(o: &Outcome, f: &Flight) -> String {
    let d = length(o.net);
    match o.verdict {
        Verdict::Flying => match o.cycle {
            Some((p, step)) => format!(
                "flying {}: {} block(s) every {p} gt, {} blocks/s, {d} blocks from the start after {} gt",
                course(o), length(step), speed(o).unwrap_or(0.0), f.ticks
            ),
            None => format!("flying {}: {d} blocks in {} gt, no repeating cycle yet", heading(o.net), f.ticks),
        },
        Verdict::Oscillating => format!("oscillating in place, net movement {d} blocks"),
        Verdict::Split => format!(
            "split: {} blocks went {d} {} and {} were left behind",
            o.core, heading(o.net), o.sheared.len()
        ),
        Verdict::Stalled => match o.last {
            Some(t) => format!("stopped at tick {t} after {d} blocks {}", heading(o.net)),
            None => "nothing moved".into(),
        },
    }
}

fn outcome_json(o: &Outcome, f: &Flight, rig: &Rig, triggers: &[Trigger]) -> Value {
    let jams: Vec<Value> = f
        .failures
        .iter()
        .filter(|x| x.fault == Fault::Jam && x.cause != "observer_order")
        .take(MAX_LISTED)
        .map(|x| failure_json(x, f))
        .collect();
    let sheared: Vec<Value> = o
        .sheared
        .iter()
        .take(MAX_LISTED)
        .map(|&i| {
            let b = &f.bodies[i as usize];
            json!({
                "built_at": rig.at(b.start),
                "ended_at": rig.at(b.at),
                "state": short(rig.registry.descriptor(b.state).unwrap_or_default())
            })
        })
        .collect();
    json!({
        "verdict": o.verdict.name(),
        "summary": summary(o, f),
        "displacement": o.net,
        "direction": course(o),
        "period_gt": o.cycle.map(|c| c.0),
        "blocks_per_cycle": o.cycle.map(|c| length(c.1)),
        "blocks_per_sec": if o.verdict == Verdict::Flying { speed(o) } else { None },
        "first_move_tick": o.first,
        "last_move_tick": o.last,
        "ticks": f.ticks,
        "moving_blocks": o.core,
        "sheared_blocks": sheared,
        "jammed_pistons": jams,
        "trigger": triggers.first().map(Trigger::json)
    })
}

/// A finished flight with the inputs that produced it.
struct Trial {
    rig: Rig,
    flight: Flight,
    outcome: Outcome,
    triggers: Vec<Trigger>,
    guessed: Option<usize>,
    schematic: UniversalSchematic,
    settle: TickSettleMode,
}

fn trial(sessions: &SessionManager, ws: &str, args: &Value) -> Result<Trial, String> {
    let ticks = args["ticks"].as_u64().unwrap_or(200);
    if !(1..=MAX_FLIGHT).contains(&ticks) {
        return Err(format!("`ticks` must be 1..{MAX_FLIGHT}"));
    }
    let settle = match args["settle"].as_str().unwrap_or("in_world") {
        "in_world" => TickSettleMode::InWorld,
        "placement" => TickSettleMode::Placement,
        other => {
            return Err(format!(
                "`settle` must be in_world or placement, got {other:?}"
            ))
        }
    };
    let given = match &args["trigger"] {
        Value::Null => None,
        v => Some(Trigger::parse(v)?),
    };
    let then = match &args["then"] {
        Value::Null => Vec::new(),
        v => v
            .as_array()
            .filter(|a| a.len() <= 64)
            .ok_or("`then` must be a list of at most 64 triggers")?
            .iter()
            .map(Trigger::parse)
            .collect::<Result<Vec<_>, _>>()?,
    };
    let schematic = blocks_of(sessions, ws)?;
    let mut extra: Vec<&str> = vec![STONE, REDSTONE];
    extra.extend(given.iter().chain(&then).filter_map(|t| t.state.as_deref()));
    let (mut sim, offset) = load(&schematic, settle, &extra)?;
    let rig = Rig::of(&sim, offset);
    // The world grows to hold whatever is placed in it, so a typo must not reach the horizon.
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    for (p, _) in rig.world.iter_non_air() {
        for (i, v) in rig.at(p).into_iter().enumerate() {
            lo[i] = lo[i].min(v);
            hi[i] = hi[i].max(v);
        }
    }
    for t in given.iter().chain(&then).filter(|t| t.kind != "none") {
        let p = [t.pos.0, t.pos.1, t.pos.2];
        if (0..3).any(|i| p[i] < lo[i].saturating_sub(REACH) || p[i] > hi[i].saturating_add(REACH))
        {
            return Err(format!("the trigger at {p:?} is more than {REACH} blocks from the machine ({lo:?} to {hi:?})"));
        }
    }
    let run = |sim: &mut Simulation, first: Trigger, ticks: u64| -> Result<_, String> {
        let mut triggers = vec![first];
        triggers.extend(then.iter().cloned());
        let flight = fly(sim, &rig, &triggers, ticks)?;
        let outcome = judge(&rig, &flight);
        Ok((flight, outcome, triggers))
    };
    if let Some(t) = given {
        let (flight, outcome, triggers) = run(&mut sim, t, ticks)?;
        return Ok(Trial {
            rig,
            flight,
            outcome,
            triggers,
            guessed: None,
            schematic,
            settle,
        });
    }
    // Try each guess briefly from the same start, then fly the one that gets furthest.
    let probe = ticks.min(PROBE);
    let mut options = guesses(&rig);
    if settle == TickSettleMode::Placement || !sim.is_quiescent() {
        options.insert(0, Trigger::new("none", (0, 0, 0)));
    }
    if options.is_empty() {
        options.push(Trigger::new("none", (0, 0, 0)));
    }
    let start = sim.checkpoint();
    let mut best = None;
    let mut tried = 0;
    let mut last_error = String::new();
    for option in options {
        sim.restore(&start);
        tried += 1;
        match run(&mut sim, option.clone(), probe) {
            Ok(result) => {
                let rank = (result.1.verdict, length(result.1.net), result.0.moves.len());
                let better = best.as_ref().is_none_or(|(r, _): &(_, _)| rank > *r);
                if better {
                    best = Some((rank, (option, result)));
                }
                if rank.0 == Verdict::Flying {
                    break;
                }
            }
            Err(e) => last_error = e,
        }
    }
    let (_, (option, mut result)) = best.ok_or(last_error)?;
    if ticks > probe {
        sim.restore(&start);
        result = run(&mut sim, option, ticks)?;
    }
    let (flight, outcome, triggers) = result;
    Ok(Trial {
        rig,
        flight,
        outcome,
        triggers,
        guessed: Some(tried),
        schematic,
        settle,
    })
}

impl PartialOrd for Verdict {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Verdict {
    /// How close to working, which is also the order of declaration.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (*self as u8).cmp(&(*other as u8))
    }
}

fn test_flight(sessions: &SessionManager, ws: &str, args: &Value) -> Result<Value, String> {
    let t = trial(sessions, ws, args)?;
    let mut out = outcome_json(&t.outcome, &t.flight, &t.rig, &t.triggers);
    if let Some(n) = t.guessed {
        out["triggers_tried"] = json!(n);
    }
    if let Some(path) = args["render_gif"].as_str() {
        out["gif"] = render_gif(sessions, &t, args, path)?;
    }
    Ok(out)
}

#[cfg(not(feature = "render"))]
fn render_gif(_: &SessionManager, _: &Trial, _: &Value, _: &str) -> Result<Value, String> {
    Err("`render_gif` requires building nucleation-mcp with feature `render`".into())
}

#[cfg(feature = "render")]
fn render_gif(
    sessions: &SessionManager,
    t: &Trial,
    args: &Value,
    path: &str,
) -> Result<Value, String> {
    use nucleation::meshing::ResourcePackSource;
    use nucleation::rendering::ticks::{Action, Playback, TickMovie, TickPlan};
    let output = std::path::Path::new(path);
    if !output
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("gif"))
    {
        return Err("`render_gif` needs a path ending in .gif".into());
    }
    let ticks = t.flight.ticks.min(400);
    let mut acts = Vec::new();
    for trigger in &t.triggers {
        trigger.acts(&mut acts);
    }
    let actions = acts
        .into_iter()
        .filter(|a| a.tick < ticks)
        .map(|a| Action {
            tick: a.tick,
            pos: a.pos.into(),
            state: a.state,
        })
        .collect();
    let pack = match &sessions.resource_pack {
        Some(p) => ResourcePackSource::from_file(p)
            .map_err(|e| format!("load pack {}: {e:?}", p.display()))?,
        None => ResourcePackSource::builtin_procedural(),
    };
    let size =
        |key: &str, default: u64| args[key].as_u64().unwrap_or(default).clamp(64, 1920) as u32;
    let mut cfg = nucleation::rendering::RenderConfig::isometric();
    cfg.width = size("width", 640);
    cfg.height = size("height", 360);
    let plan = TickPlan {
        ticks,
        settle: t.settle,
        actions,
        ..Default::default()
    };
    let playback = Playback {
        fps: 20.0,
        overlay: true,
        ..Default::default()
    };
    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let report = TickMovie::capture(&t.schematic, &pack, &plan)?
        .render_to_file(&cfg, &playback, output, None)?;
    let bytes = std::fs::metadata(output)
        .map_err(|e| format!("{path}: {e}"))?
        .len();
    Ok(json!({
        "path": path, "frames": report.frames, "ticks": ticks, "bytes": bytes,
        "width": cfg.width, "height": cfg.height
    }))
}

// ---------------------------------------------------------------- diagnose

fn diagnose(sessions: &SessionManager, ws: &str, args: &Value) -> Result<Value, String> {
    let t = trial(sessions, ws, args)?;
    let (f, o) = (&t.flight, &t.outcome);
    let mut out = json!({
        "healthy": o.verdict == Verdict::Flying,
        "verdict": o.verdict.name(),
        "summary": summary(o, f),
        "cause": null,
        "tick": null,
        "trigger": t.triggers.first().map(Trigger::json)
    });
    if o.verdict == Verdict::Flying {
        return Ok(out);
    }
    let mut set = |cause: &str, tick: Option<u64>, explain: String, fixes: Vec<String>| {
        out["cause"] = json!(cause);
        out["tick"] = json!(tick);
        out["explain"] = json!(explain);
        out["fixes"] = json!(fixes);
    };
    if let Some(x) = root(f, o) {
        let who = format!(
            "at tick {} the {} at {:?} (built at {:?})",
            x.tick,
            short(t.rig.state(f.bodies[x.body as usize].start)),
            outside(f.offset, x.base.pos),
            outside(f.offset, f.bodies[x.body as usize].start)
        );
        let why = x.blocker["explain"].as_str().unwrap_or("");
        let explain = match x.fault {
            Fault::Jam => format!("{who} was powered but could not push: {why}"),
            Fault::LostPull => format!("{who} retracted without its load: {why}"),
            Fault::ShortPulse => format!(
                "{who} lost power before the block it was pushing had landed, so the retraction let go of it"
            ),
        };
        set(x.cause, Some(x.tick), explain, fixes(x));
        out["failure"] = failure_json(x, f);
        return Ok(out);
    }
    let view = t.rig.view();
    if let Some(&lost) = o.sheared.first() {
        let lost = &f.bodies[lost as usize];
        let near = |b: &Body| {
            gap(
                [b.start.x, b.start.y, b.start.z],
                [lost.start.x, lost.start.y, lost.start.z],
            ) <= 1
        };
        let tick = f
            .moves
            .iter()
            .find(|m| near(&f.bodies[m.1 as usize]))
            .map(|m| m.0);
        set(
            "not_attached",
            tick,
            format!(
                "{} built at {:?} was left at {:?} without any stroke being refused: a block only comes along if a slime or honey block that moves touches it",
                short(t.rig.state(lost.start)),
                t.rig.at(lost.start),
                t.rig.at(lost.at)
            ),
            vec![
                "attach it to the moving glue: slime or honey must touch it directly, a plain block in between does not pass the hold on".into(),
                "if it is a lane of its own, trigger that lane too (`then`), and keep its plain blocks away from the other lane's glue".into(),
            ],
        );
    } else if f.strokes.is_empty() {
        let quiet = if t.rig.bases().is_empty() {
            "there is no piston in the workspace".to_string()
        } else {
            "no piston was ever powered by this trigger".to_string()
        };
        set("not_triggered", None, quiet, vec![
            "update the cell an observer watches: {kind:\"update\", pos}".into(),
            "or power a piston directly: {kind:\"pulse\", pos} in an air cell beside it".into(),
            "an observer powers only the block behind it: slime passes that on to a piston beside it, honey does not".into(),
        ]);
    } else {
        // Nothing was refused, so the signal chain ended: say what each piston waits for.
        let last = f.strokes.last().map(|s| s.0);
        let mut idle = Vec::new();
        for (i, b) in f.bodies.iter().enumerate() {
            let state = t.rig.state(b.start);
            if Base::of(b.start, state).is_none() {
                continue;
            }
            let fired = f.strokes.iter().filter(|s| s.1 == i as u32).count();
            let feeds: Vec<_> = ALL_DIRS
                .into_iter()
                .filter(|&d| facing_of(state) != Some(d))
                .map(|d| b.start.offset(d))
                .filter(|&p| {
                    let s = t.rig.state(p);
                    block_name(s) == "minecraft:observer"
                        && facing_of(s).is_some_and(|d| p.offset(d.opposite()) == b.start)
                })
                .map(|p| t.rig.at(p))
                .collect();
            idle.push(json!({
                "piston": t.rig.at(b.start), "strokes": fired, "observers_feeding_it": feeds,
                "front": format!("{:?}", view.cell(b.start.offset(facing_of(state).unwrap_or(Dir::Up)))).to_lowercase()
            }));
            if idle.len() >= MAX_LISTED {
                break;
            }
        }
        set(
            "observer_order",
            last,
            format!(
                "no stroke was refused; after tick {} no observer saw a change that powers the next piston",
                last.unwrap_or(0)
            ),
            vec![
                "every moving half needs an observer whose back touches the piston of the other half".into(),
                "an observer pulses only when the block it watches changes, and it must watch a cell that the previous stroke changes".into(),
            ],
        );
        out["pistons"] = json!(idle);
    }
    if !o.sheared.is_empty() {
        out["sheared_blocks"] = outcome_json(o, f, &t.rig, &t.triggers)["sheared_blocks"].clone();
    }
    Ok(out)
}

/// The failure that ended the run, if a stroke failed at all. Engines drop their load on every
/// cycle and wait for blocks to land, so neither counts unless it left a block behind.
fn root<'a>(f: &'a Flight, o: &Outcome) -> Option<&'a Failure> {
    let hard = |x: &&Failure| x.cause != "observer_order";
    // A drop only loses a block that was on its way; one that never moved was never held.
    let left = |x: &Failure, b: u32| {
        o.sheared.contains(&b)
            && (x.fault == Fault::LostPull
                || x.fault == Fault::ShortPulse && f.bodies[b as usize].moved > 0)
    };
    let end = o.last.unwrap_or(0);
    f.failures
        .iter()
        .find(|x| x.held.iter().any(|&b| left(x, b)))
        .or_else(|| f.failures.iter().filter(hard).find(|x| x.last + 2 >= end))
        .or_else(|| f.failures.iter().find(hard))
        .or_else(|| {
            f.failures
                .iter()
                .find(|x| x.fault != Fault::ShortPulse && x.last + 2 >= end)
        })
}

fn fixes(x: &Failure) -> Vec<String> {
    if let Some(fix) = &x.fix {
        return vec![
            fix.clone(),
            "or put glazed terracotta between the lanes; neither slime nor honey drags it".into(),
        ];
    }
    let cell = &x.blocker["pos"];
    match x.cause {
        "push_limit" => vec![
            format!("remove {} block(s) from the structure of {} (limit {MAX_PUSH_DEPTH})", x.load.saturating_sub(MAX_PUSH_DEPTH).max(1), x.load),
            "or cut a sticky edge on `path`: swap slime for honey, or use glazed terracotta, so the rest is not dragged".into(),
        ],
        "immovable_anchor" => vec![
            format!("clear {cell} if the machine should keep flying; keep it if this is where the machine should stop"),
            "obsidian, extended pistons and block entities such as chests or furnaces refuse every push".into(),
        ],
        _ => vec![
            "the pulse ended while the blocks were still landing: a push takes 2 gt after it starts".into(),
            "delay the observer that powers this piston, or let it watch a block that settles later".into(),
        ],
    }
}

// ---------------------------------------------------------------- registration

fn point() -> Value {
    json!({ "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 })
}

fn trigger_schema() -> Value {
    json!({
        "type": "object",
        "description": "update: place and remove a block (fires the observer watching it). pulse: redstone block for `ticks`. use: right click. set: place `state`. none.",
        "properties": {
            "kind": { "type": "string", "enum": ["update", "pulse", "use", "set", "none"], "default": "update" },
            "pos": point(),
            "state": { "type": "string" },
            "tick": { "type": "integer", "minimum": 0, "default": 1 },
            "ticks": { "type": "integer", "minimum": 1 }
        }
    })
}

fn flight_schema(gif: bool) -> Value {
    let mut props = json!({
        "ticks": { "type": "integer", "minimum": 1, "maximum": MAX_FLIGHT, "default": 200 },
        "trigger": trigger_schema(),
        "then": { "type": "array", "items": trigger_schema(), "maxItems": 64, "description": "Later triggers, for example the return signal" },
        "settle": { "type": "string", "enum": ["in_world", "placement"], "default": "in_world", "description": "placement also runs the updates of pasting the machine, which fires observers" }
    });
    if gif {
        props["render_gif"] = json!({ "type": "string", "description": "Also write an animated .gif of the flight (first 400 gt) here" });
        props["width"] = json!({ "type": "integer", "default": 640 });
        props["height"] = json!({ "type": "integer", "default": 360 });
    }
    json!({ "type": "object", "properties": props })
}

type Handler = fn(&SessionManager, &str, &Value) -> Result<Value, String>;
/// Name, summary, tags, whether it writes, arguments, TypeScript signature, handler.
type Entry = (
    &'static str,
    &'static str,
    &'static [&'static str],
    bool,
    Value,
    &'static str,
    Handler,
);

pub fn register(reg: &mut OpRegistry) {
    reg.register_domain(
        "slime",
        "Slimestone and flying machines: compact layer strings, exact 12-block push previews, verified engine modules, flight tests and first-failure diagnosis. Playbook: skill://slimestone/SKILL.md",
    );
    let ops: [Entry; 6] = [
        (
            "slime.inspect",
            "Draw a contraption as oriented layers with a legend, plus push/pull load per piston and slime/honey adhesion islands. The result feeds straight back into slime.from_layers.",
            &["slimestone", "slime", "honey", "piston", "ascii", "layers", "flying-machine", "inspect"],
            false,
            json!({ "type": "object", "properties": {
                "min": point(), "max": point(),
                "axis": { "type": "string", "enum": ["x", "y", "z"], "default": "y", "description": "Axis the layers step along; y draws floor plans, x and z side views" },
                "live": { "type": "boolean", "default": false, "description": "Read the live simulation" }
            } }),
            "(args?: { min?: P3; max?: P3; axis?: 'x'|'y'|'z'; live?: boolean }): { summary: string; origin: P3; size: P3; axis: string; reading: string; blocks: number; layers: string[][]; legend: Record<string,string>; pistons: string[]; islands: string[]; shared_blocks?: string[]; shared_total?: number }",
            inspect,
        ),
        (
            "slime.from_layers",
            "Author or patch a contraption from layer strings such as [\"<O S <S .\", \". >S S >O\"]. Tokens: S slime, H honey, >S sticky piston east, >P piston, <O observer watching west, # obsidian, G glazed terracotta, R redstone block, . air, _ keep. Any error places nothing.",
            &["slimestone", "slime", "honey", "piston", "ascii", "layers", "flying-machine", "author", "build"],
            true,
            json!({ "type": "object", "required": ["layers"], "properties": {
                "layers": { "type": "array", "items": { "type": ["array", "string"], "items": { "type": "string" } }, "description": "One entry per layer: rows as an array, or one string split by newline or /" },
                "origin": point(),
                "axis": { "type": "string", "enum": ["x", "y", "z"], "default": "y" },
                "legend": { "type": "object", "description": "Extra tokens to block states, e.g. {\"a\":\"oak_trapdoor[facing=east]\"}" },
                "clear": { "type": "boolean", "default": false, "description": "Remove every other block first" },
                "require_movable": { "type": "boolean", "default": false, "description": "Roll back if a placed piston cannot move its load" }
            } }),
            "(args: { layers: (string|string[])[]; origin?: P3; axis?: 'x'|'y'|'z'; legend?: Record<string,string>; clear?: boolean; require_movable?: boolean }): { placed: number; air: number; kept: number; origin: P3; pistons: string[]; blocked: number }",
            from_layers,
        ),
        (
            "slime.push_preview",
            "What one piston, or every piston, would push and pull right now: load out of 12, headroom, and for a refused stroke the exact blocking cell, the path to it and the cause.",
            &["slimestone", "piston", "push-limit", "push", "pull", "blocked", "adhesion"],
            false,
            json!({ "type": "object", "properties": {
                "pos": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3, "description": "One piston, with every block it moves. Leave out for all" },
                "live": { "type": "boolean", "default": false }
            } }),
            "(args?: { pos?: P3; live?: boolean }): { summary: string; limit: number; total: number; blocked: number; pistons: { pos: P3; piston: string; extended: boolean; push?: Stroke; pull?: Stroke }[] } /* Stroke = { can_move: boolean; load: number; headroom: number; blocks?: P3[]; breaks?: any[]; blocker?: { cause: 'push_limit'|'immovable_anchor'|'cross_adhesion'; pos: P3; state: string; path: P3[]; explain: string; fix?: string } } */",
            push_preview,
        ),
        (
            "slime.place_module",
            "Place a module proven to fly in mc-tick: one_way_engine, two_way_engine, dual_lane_engine, vertical_elevator, return_station or observer_starter. Turns to any facing, in slime or honey. Refuses to overlap or to exceed a push limit. Returns the triggers for slime.test_flight.",
            &["slimestone", "flying-machine", "engine", "elevator", "return-station", "starter", "module", "slime", "honey"],
            true,
            json!({ "type": "object", "required": ["module"], "properties": {
                "module": { "type": "string", "enum": MODULES.iter().map(|m| m.name).collect::<Vec<_>>() },
                "origin": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3, "description": "Engines: the rear observer. return_station: the cell where the engine's `nose` should stop. observer_starter: the engine's `tail`" },
                "facing": { "type": "string", "enum": ["north", "south", "east", "west", "up", "down"], "description": "Direction of travel; default east, or up for the elevator" },
                "sticky": { "type": "string", "enum": ["slime", "honey"], "default": "slime" },
                "overwrite": { "type": "boolean", "default": false },
                "force": { "type": "boolean", "default": false, "description": "Place it even if a piston could not move" }
            } }),
            "(args: { module: 'one_way_engine'|'two_way_engine'|'dual_lane_engine'|'vertical_elevator'|'return_station'|'observer_starter'; origin?: P3; facing?: string; sticky?: 'slime'|'honey'; overwrite?: boolean; force?: boolean }): { module: string; facing: string; placed: number; min: P3; max: P3; pistons: string[]; blocked: number; trigger: Trigger; then?: Trigger[]; reverse?: Trigger[]; nose?: P3; tail?: P3 }",
            place_module,
        ),
        (
            "slime.test_flight",
            "Trigger the machine in a private mc-tick simulation and measure it: flying, oscillating, stalled or split, displacement, period, blocks/s, sheared blocks and jammed pistons. Without a trigger it tries the likely ones. Optional animated GIF.",
            &["slimestone", "flying-machine", "simulate", "test", "kinematics", "speed", "gif"],
            false,
            flight_schema(true),
            "(args?: { ticks?: number; trigger?: Trigger; then?: Trigger[]; settle?: 'in_world'|'placement'; render_gif?: string; width?: number; height?: number }): { verdict: 'flying'|'oscillating'|'stalled'|'split'; summary: string; displacement: P3; direction: string; period_gt: number|null; blocks_per_cycle: number|null; blocks_per_sec: number|null; first_move_tick: number|null; last_move_tick: number|null; moving_blocks: number; sheared_blocks: any[]; jammed_pistons: { tick: number; pos: P3; cause: string; blocker: any }[]; trigger: Trigger; gif?: any } /* Trigger = { kind?: 'update'|'pulse'|'use'|'set'|'none'; pos?: P3; state?: string; tick?: number; ticks?: number } */",
            test_flight,
        ),
        (
            "slime.diagnose",
            "Find the first tick and root cause that stops or shears a machine: push_limit, cross_adhesion, immovable_anchor, observer_order, not_attached or not_triggered, with the piston, the blocking cell and fixes.",
            &["slimestone", "flying-machine", "debug", "stalled", "sheared", "root-cause", "push-limit"],
            false,
            flight_schema(false),
            "(args?: { ticks?: number; trigger?: Trigger; then?: Trigger[]; settle?: 'in_world'|'placement' }): { healthy: boolean; verdict: string; summary: string; cause: string|null; tick: number|null; explain?: string; fixes?: string[]; failure?: any; pistons?: any[]; sheared_blocks?: any[] }",
            diagnose,
        ),
    ];
    for (name, summary, tags, mutates, args_schema, ts_sig, run) in ops {
        reg.register(OpSpec {
            name,
            domain: "slime",
            summary,
            tags,
            mutates,
            long_running: matches!(name, "slime.test_flight" | "slime.diagnose"),
            args_schema,
            ts_sig,
            handler: Arc::new(run),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mc_tick::piston::resolve_pull;

    const POOL: [&str; 12] = [
        "minecraft:slime_block",
        "minecraft:slime_block",
        "minecraft:honey_block",
        "minecraft:stone",
        "minecraft:stone",
        "minecraft:obsidian",
        "minecraft:white_glazed_terracotta[facing=north]",
        "minecraft:torch",
        "minecraft:redstone_lamp[lit=false]",
        "minecraft:observer[facing=up,powered=false]",
        "minecraft:sticky_piston[extended=false,facing=up]",
        "minecraft:air",
    ];

    /// The explanations are only worth reading if they come from the engine's own answer.
    #[test]
    fn walk_agrees_with_the_engine() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut roll = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 16) as usize % n
        };
        let (mut moved, mut limit, mut fixed, mut pulls) = (0, 0, 0, 0);
        for case in 0..1500 {
            let facing = ALL_DIRS[case % 6];
            let mut schematic = UniversalSchematic::new("t".into());
            // From sparse to packed, so both long chains and dead ends come up.
            let density = 3 + roll(8);
            for x in 0..5 {
                for y in 0..4 {
                    for z in 0..5 {
                        if roll(10) < density {
                            // Every other structure is mostly slime, to run into the limit.
                            let slimy = case % 2 == 1 && roll(3) > 0;
                            let pick = if slimy { 0 } else { roll(POOL.len()) };
                            schematic
                                .set_block_from_string(x, y, z, POOL[pick])
                                .unwrap();
                        }
                    }
                }
            }
            let state = format!(
                "minecraft:sticky_piston[extended=false,facing={}]",
                facing.name()
            );
            schematic.set_block_from_string(2, 1, 2, &state).unwrap();
            let (sim, offset) = load(&schematic, TickSettleMode::InWorld, &[]).unwrap();
            let rig = Rig::of(&sim, offset);
            let pos = inside(offset, (2, 1, 2));
            let Some(base) = Base::of(pos, rig.state(pos)).filter(|b| !b.extended) else {
                continue;
            };
            let sorted = |v: &[Pos]| {
                let mut v = v.to_vec();
                v.sort();
                v
            };
            let mine = plan(&rig.view(), base, false);
            let engine = resolve_push(&rig.world, &rig.rules, pos, facing);
            assert_eq!(
                mine.ok(),
                engine.possible,
                "case {case} push {facing:?}: {:?}",
                mine.halt
            );
            if engine.possible {
                assert_eq!(sorted(&mine.cells), sorted(&engine.to_push), "case {case}");
                assert_eq!(
                    sorted(&mine.breaks),
                    sorted(&engine.to_destroy),
                    "case {case}"
                );
                moved += usize::from(mine.load > 1);
            } else {
                let halt = mine.halt.unwrap();
                match halt.stop {
                    Stop::Limit => {
                        limit += 1;
                        assert!(mine.load > MAX_PUSH_DEPTH, "case {case}: {}", mine.load);
                    }
                    Stop::Fixed => fixed += 1,
                }
            }
            // A pull happens with the head already gone from in front of the piston.
            let mut world = rig.world.clone();
            world.set(pos.offset(facing), StateId::AIR);
            let open = View {
                world: &world,
                rules: &rig.rules,
                over: HashMap::new(),
            };
            let mine = plan(&open, base, true);
            if !mine.idle {
                let engine = resolve_pull(&world, &rig.rules, pos, facing);
                assert_eq!(
                    mine.ok(),
                    engine.possible,
                    "case {case} pull {facing:?}: {:?}",
                    mine.halt
                );
                if engine.possible {
                    assert_eq!(
                        sorted(&mine.cells),
                        sorted(&engine.to_push),
                        "case {case} pull"
                    );
                    pulls += 1;
                }
            }
        }
        assert!(
            moved > 100 && limit > 50 && fixed > 100 && pulls > 100,
            "{moved} {limit} {fixed} {pulls}"
        );
    }

    #[test]
    fn every_token_survives_a_round_trip() {
        for (token, state) in PLAIN {
            assert_eq!(
                full_state(state).unwrap(),
                state,
                "{token} is a complete state"
            );
            assert_eq!(state_token(state).as_deref(), Some(token));
        }
        for dir in ALL_DIRS {
            for kind in ["S", "P", "O", "S*", "P*", "O*", "|", "$"] {
                let token = format!("{}{kind}", glyph(dir));
                let state = token_state(&token).unwrap();
                assert_eq!(full_state(&state).unwrap(), state, "{token}");
                assert_eq!(state_token(&state), Some(token));
            }
        }
        for bad in ["", ">", "S*", ">|*", ">X", "xS", ">SS"] {
            assert_eq!(token_state(bad), None, "{bad:?}");
        }
        // Properties the notation cannot express stay in the legend.
        assert_eq!(
            state_token("minecraft:note_block[instrument=harp,note=3,powered=false]"),
            None
        );
    }
}
