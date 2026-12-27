//! The evaluator: wire a structure into a simulation, run a [`Case`], report.
//!
//! Failure reports are multi-line human text, one line per missed check — a
//! scenario that misses in four places should say so once rather than four
//! runs later.

use std::collections::BTreeMap;

use mc_tick::{Bounds, Pos, Simulation, Structure};

use crate::spec::{state_matches, Case, Check, Expect, SettleMode, Snapshot, MARGIN};

fn snapshot(sim: &Simulation) -> Snapshot {
    sim.world()
        .iter_non_air()
        .map(|(pos, id)| {
            let descriptor = sim
                .registry()
                .descriptor(id)
                .unwrap_or("<unknown>")
                .to_string();
            (pos, descriptor)
        })
        .collect()
}

fn in_region(pos: Pos, region: Option<[[i32; 3]; 2]>) -> bool {
    match region {
        None => true,
        Some([min, max]) => {
            pos.x >= min[0]
                && pos.x <= max[0]
                && pos.y >= min[1]
                && pos.y <= max[1]
                && pos.z >= min[2]
                && pos.z <= max[2]
        }
    }
}

fn restrict(snap: &Snapshot, region: Option<[[i32; 3]; 2]>) -> Snapshot {
    snap.iter()
        .filter(|(pos, _)| in_region(**pos, region))
        .map(|(p, d)| (*p, d.clone()))
        .collect()
}

