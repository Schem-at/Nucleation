//! `slime.*` domain: slimestone and flying machines.
//!
//! The notation, the adhesion graph, the push previews, the flight analysis and the module
//! library are [`mc_lab::slimestone`]. This file only connects them to a workspace: it reads and
//! writes blocks, turns right-clicks into the state changes they make, says in words what a
//! report means, and searches slime and honey swaps with the engine's own previews and flights.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use mc_lab::slimestone::blocks::parse_dir;
use mc_lab::slimestone::modules::{docking_station, payload_extension, MAX_CARGO, MAX_DOCK_DISTANCE};
use mc_lab::slimestone::{
    analyze, dock_solver, preview_all, preview_pull, preview_push, AdhesionPlan, AdhesionReport,
    BlockMap, Cell, FlightConfig, FlightReport, IslandKind, Kick, Material, ModuleKind,
    PistonPreview, Placement, PushFailure, PushPreview, SlimeIr, SlimeLayer, Station, Stroke,
    Verdict, View,
};
use mc_tick::{Dir, StateRegistry, ALL_DIRS, MAX_PUSH_DEPTH};
use nucleation::tick::TickSettleMode;
use serde_json::{json, Map, Value};

use crate::domains::sim::settle_arg;
use crate::domains::{add_p3, check_world, int_arg, parse_p3};
use crate::registry::{OpRegistry, OpSpec};
use crate::session::{LiveSimState, SessionManager};

type P = (i32, i32, i32);

/// Cells one drawing may cover.
const MAX_CELLS: i64 = 100_000;
/// Longest flight one call may simulate.
const MAX_FLIGHT: u64 = 5_000;
/// Longest flight one recording may show.
#[cfg(feature = "render")]
const MAX_FILM: u64 = 2_000;
/// Ticks each candidate trigger gets when none was given.
const PROBE: u64 = 200;
/// How far from the machine a trigger may be.
const REACH: i32 = 256;
/// Entries listed one by one. Totals always cover everything.
const MAX_LISTED: usize = 64;
/// Blocks times pistons one preview may cost, and blocks times ticks one flight may.
const MAX_WORK: usize = 20_000_000;

const NOTATION: &str = "tokens: . air, _ keep, S slime, H honey, G glazed terracotta, # obsidian, \
R redstone block, N note block, C cobblestone, T tnt, L lamp; direction first: >S sticky piston, \
>P piston, >O observer (points at the block it watches), >h piston head, >hs sticky head; \
> < ^ v lie in the page and n s e w u d work in every view; * = extended, powered or lit";

fn cell(p: P) -> Cell {
    [p.0, p.1, p.2]
}

fn step(at: Cell, dir: Dir) -> Cell {
    let (x, y, z) = dir.delta();
    [at[0] + x, at[1] + y, at[2] + z]
}

fn prop<'a>(state: &'a str, key: &str) -> Option<&'a str> {
    LiveSimState::prop(state, key)
}

fn block_name(state: &str) -> &str {
    short(state).split('[').next().unwrap_or(state)
}

fn facing_of(state: &str) -> Option<Dir> {
    parse_dir(prop(state, "facing")?)
}

fn short(state: &str) -> &str {
    state.strip_prefix("minecraft:").unwrap_or(state)
}

fn with_prop(state: &str, key: &str, value: &str) -> Result<String, String> {
    let (name, props) = state.split_once('[').unwrap_or((state, ""));
    let kept = props.trim_end_matches(']').split(',').filter(|p| !p.is_empty() && p.split('=').next() != Some(key));
    let props: Vec<String> = kept.map(String::from).chain([format!("{key}={value}")]).collect();
    full_state(&format!("{name}[{}]", props.join(",")))
}

