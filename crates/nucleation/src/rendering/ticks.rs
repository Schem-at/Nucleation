//! Capture a simulation once, then stream its moving meshes to the existing
//! animation renderer. Positions in the plan use input schematic coordinates.
mod gif;
mod output;
mod shapes;

use crate::animation::{CameraPose, Frame, Pose};
use crate::meshing::{MeshConfig, MeshOutput, ResourcePackSource};
use crate::rendering::RenderConfig;
use crate::tick::{ApertureMeasurement, ApertureWatch, TickSettleMode};
use crate::{Entity, NbtValue, UniversalSchematic};
use mc_tick::{Bounds, MovingBlock, Pos, Simulation, StateId, StopReason};
pub use output::Playback;
use serde::{Deserialize, Serialize};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};

/// An interaction before tick `tick`. Omit state to use the block.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub tick: u64,
    pub pos: [i32; 3],
    pub state: Option<String>,
}

/// Absolute yaw (unwrapped degrees), pitch, zoom and relative pan XYZ.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraKey {
    pub tick: u64,
    pub values: [f32; 6],
}

/// Extra simulation actions beyond block `use` / `place` (containers, items,
/// armor stands, and live projectiles) so test runners and programmatic callers
/// can render full parity scenarios identically to `mc-test`.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ExtraAction {
    Insert {
        tick: u64,
        pos: [i32; 3],
        slot: u8,
        item: String,
        count: u8,
    },
    DropItem {
        tick: u64,
        at: [f64; 3],
        item: String,
        count: u8,
    },
    Stand {
        tick: u64,
        pos: [i32; 3],
    },
    Arrow {
        tick: u64,
        at: [f64; 3],
        #[serde(default)]
        motion: [f64; 3],
        #[serde(default)]
        owner: Option<[i32; 4]>,
    },
    WindCharge {
        tick: u64,
        at: [f64; 3],
        #[serde(default)]
        motion: [f64; 3],
        #[serde(default = "default_wind_charge_kind")]
        entity_kind: String,
    },
}

fn default_wind_charge_kind() -> String {
    "minecraft:wind_charge".into()
}

impl ExtraAction {
    fn tick(&self) -> u64 {
        match self {
            Self::Insert { tick, .. }
            | Self::DropItem { tick, .. }
            | Self::Stand { tick, .. }
            | Self::Arrow { tick, .. }
            | Self::WindCharge { tick, .. } => *tick,
        }
    }
}

/// Reproducible simulation inputs. Tick 0 follows the optional warmup.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TickPlan {
    pub ticks: u64,
    pub warmup: u64,
    pub seed: i64,
    /// When true, do not seed the RNG — match `mc-test`'s unseeded distribution-mean mode.
    #[serde(default)]
    pub unseeded: bool,
    pub settle: TickSettleMode,
    pub origin: Option<[i32; 3]>,
    pub actions: Vec<Action>,
    #[serde(default)]
    pub extra_actions: Vec<ExtraAction>,
    #[serde(default)]
    pub random_ticks: u8,
    pub aperture: Option<[[i32; 3]; 2]>,
    pub clear_ticks: u64,
}

impl Default for TickPlan {
    fn default() -> Self {
        Self {
            ticks: 100,
            warmup: 0,
            seed: 0,
            unseeded: false,
            settle: TickSettleMode::InWorld,
            origin: None,
            actions: vec![],
            extra_actions: vec![],
            random_ticks: 0,
            aperture: None,
            clear_ticks: 2,
        }
    }
}

/// Metadata shared by the CLI and the native bindings.
#[derive(Serialize)]
pub struct TickReport {
    pub ticks: u64,
    pub warmup: u64,
    pub quiescent: bool,
    pub input_origin: [i32; 3],
    pub world_origin: [i32; 3],
    pub frames: usize,
    pub fps: f64,
    pub tick_ms: f64,
    pub meshes: usize,
    pub spans: usize,
    pub entities: usize,
    pub aperture: Option<ApertureMeasurement>,
    pub camera_start: CameraPose,
    pub camera_end: CameraPose,
}

fn camera_at(keys: &[CameraKey], t: f64, base: &RenderConfig) -> CameraPose {
    let values = if keys.is_empty() {
        [base.yaw, base.pitch, base.zoom, 0.0, 0.0, 0.0]
    } else {
        let right = keys.partition_point(|k| k.tick as f64 <= t);
        if right == 0 {
            keys[0].values
        } else if right == keys.len() {
            keys[right - 1].values
        } else {
            let a = &keys[right - 1];
            let b = &keys[right];
            let f = ((t - a.tick as f64) / (b.tick - a.tick) as f64) as f32;
            std::array::from_fn(|i| a.values[i] + (b.values[i] - a.values[i]) * f)
        }
    };
    CameraPose {
        yaw: values[0] - base.yaw,
        pitch: values[1] - base.pitch,
        zoom: values[2] / base.zoom,
        target_offset: [values[3], values[4], values[5]],
    }
}

// One constant state span, or one engine-owned moving-block span. Pixel frames
// are never retained.
#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq)]
struct Key {
    pos: Pos,
    state: StateId,
    from: Pos,
    started: u64,
    lands: u64,
    kind: u8,
    extending: bool,
}
impl Key {
    fn block(pos: Pos, state: StateId) -> Self {
        Self {
            pos,
            state,
            from: pos,
            started: 0,
            lands: 0,
            kind: 0,
            extending: false,
        }
    }
    fn flight(m: MovingBlock, state: StateId, kind: u8) -> Self {
        Self {
            pos: m.to,
            state,
            from: m.from,
            started: m.started_on,
            lands: m.lands_on,
            kind,
            extending: m.extending,
        }
    }
}
struct Span {
    key: Key,
    start: u64,
    end: u64,
}
/// The spans of one block state in one cell. Equal blocks share a mesh, which
/// `offset` moves from the cell it was meshed in to this one: a machine that
/// travels needs no more meshes than one that stands still.
struct Placement {
    mesh: usize,
    offset: [f32; 3],
    spans: Vec<Span>,
}
#[derive(Default)]
struct RunVisuals {
    /// A span's `end` is only final once it has left `active`.
    spans: Vec<Span>,
    /// The spans showing at the last capture.
    active: HashMap<Key, usize>,
    /// The world at the last capture, so that the next one visits only the
    /// cells that changed since.
    world: Vec<StateId>,
    bounds: Option<Bounds>,
    /// The keys the last capture took from moving blocks.
    moving: Vec<Key>,
    entities: BTreeMap<(u8, u32), EntityTrack>,
    samples: usize,
}
struct EntityTrack {
    kind: String,
    item: Option<String>,
    size: [f64; 3],
    samples: BTreeMap<u64, [f64; 3]>,
    last_tick: u64,
}
/// Air is not drawn, and a block in motion is drawn from its move.
fn drawn_in_place(sim: &Simulation, state: StateId) -> bool {
    state != StateId::AIR
        && !sim
            .registry()
            .descriptor(state)
            .is_some_and(|d| d.split('[').next() == Some("minecraft:moving_piston"))
}

fn moving_keys(sim: &Simulation) -> Vec<Key> {
    let mut keys = Vec::new();
    for m in sim.moving_blocks() {
        if let Some(s) = m.remains {
            keys.push(Key::block(m.to, s));
        }
        keys.push(Key::flight(
            m,
            m.carried,
            if m.carried_short.is_some() { 1 } else { 3 },
        ));
        if let Some(s) = m.carried_short {
            keys.push(Key::flight(m, s, 2));
        }
    }
    keys.sort_by_key(|k| (k.pos, k.state.raw(), k.kind, k.started));
    keys
}

impl RunVisuals {
    fn visit(&mut self, key: Key, tick: u64) -> Result<(), String> {
        if !self.active.contains_key(&key) {
            if self.spans.len() >= 500_000 {
                return Err(
                    "Recording exceeds 500000 block spans. Use a smaller crop or shorter clip."
                        .into(),
                );
            }
            self.active.insert(key, self.spans.len());
            self.spans.push(Span {
                key,
                start: tick,
                end: tick + 1,
            });
        }
        Ok(())
    }

