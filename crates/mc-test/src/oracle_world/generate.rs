//! Turn the [`catalog`](super::catalog) into a world on disk.
//!
//! The output is a pure function of the catalog: no clock, no hash order, no
//! environment. `tests/oracle_world.rs` regenerates the committed world and
//! compares.

use std::collections::BTreeMap;
use std::path::Path;

use mc_tick::Pos;
use quartz_nbt::{NbtCompound, NbtList, NbtTag};

use super::anvil::{compound, gzip_nbt, list, string, write_file, AnvilWorld};
use super::book::{paginate_books, sign, written_books};
use super::scan::{scan_world, Plot};
use super::spec::{add, cell_key, for_each_cell, sub, Box3, FORMAT};
use super::state::{complete, split_state};
use crate::eval::try_build_sim;
use crate::spec::SettleMode;

/// The save is written as 1.21.11: the last release before the 26.x line, and
/// old enough that every later version runs its data fixers over it.
pub const DATA_VERSION: i32 = 4671;
const VERSION_NAME: &str = "1.21.11";

/// Plots are chunk-aligned so each one's block entities share one chunk map.
const CELL: i32 = 16;
/// The low corner of a plot box within its cell.
const BOX_AT: [i32; 3] = [1, 64, 1];
/// Widest box in a one-chunk cell, and the deepest that stays clear of the chest.
const MAX_WIDTH: i32 = 13;
const MAX_DEPTH: i32 = 10;
/// Tallest plot box (`y = 64..96`).
const MAX_HEIGHT: i32 = 32;
/// The chest's offset from the plot's low corner; its x can be moved.
const CHEST_AT: [i32; 3] = [2, 1, 12];
/// Longer than any authored build takes to come to rest.
const SETTLE_TICKS: u64 = 400;

/// A plot being authored. Coordinates are plot-relative; y 0 is the floor.
#[derive(Debug, Default)]
pub struct Draft {
    id: String,
    name: String,
    category: &'static str,
    doc: String,
    tags: Vec<&'static str>,
    size: [i32; 3],
    blocks: BTreeMap<[i32; 3], String>,
    items: BTreeMap<[i32; 3], Vec<(u8, String, u8)>>,
    nbt: BTreeMap<[i32; 3], NbtCompound>,
    entities: Vec<([f64; 3], NbtCompound)>,
    ports: Vec<(String, bool, String, Vec<Box3>)>,
    options: Vec<String>,
    acts: Vec<String>,
    checks: BTreeMap<u64, BTreeMap<String, String>>,
    raw_checks: Vec<String>,
    horizon: u64,
    chest_x: Option<i32>,
    as_authored: bool,
}

impl Draft {
    /// An empty box with a stone floor.
    pub fn new(id: &str, category: &'static str, name: &str, size: [i32; 3]) -> Self {
        let mut draft = Self {
            id: id.to_string(),
            name: name.to_string(),
            category,
            size,
            ..Self::default()
        };
        for z in 0..size[2] {
            for x in 0..size[0] {
                draft
                    .blocks
                    .insert([x, 0, z], "minecraft:smooth_stone".to_string());
            }
        }
        draft
    }

    /// What vanilla does here, and why it is worth a plot.
    pub fn doc(mut self, text: &str) -> Self {
        self.doc = text.split_whitespace().collect::<Vec<_>>().join(" ");
        self
    }