/// A complete, known block state. Properties left out take the block's defaults, so what is
/// written is what a later read returns.
pub(super) fn full_state(raw: &str) -> Result<String, String> {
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

// ---------------------------------------------------------------- reading the workspace

type Area = Option<(P, P)>;

fn region(args: &Value) -> Result<Area, String> {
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

fn within(p: P, area: Area) -> bool {
    area.is_none_or(|(a, b)| {
        p.0 >= a.0 && p.1 >= a.1 && p.2 >= a.2 && p.0 <= b.0 && p.1 <= b.1 && p.2 <= b.2
    })
}

fn grown(area: (P, P), by: i32) -> (P, P) {
    let (a, b) = area;
    (
        (a.0.saturating_sub(by), a.1.saturating_sub(by), a.2.saturating_sub(by)),
        (b.0.saturating_add(by), b.1.saturating_add(by), b.2.saturating_add(by)),
    )
}

/// The workspace's blocks, or the live simulation's, as mc-lab reads them.
fn blocks_of(sessions: &SessionManager, ws: &str, live: bool, area: Area) -> Result<BlockMap, String> {
    let cells = sessions.with_ws(ws, |w| {
        if !live {
            return Ok(w.snapshot_cells());
        }
        let s = w.sim.as_ref().ok_or("simulation not loaded; call `sim.load` first")?;
        Ok(s.snapshot_cells())
    })?;
    // Imported states may leave properties out, and two spellings are two blocks to a push.
    let mut spelled: HashMap<String, String> = HashMap::new();
    let mut map = BlockMap::new();
    for (p, state) in cells.into_iter().filter(|(p, _)| within(*p, area)) {
        let full = spelled
            .entry(state)
            .or_insert_with_key(|s| full_state(s).unwrap_or_else(|_| s.clone()));
        map.set(cell(p), full);
    }
    Ok(map)
}

/// A machine to analyse: `min` and `max` around it, or the whole workspace.
fn machine(sessions: &SessionManager, ws: &str, args: &Value) -> Result<BlockMap, String> {
    let map = blocks_of(sessions, ws, false, region(args)?)?;
    if map.is_empty() {
        return Err("there are no blocks here; author a machine with slime.from_layers or slime.place_module".into());
    }
    Ok(map)
}

/// Previewing every piston of a whole world `times` over has to be narrowed first.
fn affordable(map: &BlockMap, times: usize) -> Result<(), String> {
    let pistons = map.pistons().count();
    if pistons.saturating_mul(map.len()).saturating_mul(times) > MAX_WORK {
        return Err(format!(
            "{pistons} pistons among {} blocks are too many for one call; pass `min` and `max` around the machine",
            map.len()
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------- saying what a preview means

fn cause(reason: PushFailure) -> &'static str {
    match reason {
        PushFailure::PushLimitExceeded => "push_limit",
        PushFailure::ImmovableBlock | PushFailure::ExtendedPiston => "immovable_anchor",
        PushFailure::SelfBlocked => "self_blocked",
        PushFailure::BlockInMotion => "observer_order",
    }
}

fn explain(reason: PushFailure, load: usize, block: &str, at: Cell) -> String {
    let block = short(block);
    match reason {
        PushFailure::PushLimitExceeded => format!(
            "the structure has {load} blocks, {} over the limit of {MAX_PUSH_DEPTH}; {block} at {at:?} is the first one too many",
            load.saturating_sub(MAX_PUSH_DEPTH)
        ),
        PushFailure::ImmovableBlock => format!("{block} at {at:?} is in the way and no piston can move it"),
        PushFailure::ExtendedPiston => format!("{block} at {at:?} is in the way and belongs to an extended piston"),
        PushFailure::SelfBlocked => format!("the structure reaches round to the piston at {at:?} that moves it"),
        PushFailure::BlockInMotion => format!("the block at {at:?} is still being moved by another piston"),
    }
}

/// The canonical preview, less what the caller already knows, plus the refusal in words.
fn stroke_json(p: &PushPreview, joint: Option<&Joint>, cells: bool) -> Value {
    let mut v = json!(p);
    let fields = v.as_object_mut().expect("a preview is an object");
    for key in ["piston", "stroke", "limit"] {
        fields.remove(key);
    }
    if !cells {
        fields.remove("pushed");
    }
    fields.retain(|_, v| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()));
    if let Some(b) = &p.blocker {
        v["blocker"]["cause"] = json!(joint.map_or(cause(b.reason), |_| "cross_adhesion"));
        v["blocker"]["explain"] = json!(explain(b.reason, p.load, &b.block, b.pos));
        if let Some(j) = joint {
            v["blocker"]["fix"] = json!(j.fix());
        }
    }
    v
}

fn piston_json(map: &BlockMap, p: &PistonPreview, cells: bool) -> Value {
    let mut out = json!({ "pos": p.pos, "facing": p.facing, "sticky": p.sticky, "extended": p.extended });
    for (key, stroke) in [("push", &p.push), ("pull", &p.pull)] {
        if let Some(s) = stroke {
            let joint = if s.possible { None } else { joint(map, p.pos, s.stroke) };
            out[key] = stroke_json(s, joint.as_ref(), cells);
        }
    }
    out
}

fn refused(p: &PistonPreview) -> Option<&PushPreview> {
    [&p.push, &p.pull].into_iter().flatten().find(|s| !s.possible)
}

/// `>S [2,0,1] push 2/12, pull 5/12`, with the arrow of a top view.
fn piston_line(p: &PistonPreview) -> String {
    let mut line = format!("{}{} {:?}", arrow(&p.facing), if p.sticky { "S" } else { "P" }, p.pos);
    if p.extended {
        line += " extended";
    }
    for (name, stroke) in [("push", &p.push), ("pull", &p.pull)] {
        let Some(s) = stroke else { continue };
        line += &format!(" {name} {}/{MAX_PUSH_DEPTH}", s.load);
        if let Some(b) = &s.blocker {
            line += &format!(" BLOCKED {} at {:?}", cause(b.reason), b.pos);
        }
    }
    line
}

fn arrow(facing: &str) -> char {
    match facing {
        "east" => '>',
        "west" => '<',
        "north" => '^',
        "south" => 'v',
        "up" => 'u',
        _ => 'd',
    }
}

// ---------------------------------------------------------------- slime and honey swaps

/// Sticky blocks of one kind, and the other kind they could be.
#[derive(Clone, Debug)]
struct Joint {
    cells: Vec<Cell>,
    from: IslandKind,
}

impl Joint {
    fn to(&self) -> Material {
        match self.from {
            IslandKind::Slime => Material::Honey,
            IslandKind::Honey => Material::Slime,
        }
    }

    fn applied(&self, map: &BlockMap) -> BlockMap {
        let mut out = map.clone();
        for &at in &self.cells {
            out.set(at, self.to().block());
        }
        out
    }

    fn fix(&self) -> String {
        format!(
            "two lanes with their own pistons stick together; make {:?} {}",
            &self.cells[..self.cells.len().min(MAX_LISTED)],
            short(self.to().block())
        )
    }
}

/// The parts an island falls into when it is cut along any one plane between two blocks.
fn pieces(core: &[Cell]) -> BTreeSet<Vec<Cell>> {
    let mut out = BTreeSet::new();
    for axis in 0..3 {
        let planes: BTreeSet<i32> = core.iter().map(|p| p[axis]).collect();
        for &plane in planes.iter().skip(1) {
            for above in [false, true] {
                let mut left: BTreeSet<Cell> =
                    core.iter().copied().filter(|p| (p[axis] >= plane) == above).collect();
                while let Some(first) = left.pop_first() {
                    let mut piece = vec![first];
                    let mut i = 0;
                    while i < piece.len() {
                        for dir in ALL_DIRS {
                            let next = step(piece[i], dir);
                            if left.remove(&next) {
                                piece.push(next);
                            }
                        }
                        i += 1;
                    }
                    piece.sort_unstable();
                    out.insert(piece);
                }
            }
        }
    }
    out
}

/// Every second layer of an island: what alternates a whole row of lanes in one swap.
fn stripes(core: &[Cell]) -> BTreeSet<Vec<Cell>> {
    let every = |axis: usize, odd: i32| core.iter().copied().filter(|p| p[axis].rem_euclid(2) == odd).collect();
    (0..3)
        .flat_map(|axis| [every(axis, 0), every(axis, 1)])
        .filter(|layers: &Vec<Cell>| !layers.is_empty() && layers.len() < core.len())
        .collect()
}

/// Larger islands are not searched for a joint: a cut is tried with a push for every plane.
const MAX_ISLAND: usize = 256;

/// Whether the stroke is refused only because a lane with a piston of its own is stuck to this
/// one. A passive lump of slime is cargo, not a second lane.
fn joint(map: &BlockMap, piston: Cell, stroke: Stroke) -> Option<Joint> {
    affordable(map, MAX_LISTED).ok()?;
    let report = AdhesionReport::of(map).ok()?;
    let front = |at: Cell, dir: Dir| [step(at, dir), step(step(at, dir), dir)];
    let (at, dir, _) = map.pistons().find(|p| p.0 == piston)?;
    let own = front(at, dir);
    let link = report.clusters.iter().flat_map(|c| &c.pistons).find(|l| l.pos == piston)?;
    // Refused in flight but not where it was built: something out there stopped it.
    refused(&link.strokes).filter(|s| s.stroke == stroke)?;
    let mut tries = 0;
    for island in link.drives.iter().map(|&i| &report.islands[i]).filter(|i| i.core.len() <= MAX_ISLAND) {
        for cells in pieces(&island.core).into_iter().chain(stripes(&island.core)) {
            let has = |p: &Cell| cells.contains(p);
            let driven = map.pistons().any(|(p, d, _)| p != piston && has(&step(p, d)));
            if has(&own[0]) || (stroke == Stroke::Pull && has(&own[1])) || !driven {
                continue;
            }
            tries += 1;
            if tries > MAX_LISTED {
                return None;
            }
            let swap = Joint { cells, from: island.kind };
            let changed = swap.applied(map);
            let free = match stroke {
                Stroke::Push => preview_push(&changed, piston).is_ok_and(|p| p.possible),
                Stroke::Pull => preview_pull(&changed, piston).is_ok_and(|p| p.is_some_and(|p| p.possible)),
            };
            if free {
                return Some(swap);
            }
        }
    }
    None
}

/// What a build asks of its pistons, lower is better: strokes over the limit, the heaviest
/// stroke, and all of them together.
fn strain(map: &BlockMap) -> Result<(usize, usize, usize), String> {
    let strokes: Vec<PushPreview> = preview_all(map)
        .map_err(|e| e.to_string())?
        .into_iter()
        .flat_map(|p| [p.push, p.pull])
        .flatten()
        .collect();
    Ok((
        strokes.iter().filter(|s| s.load > MAX_PUSH_DEPTH).count(),
        strokes.iter().map(|s| s.load).max().unwrap_or(0),
        strokes.iter().map(|s| s.load).sum(),
    ))
}

/// Swaps found one after another, each the best that is left.
const MAX_SWAPS: usize = 12;
/// Swaps previewed, and swaps flown, before a round gives up.
const MAX_TRIES: usize = 400;
const MAX_FLOWN: usize = 6;

fn optimize_adhesion(sessions: &SessionManager, ws: &str, args: &Value) -> Result<Value, String> {
    let start = machine(sessions, ws, args)?;
    affordable(&start, 100)?;
    if start.pistons().next().is_none() {
        return Err("there is no piston here to take load off".into());
    }
    let first = trial(&start, args)?;
    let (triggers, ticks, placement) = (first.triggers.clone(), first.ticks, first.placement);
    // Not worse means the same verdict or better, and still as far or as fast. A machine that
    // does not work may fail in other ways until enough lanes are parted.
    let worth = |r: &FlightReport| {
        if matches!(r.verdict, Verdict::Stalled | Verdict::SplitOrSheared) {
            return (0, 0);
        }
        let pace = if r.verdict == Verdict::Flying { r.velocity } else { f64::from(reach(r.displacement)) };
        (rank(r.verdict), (pace * 1000.0) as i64)
    };
    let (mut map, mut report, mut load) = (start.clone(), first.report.clone(), strain(&start)?);
    let mut changes = Vec::new();
    let (mut previewed, mut flown) = (0, 0);
    while changes.len() < MAX_SWAPS {
        let mut found = Vec::new();
        let islands = AdhesionReport::of(&map).map_err(|e| e.to_string())?.islands;
        for island in islands.iter().filter(|i| i.core.len() <= MAX_ISLAND) {
            for cells in stripes(&island.core).into_iter().chain(pieces(&island.core)) {
                if previewed >= MAX_TRIES {
                    break;
                }
                previewed += 1;
                let swap = Joint { cells, from: island.kind };
                let changed = swap.applied(&map);
                let after = strain(&changed)?;
                if after < load {
                    found.push((after, swap.cells.len(), swap, changed));
                }
            }
        }
        found.sort_by_key(|(after, size, ..)| (*after, *size));
        // Honey does not conduct, and a cut may drop a passenger, so a lighter build has to fly.
        let mut better = None;
        for (after, _, swap, changed) in found.into_iter().take(MAX_FLOWN) {
            flown += 1;
            let Ok(r) = fly(&changed, &triggers, ticks, placement) else { continue };
            if worth(&r) > worth(&report) || (better.is_none() && worth(&r) == worth(&report)) {
                let works = worth(&r) > (0, 0);
                better = Some((after, swap, changed, r));
                if works {
                    break;
                }
            }
        }
        let Some((after, swap, changed, r)) = better else { break };
        (load, map, report) = (after, changed, r);
        changes.push(json!({
            "from": if swap.from == IslandKind::Slime { "slime_block" } else { "honey_block" },
            "to": short(swap.to().block()),
            "cells": swap.cells
        }));
    }
    // Swaps one at a time do not part a hull whose segments run both ways, and a piston that has
    // to wait for the segment ahead looks overloaded where it stands. mc-lab's solver colours the
    // whole build at once and lets every piston wait for its turn.
    let mut solved = None;
    if load.0 > 0 {
        if let Some(plan) = colouring(&start) {
            flown += 1;
            let r = fly(&plan.blocks, &triggers, ticks, placement)?;
            if worth(&r) >= worth(&report) {
                changes = recoloured(&start, &plan);
                (map, report) = (plan.blocks.clone(), r);
                solved = Some(plan);
            }
        }
    }
    let facts = |map: &BlockMap, r: &FlightReport, plan: Option<&AdhesionPlan>| -> Result<Value, String> {
        let (mut over, mut heaviest, mut total) = strain(map)?;
        if let Some(plan) = plan {
            (over, heaviest) = (0, plan.load_after);
            total = plan.strokes.iter().map(|s| s.push + s.pull).sum();
        }
        Ok(json!({
            "max_load": heaviest,
            "headroom": MAX_PUSH_DEPTH as i64 - heaviest as i64,
            "over_limit": over,
            "total_load": total,
            "verdict": verdict_name(r.verdict),
            "flight": summary(r)
        }))
    };
    let (before, after) = (facts(&start, &first.report, None)?, facts(&map, &report, solved.as_ref())?);
    let held = AdhesionReport::of(&map).map_err(|e| e.to_string())?.contested;
    let mut out = json!({
        "summary": if changes.is_empty() {
            format!("no slime and honey swap takes load off this machine without hurting its flight; heaviest stroke {}/{MAX_PUSH_DEPTH}", before["max_load"])
        } else {
            format!("{} swap(s): heaviest stroke {} -> {} of {MAX_PUSH_DEPTH}, {}", changes.len(), before["max_load"], after["max_load"], summary(&report))
        },
        "before": before,
        "after": after,
        "changes": changes,
        "trigger": triggers[0].json(),
        "tried": { "previews": previewed, "flights": flown }
    });
    if triggers.len() > 1 {
        out["then"] = triggers[1..].iter().map(Trigger::json).collect();
    }
    if !changes.is_empty() {
        out["ir"] = json!(SlimeIr::from_blocks_shortest(&map).to_text());
    }
    if let Some(plan) = &solved {
        out["waiting"] = plan.strokes.iter().filter(|s| s.waits).map(|s| json!(s.piston)).collect();
    }
    if !held.is_empty() {
        out["held_by_two"] = held
            .iter()
            .take(16)
            .map(|c| json!(format!("{} {:?}", block_name(map.get(c.pos).unwrap_or("?")), c.pos)))
            .collect();
    }
    Ok(out)
}

/// mc-lab's colouring of the whole build, if it needs one and there is one.
fn colouring(map: &BlockMap) -> Option<AdhesionPlan> {
    let plan = mc_lab::slimestone::optimize_adhesion(map).ok()?;
    (!plan.recolored.is_empty()).then_some(plan)
}

/// The cells a plan changed, as one swap each way.
fn recoloured(start: &BlockMap, plan: &AdhesionPlan) -> Vec<Value> {
    let glue = |at: Cell| if plan.blocks.get(at).map(block_name) == Some("honey_block") { IslandKind::Slime } else { IslandKind::Honey };
    [IslandKind::Slime, IslandKind::Honey]
        .into_iter()
        .filter_map(|from| {
            let cells: Vec<Cell> = plan.recolored.iter().copied().filter(|&at| glue(at) == from).collect();
            let first = *cells.first()?;
            Some(json!({ "from": block_name(start.get(first)?), "to": block_name(plan.blocks.get(first)?), "cells": cells }))
        })
        .collect()
}

// ---------------------------------------------------------------- docks

const OBSIDIAN: &str = "minecraft:obsidian";
/// Ticks the ship lies at the far dock before it is called back.
const TURNAROUND: u64 = 20;

/// The solver flies every way to set off every lane. Refuse what would take minutes.
fn solvable(map: &BlockMap, distance: u32) -> Result<(), String> {
    affordable(map, 100)?;
    let report = AdhesionReport::of(map).map_err(|e| e.to_string())?;
    let flights: usize = report
        .clusters
        .iter()
        .map(|c| {
            let watching = |at: &&Cell| map.get(**at).map(block_name) == Some("observer");
            let devices = c.pistons.len() + c.blocks.iter().filter(watching).count();
            devices.saturating_mul(devices).saturating_mul(15 * 112).saturating_mul(c.blocks.len())
        })
        .fold(0, usize::saturating_add);
    let trip = map.len().saturating_mul(distance as usize * 72 + 100);
    if flights > 10 * MAX_WORK || trip > MAX_WORK {
        return Err(format!(
            "finding docks for {} blocks over {distance} blocks of travel is too much for one call; pass `min` and `max` around the machine, or a shorter distance",
            map.len()
        ));
    }
    Ok(())
}

/// Kicks as triggers for test_flight, in order. A block that is put in a watched cell stays there
/// until `cleared`, if it is.
fn departure(station: &Station, on: u64, cleared: Option<u64>) -> Vec<Trigger> {
    let mut out = Vec::new();
    for k in station.depart(on) {
        let pos: P = k.pos.into();
        if k.off.is_some() {
            out.push(Trigger { tick: k.on, ..Trigger::new("pulse", pos) });
            continue;
        }
        let set = |state: &str, tick| Trigger { state: Some(state.into()), tick, ..Trigger::new("set", pos) };
        out.push(set(&k.block, k.on));
        out.extend(cleared.map(|tick| set("minecraft:air", tick)));
    }
    out.sort_by_key(|t| t.tick);
    out
}

/// Arguments for test_flight and render_flight.
fn flight_args(triggers: &[Trigger], ticks: u64) -> Value {
    let mut out = json!({ "trigger": triggers[0].json(), "ticks": ticks });
    if triggers.len() > 1 {
        out["then"] = triggers[1..].iter().map(Trigger::json).collect();
    }
    out
}

fn solve_docks(sessions: &SessionManager, ws: &str, args: &Value) -> Result<Value, String> {
    let name = args["direction"].as_str().unwrap_or("east");
    let dir = parse_dir(name).ok_or_else(|| format!("unknown direction {name:?}"))?;
    let distance = int_arg(args, "distance")?
        .map_or(Some(8), |d| u32::try_from(d).ok())
        .filter(|d| (1..=MAX_DOCK_DISTANCE).contains(d))
        .ok_or_else(|| format!("`distance` must be 1..{MAX_DOCK_DISTANCE}"))?;
    let map = machine(sessions, ws, args)?;
    solvable(&map, distance)?;
    let plan = dock_solver(&map, dir, distance).map_err(|e| e.to_string())?;

    // `min` and `max` leave the rest of the world out, and it may stand where a dock has to. A
    // stop that is there already is the dock from last time.
    let world = blocks_of(sessions, ws, false, None)?;
    let stations = [&plan.home, &plan.away];
    let stops = stations.iter().flat_map(|s| &s.stops).filter(|at| world.get(**at) != Some(OBSIDIAN));
    let triggers = stations.iter().flat_map(|s| &s.triggers).map(|t| &t.pos);
    let taken: Vec<String> = stops
        .chain(triggers)
        .filter_map(|at| Some(format!("{} at {at:?}", short(world.get(*at)?))))
        .take(4)
        .collect();
    if !taken.is_empty() {
        return Err(format!("the docks need cells that are taken: {}", taken.join(", ")));
    }
    let blocks: Vec<Value> = stations
        .iter()
        .flat_map(|s| &s.stops)
        .map(|at| json!({ "pos": at, "state": OBSIDIAN }))
        .collect();
    let recall = 1 + plan.ticks_out + TURNAROUND;
    let out = departure(&plan.home, 1, None);
    // What launched it is cleared while it is away, so that on its return the stops stop it.
    let mut both = departure(&plan.home, 1, Some(recall - TURNAROUND / 2));
    both.extend(departure(&plan.away, recall, None));
    both.sort_by_key(|t| t.tick);
    let trip = &plan.round_trip;
    let heaviest = trip.pistons.iter().map(|p| p.max_push.max(p.max_pull)).max().unwrap_or(0);
    let mut result = json!({
        "summary": format!(
            "{distance} blocks {}, {} obsidian at home and {} at the far end; {} gt out, and home again whole; heaviest stroke {heaviest}/{MAX_PUSH_DEPTH}",
            plan.direction, plan.home.stops.len(), plan.away.stops.len(), plan.ticks_out
        ),
        "direction": plan.direction,
        "distance": distance,
        "ticks_out": plan.ticks_out,
        "max_load": heaviest,
        "blocks": blocks,
        "home": plan.home,
        "away": plan.away,
        "out": flight_args(&out, plan.ticks_out + TURNAROUND)
    });
    let ticks = recall + plan.ticks_out + 2 * TURNAROUND;
    if ticks <= MAX_FLIGHT && both.len() <= 65 {
        result["round_trip"] = flight_args(&both, ticks);
    }
    Ok(result)
}

// ---------------------------------------------------------------- inspect

fn view_arg(args: &Value) -> Result<View, String> {
    if !args["axis"].is_null() {
        return Err("`axis` is now `view`: top for y, front for z, side for x".into());
    }
    match args["view"].as_str().unwrap_or("top") {
        "top" => Ok(View::Top),
        "front" => Ok(View::Front),
        "side" => Ok(View::Side),
        other => Err(format!("`view` must be top, front or side, got {other:?}")),
    }
}

fn volume(lo: Cell, hi: Cell) -> i64 {
    (0..3).fold(1i64, |v, i| v.saturating_mul(i64::from(hi[i]) - i64::from(lo[i]) + 1))
}

fn inspect(sessions: &SessionManager, ws: &str, args: &Value) -> Result<Value, String> {
    let view = view_arg(args)?;
    let live = args["live"].as_bool().unwrap_or(false);
    let area = region(args)?;
    let map = blocks_of(sessions, ws, live, area)?;
    let Some((lo, hi)) = map.bounds() else {
        return Ok(json!({ "blocks": 0, "layers": [], "legend": {}, "summary": "no blocks here" }));
    };
    if volume(lo, hi) > MAX_CELLS {
        return Err(format!(
            "{lo:?} to {hi:?} is over {MAX_CELLS} cells; pass `min` and `max` around the machine"
        ));
    }
    let ir = SlimeIr::from_blocks_in(&map, view);
    let mut out = json!({
        "blocks": map.len(),
        "view": ir.view,
        "origin": ir.origin,
        "size": ir.size,
        "legend": ir.legend,
        "layers": ir.layers,
        "text": ir.to_text()
    });
    // The drawing does not need the engine, so a build it cannot weigh only costs the analysis.
    match analysis(sessions, ws, live, area, map) {
        Ok(more) => out.as_object_mut().unwrap().extend(more),
        Err(e) => out["analysis_unavailable"] = json!(e),
    }
    Ok(out)
}

fn analysis(sessions: &SessionManager, ws: &str, live: bool, area: Area, map: BlockMap) -> Result<Map<String, Value>, String> {
    let blocks = map.len();
    // A push reaches past the edge of the picture.
    let map = match area {
        Some(a) => blocks_of(sessions, ws, live, Some(grown(a, 2 * MAX_PUSH_DEPTH as i32)))?,
        None => map,
    };
    affordable(&map, 1)?;
    let report = AdhesionReport::of(&map).map_err(|e| e.to_string())?;
    let seen = |p: &Cell| within((*p).into(), area);
    let pistons: Vec<&PistonPreview> = report
        .clusters
        .iter()
        .flat_map(|c| &c.pistons)
        .map(|l| &l.strokes)
        .filter(|p| seen(&p.pos))
        .collect();
    let islands: Vec<String> = report
        .islands
        .iter()
        .filter(|i| i.core.iter().any(seen))
        .map(|i| {
            let kind = if i.kind == IslandKind::Slime { "slime" } else { "honey" };
            format!("#{} {kind} x{} holds {} from {:?}", i.id, i.core.len(), i.passengers.len(), i.core[0])
        })
        .collect();
    let shared: Vec<String> = report
        .contested
        .iter()
        .filter(|c| seen(&c.pos))
        .map(|c| {
            let ids: Vec<String> = c.islands.iter().map(|i| format!("#{i}")).collect();
            format!("{} {:?} {}", block_name(map.get(c.pos).unwrap_or("?")), c.pos, ids.join("+"))
        })
        .collect();
    let blocked = pistons.iter().filter(|p| refused(p).is_some()).count();
    let mut out = Map::new();
    out.insert("summary".into(), json!(format!(
        "{blocks} blocks, {} pistons ({blocked} blocked), {} adhesion islands",
        pistons.len(),
        islands.len()
    )));
    out.insert("pistons".into(), pistons.iter().take(MAX_LISTED).map(|p| json!(piston_line(p))).collect());
    out.insert("islands".into(), islands.into_iter().take(MAX_LISTED).collect());
    if !shared.is_empty() {
        out.insert("shared_total".into(), json!(shared.len()));
        out.insert("shared_blocks".into(), shared.into_iter().take(16).collect());
    }
    Ok(out)
}

fn push_preview(sessions: &SessionManager, ws: &str, args: &Value) -> Result<Value, String> {
    let live = args["live"].as_bool().unwrap_or(false);
    let map = blocks_of(sessions, ws, live, region(args)?)?;
    let one = match &args["pos"] {
        Value::Null => None,
        v => Some(cell(parse_p3(v, "pos")?)),
    };
    let pistons = match one {
        None => {
            affordable(&map, 1)?;
            preview_all(&map).map_err(|e| e.to_string())?
        }
        Some(at) if map.pistons().any(|p| p.0 == at) => previews(&map, &HashSet::from([at]))?,
        Some(at) => {
            let near: Vec<Cell> = map.pistons().take(8).map(|p| p.0).collect();
            return Err(format!(
                "no piston at {at:?}, that is {}; pistons are at {near:?}",
                short(map.get(at).unwrap_or("air"))
            ));
        }
    };
    let blocked = pistons.iter().filter(|p| refused(p).is_some()).count();
    let heaviest = pistons.iter().flat_map(|p| [&p.push, &p.pull]).flatten().map(|s| s.load).max().unwrap_or(0);
    let listed: Vec<Value> =
        pistons.iter().take(MAX_LISTED).map(|p| piston_json(&map, p, one.is_some())).collect();
    Ok(json!({
        "summary": match &pistons[..] {
            [p] => piston_line(p),
            _ => format!("{} pistons, {blocked} blocked, heaviest stroke {heaviest}/{MAX_PUSH_DEPTH}", pistons.len()),
        },
        "limit": MAX_PUSH_DEPTH,
        "total": pistons.len(),
        "blocked": blocked,
        "max_load": heaviest,
        "pistons": listed
    }))
}

// ---------------------------------------------------------------- from_layers

/// One entry of `layers`: rows, or what `slime.inspect` returns.
fn layer(v: &Value, index: usize, base: i32) -> Result<SlimeLayer, String> {
    let rows = |v: &Value| -> Result<Vec<String>, String> {
        match v {
            Value::String(s) if s.trim().is_empty() => Ok(Vec::new()),
            Value::String(s) => Ok(s.split(['\n', '/']).map(ToOwned::to_owned).collect()),
            Value::Array(rows) => rows
                .iter()
                .map(|r| r.as_str().map(ToOwned::to_owned).ok_or_else(|| format!("layer {index}: every row must be a string")))
                .collect(),
            _ => Err(format!("layer {index} must be a string, an array of row strings, or {{from,to,rows}}")),
        }
    };
    if v.is_object() {
        let from = int_arg(v, "from")?.ok_or_else(|| format!("layer {index} needs `from`"))?;
        return Ok(SlimeLayer { from, to: int_arg(v, "to")?.unwrap_or(from), rows: rows(&v["rows"])? });
    }
    let at = base.checked_add(index as i32).ok_or("layers run past the edge of the world")?;
    Ok(SlimeLayer { from: at, to: at, rows: rows(v)? })
}

fn drawing(view: View, origin: Cell, legend: BTreeMap<String, String>, layers: Vec<SlimeLayer>) -> SlimeIr {
    SlimeIr { format: "slime/1".into(), view, origin, size: [0; 3], legend, layers, summary: Default::default() }
}

/// What a drawing writes: every block in it, air included, but for the cells it keeps.
struct Drawn {
    blocks: BlockMap,
    covered: Vec<Cell>,
    kept: usize,
}

fn read_layers(args: &Value) -> Result<Drawn, String> {
    let view = view_arg(args)?;
    let origin = match &args["origin"] {
        Value::Null => (0, 0, 0),
        v => parse_p3(v, "origin")?,
    };
    check_world(origin)?;
    let mut errors = Vec::new();
    let mut legend = BTreeMap::new();
    let known = |legend: &BTreeMap<String, String>, token: &str| {
        let one = SlimeLayer { from: 0, to: 0, rows: vec![token.into()] };
        drawing(view, [0; 3], legend.clone(), vec![one]).to_blocks().is_ok()
    };
    for (token, state) in args["legend"].as_object().into_iter().flatten() {
        if token.is_empty() || token == "_" || token.contains(char::is_whitespace) || known(&BTreeMap::new(), token) {
            errors.push(format!("legend: {token:?} cannot be a token of your own"));
            continue;
        }
        match state.as_str().ok_or_else(|| "expected a block state string".to_string()).and_then(full_state) {
            Ok(s) => {
                legend.insert(token.clone(), s);
            }
            Err(e) => errors.push(format!("legend {token:?}: {e}")),
        }
    }
    let base = match view {
        View::Top => origin.1,
        View::Front => origin.2,
        View::Side => origin.0,
    };
    let layers = args["layers"].as_array().ok_or("give `layers`, one entry per layer, or `ir`")?;
    let layers = layers.iter().enumerate().map(|(i, v)| layer(v, i, base)).collect::<Result<Vec<_>, _>>()?;
    let (mut cells, mut good) = (0i64, HashSet::from(["_".to_string()]));
    for (l, layer) in layers.iter().enumerate() {
        let deep = i64::from(layer.to) - i64::from(layer.from) + 1;
        for (r, row) in layer.rows.iter().enumerate() {
            for (c, token) in row.split_whitespace().enumerate() {
                cells = cells.saturating_add(deep.max(1));
                if cells > MAX_CELLS {
                    return Err(format!("one call may write at most {MAX_CELLS} cells"));
                }
                if good.contains(token) {
                    continue;
                }
                if known(&legend, token) {
                    good.insert(token.into());
                } else if errors.len() < 8 {
                    errors.push(format!("layer {l} row {r} column {c}: unknown token {token:?}"));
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
    // Read the same page three times: the blocks, the cells it covers and the cells it keeps.
    let read = |token: &dyn Fn(&str) -> String| {
        let page = layers
            .iter()
            .map(|l| SlimeLayer {
                rows: l.rows.iter().map(|r| r.split_whitespace().map(token).collect::<Vec<_>>().join(" ")).collect(),
                ..*l
            })
            .collect();
        drawing(view, cell(origin), legend.clone(), page).to_blocks().map_err(|e| format!("{e}. Nothing was placed"))
    };
    let blocks = read(&|t| if t == "_" { "." } else { t }.into())?;
    let covered = read(&|t| if t == "_" { "." } else { "S" }.into())?;
    let kept = read(&|t| if t == "_" { "S" } else { "." }.into())?;
    Ok(Drawn { blocks, covered: covered.iter().map(|(p, _)| p).collect(), kept: kept.len() })
}

/// The text form. It replaces everything in the box around its blocks, as it shows air there.
fn read_ir(text: &str) -> Result<Drawn, String> {
    let ir = SlimeIr::parse(text).map_err(|e| format!("{e}. Nothing was placed. {NOTATION}"))?;
    let mut blocks = BlockMap::new();
    for (at, state) in ir.to_blocks().map_err(|e| e.to_string())?.iter() {
        blocks.set(at, &full_state(state)?);
    }
    let Some((lo, hi)) = blocks.bounds() else {
        return Err("`ir` holds no blocks".into());
    };
    if volume(lo, hi) > MAX_CELLS {
        return Err(format!("one call may write at most {MAX_CELLS} cells"));
    }
    let covered = (lo[0]..=hi[0])
        .flat_map(|x| (lo[1]..=hi[1]).flat_map(move |y| (lo[2]..=hi[2]).map(move |z| [x, y, z])))
        .collect();
    Ok(Drawn { blocks, covered, kept: 0 })
}

fn from_layers(sessions: &SessionManager, ws: &str, args: &Value) -> Result<Value, String> {
    let drawn = match args["ir"].as_str() {
        Some(_) if ["layers", "origin", "legend", "view"].iter().any(|k| !args[k].is_null()) => {
            return Err("`ir` carries its own view, @origin, legend and layers; pass it alone".into())
        }
        Some(text) => read_ir(text)?,
        None => read_layers(args)?,
    };
    if drawn.covered.is_empty() {
        return Err("the drawing holds no cells".into());
    }
    let written: HashSet<Cell> = drawn.covered.iter().copied().collect();
    sessions.with_ws_mut(ws, |w| {
        if args["clear"].as_bool().unwrap_or(false) {
            for p in w.snapshot_cells().into_keys().filter(|p| !written.contains(&cell(*p))) {
                w.put(p, "minecraft:air")?;
            }
        }
        for &at in &drawn.covered {
            w.put(at.into(), drawn.blocks.get(at).unwrap_or("minecraft:air"))?;
        }
        Ok(())
    })?;
    let strict = args["require_movable"].as_bool().unwrap_or(false);
    let mut out = json!({
        "placed": drawn.blocks.len(),
        "air": drawn.covered.len() - drawn.blocks.len(),
        "kept": drawn.kept
    });
    match neighbourhood(sessions, ws, &written).and_then(|map| check(&map, &written)) {
        Ok((pistons, blocked)) => {
            if strict && !blocked.is_empty() {
                return Err(format!("blocked pistons, nothing was placed: {}", said(&blocked)));
            }
            out["pistons"] = json!(pistons);
            out["blocked"] = json!(blocked.len());
        }
        Err(e) if strict => return Err(format!("cannot check the pistons, nothing was placed: {e}")),
        Err(e) => out["analysis_unavailable"] = json!(e),
    }
    Ok(out)
}

/// The blocks a stroke among `cells` can reach.
fn neighbourhood(sessions: &SessionManager, ws: &str, cells: &HashSet<Cell>) -> Result<BlockMap, String> {
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    for at in cells {
        for i in 0..3 {
            lo[i] = lo[i].min(at[i]);
            hi[i] = hi[i].max(at[i]);
        }
    }
    blocks_of(sessions, ws, false, Some(grown((lo.into(), hi.into()), 2 * MAX_PUSH_DEPTH as i32)))
}

/// Previews of the pistons among `cells`. A few are done one by one, however many stand around.
fn previews(map: &BlockMap, cells: &HashSet<Cell>) -> Result<Vec<PistonPreview>, String> {
    let wanted: Vec<_> = map.pistons().filter(|p| cells.contains(&p.0)).collect();
    if wanted.len() > 16 {
        affordable(map, 1)?;
        let all = preview_all(map).map_err(|e| e.to_string())?;
        return Ok(all.into_iter().filter(|p| cells.contains(&p.pos)).collect());
    }
    let one = |(pos, dir, sticky): (Cell, Dir, bool)| {
        let extended = map.get(pos).and_then(|s| prop(s, "extended")) == Some("true");
        let push = if extended { None } else { Some(preview_push(map, pos).map_err(|e| e.to_string())?) };
        let pull = preview_pull(map, pos).map_err(|e| e.to_string())?;
        Ok(PistonPreview { pos, facing: dir.name().into(), sticky, extended, push, pull })
    };
    wanted.into_iter().map(one).collect()
}

/// Preview every piston among `cells`: one line each, and the refusals by position.
fn check(map: &BlockMap, cells: &HashSet<Cell>) -> Result<(Vec<String>, BTreeMap<Cell, String>), String> {
    let (mut lines, mut blocked) = (Vec::new(), BTreeMap::new());
    for p in &previews(map, cells)? {
        if let Some((s, b)) = refused(p).and_then(|s| Some((s, s.blocker.as_ref()?))) {
            let why = explain(b.reason, s.load, &b.block, b.pos);
            blocked.insert(p.pos, format!("the {} piston at {:?}: {why}", p.facing, p.pos));
        }
        if lines.len() < MAX_LISTED {
            lines.push(piston_line(p));
        }
    }
    Ok((lines, blocked))
}

fn said(blocked: &BTreeMap<Cell, String>) -> String {
    blocked.values().take(4).cloned().collect::<Vec<_>>().join("; ")
}

// ---------------------------------------------------------------- place_module

fn module_name(kind: ModuleKind) -> String {
    json!(kind).as_str().unwrap_or_default().to_string()
}

fn place_module(sessions: &SessionManager, ws: &str, args: &Value) -> Result<Value, String> {
    let names = || ModuleKind::ALL.map(module_name).join(", ");
    let name = args["module"].as_str().ok_or_else(|| format!("missing `module`: {}", names()))?;
    let kind = ModuleKind::ALL
        .into_iter()
        .find(|k| module_name(*k) == name)
        .ok_or_else(|| format!("unknown module {name:?}: {}", names()))?;
    let origin = match &args["origin"] {
        Value::Null => (0, 0, 0),
        v => parse_p3(v, "origin")?,
    };
    let facing = args["facing"].as_str().unwrap_or(if kind == ModuleKind::Elevator { "up" } else { "east" });
    let dir = parse_dir(facing).ok_or_else(|| format!("unknown facing {facing:?}"))?;
    let material = match args["sticky"].as_str().unwrap_or("slime") {
        "slime" => Material::Slime,
        "honey" => Material::Honey,
        other => return Err(format!("`sticky` must be slime or honey, got {other:?}")),
    };
    let count = |key: &str, default: u32| -> Result<u32, String> {
        int_arg(args, key)?.map_or(Ok(default), |v| u32::try_from(v).map_err(|_| format!("`{key}` cannot be negative")))
    };
    let module = match kind {
        ModuleKind::DockingStation => docking_station(dir, material, count("distance", 8)?),
        ModuleKind::PayloadExtension => {
            let cargo = full_state(args["cargo"].as_str().unwrap_or("cobblestone"))?;
            payload_extension(dir, material, count("count", 4)? as usize, &cargo)
        }
        _ => kind.build(dir, material),
    }
    .map_err(|e| e.to_string())?;

    let mut blocks = BlockMap::new();
    for (at, state) in module.blocks.iter() {
        blocks.set(cell(add_p3(origin, at.into())?), &full_state(state)?);
    }
    let cells: HashSet<Cell> = blocks.iter().map(|(at, _)| at).collect();
    if !args["overwrite"].as_bool().unwrap_or(false) {
        let taken: Vec<String> = sessions.with_ws(ws, |w| {
            Ok(cells
                .iter()
                .filter_map(|at| Some(format!("{} at {at:?}", short(&w.cell_state(at[0], at[1], at[2], false)?))))
                .take(4)
                .collect())
        })?;
        if !taken.is_empty() {
            return Err(format!(
                "{name} would replace {}; move `origin` or pass overwrite:true",
                taken.join(", ")
            ));
        }
    }
    let mut around = neighbourhood(sessions, ws, &cells)?;
    around.merge(&blocks);
    // A docked engine cannot push backwards into its own dock. Only what the surroundings add
    // is a reason to refuse.
    let (_, alone) = check(&blocks, &cells)?;
    let (pistons, mut blocked) = check(&around, &cells)?;
    blocked.retain(|at, _| !alone.contains_key(at));
    if !blocked.is_empty() && !args["force"].as_bool().unwrap_or(false) {
        return Err(format!("{name} could not move here, nothing was placed: {}", said(&blocked)));
    }
    sessions.with_ws_mut(ws, |w| blocks.iter().try_for_each(|(at, state)| w.put(at.into(), state).map(|_| ())))?;

    let triggers = |kicks: &[Kick]| -> Result<Vec<Value>, String> {
        kicks
            .iter()
            .map(|k| {
                let pos = add_p3(origin, k.pos.into())?;
                Ok(Trigger { state: Some(k.block.clone()), tick: k.on, ..Trigger::new("set", pos) }.json())
            })
            .collect()
    };
    let (go, back) = (triggers(&module.kicks)?, triggers(&module.return_kicks)?);
    let (lo, hi) = blocks.bounds().expect("a module has blocks");
    let mut out = json!({
        "module": name,
        "facing": dir.name(),
        "placed": blocks.len(),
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
    Ok(out)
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

impl Trigger {
    fn new(kind: &'static str, pos: P) -> Self {
        let (state, ticks) = match kind {
            "update" => (Some(STONE.into()), 1),
            "pulse" => (Some(REDSTONE.into()), 2),
            _ => (None, 1),
        };
        Self { kind, pos, state, tick: 1, ticks }
    }

    fn parse(v: &Value) -> Result<Self, String> {
        let kind = match v["kind"].as_str().unwrap_or("update") {
            "update" => "update",
            "pulse" => "pulse",
            "use" => "use",
            "set" => "set",
            "none" => return Ok(Self::new("none", (0, 0, 0))),
            other => return Err(format!("trigger kind {other:?}: expected update, pulse, use, set or none")),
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
        let mut out = json!({ "kind": self.kind, "pos": cell(self.pos), "tick": self.tick });
        if matches!(self.kind, "update" | "pulse") {
            out["ticks"] = json!(self.ticks);
        }
        if self.kind == "set" {
            out["state"] = json!(self.state);
        }
        out
    }
}

/// Triggers as mc-lab's kicks, which place blocks and take them away.
fn kicks(map: &BlockMap, triggers: &[Trigger]) -> Result<Vec<Kick>, String> {
    let mut order: Vec<&Trigger> = triggers.iter().filter(|t| t.kind != "none").collect();
    order.sort_by_key(|t| t.tick);
    // What earlier triggers left behind.
    let mut now = map.clone();
    let mut out = Vec::new();
    for t in order {
        let at = cell(t.pos);
        let there = now.get(at).map(ToOwned::to_owned);
        match (t.kind, &t.state) {
            ("use", _) => {
                let there = there.ok_or_else(|| format!("there is nothing to use at {at:?}"))?;
                click(&mut now, at, &there, t.tick, &mut out)?;
            }
            ("set", Some(state)) => {
                now.set(at, state);
                out.push(Kick { pos: at, block: state.clone(), on: t.tick, off: None });
            }
            (_, Some(state)) => {
                if let Some(there) = there {
                    return Err(format!(
                        "the trigger cell {at:?} holds {}; choose an air cell, or use kind `use` or `set`",
                        short(&there)
                    ));
                }
                out.push(Kick { pos: at, block: state.clone(), on: t.tick, off: Some(t.tick + t.ticks) });
            }
            _ => {}
        }
    }
    Ok(out)
}

/// A right-click as the state change it makes.
fn click(now: &mut BlockMap, at: Cell, state: &str, tick: u64, out: &mut Vec<Kick>) -> Result<(), String> {
    let name = block_name(state);
    let on = |key: &str| prop(state, key) == Some("true");
    let number = |key: &str| prop(state, key).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
    let flipped = |key: &str| with_prop(state, key, if on(key) { "false" } else { "true" });
    let set = |now: &mut BlockMap, out: &mut Vec<Kick>, tick: u64, state: &str| {
        now.set(at, state);
        out.push(Kick { pos: at, block: state.into(), on: tick, off: None });
    };
    if name == "lever" || name.ends_with("_button") {
        let button = name != "lever";
        if button && on("powered") {
            return Ok(());
        }
        let support = match prop(state, "face") {
            Some("floor") => Dir::Down,
            Some("ceiling") => Dir::Up,
            _ => facing_of(state).unwrap_or(Dir::North).opposite(),
        };
        set(now, out, tick, &flipped("powered")?);
        nudge(now, step(at, support), tick, out);
        if button {
            let held = if matches!(name, "stone_button" | "polished_blackstone_button") { 20 } else { 30 };
            set(now, out, tick + held, state);
            nudge(now, step(at, support), tick + held, out);
        }
        return Ok(());
    }
    let next = match name {
        "note_block" => with_prop(state, "note", &((number("note") + 1) % 25).to_string())?,
        "repeater" => with_prop(state, "delay", &(number("delay") % 4 + 1).to_string())?,
        n if (n.ends_with("_trapdoor") || n.ends_with("_fence_gate")) && n != "iron_trapdoor" => flipped("open")?,
        _ => {
            return Err(format!(
                "a right-click on {name} at {at:?} is not a trigger here; use kind `set` with the state it should take"
            ))
        }
    };
    set(now, out, tick, &next);
    Ok(())
}

/// Levers and buttons also update the blocks around the one they hang on, which they power
/// through. Swapping that block for its like and back does the same. It is left alone when it
/// does not conduct, or when an observer would see the swap.
fn nudge(now: &BlockMap, at: Cell, tick: u64, out: &mut Vec<Kick>) {
    let Some(state) = now.get(at) else { return };
    let watched = ALL_DIRS.into_iter().any(|dir| {
        now.get(step(at, dir))
            .is_some_and(|s| block_name(s) == "observer" && facing_of(s) == Some(dir.opposite()))
    });
    let mut registry = StateRegistry::new();
    let conducts = registry.intern(state).is_ok_and(|id| {
        mc_tick::vanilla::rail_tables(&registry).1.get(usize::from(id.raw())) == Some(&true)
    });
    if watched || !conducts {
        return;
    }
    let like = if state == STONE { "minecraft:cobblestone" } else { STONE };
    for block in [like, state] {
        out.push(Kick { pos: at, block: block.into(), on: tick, off: None });
    }
}

/// Inputs worth trying on a machine nobody described, best guess first.
fn guesses(map: &BlockMap) -> Vec<Vec<Trigger>> {
    let mut one = Vec::new();
    // Lanes side by side have to leave together.
    let mut fleets: BTreeMap<&str, Vec<Trigger>> = BTreeMap::new();
    for (at, s) in map.iter() {
        if block_name(s) == "lever" || block_name(s).ends_with("_button") {
            one.push(Trigger::new("use", at.into()));
        }
    }
    for (at, s) in map.iter().filter(|(_, s)| block_name(s) == "observer") {
        let Some(dir) = facing_of(s) else { continue };
        let watched = step(at, dir);
        match map.get(watched) {
            None => {
                let t = Trigger::new("update", watched.into());
                fleets.entry(dir.name()).or_default().push(t.clone());
                one.push(t);
            }
            Some(n) if block_name(n) == "note_block" => one.push(Trigger::new("use", watched.into())),
            _ => {}
        }
    }
    for (at, dir, _) in map.pistons() {
        let side = ALL_DIRS.into_iter().rev().filter(|&d| d != dir).map(|d| step(at, d));
        if let Some(free) = side.into_iter().find(|&p| map.get(p).is_none()) {
            one.push(Trigger::new("pulse", free.into()));
        }
    }
    let mut out: Vec<Vec<Trigger>> = fleets.into_values().filter(|f| (2..=64).contains(&f.len())).collect();
    out.sort_by_key(|f| f[0].pos);
    for t in one {
        if !out.contains(&vec![t.clone()]) {
            out.push(vec![t]);
        }
    }
    out.truncate(24);
    out
}

// ---------------------------------------------------------------- flight

fn fly(map: &BlockMap, triggers: &[Trigger], ticks: u64, placement: Placement) -> Result<FlightReport, String> {
    if map.len().saturating_mul(ticks as usize) > MAX_WORK {
        return Err(format!(
            "following {} blocks for {ticks} ticks is too much for one call; pass `min` and `max` around the machine, or fewer ticks",
            map.len()
        ));
    }
    affordable(map, 1)?;
    analyze(map, &FlightConfig { ticks, kicks: kicks(map, triggers)?, placement }).map_err(|e| e.to_string())
}

/// A finished flight with the inputs that produced it.
struct Trial {
    report: FlightReport,
    triggers: Vec<Trigger>,
    guessed: Option<usize>,
    ticks: u64,
    placement: Placement,
}

fn placement_arg(args: &Value) -> Result<Placement, String> {
    Ok(match settle_arg(args, TickSettleMode::Quiet)? {
        TickSettleMode::Placement => Placement::Updating,
        _ => Placement::Quiet,
    })
}

fn trial(map: &BlockMap, args: &Value) -> Result<Trial, String> {
    let ticks = args["ticks"].as_u64().unwrap_or(200);
    if !(1..=MAX_FLIGHT).contains(&ticks) {
        return Err(format!("`ticks` must be 1..{MAX_FLIGHT}"));
    }
    let placement = placement_arg(args)?;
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
    // The world grows to hold whatever is placed in it, so a typo must not reach the horizon.
    let (lo, hi) = map.bounds().ok_or("there are no blocks here")?;
    for t in given.iter().chain(&then).filter(|t| t.kind != "none") {
        let p = cell(t.pos);
        if (0..3).any(|i| p[i] < lo[i].saturating_sub(REACH) || p[i] > hi[i].saturating_add(REACH)) {
            return Err(format!("the trigger at {p:?} is more than {REACH} blocks from the machine ({lo:?} to {hi:?})"));
        }
    }
    let with = |mut first: Vec<Trigger>| {
        first.extend(then.iter().cloned());
        first
    };
    if let Some(t) = given {
        let triggers = with(vec![t]);
        let report = fly(map, &triggers, ticks, placement)?;
        return Ok(Trial { report, triggers, guessed: None, ticks, placement });
    }
    // Try each guess briefly from the same start, then fly the one that gets furthest.
    let probe = ticks.min(PROBE);
    let mut options = guesses(map);
    if placement == Placement::Updating || options.is_empty() {
        options.insert(0, vec![Trigger::new("none", (0, 0, 0))]);
    }
    let (mut best, mut tried, mut last_error) = (None, 0, String::new());
    for option in options {
        tried += 1;
        let triggers = with(option);
        match fly(map, &triggers, probe, placement) {
            Ok(r) => {
                let strokes: usize = r.pistons.iter().map(|p| p.extends + p.retracts).sum();
                // A machine that tore itself apart at least started.
                let started = if r.verdict == Verdict::SplitOrSheared { 2 } else { rank(r.verdict) };
                let score = (started, reach(r.displacement), strokes);
                if best.as_ref().is_none_or(|(s, ..): &(_, _, _)| score > *s) {
                    best = Some((score, triggers, r));
                }
                if score.0 == rank(Verdict::Flying) {
                    break;
                }
            }
            Err(e) => last_error = e,
        }
    }
    let (_, triggers, mut report) = best.ok_or(last_error)?;
    if ticks > probe {
        report = fly(map, &triggers, ticks, placement)?;
    }
    Ok(Trial { report, triggers, guessed: Some(tried), ticks, placement })
}

/// How close a machine is to working.
fn rank(v: Verdict) -> u8 {
    match v {
        Verdict::SplitOrSheared => 0,
        Verdict::Stalled => 1,
        Verdict::Oscillating => 3,
        Verdict::Returning => 4,
        Verdict::Flying => 5,
    }
}

fn verdict_name(v: Verdict) -> &'static str {
    match v {
        Verdict::Flying => "flying",
        Verdict::Returning => "returning",
        Verdict::Oscillating => "oscillating",
        Verdict::Stalled => "stalled",
        Verdict::SplitOrSheared => "split_or_sheared",
    }
}

fn reach(d: Cell) -> i32 {
    d.iter().map(|v| v.abs()).sum()
}

fn heading(d: Cell) -> &'static str {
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
fn course(r: &FlightReport) -> &'static str {
    heading(if r.per_cycle == [0; 3] { r.displacement } else { r.per_cycle })
}

/// The last tick on which the machine moved.
fn last_move(r: &FlightReport) -> Option<u64> {
    r.trajectory.last().map(|p| p.tick).filter(|_| r.trajectory.len() > 1)
}

fn summary(r: &FlightReport) -> String {
    let (d, ticks) = (reach(r.displacement), r.ticks);
    let way = heading(r.displacement);
    match (r.verdict, r.period) {
        (Verdict::Flying, Some(p)) => format!(
            "flying {}: {} block(s) every {p} gt, {} blocks/s, {d} blocks from the start after {ticks} gt",
            course(r),
            reach(r.per_cycle),
            r.velocity
        ),
        (Verdict::Flying, None) => format!("flying {way}: {d} blocks in {ticks} gt, no repeating cycle yet"),
        (Verdict::Returning, _) => format!("returned to its start and came to rest after {ticks} gt"),
        (Verdict::Oscillating, _) => format!("oscillating in place, net movement {d} blocks"),
        (Verdict::SplitOrSheared, _) => {
            format!("split: the machine went {d} {way} and {} blocks did not keep up", r.left_behind.len())
        }
        (Verdict::Stalled, _) if r.first_motion.is_none() => "nothing moved".into(),
        (Verdict::Stalled, _) => format!("stopped at tick {} after {d} blocks {way}", last_move(r).unwrap_or(0)),
    }
}

fn report_json(r: &FlightReport, triggers: &[Trigger], trajectory: bool) -> Value {
    let mut out = json!(r);
    out["verdict"] = json!(verdict_name(r.verdict));
    out["summary"] = json!(summary(r));
    out["direction"] = json!(course(r));
    out["clean"] = json!(r.is_clean_flight());
    out["last_motion"] = json!(last_move(r));
    out["trigger"] = triggers.first().map_or(Value::Null, Trigger::json);
    if triggers.len() > 1 {
        out["then"] = triggers[1..].iter().map(Trigger::json).collect();
    }
    if !trajectory {
        out.as_object_mut().unwrap().remove("trajectory");
        out["bounds"] = json!(r.trajectory.last().map(|p| [p.min, p.max]));
    }
    for key in ["left_behind", "jams", "pistons"] {
        let list = out[key].as_array_mut().expect("the report lists these");
        let total = list.len();
        list.truncate(MAX_LISTED);
        if total > MAX_LISTED {
            out[format!("{key}_total")] = json!(total);
        }
    }
    out
}

fn test_flight(sessions: &SessionManager, ws: &str, args: &Value) -> Result<Value, String> {
    let t = trial(&machine(sessions, ws, args)?, args)?;
    let mut out = report_json(&t.report, &t.triggers, args["trajectory"].as_bool().unwrap_or(false));
    if let Some(n) = t.guessed {
        out["triggers_tried"] = json!(n);
    }
    Ok(out)
}

// ---------------------------------------------------------------- render_flight

#[cfg(not(feature = "render"))]
fn render_flight(_: &SessionManager, _: &str, _: &Value) -> Result<Value, String> {
    Err("`slime.render_flight` requires building nucleation-mcp with feature `render`".into())
}

/// A camera path that keeps the machine in the middle and the same size.
#[cfg(feature = "render")]
struct Follow {
    /// Pan from the centre of everything filmed, by tick.
    pans: Vec<(u64, [f32; 3])>,
    /// Half the extent of everything filmed.
    half: [f32; 3],
    /// Radius of the machine.
    own: f32,
}

#[cfg(feature = "render")]
impl Follow {
    fn new(map: &BlockMap, placed: impl Iterator<Item = Cell>, r: &FlightReport, ticks: u64) -> Self {
        let middle = |lo: Cell, hi: Cell| [0, 1, 2].map(|i| (lo[i] as f32 + hi[i] as f32) / 2.0);
        let half = |lo: Cell, hi: Cell| [0, 1, 2].map(|i| (hi[i] - lo[i] + 1) as f32 / 2.0);
        let points: Vec<_> = r.trajectory.iter().take_while(|p| p.tick <= ticks).collect();
        let (mut lo, mut hi) = map.bounds().unwrap_or(([0; 3], [0; 3]));
        let mut own = 1.0f32;
        for (a, b) in points.iter().map(|p| (p.min, p.max)).chain(placed.map(|p| (p, p))) {
            for i in 0..3 {
                lo[i] = lo[i].min(a[i]);
                hi[i] = hi[i].max(b[i]);
            }
            own = own.max(length(half(a, b)));
        }
        let centre = middle(lo, hi);
        // Follow the course, not every stroke: average over the cycle around each key.
        let cycle = r.period.unwrap_or(10);
        let every = cycle.max(ticks / 200).max(1);
        let place = |tick: u64| {
            let i = points.partition_point(|p| p.tick <= tick).max(1) - 1;
            points.get(i).map_or(centre, |p| middle(p.min, p.max))
        };
        let pans = (0..=ticks / every)
            .map(|k| k * every)
            .chain((!ticks.is_multiple_of(every)).then_some(ticks))
            .map(|tick| {
                let span = tick.saturating_sub(cycle)..=(tick + cycle).min(ticks);
                let n = span.clone().count() as f32;
                let sum = span.map(place).fold([0.0; 3], |a, b| [0, 1, 2].map(|i| a[i] + b[i]));
                (tick, [0, 1, 2].map(|i| sum[i] / n - centre[i]))
            })
            .collect();
        Self { pans, half: half(lo, hi), own }
    }

    fn pan(&self, tick: u64) -> [f32; 3] {
        let right = self.pans.partition_point(|p| p.0 <= tick);
        match (right.checked_sub(1).map(|i| self.pans[i]), self.pans.get(right)) {
            (Some((t0, a)), Some(&(t1, b))) => {
                let f = (tick - t0) as f32 / (t1 - t0) as f32;
                [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * f)
            }
            (Some((_, a)), None) => a,
            _ => [0.0; 3],
        }
    }

    /// The renderer fits a sphere round the target that holds everything, so the further the
    /// machine is from the middle, the more it has to be enlarged again.
    fn zoom(&self, pan: [f32; 3]) -> f32 {
        length([0, 1, 2].map(|i| self.half[i] + pan[i].abs())) / (self.own * 1.15)
    }
}

#[cfg(feature = "render")]
fn length(v: [f32; 3]) -> f32 {
    v.iter().map(|v| v * v).sum::<f32>().sqrt()
}

/// `(yaw, pitch, zoom, pan)` by tick, from the `camera` argument.
#[cfg(feature = "render")]
fn camera_arg(args: &Value, base: [f32; 3]) -> Result<Vec<(u64, [f32; 6])>, String> {
    let list = match &args["camera"] {
        Value::Null => return Ok(Vec::new()),
        v => v.as_array().filter(|a| a.len() <= 256).ok_or("`camera` must be a list of at most 256 keyframes")?,
    };
    // A value a key leaves out stays as the key before it had it.
    let mut values = [base[0], base[1], base[2], 0.0, 0.0, 0.0];
    let mut out: Vec<(u64, [f32; 6])> = Vec::new();
    for (i, key) in list.iter().enumerate() {
        let tick = key["tick"].as_u64().ok_or_else(|| format!("camera[{i}] needs a `tick`"))?;
        if out.last().is_some_and(|k| k.0 >= tick) {
            return Err(format!("camera[{i}]: ticks must go up"));
        }
        for (slot, name) in ["yaw", "pitch", "zoom"].into_iter().enumerate() {
            if let Some(v) = number_arg(key, name)? {
                values[slot] = v;
            }
        }
        match &key["pan"] {
            Value::Null => {}
            Value::Array(p) if p.len() == 3 && p.iter().all(Value::is_number) => {
                for (slot, v) in p.iter().enumerate() {
                    values[3 + slot] = v.as_f64().unwrap_or(0.0).clamp(-10_000.0, 10_000.0) as f32;
                }
            }
            _ => return Err(format!("camera[{i}].pan must be [x,y,z]")),
        }
        out.push((tick, values));
    }
    Ok(out)
}

#[cfg(feature = "render")]
fn number_arg(args: &Value, key: &str) -> Result<Option<f32>, String> {
    let (lo, hi) = match key {
        "yaw" => (-36_000.0, 36_000.0),
        "pitch" => (-89.0, 89.0),
        "zoom" => (0.05, 50.0),
        "fps" => (1.0, 60.0),
        _ => (0.1, 20.0),
    };
    match &args[key] {
        Value::Null => Ok(None),
        v => v
            .as_f64()
            .filter(|v| (lo..=hi).contains(v))
            .map(|v| Some(v as f32))
            .ok_or_else(|| format!("`{key}` must be a number from {lo} to {hi}")),
    }
}

#[cfg(feature = "render")]
fn render_flight(sessions: &SessionManager, ws: &str, args: &Value) -> Result<Value, String> {
    use nucleation::meshing::ResourcePackSource;
    use nucleation::rendering::ticks::{Action, CameraKey, Playback, TickMovie, TickPlan};

    let path = args["path"].as_str().ok_or("missing `path`, for example flight.gif or flight.mp4")?;
    let output = std::path::Path::new(path);
    let format = output.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !matches!(format.as_str(), "gif" | "mp4" | "webm" | "mov") {
        return Err("`path` must end in .gif, .mp4, .webm or .mov".into());
    }
    let ticks = args["ticks"].as_u64().unwrap_or(120);
    if !(1..=MAX_FILM).contains(&ticks) {
        return Err(format!("`ticks` must be 1..{MAX_FILM}"));
    }
    let mut cfg = nucleation::rendering::RenderConfig::isometric();
    // Video codecs want even sides.
    let side = |key: &str, default: u64| args[key].as_u64().unwrap_or(default).clamp(64, 1920) as u32 & !1;
    (cfg.width, cfg.height) = (side("width", 640), side("height", 360));
    cfg.yaw = number_arg(args, "yaw")?.unwrap_or(cfg.yaw);
    cfg.pitch = number_arg(args, "pitch")?.unwrap_or(cfg.pitch);
    cfg.zoom = number_arg(args, "zoom")?.unwrap_or(1.0);
    let fps = number_arg(args, "fps")?.unwrap_or(20.0);
    let speed = number_arg(args, "speed")?.unwrap_or(1.0);
    let keys = camera_arg(args, [cfg.yaw, cfg.pitch, cfg.zoom])?;
    if keys.last().is_some_and(|k| k.0 > ticks) {
        return Err(format!("camera keyframes must lie within the {ticks} ticks filmed"));
    }

    let map = machine(sessions, ws, args)?;
    let mut flight = args.clone();
    flight["ticks"] = json!(ticks);
    let t = trial(&map, &flight)?;
    // The film runs the kicks the report was made from, so it shows the same flight.
    let mut actions = Vec::new();
    for k in kicks(&map, &t.triggers)? {
        let act = |tick, state: &str| Action { tick, pos: k.pos, state: Some(state.into()) };
        actions.push(act(k.on, &k.block));
        actions.extend(k.off.map(|off| act(off, "minecraft:air")));
    }
    actions.retain(|a| a.tick < ticks);

    let camera = if args["follow"].as_bool().unwrap_or(true) {
        cfg.sphere_fit = true;
        let f = Follow::new(&map, actions.iter().map(|a| a.pos), &t.report, ticks);
        let at = |tick: u64| -> [f32; 6] {
            let mut v = [cfg.yaw, cfg.pitch, cfg.zoom, 0.0, 0.0, 0.0];
            let right = keys.partition_point(|k| k.0 <= tick);
            if let Some(&(t1, b)) = keys.get(right.min(keys.len().max(1) - 1)) {
                let (t0, a) = if right == 0 { (t1, b) } else { keys[right - 1] };
                let f = if t1 > t0 { (tick - t0) as f32 / (t1 - t0) as f32 } else { 0.0 };
                v = std::array::from_fn(|i| a[i] + (b[i] - a[i]) * f);
            }
            let pan = f.pan(tick);
            [v[0], v[1], v[2] * f.zoom(pan), v[3] + pan[0], v[4] + pan[1], v[5] + pan[2]]
        };
        let ticks: BTreeSet<u64> = f.pans.iter().map(|p| p.0).chain(keys.iter().map(|k| k.0)).collect();
        ticks.into_iter().map(|tick| CameraKey { tick, values: at(tick) }).collect()
    } else {
        keys.iter().map(|&(tick, values)| CameraKey { tick, values }).collect()
    };

    let mut schematic = nucleation::UniversalSchematic::new("flight".into());
    for (at, state) in map.iter() {
        schematic.set_block_from_string(at[0], at[1], at[2], state).map_err(|e| format!("{at:?}: {e}"))?;
    }
    let pack = match &sessions.resource_pack {
        Some(p) => ResourcePackSource::from_file(p).map_err(|e| format!("load pack {}: {e:?}", p.display()))?,
        None => ResourcePackSource::builtin_procedural(),
    };
    let settle = if t.placement == Placement::Updating { TickSettleMode::Placement } else { TickSettleMode::Quiet };
    let plan = TickPlan { ticks, settle, actions, ..Default::default() };
    let playback = Playback {
        fps: f64::from(fps),
        speed: f64::from(speed),
        overlay: args["overlay"].as_bool().unwrap_or(true),
        camera,
        ..Default::default()
    };
    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let film = TickMovie::capture(&schematic, &pack, &plan)
        .map_err(|e| {
            format!("{e} A film needs a mesh for every block in every place it visits: use fewer `ticks`, or `min` and `max` around one lane")
        })?
        .render_to_file(&cfg, &playback, output, None)?;
    let bytes = std::fs::metadata(output).map_err(|e| format!("{path}: {e}"))?.len();
    Ok(json!({
        "path": path, "format": format, "bytes": bytes, "frames": film.frames, "fps": film.fps,
        "ticks": ticks, "width": cfg.width, "height": cfg.height,
        "verdict": verdict_name(t.report.verdict),
        "summary": summary(&t.report),
        "displacement": t.report.displacement,
        "trigger": t.triggers[0].json()
    }))
}

// ---------------------------------------------------------------- diagnose

fn diagnose(sessions: &SessionManager, ws: &str, args: &Value) -> Result<Value, String> {
    let map = machine(sessions, ws, args)?;
    let t = trial(&map, args)?;
    let r = &t.report;
    let healthy = matches!(r.verdict, Verdict::Flying | Verdict::Returning);
    let mut out = json!({
        "healthy": healthy,
        "verdict": verdict_name(r.verdict),
        "summary": summary(r),
        "cause": null,
        "tick": null,
        "trigger": t.triggers[0].json()
    });
    if healthy {
        return Ok(out);
    }
    if !r.left_behind.is_empty() {
        out["left_behind"] = json!(r.left_behind[..r.left_behind.len().min(MAX_LISTED)]);
    }
    let mut set = |cause: &str, tick: Option<u64>, explain: String, fixes: Vec<String>| {
        out["cause"] = json!(cause);
        out["tick"] = json!(tick);
        out["explain"] = json!(explain);
        out["fixes"] = json!(fixes);
    };
    // The jam the machine died of: the first one that lasted until it stopped.
    let end = last_move(r).unwrap_or(0);
    let jam = r.jams.iter().find(|j| j.tick + j.duration + 2 >= end).or(r.jams.first());
    if let Some(j) = jam {
        // Lanes that stick together do so from the start, so the build shows the joint.
        let joint = joint(&map, j.piston, j.stroke);
        let why = explain(j.reason, j.load, &j.blocker, j.blocker_pos);
        let did = if j.stroke == Stroke::Push { "was powered but could not push" } else { "retracted without its load" };
        let fixes = match (&joint, j.reason) {
            (Some(joint), _) => vec![
                joint.fix(),
                "or put glazed terracotta between the lanes; neither slime nor honey drags it".into(),
                "slime.optimize_adhesion looks for the swaps by itself".into(),
            ],
            (_, PushFailure::PushLimitExceeded) => vec![
                format!("remove {} block(s) from the structure of {} (limit {MAX_PUSH_DEPTH})", j.load.saturating_sub(MAX_PUSH_DEPTH).max(1), j.load),
                "or cut a sticky edge so that the rest is not dragged: swap slime for honey (slime.optimize_adhesion tries it), or use glazed terracotta".into(),
            ],
            (_, PushFailure::ImmovableBlock | PushFailure::ExtendedPiston) => vec![
                format!("clear {:?} if the machine should keep flying; keep it if this is where the machine should stop", j.blocker_pos),
                "obsidian, extended pistons and block entities such as chests or furnaces refuse every push".into(),
            ],
            (_, PushFailure::SelfBlocked) => vec!["remove the sticky block that leads back to the piston".into()],
            (_, PushFailure::BlockInMotion) => vec![
                "a push takes 2 gt to land: delay the observer that powers this piston, or let it watch a block that settles later".into(),
            ],
        };
        let name = joint.as_ref().map_or(cause(j.reason), |_| "cross_adhesion");
        set(name, Some(j.tick), format!("at tick {} the piston at {:?} (built at {:?}) {did}: {why}", j.tick, j.pos, j.piston), fixes);
        out["failure"] = json!(j);
        return Ok(out);
    }
    if let Some(lost) = r.left_behind.first() {
        let block = short(&lost.block);
        // A piston that went along but never fired was meant to fetch the rest.
        let lost_piston = |at: Cell| r.left_behind.iter().any(|b| b.start == at);
        let idle = r.pistons.iter().find(|p| p.extends == 0 && !lost_piston(p.start));
        if let Some(p) = idle.filter(|_| lost.end == Some(lost.start)) {
            set(
                "observer_order",
                last_move(r),
                format!("the {} piston built at {:?} moved along but was never powered, so {} blocks stayed behind", p.facing, p.start, r.left_behind.len()),
                vec![
                    "every moving half needs an observer whose back touches the piston of the other half".into(),
                    "an observer pulses only when the block it watches changes, and it must watch a cell that the previous stroke changes".into(),
                ],
            );
        } else if lost.end == Some(lost.start) {
            set(
                "not_attached",
                r.first_motion,
                format!("{block} built at {:?} never came along, and no stroke was refused: only slime or honey that moves and touches a block takes it along", lost.start),
                vec![
                    "attach it to the moving glue: slime or honey must touch it directly, a plain block in between does not pass the hold on".into(),
                    "if it is a lane of its own, trigger that lane too (`then`), and keep its plain blocks away from the other lane's glue".into(),
                ],
            );
        } else if lost.end.is_none() {
            set(
                "broken",
                r.first_motion,
                format!("{block} built at {:?} was broken by a push", lost.start),
                vec!["torches, dust, levers and other fragile blocks break in front of a push: keep them out of the way".into()],
            );
        } else {
            set(
                "observer_order",
                last_move(r),
                format!("{block} built at {:?} was dropped at {:?} although no stroke was refused: its piston let go before the block had landed, or nothing pulled it after", lost.start, lost.end.unwrap_or_default()),
                vec![
                    "a sticky piston that loses power within 2 gt drops its block: keep it powered longer, or give the block to the other half".into(),
                    "every moving half needs an observer whose back touches the piston of the other half".into(),
                ],
            );
        }
        return Ok(out);
    }
    if r.first_motion.is_none() {
        let quiet = if map.pistons().next().is_none() { "there is no piston here" } else { "no piston was ever powered by this trigger" };
        set("not_triggered", None, quiet.into(), vec![
            "update the cell an observer watches: {kind:\"update\", pos}".into(),
            "or power a piston directly: {kind:\"pulse\", pos} in an air cell beside it".into(),
            "an observer powers only the block behind it: slime passes that on to a piston beside it, honey does not".into(),
        ]);
        return Ok(out);
    }
    // Nothing was refused, so the signal chain ended: say what each piston waits for.
    let tick = last_move(r);
    set(
        "observer_order",
        tick,
        format!("no stroke was refused; after tick {} no observer saw a change that powers the next piston", tick.unwrap_or(0)),
        vec![
            "every moving half needs an observer whose back touches the piston of the other half".into(),
            "an observer pulses only when the block it watches changes, and it must watch a cell that the previous stroke changes".into(),
        ],
    );
    out["pistons"] = r
        .pistons
        .iter()
        .take(MAX_LISTED)
        .map(|p| {
            let feeds: Vec<Cell> = ALL_DIRS
                .into_iter()
                .filter(|d| d.name() != p.facing)
                .map(|d| (step(p.start, d), d))
                .filter(|(at, d)| map.get(*at).is_some_and(|s| block_name(s) == "observer" && facing_of(s) == Some(*d)))
                .map(|(at, _)| at)
                .collect();
            json!({ "piston": p.start, "extends": p.extends, "retracts": p.retracts, "observers_feeding_it": feeds })
        })
        .collect();
    Ok(out)
}

// ---------------------------------------------------------------- registration

fn point(description: &str) -> Value {
    json!({ "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3, "description": description })
}

fn trigger_schema() -> Value {
    json!({
        "type": "object",
        "description": "update: place and remove a block (fires the observer watching it). pulse: redstone block for `ticks`. use: right click a lever, button, note block, repeater, trapdoor or gate. set: place `state`. none.",
        "properties": {
            "kind": { "type": "string", "enum": ["update", "pulse", "use", "set", "none"], "default": "update" },
            "pos": point("Cell to act on"),
            "state": { "type": "string" },
            "tick": { "type": "integer", "minimum": 0, "default": 1 },
            "ticks": { "type": "integer", "minimum": 1 }
        }
    })
}

fn number(lo: f64, hi: f64, default: Option<f64>) -> Value {
    let mut v = json!({ "type": "number", "minimum": lo, "maximum": hi });
    if let Some(d) = default {
        v["default"] = json!(d);
    }
    v
}

/// The arguments every flight takes, and `more`.
fn flight_schema(ticks: u64, longest: u64, more: Value) -> Value {
    let mut props = json!({
        "ticks": { "type": "integer", "minimum": 1, "maximum": longest, "default": ticks },
        "trigger": trigger_schema(),
        "then": { "type": "array", "items": trigger_schema(), "maxItems": 64, "description": "More triggers: the other lanes, or a later return signal" },
        "settle": { "type": "string", "enum": ["quiet", "placement"], "default": "quiet", "description": "placement also runs the updates of pasting the machine, which fires observers" },
        "min": point("With `max`: only the blocks in this box"),
        "max": point("With `min`: only the blocks in this box")
    });
    props.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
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
        "Slimestone and flying machines: compact layer strings, exact 12-block push previews, verified engine modules, flight tests, first-failure diagnosis, slime/honey optimisation and animated renders. Playbook: skill://slimestone/SKILL.md",
    );
    let ops: [Entry; 9] = [
        (
            "slime.inspect",
            "Draw a contraption as oriented layers with a legend, plus push/pull load per piston and slime/honey adhesion islands. `text`, or view+origin+legend+layers, feeds straight back into slime.from_layers.",
            &["slimestone", "slime", "honey", "piston", "ascii", "layers", "flying-machine", "inspect"],
            false,
            json!({ "type": "object", "properties": {
                "min": point("With `max`: the box to draw"), "max": point("With `min`: the box to draw"),
                "view": { "type": "string", "enum": ["top", "front", "side"], "default": "top", "description": "top: one layer per y, seen from above. front: one per z, looking north. side: one per x, looking east" },
                "live": { "type": "boolean", "default": false, "description": "Read the live simulation" }
            } }),
            "(args?: { min?: P3; max?: P3; view?: 'top'|'front'|'side'; live?: boolean }): { summary: string; blocks: number; view: string; origin: P3; size: P3; legend: Record<string,string>; layers: { from: number; to: number; rows: string[] }[]; text: string; pistons: string[]; islands: string[]; shared_blocks?: string[]; shared_total?: number }",
            inspect,
        ),
        (
            "slime.from_layers",
            "Author or patch a contraption from layer strings such as [\"<O >S S S\", \"S S <S >O\"], or from the slime/1 text in `ir`. Tokens: S slime, H honey, >S sticky piston east, >P piston, <O observer watching west, # obsidian, G glazed terracotta, R redstone block, . air, _ keep. Any error places nothing.",
            &["slimestone", "slime", "honey", "piston", "ascii", "layers", "flying-machine", "author", "build"],
            true,
            json!({ "type": "object", "properties": {
                "layers": { "type": "array", "items": { "type": ["array", "string", "object"] }, "description": "One entry per layer: rows as an array, one string split by newline or /, or {from,to,rows} at world coordinates" },
                "origin": point("Lowest corner of the drawing, default [0,0,0]"),
                "view": { "type": "string", "enum": ["top", "front", "side"], "default": "top", "description": "top: rows go south. front and side: the last row is the floor" },
                "legend": { "type": "object", "description": "Extra tokens to block states, e.g. {\"a\":\"oak_trapdoor[facing=east]\"}" },
                "ir": { "type": "string", "description": "slime/1 text, as `text` from slime.inspect or `ir` from slime.optimize_adhesion. Replaces the box around its blocks. Pass it instead of the four above" },
                "clear": { "type": "boolean", "default": false, "description": "Remove every other block first" },
                "require_movable": { "type": "boolean", "default": false, "description": "Roll back if a placed piston cannot move its load" }
            } }),
            "(args: { layers?: (string|string[]|{from:number;to?:number;rows:string[]})[]; origin?: P3; view?: 'top'|'front'|'side'; legend?: Record<string,string>; ir?: string; clear?: boolean; require_movable?: boolean }): { placed: number; air: number; kept: number; pistons: string[]; blocked: number }",
            from_layers,
        ),
        (
            "slime.push_preview",
            "What one piston, or every piston, would push and pull right now: load out of 12, headroom, and for a refused stroke the exact blocking cell and the cause.",
            &["slimestone", "piston", "push-limit", "push", "pull", "blocked", "adhesion"],
            false,
            json!({ "type": "object", "properties": {
                "pos": point("One piston, with every block it moves. Leave out for all"),
                "min": point("With `max`: only the blocks in this box"), "max": point("With `min`: only the blocks in this box"),
                "live": { "type": "boolean", "default": false }
            } }),
            "(args?: { pos?: P3; min?: P3; max?: P3; live?: boolean }): { summary: string; limit: number; total: number; blocked: number; max_load: number; pistons: { pos: P3; facing: string; sticky: boolean; extended: boolean; push?: Stroke; pull?: Stroke }[] } /* Stroke = { direction: string; possible: boolean; load: number; headroom: number; pushed?: P3[]; broken?: P3[]; blocker?: { cause: 'push_limit'|'immovable_anchor'|'cross_adhesion'|'self_blocked'|'observer_order'; reason: string; pos: P3; block: string; explain: string; fix?: string }; refused_pull?: any } */",
            push_preview,
        ),
        (
            "slime.optimize_adhesion",
            "Search slime and honey swaps that take load off the pistons, and keep only those with which the machine still flies as well as before. Finds the lanes that should alternate, and colours a hull of one glue in two. Changes nothing: apply the result with slime.from_layers({ir}).",
            &["slimestone", "slime", "honey", "adhesion", "push-limit", "optimize", "lanes"],
            false,
            flight_schema(200, MAX_FLIGHT, json!({})),
            "(args?: { ticks?: number; trigger?: Trigger; then?: Trigger[]; settle?: 'quiet'|'placement'; min?: P3; max?: P3 }): { summary: string; before: Load; after: Load; changes: { from: string; to: string; cells: P3[] }[]; ir?: string; waiting?: P3[]; held_by_two?: string[]; trigger: Trigger; then?: Trigger[]; tried: { previews: number; flights: number } } /* Load = { max_load: number; headroom: number; over_limit: number; total_load: number; verdict: string; flight: string } */",
            optimize_adhesion,
        ),
        (
            "slime.solve_docks",
            "Work out where the docks and triggers of a two-way machine go: obsidian it stops against at both ends, and the cells that send it off again, proven by a flight out and back. Changes nothing: place `blocks` with schematic.set_blocks, then pass `out` or `round_trip` to slime.test_flight or slime.render_flight.",
            &["slimestone", "flying-machine", "dock", "docking-station", "shuttle", "return", "trigger", "solve"],
            false,
            json!({ "type": "object", "properties": {
                "direction": { "type": "string", "enum": ["north", "south", "east", "west", "up", "down"], "default": "east", "description": "The way out" },
                "distance": { "type": "integer", "minimum": 1, "maximum": MAX_DOCK_DISTANCE, "default": 8, "description": "Blocks between the machine at one dock and at the other" },
                "min": point("With `max`: the box around the machine, without anything else"),
                "max": point("With `min`: the box around the machine, without anything else")
            } }),
            "(args?: { direction?: string; distance?: number; min?: P3; max?: P3 }): { summary: string; direction: string; distance: number; ticks_out: number; max_load: number; blocks: { pos: P3; state: string }[]; home: Station; away: Station; out: Flight; round_trip?: Flight } /* Station = { stops: P3[]; triggers: { pos: P3; kind: 'watched'|'pulse'; delay: number; device: P3 }[]; arrivals: P3[] }; Flight = { trigger: Trigger; then?: Trigger[]; ticks: number } */",
            solve_docks,
        ),
        (
            "slime.place_module",
            "Place a module proven to fly in mc-tick: one_way_engine, two_way_engine, dual_lane_engine, elevator, docking_station, observer_starter or payload_extension. Turns to any facing, in slime or honey. Refuses to overlap or to exceed a push limit. Returns the triggers for slime.test_flight.",
            &["slimestone", "flying-machine", "engine", "elevator", "docking-station", "starter", "payload", "module", "slime", "honey"],
            true,
            json!({ "type": "object", "required": ["module"], "properties": {
                "module": { "type": "string", "enum": ModuleKind::ALL.map(module_name) },
                "origin": point("The rear hull block, under the rear observer in level flight. Default [0,0,0]"),
                "facing": { "type": "string", "enum": ["north", "south", "east", "west", "up", "down"], "description": "Direction of travel; default east, or up for the elevator" },
                "sticky": { "type": "string", "enum": ["slime", "honey"], "default": "slime", "description": "A dual lane engine makes its second lane of the other" },
                "distance": { "type": "integer", "minimum": 1, "maximum": MAX_DOCK_DISTANCE, "default": 8, "description": "docking_station: blocks between the docks" },
                "count": { "type": "integer", "minimum": 0, "maximum": MAX_CARGO, "default": 4, "description": "payload_extension: cargo blocks" },
                "cargo": { "type": "string", "default": "cobblestone", "description": "payload_extension: what it carries" },
                "overwrite": { "type": "boolean", "default": false },
                "force": { "type": "boolean", "default": false, "description": "Place it even if a piston could not move" }
            } }),
            "(args: { module: 'one_way_engine'|'two_way_engine'|'dual_lane_engine'|'elevator'|'docking_station'|'observer_starter'|'payload_extension'; origin?: P3; facing?: string; sticky?: 'slime'|'honey'; distance?: number; count?: number; cargo?: string; overwrite?: boolean; force?: boolean }): { module: string; facing: string; placed: number; min: P3; max: P3; pistons: string[]; blocked: number; trigger: Trigger; then?: Trigger[]; reverse?: Trigger[] }",
            place_module,
        ),
        (
            "slime.test_flight",
            "Trigger the machine in a private mc-tick simulation and measure it: flying, returning, oscillating, stalled or split_or_sheared, displacement, period, blocks/s, blocks left behind and jammed pistons. Without a trigger it tries the likely ones.",
            &["slimestone", "flying-machine", "simulate", "test", "kinematics", "speed"],
            false,
            flight_schema(200, MAX_FLIGHT, json!({
                "trajectory": { "type": "boolean", "default": false, "description": "Also return the bounding box after every move" }
            })),
            "(args?: { ticks?: number; trigger?: Trigger; then?: Trigger[]; settle?: 'quiet'|'placement'; min?: P3; max?: P3; trajectory?: boolean }): { verdict: 'flying'|'returning'|'oscillating'|'stalled'|'split_or_sheared'; clean: boolean; summary: string; direction: string; displacement: P3; period: number|null; per_cycle: P3; velocity: number; first_motion: number|null; last_motion: number|null; ticks: number; settled: boolean; left_behind: { start: P3; end: P3|null; block: string }[]; jams: { tick: number; duration: number; piston: P3; pos: P3; stroke: 'push'|'pull'; load: number; blocker_pos: P3; blocker: string; reason: string }[]; pistons: { start: P3; facing: string; extends: number; retracts: number; max_push: number; max_pull: number; headroom: number }[]; bounds?: [P3, P3]; trajectory?: any[]; trigger: Trigger; then?: Trigger[] } /* Trigger = { kind?: 'update'|'pulse'|'use'|'set'|'none'; pos?: P3; state?: string; tick?: number; ticks?: number } */",
            test_flight,
        ),
        (
            "slime.diagnose",
            "Find the first tick and root cause that stops or shears a machine: push_limit, cross_adhesion, immovable_anchor, self_blocked, observer_order, not_attached, broken or not_triggered, with the piston, the blocking cell and fixes.",
            &["slimestone", "flying-machine", "debug", "stalled", "sheared", "root-cause", "push-limit"],
            false,
            flight_schema(200, MAX_FLIGHT, json!({})),
            "(args?: { ticks?: number; trigger?: Trigger; then?: Trigger[]; settle?: 'quiet'|'placement'; min?: P3; max?: P3 }): { healthy: boolean; verdict: string; summary: string; cause: string|null; tick: number|null; explain?: string; fixes?: string[]; failure?: any; pistons?: any[]; left_behind?: any[] }",
            diagnose,
        ),
        (
            "slime.render_flight",
            "Film a test flight in 3D to an animated .gif, or .mp4/.webm/.mov with ffmpeg. The camera follows the machine; set yaw, pitch and zoom, or keyframes that move them during the flight.",
            &["slimestone", "flying-machine", "render", "gif", "mp4", "video", "animation", "camera"],
            false,
            {
                let mut schema = flight_schema(120, 2_000, json!({
                    "path": { "type": "string", "description": "Where to write it, ending in .gif, .mp4, .webm or .mov" },
                    "yaw": number(-36_000.0, 36_000.0, None),
                    "pitch": number(-89.0, 89.0, None),
                    "zoom": number(0.05, 50.0, Some(1.0)),
                    "follow": { "type": "boolean", "default": true, "description": "Keep the machine in the middle. false holds the whole flight in one fixed frame" },
                    "camera": { "type": "array", "maxItems": 256, "description": "Keyframes in rising tick order. What a key leaves out stays as it was; pan is in blocks",
                        "items": { "type": "object", "required": ["tick"], "properties": {
                            "tick": { "type": "integer", "minimum": 0 },
                            "yaw": number(-36_000.0, 36_000.0, None), "pitch": number(-89.0, 89.0, None), "zoom": number(0.05, 50.0, None),
                            "pan": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }
                        } } },
                    "width": { "type": "integer", "minimum": 64, "maximum": 1920, "default": 640 },
                    "height": { "type": "integer", "minimum": 64, "maximum": 1920, "default": 360 },
                    "fps": number(1.0, 60.0, Some(20.0)),
                    "speed": number(0.1, 20.0, Some(1.0)),
                    "overlay": { "type": "boolean", "default": true, "description": "Tick counter and progress bar" }
                }));
                schema["required"] = json!(["path"]);
                schema
            },
            "(args: { path: string; ticks?: number; trigger?: Trigger; then?: Trigger[]; settle?: 'quiet'|'placement'; min?: P3; max?: P3; yaw?: number; pitch?: number; zoom?: number; follow?: boolean; camera?: { tick: number; yaw?: number; pitch?: number; zoom?: number; pan?: P3 }[]; width?: number; height?: number; fps?: number; speed?: number; overlay?: boolean }): { path: string; format: string; bytes: number; frames: number; fps: number; ticks: number; width: number; height: number; verdict: string; summary: string; displacement: P3; trigger: Trigger }",
            render_flight,
        ),
    ];
    for (name, summary, tags, mutates, args_schema, ts_sig, run) in ops {
        reg.register(OpSpec {
            name,
            domain: "slime",
            summary,
            tags,
            mutates,
            long_running: matches!(
                name,
                "slime.test_flight" | "slime.diagnose" | "slime.render_flight" | "slime.optimize_adhesion" | "slime.solve_docks"
            ),
            args_schema,
            ts_sig,
            handler: Arc::new(run),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every facing of a lever or button on a block that holds a lamp on its far side: only the
    /// update at the supporting block reaches the lamp.
    #[test]
    fn a_click_reaches_what_the_supporting_block_powers() {
        for (state, support) in [
            ("lever[face=floor,facing=north,powered=false]", [0, -1, 0]),
            ("lever[face=ceiling,facing=north,powered=false]", [0, 1, 0]),
            ("lever[face=wall,facing=east,powered=false]", [-1, 0, 0]),
            ("stone_button[face=wall,facing=south,powered=false]", [0, 0, -1]),
        ] {
            let beyond = support.map(|v| v * 2);
            // A piston past the support, facing away, with a block to move.
            let dir = ALL_DIRS.into_iter().find(|&d| step([0; 3], d) == support).unwrap();
            let mut map = BlockMap::new();
            map.set([0; 3], &full_state(state).unwrap());
            map.set(support, STONE);
            map.set(beyond, &format!("piston[facing={}]", dir.name()));
            map.set(support.map(|v| v * 3), "cobblestone");
            let use_it = Trigger::new("use", (0, 0, 0));
            let r = fly(&map, &[use_it], 60, Placement::Quiet).unwrap();
            assert_eq!(r.pistons[0].extends, 1, "{state}: {r:#?}");
            assert_eq!(r.pistons[0].retracts, usize::from(state.contains("button")), "{state}");
        }
    }

    #[test]
    fn clicks_add_up_and_only_what_is_there_can_be_clicked() {
        let mut map = BlockMap::new();
        map.set([0; 3], "note_block");
        let at = |tick| Trigger { tick, ..Trigger::new("use", (0, 0, 0)) };
        let notes: Vec<String> = kicks(&map, &[at(5), at(1)]).unwrap().into_iter().map(|k| k.block).collect();
        assert!(notes[0].contains("note=1") && notes[1].contains("note=2"), "{notes:?}");
        assert!(kicks(&map, &[Trigger::new("use", (1, 0, 0))]).unwrap_err().contains("nothing to use"));
        assert!(kicks(&map, &[Trigger::new("update", (0, 0, 0))]).unwrap_err().contains("choose an air cell"));
        map.set([0; 3], "stone");
        assert!(kicks(&map, &[at(1)]).unwrap_err().contains("kind `set`"));
    }

    #[test]
    fn an_island_is_cut_into_its_lanes() {
        // An L: along x the arm comes off the corner, along z the other one does.
        let core = [[0, 0, 0], [0, 0, 1], [1, 0, 0]];
        let cut = pieces(&core);
        for piece in [vec![[1, 0, 0]], vec![[0, 0, 1]], vec![[0, 0, 0], [0, 0, 1]], vec![[0, 0, 0], [1, 0, 0]]] {
            assert!(cut.contains(&piece), "{piece:?} in {cut:?}");
        }
        assert_eq!(cut.len(), 4);
        assert!(pieces(&[[5, 5, 5]]).is_empty() && stripes(&[[5, 5, 5]]).is_empty());
        let row = [[0, 0, -2], [0, 0, -1], [0, 0, 0]];
        assert_eq!(stripes(&row), BTreeSet::from([vec![row[0], row[2]], vec![row[1]]]));
    }
}