    fn capture(&mut self, sim: &Simulation, tick: u64) -> Result<(), String> {
        let drawn = |state| drawn_in_place(sim, state);
        // Everything that may have stopped showing since the last capture.
        let mut left = std::mem::take(&mut self.moving);
        let bounds = sim.world().bounds();
        let states = sim.world().raw_states();
        if self.bounds != Some(bounds) {
            left.extend(self.active.keys());
            self.world = vec![StateId::AIR; states.len()];
            self.bounds = Some(bounds);
        }
        // Few cells change in a tick, so compare whole runs before cells.
        // Storage order keeps the order of new spans deterministic.
        const RUN: usize = 64;
        let mut entered = Vec::new();
        for (run, (old, new)) in self.world.chunks_mut(RUN).zip(states.chunks(RUN)).enumerate() {
            if old == new {
                continue;
            }
            for (cell, (old, new)) in old.iter_mut().zip(new).enumerate() {
                if old == new {
                    continue;
                }
                if let Some(pos) = bounds.position_of(run * RUN + cell) {
                    if drawn(*old) {
                        left.push(Key::block(pos, *old));
                    }
                    if drawn(*new) {
                        entered.push(Key::block(pos, *new));
                    }
                }
                *old = *new;
            }
        }
        for key in entered {
            self.visit(key, tick)?;
        }
        let keys = moving_keys(sim);
        for &key in &keys {
            self.visit(key, tick)?;
        }
        let moving: HashSet<&Key> = keys.iter().collect();
        for key in left {
            let stays = moving.contains(&key)
                || (key.kind == 0 && drawn(key.state) && sim.world().get(key.pos) == key.state);
            if !stays {
                if let Some(i) = self.active.remove(&key) {
                    self.spans[i].end = tick;
                }
            }
        }
        self.moving = keys;
        let mut entities = Vec::new();
        for c in sim.minecarts().iter().filter(|c| !c.removed) {
            entities.push(((0u8, c.id), c.kind.clone(), None, c.pos, [0.98, 0.7, 0.98]));
        }
        for e in sim.item_entities().iter().filter(|e| !e.removed) {
            entities.push((
                (1u8, e.id),
                "minecraft:item".into(),
                Some(e.item.0.clone()),
                e.pos,
                [0.25; 3],
            ));
        }
        for e in sim.entity_bodies().iter().filter(|e| !e.is_minecart) {
            entities.push((
                (2u8, e.id),
                e.kind.clone(),
                None,
                [
                    (e.min[0] + e.max[0]) / 2.0,
                    e.min[1],
                    (e.min[2] + e.max[2]) / 2.0,
                ],
                std::array::from_fn(|i| e.max[i] - e.min[i]),
            ));
        }
        for a in sim.arrows().iter().filter(|a| !a.removed) {
            entities.push((
                (3u8, a.id),
                "minecraft:arrow".into(),
                None,
                [a.pos[0], a.pos[1] - 0.125, a.pos[2]],
                [0.45, 0.25, 0.45],
            ));
        }
        for w in sim.wind_charges().iter().filter(|w| !w.removed) {
            entities.push((
                (4u8, w.id),
                w.kind.clone(),
                None,
                [w.pos[0], w.pos[1] - 0.15625, w.pos[2]],
                [0.3125, 0.3125, 0.3125],
            ));
        }
        for (key, kind, item, pos, size) in entities {
            let track = self.entities.entry(key).or_insert_with(|| EntityTrack {
                kind,
                item,
                size,
                samples: BTreeMap::new(),
                last_tick: tick,
            });
            track.last_tick = tick;
            // A constant run needs just its first value. When movement resumes
            // the frame sampler uses the previous value until the last tick.
            if track.samples.last_key_value().map(|(_, p)| p) != Some(&pos) {
                if self.samples >= 1_000_000 {
                    return Err("Recording exceeds one million moving entity samples".into());
                }
                track.samples.insert(tick, pos);
                self.samples += 1;
            }
        }
        Ok(())
    }

    /// End the spans still showing at the last captured tick.
    fn finish(&mut self, last_tick: u64) {
        for (_, i) in self.active.drain() {
            self.spans[i].end = last_tick + 1;
        }
    }
}
fn frame_pose(span: &Span, state_tick: u64, t: f64) -> Option<Pose> {
    if state_tick < span.start || state_tick >= span.end {
        return None;
    }
    let mut pose = Pose::IDENTITY;
    if span.key.kind != 0 {
        let k = span.key;
        let span = k.lands.saturating_sub(k.started);
        let p = if span == 0 {
            1.0
        } else {
            ((t - k.started as f64) / span as f64).clamp(0.0, 1.0)
        };
        let short = if k.extending { p <= 0.5 } else { p >= 0.5 };
        if (k.kind == 1 && short) || (k.kind == 2 && !short) {
            return None;
        }
        pose.translate = [
            (k.from.x - k.pos.x) as f32 * (1.0 - p as f32),
            (k.from.y - k.pos.y) as f32 * (1.0 - p as f32),
            (k.from.z - k.pos.z) as f32 * (1.0 - p as f32),
        ];
    }
    Some(pose)
}

// Mesher region bounds describe block cells; vertices are block-centred and
// some models extend beyond their cell. Fit to geometry, then include every
// translated endpoint once before rendering so the camera never follows a
// changing per-frame silhouette.
fn fit_mesh_bounds(mesh: &mut MeshOutput) {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for p in mesh
        .opaque
        .positions
        .iter()
        .chain(&mesh.cutout.positions)
        .chain(&mesh.transparent.positions)
        .chain(
            mesh.greedy_materials
                .iter()
                .flat_map(|m| m.opaque.positions.iter().chain(&m.transparent.positions)),
        )
    {
        for axis in 0..3 {
            min[axis] = min[axis].min(p[axis]);
            max[axis] = max[axis].max(p[axis]);
        }
    }
    if min[0].is_finite() {
        mesh.bounds.min = min;
        mesh.bounds.max = max;
    }
}

// Entity meshing places models on integer cells. Restore the measured
// fractional feet position in the renderer’s block-centred coordinates.
fn align_entity(mesh: &mut MeshOutput, feet: [f64; 3]) {
    fit_mesh_bounds(mesh);
    let anchor = std::array::from_fn::<_, 3, _>(|i| {
        let lo = mesh.bounds.min[i];
        if i == 1 {
            lo
        } else {
            (lo + mesh.bounds.max[i]) * 0.5
        }
    });
    for vertex in mesh
        .opaque
        .positions
        .iter_mut()
        .chain(&mut mesh.cutout.positions)
        .chain(&mut mesh.transparent.positions)
        .chain(mesh.greedy_materials.iter_mut().flat_map(|m| {
            m.opaque
                .positions
                .iter_mut()
                .chain(&mut m.transparent.positions)
        }))
    {
        for i in 0..3 {
            vertex[i] += (feet[i] - 0.5) as f32 - anchor[i];
        }
    }
    fit_mesh_bounds(mesh);
}

fn cells_between(from: Pos, to: Pos) -> [f32; 3] {
    [
        (to.x - from.x) as f32,
        (to.y - from.y) as f32,
        (to.z - from.z) as f32,
    ]
}

fn include_translation(mesh: &mut MeshOutput, base: ([f32; 3], [f32; 3]), delta: [f32; 3]) {
    for axis in 0..3 {
        mesh.bounds.min[axis] = mesh.bounds.min[axis].min(base.0[axis] + delta[axis]);
        mesh.bounds.max[axis] = mesh.bounds.max[axis].max(base.1[axis] + delta[axis]);
    }
}

fn world_origin(source: &UniversalSchematic, plan: &TickPlan) -> [i32; 3] {
    let (x, y, z) = source
        .simulation_origin()
        .unwrap_or_else(|| source.get_bounding_box().min);
    plan.origin.unwrap_or([x, y, z])
}