/// Failure diffs print at most this many lines; raise with MC_TICK_DIFF_LIMIT
/// when authoring a case and you want the whole picture.
fn diff_limit() -> usize {
    std::env::var("MC_TICK_DIFF_LIMIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20)
}

fn diff(expected: &Snapshot, actual: &Snapshot) -> Vec<String> {
    let mut lines = Vec::new();
    for (pos, want) in expected {
        match actual.get(pos) {
            Some(got) if got == want => {}
            Some(got) => lines.push(format!("  {pos:?}: expected {want}, got {got}")),
            None => lines.push(format!("  {pos:?}: expected {want}, got air")),
        }
    }
    for (pos, got) in actual {
        if !expected.contains_key(pos) {
            lines.push(format!("  {pos:?}: expected air, got {got}"));
        }
    }
    lines
}

/// `"x,y,z"` → a position.
fn parse_pos(key: &str) -> Result<Pos, String> {
    let coords: Vec<i32> = key
        .split(',')
        .map(|c| c.trim().parse())
        .collect::<Result<_, _>>()
        .map_err(|e| format!("bad position {key:?}: {e}"))?;
    if coords.len() != 3 {
        return Err(format!("position {key:?} is not x,y,z"));
    }
    Ok(Pos::new(coords[0], coords[1], coords[2]))
}

/// `count` / `at_least` / `at_most` against one measured number.
fn bounds_of(
    count: Option<usize>,
    at_least: Option<usize>,
    at_most: Option<usize>,
    what: &str,
    got: usize,
) -> Option<String> {
    if let Some(want) = count {
        if got != want {
            return Some(format!("expected {what} to be {want}, got {got}"));
        }
    }
    if let Some(least) = at_least {
        if got < least {
            return Some(format!("expected {what} to be at least {least}, got {got}"));
        }
    }
    if let Some(most) = at_most {
        if got > most {
            return Some(format!("expected {what} to be at most {most}, got {got}"));
        }
    }
    if count.is_none() && at_least.is_none() && at_most.is_none() {
        return Some(format!(
            "{what} needs \"count\", \"at_least\" or \"at_most\""
        ));
    }
    None
}

/// [`bounds_of`], spelled with a [`Check`]'s fields.
fn check_bounds(check: &Check, what: &str, got: usize) -> Option<String> {
    bounds_of(check.count, check.at_least, check.at_most, what, got)
}

/// Is there a non-air block at `pos`? Read straight from the world rather than
/// from a snapshot, because `peak-fill` asks this every tick.
fn cell_filled(sim: &Simulation, pos: Pos) -> bool {
    let id = sim.world().get(pos);
    sim.registry()
        .descriptor(id)
        .is_some_and(|d| d != "minecraft:air")
}

/// The lowest y any entity occupies — box minimum for bodies, position for items.
fn min_entity_y(sim: &Simulation) -> Option<f64> {
    let bodies = sim.entity_bodies().iter().map(|b| b.min[1]);
    let items = sim
        .item_entities()
        .iter()
        .filter(|e| !e.removed)
        .map(|e| e.pos[1]);
    bodies.chain(items).fold(None, |acc: Option<f64>, y| {
        Some(match acc {
            None => y,
            Some(low) if y < low => y,
            Some(low) => low,
        })
    })
}

/// The full vanilla wiring recipe, mirrored from mc-tick's `conformance.rs`.
///
/// `motion_data_version` is the data version of the *save the entities came
/// from*. It selects rider seats and decides whether a NaN survives loading. The
/// record 3x3 door is glued together by nan carts; read at the wrong version
/// they load as ordinary carts and the door quietly un-glues. `None` leaves the
/// engine's default.
pub fn build_sim(
    structure: &Structure,
    hash_origin: Pos,
    settle: SettleMode,
    extra_states: &[String],
    extra_inert: &[String],
    motion_data_version: Option<i32>,
    label: &str,
) -> Simulation {
    try_build_sim(
        structure,
        hash_origin,
        settle,
        extra_states,
        extra_inert,
        motion_data_version,
        label,
    )
    .unwrap_or_else(|report| panic!("{report}"))
}

/// The most cells a simulated structure may have: the simulator stores every one,
/// air included.
const MAX_CELLS: i64 = 1 << 29;

/// How far past a structure's own size its blocks may lie and still be in the
/// simulated world: room for the ground around an oracle plot.
pub(crate) const GROUND: i32 = 8;

/// The simulated region: the structure, any ground laid around it, and
/// [`MARGIN`] of air.
fn region(structure: &Structure) -> Bounds {
    let mut bounds = structure.bounds(MARGIN);
    let (low, high) = (bounds.min, bounds.max);
    let past = GROUND - MARGIN;
    let near = |at: i32, low: i32, high: i32| (low - past..=high + past).contains(&at);
    for (at, _) in &structure.blocks {
        if near(at.x, low.x, high.x) && near(at.y, low.y, high.y) && near(at.z, low.z, high.z) {
            let (min, max) = (&mut bounds.min, &mut bounds.max);
            *min = Pos::new(
                min.x.min(at.x - MARGIN),
                min.y.min(at.y - MARGIN),
                min.z.min(at.z - MARGIN),
            );
            *max = Pos::new(
                max.x.max(at.x + MARGIN),
                max.y.max(at.y + MARGIN),
                max.z.max(at.z + MARGIN),
            );
        }
    }
    bounds
}

fn check_size(structure: &Structure) -> Result<(), String> {
    let (x, y, z) = structure.size;
    let cells = [x, y, z].iter().try_fold(1i64, |cells, &axis| {
        // A size of 0 is legal: an empty structure.
        let axis = i64::from(axis).checked_add(2 * i64::from(MARGIN))?;
        (axis > 0).then(|| cells.checked_mul(axis)).flatten()
    });
    match cells {
        Some(cells) if cells <= MAX_CELLS && [x, y, z].iter().all(|&axis| axis >= 0) => Ok(()),
        _ => Err(format!(
            "a structure of {x}x{y}x{z} is too large to simulate"
        )),
    }
}

/// [`build_sim`], reporting an unsimulable structure instead of panicking.
///
/// `Err` is the unknown-block report — the caller can read the block names out
/// of it (a porting tool probing what a foreign structure needs asserted
/// inert) where `build_sim`'s panic is the right behaviour for a test carrier.
pub fn try_build_sim(
    structure: &Structure,
    hash_origin: Pos,
    settle: SettleMode,
    extra_states: &[String],
    extra_inert: &[String],
    motion_data_version: Option<i32>,
    label: &str,
) -> Result<Simulation, String> {
    check_size(structure).map_err(|e| format!("{label}: {e}"))?;
    let mut sim = Simulation::new(region(structure));
    {
        let (registry, world) = sim.registry_and_world_mut();
        structure.place(world, registry, Pos::new(0, 0, 0));
    }
    let effective_dv = motion_data_version.or(structure.data_version);
    if let Some(version) = effective_dv {
        sim.set_data_version(version);
        sim.set_experimental_minecarts(structure.experimental_minecarts);
        sim.set_experimental_redstone(structure.experimental_redstone);
        sim.set_physics_origin(hash_origin);
    }
    for pos in &structure.block_entities {
        sim.mark_block_entity(*pos);
    }
    for (pos, strength) in &structure.comparator_outputs {
        sim.set_comparator_output(*pos, *strength);
    }
    for (pos, stacks) in &structure.inventories {
        let entry = structure
            .blocks
            .iter()
            .find(|(p, _)| p == pos)
            .map(|(_, e)| *e)
            .ok_or_else(|| format!("{label}: inventory at {pos:?} with no block"))?;
        let name = structure.palette[entry]
            .split('[')
            .next()
            .unwrap_or_default()
            .to_string();
        let slots = mc_tick::vanilla::container_slots(&name)
            .ok_or_else(|| format!("{label}: {name} has an inventory but no slot count"))?;
        mc_tick::vanilla::validate_dispenser_contents_for_version(
            sim.world(),
            sim.registry(),
            *pos,
            stacks,
            effective_dv,
        )?;
        sim.set_inventory(
            *pos,
            mc_tick::Inventory {
                slots,
                stacks: stacks.clone(),
                blocked_slots: structure.blocked_slots_at(*pos),
            },
        );
    }
    // Action states (a placed redstone block) must exist before behaviours
    // and power rules bind — both key on the StateIds interned at
    // registration, so a state interned mid-run is inert.
    for descriptor in extra_states {
        sim.registry_mut()
            .intern(descriptor)
            .map_err(|e| format!("{label}: interning {descriptor}: {e:?}"))?;
    }
    // A dispenser can *place* a block it holds as an item — a shulker box, or a
    // bucket's contents. Those block states are not in the structure's palette,
    // and behaviours bind only to interned states, so intern them up front.
    for (_, stacks) in &structure.inventories {
        for stack in stacks {
            for descriptor in mc_tick::vanilla::dispensable_states(&stack.id) {
                let _ = sim.registry_mut().intern(&descriptor);
            }
        }
    }
    // Command blocks: parse the supported subset, intern each program's
    // target state before behaviours bind, and hand the sim its programs.
    // Unsupported commands (summon, data, queries) get no program: the block
    // powers on and runs nothing, like an unparseable command in game.
    for (pos, text) in &structure.commands {
        let Some(parsed) = mc_tick::vanilla::parse_command(text) else {
            continue;
        };
        let program = match parsed {
            mc_tick::vanilla::ParsedCommand::SetBlock { offset, state } => {
                let state = sim
                    .registry_mut()
                    .intern(&state)
                    .map_err(|e| format!("{label}: interning command target {state}: {e:?}"))?;
                mc_tick::behaviour::CommandProgram::SetBlock { offset, state }
            }
            mc_tick::vanilla::ParsedCommand::Fill { a, b, state } => {
                let state = sim
                    .registry_mut()
                    .intern(&state)
                    .map_err(|e| format!("{label}: interning command target {state}: {e:?}"))?;
                mc_tick::behaviour::CommandProgram::Fill { a, b, state }
            }
            mc_tick::vanilla::ParsedCommand::Summon { kind, offset, fuse } => {
                // Leaked once per build, like the retype's item id.
                mc_tick::behaviour::CommandProgram::Summon {
                    kind: Box::leak(kind.into_boxed_str()),
                    offset,
                    fuse,
                }
            }
            mc_tick::vanilla::ParsedCommand::RetypeNearestItem { radius, item } => {
                // Leaked once per build: programs are build-time config and
                // the id must live as long as the (Copy) program does.
                mc_tick::behaviour::CommandProgram::RetypeNearestItem {
                    radius,
                    item: Box::leak(item.into_boxed_str()),
                }
            }
        };
        sim.set_command(*pos, program);
    }
    mc_tick::intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        mc_tick::register_all_at(sim.registry_mut(), &mut table, hash_origin);
        *sim.behaviours_mut() = table;
    }
    // The case's own inert assertions, after vanilla registration and before
    // the unknown sweep: every matching interned state (any property set)
    // becomes explicitly inert, on the author's authority.
    if !extra_inert.is_empty() {
        let ids: Vec<mc_tick::StateId> = (0..sim.registry().len() as u16)
            .map(mc_tick::StateId)
            .filter(|id| {
                sim.registry().descriptor(*id).is_some_and(|d| {
                    let name = d.split('[').next().unwrap_or(d);
                    extra_inert.iter().any(|n| n == name)
                })
            })
            .collect();
        for id in ids {
            sim.behaviours_mut()
                .register(id, Box::new(mc_tick::Inert::new("case-inert")));
        }
    }
    if let Some(report) = sim.unknown_report() {
        return Err(format!(
            "{label}: every block must have behaviour, or this runs a partially-simulated \
             world — {report}"
        ));
    }
    {
        let (physics, fluids, lava, rails) = mc_tick::vanilla::environment_tables(sim.registry());
        let (solidity, frictions, heights, webs) = physics;
        sim.set_physics_tables(solidity, frictions, heights, webs);
        let (water_kinds, bubble_kinds) = fluids;
        sim.set_fluid_tables(water_kinds, bubble_kinds);
        sim.set_lava_table(lava);
        let (rail_kinds, rail_conductors) = rails;
        sim.set_rail_tables(rail_kinds, rail_conductors);
    }
    for spawned in &structure.entities {
        match spawned {
            mc_tick::structure::SpawnedEntity::Item(item) => {
                sim.spawn_authored_item(item);
            }
            mc_tick::structure::SpawnedEntity::Minecart(cart) => {
                let vehicle = sim.spawn_authored_minecart(cart, None);
                for rider in &cart.passengers {
                    sim.spawn_authored_rider(vehicle, rider)
                        .map_err(|e| format!("{label}: {e}"))?;
                }
            }
            mc_tick::structure::SpawnedEntity::FurnaceMinecart(cart) => {
                sim.spawn_authored_furnace_minecart(cart, None)
                    .map_err(|e| format!("{label}: {e}"))?;
            }
            mc_tick::structure::SpawnedEntity::Body(body) => {
                let vehicle = sim
                    .spawn_authored_body(body)
                    .map_err(|e| format!("{label}: {e}"))?;
                for rider in &body.passengers {
                    sim.spawn_authored_rider(vehicle, rider)
                        .map_err(|e| format!("{label}: {e}"))?;
                }
            }
            mc_tick::structure::SpawnedEntity::Arrow(arrow) => {
                sim.spawn_authored_arrow(arrow);
            }
            mc_tick::structure::SpawnedEntity::WindCharge(wc) => {
                sim.spawn_authored_wind_charge(wc);
            }
        }
    }
    sim.bind_creaking_hearts(structure)
        .map_err(|e| format!("{label}: {e}"))?;
    let palette_is_ticker: Vec<bool> = structure
        .palette
        .iter()
        .map(|desc| {
            sim.registry()
                .get(desc)
                .and_then(|s| sim.behaviours().get(s))
                .is_some_and(|b| b.ticks_as_block_entity())
        })
        .collect();
    if palette_is_ticker.iter().any(|&t| t) {
        for (pos, entry) in &structure.blocks {
            if palette_is_ticker[*entry] {
                sim.add_block_entity_ticker(*pos);
            }
        }
    }
    let order = structure.placement_order(
        mc_tick::vanilla::is_collision_full_cube,
        mc_tick::vanilla::has_dynamic_shape,
    );
    if settle == SettleMode::InWorld {
        sim.order_loaded_tickers(structure, hash_origin);
    } else {
        sim.place_on_place(&order);
    }
    if settle == SettleMode::Placement {
        sim.settle_with_order(&order);
    }
    sim.record();
    Ok(sim)
}

