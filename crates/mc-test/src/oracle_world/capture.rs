//! What one engine did with one plot, and how two of them differ.
//!
//! A capture is a [`mc_tick_trace::Trace`] file with the starting state and
//! comparator strengths added, so everything that reads this repo's vanilla
//! goldens reads these too. Changes are net per tick, observed between ticks:
//! that is all the vanilla driver can see, so mc-tick claims no more.

use std::collections::BTreeMap;
use std::path::Path;

use mc_tick::{Pos, Simulation};
use mc_tick_trace::{Detail, EventKind, TickRecord, TraceEvent, TracePos, FORMAT_VERSION};
use serde::{Deserialize, Serialize};

use super::spec::{add, cell_key, for_each_cell, Box3, PlotSpec};
use super::state::namespaced;
use crate::eval::DUST;
use crate::spec::state_matches;

/// `"x,y,z"` → block state, comparator strength, or `"3x minecraft:stone"` by
/// `"x,y,z#slot"`. One flat map makes a diff one loop.
type State = BTreeMap<String, String>;

/// The observable state of a plot at one instant. Air, silent comparators and
/// empty slots are absent. Entity channels (`carts`, and opt-in `items`,
/// `projectiles`, `bodies`) are omitted when empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    /// Block states.
    pub blocks: State,
    /// Comparator output strengths above zero.
    pub signals: State,
    /// Occupied container slots.
    pub inventories: State,
    /// Minecarts by `kind#n`: plot-relative position to a thousandth of a
    /// block, then any cargo.
    #[serde(default, skip_serializing_if = "State::is_empty")]
    pub carts: State,
    /// Item entities by `item#n`: plot-relative position, then count and item id.
    #[serde(default, skip_serializing_if = "State::is_empty")]
    pub items: State,
    /// Arrows and wind charges by `kind#n`: plot-relative position (and `ground=` for arrows).
    #[serde(default, skip_serializing_if = "State::is_empty")]
    pub projectiles: State,
    /// Non-cart, non-item, non-projectile entities by `kind#n`: plot-relative position.
    #[serde(default, skip_serializing_if = "State::is_empty")]
    pub bodies: State,
}

/// A minecart moving, or its cargo changing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartChange {
    /// The tick, as in [`TickRecord`].
    pub tick: u64,
    /// Which one, as in [`Frame::carts`].
    pub cart: String,
    /// Before; empty if it was not there.
    pub from: String,
    /// After; empty if it is gone.
    pub to: String,
}

/// An item, projectile, or body entity moving, changing state, or appearing/disappearing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityChange {
    /// The tick, as in [`TickRecord`].
    pub tick: u64,
    /// Which one, as in [`Frame::items`], [`Frame::projectiles`], or [`Frame::bodies`].
    pub entity: String,
    /// Before; empty if it was not there.
    pub from: String,
    /// After; empty if it is gone.
    pub to: String,
}

/// A comparator's output strength changing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalChange {
    /// The tick, as in [`TickRecord`].
    pub tick: u64,
    /// The comparator.
    pub pos: TracePos,
    /// Strength before.
    pub from: u8,
    /// Strength after.
    pub to: u8,
}

/// One plot's recording.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Capture {
    /// [`mc_tick_trace::FORMAT_VERSION`].
    pub format_version: u32,
    /// The Minecraft version that ran, or that mc-tick was asked to be.
    pub mc_version: String,
    /// The plot id, under the name traces give it.
    pub structure: String,
    /// Always `normal`.
    pub detail: Detail,
    /// Who made this: `vanilla`, `mc-tick/interpreted`, ...
    pub engine: String,
    /// The plot's low corner in the world.
    pub origin: [i32; 3],
    /// Ticks run. Record `n` holds the changes between frame `n` and `n + 1`.
    pub horizon: u64,
    /// Frame zero: after setup, before the first action.
    pub initial: Frame,
    /// Block and inventory changes.
    pub ticks: Vec<TickRecord>,
    /// Comparator changes.
    #[serde(default)]
    pub signals: Vec<SignalChange>,
    /// Minecart changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub carts: Vec<CartChange>,
    /// Item entity changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<EntityChange>,
    /// Projectile changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projectiles: Vec<EntityChange>,
    /// Non-cart/item/projectile entity body changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bodies: Vec<EntityChange>,
    /// What moved in vanilla before anything was touched. The save should be at
    /// rest, so an entry here is a fault in the plot, not in an engine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unrest: Vec<String>,
}

/// Builds a [`Capture`] from successive looks at a simulation.
pub(crate) struct Recorder<'a> {
    spec: &'a PlotSpec,
    last: Frame,
    capture: Capture,
}