fn simulate(
    source: &UniversalSchematic,
    o: &TickPlan,
) -> Result<
    (
        Simulation,
        RunVisuals,
        [i32; 3],
        Option<ApertureMeasurement>,
    ),
    String,
> {
    if !(1..=100_000).contains(&o.ticks) || o.warmup > 100_000 {
        return Err("Expected 1..100000 ticks and at most 100000 warmup ticks".into());
    }
    let bb = source.get_bounding_box();
    let offset = [bb.min.0, bb.min.1, bb.min.2];
    let local = |p: [i32; 3]| -> Result<Pos, String> {
        Ok(Pos::new(
            p[0].checked_sub(offset[0]).ok_or("X overflow")?,
            p[1].checked_sub(offset[1]).ok_or("Y overflow")?,
            p[2].checked_sub(offset[2]).ok_or("Z overflow")?,
        ))
    };
    let [x, y, z] = world_origin(source, o);
    let extra: Vec<_> = o
        .actions
        .iter()
        .filter_map(|a| a.state.as_deref())
        .collect();
    let mut sim = crate::tick::from_schematic(source, o.settle, Pos::new(x, y, z), &extra)
        .map_err(|e| e.to_string())?;
    if sim.world().bounds().volume().saturating_mul(o.ticks + 1) > 500_000_000 {
        return Err(
            "Recording exceeds 500 million cell visits. Use a smaller crop or shorter clip.".into(),
        );
    }
    for name in &extra {
        let state = sim
            .registry()
            .get(name)
            .ok_or_else(|| format!("Unregistered action state {name}"))?;
        if state != StateId::AIR && sim.behaviours().get(state).is_none() {
            return Err(format!("Action block has no simulation behaviour: {name}"));
        }
    }
    if !o.unseeded {
        sim.set_rng_seed(o.seed);
    }
    if o.random_ticks > 0 {
        sim.set_random_ticks(o.random_ticks);
    }
    sim.discard_recording();
    let mut actions: Vec<_> = o.actions.iter().collect();
    actions.sort_by_key(|a| a.tick);
    if actions.last().is_some_and(|a| a.tick >= o.ticks) {
        return Err("Actions must precede the end tick".into());
    }
    let mut extra_actions: Vec<_> = o.extra_actions.iter().collect();
    extra_actions.sort_by_key(|a| a.tick());
    if extra_actions.last().is_some_and(|a| a.tick() >= o.ticks) {
        return Err("Extra actions must precede the end tick".into());
    }
    let mut actions = actions.into_iter().peekable();
    let mut extra_actions = extra_actions.into_iter().peekable();
    if o.warmup > 0 && sim.run(o.warmup) != StopReason::Completed {
        return Err(sim
            .refusal()
            .unwrap_or("Simulation halted during warmup")
            .into());
    }
    let mut watch = if let Some([a, b]) = o.aperture {
        if o.clear_ticks > o.ticks {
            return Err("Clear interval exceeds recording".into());
        }
        Some(ApertureWatch::new(
            &sim,
            Bounds::new(local(a)?, local(b)?),
            o.clear_ticks,
        )?)
    } else {
        None
    };
    let mut visuals = RunVisuals::default();
    visuals.capture(&sim, 0)?;
    for tick in 0..o.ticks {
        while let Some(a) = actions.next_if(|a| a.tick == tick) {
            let p = local(a.pos)?;
            if !sim.world().bounds().contains(p) {
                return Err(format!(
                    "Action at {:?} is outside simulation bounds",
                    a.pos
                ));
            }
            if let Some(s) = &a.state {
                let state = sim
                    .registry()
                    .get(s)
                    .ok_or_else(|| format!("Unregistered action state {s}"))?;
                sim.place_block(p, state);
            } else {
                sim.use_block(p);
            }
        }
        while let Some(ea) = extra_actions.next_if(|a| a.tick() == tick) {
            match ea {
                ExtraAction::Insert {
                    pos,
                    slot,
                    item,
                    count,
                    ..
                } => {
                    let p = local(*pos)?;
                    let state = sim
                        .registry()
                        .descriptor(sim.world().get(p))
                        .unwrap_or_default();
                    let slots =
                        mc_tick::vanilla::container_slots(state.split('[').next().unwrap_or(state));
                    let mut inventory = match (sim.inventory(p), slots) {
                        (Some(inv), _) => inv.clone(),
                        (None, Some(slots)) => mc_tick::Inventory {
                            slots,
                            stacks: Vec::new(),
                            blocked_slots: 0,
                        },
                        (None, None) => {
                            return Err(format!("No container at {:?}", pos));
                        }
                    };
                    inventory.stacks.retain(|s| s.slot != *slot);
                    if *count > 0 {
                        inventory.stacks.push(mc_tick::ItemStack {
                            slot: *slot,
                            id: item.clone(),
                            count: *count,
                            contents: None,
                        });
                        inventory.stacks.sort_by_key(|s| s.slot);
                    }
                    sim.set_inventory(p, inventory);
                    sim.notify_comparator_output_changed(p);
                }
                ExtraAction::DropItem {
                    at, item, count, ..
                } => {
                    let p = [
                        at[0] - f64::from(offset[0]),
                        at[1] - f64::from(offset[1]),
                        at[2] - f64::from(offset[2]),
                    ];
                    sim.spawn_item((item.clone(), *count), p, [0.0; 3], 10);
                }
                ExtraAction::Stand { pos, .. } => {
                    let p = local(*pos)?;
                    let feet = [f64::from(p.x) + 0.5, f64::from(p.y), f64::from(p.z) + 0.5];
                    sim.spawn_frozen_entity("minecraft:armor_stand".to_string(), feet)
                        .map_err(|e| e.to_string())?;
                }
                ExtraAction::Arrow {
                    at, motion, owner, ..
                } => {
                    let p = [
                        at[0] - f64::from(offset[0]),
                        at[1] - f64::from(offset[1]),
                        at[2] - f64::from(offset[2]),
                    ];
                    sim.spawn_arrow(p, *motion, *owner);
                }
                ExtraAction::WindCharge {
                    at,
                    motion,
                    entity_kind,
                    ..
                } => {
                    let p = [
                        at[0] - f64::from(offset[0]),
                        at[1] - f64::from(offset[1]),
                        at[2] - f64::from(offset[2]),
                    ];
                    let kind = match entity_kind.as_str() {
                        "wind_charge" | "minecraft:wind_charge" => "minecraft:wind_charge",
                        "breeze_wind_charge" | "minecraft:breeze_wind_charge" => {
                            "minecraft:breeze_wind_charge"
                        }
                        other => {
                            return Err(format!("Unknown wind_charge kind {other:?}"));
                        }
                    };
                    sim.spawn_wind_charge(kind, p, *motion, None);
                }
            }
        }
        if sim.step() != StopReason::Completed {
            return Err(format!(
                "Simulation halted at tick {tick}: {}",
                sim.refusal().unwrap_or("engine stop")
            ));
        }
        if let Some(w) = &mut watch {
            w.observe(&sim)?;
        }
        visuals.capture(&sim, tick + 1)?;
    }
    visuals.finish(o.ticks);
    if let Some(unknown) = sim.unknown_report() {
        return Err(format!(
            "Recording encountered blocks without behaviour: {unknown}"
        ));
    }
    Ok((sim, visuals, offset, watch.map(|w| w.reading())))
}

/// A captured run retains meshes and motion tracks, never a list of pixel frames.
/// Reuse this value for different cameras, speeds, encodings and poster frames.
pub struct TickMovie {
    plan: TickPlan,
    world_origin: [i32; 3],
    offset: [i32; 3],
    meshes: Vec<MeshOutput>,
    has_static: bool,
    /// In drawing order, which shows through transparent blocks.
    placements: Vec<Placement>,
    tracks: Vec<(usize, [f64; 3], EntityTrack)>,
    pub aperture: Option<ApertureMeasurement>,
    terminal: Simulation,
}

