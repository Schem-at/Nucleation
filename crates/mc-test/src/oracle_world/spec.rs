//! The book format: a plot's whole test, in Insign, in the plot's own chest.
//!
//! ```text
//! ; mc-tick oracle plot
//! @plot=rc([-1,-1,-11],[7,4,-3])        the captured box, relative to the chest
//! #oracle.format=1                      marks this book as a spec
//! #id="repeater_delay_2"
//! #name="Repeater, 2 redstone ticks"
//! #category="diodes"
//! #horizon=20                           last tick captured
//! #act.1={"tick":2,"use":[1,1,1]}       a click on the lever
//! #check.1={"tick":6,"expect":"blocks","blocks":{"5,1,1":"redstone_lamp[lit=true]"}}
//! ```
//!
//! Bare `#key`s belong to the last region in the book (Insign's rule), so
//! `@plot` comes after any `@watch` or `@io.*`, whose own metadata is targeted:
//! `#io.sum:type="output"`.
//!
//! Only `@` regions use chest-relative coordinates (that is what Insign's `rc`
//! means). Everything else counts from the plot box's low corner, so `[0,0,0]`
//! is the first cell captured. Nothing is absolute: paste chest and plot
//! somewhere else together and the test still means the same thing.
//!
//! `worlds/mc-tick-oracle/README.md` documents every key.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use super::state::{namespaced, normalize, split_state};
use crate::spec::{Action, Case, Check, DropStack, EventExpect, InsertStack, SettleMode};

/// The format this build reads and writes.
pub const FORMAT: i64 = 1;

/// An inclusive box, low corner first.
pub type Box3 = [[i32; 3]; 2];

/// What a capture compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchFields {
    /// Block states.
    pub blocks: bool,
    /// Comparator output strengths, which no block state shows.
    pub signals: bool,
    /// Container slots.
    pub inventories: bool,
    /// Minecarts anywhere in the plot.
    pub carts: bool,
}

impl WatchFields {
    const NAMES: [&'static str; 4] = ["blocks", "signals", "inventories", "carts"];

    /// The enabled fields' names, as the book spells them.
    pub fn names(self) -> Vec<&'static str> {
        [self.blocks, self.signals, self.inventories, self.carts]
            .into_iter()
            .zip(Self::NAMES)
            .filter_map(|(on, name)| on.then_some(name))
            .collect()
    }
}

/// A typed group of cells: `@io.<name>` with nucleation's `type`/`data_type`.
#[derive(Debug, Clone, PartialEq)]
pub struct Port {
    /// The name after `io.`.
    pub name: String,
    /// Whether actions may drive it.
    pub input: bool,
    /// Plot-relative cells, least significant bit first: nearest the chest
    /// first, nucleation's default `distance` order.
    pub cells: Vec<[i32; 3]>,
}

/// One plot, as its book states it.
#[derive(Debug)]
pub struct PlotSpec {
    /// Unique, `[a-z0-9_]+`: names capture files and datapack functions.
    pub id: String,
    /// The scenario, in `mc-test`'s own vocabulary, plot-relative.
    pub case: Case,
    /// Grouping, for the floor colour and the report.
    pub category: String,
    /// Free-form labels.
    pub tags: Vec<String>,
    /// What vanilla does here and why it is worth a plot.
    pub doc: String,
    /// The spec container's absolute position.
    pub chest: [i32; 3],
    /// The captured box, absolute.
    pub region: Box3,
    /// The compared box, plot-relative; the whole plot unless `@watch` narrows it.
    pub watch: Box3,
    /// What is compared inside it.
    pub fields: WatchFields,
    /// Where the plot stood when it was authored. Dust updates in an order that
    /// hashes absolute positions, so a moved plot may legitimately behave anew.
    pub authored_origin: Option<[i32; 3]>,
    /// The last tick captured.
    pub horizon: u64,
    /// Typed IO.
    pub ports: Vec<Port>,
}

impl PlotSpec {
    /// The plot's low corner.
    pub fn origin(&self) -> [i32; 3] {
        self.region[0]
    }