impl<'a> Recorder<'a> {
    pub(crate) fn new(spec: &'a PlotSpec, engine: &str, mc_version: &str) -> Self {
        let capture = Capture {
            format_version: FORMAT_VERSION,
            mc_version: mc_version.to_string(),
            structure: spec.id.clone(),
            detail: Detail::Normal,
            engine: engine.to_string(),
            origin: spec.origin(),
            horizon: 0,
            initial: Frame::default(),
            ticks: Vec::new(),
            signals: Vec::new(),
            carts: Vec::new(),
            items: Vec::new(),
            projectiles: Vec::new(),
            bodies: Vec::new(),
            unrest: Vec::new(),
        };
        Self {
            spec,
            last: Frame::default(),
            capture,
        }
    }

    pub(crate) fn observe(&mut self, tick: u64, sim: &Simulation) {
        let now = look(self.spec, sim);
        if tick == 0 {
            self.capture.initial = now.clone();
        } else {
            self.capture.record(tick - 1, &self.last, &now);
        }
        self.last = now;
    }

    pub(crate) fn finish(self) -> Capture {
        self.capture
    }
}

fn look(spec: &PlotSpec, sim: &Simulation) -> Frame {
    let mut frame = Frame::default();
    for_each_cell(spec.watch, |cell| {
        let pos = Pos::new(cell[0], cell[1], cell[2]);
        let key = cell_key(cell);
        let state = sim
            .registry()
            .descriptor(sim.world().get(pos))
            .unwrap_or("<unknown>");
        if spec.fields.blocks && state != "minecraft:air" {
            frame.blocks.insert(key.clone(), state.to_string());
        }
        // mc-tick keeps a playing jukebox in the same table.
        if spec.fields.signals && state.starts_with("minecraft:comparator[") {
            if let Some(&strength) = sim.comparator_outputs().get(&pos).filter(|s| **s > 0) {
                frame.signals.insert(key.clone(), strength.to_string());
            }
        }
        if spec.fields.inventories {
            for stack in sim.inventory(pos).iter().flat_map(|inv| &inv.stacks) {
                if stack.count > 0 {
                    let contents = format!("{}x {}", stack.count, stack.id);
                    frame
                        .inventories
                        .insert(format!("{key}#{}", stack.slot), contents);
                }
            }
        }
    });
    if spec.fields.carts {
        let mut carts: Vec<_> = sim.minecarts().iter().filter(|c| !c.removed).collect();
        carts.sort_by_key(|cart| cart.id);
        let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
        for cart in carts {
            let kind = cart.kind.trim_start_matches("minecraft:");
            let n = seen.entry(kind).or_default();
            let mut text = cart.pos.map(thousandths).join(",");
            for stack in cart.inventory.iter().flat_map(|inv| &inv.stacks) {
                if stack.count > 0 {
                    text += &format!(" {}:{}x{}", stack.slot, stack.count, stack.id);
                }
            }
            frame.carts.insert(format!("{kind}#{n}"), text);
            *n += 1;
        }
    }
    let size = spec.size();
    let box_min = [-1.5; 3];
    let box_max = size.map(|n| f64::from(n) + 1.5);
    let intersects = |min: [f64; 3], max: [f64; 3]| {
        (0..3).all(|i| min[i] < box_max[i] && max[i] > box_min[i])
    };
    if spec.fields.items {
        let mut items: Vec<_> = sim
            .item_entities()
            .iter()
            .filter(|e| {
                if e.removed || e.item.1 == 0 {
                    return false;
                }
                let half = 0.125;
                let min = [e.pos[0] - half, e.pos[1], e.pos[2] - half];
                let max = [e.pos[0] + half, e.pos[1] + 0.25, e.pos[2] + half];
                intersects(min, max)
            })
            .collect();
        items.sort_by_key(|item| item.id);
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        for item in items {
            let full_id = namespaced(&item.item.0);
            let kind = full_id.trim_start_matches("minecraft:").to_string();
            let n = seen.entry(kind.clone()).or_default();
            let pos = item.pos.map(thousandths).join(",");
            frame
                .items
                .insert(format!("{kind}#{n}"), format!("{pos} {}x {full_id}", item.item.1));
            *n += 1;
        }
    }
    if spec.fields.projectiles {
        let mut proj: Vec<(u32, String, String)> = Vec::new();
        for arrow in sim.arrows().iter().filter(|a| !a.removed) {
            let (min, max) = arrow.aabb();
            if intersects(min, max) {
                let pos = arrow.pos.map(thousandths).join(",");
                proj.push((
                    arrow.id,
                    "arrow".to_string(),
                    format!("{pos} ground={}", arrow.in_ground),
                ));
            }
        }
        for wc in sim.wind_charges().iter().filter(|w| !w.removed) {
            let half = f64::from(0.3125_f32) * 0.5;
            let h = f64::from(0.3125_f32);
            let y0 = wc.pos[1] - f64::from(0.15_f32);
            let min = [wc.pos[0] - half, y0, wc.pos[2] - half];
            let max = [wc.pos[0] + half, y0 + h, wc.pos[2] + half];
            if intersects(min, max) {
                let kind = wc.kind.trim_start_matches("minecraft:").to_string();
                let pos = wc.pos.map(thousandths).join(",");
                proj.push((wc.id, kind, pos));
            }
        }
        proj.sort_by_key(|(id, _, _)| *id);
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        for (_, kind, value) in proj {
            let n = seen.entry(kind.clone()).or_default();
            frame.projectiles.insert(format!("{kind}#{n}"), value);
            *n += 1;
        }
    }
    if spec.fields.bodies {
        let mut bodies: Vec<(u32, &str, [f64; 3])> = Vec::new();
        for body in sim.entity_bodies() {
            if !body.is_minecart && intersects(body.min, body.max) {
                let feet = [
                    (body.min[0] + body.max[0]) * 0.5,
                    body.min[1],
                    (body.min[2] + body.max[2]) * 0.5,
                ];
                bodies.push((body.id, body.kind.trim_start_matches("minecraft:"), feet));
            }
        }
        // Lit TNT is kept apart from the other bodies.
        for tnt in sim.primed_tnts().iter().filter(|t| !t.removed) {
            let (min, max) = mc_tick::explosion::tnt_aabb(tnt.pos);
            if intersects(min, max) {
                bodies.push((tnt.id, "tnt", tnt.pos));
            }
        }
        bodies.sort_by_key(|(id, ..)| *id);
        let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
        for (_, kind, feet) in bodies {
            let n = seen.entry(kind).or_default();
            let pos = feet.map(thousandths).join(",");
            frame.bodies.insert(format!("{kind}#{n}"), pos);
            *n += 1;
        }
    }
    frame
}