    /// Labels.
    pub fn tags(mut self, tags: &[&'static str]) -> Self {
        self.tags.extend(tags);
        self
    }

    /// Place tokens along +x. See [`token`].
    pub fn row(self, at: [i32; 3], tokens: &str) -> Self {
        self.line(at, [1, 0, 0], tokens)
    }

    /// Place tokens along +z.
    pub fn col(self, at: [i32; 3], tokens: &str) -> Self {
        self.line(at, [0, 0, 1], tokens)
    }

    /// Place tokens upward.
    pub fn up(self, at: [i32; 3], tokens: &str) -> Self {
        self.line(at, [0, 1, 0], tokens)
    }

    fn line(mut self, mut at: [i32; 3], step: [i32; 3], tokens: &str) -> Self {
        for word in tokens.split_whitespace() {
            let (word, times) = match word.split_once('*') {
                Some((word, times)) => (word, times.parse().expect("a repeat count")),
                None => (word, 1),
            };
            for _ in 0..times {
                if word != "." {
                    let inside = (0..3).all(|i| (0..self.size[i]).contains(&at[i]));
                    assert!(inside, "{}: {word} at {at:?} is outside the box", self.id);
                    let state = token(word).unwrap_or_else(|e| panic!("{}: {e}", self.id));
                    self.blocks.insert(at, state);
                }
                at = add(at, step);
            }
        }
        self
    }

    /// Fill a container.
    pub fn items(mut self, at: [i32; 3], stacks: &[(u8, &str, u8)]) -> Self {
        let stacks = stacks
            .iter()
            .map(|(slot, id, n)| (*slot, format!("minecraft:{id}"), *n));
        self.items.insert(at, stacks.collect());
        self
    }

    /// Extra block-entity NBT.
    pub fn nbt(mut self, at: [i32; 3], snbt: &str) -> Self {
        let nbt = quartz_nbt::snbt::parse(snbt).expect("catalog SNBT parses");
        self.nbt.insert(at, nbt);
        self
    }

    /// An entity, at a plot-relative position.
    pub fn entity(mut self, at: [f64; 3], snbt: &str) -> Self {
        let nbt = quartz_nbt::snbt::parse(snbt).expect("catalog SNBT parses");
        self.entities.push((at, nbt));
        self
    }

    /// A typed port over `cells`.
    pub fn port(mut self, name: &str, input: bool, kind: &str, cells: &[[i32; 3]]) -> Self {
        let boxes = cells.iter().map(|&cell| [cell, cell]).collect();
        self.ports
            .push((name.to_string(), input, kind.to_string(), boxes));
        self
    }

    /// Any other `#key=json` line.
    pub fn option(mut self, line: &str) -> Self {
        self.options.push(line.to_string());
        self
    }

    /// Pin the simulation's Vanilla `LegacyRandomSource` seed (`#seed=<N>`).
    pub fn seed(self, seed: i64) -> Self {
        self.option(&format!("#seed={seed}"))
    }

    /// Move the chest, for plots whose ports want it nearer one end.
    pub fn chest_x(mut self, x: i32) -> Self {
        self.chest_x = Some(x);
        self
    }

    /// Keep authored states instead of letting the build settle first.
    pub fn as_authored(mut self) -> Self {
        self.as_authored = true;
        self
    }

    /// One step, as the JSON after `#act.N=`.
    pub fn act(mut self, json: &str) -> Self {
        self.acts.push(json.to_string());
        self
    }

    /// Right-click a block at each of these ticks.
    pub fn click(mut self, at: [i32; 3], ticks: &[u64]) -> Self {
        for tick in ticks {
            self.acts
                .push(format!("{{\"tick\":{tick},\"use\":{}}}", json(at)));
        }
        self
    }

    /// Set a block. The state is a [`token`].
    pub fn place(self, tick: u64, at: [i32; 3], word: &str) -> Self {
        let state = token(word).expect("a known token");
        let state = state.trim_start_matches("minecraft:");
        self.act(&format!(
            "{{\"tick\":{tick},\"place\":{},\"state\":\"{state}\"}}",
            json(at)
        ))
    }

    /// Remove a block.
    pub fn dig(self, tick: u64, at: [i32; 3]) -> Self {
        self.act(&format!("{{\"tick\":{tick},\"break\":{}}}", json(at)))
    }

    /// A redstone block for `ticks` ticks.
    pub fn pulse(self, tick: u64, at: [i32; 3], ticks: u64) -> Self {
        self.act(&format!(
            "{{\"tick\":{tick},\"pulse\":{},\"ticks\":{ticks}}}",
            json(at)
        ))
    }

    /// Put a stack in a slot.
    pub fn insert(self, tick: u64, at: [i32; 3], slot: u8, id: &str, count: u8) -> Self {
        self.act(&format!(
            "{{\"tick\":{tick},\"insert\":{{\"at\":{},\"slot\":{slot},\"id\":\"{id}\",\"count\":{count}}}}}",
            json(at)
        ))
    }

    /// Drop an item entity at rest.
    pub fn drop_item(self, tick: u64, at: [f64; 3], id: &str, count: u8) -> Self {
        self.act(
            &serde_json::json!({
                "tick": tick,
                "drop": { "at": at, "id": id, "count": count },
            })
            .to_string(),
        )
    }

    /// Spawn a live arrow projectile at plot-relative `at` with initial velocity `motion`.
    pub fn arrow(self, tick: u64, at: [f64; 3], motion: [f64; 3], owner: Option<[i32; 4]>) -> Self {
        let mut payload = serde_json::json!({
            "at": at,
            "motion": motion,
        });
        if let Some(owner) = owner {
            payload["owner"] = serde_json::json!(owner);
        }
        self.act(&serde_json::json!({ "tick": tick, "arrow": payload }).to_string())
    }

    /// Spawn a live wind charge (`"wind_charge"`, default when `kind` is `None`)
    /// or `"breeze_wind_charge"` at plot-relative `at` with velocity `motion`.
    pub fn wind_charge(
        self,
        tick: u64,
        at: [f64; 3],
        motion: [f64; 3],
        kind: Option<&str>,
    ) -> Self {
        let mut payload = serde_json::json!({
            "at": at,
            "motion": motion,
        });
        if let Some(kind) = kind {
            payload["kind"] = serde_json::json!(kind);
        }
        self.act(&serde_json::json!({ "tick": tick, "wind_charge": payload }).to_string())
    }

    /// Select which capture channels (`blocks`, `signals`, `inventories`, `carts`,
    /// `items`, `projectiles`, `bodies`) are compared for this plot.
    pub fn watch_fields(self, fields: &[&str]) -> Self {
        self.option(&format!(
            "#watch={}",
            serde_json::to_string(fields).expect("field names serialise")
        ))
    }

    /// Expect `state` (properties may be partial) after `tick` ticks.
    pub fn is(mut self, tick: u64, at: [i32; 3], state: &str) -> Self {
        let clash = self
            .checks
            .entry(tick)
            .or_default()
            .insert(cell_key(at), state.to_string());
        assert!(
            clash.is_none(),
            "{}: two checks of {at:?} at tick {tick}",
            self.id
        );
        self
    }

    /// Expect a component to start in `first` and flip at exactly these ticks:
    /// each flip is checked on the tick before and the tick itself.
    pub fn wave(mut self, at: [i32; 3], first: bool, flips: &[u64]) -> Self {
        let block = self
            .blocks
            .get(&at)
            .unwrap_or_else(|| panic!("{}: nothing at {at:?}", self.id));
        let (name, props) = split_state(block);
        let name = name.trim_start_matches("minecraft:").to_string();
        let prop = ["lit", "powered", "extended", "open", "triggered"]
            .into_iter()
            .filter(|p| name != "copper_bulb" || *p == "lit")
            .find(|p| props.iter().any(|(key, _)| key == p))
            .unwrap_or_else(|| panic!("{}: {name} has nothing to wave", self.id));
        let mut on = first;
        let mut edges: BTreeMap<u64, bool> = BTreeMap::new();
        for &flip in flips {
            if flip > 0 {
                edges.insert(flip - 1, on);
            }
            on = !on;
            edges.insert(flip, on);
        }
        if flips.is_empty() {
            edges.insert(self.horizon, on);
        }
        for (tick, on) in edges {
            self = self.is(tick, at, &format!("{name}[{prop}={on}]"));
        }
        self
    }

    /// Any other check, as the JSON after `#check.N=`.
    pub fn check(mut self, json: &str) -> Self {
        self.raw_checks.push(json.to_string());
        self
    }

    /// How long to watch.
    pub fn horizon(mut self, ticks: u64) -> Self {
        self.horizon = ticks;
        self
    }

    fn width_in_cells(&self) -> i32 {
        // One cell, then another for every chunk or part of one past its width.
        1 + ((self.size[0] - MAX_WIDTH).max(0) + CELL - 1) / CELL
    }

    fn depth_in_cells(&self) -> i32 {
        // One cell, then another for every chunk or part of one past its depth.
        1 + ((self.size[2] - MAX_DEPTH).max(0) + CELL - 1) / CELL
    }

    /// The book, one directive per entry, for a plot whose chest sits at `chest`
    /// (plot-relative) and whose box starts at `origin`.
    fn book(&self, chest: [i32; 3], origin: [i32; 3]) -> Vec<String> {
        let rc = |[low, high]: &Box3| {
            format!("rc({},{})", json(sub(*low, chest)), json(sub(*high, chest)))
        };
        let text = |s: &str| serde_json::to_string(s).expect("a string serialises");
        let mut lines = vec!["; mc-tick oracle plot".to_string()];
        for (name, input, kind, boxes) in &self.ports {
            let direction = if *input { "input" } else { "output" };
            // Repeating a region adds to it.
            lines.extend(boxes.iter().map(|cell| format!("@io.{name}={}", rc(cell))));
            lines.push(format!("#io.{name}:type=\"{direction}\""));
            lines.push(format!("#io.{name}:data_type=\"{kind}\""));
        }
        lines.push(format!("@plot={}", rc(&[[0; 3], self.size.map(|n| n - 1)])));
        lines.push(format!("#oracle.format={FORMAT}"));
        lines.push(format!("#id=\"{}\"", self.id));
        lines.push(format!("#name={}", text(&self.name)));
        lines.push(format!("#category=\"{}\"", self.category));
        if !self.tags.is_empty() {
            lines.push(format!(
                "#tags={}",
                serde_json::to_string(&self.tags).expect("strings")
            ));
        }
        lines.push(format!("#doc={}", text(&self.doc)));
        lines.push(format!("#origin={}", json(origin)));
        lines.push(format!("#horizon={}", self.horizon));
        lines.extend(self.options.iter().cloned());
        lines.extend(
            self.acts
                .iter()
                .enumerate()
                .map(|(i, act)| format!("#act.{}={act}", i + 1)),
        );
        let blocks = self.checks.iter().map(|(tick, cells)| {
            let cells = serde_json::to_string(cells).expect("strings serialise");
            format!("{{\"tick\":{tick},\"expect\":\"blocks\",\"blocks\":{cells}}}")
        });
        let checks = blocks.chain(self.raw_checks.iter().cloned());
        lines.extend(
            checks
                .enumerate()
                .map(|(i, check)| format!("#check.{}={check}", i + 1)),
        );
        lines
    }

    fn block_entity(&self, at: [i32; 3], state: &str) -> Option<NbtCompound> {
        let mut nbt = self.nbt.get(&at).cloned().unwrap_or_default();
        nbt.insert("id", block_entity_id(state)?);
        if let Some(stacks) = self.items.get(&at) {
            nbt.insert(
                "Items",
                items_nbt(stacks.iter().map(|(s, id, n)| (*s, id.as_str(), *n))),
            );
        }
        Some(nbt)
    }
}

/// One word of a [`Draft::row`]: `kind[:direction[:option]]`, or any block id
/// with optional `[properties]`. A direction is where the *signal, item or
/// piston head goes*, which for diodes is the opposite of `facing`.
///
/// The first few also take explicit `[properties]`.
///
/// | word | block |
/// |---|---|
/// | `dust` `lamp` `lever` `torch` `rs` `stone` | the obvious ones |
/// | `rep:east:4` | repeater, output east, 4 redstone ticks |
/// | `comp:east` `comp:east:sub` | comparator, compare or subtract |
/// | `obs:east` | observer watching west, output east |
/// | `piston:up` `sticky:up` `hopper:east` `dropper:up` `dispenser:up` | |
/// | `wtorch:east` `wlever:east` `wbutton:east` | on the block to the west |
fn token(word: &str) -> Result<String, String> {
    if let Some((name, props)) = word.split_once('[') {
        let name = match name {
            "dust" => "redstone_wire",
            "lamp" => "redstone_lamp",
            "torch" => "redstone_torch",
            "obs" => "observer",
            other => other,
        };
        return complete(&format!("{name}[{props}"));
    }
    let mut parts = word.split(':');
    let kind = parts.next().unwrap_or_default();
    let direction = parts.next().unwrap_or("");
    let option = parts.next();
    let back = match direction {
        "north" => "south",
        "south" => "north",
        "east" => "west",
        "west" => "east",
        "up" => "down",
        "down" => "up",
        _ => "",
    };
    complete(&match kind {
        "dust" => "redstone_wire[east=side,north=side,south=side,west=side]".to_string(),
        "lamp" => "redstone_lamp".to_string(),
        "rs" => "redstone_block".to_string(),
        "torch" => "redstone_torch".to_string(),
        "lever" => "lever[face=floor]".to_string(),
        "stone" => "stone".to_string(),
        "rep" => format!("repeater[facing={back},delay={}]", option.unwrap_or("1")),
        "comp" => {
            let mode = if option == Some("sub") {
                "subtract"
            } else {
                "compare"
            };
            format!("comparator[facing={back},mode={mode}]")
        }
        "obs" => format!("observer[facing={back}]"),
        "piston" => format!("piston[facing={direction}]"),
        "sticky" => format!("sticky_piston[facing={direction}]"),
        "hopper" | "dropper" | "dispenser" => format!("{kind}[facing={direction}]"),
        "wtorch" => format!("redstone_wall_torch[facing={direction}]"),
        "wlever" => format!("lever[face=wall,facing={direction}]"),
        "wbutton" => format!("stone_button[face=wall,facing={direction}]"),
        _ if direction.is_empty() => kind.to_string(),
        _ => return Err(format!("unknown word {word:?}")),
    })
}

/// The block entity a state carries. Hoppers and comparators only work if the
/// save says they have one.
fn block_entity_id(state: &str) -> Option<&'static str> {
    Some(
        match split_state(state).0.trim_start_matches("minecraft:") {
            "chest" => "minecraft:chest",
            "trapped_chest" => "minecraft:trapped_chest",
            "barrel" => "minecraft:barrel",
            "hopper" => "minecraft:hopper",
            "dropper" => "minecraft:dropper",
            "dispenser" => "minecraft:dispenser",
            "crafter" => "minecraft:crafter",
            "furnace" => "minecraft:furnace",
            "jukebox" => "minecraft:jukebox",
            "lectern" => "minecraft:lectern",
            "comparator" => "minecraft:comparator",
            "oak_sign" => "minecraft:sign",
            "chiseled_bookshelf" => "minecraft:chiseled_bookshelf",
            "sculk_sensor" => "minecraft:sculk_sensor",
            "calibrated_sculk_sensor" => "minecraft:calibrated_sculk_sensor",
            name if name.ends_with("shulker_box") => "minecraft:shulker_box",
            _ => return None,
        },
    )
}