/// How a run reports, beyond pass/fail.
pub struct RunOptions {
    /// On failure, how many ticks of recorded block changes to include before
    /// the first failing tick. Diagnostics only — never part of pass/fail.
    pub trace_window: u64,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self { trace_window: 2 }
    }
}

/// One case's verdict, with the numbers a grid wants beside it.
pub struct CaseResult {
    /// `case.name`.
    pub name: String,
    /// The horizon the case ran to (its highest action or check tick).
    pub ticks: u64,
    /// Wall-clock for build + run.
    pub wall: std::time::Duration,
    /// `Err` is the multi-line human report, one line per missed check.
    pub outcome: Result<(), String>,
}

/// Wire `structure`, run `case`, and report the verdict with timing.
pub fn run_with(
    structure: &Structure,
    case: &Case,
    motion_data_version: Option<i32>,
    options: &RunOptions,
) -> CaseResult {
    let start = std::time::Instant::now();
    let (ticks, outcome) = run_inner(
        structure,
        case,
        motion_data_version,
        options,
        Engine::Interpreted,
        0,
        &mut |_, _| {},
    );
    CaseResult {
        name: case.name.clone(),
        ticks,
        wall: start.elapsed(),
        outcome,
    }
}

/// Wire `structure`, run `case`, and report every check that failed.
///
/// `Err` is a multi-line human report, not a single sentence: a scenario that
/// misses in four places should say so once rather than four runs later.
pub fn run(
    structure: &Structure,
    case: &Case,
    motion_data_version: Option<i32>,
) -> Result<(), String> {
    run_with(structure, case, motion_data_version, &RunOptions::default()).outcome
}