/// Three decimals, rounded the way the Java recorder rounds. The nudge keeps an
/// exact half, such as a rail's 0.0625, from falling either way with the
/// world position it was computed at.
fn thousandths(value: f64) -> String {
    let n = (value * 1000.0 + 0.5 + 1e-6).floor() as i64;
    let sign = if n < 0 { "-" } else { "" };
    format!("{sign}{}.{:03}", n.abs() / 1000, n.abs() % 1000)
}

impl Capture {
    fn record(&mut self, tick: u64, before: &Frame, after: &Frame) {
        self.horizon = tick + 1;
        let mut events: Vec<TraceEvent> = Vec::new();
        let mut push = |kind| {
            events.push(TraceEvent {
                phase: "tick_end".to_string(),
                kind,
            })
        };
        for (key, from, to) in changes(&before.blocks, &after.blocks) {
            let air = || "minecraft:air".to_string();
            push(EventKind::BlockChanged {
                pos: trace_pos(key),
                from: from.cloned().unwrap_or_else(air),
                to: to.cloned().unwrap_or_else(air),
            });
        }
        for (key, from, to) in changes(&before.inventories, &after.inventories) {
            let (cell, slot) = key.split_once('#').expect("inventory keys carry a slot");
            push(EventKind::InventoryChanged {
                pos: trace_pos(cell),
                slot: slot.parse().expect("a slot is a number"),
                from: from.cloned().unwrap_or_default(),
                to: to.cloned().unwrap_or_default(),
            });
        }
        if !events.is_empty() {
            self.ticks.push(TickRecord { tick, events });
        }
        let level = |v: Option<&String>| v.and_then(|s| s.parse().ok()).unwrap_or(0);
        for (key, from, to) in changes(&before.signals, &after.signals) {
            let (from, to) = (level(from), level(to));
            self.signals.push(SignalChange {
                tick,
                pos: trace_pos(key),
                from,
                to,
            });
        }
        for (cart, from, to) in changes(&before.carts, &after.carts) {
            self.carts.push(CartChange {
                tick,
                cart: cart.clone(),
                from: from.cloned().unwrap_or_default(),
                to: to.cloned().unwrap_or_default(),
            });
        }
        for (entity, from, to) in changes(&before.items, &after.items) {
            self.items.push(EntityChange {
                tick,
                entity: entity.clone(),
                from: from.cloned().unwrap_or_default(),
                to: to.cloned().unwrap_or_default(),
            });
        }
        for (entity, from, to) in changes(&before.projectiles, &after.projectiles) {
            self.projectiles.push(EntityChange {
                tick,
                entity: entity.clone(),
                from: from.cloned().unwrap_or_default(),
                to: to.cloned().unwrap_or_default(),
            });
        }
        for (entity, from, to) in changes(&before.bodies, &after.bodies) {
            self.bodies.push(EntityChange {
                tick,
                entity: entity.clone(),
                from: from.cloned().unwrap_or_default(),
                to: to.cloned().unwrap_or_default(),
            });
        }
    }