    /// The captured box's extent.
    pub fn size(&self) -> [i32; 3] {
        std::array::from_fn(|i| self.region[1][i] - self.region[0][i] + 1)
    }
}

/// Whether a book claims to be a spec. Anything else in a chest is just loot.
pub fn is_spec(text: &str) -> bool {
    text.contains("#oracle.format")
}

/// Parse the spec in the container at `chest`. `block` reads the world, which
/// typed ports need: a port is the redstone found inside its region.
pub fn parse(
    text: &str,
    chest: [i32; 3],
    block: &dyn Fn([i32; 3]) -> String,
) -> Result<PlotSpec, String> {
    let map = insign::compile(&[(chest, text.to_string())]).map_err(|e| format!("Insign: {e}"))?;
    let plot = map.get("plot").ok_or("no @plot region")?;
    let region = one_box(plot, "@plot")?;
    let origin = region[0];
    let mut meta = plot.metadata.clone();

    let format: i64 = take(&mut meta, "oracle.format")?.ok_or("no #oracle.format")?;
    if format != FORMAT {
        return Err(format!(
            "format {format} is not one this build reads ({FORMAT})"
        ));
    }
    let id: String = take(&mut meta, "id")?.ok_or("no #id")?;
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
    {
        return Err(format!("id {id:?} must match [a-z0-9_]+"));
    }
    let name: String = take(&mut meta, "name")?.unwrap_or_else(|| id.clone());

    let mut watch = None;
    let mut ports = Vec::new();
    for (key, entry) in &map {
        if key == "watch" {
            watch = Some(one_box(entry, "@watch")?.map(|corner| sub(corner, origin)));
        } else if let Some(name) = key.strip_prefix("io.") {
            ports.push(parse_port(name, entry, chest, origin, block)?);
        } else if key != "plot" {
            return Err(format!("unknown region @{key}"));
        }
    }

    let fields = match take::<Vec<String>>(&mut meta, "watch")? {
        None => WatchFields {
            blocks: true,
            signals: true,
            inventories: true,
            carts: true,
        },
        Some(names) => {
            if let Some(bad) = names
                .iter()
                .find(|n| !WatchFields::NAMES.contains(&n.as_str()))
            {
                return Err(format!("#watch: unknown field {bad:?}"));
            }
            let has = |name: &str| names.iter().any(|n| n == name);
            WatchFields {
                blocks: has("blocks"),
                signals: has("signals"),
                inventories: has("inventories"),
                carts: has("carts"),
            }
        }
    };

    // A set drives levers, so expanding one needs the state the last left.
    let mut levels: BTreeMap<[i32; 3], bool> = BTreeMap::new();
    let mut steps: Vec<Step> = Vec::new();
    for (key, value) in numbered(&mut meta, "act") {
        let step: Step = from_value(value, &key)?;
        if step.verbs() != 1 {
            return Err(format!("#{key}: one action per step, got {}", step.verbs()));
        }
        let repeat = step.times.unwrap_or(1);
        if repeat > 1 && step.every.unwrap_or(0) == 0 {
            return Err(format!("#{key}: \"times\" needs \"every\""));
        }
        for i in 0..repeat {
            let tick = step.tick + i * step.every.unwrap_or(0);
            steps.push(Step {
                tick,
                ..step.clone()
            });
        }
    }
    steps.sort_by_key(|step| step.tick); // stable: same-tick steps keep book order
    let mut actions = Vec::new();
    for step in steps {
        step.expand(
            &ports,
            &mut levels,
            &|cell| block(add(cell, origin)),
            &mut actions,
        )?;
    }
    actions.sort_by_key(|action| action.tick);

    let mut checks = Vec::new();
    for (key, value) in numbered(&mut meta, "check") {
        checks.push(parse_check(value, &key, &ports, &|cell| {
            block(add(cell, origin))
        })?);
    }
    let mut events: Vec<EventExpect> = Vec::new();
    for (key, value) in numbered(&mut meta, "event") {
        let mut event: EventExpect = from_value(value, &key)?;
        event.from = event.from.as_deref().map(normalize);
        event.to = event.to.as_deref().map(normalize);
        events.push(event);
    }

    let last = actions.iter().map(|a: &Action| a.tick).max().unwrap_or(0);
    let last = last.max(checks.iter().map(|c: &Check| c.tick).max().unwrap_or(0));
    let horizon = take(&mut meta, "horizon")?.unwrap_or(last).max(last);
    let inert: Vec<String> = take(&mut meta, "inert")?.unwrap_or_default();

    let spec = PlotSpec {
        id,
        case: Case {
            name,
            structure: None,
            origin,
            settle: take(&mut meta, "settle")?.unwrap_or(SettleMode::InWorld),
            seed: take(&mut meta, "seed")?,
            random_ticks: take(&mut meta, "random_ticks")?.unwrap_or(0),
            setup: take(&mut meta, "setup")?.unwrap_or(0),
            actions,
            inert: inert.iter().map(|id| namespaced(id)).collect(),
            checks,
            events,
        },
        category: take(&mut meta, "category")?.unwrap_or_default(),
        tags: take(&mut meta, "tags")?.unwrap_or_default(),
        doc: take(&mut meta, "doc")?.unwrap_or_default(),
        chest,
        region,
        watch: watch.unwrap_or([[0; 3], sub(region[1], origin)]),
        fields,
        authored_origin: take(&mut meta, "origin")?,
        horizon,
        ports,
    };
    // A typo must not quietly drop half a test.
    match meta.keys().next() {
        Some(key) => Err(format!("unknown key #{key}")),
        None => Ok(spec),
    }
}