/// The block id of redstone dust.
pub(crate) const DUST: &str = "minecraft:redstone_wire";

/// Which of mc-tick's execution paths runs a case. All of them must agree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    /// The reference tick loop.
    Interpreted,
    /// The same `Simulation`, free to promote itself to its compiled tick
    /// engine. Needs the `compiled` feature.
    Compiled,
    /// Cranelift machine code: a `NativeTickGraph` for a build that is all
    /// static logic, a `HybridTickGraph` for one that moves. Needs the `jit`
    /// feature, and takes no action but `use`.
    Jit,
}

impl Engine {
    /// Whether this engine keeps dust strengths up to date in the world. The
    /// JIT folds dust into its gate graph and never writes it back, so there
    /// dust is neither checked nor compared.
    pub fn shows_dust(self) -> bool {
        self != Self::Jit
    }
}

/// [`run`] on a chosen [`Engine`], showing `observe` the world after setup
/// (tick 0) and after every tick that follows, up to at least `horizon`.
///
/// The compiled engines stand down while a change log is recorded, so on them
/// nothing is: `changes` checks, `events` and the failure report's event log
/// are skipped. Compare their observations with an interpreted run's instead.
pub fn run_observed(
    structure: &Structure,
    case: &Case,
    motion_data_version: Option<i32>,
    engine: Engine,
    horizon: u64,
    observe: &mut dyn FnMut(u64, &Simulation),
) -> Result<(), String> {
    let options = RunOptions::default();
    run_inner(
        structure,
        case,
        motion_data_version,
        &options,
        engine,
        horizon,
        observe,
    )
    .1
}

/// A simulation plus whatever compiled engine is driving part of it.
struct Driver {
    sim: Simulation,
    #[cfg(feature = "jit")]
    jit: Option<Jit>,
}

#[cfg(feature = "jit")]
enum Jit {
    Native(Box<mc_tick_jit::NativeTickGraph>),
    Hybrid(Box<mc_tick_jit::HybridTickGraph>),
}

/// More gates than any plot has: everything is worth native code.
#[cfg(feature = "jit")]
const JIT_NODES: usize = 4096;

#[cfg(feature = "jit")]
impl Jit {
    fn compile(sim: &Simulation) -> Result<Self, String> {
        // The hybrid turns away builds with nothing dynamic in them, and those
        // are exactly the ones the pure graph takes.
        let hybrid = mc_tick_jit::HybridTickGraph::compile(sim, JIT_NODES);
        let refused = match hybrid {
            Ok(graph) => return Ok(Self::Hybrid(Box::new(graph))),
            Err(e) => e.to_string(),
        };
        if !refused.contains("no dynamic seeds") {
            return Err(format!("not JIT-eligible: {refused}"));
        }
        mc_tick_jit::TickGraph::compile(sim)
            .and_then(|graph| mc_tick_jit::NativeTickGraph::compile(graph, JIT_NODES))
            .map(|graph| Self::Native(Box::new(graph)))
            .map_err(|e| format!("not JIT-eligible: {e}"))
    }

    fn click(&mut self, sim: &mut Simulation, pos: Pos) -> Result<(), String> {
        match self {
            Self::Native(graph) => {
                graph
                    .use_block(pos)
                    .map_err(|e| format!("not JIT-eligible: {e}"))?;
                graph.sync_to_sim(sim);
            }
            Self::Hybrid(graph) => {
                graph.use_block(sim, pos);
                graph.sync_to_sim(sim);
            }
        }
        Ok(())
    }

    /// One tick, then bring `sim`'s world up to date. False once the graph has
    /// handed the build back to the interpreter.
    fn step(&mut self, sim: &mut Simulation) -> bool {
        match self {
            Self::Native(graph) => {
                graph.step();
                graph.sync_to_sim(sim);
                true
            }
            Self::Hybrid(graph) => {
                let outcome = graph.run_sim(sim, 1, false);
                graph.sync_to_sim(sim);
                !matches!(outcome, mc_tick_jit::HybridStepOutcome::Bailed(_))
            }
        }
    }
}

impl Driver {
    fn new(mut sim: Simulation, engine: Engine) -> Result<Self, String> {
        if engine != Engine::Interpreted {
            sim.discard_recording();
        }
        #[cfg(feature = "jit")]
        let jit = (engine == Engine::Jit)
            .then(|| Jit::compile(&sim))
            .transpose()?;
        #[cfg(not(feature = "jit"))]
        if engine == Engine::Jit {
            return Err("built without the `jit` feature".to_string());
        }
        #[cfg(not(feature = "compiled"))]
        if engine == Engine::Compiled {
            return Err("built without the `compiled` feature".to_string());
        }
        Ok(Self {
            sim,
            #[cfg(feature = "jit")]
            jit,
        })
    }

    fn step(&mut self) {
        #[cfg(feature = "jit")]
        if let Some(jit) = &mut self.jit {
            if !jit.step(&mut self.sim) {
                self.jit = None;
            }
            return;
        }
        self.sim.step();
    }