fn items_nbt<'a>(stacks: impl Iterator<Item = (u8, &'a str, u8)>) -> NbtList {
    list(stacks.map(|(slot, id, count)| {
        let mut item = NbtCompound::new();
        item.insert("Slot", slot as i8);
        item.insert("id", id);
        item.insert("count", i32::from(count));
        item
    }))
}

/// Category → floor colour and heading, in row order.
pub const CATEGORIES: [(&str, &str, &str); 15] = [
    ("dust", "red", "Dust & power"),
    ("diodes", "orange", "Repeaters & comparators"),
    ("torches", "yellow", "Torches"),
    ("observers", "lime", "Observers"),
    ("pistons", "light_blue", "Pistons"),
    ("containers", "blue", "Containers & items"),
    ("misc", "purple", "Inputs, outputs & physics"),
    ("composites", "pink", "Composite machines"),
    ("rails", "brown", "Rails & minecarts"),
    ("sculk", "cyan", "Sculk"),
    ("projectiles", "magenta", "Projectiles & Breeze"),
    ("entities", "green", "Items, Mobs & Bodies"),
    ("fluids", "black", "Fluids & Falling Blocks"),
    ("machines", "white", "Doors & Contraptions"),
    ("explosions", "light_gray", "TNT & Explosions"),
];