impl TickMovie {
    /// Record the real engine. The procedural pack needs no game files.
    pub fn capture(
        source: &UniversalSchematic,
        pack: &ResourcePackSource,
        o: &TickPlan,
    ) -> Result<Self, String> {
        let (sim, mut visuals, offset, aperture) = simulate(source, o)?;
        let mesher = pack.mesher(&MeshConfig::default());
        let mut meshes: Vec<MeshOutput> = Vec::new();
        let mut static_scene = UniversalSchematic::new("constant blocks".into());
        for span in &visuals.spans {
            if span.start == 0 && span.end == o.ticks + 1 && span.key.kind == 0 {
                let p = span.key.pos;
                static_scene.set_block_from_string(
                    p.x,
                    p.y,
                    p.z,
                    sim.registry()
                        .descriptor(span.key.state)
                        .ok_or("Missing registry state")?,
                )?;
                let original = crate::block_position::BlockPosition {
                    x: p.x + offset[0],
                    y: p.y + offset[1],
                    z: p.z + offset[2],
                };
                if let Some(be) = source.get_block_entity(original) {
                    let mut be = be.clone();
                    be.position = (p.x, p.y, p.z);
                    static_scene.set_block_entity(
                        crate::block_position::BlockPosition {
                            x: p.x,
                            y: p.y,
                            z: p.z,
                        },
                        be,
                    );
                }
            }
        }
        let has_static = static_scene.iter_blocks().next().is_some();
        if has_static {
            meshes.push(
                static_scene
                    .to_mesh_with(&mesher)
                    .map_err(|e| format!("Meshing constant blocks: {e:?}"))?,
            );
            visuals
                .spans
                .retain(|s| !(s.start == 0 && s.end == o.ticks + 1 && s.key.kind == 0));
        }
        // One placement per distinct block and position, and one mesh for all
        // equal blocks. Block entities belong to a cell, so those do not share.
        let source_cell = |p: Pos| crate::block_position::BlockPosition {
            x: p.x + offset[0],
            y: p.y + offset[1],
            z: p.z + offset[2],
        };
        let mut placements: Vec<Placement> = Vec::new();
        let mut placed = HashMap::new();
        let mut shared = HashMap::new();
        let mut blocks = Vec::new();
        for span in visuals.spans {
            let Key { pos, state, .. } = span.key;
            let index = match placed.get(&(pos, state)) {
                Some(index) => *index,
                None => {
                    let own_cell = source.get_block_entity(source_cell(pos)).map(|_| pos);
                    let (mesh, meshed_at) = match shared.get(&(state, own_cell)) {
                        Some(mesh) => *mesh,
                        None => {
                            let mesh = meshes.len() + blocks.len();
                            if mesh + visuals.entities.len() >= 4096 {
                                return Err(
                                    "More than 4096 meshes. Use a smaller crop or shorter clip."
                                        .into(),
                                );
                            }
                            let name = sim
                                .registry()
                                .descriptor(state)
                                .ok_or("Missing registry state")?;
                            blocks.push((pos, name));
                            shared.insert((state, own_cell), (mesh, pos));
                            (mesh, pos)
                        }
                    };
                    placed.insert((pos, state), placements.len());
                    placements.push(Placement {
                        mesh,
                        offset: cells_between(meshed_at, pos),
                        spans: Vec::new(),
                    });
                    placements.len() - 1
                }
            };
            placements[index].spans.push(span);
        }
        let mesh_block = |&(p, state): &(Pos, &str)| -> Result<MeshOutput, String> {
            let mut one = UniversalSchematic::new("video block".into());
            one.set_block_from_string(p.x, p.y, p.z, state)?;
            if let Some(be) = source.get_block_entity(source_cell(p)) {
                let mut be = be.clone();
                be.position = (p.x, p.y, p.z);
                one.set_block_entity(
                    crate::block_position::BlockPosition {
                        x: p.x,
                        y: p.y,
                        z: p.z,
                    },
                    be,
                );
            }
            one.to_mesh_with(&mesher)
                .map_err(|e| format!("Meshing {state}: {e:?}"))
        };
        meshes.extend(
            blocks
                .par_iter()
                .map(mesh_block)
                .collect::<Result<Vec<_>, _>>()?,
        );
        if meshes.len() + visuals.entities.len() > 4096 {
            return Err("Recording exceeds 4096 meshes".into());
        }
        let mut entity_meshes = Vec::new();
        for track in visuals.entities.into_values() {
            let first = *track.samples.values().next().ok_or("Empty entity track")?;
            let chick = track.kind == "minecraft:chicken" && track.size[1] < 0.6;
            let has_item_tex = track.item.as_deref().is_some_and(|item| {
                let name = item.strip_prefix("minecraft:").unwrap_or(item);
                pack.get_texture_info(&format!("minecraft:item/{name}"))
                    .is_some()
            });
            let mesh = if !chick && (shapes::has_model(pack, &track.kind) || has_item_tex) {
                let mut one = UniversalSchematic::new("video entity".into());
                let mut entity = Entity::new(track.kind.clone(), (first[0], first[1], first[2]));
                if let Some(item) = &track.item {
                    entity.nbt.insert(
                        "Item".into(),
                        NbtValue::Compound(HashMap::from([
                            ("id".into(), NbtValue::String(item.clone())),
                            ("Count".into(), NbtValue::Byte(1)),
                        ])),
                    );
                }
                one.add_entity(entity);
                let mut mesh = one
                    .to_mesh_with(&mesher)
                    .map_err(|e| format!("Meshing {}: {e:?}", track.kind))?;
                if mesh.total_vertices() == 0 {
                    mesh = shapes::proxy(&track.kind, track.size, first)?;
                } else {
                    align_entity(&mut mesh, first);
                }
                mesh
            } else {
                shapes::proxy(&track.kind, track.size, first)?
            };
            entity_meshes.push((meshes.len(), first, track));
            meshes.push(mesh);
        }
        if meshes.is_empty() {
            return Err("Nothing to render".into());
        }
        for mesh in &mut meshes {
            fit_mesh_bounds(mesh);
        }
        let rest_bounds: Vec<_> = meshes
            .iter()
            .map(|m| (m.bounds.min, m.bounds.max))
            .collect();
        for placement in &placements {
            let rest = rest_bounds[placement.mesh];
            let mesh = &mut meshes[placement.mesh];
            include_translation(mesh, rest, placement.offset);
            for Span { key, .. } in placement.spans.iter().filter(|s| s.key.kind != 0) {
                let back = cells_between(key.pos, key.from);
                let start = std::array::from_fn(|i| placement.offset[i] + back[i]);
                include_translation(mesh, rest, start);
            }
        }
        for (i, first, track) in &entity_meshes {
            for position in track.samples.values() {
                // An item falling into the void should leave the shot without
                // shrinking the mechanism for the duration of the clip.
                if !sim.world().bounds().contains(Pos::new(
                    position[0].floor() as i32,
                    position[1].floor() as i32,
                    position[2].floor() as i32,
                )) {
                    continue;
                }
                include_translation(
                    &mut meshes[*i],
                    rest_bounds[*i],
                    std::array::from_fn(|a| (position[a] - first[a]) as f32),
                );
            }
        }
        Ok(Self {
            world_origin: world_origin(source, o),
            plan: o.clone(),
            offset,
            meshes,
            has_static,
            placements,
            tracks: entity_meshes,
            aperture,
            terminal: sim,
        })
    }

    /// State after the last tick. No presentation-time holds change it.
    pub fn final_simulation(&self) -> &Simulation {
        &self.terminal
    }
    pub fn input_origin(&self) -> [i32; 3] {
        self.offset
    }