    fn act(&mut self, action: &crate::spec::Action, label: &str) -> Result<(), String> {
        let tick = action.tick;
        let pos = |p: [i32; 3]| Pos::new(p[0], p[1], p[2]);
        let kinds = [
            action.use_pos.is_some(),
            action.place.is_some(),
            action.insert.is_some(),
            action.drop.is_some(),
            action.stand.is_some(),
            action.arrow.is_some(),
            action.wind_charge.is_some(),
        ];
        if kinds.iter().filter(|set| **set).count() != 1
            || action.place.is_some() != action.state.is_some()
        {
            return Err(format!(
                "{label}: tick {tick}: an action is exactly one of \"use\", \"place\"+\"state\", \
                 \"insert\", \"drop\", \"stand\", \"arrow\" and \"wind_charge\""
            ));
        }
        #[cfg(feature = "jit")]
        if let Some(jit) = &mut self.jit {
            let Some(p) = action.use_pos else {
                return Err("not JIT-eligible: it only takes \"use\" actions".to_string());
            };
            return jit.click(&mut self.sim, pos(p));
        }
        let sim = &mut self.sim;
        if let Some(p) = action.use_pos {
            sim.use_block(pos(p));
        } else if let (Some(p), Some(descriptor)) = (action.place, &action.state) {
            let state = sim
                .registry_mut()
                .intern(descriptor)
                .map_err(|e| format!("{label}: interning {descriptor}: {e:?}"))?;
            sim.place_block(pos(p), state);
        } else if let Some(stack) = &action.insert {
            // A container the save lists no items for has no inventory yet.
            let state = sim
                .registry()
                .descriptor(sim.world().get(pos(stack.at)))
                .unwrap_or_default();
            let slots = mc_tick::vanilla::container_slots(state.split('[').next().unwrap_or(state));
            let mut inventory = match (sim.inventory(pos(stack.at)), slots) {
                (Some(inventory), _) => inventory.clone(),
                (None, Some(slots)) => mc_tick::Inventory {
                    slots,
                    stacks: Vec::new(),
                    blocked_slots: 0,
                },
                (None, None) => {
                    return Err(format!(
                        "{label}: tick {tick}: no container at {:?}",
                        stack.at
                    ))
                }
            };
            inventory.stacks.retain(|s| s.slot != stack.slot);
            if stack.count > 0 {
                inventory.stacks.push(mc_tick::ItemStack {
                    slot: stack.slot,
                    id: stack.id.clone(),
                    count: stack.count,
                    contents: None,
                });
                inventory.stacks.sort_by_key(|s| s.slot);
            }
            sim.set_inventory(pos(stack.at), inventory);
            sim.notify_comparator_output_changed(pos(stack.at));
        } else if let Some(stack) = &action.drop {
            sim.spawn_item((stack.id.clone(), stack.count), stack.at, [0.0; 3], 10);
        } else if let Some([x, y, z]) = action.stand {
            let feet = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
            sim.spawn_frozen_entity("minecraft:armor_stand".to_string(), feet)
                .map_err(|e| format!("{label}: tick {tick}: {e}"))?;
        } else if let Some(arrow) = &action.arrow {
            sim.spawn_arrow(arrow.at, arrow.motion, arrow.owner);
        } else if let Some(wc) = &action.wind_charge {
            let kind = match wc.kind.as_str() {
                "wind_charge" | "minecraft:wind_charge" => "minecraft:wind_charge",
                "breeze_wind_charge" | "minecraft:breeze_wind_charge" => {
                    "minecraft:breeze_wind_charge"
                }
                other => {
                    return Err(format!(
                        "{label}: tick {tick}: unknown wind_charge kind {other:?}"
                    ));
                }
            };
            sim.spawn_wind_charge(kind, wc.at, wc.motion, None);
        }
        Ok(())
    }
}