/// Lay the drafts out and build the world.
pub fn generate<'a>(drafts: &'a [Draft]) -> Result<AnvilWorld, String> {
    let mut world = AnvilWorld::default();
    let mut placed: Vec<(&'a Draft, [i32; 3])> = Vec::new();
    let mut row_z_cells = 0;
    let mut lay_row = |row: &[&'a Draft]| -> Result<(), String> {
        let mut column = 0;
        for draft in row {
            let cell = [column * CELL, 0, row_z_cells * CELL];
            place(&mut world, draft, cell)?;
            placed.push((draft, add(cell, BOX_AT)));
            column += draft.width_in_cells();
        }
        let depth = row.iter().map(|d| d.depth_in_cells()).max();
        row_z_cells += depth.unwrap_or(1);
        Ok(())
    };
    let known = |d: &&Draft| CATEGORIES.iter().any(|(name, ..)| *name == d.category);
    let (deep, shallow): (Vec<&Draft>, Vec<&Draft>) = drafts
        .iter()
        .filter(known)
        .partition(|d| d.depth_in_cells() > 1);
    for (category, ..) in CATEGORIES {
        let row = shallow.iter().filter(|d| d.category == category);
        lay_row(&row.copied().collect::<Vec<_>>())?;
    }
    // A plot more than one cell deep would push every later row along, and dust
    // cares where it stands. These get rows of their own at the far end.
    for draft in deep {
        lay_row(&[draft])?;
    }
    if let Some(lost) = drafts
        .iter()
        .find(|d| !placed.iter().any(|(p, _)| p.id == d.id))
    {
        return Err(format!("{}: unknown category {:?}", lost.id, lost.category));
    }
    // Lift each plot back out through the scanner and store it at rest, so what
    // is saved is what a player would find a minute after building it.
    let scan = scan_world(&world)?;
    if let Some((chest, why)) = scan.broken.first() {
        return Err(format!("the book at {chest:?} does not read back: {why}"));
    }
    let mut unsettled = Vec::new();
    for (draft, origin) in placed {
        let plot = scan
            .plots
            .iter()
            .find(|p| p.spec.id == draft.id)
            .expect("every book parsed");
        if !draft.as_authored {
            if let Err(why) = settle(&mut world, draft, plot, origin) {
                unsettled.push(format!("{}: {why}", draft.id));
            }
        }
    }
    if unsettled.is_empty() {
        Ok(world)
    } else {
        Err(unsettled.join("\n"))
    }
}

fn place(world: &mut AnvilWorld, draft: &Draft, cell: [i32; 3]) -> Result<(), String> {
    let (_, colour, heading) = CATEGORIES
        .iter()
        .find(|(name, ..)| *name == draft.category)
        .ok_or_else(|| format!("{}: unknown category", draft.id))?;
    let cells = draft.width_in_cells();
    let depth_cells = draft.depth_in_cells();
    if draft.size[0] <= 0
        || draft.size[1] <= 0
        || draft.size[2] <= 0
        || draft.size[0] > MAX_WIDTH + (cells - 1) * CELL
        || draft.size[1] > MAX_HEIGHT
        || draft.size[2] > MAX_DEPTH + (depth_cells - 1) * CELL
    {
        return Err(format!(
            "{}: {:?} does not fit its cell",
            draft.id, draft.size
        ));
    }
    for x in 0..cells * CELL {
        for z in 0..depth_cells * CELL {
            let path = x == cells * CELL - 1 || z == depth_cells * CELL - 1;
            let block = if path {
                "minecraft:gray_concrete".into()
            } else {
                format!("minecraft:{colour}_concrete")
            };
            world.set_block(add(cell, [x, BOX_AT[1], z]), &block);
        }
    }
    let origin = add(cell, BOX_AT);
    for (&at, state) in &draft.blocks {
        let pos = add(origin, at);
        world.set_block(pos, state);
        if let Some(nbt) = draft.block_entity(at, state) {
            world.set_block_entity(pos, nbt);
        }
    }
    for (at, nbt) in &draft.entities {
        place_entity(world, &draft.id, origin, *at, nbt);
    }

    let chest = [
        draft.chest_x.unwrap_or(CHEST_AT[0]),
        CHEST_AT[1],
        CHEST_AT[2] + (depth_cells - 1) * CELL,
    ];
    let books = paginate_books(&draft.book(chest, origin))?;
    let mut nbt = NbtCompound::new();
    nbt.insert("id", "minecraft:chest");
    let title: String = draft.id.chars().take(32).collect();
    nbt.insert("Items", written_books(&title, &books));
    let chest = add(origin, chest);
    world.set_block(chest, &complete("chest[facing=south]")?);
    world.set_block_entity(chest, nbt);

    let post = add(chest, [1, 0, 0]);
    world.set_block(post, &complete("oak_sign[rotation=0]")?);
    let mut lines = vec![format!("[{heading}]")];
    lines.extend(wrap(&draft.name, 15));
    world.set_block_entity(post, sign(&lines));
    Ok(())
}

/// Entities carry absolute positions and an id; both must be reproducible.
fn place_entity(
    world: &mut AnvilWorld,
    plot: &str,
    origin: [i32; 3],
    at: [f64; 3],
    nbt: &NbtCompound,
) {
    let at: [f64; 3] = std::array::from_fn(|i| at[i] + f64::from(origin[i]));
    let mut nbt = nbt.clone();
    let mut pos = NbtList::new();
    at.iter().for_each(|v| pos.push(*v));
    nbt.insert("Pos", pos);
    let cell = at.map(|v| v.floor() as i32);
    nbt.insert("block_pos", NbtTag::IntArray(cell.to_vec()));
    let hash = plot.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    nbt.insert(
        "UUID",
        NbtTag::IntArray(vec![hash as i32, 0x4000, i32::MIN, cell[0]]),
    );
    let chunk = world.chunks.get_mut(&(cell[0] >> 4, cell[2] >> 4));
    chunk.expect("entities stand on a plot").entities.push(nbt);
}

fn settle(
    world: &mut AnvilWorld,
    draft: &Draft,
    plot: &Plot,
    origin: [i32; 3],
) -> Result<(), String> {
    let structure = plot.structure()?;
    let mut sim = try_build_sim(
        &structure,
        Pos::new(origin[0], origin[1], origin[2]),
        SettleMode::Placement,
        &[],
        &plot.spec.case.inert,
        Some(DATA_VERSION),
        &draft.id,
    )?;
    let ticks = (0..SETTLE_TICKS).take_while(|_| {
        sim.step();
        !sim.is_quiescent()
    });
    if ticks.count() as u64 == SETTLE_TICKS {
        return Err("never comes to rest; gate it".to_string());
    }
    for _ in 0..SETTLE_TICKS / 10 {
        sim.step();
    }
    for_each_cell([[0; 3], draft.size.map(|n| n - 1)], |cell| {
        let at = add(origin, cell);
        let pos = Pos::new(cell[0], cell[1], cell[2]);
        let state = sim
            .registry()
            .descriptor(sim.world().get(pos))
            .unwrap_or("minecraft:air");
        world.set_block(at, state);
        let Some(mut nbt) = draft.block_entity(cell, state) else {
            return;
        };
        if let Some(inventory) = sim.inventory(pos) {
            let stacks = inventory
                .stacks
                .iter()
                .map(|s| (s.slot, s.id.as_str(), s.count));
            nbt.insert("Items", items_nbt(stacks));
        }
        if state.starts_with("minecraft:comparator") {
            let strength = sim.comparator_outputs().get(&pos).copied().unwrap_or(0);
            nbt.insert("OutputSignal", i32::from(strength));
        }
        world.set_block_entity(at, nbt);
    });
    Ok(())
}

/// Generate the world and write a playable save to `dir`, replacing the
/// `region/`, `entities/` and `level.dat` a previous run left there. Refuses a
/// folder holding any other save.
pub fn write_world(dir: &Path, drafts: &[Draft]) -> Result<(), String> {
    let level = dir.join("level.dat");
    let occupied = level.exists() || dir.join("region").exists() || dir.join("dimensions").exists();
    if occupied && level_name(&level).as_deref() != Some(LEVEL_NAME) {
        return Err(format!(
            "{} holds a save this did not generate",
            dir.display()
        ));
    }
    let world = generate(drafts)?;
    for old in ["region", "entities"] {
        let old = dir.join(old);
        if old.exists() {
            std::fs::remove_dir_all(&old).map_err(|e| format!("{}: {e}", old.display()))?;
        }
    }
    world.save(dir, DATA_VERSION)?;
    write_file(&dir.join("level.dat"), &gzip_nbt(&level_dat())?)
}

const LEVEL_NAME: &str = "mc-tick oracle";

fn level_name(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let (nbt, _) =
        quartz_nbt::io::read_nbt(&mut bytes.as_slice(), quartz_nbt::io::Flavor::GzCompressed)
            .ok()?;
    compound(&nbt, &["Data"])
        .and_then(|data| string(data, &["LevelName"]))
        .map(str::to_string)
}

/// A void superflat, creative, commands on, and nothing that changes on its
/// own: no mobs, weather, daylight or random ticks.
fn level_dat() -> NbtCompound {
    let snbt = format!(
        r#"{{Data:{{
        DataVersion:{DATA_VERSION}, version:19133, LevelName:"{LEVEL_NAME}",
        Version:{{Id:{DATA_VERSION},Name:"{VERSION_NAME}",Series:"main",Snapshot:0b}},
        GameType:1, Difficulty:2b, DifficultyLocked:0b, allowCommands:1b, hardcore:0b, initialized:1b,
        spawn:{{dimension:"minecraft:overworld",pos:[I;8,65,14],yaw:180.0f,pitch:20.0f}},
        DayTime:6000L, Time:0L, LastPlayed:0L,
        raining:0b, rainTime:0, thundering:0b, thunderTime:0, clearWeatherTime:0,
        game_rules:{{
          "minecraft:advance_time":0b,"minecraft:advance_weather":0b,"minecraft:block_drops":1b,
          "minecraft:command_block_output":0b,"minecraft:mob_griefing":0b,"minecraft:random_tick_speed":0,
          "minecraft:spawn_mobs":0b,"minecraft:spawn_monsters":0b,"minecraft:spawn_patrols":0b,
          "minecraft:spawn_phantoms":0b,"minecraft:spawn_wandering_traders":0b}},
        WorldGenSettings:{{bonus_chest:0b,seed:0L,generate_features:0b,dimensions:{{
          "minecraft:overworld":{{type:"minecraft:overworld",generator:{{type:"minecraft:flat",
            settings:{{biome:"minecraft:the_void",features:0b,lakes:0b,layers:[],structure_overrides:[]}}}}}},
          "minecraft:the_nether":{{type:"minecraft:the_nether",generator:{{type:"minecraft:noise",
            settings:"minecraft:nether",biome_source:{{type:"minecraft:multi_noise",preset:"minecraft:nether"}}}}}},
          "minecraft:the_end":{{type:"minecraft:the_end",generator:{{type:"minecraft:noise",
            settings:"minecraft:end",biome_source:{{type:"minecraft:the_end"}}}}}}}}}},
        DataPacks:{{Enabled:["vanilla"],Disabled:[]}}, ScheduledEvents:[], ServerBrands:[], WasModded:0b
        }}}}"#
    );
    quartz_nbt::snbt::parse(&snbt).expect("the level.dat literal parses")
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(line) if line.len() + 1 + word.len() <= width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    lines
}