    /// This recording with every dust reduced to a bare `redstone_wire`, for an
    /// engine that does not report strengths.
    pub(crate) fn without_dust(mut self) -> Self {
        let mask = |state: &mut String| {
            if state.starts_with(DUST) {
                state.truncate(DUST.len());
            }
        };
        self.initial.blocks.values_mut().for_each(mask);
        for event in self.ticks.iter_mut().flat_map(|record| &mut record.events) {
            if let EventKind::BlockChanged { from, to, .. } = &mut event.kind {
                mask(from);
                mask(to);
            }
        }
        self
    }

    /// Every frame, `0..=horizon`, rebuilt from the changes.
    pub fn frames(&self) -> Vec<Frame> {
        let mut frame = self.initial.clone();
        let mut frames = vec![frame.clone()];
        let set = |map: &mut State, key: String, value: &str, empty: &str| {
            if value == empty {
                map.remove(&key);
            } else {
                map.insert(key, value.to_string());
            }
        };
        for tick in 0..self.horizon {
            for record in self.ticks.iter().filter(|r| r.tick == tick) {
                for event in &record.events {
                    match &event.kind {
                        EventKind::BlockChanged { pos, to, .. } => {
                            set(&mut frame.blocks, trace_key(pos), to, "minecraft:air");
                        }
                        EventKind::InventoryChanged { pos, slot, to, .. } => {
                            let key = format!("{}#{slot}", trace_key(pos));
                            set(&mut frame.inventories, key, to, "");
                        }
                        _ => {}
                    }
                }
            }
            for change in self.signals.iter().filter(|c| c.tick == tick) {
                set(
                    &mut frame.signals,
                    trace_key(&change.pos),
                    &change.to.to_string(),
                    "0",
                );
            }
            for change in self.carts.iter().filter(|c| c.tick == tick) {
                set(&mut frame.carts, change.cart.clone(), &change.to, "");
            }
            for change in self.items.iter().filter(|c| c.tick == tick) {
                set(&mut frame.items, change.entity.clone(), &change.to, "");
            }
            for change in self.projectiles.iter().filter(|c| c.tick == tick) {
                set(&mut frame.projectiles, change.entity.clone(), &change.to, "");
            }
            for change in self.bodies.iter().filter(|c| c.tick == tick) {
                set(&mut frame.bodies, change.entity.clone(), &change.to, "");
            }
            frames.push(frame.clone());
        }
        frames
    }

    /// Read a capture file.
    pub fn read(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Write `<dir>/<plot>.json`.
    pub fn write(&self, dir: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).expect("a capture serialises");
        let path = dir.join(format!("{}.json", self.structure));
        super::anvil::write_file(&path, (text + "\n").as_bytes())
    }
}

/// Keys whose value differs between two maps, with both values.
fn changes<'a>(
    a: &'a State,
    b: &'a State,
) -> Vec<(&'a String, Option<&'a String>, Option<&'a String>)> {
    let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .map(|key| (key, a.get(key), b.get(key)))
        .filter(|(_, from, to)| from != to)
        .collect()
}

fn trace_pos(key: &str) -> TracePos {
    let mut parts = key
        .split(',')
        .map(|n| n.parse().expect("cell keys are integers"));
    let mut next = || parts.next().expect("cell keys have three parts");
    TracePos::new(next(), next(), next())
}

fn trace_key(pos: &TracePos) -> String {
    cell_key([pos.0, pos.1, pos.2])
}