    /// The draws of one frame: only what shows, in drawing order. Poses name
    /// meshes, and one mesh may be drawn in many places.
    fn frame(
        &self,
        time_ms: f64,
        t: f64,
        pre_input: bool,
        camera: &[CameraKey],
        config: &RenderConfig,
    ) -> Frame {
        // Tick n+1 has the piston records for [n,n+1). The leading
        // hold uses the pre-input frame. Motion timestamps include warmup.
        let t0 = t.clamp(0., self.plan.ticks as f64);
        let state_tick = if pre_input {
            0
        } else {
            (t0.floor() as u64 + 1).min(self.plan.ticks)
        };
        let mut poses = Vec::new();
        if self.has_static {
            poses.push((0, Pose::IDENTITY));
        }
        for placement in &self.placements {
            let spans = &placement.spans;
            let Some(i) = spans.partition_point(|s| s.start <= state_tick).checked_sub(1) else {
                continue;
            };
            let engine_time = t0 + self.plan.warmup as f64;
            if let Some(mut pose) = frame_pose(&spans[i], state_tick, engine_time) {
                for (moved, offset) in pose.translate.iter_mut().zip(placement.offset) {
                    *moved += offset;
                }
                poses.push((placement.mesh as u32, pose));
            }
        }
        for (i, base, track) in &self.tracks {
            let tick = t0.floor() as u64;
            if tick > track.last_tick {
                continue;
            }
            if let Some((_, a)) = track.samples.range(..=tick).next_back() {
                let b = track.samples.get(&(tick + 1)).unwrap_or(a);
                let f = t0.fract();
                let mut p = Pose::IDENTITY;
                p.translate = std::array::from_fn(|axis| {
                    (a[axis] + (b[axis] - a[axis]) * f - base[axis]) as f32
                });
                poses.push((*i as u32, p));
            }
        }
        Frame {
            time_ms: time_ms as f32,
            poses,
            camera: Some(camera_at(camera, t0, config)),
            gizmos: Vec::new(),
            anchors: Vec::new(),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn models_retain_sub_cell_positions() {
        let mut mesh = shapes::proxy("minecraft:minecart", [0.98, 0.7, 0.98], [0.; 3]).unwrap();
        for feet in [[0.1, 0.25, 0.1], [0.9, 0.9, 0.9]] {
            align_entity(&mut mesh, feet);
            for i in 0..3 {
                let lo = mesh.bounds.min[i];
                let p = if i == 1 {
                    lo
                } else {
                    (lo + mesh.bounds.max[i]) * 0.5
                };
                assert!((f64::from(p) + 0.5 - feet[i]).abs() < 1e-6);
            }
        }
    }
    #[test]
    fn invalid_scheduled_blocks_fail_before_rendering() {
        let mut source = UniversalSchematic::new("actions".into());
        source.set_block_str(0, 0, 0, "minecraft:stone");
        let mut plan = TickPlan {
            ticks: 1,
            actions: vec![Action {
                tick: 0,
                pos: [0; 3],
                state: Some("minecraft:unsupported_action_fixture".into()),
            }],
            ..TickPlan::default()
        };
        assert!(simulate(&source, &plan)
            .err()
            .unwrap()
            .contains("unsupported_action_fixture"));
        plan.actions[0].state = Some("minecraft:air".into());
        assert!(simulate(&source, &plan).is_ok());
    }

    #[test]
    fn video_fit_uses_vertices_and_includes_motion_endpoints() {
        let mut pack = ResourcePackSource::from_resource_pack(Default::default());
        pack.add_blockstate_json(
            "minecraft:stone",
            r#"{"variants":{"":{"model":"minecraft:block/test"}}}"#,
        )
        .unwrap();
        pack.add_model_json("minecraft:block/test", r##"{"textures":{"all":"minecraft:block/test"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"north":{"texture":"#all"},"south":{"texture":"#all"},"east":{"texture":"#all"},"west":{"texture":"#all"},"up":{"texture":"#all"},"down":{"texture":"#all"}}}]}"##).unwrap();
        pack.add_texture("minecraft:block/test", 1, 1, vec![255; 4])
            .unwrap();
        let mut scene = UniversalSchematic::new("bounds".into());
        scene
            .set_block_from_string(-8, 1, 0, "minecraft:stone")
            .unwrap();
        let mut mesh = scene.to_mesh(&pack, &MeshConfig::default()).unwrap();
        fit_mesh_bounds(&mut mesh);
        assert_eq!(mesh.bounds.min, [-8.5, 0.5, -0.5]);
        assert_eq!(mesh.bounds.max, [-7.5, 1.5, 0.5]);
        let base = (mesh.bounds.min, mesh.bounds.max);
        include_translation(&mut mesh, base, [-1.0, 0.0, 0.0]);
        include_translation(&mut mesh, base, [10.0, 2.0, -3.0]);
        assert_eq!(mesh.bounds.min, [-9.5, 0.5, -3.5]);
        assert_eq!(mesh.bounds.max, [2.5, 3.5, 0.5]);
    }

    fn piston_scene(x: i32) -> UniversalSchematic {
        let mut s = UniversalSchematic::new("piston test".into());
        s.metadata.mc_version = Some(4671);
        for (dx, y, z, state) in [
            (0, 0, 0, "minecraft:stone"),
            (0, 0, 1, "minecraft:stone"),
            (
                0,
                1,
                0,
                "minecraft:sticky_piston[facing=east,extended=false]",
            ),
            (
                0,
                1,
                1,
                "minecraft:lever[face=floor,facing=north,powered=false]",
            ),
            (1, 1, 0, "minecraft:stone"),
        ] {
            s.set_block_from_string(x + dx, y, z, state).unwrap();
        }
        s
    }
    #[test]
    fn lever_drives_full_extension_and_return_in_authored_coordinates() {
        for x in [0, -8] {
            let key = |tick| Action {
                tick,
                pos: [x, 1, 1],
                state: None,
            };
            let o = TickPlan {
                ticks: 24,
                actions: vec![key(10)],
                ..Default::default()
            };
            let (sim, visuals, offset, _) = simulate(&piston_scene(x), &o).unwrap();
            let local = Pos::new(x - offset[0], 1 - offset[1], -offset[2]);
            assert!(sim
                .registry()
                .descriptor(sim.world().get(local))
                .unwrap()
                .contains("extended=true"));
            assert_eq!(
                sim.registry()
                    .descriptor(sim.world().get(Pos::new(local.x + 2, local.y, local.z))),
                Some("minecraft:stone")
            );
            assert!(
                visuals.spans.iter().any(|s| s.key.kind == 2),
                "actual shortened heads recorded"
            );

            let o = TickPlan {
                ticks: 64,
                actions: vec![key(10), key(40)],
                ..Default::default()
            };
            let (sim, visuals, _, _) = simulate(&piston_scene(x), &o).unwrap();
            assert!(sim.is_quiescent());
            assert!(sim
                .registry()
                .descriptor(sim.world().get(local))
                .unwrap()
                .contains("extended=false"));
            assert_eq!(
                sim.registry()
                    .descriptor(sim.world().get(Pos::new(local.x + 1, local.y, local.z))),
                Some("minecraft:stone")
            );
            assert!(visuals
                .spans
                .iter()
                .any(|s| s.key.kind != 0 && !s.key.extending));
        }
    }
    /// Recording visits changed cells only. Its spans must be the ones that
    /// visiting every cell on every tick finds, in the same order.
    #[test]
    fn recording_changes_finds_the_spans_of_a_full_scan() {
        let mut sim = crate::tick::from_schematic(
            &piston_scene(0),
            TickSettleMode::InWorld,
            Pos::new(0, 0, 0),
            &[],
        )
        .unwrap();
        let mut visuals = RunVisuals::default();
        let mut scanned: Vec<(Key, u64, u64)> = Vec::new();
        let mut active: HashMap<Key, usize> = HashMap::new();
        let last = 80;
        for tick in 0..=last {
            // Full strokes, one reversed halfway, and a block that comes and goes.
            if [10, 30, 45, 47, 60].contains(&tick) {
                sim.use_block(Pos::new(0, 1, 1));
            }
            let floor = Pos::new(0, 0, 0);
            let stone = sim.registry().get("minecraft:stone").unwrap();
            match tick {
                20 => sim.place_block(floor, StateId::AIR),
                25 => sim.place_block(floor, stone),
                _ => {}
            }
            sim.step();
            visuals.capture(&sim, tick).unwrap();

            let world = sim.world().iter_non_air();
            let still = world.filter(|(_, state)| drawn_in_place(&sim, *state));
            let keys = still.map(|(pos, state)| Key::block(pos, state));
            for key in keys.chain(moving_keys(&sim)) {
                let span = *active.entry(key).or_insert_with(|| {
                    scanned.push((key, tick, tick));
                    scanned.len() - 1
                });
                scanned[span].2 = tick + 1;
            }
            active.retain(|_, span| scanned[*span].2 > tick);
        }
        visuals.finish(last);
        let recorded: Vec<_> = visuals.spans.iter().map(|s| (s.key, s.start, s.end)).collect();
        assert_eq!(recorded, scanned);
        assert!(recorded.iter().any(|(key, ..)| key.kind != 0));
        let floor = |(key, ..): &&(Key, u64, u64)| key.pos == Pos::new(0, 0, 0);
        assert_eq!(recorded.iter().filter(floor).count(), 2);
    }

    #[test]
    fn camera_interpolates_angle_zoom_and_pan_and_holds_endpoints() {
        let keys = [
            CameraKey {
                tick: 0,
                values: [45., 30., 1., 0., 0., 0.],
            },
            CameraKey {
                tick: 80,
                values: [225., 50., 2., 4., 2., -2.],
            },
        ];
        let config = RenderConfig::isometric();
        let p = camera_at(&keys, 40., &config);
        assert_eq!(p.yaw, 135. - config.yaw);
        assert_eq!(p.zoom, 1.5);
        assert_eq!(p.target_offset, [2., 1., -1.]);
        assert_eq!(
            camera_at(&keys, 90., &config),
            camera_at(&keys, 80., &config)
        );
    }

    #[test]
    fn camera_without_keys_is_the_render_config() {
        let config = RenderConfig {
            yaw: 30.,
            pitch: 20.,
            zoom: 2.,
            ..RenderConfig::isometric()
        };
        for t in [0., 3.5, 1e6] {
            assert_eq!(camera_at(&[], t, &config), CameraPose::default());
        }
    }

    #[test]
    fn camera_keyframes_interpolate_per_segment_relative_to_the_config() {
        let key = |tick, values| CameraKey { tick, values };
        // Unwrapped yaw: a turn past 360 degrees must not take the short way.
        let keys = [
            key(10, [0., 10., 1., 0., 0., 0.]),
            key(20, [360., 20., 3., 10., -10., 1.]),
            key(24, [450., 20., 1., 10., 0., 5.]),
        ];
        let config = RenderConfig {
            yaw: 30.,
            pitch: 10.,
            zoom: 2.,
            ..RenderConfig::isometric()
        };
        let pose = |yaw, pitch, zoom, target_offset| CameraPose {
            yaw,
            pitch,
            zoom,
            target_offset,
        };
        for (t, expected) in [
            // The first and last keys hold outside the range.
            (0., pose(-30., 0., 0.5, [0., 0., 0.])),
            (10., pose(-30., 0., 0.5, [0., 0., 0.])),
            (12.5, pose(60., 2.5, 0.75, [2.5, -2.5, 0.25])),
            (15., pose(150., 5., 1., [5., -5., 0.5])),
            // On a key, its own values; after it, the next segment's slope.
            (20., pose(330., 10., 1.5, [10., -10., 1.])),
            (21., pose(352.5, 10., 1.25, [10., -7.5, 2.])),
            (24., pose(420., 10., 0.5, [10., 0., 5.])),
            (1000., pose(420., 10., 0.5, [10., 0., 5.])),
        ] {
            assert_eq!(camera_at(&keys, t, &config), expected, "tick {t}");
        }
    }

    #[test]
    fn camera_keys_are_sorted_anchored_and_validated_for_playback() {
        let key = |tick, zoom| CameraKey {
            tick,
            values: [0., 0., zoom, 0., 0., 0.],
        };
        let config = RenderConfig::isometric();
        let prepare = |camera: Vec<CameraKey>| {
            Playback {
                camera,
                ..Default::default()
            }
            .prepare(&config, 40, std::path::Path::new("clip.gif"))
            .map(|(_, _, keys)| keys)
        };
        // A late first key eases in from the configured camera.
        let keys = prepare(vec![key(40, 3.), key(20, 2.)]).unwrap();
        assert_eq!(keys.iter().map(|k| k.tick).collect::<Vec<_>>(), [0, 20, 40]);
        assert_eq!(camera_at(&keys, 0., &config), CameraPose::default());
        assert_eq!(camera_at(&keys, 30., &config).zoom, 2.5 / config.zoom);
        assert_eq!(prepare(vec![key(0, 2.)]).unwrap().len(), 1);

        for invalid in [
            vec![key(41, 1.)],
            vec![key(5, 1.), key(5, 2.)],
            vec![key(5, 0.)],
            vec![key(5, f32::NAN)],
        ] {
            assert!(prepare(invalid).unwrap_err().contains("Camera keys"));
        }
    }

    /// Authored low corner of [`arena`], which the simulation moves to zero.
    const ORIGIN: [i32; 3] = [-8, -2, 3];

    /// A stone floor, a barrel on it, and air up to one high corner block.
    fn arena() -> UniversalSchematic {
        let [x, y, z] = ORIGIN;
        let mut s = UniversalSchematic::new("arena".into());
        for dx in 0..9 {
            for dz in 0..9 {
                s.set_block_from_string(x + dx, y, z + dz, "minecraft:stone")
                    .unwrap();
            }
        }
        for (at, state) in [
            ([0, 8, 0], "minecraft:stone"),
            ([1, 1, 1], "minecraft:barrel[facing=up,open=false]"),
        ] {
            s.set_block_from_string(x + at[0], y + at[1], z + at[2], state)
                .unwrap();
        }
        s
    }

    fn plan(ticks: u64, extra_actions: serde_json::Value) -> TickPlan {
        serde_json::from_value(serde_json::json!({
            "ticks": ticks,
            "extra_actions": extra_actions,
        }))
        .unwrap()
    }

    fn run(plan: &TickPlan) -> (Simulation, RunVisuals) {
        let (sim, visuals, offset, _) = simulate(&arena(), plan).unwrap();
        assert_eq!(offset, ORIGIN);
        (sim, visuals)
    }

    /// `simulate` has no `Debug` output to unwrap an error from.
    fn refusal(plan: &TickPlan) -> String {
        simulate(&arena(), plan).err().expect("the plan is refused")
    }

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-6)
    }

    #[test]
    fn extra_actions_parse_with_their_defaults() {
        let plan = plan(
            9,
            serde_json::json!([
                {"kind": "insert", "tick": 1, "pos": [1, 2, 3], "slot": 4, "item": "minecraft:egg", "count": 5},
                {"kind": "drop-item", "tick": 2, "at": [0.5, 1.0, 0.5], "item": "minecraft:egg", "count": 1},
                {"kind": "stand", "tick": 3, "pos": [0, 0, 0]},
                {"kind": "arrow", "tick": 4, "at": [0.0, 0.0, 0.0]},
                {"kind": "arrow", "tick": 5, "at": [0.0, 0.0, 0.0], "motion": [1.0, 0.0, 0.0], "owner": [1, 2, 3, 4]},
                {"kind": "wind-charge", "tick": 6, "at": [0.0, 0.0, 0.0]},
            ]),
        );
        let ticks: Vec<_> = plan.extra_actions.iter().map(ExtraAction::tick).collect();
        assert_eq!(ticks, [1, 2, 3, 4, 5, 6]);
        assert!(matches!(
            &plan.extra_actions[3],
            ExtraAction::Arrow { motion, owner: None, .. } if *motion == [0.; 3]
        ));
        assert!(matches!(
            &plan.extra_actions[4],
            ExtraAction::Arrow { motion, owner: Some([1, 2, 3, 4]), .. } if motion[0] == 1.
        ));
        assert!(matches!(
            &plan.extra_actions[5],
            ExtraAction::WindCharge { motion, entity_kind, .. }
                if *motion == [0.; 3] && entity_kind == "minecraft:wind_charge"
        ));
        for invalid in [
            serde_json::json!({"kind": "wind_charge", "tick": 0, "at": [0.0, 0.0, 0.0]}),
            serde_json::json!({"kind": "stand", "pos": [0, 0, 0]}),
            serde_json::json!({"kind": "insert", "tick": 0, "pos": [0, 0, 0], "slot": 256, "item": "a", "count": 1}),
        ] {
            assert!(serde_json::from_value::<ExtraAction>(invalid).is_err());
        }
    }

    #[test]
    fn insert_replaces_and_clears_container_slots() {
        let [x, y, z] = ORIGIN;
        let barrel = [x + 1, y + 1, z + 1];
        let insert = |tick, slot, item, count| {
            serde_json::json!({"kind": "insert", "tick": tick, "pos": barrel,
                "slot": slot, "item": item, "count": count})
        };
        // Listed out of order: the ticks decide, not the list.
        let (sim, visuals) = run(&plan(
            4,
            serde_json::json!([
                insert(2, 3, "minecraft:egg", 7),
                insert(0, 9, "minecraft:stone", 64),
                insert(0, 3, "minecraft:dirt", 1),
                insert(1, 0, "minecraft:sand", 2),
                insert(3, 9, "minecraft:stone", 0),
            ]),
        ));
        let inventory = sim.inventory(Pos::new(1, 1, 1)).unwrap();
        assert_eq!(inventory.slots, 27);
        let stacks: Vec<_> = inventory
            .stacks
            .iter()
            .map(|s| (s.slot, s.id.as_str(), s.count))
            .collect();
        assert_eq!(stacks, [(0, "minecraft:sand", 2), (3, "minecraft:egg", 7)]);
        assert!(visuals.entities.is_empty());

        let mut stone = plan(1, serde_json::json!([insert(0, 0, "minecraft:egg", 1)]));
        let ExtraAction::Insert { pos, .. } = &mut stone.extra_actions[0] else {
            unreachable!()
        };
        *pos = ORIGIN;
        assert!(refusal(&stone).contains("No container"));
    }

    #[test]
    fn spawned_entities_are_tracked_in_simulation_coordinates() {
        let [x, y, z] = ORIGIN.map(f64::from);
        let (_, visuals) = run(&plan(
            6,
            serde_json::json!([
                {"kind": "drop-item", "tick": 0, "at": [x + 5.5, y + 1.0, z + 5.5], "item": "minecraft:egg", "count": 3},
                {"kind": "stand", "tick": 1, "pos": [ORIGIN[0] + 3, ORIGIN[1] + 1, ORIGIN[2] + 6]},
                {"kind": "arrow", "tick": 2, "at": [x + 2.5, y + 5.0, z + 2.5], "motion": [0.5, 0.0, 0.0]},
                {"kind": "wind-charge", "tick": 3, "at": [x + 2.5, y + 6.0, z + 6.5], "motion": [0.25, 0.0, -0.125]},
                {"kind": "wind-charge", "tick": 4, "at": [x + 6.5, y + 6.0, z + 6.5], "entity_kind": "breeze_wind_charge"},
            ]),
        ));
        let tracks: Vec<_> = visuals.entities.iter().map(|(k, t)| (k.0, t)).collect();
        let kinds: Vec<_> = tracks.iter().map(|(c, t)| (*c, t.kind.as_str())).collect();
        assert_eq!(
            kinds,
            [
                (1, "minecraft:item"),
                (2, "minecraft:armor_stand"),
                (3, "minecraft:arrow"),
                (4, "minecraft:wind_charge"),
                (4, "minecraft:breeze_wind_charge"),
            ]
        );
        let first = |i: usize| {
            let (tick, position) = tracks[i].1.samples.first_key_value().unwrap();
            (*tick, *position)
        };
        // An action before tick n is first seen in the capture after it.
        assert_eq!([0, 1, 2, 3, 4].map(|i| first(i).0), [1, 2, 3, 4, 5]);
        assert!(tracks.iter().all(|(_, track)| track.last_tick == 6));

        assert_eq!(tracks[0].1.item.as_deref(), Some("minecraft:egg"));
        assert!(tracks[1..].iter().all(|(_, track)| track.item.is_none()));
        let item = first(0).1;
        assert!((item[0] - 5.5).abs() < 0.01 && (item[2] - 5.5).abs() < 0.01);

        // The stand never moves: one sample covers its whole life.
        assert!(close(first(1).1, [3.5, 1.0, 6.5]));
        assert_eq!(tracks[1].1.samples.len(), 1);

        // Projectile models are centred on the body, not on its feet.
        assert!(close(first(2).1, [3.0, 5.0 - 0.125, 2.5]));
        for (tick, steps) in [(4, 1.), (5, 2.), (6, 3.)] {
            assert!(close(
                tracks[3].1.samples[&tick],
                [2.5 + 0.25 * steps, 6.0 - 0.15625, 6.5 - 0.125 * steps]
            ));
        }
        assert!(close(first(4).1, [6.5, 6.0 - 0.15625, 6.5]));
    }

    #[test]
    fn invalid_extra_actions_are_refused() {
        let charge = |tick, kind: &str| {
            serde_json::json!([{"kind": "wind-charge", "tick": tick, "at": [0.0, 0.0, 6.0],
                "entity_kind": kind}])
        };
        assert!(refusal(&plan(2, charge(0, "minecraft:fireball"))).contains("minecraft:fireball"));
        assert!(refusal(&plan(2, charge(2, "wind_charge"))).contains("precede the end tick"));
        let overflow = serde_json::json!([{"kind": "stand", "tick": 0, "pos": [i32::MAX, 0, 0]}]);
        assert!(refusal(&plan(1, overflow)).contains("overflow"));
    }

    /// Entity ids are only unique within one of the engine's lists.
    #[test]
    fn equal_ids_in_different_classes_keep_separate_tracks() {
        let [x, y, z] = ORIGIN.map(f64::from);
        let spawn = plan(
            1,
            serde_json::json!([
                {"kind": "stand", "tick": 0, "pos": [ORIGIN[0] + 3, ORIGIN[1] + 1, ORIGIN[2] + 6]},
                {"kind": "arrow", "tick": 0, "at": [x + 2.5, y + 5.0, z + 2.5]},
                {"kind": "wind-charge", "tick": 0, "at": [x + 6.5, y + 6.0, z + 6.5]},
            ]),
        );
        let (mut sim, _) = run(&spawn);
        let stand = sim.entity_bodies()[0].id;
        let arrow = sim.arrows()[0].id;
        let charge = sim.wind_charges()[0].id;
        for (id, item) in [(stand, "egg"), (arrow, "dirt"), (charge, "sand")] {
            let item = (format!("minecraft:{item}"), 1);
            sim.spawn_item_with_id(id, item, [5.5, 1., 5.5], [0.; 3], 10);
        }

        let mut visuals = RunVisuals::default();
        visuals.capture(&sim, 0).unwrap();
        let expected = [
            (1, stand),
            (1, arrow),
            (1, charge),
            (2, stand),
            (3, arrow),
            (4, charge),
        ];
        assert_eq!(visuals.entities.keys().copied().collect::<Vec<_>>(), expected);
        for (class, id) in expected {
            let track = &visuals.entities[&(class, id)];
            assert_eq!(track.kind == "minecraft:item", class == 1);
            assert_eq!(track.item.is_some(), class == 1);
            assert_eq!(track.samples.len(), 1);
        }
        assert_eq!(visuals.samples, expected.len());

        // A later capture extends every track; nothing leaks between classes.
        visuals.capture(&sim, 1).unwrap();
        assert_eq!(visuals.entities.len(), expected.len());
        assert_eq!(visuals.samples, expected.len());
        assert!(visuals.entities.values().all(|track| track.last_tick == 1));
    }

    #[test]
    fn a_movie_shows_entities_only_while_they_live_and_moves_them_smoothly() {
        let [x, y, z] = ORIGIN.map(f64::from);
        let plan = plan(
            12,
            serde_json::json!([
                {"kind": "stand", "tick": 0, "pos": [ORIGIN[0] + 3, ORIGIN[1] + 1, ORIGIN[2] + 6]},
                // Drops half a block a tick and bursts on the floor.
                {"kind": "wind-charge", "tick": 2, "at": [x + 5.5, y + 4.0, z + 3.5], "motion": [0.0, -0.5, 0.0]},
            ]),
        );
        let pack = ResourcePackSource::builtin_procedural();
        let movie = TickMovie::capture(&arena(), &pack, &plan).unwrap();
        assert_eq!(movie.input_origin(), ORIGIN);
        assert!(movie.has_static);
        assert!(movie.final_simulation().wind_charges().iter().all(|w| w.removed));
        assert_eq!(movie.tracks.len(), 2);

        let config = RenderConfig::isometric();
        let camera = [
            CameraKey {
                tick: 0,
                values: [config.yaw, config.pitch, 1., 0., 0., 0.],
            },
            CameraKey {
                tick: 10,
                values: [config.yaw + 90., config.pitch, 1., 0., 0., 0.],
            },
        ];
        let frame = |t: f64| movie.frame(0., t, false, &camera, &config);
        // A mesh that does not show is not in the frame.
        let pose = |t: f64, track: usize| {
            let mesh = movie.tracks[track].0 as u32;
            let mut draws = frame(t).poses.into_iter().filter(|(i, _)| *i == mesh);
            let pose = draws.next().map(|(_, pose)| pose);
            assert!(draws.next().is_none());
            pose
        };
        let charge = movie
            .tracks
            .iter()
            .position(|(_, _, track)| track.kind == "minecraft:wind_charge")
            .unwrap();
        let stand = 1 - charge;

        assert_eq!(pose(0., stand), None);
        for t in [1., 5.5, 12.] {
            assert_eq!(pose(t, stand), Some(Pose::IDENTITY));
        }

        let last = movie.tracks[charge].2.last_tick;
        assert!((4..12).contains(&last), "burst after tick {last}");
        assert_eq!(pose(2.5, charge), None);
        assert_eq!(pose(3., charge).unwrap().translate, [0.; 3]);
        assert_eq!(pose(3.5, charge).unwrap().translate, [0., -0.25, 0.]);
        assert_eq!(pose(4., charge).unwrap().translate, [0., -0.5, 0.]);
        assert_eq!(pose(last as f64 + 1., charge), None);
        assert_eq!(pose(12., charge), None);

        // Static blocks stay put, and the camera follows its keys.
        assert_eq!(frame(6.).poses[0].1, Pose::IDENTITY);
        assert_eq!(frame(5.).camera.unwrap().yaw, 45.);
        assert_eq!(frame(12.).camera.unwrap().yaw, 90.);
    }

    /// Blocks that come and go in `cells`, one tick after another.
    fn place_in_turn(cells: &[[i32; 3]], state: &str) -> TickPlan {
        let action = |(tick, pos): (usize, &[i32; 3])| Action {
            tick: tick as u64,
            pos: *pos,
            state: Some(state.into()),
        };
        TickPlan {
            ticks: cells.len() as u64 + 1,
            actions: cells.iter().enumerate().map(action).collect(),
            ..TickPlan::default()
        }
    }

    #[test]
    fn equal_blocks_share_a_mesh_and_are_drawn_in_their_own_cells() {
        let stone = "minecraft:stone";
        let [x, y, z] = ORIGIN;
        let cells = [[x + 6, y + 5, z + 2], [x + 2, y + 3, z + 7], [x + 4, y + 4, z + 4]];
        let pack = ResourcePackSource::builtin_procedural();
        let movie = TickMovie::capture(&arena(), &pack, &place_in_turn(&cells, stone)).unwrap();
        assert_eq!(movie.placements.len(), 3);
        assert_eq!(movie.meshes.len(), 2, "the arena and one block");

        let config = RenderConfig::isometric();
        let frame = movie.frame(0., 4., false, &[], &config);
        assert_eq!(frame.poses.len(), 4);
        for ((mesh, pose), cell) in frame.poses[1..].iter().zip(cells) {
            // Exactly what meshing the block in its own cell gives.
            let mut one = UniversalSchematic::new("one".into());
            let local: [i32; 3] = std::array::from_fn(|i| cell[i] - ORIGIN[i]);
            one.set_block_from_string(local[0], local[1], local[2], stone).unwrap();
            let expected = one.to_mesh(&pack, &MeshConfig::default()).unwrap();
            let shared = &movie.meshes[*mesh as usize];
            let moved: Vec<[f32; 3]> = shared
                .opaque
                .positions
                .iter()
                .map(|p| std::array::from_fn(|i| p[i] + pose.translate[i]))
                .collect();
            assert!(!moved.is_empty());
            assert_eq!(moved, expected.opaque.positions);
            // The camera is fitted to every cell the mesh is drawn in.
            for (i, p) in moved.iter().flat_map(|p| p.iter().enumerate()) {
                assert!((shared.bounds.min[i]..=shared.bounds.max[i]).contains(p));
            }
        }
        // Only the first block is there after one tick.
        assert_eq!(movie.frame(0., 0.5, false, &[], &config).poses.len(), 2);
    }

    /// A block entity belongs to its cell, so its block has a mesh of its own.
    #[test]
    fn blocks_with_a_block_entity_do_not_share_a_mesh() {
        let mut scene = arena();
        let [x, y, z] = ORIGIN;
        let named = "minecraft:chest[facing=north,type=single,waterlogged=false]{CustomName:'\"A\"'}";
        scene.set_block_from_string(x + 3, y + 1, z + 3, named).unwrap();
        let at = crate::block_position::BlockPosition { x: x + 3, y: y + 1, z: z + 3 };
        assert!(scene.get_block_entity(at).is_some());
        let cells = [[x + 3, y + 1, z + 3], [x + 5, y + 1, z + 3], [x + 6, y + 3, z + 3]];
        let plan = place_in_turn(&cells, "minecraft:stone");
        let pack = ResourcePackSource::builtin_procedural();
        let movie = TickMovie::capture(&scene, &pack, &plan).unwrap();
        // The arena, the chest, stone in the chest's cell, stone elsewhere.
        assert_eq!(movie.meshes.len(), 4);
        assert_eq!(movie.placements.len(), 4);
    }

    /// A machine that travels needs no more meshes than its different blocks.
    #[test]
    fn a_flying_machine_does_not_need_a_mesh_per_cell_it_passes() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../research/slimestone-cruiser/flagship_cruiser.schem"
        );
        let Ok(bytes) = std::fs::read(path) else {
            eprintln!("skipped: cannot read {path}");
            return;
        };
        let manager = crate::formats::manager::get_manager();
        let cruiser = manager.lock().unwrap().read(&bytes).unwrap();
        let plan = TickPlan {
            ticks: 540,
            actions: vec![Action {
                tick: 2,
                pos: [5, 8, 5],
                state: None,
            }],
            ..TickPlan::default()
        };
        let pack = ResourcePackSource::builtin_procedural();
        let movie = TickMovie::capture(&cruiser, &pack, &plan).unwrap();
        let (meshes, cells) = (movie.meshes.len(), movie.placements.len());
        println!("{meshes} meshes for {cells} blocks in their cells");
        assert!(cells > 1000, "it flew: {cells}");
        assert!(meshes < 100, "{meshes} meshes");
    }
}