fn json(values: [i32; 3]) -> String {
    format!("[{},{},{}]", values[0], values[1], values[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directions_name_where_the_signal_goes() {
        let canonical = |word| token(word).expect("known");
        assert!(canonical("rep:east:3").contains("delay=3,facing=west"));
        assert!(canonical("obs:up").contains("facing=down"));
        assert!(canonical("sticky:north").contains("facing=north"));
        assert!(token("blorp").is_err());
    }

    #[test]
    fn tall_and_deep_plots_in_new_categories_generate_and_scan() {
        let tall = Draft::new("tall_tower", "fluids", "Tall tower", [5, 28, 5])
            .doc("Height up to 32 blocks.")
            .row([2, 27, 2], "stone")
            .click([2, 1, 2], &[1])
            .horizon(4);
        let deep = Draft::new("deep_machine", "machines", "Deep machine", [5, 6, 16])
            .doc("Multi-chunk depth.")
            .row([2, 1, 15], "lever")
            .click([2, 1, 15], &[1])
            .horizon(4);
        let world = generate(&[tall, deep]).expect("generates");
        let scan = scan_world(&world).expect("scans");
        assert!(scan.broken.is_empty(), "{:?}", scan.broken);
        assert_eq!(scan.plots.len(), 2);
        let tall_plot = scan
            .plots
            .iter()
            .find(|p| p.spec.id == "tall_tower")
            .expect("tall");
        assert_eq!(tall_plot.spec.size(), [5, 28, 5]);
        assert_eq!(tall_plot.block([2, 27, 2]), "minecraft:stone");
        let deep_plot = scan
            .plots
            .iter()
            .find(|p| p.spec.id == "deep_machine")
            .expect("deep");
        assert_eq!(deep_plot.spec.size(), [5, 6, 16]);
        assert!(deep_plot.block([2, 1, 15]).starts_with("minecraft:lever"));
    }

    #[test]
    fn a_deep_plot_moves_no_other() {
        let plot = |id: &str, category, depth| {
            Draft::new(id, category, id, [5, 3, depth])
                .doc("Stands where it stood.")
                .row([2, 1, 0], "lever")
                .click([2, 1, 0], &[1])
                .horizon(4)
        };
        let last = CATEGORIES[CATEGORIES.len() - 1].0;
        let corner = |drafts: &[Draft], id: &str| {
            let scan = scan_world(&generate(drafts).expect("generates")).expect("scans");
            let mut plots = scan.plots.iter();
            plots
                .find(|p| p.spec.id == id)
                .expect("there")
                .spec
                .origin()
        };
        let mut drafts = vec![plot("first", "dust", 5), plot("last", last, 5)];
        let before = corner(&drafts, "last");
        drafts.insert(1, plot("deep", "dust", 16));
        assert_eq!(corner(&drafts, "last"), before);
        assert_eq!(corner(&drafts, "deep")[2], before[2] + CELL);
    }
}