/// Hold a recording to its plot's book. An engine's own run checks itself as it
/// goes; this is for vanilla's, to prove the *book* right. Covers `blocks` and
/// `items` checks, and returns one line per miss.
pub fn verify(spec: &PlotSpec, capture: &Capture) -> Vec<String> {
    let frames = capture.frames();
    let mut misses = Vec::new();
    for check in &spec.case.checks {
        let tick = check.tick;
        let Some(frame) = frames.get(tick as usize) else {
            misses.push(format!("tick {tick}: not recorded"));
            continue;
        };
        for (cell, want) in check.blocks.iter().flatten() {
            let got = frame
                .blocks
                .get(cell)
                .map_or("minecraft:air", String::as_str);
            if !state_matches(want, got) {
                misses.push(format!("tick {tick}: {cell} expected {want}, got {got}"));
            }
        }
        if let Some(want) = &check.items {
            let mut got: BTreeMap<String, u32> = BTreeMap::new();
            for (key, stack) in &frame.inventories {
                let cell = trace_pos(key.split('#').next().expect("split yields one part"));
                let cell = [cell.0, cell.1, cell.2];
                let inside =
                    |[low, high]: Box3| (0..3).all(|i| (low[i]..=high[i]).contains(&cell[i]));
                if check.region.is_none_or(inside) {
                    let (count, id) = stack.split_once("x ").expect("slots read `<n>x <id>`");
                    *got.entry(id.to_string()).or_default() += count.parse::<u32>().unwrap_or(0);
                }
            }
            if got != *want {
                misses.push(format!("tick {tick}: expected items {want:?}, got {got:?}"));
            }
        }
        // Carts are the only entities a recording knows by kind and place.
        for want in check.entities.iter().flatten() {
            let Some(kind) = want.kind.as_deref().filter(|_| spec.fields.carts) else {
                continue;
            };
            let inside = |text: &str| {
                let at = text.split(' ').next().unwrap_or_default().split(',');
                at.zip(want.region[0].iter().zip(&want.region[1]))
                    .all(|(at, (&low, &high))| {
                        let at: f64 = at.parse().unwrap_or(f64::NAN);
                        at >= f64::from(low) && at < f64::from(high + 1)
                    })
            };
            let kind = kind.trim_start_matches("minecraft:");
            let carts = frame.carts.iter();
            let got = carts
                .filter(|(key, text)| key.split('#').next() == Some(kind) && inside(text))
                .count();
            if want.count.map_or(got == 0, |count| got != count) {
                let region = want.region;
                misses.push(format!("tick {tick}: {got} {kind} in {region:?}"));
            }
        }
    }
    misses
}

/// One thing two captures disagree about, for as long as it stays the same: the
/// unit in which [`ledger`](super::ledger) remembers known divergences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Span {
    /// First frame, inclusive.
    pub from: u64,
    /// Last frame, inclusive.
    pub to: u64,
    /// As in [`Mismatch`], or `recording` when one side stops early.
    pub field: String,
    /// As in [`Mismatch`].
    pub at: String,
    /// What the reference has, without the properties both agree on.
    pub want: String,
    /// What the subject has, likewise.
    pub got: String,
}

impl std::fmt::Display for Span {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            from,
            to,
            field,
            at,
            want,
            got,
        } = self;
        write!(f, "{from}-{to} | {field} | {at} | {want} | {got}")
    }
}

impl std::str::FromStr for Span {
    type Err = String;

    fn from_str(line: &str) -> Result<Self, String> {
        let bad = || format!("{line:?} is not `from-to | field | cell | want | got`");
        let parts: Vec<&str> = line.split(" | ").collect();
        let [ticks, field, at, want, got] = parts[..] else {
            return Err(bad());
        };
        let (from, to) = ticks.split_once('-').ok_or_else(bad)?;
        Ok(Self {
            from: from.parse().map_err(|_| bad())?,
            to: to.parse().map_err(|_| bad())?,
            field: field.to_string(),
            at: at.to_string(),
            want: want.to_string(),
            got: got.to_string(),
        })
    }
}

/// One thing two captures disagree about in one frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Mismatch {
    /// `block`, `signal`, `slot`, `cart`, `item`, `projectile` or `body`.
    pub field: &'static str,
    /// Plot-relative cell, `x,y,z`, with `#slot` for a container.
    pub at: String,
    /// The same cell in the world, to teleport to.
    pub world: [i32; 3],
    /// What the reference has.
    pub want: String,
    /// What the subject has.
    pub got: String,
}

/// How two captures of one plot compare.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diff {
    /// The plot.
    pub plot: String,
    /// Who made each recording, for the column headings: reference, subject.
    pub sides: [String; 2],
    /// The first frame that differs, and every mismatch in it. `None` when the
    /// recordings agree on every frame.
    pub first: Option<(u64, Vec<Mismatch>)>,
    /// Every mismatch in every frame.
    pub spans: Vec<Span>,
    /// How many frames differ, of `frames`.
    pub differing: usize,
    /// Frames compared.
    pub frames: usize,
    /// Whether the last frame agrees — a timing slip rather than a wrong result.
    pub converges: bool,
    /// [`Capture::unrest`] of the reference.
    pub unrest: Vec<String>,
}