/// One `#act.N`, before sugar is expanded.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Step {
    tick: u64,
    /// Right-click with an empty hand.
    #[serde(rename = "use")]
    click: Option<[i32; 3]>,
    place: Option<[i32; 3]>,
    state: Option<String>,
    #[serde(rename = "break")]
    dig: Option<[i32; 3]>,
    /// A redstone block for `ticks` ticks, then air.
    pulse: Option<[i32; 3]>,
    ticks: Option<u64>,
    insert: Option<InsertStack>,
    drop: Option<DropStack>,
    stand: Option<[i32; 3]>,
    /// Input port → value.
    set: Option<BTreeMap<String, u64>>,
    /// Repeat period, with `times`.
    every: Option<u64>,
    times: Option<u64>,
}

impl Step {
    /// How many different things this step tries to do.
    fn verbs(&self) -> usize {
        [
            self.click.is_some(),
            self.place.is_some() || self.state.is_some(),
            self.dig.is_some(),
            self.pulse.is_some() || self.ticks.is_some(),
            self.insert.is_some(),
            self.drop.is_some(),
            self.stand.is_some(),
            self.set.is_some(),
        ]
        .into_iter()
        .filter(|set| *set)
        .count()
    }

    fn expand(
        self,
        ports: &[Port],
        levels: &mut BTreeMap<[i32; 3], bool>,
        block: &dyn Fn([i32; 3]) -> String,
        out: &mut Vec<Action>,
    ) -> Result<(), String> {
        let tick = self.tick;
        let write = |tick, pos, state: &str| Action {
            tick,
            place: Some(pos),
            state: Some(state.to_string()),
            ..Action::default()
        };
        if let Some(pos) = self.click {
            out.push(Action {
                tick,
                use_pos: Some(pos),
                ..Action::default()
            });
        }
        match (self.place, &self.state) {
            (Some(pos), Some(state)) => out.push(write(tick, pos, &super::state::complete(state)?)),
            (None, None) => {}
            _ => return Err(format!("tick {tick}: \"place\" and \"state\" go together")),
        }
        if let Some(pos) = self.dig {
            out.push(write(tick, pos, "minecraft:air"));
        }
        match (self.pulse, self.ticks) {
            (Some(pos), Some(ticks)) => {
                out.push(write(tick, pos, "minecraft:redstone_block"));
                out.push(write(tick + ticks, pos, "minecraft:air"));
            }
            (None, None) => {}
            _ => return Err(format!("tick {tick}: \"pulse\" and \"ticks\" go together")),
        }
        if let Some(mut stack) = self.insert {
            stack.id = namespaced(&stack.id);
            out.push(Action {
                tick,
                insert: Some(stack),
                ..Action::default()
            });
        }
        if let Some(mut stack) = self.drop {
            stack.id = namespaced(&stack.id);
            out.push(Action {
                tick,
                drop: Some(stack),
                ..Action::default()
            });
        }
        if let Some(pos) = self.stand {
            out.push(Action {
                tick,
                stand: Some(pos),
                ..Action::default()
            });
        }
        for (name, value) in self.set.into_iter().flatten() {
            let port = find_port(ports, &name, true)?;
            for (bit, want) in bits(port, value)? {
                let on = levels
                    .entry(bit)
                    .or_insert_with(|| block(bit).contains("powered=true"));
                if *on != want {
                    *on = want;
                    out.push(Action {
                        tick,
                        use_pos: Some(bit),
                        ..Action::default()
                    });
                }
            }
        }
        Ok(())
    }
}