fn run_inner(
    structure: &Structure,
    case: &Case,
    motion_data_version: Option<i32>,
    options: &RunOptions,
    engine: Engine,
    min_horizon: u64,
    observe: &mut dyn FnMut(u64, &Simulation),
) -> (u64, Result<(), String>) {
    let label = &case.name;
    let hash_origin = Pos::new(case.origin[0], case.origin[1], case.origin[2]);
    let action_states: Vec<String> = case
        .actions
        .iter()
        .filter_map(|a| a.state.clone())
        .collect();
    let mut sim = match try_build_sim(
        structure,
        hash_origin,
        case.settle,
        &action_states,
        &case.inert,
        motion_data_version,
        label,
    ) {
        Ok(sim) => sim,
        Err(report) => return (0, Err(report)),
    };
    if let Some(seed) = case.seed {
        sim.set_rng_seed(seed);
    }
    sim.set_random_ticks(case.random_ticks);
    // Setup ticks: placement transients play out off the record, exactly as
    // gametest `setup_ticks` do. Recorded ticks keep counting from the sim's
    // own clock, so everything below reads through `tick_base`.
    let tick_base = case.setup;
    if case.setup > 0 {
        for _ in 0..case.setup {
            sim.step();
            if let Some(detail) = sim.refusal() {
                return (sim.tick_count(), Err(format!("{label} setup: {detail}")));
            }
        }
        sim.record();
        // Re-arm accept test blocks that latched during setup: placement
        // transients (an observer's placement pulse crossing the accept
        // wiring) can fire them before the test begins, and vanilla only
        // counts an accept once the test is running. The silent world write
        // keeps the reset out of the recorded log and out of the update
        // graph both.
        let rearm: Vec<(Pos, mc_tick::StateId)> = sim
            .world()
            .iter_non_air()
            .filter_map(|(pos, id)| {
                let descriptor = sim.registry().descriptor(id)?;
                if descriptor.split('[').next() != Some("minecraft:test_block")
                    || !descriptor.contains("fired=true")
                {
                    return None;
                }
                let unfired = descriptor.replace("fired=true", "fired=false");
                sim.registry().get(&unfired).map(|state| (pos, state))
            })
            .collect();
        if !rearm.is_empty() {
            let (_, world) = sim.registry_and_world_mut();
            for (pos, state) in rearm {
                world.set(pos, state);
            }
        }
    }

    let initial = snapshot(&sim);
    let mut driver = match Driver::new(sim, engine) {
        Ok(driver) => driver,
        Err(why) => return (0, Err(format!("{label}: {why}"))),
    };
    let logged = engine == Engine::Interpreted;
    observe(0, &driver.sim);
    let mut at_tick: BTreeMap<u64, Snapshot> = BTreeMap::new();
    let horizon = case
        .actions
        .iter()
        .map(|a| a.tick)
        .chain(case.checks.iter().map(|c| c.tick))
        .chain([min_horizon])
        .max()
        .unwrap_or(0);

    // The rest may bail early (a malformed check, an impossible action); the
    // closure keeps `?` working while the horizon still reaches the caller.
    let outcome = (|| -> Result<(), String> {
        // `peak-fill` watches its cells on every tick, so its cell lists are parsed
        // once up front — a typo in one should fail before the run, not after it.
        let mut watched: Vec<(usize, Vec<Pos>, usize)> = Vec::new();
        for (index, check) in case.checks.iter().enumerate() {
            if check.expect != Expect::PeakFill {
                continue;
            }
            let cells = check
                .cells
                .as_ref()
                .ok_or_else(|| format!("{label}: \"peak-fill\" needs a \"cells\" list"))?;
            let parsed: Vec<Pos> = cells
                .iter()
                .map(|key| parse_pos(key).map_err(|e| format!("{label}: {e}")))
                .collect::<Result<_, _>>()?;
            watched.push((index, parsed, 0));
        }

        let mut failures: Vec<String> = Vec::new();
        // For the diagnostic dump: the first tick that pushed a failure.
        let mut first_failing_tick: Option<u64> = None;
        for tick in 0..=horizon {
            let failures_before = failures.len();
            for (_, cells, peak) in watched.iter_mut() {
                let filled = cells
                    .iter()
                    .filter(|pos| cell_filled(&driver.sim, **pos))
                    .count();
                *peak = (*peak).max(filled);
            }
            // Checks first: a check at T sees the world after exactly T ticks,
            // before any action scheduled at T fires.
            for (index, check) in case
                .checks
                .iter()
                .enumerate()
                .filter(|(_, c)| c.tick == tick)
            {
                let now = snapshot(&driver.sim);
                at_tick.entry(tick).or_insert_with(|| now.clone());
                let (want, got) = match check.expect {
                    Expect::Initial => (
                        restrict(&initial, check.region),
                        restrict(&now, check.region),
                    ),
                    Expect::Changed => {
                        if restrict(&initial, check.region) == restrict(&now, check.region) {
                            failures.push(format!(
                            "{label}: tick {tick}: expected the world to have changed from initial, but it is identical"
                        ));
                        }
                        continue;
                    }
                    Expect::SameAs => {
                        let reference_tick = check.as_tick.ok_or_else(|| {
                            format!("{label}: tick {tick}: \"same-as\" needs \"as_tick\"")
                        })?;
                        let reference = at_tick.get(&reference_tick).ok_or_else(|| {
                            format!(
                                "{label}: tick {tick}: as_tick {reference_tick} has no snapshot — \
                             it must be an earlier check's tick"
                            )
                        })?;
                        (
                            restrict(reference, check.region),
                            restrict(&now, check.region),
                        )
                    }
                    Expect::Blocks => {
                        let blocks = check.blocks.as_ref().ok_or_else(|| {
                            format!("{label}: tick {tick}: \"blocks\" needs a \"blocks\" map")
                        })?;
                        for (key, want) in blocks {
                            if !engine.shows_dust() && want.starts_with(DUST) {
                                continue;
                            }
                            let pos =
                                parse_pos(key).map_err(|e| format!("{label}: tick {tick}: {e}"))?;
                            let got = now.get(&pos).map(String::as_str).unwrap_or("minecraft:air");
                            if !state_matches(want, got) {
                                failures.push(format!(
                                    "{label}: tick {tick}: at {key}: expected {want}, got {got}"
                                ));
                            }
                        }
                        continue;
                    }
                    Expect::Items => {
                        let want = check.items.clone().ok_or_else(|| {
                            format!("{label}: tick {tick}: \"items\" needs an \"items\" map")
                        })?;
                        let mut got: BTreeMap<String, u32> = BTreeMap::new();
                        for (pos, inventory) in driver.sim.inventories() {
                            if in_region(*pos, check.region) {
                                for stack in inventory.stacks.iter().filter(|s| s.count > 0) {
                                    *got.entry(stack.id.clone()).or_default() +=
                                        u32::from(stack.count);
                                }
                            }
                        }
                        if got != want {
                            failures.push(format!(
                                "{label}: tick {tick}: expected items {want:?}, got {got:?}"
                            ));
                        }
                        continue;
                    }
                    Expect::Entities => {
                        let expects = check.entities.as_ref().ok_or_else(|| {
                            format!("{label}: tick {tick}: \"entities\" needs an \"entities\" list")
                        })?;
                        for expect in expects {
                            let inside = |pos: [f64; 3], region: [[i32; 3]; 2]| {
                                (0..3).all(|i| {
                                    pos[i] >= f64::from(region[0][i])
                                        && pos[i] < f64::from(region[1][i] + 1)
                                })
                            };
                            let carries = |entity_id: u32| {
                                let held = driver.sim.item_contents(entity_id).unwrap_or(&[]);
                                let listed = match &expect.with_contents {
                                    None => true,
                                    Some(wanted) => wanted.iter().all(|w| {
                                        held.iter().any(|s| s.id == w.id && s.count == w.count)
                                    }),
                                };
                                let empty = match expect.empty_contents {
                                    Some(true) => held.iter().all(|s| s.count == 0),
                                    _ => true,
                                };
                                listed && empty
                            };
                            let (found, total) = match (&expect.item, &expect.kind) {
                            (Some(item), None) => driver.sim
                                .item_entities()
                                .iter()
                                .filter(|e| {
                                    !e.removed
                                        && e.item.0 == *item
                                        && inside(e.pos, expect.region)
                                        && carries(e.id)
                                })
                                .fold((0usize, 0u32), |(n, t), e| {
                                    (n + 1, t + u32::from(e.item.1))
                                }),
                            (None, Some(kind)) => (
                                driver.sim.minecarts()
                                    .iter()
                                    .filter(|c| {
                                        !c.removed && c.kind == *kind && inside(c.pos, expect.region)
                                    })
                                    .count(),
                                0,
                            ),
                            _ => {
                                return Err(format!(
                                    "{label}: tick {tick}: an entity expectation is either \"item\" or \"kind\""
                                ))
                            }
                        };
                            let ok = match expect.count {
                                Some(count) => found == count,
                                None => found > 0 || expect.items_total == Some(0),
                            };
                            if !ok {
                                let what = expect
                                    .item
                                    .as_deref()
                                    .or(expect.kind.as_deref())
                                    .unwrap_or("?");
                                failures.push(format!(
                                "{label}: tick {tick}: expected {} {what} in {:?}, found {found}",
                                expect.count.map_or("at least 1".to_string(), |c| c.to_string()),
                                expect.region,
                            ));
                            }
                            if let Some(want_total) = expect.items_total {
                                if total != want_total {
                                    let what = expect.item.as_deref().unwrap_or("?");
                                    failures.push(format!(
                                    "{label}: tick {tick}: expected {want_total} {what} in total in {:?}, found {total} across {found} entities",
                                    expect.region,
                                ));
                                }
                            }
                        }
                        continue;
                    }
                    Expect::Air => {
                        let region = check.region.ok_or_else(|| {
                            format!("{label}: tick {tick}: \"air\" needs a \"region\"")
                        })?;
                        let blocking = restrict(&now, Some(region));
                        if !blocking.is_empty() {
                            let mut lines: Vec<String> = blocking
                                .iter()
                                .map(|(p, d)| format!("  {p:?}: {d}"))
                                .collect();
                            lines.truncate(diff_limit());
                            failures.push(format!(
                                "{label}: tick {tick}: expected region air, found {} blocks:\n{}",
                                blocking.len(),
                                lines.join("\n")
                            ));
                        }
                        continue;
                    }
                    Expect::Quiescent => {
                        if !driver.sim.is_quiescent() {
                            failures.push(format!(
                                "{label}: tick {tick}: expected the machine to be at rest, but \
                             something is still pending — this run has not finished"
                            ));
                        }
                        continue;
                    }
                    Expect::EntityCount => {
                        let got = driver.sim.entity_bodies().len();
                        if let Some(why) = check_bounds(check, "the entity count", got) {
                            failures.push(format!("{label}: tick {tick}: {why}"));
                        }
                        continue;
                    }
                    Expect::Changes if !logged => continue,
                    Expect::Changes => {
                        let got = driver.sim.recorded().len();
                        if let Some(why) = check_bounds(check, "the block-change count", got) {
                            failures.push(format!("{label}: tick {tick}: {why}"));
                        }
                        continue;
                    }
                    Expect::Fill => {
                        let cells = check.cells.as_ref().ok_or_else(|| {
                            format!("{label}: tick {tick}: \"fill\" needs a \"cells\" list")
                        })?;
                        let mut filled = 0usize;
                        let mut detail: Vec<String> = Vec::new();
                        for key in cells {
                            let pos =
                                parse_pos(key).map_err(|e| format!("{label}: tick {tick}: {e}"))?;
                            match now.get(&pos) {
                                Some(descriptor) => {
                                    filled += 1;
                                    detail.push(format!("  {key}: {descriptor}"));
                                }
                                None => detail.push(format!("  {key}: air")),
                            }
                        }
                        if let Some(why) = check_bounds(
                            check,
                            &format!("the fill of {} cells", cells.len()),
                            filled,
                        ) {
                            detail.truncate(diff_limit());
                            failures.push(format!(
                                "{label}: tick {tick}: {why}\n{}",
                                detail.join("\n")
                            ));
                        }
                        continue;
                    }
                    Expect::PeakFill => {
                        let (_, cells, peak) = watched
                            .iter()
                            .find(|(i, _, _)| *i == index)
                            .expect("every peak-fill check is watched");
                        if let Some(why) = check_bounds(
                            check,
                            &format!("the widest the {} cells ever got", cells.len()),
                            *peak,
                        ) {
                            failures.push(format!("{label}: tick {tick}: {why}"));
                        }
                        continue;
                    }
                    Expect::MinEntityY => {
                        let floor = check.y.ok_or_else(|| {
                            format!("{label}: tick {tick}: \"min-entity-y\" needs a \"y\"")
                        })?;
                        if let Some(low) = min_entity_y(&driver.sim) {
                            if low < floor {
                                failures.push(format!(
                                    "{label}: tick {tick}: an entity sits at y={low}, below the \
                                 y={floor} floor — something left through the bottom"
                                ));
                            }
                        }
                        continue;
                    }
                    Expect::Riders => {
                        let kind = check.kind.as_ref().ok_or_else(|| {
                            format!("{label}: tick {tick}: \"riders\" needs a \"kind\"")
                        })?;
                        let want_seats = check.seats.as_ref().ok_or_else(|| {
                            format!("{label}: tick {tick}: \"riders\" needs a \"seats\" list")
                        })?;
                        let mut seats: Vec<f64> = Vec::new();
                        for (_, got_kind, pos) in driver.sim.riders() {
                            if &got_kind != kind {
                                failures.push(format!(
                                "{label}: tick {tick}: expected only {kind} riders, found {got_kind}"
                            ));
                                continue;
                            }
                            seats.push(pos[1]);
                        }
                        seats.sort_by(f64::total_cmp);
                        if seats.len() != want_seats.len()
                            || seats
                                .iter()
                                .zip(want_seats)
                                .any(|(a, b)| (a - b).abs() > 1.0e-9)
                        {
                            failures.push(format!(
                            "{label}: tick {tick}: expected {kind} seats {want_seats:?}, got {seats:?}"
                        ));
                        }
                        continue;
                    }
                };
                let mut lines = diff(&want, &got);
                if !lines.is_empty() {
                    let total = lines.len();
                    lines.truncate(diff_limit());
                    failures.push(format!(
                        "{label}: tick {tick}: {total} blocks differ:\n{}",
                        lines.join("\n")
                    ));
                }
            }
            for action in case.actions.iter().filter(|a| a.tick == tick) {
                driver.act(action, label)?;
            }
            if failures.len() > failures_before {
                first_failing_tick.get_or_insert(tick);
            }
            if tick < horizon {
                driver.step();
                observe(tick + 1, &driver.sim);
                if let Some(detail) = driver.sim.refusal() {
                    first_failing_tick.get_or_insert(tick);
                    return Err(format!("{label} tick {tick}: {detail}"));
                }
            }
        }

        // Opt-in event assertions, against the whole recorded change log. They run
        // after the loop because `recorded()` persists everything with its tick.
        for expect in case.events.iter().filter(|_| logged) {
            if expect.kind != "block-changed" {
                failures.push(format!(
                "{label}: event kind {:?} is not one this runner understands (only \"block-changed\")",
                expect.kind
            ));
                continue;
            }
            let descriptor = |id| driver.sim.registry().descriptor(id).unwrap_or("<unknown>");
            let matched = driver
                .sim
                .recorded()
                .iter()
                .filter(|c| expect.tick.is_none_or(|t| c.tick == t + tick_base))
                .filter(|c| expect.after.is_none_or(|a| c.tick >= a + tick_base))
                .filter(|c| {
                    expect
                        .pos
                        .is_none_or(|p| c.pos == Pos::new(p[0], p[1], p[2]))
                })
                .filter(|c| {
                    expect
                        .from
                        .as_deref()
                        .is_none_or(|w| state_matches(w, descriptor(c.from)))
                })
                .filter(|c| {
                    expect
                        .to
                        .as_deref()
                        .is_none_or(|w| state_matches(w, descriptor(c.to)))
                })
                .count();
            let what = format!(
                "the count of block-changed events{}{}{}{}{}",
                expect
                    .tick
                    .map_or(String::new(), |t| format!(" at tick {t}")),
                expect
                    .after
                    .map_or(String::new(), |a| format!(" from tick {a} on")),
                expect.pos.map_or(String::new(), |p| format!(" at {p:?}")),
                expect
                    .from
                    .as_deref()
                    .map_or(String::new(), |w| format!(" from {w}")),
                expect
                    .to
                    .as_deref()
                    .map_or(String::new(), |w| format!(" to {w}")),
            );
            // All bounds absent means "it happened at least once".
            let at_least = if expect.count.is_none()
                && expect.at_least.is_none()
                && expect.at_most.is_none()
            {
                Some(1)
            } else {
                expect.at_least
            };
            if let Some(why) = bounds_of(expect.count, at_least, expect.at_most, &what, matched) {
                failures.push(format!("{label}: {why}"));
            }
        }

        // Diagnostics for every failure, opted into or not: the recorded block
        // changes around the first failing tick. This is the harness answering
        // "what actually happened" without a rerun.
        if !failures.is_empty() {
            let upto = first_failing_tick.unwrap_or(horizon);
            let from = upto.saturating_sub(options.trace_window);
            let mut log: Vec<String> = driver
                .sim
                .recorded()
                .iter()
                .filter(|c| c.tick >= from + tick_base && c.tick <= upto + tick_base)
                .map(|c| {
                    format!(
                        "  tick {}: {:?}: {} -> {}",
                        c.tick - tick_base,
                        c.pos,
                        driver
                            .sim
                            .registry()
                            .descriptor(c.from)
                            .unwrap_or("<unknown>"),
                        driver
                            .sim
                            .registry()
                            .descriptor(c.to)
                            .unwrap_or("<unknown>"),
                    )
                })
                .collect();
            let total = log.len();
            log.truncate(200);
            failures.push(format!(
                "{label}: event log, ticks {from}..={upto} ({total} block changes):\n{}",
                if log.is_empty() {
                    "  (none recorded)".to_string()
                } else {
                    log.join("\n")
                }
            ));
        }

        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("\n"))
        }
    })();
    (horizon, outcome)
}

/// Run every scenario a driver found, printing one line each, and fail once
/// with the names that missed.
///
/// `cases` is `(display name, runnable)`; the driver decides where scenarios
/// come from and how one is loaded, and this decides nothing except that a
/// suite reports all of its failures rather than the first.
pub fn report<F>(what: &str, cases: Vec<(String, F)>)
where
    F: FnOnce() -> Result<(), String>,
{
    assert!(!cases.is_empty(), "no {what} matched");
    let total = cases.len();
    let mut failed = Vec::new();
    for (name, run_it) in cases {
        match run_it() {
            Ok(()) => eprintln!("case {name} ... ok"),
            Err(report) => {
                eprintln!("case {name} ... FAILED\n{report}");
                failed.push(name);
            }
        }
    }
    assert!(
        failed.is_empty(),
        "{} of {total} {what} failed: {}",
        failed.len(),
        failed.join(", ")
    );
}