/// Compare `got` against the reference `want`, frame by frame.
pub fn compare(want: &Capture, got: &Capture) -> Diff {
    let (a, b) = (want.frames(), got.frames());
    // A shorter recording is missing evidence, which must not read as agreement.
    let frames = a.len().max(b.len());
    let common = a.len().min(b.len());
    let missing = Frame::default();
    let mut first = None;
    let mut spans: Vec<Span> = Vec::new();
    // `(field, cell)` → its latest span, to extend while nothing changes.
    let mut open: BTreeMap<(&str, String), usize> = BTreeMap::new();
    let mut differing = 0;
    for tick in 0..frames {
        let (x, y) = (
            a.get(tick).unwrap_or(&missing),
            b.get(tick).unwrap_or(&missing),
        );
        if x == y && tick < a.len() && tick < b.len() {
            continue;
        }
        differing += 1;
        let found = mismatches(want.origin, x, y);
        for m in found.iter().filter(|_| tick < common) {
            let (want, got) = shorten(&m.want, &m.got);
            let key = (m.field, m.at.clone());
            if let Some(span) = open.get(&key).map(|&i| &mut spans[i]) {
                if span.to + 1 == tick as u64 && (&span.want, &span.got) == (&want, &got) {
                    span.to += 1;
                    continue;
                }
            }
            open.insert(key, spans.len());
            spans.push(Span {
                from: tick as u64,
                to: tick as u64,
                field: m.field.to_string(),
                at: m.at.clone(),
                want,
                got,
            });
        }
        first.get_or_insert((tick as u64, found));
    }
    if a.len() != b.len() {
        let side = |len| if len > common { "recorded" } else { "missing" }.to_string();
        spans.push(Span {
            from: common as u64,
            to: frames as u64 - 1,
            field: "recording".to_string(),
            at: "-".to_string(),
            want: side(a.len()),
            got: side(b.len()),
        });
    }
    Diff {
        plot: want.structure.clone(),
        sides: [want, got].map(|capture| format!("{} {}", capture.engine, capture.mc_version)),
        first,
        spans,
        differing,
        frames,
        converges: a.last() == b.last() && a.len() == b.len(),
        unrest: want.unrest.clone(),
    }
}

fn mismatches(origin: [i32; 3], want: &Frame, got: &Frame) -> Vec<Mismatch> {
    let fields = [
        ("block", &want.blocks, &got.blocks, "minecraft:air"),
        ("signal", &want.signals, &got.signals, "0"),
        ("slot", &want.inventories, &got.inventories, "(empty)"),
        ("cart", &want.carts, &got.carts, "(gone)"),
        ("item", &want.items, &got.items, "(gone)"),
        ("projectile", &want.projectiles, &got.projectiles, "(gone)"),
        ("body", &want.bodies, &got.bodies, "(gone)"),
    ];
    let mut out = Vec::new();
    for (field, a, b, absent) in fields {
        for (key, x, y) in changes(a, b) {
            // Entities are wherever their own text says, not at a cell.
            let cell = match field {
                "cart" | "item" | "projectile" | "body" => TracePos::new(0, 0, 0),
                _ => trace_pos(key.split('#').next().expect("split yields one part")),
            };
            let text = |v: Option<&String>| v.map_or(absent, String::as_str).to_string();
            out.push(Mismatch {
                field,
                at: key.clone(),
                world: add(origin, [cell.0, cell.1, cell.2]),
                want: text(x),
                got: text(y),
            });
        }
    }
    out
}

/// A state pair with everything they share elided: the difference is usually
/// one property out of six.
pub(crate) fn shorten(want: &str, got: &str) -> (String, String) {
    use super::state::{render_state, split_state};
    let ((want_name, a), (got_name, b)) = (split_state(want), split_state(got));
    let strip = |name: &str| name.trim_start_matches("minecraft:").to_string();
    if want_name != got_name {
        return (strip(want), strip(got));
    }
    let only = |x: &[(&str, &str)], y: &[(&str, &str)]| {
        let differing = x.iter().filter(|p| !y.contains(p)).copied();
        render_state(&strip(want_name), differing.collect::<Vec<_>>())
    };
    (only(&a, &b), only(&b, &a))
}