fn parse_check(
    mut value: Value,
    key: &str,
    ports: &[Port],
    block: &dyn Fn([i32; 3]) -> String,
) -> Result<Check, String> {
    // `{"expect":"io","io":{"sum":4}}` reads better than four lamps by address.
    if value.get("expect").and_then(Value::as_str) == Some("io") {
        let map = value.as_object_mut().expect("it has a key");
        let io = map
            .remove("io")
            .ok_or_else(|| format!("#{key}: \"io\" needs an \"io\" map"))?;
        let io: BTreeMap<String, u64> = from_value(io, key)?;
        let mut blocks = serde_json::Map::new();
        for (name, value) in io {
            let port = find_port(ports, &name, false)?;
            for (cell, on) in bits(port, value)? {
                let state = block(cell);
                let (block_name, props) = split_state(&state);
                let want = ["lit", "powered"]
                    .into_iter()
                    .find(|p| props.iter().any(|(k, _)| k == p))
                    .ok_or_else(|| format!("#{key}: {state} at {cell:?} is not a readable bit"))?;
                blocks.insert(cell_key(cell), format!("{block_name}[{want}={on}]").into());
            }
        }
        map.insert("expect".into(), "blocks".into());
        map.insert("blocks".into(), blocks.into());
    }
    let mut check: Check = from_value(value, key)?;
    for state in check.blocks.iter_mut().flat_map(BTreeMap::values_mut) {
        *state = normalize(state);
    }
    Ok(check)
}

fn parse_port(
    name: &str,
    entry: &insign::DslEntry,
    chest: [i32; 3],
    origin: [i32; 3],
    block: &dyn Fn([i32; 3]) -> String,
) -> Result<Port, String> {
    let text = |key: &str| {
        let value = entry.metadata.get(key).and_then(Value::as_str);
        value.ok_or_else(|| format!("@io.{name} needs #{key}"))
    };
    let input = match text("type")? {
        "input" => true,
        "output" => false,
        other => {
            return Err(format!(
                "@io.{name}: type {other:?} is neither input nor output"
            ))
        }
    };
    let data_type = text("data_type")?;
    let mut cells = Vec::new();
    for (low, high) in entry.bounding_boxes.iter().flatten() {
        for_each_cell([*low, *high], |cell| {
            let state = block(cell);
            let (block_name, props) = split_state(&state);
            let bit = props.iter().any(|(k, _)| matches!(*k, "lit" | "powered"));
            if bit && (!input || block_name == "minecraft:lever") {
                cells.push(cell);
            }
        });
    }
    cells.sort_by_key(|&cell| {
        let [x, y, z] = sub(cell, chest);
        (x * x + y * y + z * z, y, x, z)
    });
    let width = match data_type.split_once(':') {
        None if matches!(data_type, "bool" | "boolean") => Some(1),
        None if matches!(data_type, "unsigned" | "uint") => None,
        Some(("unsigned" | "uint", bits)) => Some(bits.parse().unwrap_or(0)),
        _ => return Err(format!("@io.{name}: unsupported data_type {data_type:?}")),
    };
    if cells.is_empty() || width.is_some_and(|w| w != cells.len()) {
        return Err(format!(
            "@io.{name}: {data_type} does not fit {} cells",
            cells.len()
        ));
    }
    Ok(Port {
        name: name.to_string(),
        input,
        cells: cells.into_iter().map(|cell| sub(cell, origin)).collect(),
    })
}