/// The diff table: one line per plot, then each divergence's first bad frame.
pub fn render(diffs: &[Diff]) -> String {
    let mut out = String::new();
    let width = diffs.iter().map(|d| d.plot.len()).max().unwrap_or(4).max(4);
    out += &format!(
        "{:width$}  {:<9}  {:>5}  {:>11}  end state\n",
        "plot", "result", "first", "frames off"
    );
    for diff in diffs {
        let (result, first, end) = match &diff.first {
            None => ("ok", "-".to_string(), "same"),
            Some((tick, _)) => (
                "DIVERGED",
                tick.to_string(),
                if diff.converges { "same" } else { "differs" },
            ),
        };
        let off = format!("{}/{}", diff.differing, diff.frames);
        out += &format!(
            "{:width$}  {result:<9}  {first:>5}  {off:>11}  {end}\n",
            diff.plot
        );
    }
    for diff in diffs {
        let Some((tick, cells)) = &diff.first else {
            continue;
        };
        out += &format!(
            "\n{} — first differs once {tick} ticks have run\n",
            diff.plot
        );
        let rows: Vec<[String; 5]> = cells
            .iter()
            .map(|m| {
                let (a, b) = shorten(&m.want, &m.got);
                [m.field.to_string(), m.at.clone(), cell_key(m.world), a, b]
            })
            .collect();
        let [want, got] = &diff.sides;
        let head = ["field", "cell", "world", want, got].map(str::to_string);
        let widths: [usize; 5] = std::array::from_fn(|i| {
            let cells = rows.iter().chain([&head]).map(|r| r[i].len());
            cells.max().unwrap_or(0)
        });
        for row in [&head].into_iter().chain(rows.iter().take(12)) {
            let line: Vec<String> = row
                .iter()
                .zip(widths)
                .map(|(cell, w)| format!("{cell:w$}"))
                .collect();
            out += &format!("  {}\n", line.join("  ").trim_end());
        }
        if rows.len() > 12 {
            out += &format!("  … {} more\n", rows.len() - 12);
        }
    }
    for diff in diffs.iter().filter(|d| !d.unrest.is_empty()) {
        out += &format!(
            "\n{} — not at rest in the save:\n  {}\n",
            diff.plot,
            diff.unrest.join("\n  ")
        );
    }
    let bad = diffs.iter().filter(|d| d.first.is_some()).count();
    out += &format!("\n{} of {} plots agree\n", diffs.len() - bad, diffs.len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capture(lamp_on_at: Option<u64>) -> Capture {
        let lamp = |lit| format!("minecraft:redstone_lamp[lit={lit}]");
        let mut capture = Capture {
            format_version: FORMAT_VERSION,
            mc_version: "26.2".into(),
            structure: "t".into(),
            detail: Detail::Normal,
            engine: "test".into(),
            origin: [10, 64, 20],
            horizon: 5,
            initial: Frame::default(),
            ticks: Vec::new(),
            signals: Vec::new(),
            carts: Vec::new(),
            items: Vec::new(),
            projectiles: Vec::new(),
            bodies: Vec::new(),
            unrest: Vec::new(),
        };
        capture.initial.blocks.insert("1,1,1".into(), lamp(false));
        capture.ticks.extend(lamp_on_at.map(|tick| TickRecord {
            tick,
            events: vec![TraceEvent {
                phase: "tick_end".into(),
                kind: EventKind::BlockChanged {
                    pos: TracePos::new(1, 1, 1),
                    from: lamp(false),
                    to: lamp(true),
                },
            }],
        }));
        capture
    }

    #[test]
    fn identical_captures_agree() {
        let diff = compare(&capture(Some(2)), &capture(Some(2)));
        assert_eq!(diff.first, None);
        assert_eq!((diff.differing, diff.frames), (0, 6));
    }

    #[test]
    fn a_late_lamp_is_a_timing_slip_with_an_exact_address() {
        let diff = compare(&capture(Some(2)), &capture(Some(4)));
        let (tick, cells) = diff.first.clone().expect("diverges");
        assert_eq!((tick, diff.differing, diff.converges), (3, 2, true));
        assert_eq!(cells[0].at, "1,1,1");
        assert_eq!(cells[0].world, [11, 65, 21]);
        let table = render(&[diff]);
        assert!(table.contains("redstone_lamp[lit=true]"), "{table}");
        assert!(table.contains("0 of 1 plots agree"), "{table}");
    }

    #[test]
    fn spans_cover_exactly_the_frames_that_differ_and_read_back() {
        let diff = compare(&capture(Some(1)), &capture(Some(4)));
        let lines: Vec<String> = diff.spans.iter().map(Span::to_string).collect();
        assert_eq!(
            lines,
            ["2-4 | block | 1,1,1 | redstone_lamp[lit=true] | redstone_lamp[lit=false]"]
        );
        assert_eq!(lines[0].parse(), Ok(diff.spans[0].clone()));
        assert!("2-4 | block | 1,1,1".parse::<Span>().is_err());
    }

    #[test]
    fn positions_round_the_same_wherever_the_plot_stands() {
        assert_eq!(thousandths(0.0625), "0.063");
        assert_eq!(thousandths((195.0 + 0.0625) - 195.0), "0.063");
        assert_eq!(thousandths(-1.25), "-1.250");
        assert_eq!(thousandths(-0.0001), "0.000");
    }

    #[test]
    fn a_truncated_capture_never_passes() {
        let mut short = capture(None);
        short.horizon = 3;
        let diff = compare(&capture(None), &short);
        assert_eq!(diff.first.expect("diverges").0, 4);
        assert_eq!(
            diff.spans[0].to_string(),
            "4-5 | recording | - | recorded | missing"
        );
        assert!(!diff.converges);
    }

    #[test]
    fn a_capture_is_still_a_trace() {
        let text = serde_json::to_string(&capture(Some(2))).expect("serialises");
        let trace =
            mc_tick_trace::Trace::from_json(&text).expect("the repo's trace reader accepts it");
        assert_eq!(trace.ticks.len(), 1);
        assert_eq!(
            serde_json::from_str::<Capture>(&text).expect("round trips"),
            capture(Some(2))
        );
    }

    #[test]
    fn new_entity_channels_and_projectile_actions_record_and_round_trip() {
        use super::super::generate::{generate, Draft};
        use super::super::run::{run_plot, Outcome};
        use super::super::scan::scan_world;
        use crate::eval::Engine;

        let arrow_and_wc = Draft::new(
            "smoke_projectiles",
            "projectiles",
            "Arrow & wind charge smoke test",
            [9, 6, 5],
        )
        .doc("Smoke test for arrow + wind_charge actions and projectiles channel.")
        .row([7, 2, 2], "target")
        .watch_fields(&["blocks", "projectiles"])
        .arrow(1, [1.5, 2.8, 2.5], [1.2, 0.0, 0.0], None)
        .wind_charge(2, [1.5, 3.5, 2.5], [0.8, 0.0, 0.0], Some("breeze_wind_charge"))
        .horizon(12);

        let items_and_bodies = Draft::new(
            "smoke_items_bodies",
            "entities",
            "Items & bodies smoke test",
            [7, 8, 5],
        )
        .doc("Smoke test for items and bodies channels (dropped item, armor stand, falling sand).")
        .row([4, 4, 2], "stone")
        .row([4, 5, 2], "sand")
        .watch_fields(&["blocks", "items", "bodies"])
        .drop_item(1, [2.5, 3.0, 2.5], "iron_ingot", 3)
        .act(r#"{"tick":1,"stand":[1,1,2]}"#)
        .dig(2, [4, 4, 2])
        .horizon(12);

        let world = generate(&[arrow_and_wc, items_and_bodies]).expect("generates");
        let scanned = scan_world(&world).expect("scans");
        assert!(scanned.broken.is_empty(), "{:?}", scanned.broken);
        assert_eq!(scanned.plots.len(), 2);

        let proj_plot = scanned
            .plots
            .iter()
            .find(|p| p.spec.id == "smoke_projectiles")
            .expect("proj plot");
        let Outcome::Pass(proj_cap) = run_plot(proj_plot, Engine::Interpreted, ("26.2", 4903))
        else {
            panic!("smoke_projectiles did not pass");
        };
        let proj_frames = proj_cap.frames();
        assert!(
            proj_frames
                .iter()
                .any(|f| f.projectiles.keys().any(|k| k.starts_with("arrow#"))),
            "expected arrow in projectiles: {:?}",
            proj_cap.projectiles
        );
        assert!(
            proj_frames.iter().any(|f| f
                .projectiles
                .keys()
                .any(|k| k.starts_with("breeze_wind_charge#"))),
            "expected breeze_wind_charge in projectiles: {:?}",
            proj_cap.projectiles
        );
        // JSON round-trip preserves new channels cleanly.
        let json = serde_json::to_string(&proj_cap).expect("serialises");
        let back: Capture = serde_json::from_str(&json).expect("deserialises");
        assert_eq!(compare(&proj_cap, &back).first, None);

        let ent_plot = scanned
            .plots
            .iter()
            .find(|p| p.spec.id == "smoke_items_bodies")
            .expect("entities plot");
        let Outcome::Pass(ent_cap) = run_plot(ent_plot, Engine::Interpreted, ("26.2", 4903)) else {
            panic!("smoke_items_bodies did not pass");
        };
        let ent_frames = ent_cap.frames();
        assert!(
            ent_frames
                .iter()
                .any(|f| f.items.get("iron_ingot#0").is_some_and(|v| v.ends_with("3x minecraft:iron_ingot"))),
            "expected iron_ingot#0 in items: {:?}",
            ent_cap.items
        );
        assert!(
            ent_frames
                .iter()
                .any(|f| f.bodies.contains_key("armor_stand#0")),
            "expected armor_stand#0 in bodies: {:?}",
            ent_cap.bodies
        );
        assert!(
            ent_frames
                .iter()
                .any(|f| f.bodies.contains_key("falling_block#0")),
            "expected falling_block#0 in bodies: {:?}",
            ent_cap.bodies
        );

        // Comparing against a mutated capture surfaces item/body diffs cleanly.
        let mut mutated = ent_cap.clone();
        mutated.items.clear();
        let diff = compare(&ent_cap, &mutated);
        let (_, misses) = diff.first.expect("differs");
        assert!(misses.iter().any(|m| m.field == "item"), "{misses:?}");
    }
}