fn find_port<'a>(ports: &'a [Port], name: &str, input: bool) -> Result<&'a Port, String> {
    ports
        .iter()
        .find(|port| port.name == name && port.input == input)
        .ok_or_else(|| {
            format!(
                "no {} port @io.{name}",
                if input { "input" } else { "output" }
            )
        })
}

fn bits(port: &Port, value: u64) -> Result<Vec<([i32; 3], bool)>, String> {
    if port.cells.len() < 64 && value >> port.cells.len() != 0 {
        return Err(format!("{value} does not fit @io.{}", port.name));
    }
    let cells = port.cells.iter().enumerate();
    Ok(cells
        .map(|(bit, cell)| (*cell, value >> bit & 1 == 1))
        .collect())
}

fn take<T: serde::de::DeserializeOwned>(
    meta: &mut BTreeMap<String, Value>,
    key: &str,
) -> Result<Option<T>, String> {
    meta.remove(key)
        .map(|value| from_value(value, key))
        .transpose()
}

fn from_value<T: serde::de::DeserializeOwned>(value: Value, key: &str) -> Result<T, String> {
    serde_json::from_value(value).map_err(|e| format!("#{key}: {e}"))
}

/// Drain `prefix.N` keys in numeric order.
fn numbered(meta: &mut BTreeMap<String, Value>, prefix: &str) -> Vec<(String, Value)> {
    let index =
        |key: &str| -> Option<u64> { key.strip_prefix(prefix)?.strip_prefix('.')?.parse().ok() };
    let mut keys: Vec<(u64, String)> = meta
        .keys()
        .filter_map(|key| Some((index(key)?, key.clone())))
        .collect();
    keys.sort();
    keys.into_iter()
        .map(|(_, key)| {
            let value = meta.remove(&key).expect("just listed");
            (key, value)
        })
        .collect()
}

fn one_box(entry: &insign::DslEntry, what: &str) -> Result<Box3, String> {
    match entry.bounding_boxes.as_deref() {
        Some([(low, high)]) => Ok([*low, *high]),
        _ => Err(format!("{what} must be exactly one box")),
    }
}

/// `"x,y,z"`, the key spelling `blocks` checks and captures share.
pub(crate) fn cell_key([x, y, z]: [i32; 3]) -> String {
    format!("{x},{y},{z}")
}

pub(crate) fn sub(a: [i32; 3], b: [i32; 3]) -> [i32; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}

pub(crate) fn add(a: [i32; 3], b: [i32; 3]) -> [i32; 3] {
    std::array::from_fn(|i| a[i] + b[i])
}

pub(crate) fn for_each_cell([low, high]: Box3, mut visit: impl FnMut([i32; 3])) {
    for y in low[1]..=high[1] {
        for z in low[2]..=high[2] {
            for x in low[0]..=high[0] {
                visit([x, y, z]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHEST: [i32; 3] = [100, 65, 200];

    /// Three levers then two lamps along x at y=65, z=192.
    fn world(pos: [i32; 3]) -> String {
        match pos {
            [98..=100, 65, 192] => "minecraft:lever[face=floor,facing=north,powered=false]",
            [102..=103, 65, 192] => "minecraft:redstone_lamp[lit=false]",
            _ => "minecraft:air",
        }
        .to_string()
    }

    fn spec(extra: &str) -> Result<PlotSpec, String> {
        with_regions("", extra)
    }

    fn with_regions(regions: &str, extra: &str) -> Result<PlotSpec, String> {
        let text = format!(
            "; a comment\n{regions}\n@plot=rc([-4,-1,-10],[5,3,-4])\n#oracle.format=1\n#id=\"t\"\n{extra}"
        );
        parse(&text, CHEST, &world)
    }

    #[test]
    fn coordinates_follow_the_chest() {
        let here = spec("#act.1={\"tick\":3,\"use\":[1,1,2]}").expect("parses");
        assert_eq!(here.region, [[96, 64, 190], [105, 68, 196]]);
        assert_eq!(here.case.actions[0].use_pos, Some([1, 1, 2]));
        assert_eq!(here.watch, [[0, 0, 0], [9, 4, 6]]);
        assert_eq!(here.horizon, 3);
    }

    #[test]
    fn sugar_expands_to_primitive_actions_in_tick_order() {
        let spec = spec(
            "#act.10={\"tick\":1,\"break\":[2,1,2]}\n\
             #act.2={\"tick\":4,\"pulse\":[0,1,0],\"ticks\":2}\n\
             #act.1={\"tick\":0,\"use\":[1,1,2],\"every\":10,\"times\":3}",
        )
        .expect("parses");
        let ticks: Vec<u64> = spec.case.actions.iter().map(|a| a.tick).collect();
        assert_eq!(ticks, [0, 1, 4, 6, 10, 20]);
        assert_eq!(spec.case.actions[1].state.as_deref(), Some("minecraft:air"));
        assert_eq!(
            spec.case.actions[2].state.as_deref(),
            Some("minecraft:redstone_block")
        );
    }

    #[test]
    fn typed_ports_drive_levers_and_read_lamps() {
        let spec = with_regions(
            "@io.a=rc([-2,0,-8],[0,0,-8])\n#io.a:type=\"input\"\n#io.a:data_type=\"unsigned:3\"\n\
             @io.q=rc([2,0,-8],[3,0,-8])\n#io.q:type=\"output\"\n#io.q:data_type=\"uint\"",
            "#act.1={\"tick\":0,\"set\":{\"a\":5}}\n#act.2={\"tick\":9,\"set\":{\"a\":4}}\n\
             #check.1={\"tick\":8,\"expect\":\"io\",\"io\":{\"q\":2}}",
        )
        .expect("parses");
        // Bit 0 is nearest the chest: x=100, then 99, 98.
        let clicks: Vec<_> = spec
            .case
            .actions
            .iter()
            .map(|a| (a.tick, a.use_pos))
            .collect();
        assert_eq!(
            clicks,
            [
                (0, Some([4, 1, 2])),
                (0, Some([2, 1, 2])),
                (9, Some([4, 1, 2]))
            ]
        );
        let blocks = spec.case.checks[0]
            .blocks
            .as_ref()
            .expect("became a blocks check");
        assert_eq!(blocks["6,1,2"], "minecraft:redstone_lamp[lit=false]");
        assert_eq!(blocks["7,1,2"], "minecraft:redstone_lamp[lit=true]");
    }

    #[test]
    fn mistakes_are_errors_not_omissions() {
        for (text, needle) in [
            ("#horizn=3", "unknown key #horizn"),
            ("#act.1={\"tick\":0,\"yeet\":[0,0,0]}", "unknown field"),
            ("#act.1={\"tick\":0,\"place\":[0,0,0]}", "go together"),
            ("#act.1={\"tick\":0,\"set\":{\"z\":1}}", "no input port"),
            ("#act.1={\"tick\":0}", "one action per step"),
            ("#watch=[\"vibes\"]", "unknown field"),
        ] {
            let err = spec(text).expect_err(text);
            assert!(err.contains(needle), "{text}: {err}");
        }
        let err = with_regions("@typo=rc([0,0,0],[1,1,1])", "").expect_err("refused");
        assert!(err.contains("unknown region @typo"), "{err}");
        let future = "@plot=rc([0,0,0],[1,1,1])\n#oracle.format=2\n#id=\"t\"";
        assert!(parse(future, CHEST, &world)
            .expect_err("refused")
            .contains("format 2"));
    }
}
