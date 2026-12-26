//! Stateful workspace registry, undo/redo + named snapshots, disk session persistence,
//! attached `mc-tick` simulation state, and broadcast `WorkspaceEvent` bus (ready for
//! a future live `wgpu` web viewer).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use sha2::{Digest, Sha256};

use mc_tick::{Pos, Simulation};
use nucleation::UniversalSchematic;
use nucleation_hdl::{
    hardware::Point,
    pla::Build,
    routing::BoardRouter,
    Tile,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::broadcast;

/// Workspace mode determining which representation is authoritative for mutations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceKind {
    /// Procedural redstone HDL workspace backed by `nucleation_hdl::routing::BoardRouter`.
    Hdl,
    /// Direct voxel/schematic editing workspace backed by `UniversalSchematic`.
    Schematic,
}

impl WorkspaceKind {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "hdl" | "redstone" | "board" => Ok(Self::Hdl),
            "schematic" | "voxel" | "schem" => Ok(Self::Schematic),
            other => Err(format!(
                "unknown workspace kind {other:?}; expected 'hdl' or 'schematic'"
            )),
        }
    }
}

/// Metadata for a placed HDL tile instance inside a workspace.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstanceMeta {
    pub name: String,
    pub kind: String,
    pub origin: [i32; 3],
    pub mirror_x: bool,
    pub mirror_z: bool,
    pub bounds: ([i32; 3], [i32; 3]),
    pub inputs: BTreeMap<String, Vec<[i32; 3]>>,
    pub outputs: BTreeMap<String, Vec<[i32; 3]>>,
    /// Exact world coordinates occupied by this instance's blocks (used by `hdl.sync_workspace`).
    #[serde(skip)]
    pub occupied_cells: Vec<[i32; 3]>,
}

/// Authoritative HDL board state (`BoardRouter` + placed instance registry).
pub struct HdlBoardState {
    pub router: BoardRouter,
    pub instances: BTreeMap<String, InstanceMeta>,
}

impl Default for HdlBoardState {
    fn default() -> Self {
        Self {
            router: BoardRouter::new(),
            instances: BTreeMap::new(),
        }
    }
}

impl HdlBoardState {
    pub fn clone_state(&self) -> Self {
        let tile = Tile {
            build: self.router.tile.build.clone(),
            inputs: self.router.tile.inputs.clone(),
            outputs: self.router.tile.outputs.clone(),
        };
        Self {
            router: BoardRouter {
                tile,
                timing: self.router.timing.clone(),
                planner: self.router.planner.clone(),
            },
            instances: self.instances.clone(),
        }
    }

    /// Project the HDL `Build` into a `UniversalSchematic` for export, rendering, or diffing.
    pub fn to_schematic(&self, name: &str) -> Result<UniversalSchematic, String> {
        let mut schem = UniversalSchematic::new(name.to_string());
        schem.metadata.mc_version = Some(nucleation::dataconverter::CANONICAL_DATA_VERSION);
        for (&(x, y, z), state) in &self.router.tile.build.cells {
            schem
                .set_block_from_string(x, y, z, state)
                .map_err(|e| format!("set block ({x},{y},{z})={state}: {e}"))?;
        }
        Ok(schem)
    }
}

/// Attached live headless `mc-tick` simulation in workspace coordinates.
pub struct LiveSimState {
    #[cfg(feature = "redstone-jit")]
    pub(crate) compiled: crate::domains::sim::jit::Cache,
    /// Lazily compiled static `TickGraph` for ~1M ticks/s fast-stepping & analysis
    /// on piston/observer/entity-free circuits. Kept in sync with `use_block` pokes
    /// and invalidated on `set_block` or vanilla `mc-tick` steps.
    #[cfg(feature = "redstone-jit")]
    pub tick_graph: Option<mc_tick_jit::TickGraph>,
    pub sim: Simulation,
    pub offset: (i32, i32, i32),
    pub tick: u64,
    pub watches: BTreeMap<String, Vec<[i32; 3]>>,
    pub wave: Vec<Value>,
    /// Last broadcast dense `StateId` buffer + bounds used to compute progressive
    /// `BlocksDelta` patches in O(changed_blocks) with zero heap String allocations
    /// for unchanged cells.
    pub last_bounds: mc_tick::Bounds,
    pub last_states: Vec<mc_tick::StateId>,
    pub last_non_air: usize,
}

/// Inline block patch formatted to feed directly into OpenSchematic's
/// `SchematicViewer.applySimulationDiff({ setBlocks })` progressive renderer API.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlockPatchEntry {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// Block ID (e.g. `"minecraft:redstone_wire"`), or `None` when removed / air.
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, String>,
}

/// Progressive 16×16×16 chunk & block diff computed between two workspace states.
#[derive(Clone, Debug, Default)]
pub struct CellDelta {
    pub changed_blocks: usize,
    pub dirty_chunks: Vec<[i32; 3]>,
    pub set_blocks: Option<Vec<BlockPatchEntry>>,
    pub truncated: bool,
}

/// Maximum inline block edits embedded directly inside an SSE `BlocksDelta` event.
/// Larger edits transmit `dirty_chunks` and `truncated: true` so the viewer fetches
/// only the affected 16×16×16 chunks progressively via `/api/workspaces/{id}/chunks/{cx}/{cy}/{cz}`.
pub const INLINE_PATCH_LIMIT: usize = 512;

/// Convert a Minecraft world coordinate to its 16×16×16 chunk section coordinate.
#[inline]
pub fn chunk_of(x: i32, y: i32, z: i32) -> [i32; 3] {
    [x.div_euclid(16), y.div_euclid(16), z.div_euclid(16)]
}

/// Split `"minecraft:repeater[delay=1,facing=east,powered=true]"` into `(Some(name), properties)`.
/// `"minecraft:air"` returns `(None, {})`.
pub fn parse_block_state_parts(state: &str) -> (Option<String>, BTreeMap<String, String>) {
    if state.is_empty() || state == "minecraft:air" || state == "air" {
        return (None, BTreeMap::new());
    }
    let mut props = BTreeMap::new();
    if let Some((name, rest)) = state.split_once('[') {
        if let Some(inner) = rest.strip_suffix(']') {
            for kv in inner.split(',') {
                if let Some((k, v)) = kv.split_once('=') {
                    if !k.is_empty() {
                        props.insert(k.to_string(), v.to_string());
                    }
                }
            }
        }
        (Some(name.to_string()), props)
    } else {
        (Some(state.to_string()), props)
    }
}

/// Compute the exact changed cells and dirty 16×16×16 chunk coordinates between two cell maps.
pub fn compute_cell_delta(
    before: &BTreeMap<Point, String>,
    after: &BTreeMap<Point, String>,
    inline_limit: usize,
) -> CellDelta {
    let mut dirty = BTreeSet::new();
    let mut patches = Vec::new();
    let mut changed = 0usize;
    let mut truncated = false;

    for (&(x, y, z), new_st) in after {
        if before.get(&(x, y, z)).map(String::as_str) != Some(new_st.as_str()) {
            changed += 1;
            dirty.insert(chunk_of(x, y, z));
            if !truncated {
                if patches.len() < inline_limit {
                    let (name, properties) = parse_block_state_parts(new_st);
                    patches.push(BlockPatchEntry {
                        x,
                        y,
                        z,
                        name,
                        properties,
                    });
                } else {
                    truncated = true;
                    patches.clear();
                }
            }
        }
    }
    for &(x, y, z) in before.keys() {
        if !after.contains_key(&(x, y, z)) {
            changed += 1;
            dirty.insert(chunk_of(x, y, z));
            if !truncated {
                if patches.len() < inline_limit {
                    patches.push(BlockPatchEntry {
                        x,
                        y,
                        z,
                        name: None,
                        properties: BTreeMap::new(),
                    });
                } else {
                    truncated = true;
                    patches.clear();
                }
            }
        }
    }

    CellDelta {
        changed_blocks: changed,
        dirty_chunks: dirty.into_iter().collect(),
        set_blocks: if truncated { None } else { Some(patches) },
        truncated,
    }
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Dynamically registered procedural tile generator (JS code producing `{ cells, inputs, outputs }`
/// or `{ path, inputs, outputs }` from runtime `params`), persisted alongside workspaces.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeneratorDef {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub params_schema: Value,
    pub code: String,
    #[serde(default)]
    pub updated_at_ms: u64,
}

/// Cross-workspace composition lineage entry (e.g. `composed_dataloop` embeds `mod_xor@v1`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceDependency {
    pub source_workspace: String,
    pub source_snapshot: Option<String>,
    pub source_revision: u64,
    pub instance_name: String,
    pub origin: [i32; 3],
    pub embedded_at_ms: u64,
}

/// Inter-agent / cross-workspace message board note (e.g. readiness contract, pin handoff, status).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectNote {
    pub id: u64,
    pub timestamp_ms: u64,
    pub workspace: String,
    pub author: String,
    pub topic: String,
    pub status: Option<String>,
    pub snapshot: Option<String>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub meta: Value,
}

/// Recorded MCP tool invocation for multi-agent observability, history, and stats.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub id: u64,
    pub timestamp_ms: u64,
    pub agent_id: String,
    pub session_id: Option<String>,
    pub workspace: Option<String>,
    pub tool: String,
    pub op: Option<String>,
    pub duration_ms: u64,
    pub ok: bool,
    pub error: Option<String>,
    pub rev_before: Option<u64>,
    pub rev_after: Option<u64>,
    pub blocks_after: Option<usize>,
    pub dirty_chunks: usize,
}

impl LiveSimState {
    pub fn to_sim_pos(&self, x: i32, y: i32, z: i32) -> Pos {
        Pos::new(x - self.offset.0, y - self.offset.1, z - self.offset.2)
    }

    pub fn block(&self, x: i32, y: i32, z: i32) -> &str {
        let id = self.sim.world().get(self.to_sim_pos(x, y, z));
        self.sim
            .registry()
            .descriptor(id)
            .unwrap_or("minecraft:air")
    }

    pub fn prop<'a>(state: &'a str, key: &str) -> Option<&'a str> {
        let inner = state.split_once('[')?.1.strip_suffix(']')?;
        inner
            .split(',')
            .filter_map(|kv| kv.split_once('='))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v)
    }

    pub fn power(&self, x: i32, y: i32, z: i32) -> i32 {
        Self::prop(self.block(x, y, z), "power")
            .and_then(|d| d.parse().ok())
            .unwrap_or(-1)
    }

    pub fn powered(&self, x: i32, y: i32, z: i32) -> Option<bool> {
        Self::prop(self.block(x, y, z), "powered").map(|v| v == "true")
    }

    pub fn lit(&self, x: i32, y: i32, z: i32) -> Option<bool> {
        Self::prop(self.block(x, y, z), "lit").map(|v| v == "true")
    }

    /// Unified logical high/low read for dust, levers, repeaters, comparators, torches, lamps.
    pub fn read_bit(&self, x: i32, y: i32, z: i32) -> bool {
        let st = self.block(x, y, z);
        if let Some(p) = Self::prop(st, "powered") {
            return p == "true";
        }
        if let Some(l) = Self::prop(st, "lit") {
            return l == "true";
        }
        Self::prop(st, "power")
            .and_then(|d| d.parse::<i32>().ok())
            .is_some_and(|p| p > 0)
    }

    pub fn read_bus(&self, pins: &[[i32; 3]]) -> (u64, Vec<bool>) {
        let mut val = 0u64;
        let mut bits = Vec::with_capacity(pins.len());
        for (i, &[x, y, z]) in pins.iter().enumerate() {
            let b = self.read_bit(x, y, z);
            bits.push(b);
            if b && i < 64 {
                val |= 1u64 << i;
            }
        }
        (val, bits)
    }

    pub fn sample_watches(&self) -> BTreeMap<String, Value> {
        let mut out = BTreeMap::new();
        for (name, pins) in &self.watches {
            let (v, _) = self.read_bus(pins);
            out.insert(
                name.clone(),
                json!({
                    "value": v,
                    "hex": format!("{v:#x}"),
                    "width": pins.len()
                }),
            );
        }
        out
    }

    /// Capture all non-air blocks currently in the live simulation (in workspace coords).
    pub fn snapshot_cells(&self) -> BTreeMap<Point, String> {
        let mut cells = BTreeMap::new();
        let (ox, oy, oz) = self.offset;
        for (pos, sid) in self.sim.world().iter_non_air() {
            if let Some(desc) = self.sim.registry().descriptor(sid) {
                if desc != "minecraft:air" {
                    cells.insert((pos.x + ox, pos.y + oy, pos.z + oz), desc.to_string());
                }
            }
        }
        cells
    }

    /// Construct a new [`LiveSimState`] capturing the initial dense `StateId` slice
    /// without allocating per-block descriptor strings.
    pub fn new(
        sim: Simulation,
        offset: (i32, i32, i32),
        watches: BTreeMap<String, Vec<[i32; 3]>>,
    ) -> Self {
        let last_bounds = sim.world().bounds();
        let last_states = sim.world().raw_states().to_vec();
        let last_non_air = sim.world().non_air_count();
        Self {
            #[cfg(feature = "redstone-jit")]
            compiled: Default::default(),
            #[cfg(feature = "redstone-jit")]
            tick_graph: None,
            sim,
            offset,
            tick: 0,
            watches,
            wave: Vec::new(),
            last_bounds,
            last_states,
            last_non_air,
        }
    }

    /// Compute the progressive [`CellDelta`] since the previous broadcast directly
    /// against `mc-tick`'s dense `StateId` slice and advance the cached snapshot
    /// in place. Returns `(delta, non_air_block_count)`.
    pub fn take_delta(&mut self, inline_limit: usize) -> (CellDelta, usize) {
        use mc_tick::StateId;

        let world = self.sim.world();
        let reg = self.sim.registry();
        let cur_bounds = world.bounds();
        let cur_states = world.raw_states();
        let (ox, oy, oz) = self.offset;

        let mut dirty = BTreeSet::new();
        let mut patches = Vec::new();
        let mut changed = 0usize;
        let mut truncated = false;

        let push_patch = |x: i32,
                          y: i32,
                          z: i32,
                          sid: StateId,
                          patches: &mut Vec<BlockPatchEntry>,
                          truncated: &mut bool| {
            if *truncated {
                return;
            }
            if patches.len() < inline_limit {
                if sid == StateId::AIR {
                    patches.push(BlockPatchEntry {
                        x,
                        y,
                        z,
                        name: None,
                        properties: BTreeMap::new(),
                    });
                } else if let Some(desc) = reg.descriptor(sid) {
                    if desc == "minecraft:air" {
                        patches.push(BlockPatchEntry {
                            x,
                            y,
                            z,
                            name: None,
                            properties: BTreeMap::new(),
                        });
                    } else {
                        let (name, properties) = parse_block_state_parts(desc);
                        patches.push(BlockPatchEntry {
                            x,
                            y,
                            z,
                            name,
                            properties,
                        });
                    }
                }
            } else {
                *truncated = true;
                patches.clear();
            }
        };

        if cur_bounds == self.last_bounds && cur_states.len() == self.last_states.len() {
            for (idx, (old, &new)) in self.last_states.iter_mut().zip(cur_states.iter()).enumerate()
            {
                if *old == new {
                    continue;
                }
                if *old != StateId::AIR {
                    self.last_non_air = self.last_non_air.saturating_sub(1);
                }
                if new != StateId::AIR {
                    self.last_non_air += 1;
                }
                *old = new;
                if let Some(pos) = cur_bounds.position_of(idx) {
                    let (x, y, z) = (pos.x + ox, pos.y + oy, pos.z + oz);
                    changed += 1;
                    dirty.insert(chunk_of(x, y, z));
                    push_patch(x, y, z, new, &mut patches, &mut truncated);
                }
            }
        } else {
            // World bounds expanded (e.g. a flying machine moved outside initial bounds).
            for (idx, &new) in cur_states.iter().enumerate() {
                if let Some(pos) = cur_bounds.position_of(idx) {
                    let old = self
                        .last_bounds
                        .index(pos)
                        .and_then(|i| self.last_states.get(i).copied())
                        .unwrap_or(StateId::AIR);
                    if old != new {
                        let (x, y, z) = (pos.x + ox, pos.y + oy, pos.z + oz);
                        changed += 1;
                        dirty.insert(chunk_of(x, y, z));
                        push_patch(x, y, z, new, &mut patches, &mut truncated);
                    }
                }
            }
            for (idx, &old) in self.last_states.iter().enumerate() {
                if old == StateId::AIR {
                    continue;
                }
                if let Some(pos) = self.last_bounds.position_of(idx) {
                    if cur_bounds.index(pos).is_none() {
                        let (x, y, z) = (pos.x + ox, pos.y + oy, pos.z + oz);
                        changed += 1;
                        dirty.insert(chunk_of(x, y, z));
                        push_patch(x, y, z, StateId::AIR, &mut patches, &mut truncated);
                    }
                }
            }
            self.last_bounds = cur_bounds;
            self.last_states = cur_states.to_vec();
            self.last_non_air = world.non_air_count();
        }

        let delta = CellDelta {
            changed_blocks: changed,
            dirty_chunks: dirty.into_iter().collect(),
            truncated,
            set_blocks: if truncated { None } else { Some(patches) },
        };
        (delta, self.last_non_air)
    }

    /// Snapshot the live post-tick simulation cells back into a `UniversalSchematic`
    /// (preserving lit lamps, powered dust, extended pistons, active repeaters!).
    pub fn to_live_schematic(&self, name: &str) -> Result<UniversalSchematic, String> {
        let mut schem = UniversalSchematic::new(name.to_string());
        schem.metadata.mc_version = Some(nucleation::dataconverter::CANONICAL_DATA_VERSION);
        let (ox, oy, oz) = self.offset;
        for (pos, sid) in self.sim.world().iter_non_air() {
            if let Some(desc) = self.sim.registry().descriptor(sid) {
                if desc != "minecraft:air" {
                    schem
                        .set_block_from_string(pos.x + ox, pos.y + oy, pos.z + oz, desc)
                        .map_err(|e| format!("live schematic cell {pos:?}: {e}"))?;
                }
            }
        }
        Ok(schem)
    }
}

/// Immutable workspace snapshot for instant undo/redo, rollback, and named checkpoints.
pub struct WorkspaceSnapshot {
    pub dependencies: Vec<WorkspaceDependency>,
    pub(crate) scene: crate::domains::scene::Scene,
    pub revision: u64,
    pub kind: WorkspaceKind,
    pub schematic: UniversalSchematic,
    pub hdl: Option<HdlBoardState>,
}

impl WorkspaceSnapshot {
    pub fn clone_snap(&self) -> Self {
        Self {
            dependencies: self.dependencies.clone(),
            scene: self.scene.clone(),
            revision: self.revision,
            kind: self.kind,
            schematic: self.schematic.clone(),
            hdl: self.hdl.as_ref().map(HdlBoardState::clone_state),
        }
    }
}

/// Real-time workspace mutation event emitted onto `SessionManager`'s broadcast bus
/// (consumed by live progressive WebGPU renderer / SSE `/events` / multi-agent dashboard).
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WorkspaceEvent {
    WorkspaceCreated {
        id: String,
        kind: WorkspaceKind,
    },
    WorkspaceClosed {
        id: String,
    },
    Mutated {
        id: String,
        rev: u64,
        op: String,
        blocks: usize,
        dirty_chunks: Vec<[i32; 3]>,
        changed_blocks: usize,
    },
    /// Progressive renderer delta carrying touched 16³ chunk coordinates and (when small)
    /// inline `set_blocks` formatted directly for `SchematicViewer.applySimulationDiff`.
    BlocksDelta {
        id: String,
        rev: u64,
        op: String,
        source: String,
        blocks: usize,
        changed_blocks: usize,
        dirty_chunks: Vec<[i32; 3]>,
        truncated: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        set_blocks: Option<Vec<BlockPatchEntry>>,
    },
    SimStepped {
        id: String,
        tick: u64,
        watches: BTreeMap<String, Value>,
        changed_blocks: usize,
        dirty_chunks: Vec<[i32; 3]>,
    },
    SnapshotRestored {
        id: String,
        rev: u64,
        label: String,
    },
    ToolCallCompleted {
        record: ToolCallRecord,
    },
    NotePosted {
        note: ProjectNote,
    },
}

pub(crate) const MAX_UNDO: usize = 32;
const MAX_HISTORY: usize = 1000;
const MAX_NOTES: usize = 500;

/// One named interactive Nucleation workspace.
pub struct Workspace {
    pub(crate) managed: bool,
    pub(crate) index: std::sync::OnceLock<crate::index::Index>,
    pub(crate) writes: BTreeSet<Point>,
    pub(crate) last_dirty: usize,
    pub(crate) edit_start: Option<WorkspaceSnapshot>,
    pub(crate) panel_metadata_only: bool,
    pub(crate) full_delta: bool,
    pub id: String,
    pub kind: WorkspaceKind,
    pub revision: u64,
    pub owner_agent: Option<String>,
    pub description: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub schematic: UniversalSchematic,
    pub hdl: Option<HdlBoardState>,
    pub sim: Option<LiveSimState>,
    pub sim_dirty: bool,
    pub undo: Vec<WorkspaceSnapshot>,
    pub redo: Vec<WorkspaceSnapshot>,
    pub checkpoints: BTreeMap<String, WorkspaceSnapshot>,
    pub dependencies: Vec<WorkspaceDependency>,
    pub(crate) scene: crate::domains::scene::Scene,
}

impl Workspace {
    pub fn new(id: impl Into<String>, kind: WorkspaceKind) -> Self {
        let id = id.into();
        let mut schematic = UniversalSchematic::new(id.clone());
        schematic.metadata.mc_version = Some(nucleation::dataconverter::CANONICAL_DATA_VERSION);
        let hdl = match kind {
            WorkspaceKind::Hdl => Some(HdlBoardState::default()),
            WorkspaceKind::Schematic => None,
        };
        let now = now_unix_ms();
        Self {
            id,
            kind,
            revision: 0,
            owner_agent: None,
            description: None,
            created_at_ms: now,
            updated_at_ms: now,
            schematic,
            hdl,
            sim: None,
            sim_dirty: true,
            undo: Vec::new(),
            redo: Vec::new(),
            checkpoints: BTreeMap::new(),
            dependencies: Vec::new(),
            scene: Default::default(),
            managed: false,
            index: Default::default(),
            writes: Default::default(),
            last_dirty: 0,
            edit_start: None,
            panel_metadata_only: false,
            full_delta: false,
        }
    }

    pub fn from_schematic(id: impl Into<String>, schematic: UniversalSchematic) -> Self {
        let id = id.into();
        let now = now_unix_ms();
        Self {
            id,
            kind: WorkspaceKind::Schematic,
            revision: 0,
            owner_agent: None,
            description: None,
            created_at_ms: now,
            updated_at_ms: now,
            schematic,
            hdl: None,
            sim: None,
            sim_dirty: true,
            undo: Vec::new(),
            redo: Vec::new(),
            checkpoints: BTreeMap::new(),
            dependencies: Vec::new(),
            scene: Default::default(),
            managed: false,
            index: Default::default(),
            writes: Default::default(),
            last_dirty: 0,
            edit_start: None,
            panel_metadata_only: false,
            full_delta: false,
        }
    }

    pub(crate) fn into_snapshot(self) -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            revision: self.revision,
            kind: self.kind,
            schematic: self.schematic,
            hdl: self.hdl,
            dependencies: self.dependencies,
            scene: self.scene,
        }
    }

    pub fn capture_snapshot(&self) -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            dependencies: self.dependencies.clone(),
            scene: self.scene.clone(),
            revision: self.revision,
            kind: self.kind,
            schematic: self.schematic.clone(),
            hdl: self.hdl.as_ref().map(HdlBoardState::clone_state),
        }
    }

    pub fn push_undo(&mut self) {
        let snap = self.capture_snapshot();
        self.undo.push(snap);
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn restore_snapshot(&mut self, snap: WorkspaceSnapshot) {
        self.index.take();
        self.dependencies = snap.dependencies;
        self.scene = snap.scene;
        self.revision = snap.revision;
        self.kind = snap.kind;
        self.schematic = snap.schematic;
        self.hdl = snap.hdl;
        self.sim_dirty = true;
    }

    pub fn mark_mutated(&mut self) {
        self.revision += 1;
        self.updated_at_ms = now_unix_ms();
        self.sim_dirty = true;
    }

    /// Snapshot all non-air cells in this workspace as a `BTreeMap<Point, String>`.
    pub fn snapshot_cells(&self) -> BTreeMap<Point, String> {
        self.materialized_build().cells
    }

    /// List all occupied 16×16×16 chunks with block counts and SHA-256 content hashes
    /// for progressive streaming / dirty-chunk synchronization in external viewers.
    pub fn chunks_index_json(&self, use_live_sim: bool) -> Value {
        if !use_live_sim || self.sim.is_none() {
            return self.with_index(|i| i.json(self));
        }
        let cells = if use_live_sim {
            self.sim
                .as_ref()
                .map(LiveSimState::snapshot_cells)
                .unwrap_or_else(|| self.snapshot_cells())
        } else {
            self.snapshot_cells()
        };
        let mut by_chunk: BTreeMap<[i32; 3], Vec<([i32; 3], &str)>> = BTreeMap::new();
        for (&(x, y, z), st) in &cells {
            by_chunk
                .entry(chunk_of(x, y, z))
                .or_default()
                .push(([x, y, z], st.as_str()));
        }
        let chunks: Vec<Value> = by_chunk
            .into_iter()
            .map(|(c, entries)| {
                let mut hasher = Sha256::new();
                for ([x, y, z], st) in &entries {
                    hasher.update(x.to_le_bytes());
                    hasher.update(y.to_le_bytes());
                    hasher.update(z.to_le_bytes());
                    hasher.update(st.as_bytes());
                    hasher.update([0u8]);
                }
                let digest = hasher.finalize();
                let hash_hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
                json!({
                    "chunk": c,
                    "blocks": entries.len(),
                    "hash": hash_hex
                })
            })
            .collect();
        json!({
            "workspace": self.id,
            "revision": self.revision,
            "liveSim": use_live_sim && self.sim.is_some(),
            "chunkCount": chunks.len(),
            "totalBlocks": cells.len(),
            "chunks": chunks
        })
    }

    /// Match materialized_build's last non-air region wins rule, without building
    /// or stringifying a complete world for a single probe or terrain section.
    pub fn cell_state(&self, x: i32, y: i32, z: i32, live: bool) -> Option<String> {
        if let Some(sim) = self.sim.as_ref().filter(|_| live) {
            let (ox, oy, oz) = sim.offset;
            let pos = Pos::new(x.checked_sub(ox)?, y.checked_sub(oy)?, z.checked_sub(oz)?);
            let state = sim.sim.registry().descriptor(sim.sim.world().get(pos))?;
            return (state != "minecraft:air").then(|| state.to_owned());
        }
        if let Some(h) = self
            .hdl
            .as_ref()
            .filter(|_| self.kind == WorkspaceKind::Hdl)
        {
            return h.router.tile.build.cells.get(&(x, y, z)).cloned();
        }
        std::iter::once(&self.schematic.default_region)
            .chain(self.schematic.other_regions.values())
            .filter_map(|region| region.get_block(x, y, z))
            .filter(|bs| bs.name.as_str() != "minecraft:air")
            .last()
            .map(ToString::to_string)
    }

    pub(crate) fn chunk_cells(
        &self,
        cx: i32,
        cy: i32,
        cz: i32,
        live: bool,
    ) -> impl Iterator<Item = (Point, String)> + '_ {
        // Out-of-range chunk indices have no representable world coordinates.
        fn coords(chunk: i32) -> impl Iterator<Item = i32> {
            chunk
                .checked_mul(16)
                .into_iter()
                .flat_map(|lo| lo..=lo + 15)
        }
        coords(cx).flat_map(move |x| {
            coords(cy).flat_map(move |y| {
                coords(cz).filter_map(move |z| {
                    self.cell_state(x, y, z, live)
                        .map(|state| ((x, y, z), state))
                })
            })
        })
    }

    /// Return all non-air blocks within one 16×16×16 chunk formatted for `WorldModel` / `SchematicViewer`.
    pub fn chunk_blocks_json(&self, cx: i32, cy: i32, cz: i32, use_live_sim: bool) -> Value {
        let mut blocks = Vec::new();
        for ((x, y, z), state) in self.chunk_cells(cx, cy, cz, use_live_sim) {
            let (name, properties) = parse_block_state_parts(&state);
            if name.is_some() {
                blocks.push(BlockPatchEntry {
                    x,
                    y,
                    z,
                    name,
                    properties,
                });
            }
        }
        json!({
            "workspace": self.id,
            "revision": self.revision,
            "chunk": [cx, cy, cz],
            "count": blocks.len(),
            "blocks": blocks
        })
    }

    /// Build a single-chunk `UniversalSchematic` for progressive per-chunk `.glb` meshing.
    pub fn chunk_schematic(
        &self,
        cx: i32,
        cy: i32,
        cz: i32,
        use_live_sim: bool,
    ) -> Result<UniversalSchematic, String> {
        let mut schem = UniversalSchematic::new(format!("{}_chunk_{cx}_{cy}_{cz}", self.id));
        schem.metadata.mc_version = Some(nucleation::dataconverter::CANONICAL_DATA_VERSION);
        for ((x, y, z), state) in self.chunk_cells(cx, cy, cz, use_live_sim) {
            schem
                .set_block_from_string(x, y, z, &state)
                .map_err(|e| format!("chunk block ({x},{y},{z})={state}: {e}"))?;
        }
        Ok(schem)
    }

    /// Return a `UniversalSchematic` reflecting the latest geometry (projecting `hdl` if in HDL mode).
    pub fn materialized_schematic(&self) -> Result<UniversalSchematic, String> {
        match &self.hdl {
            Some(h) if self.kind == WorkspaceKind::Hdl => h.to_schematic(&self.id),
            _ => Ok(self.schematic.clone()),
        }
    }

    /// Return a `Build` (`BTreeMap<Point, String>`) suitable for `nucleation_hdl::verify::simulate`
    /// or `mc-tick` loading.
    pub fn materialized_build(&self) -> Build {
        if let Some(h) = &self.hdl {
            if self.kind == WorkspaceKind::Hdl {
                return h.router.tile.build.clone();
            }
        }
        let mut build = Build::default();
        for (bp, bs) in self.schematic.iter_blocks() {
            if bs.name.as_str() != "minecraft:air" {
                build
                    .cells
                    .insert((bp.x, bp.y, bp.z), bs.to_string());
            }
        }
        build
    }

    pub fn block_count(&self) -> usize {
        self.with_index(|i| i.count)
    }

    pub fn bounds(&self) -> Option<([i32; 3], [i32; 3])> {
        self.with_index(|i| i.bounds())
    }

    pub fn summary_json(&self) -> Value {
        let (count, chunks, bounds) = self.with_index(|i| (i.count, i.chunks.len(), i.bounds()));
        let bounds=bounds.map(|(lo,hi)| json!({"min":lo,"max":hi,"size":([0,1,2].map(|i:usize|hi[i] as i64-lo[i] as i64+1))}));
        let instances: Vec<&str> = self
            .hdl
            .as_ref()
            .map(|h| h.instances.keys().map(String::as_str).collect())
            .unwrap_or_default();
        let sim_info = self.sim.as_ref().map(|s| {
            json!({
                "loaded": true,
                "dirty": self.sim_dirty,
                "tick": s.tick,
                "watches": s.watches.keys().collect::<Vec<_>>()
            })
        });
        json!({
            "id": self.id,
            "kind": self.kind,
            "revision": self.revision,
            "panelVersions": self.scene.panels.values().map(|p| p.version()).collect::<Vec<_>>(),
            "ownerAgent": self.owner_agent,
            "description": self.description,
            "createdAtMs": self.created_at_ms,
            "updatedAtMs": self.updated_at_ms,
            "blocks": count,
            "chunks": chunks,
            "bounds": bounds,
            "instances": instances,
            "dependencies": self.dependencies,
            "undoDepth": self.undo.len(),
            "redoDepth": self.redo.len(),
            "checkpoints": self.checkpoints.keys().collect::<Vec<_>>(),
            "sim": sim_info.unwrap_or_else(|| json!({ "loaded": false }))
        })
    }

    pub fn pins_json(&self) -> Value {
        let Some(h) = &self.hdl else {
            return json!({ "inputs": {}, "outputs": {}, "instances": {} });
        };
        let map_pts = |m: &BTreeMap<String, Vec<Point>>| -> Value {
            let mut obj = serde_json::Map::new();
            for (k, pts) in m {
                let arr: Vec<Value> = pts.iter().map(|&(x, y, z)| json!([x, y, z])).collect();
                obj.insert(k.clone(), Value::Array(arr));
            }
            Value::Object(obj)
        };
        json!({
            "inputs": map_pts(&h.router.tile.inputs),
            "outputs": map_pts(&h.router.tile.outputs),
            "instances": h.instances
        })
    }

    /// Save workspace session bundle to a directory on disk (`session.json` + `schematic.litematic`).
    pub fn save_session(&self, dir: &Path) -> Result<Value, String> {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("create session dir {}: {e}", dir.display()))?;
        let schem = self.materialized_schematic()?;
        let schem_path = dir.join("schematic.litematic");
        let encoded = {
            let mgr = nucleation::formats::manager::get_manager();
            let guard = mgr.lock().map_err(|e| e.to_string())?;
            guard
                .write_auto(&schem_path.display().to_string(), &schem, None)
                .map_err(|e| format!("encode schematic: {e:?}"))?
        };
        std::fs::write(&schem_path, &encoded)
            .map_err(|e| format!("write {}: {e}", schem_path.display()))?;

        let hdl_dump = self.hdl.as_ref().map(encode_hdl_state);
        let checkpoints = encode_checkpoints(&self.checkpoints)?;
        let manifest = json!({
            "version": 1,
            "id": self.id,
            "kind": self.kind,
            "revision": self.revision,
            "ownerAgent": self.owner_agent,
            "description": self.description,
            "createdAtMs": self.created_at_ms,
            "updatedAtMs": self.updated_at_ms,
            "schematicFile": "schematic.litematic",
            "hdl": hdl_dump,
            "dependencies": self.dependencies,
            "scene": self.scene,
            "checkpoints": checkpoints
        });
        let manifest_path = dir.join("session.json");
        std::fs::write(
            &manifest_path,
            serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?,
        )
        .map_err(|e| format!("write {}: {e}", manifest_path.display()))?;
        Ok(json!({
            "dir": dir.display().to_string(),
            "schematic": schem_path.display().to_string(),
            "manifest": manifest_path.display().to_string(),
            "blocks": self.block_count()
        }))
    }

    /// Load a previously saved workspace session directory from disk.
    pub fn load_session(id_override: Option<String>, dir: &Path) -> Result<Self, String> {
        let manifest_path = dir.join("session.json");
        let raw = std::fs::read_to_string(&manifest_path)
            .map_err(|e| format!("read {}: {e}", manifest_path.display()))?;
        let manifest: Value =
            serde_json::from_str(&raw).map_err(|e| format!("parse session.json: {e}"))?;
        let id = id_override.unwrap_or_else(|| {
            manifest
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("loaded")
                .to_string()
        });
        let kind: WorkspaceKind = serde_json::from_value(
            manifest
                .get("kind")
                .cloned()
                .unwrap_or_else(|| json!("schematic")),
        )
        .map_err(|e| format!("invalid kind in session.json: {e}"))?;
        let schem_file = manifest
            .get("schematicFile")
            .and_then(Value::as_str)
            .unwrap_or("schematic.litematic");
        let schem_bytes = std::fs::read(dir.join(schem_file))
            .map_err(|e| format!("read schematic {schem_file}: {e}"))?;
        let schematic = {
            let mgr = nucleation::formats::manager::get_manager();
            let guard = mgr.lock().map_err(|e| e.to_string())?;
            guard
                .read(&schem_bytes)
                .map_err(|e| format!("decode schematic: {e:?}"))?
        };

        let mut ws = Self::from_schematic(id.clone(), schematic.clone());
        ws.kind = kind;
        ws.revision = manifest.get("revision").and_then(Value::as_u64).unwrap_or(0);
        ws.owner_agent = manifest
            .get("ownerAgent")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        ws.description = manifest
            .get("description")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        if let Some(ts) = manifest.get("createdAtMs").and_then(Value::as_u64) {
            ws.created_at_ms = ts;
        }
        if let Some(ts) = manifest.get("updatedAtMs").and_then(Value::as_u64) {
            ws.updated_at_ms = ts;
        }
        ws.scene = crate::domains::scene::decode(&manifest)?;
        if let Some(deps) = manifest.get("dependencies") {
            if let Ok(parsed) = serde_json::from_value(deps.clone()) {
                ws.dependencies = parsed;
            }
        }
        if let Some(ckpts) = manifest.get("checkpoints") {
            ws.checkpoints = decode_checkpoints(&id, ckpts)?;
        }

        if kind == WorkspaceKind::Hdl || manifest.get("hdl").is_some_and(|v| !v.is_null()) {
            ws.hdl = Some(decode_hdl_state(
                manifest.get("hdl"),
                if kind == WorkspaceKind::Hdl {
                    Some(&schematic)
                } else {
                    None
                },
            ));
        }
        Ok(ws)
    }

    /// Serialize this workspace (including HDL state, schematic, metadata, dependencies,
    /// and named checkpoints) into a self-contained JSON value for atomic server persistence.
    fn to_persisted_json(&self) -> Result<Value, String> {
        let schematic_b64 = if self.kind == WorkspaceKind::Schematic {
            encode_schematic_litematic_b64(&self.schematic)?
        } else {
            None
        };
        let hdl_dump = self.hdl.as_ref().map(encode_hdl_state);
        let checkpoints = encode_checkpoints(&self.checkpoints)?;
        Ok(json!({
            "id": self.id,
            "kind": self.kind,
            "revision": self.revision,
            "ownerAgent": self.owner_agent,
            "description": self.description,
            "createdAtMs": self.created_at_ms,
            "updatedAtMs": self.updated_at_ms,
            "schematicLitematicB64": schematic_b64,
            "hdl": hdl_dump,
            "dependencies": self.dependencies,
            "scene": self.scene,
            "checkpoints": checkpoints
        }))
    }

    /// Restore a workspace from a JSON value produced by [`Workspace::to_persisted_json`].
    fn from_persisted_json(val: &Value) -> Result<Self, String> {
        let id = val
            .get("id")
            .and_then(Value::as_str)
            .ok_or("persisted workspace missing `id`")?
            .to_string();
        let kind: WorkspaceKind = serde_json::from_value(
            val.get("kind")
                .cloned()
                .unwrap_or_else(|| json!("schematic")),
        )
        .map_err(|e| format!("invalid kind for workspace {id:?}: {e}"))?;
        let schematic = decode_schematic_litematic_b64(
            &id,
            val.get("schematicLitematicB64").and_then(Value::as_str),
        )?;
        let mut ws = Self::from_schematic(id.clone(), schematic.clone());
        ws.kind = kind;
        ws.revision = val.get("revision").and_then(Value::as_u64).unwrap_or(0);
        ws.owner_agent = val
            .get("ownerAgent")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        ws.description = val
            .get("description")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        if let Some(ts) = val.get("createdAtMs").and_then(Value::as_u64) {
            ws.created_at_ms = ts;
        }
        if let Some(ts) = val.get("updatedAtMs").and_then(Value::as_u64) {
            ws.updated_at_ms = ts;
        }
        ws.scene = crate::domains::scene::decode(&val)?;
        if let Some(deps) = val.get("dependencies") {
            if let Ok(parsed) = serde_json::from_value(deps.clone()) {
                ws.dependencies = parsed;
            }
        }
        if let Some(ckpts) = val.get("checkpoints") {
            ws.checkpoints = decode_checkpoints(&id, ckpts)?;
        }
        if kind == WorkspaceKind::Hdl || val.get("hdl").is_some_and(|v| !v.is_null()) {
            ws.hdl = Some(decode_hdl_state(
                val.get("hdl"),
                if kind == WorkspaceKind::Hdl {
                    Some(&schematic)
                } else {
                    None
                },
            ));
        }
        Ok(ws)
    }
}

fn encode_schematic_litematic_b64(schem: &UniversalSchematic) -> Result<Option<String>, String> {
    let has_blocks = schem
        .iter_blocks()
        .any(|(_, bs)| bs.name.as_str() != "minecraft:air");
    if !has_blocks {
        return Ok(None);
    }
    let encoded = {
        let mgr = nucleation::formats::manager::get_manager();
        let guard = mgr.lock().map_err(|e| e.to_string())?;
        guard
            .write_auto("state.litematic", schem, None)
            .map_err(|e| format!("encode schematic: {e:?}"))?
    };
    Ok(Some(
        base64::engine::general_purpose::STANDARD.encode(&encoded),
    ))
}

fn decode_schematic_litematic_b64(
    name: &str,
    b64: Option<&str>,
) -> Result<UniversalSchematic, String> {
    match b64 {
        Some(s) if !s.is_empty() => {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(s)
                .map_err(|e| format!("decode schematic base64: {e}"))?;
            let mgr = nucleation::formats::manager::get_manager();
            let guard = mgr.lock().map_err(|e| e.to_string())?;
            guard
                .read(&bytes)
                .map_err(|e| format!("decode schematic litematic: {e:?}"))
        }
        _ => {
            let mut s = UniversalSchematic::new(name.to_string());
            s.metadata.mc_version = Some(nucleation::dataconverter::CANONICAL_DATA_VERSION);
            Ok(s)
        }
    }
}

fn encode_hdl_state(h: &HdlBoardState) -> Value {
    let cells: Vec<([i32; 3], String)> = h
        .router
        .tile
        .build
        .cells
        .iter()
        .map(|(&(x, y, z), st)| ([x, y, z], st.clone()))
        .collect();
    let labels: Vec<([i32; 3], String)> = h
        .router
        .tile
        .build
        .labels
        .iter()
        .map(|(&(x, y, z), l)| ([x, y, z], l.clone()))
        .collect();
    let inputs: BTreeMap<String, Vec<[i32; 3]>> = h
        .router
        .tile
        .inputs
        .iter()
        .map(|(k, v)| (k.clone(), v.iter().map(|&(x, y, z)| [x, y, z]).collect()))
        .collect();
    let outputs: BTreeMap<String, Vec<[i32; 3]>> = h
        .router
        .tile
        .outputs
        .iter()
        .map(|(k, v)| (k.clone(), v.iter().map(|&(x, y, z)| [x, y, z]).collect()))
        .collect();
    let occupied_cells: BTreeMap<String, Vec<[i32; 3]>> = h
        .instances
        .iter()
        .filter(|(_, m)| !m.occupied_cells.is_empty())
        .map(|(k, m)| (k.clone(), m.occupied_cells.clone()))
        .collect();
    json!({
        "cells": cells,
        "instances": h.instances,
        "occupiedCells": occupied_cells,
        "labels": labels,
        "inputs": inputs,
        "outputs": outputs
    })
}

fn decode_hdl_state(
    hdl_val: Option<&Value>,
    fallback_schematic: Option<&UniversalSchematic>,
) -> HdlBoardState {
    let mut hdl = HdlBoardState::default();
    let mut loaded_exact_cells = false;
    if let Some(hobj) = hdl_val.and_then(Value::as_object) {
        if let Some(cells) = hobj.get("cells").and_then(Value::as_array) {
            for entry in cells {
                if let Some(arr) = entry.as_array() {
                    if arr.len() == 2 {
                        if let (Ok(p), Some(st)) = (
                            serde_json::from_value::<[i32; 3]>(arr[0].clone()),
                            arr[1].as_str(),
                        ) {
                            hdl.router
                                .tile
                                .build
                                .cells
                                .insert((p[0], p[1], p[2]), st.to_string());
                            loaded_exact_cells = true;
                        }
                    }
                }
            }
        }
        if let Some(inst) = hobj.get("instances") {
            if let Ok(mut map) = serde_json::from_value::<BTreeMap<String, InstanceMeta>>(inst.clone()) {
                if let Some(occ_map) = hobj
                    .get("occupiedCells")
                    .and_then(|v| serde_json::from_value::<BTreeMap<String, Vec<[i32; 3]>>>(v.clone()).ok())
                {
                    for (name, cells) in occ_map {
                        if let Some(meta) = map.get_mut(&name) {
                            meta.occupied_cells = cells;
                        }
                    }
                }
                hdl.instances = map;
            }
        }
        if let Some(labels) = hobj.get("labels").and_then(Value::as_array) {
            for entry in labels {
                if let Some(arr) = entry.as_array() {
                    if arr.len() == 2 {
                        if let (Ok(p), Some(l)) = (
                            serde_json::from_value::<[i32; 3]>(arr[0].clone()),
                            arr[1].as_str(),
                        ) {
                            hdl.router
                                .tile
                                .build
                                .labels
                                .insert((p[0], p[1], p[2]), l.to_string());
                        }
                    }
                }
            }
        }
        for (field, target) in [
            ("inputs", &mut hdl.router.tile.inputs),
            ("outputs", &mut hdl.router.tile.outputs),
        ] {
            if let Some(map) = hobj.get(field).and_then(Value::as_object) {
                for (k, v) in map {
                    if let Ok(pts) = serde_json::from_value::<Vec<[i32; 3]>>(v.clone()) {
                        target.insert(
                            k.clone(),
                            pts.into_iter().map(|p| (p[0], p[1], p[2])).collect(),
                        );
                    }
                }
            }
        }
    }
    if !loaded_exact_cells {
        if let Some(schematic) = fallback_schematic {
            for (bp, bs) in schematic.iter_blocks() {
                if bs.name.as_str() != "minecraft:air" {
                    hdl.router
                        .tile
                        .build
                        .cells
                        .insert((bp.x, bp.y, bp.z), bs.to_string());
                }
            }
        }
    }
    hdl
}

fn encode_checkpoints(
    checkpoints: &BTreeMap<String, WorkspaceSnapshot>,
) -> Result<BTreeMap<String, Value>, String> {
    let mut out = BTreeMap::new();
    for (label, snap) in checkpoints {
        let schematic_b64 = if snap.kind == WorkspaceKind::Schematic {
            encode_schematic_litematic_b64(&snap.schematic)?
        } else {
            None
        };
        let hdl = snap.hdl.as_ref().map(encode_hdl_state);
        out.insert(
            label.clone(),
            json!({
                "dependencies":snap.dependencies,"scene":snap.scene,
                "revision": snap.revision,
                "kind": snap.kind,
                "schematicLitematicB64": schematic_b64,
                "hdl": hdl
            }),
        );
    }
    Ok(out)
}

fn decode_checkpoints(
    ws_id: &str,
    val: &Value,
) -> Result<BTreeMap<String, WorkspaceSnapshot>, String> {
    let mut out = BTreeMap::new();
    let Some(map) = val.as_object() else {
        return Ok(out);
    };
    for (label, entry) in map {
        let revision = entry.get("revision").and_then(Value::as_u64).unwrap_or(0);
        let kind: WorkspaceKind = serde_json::from_value(
            entry
                .get("kind")
                .cloned()
                .unwrap_or_else(|| json!("schematic")),
        )
        .map_err(|e| format!("invalid kind in checkpoint {label:?}: {e}"))?;
        let schematic = decode_schematic_litematic_b64(
            &format!("{ws_id}@{label}"),
            entry.get("schematicLitematicB64").and_then(Value::as_str),
        )?;
        let hdl = if kind == WorkspaceKind::Hdl {
            Some(decode_hdl_state(entry.get("hdl"), Some(&schematic)))
        } else {
            None
        };
        out.insert(
            label.clone(),
            WorkspaceSnapshot {
                scene: crate::domains::scene::decode(entry)?,
                dependencies: serde_json::from_value(entry["dependencies"].clone())
                    .unwrap_or_default(),
                revision,
                kind,
                schematic,
                hdl,
            },
        );
    }
    Ok(out)
}

/// Shared multi-workspace session manager + live `WorkspaceEvent` broadcast bus +
/// multi-agent toolcall history, metrics, cross-project note board, and dynamic generator store.
#[derive(Clone)]
pub struct SessionManager {
    pub(crate) edit_lock: Arc<parking_lot::ReentrantMutex<()>>,
    // Reserve just one target per transaction. The shared map retains the
    // committed version for readers and autosaves until publication.
    active_edits: Arc<parking_lot::Mutex<BTreeMap<String, Value>>>,
    local_edit: Option<Arc<LocalEdit>>,
    pub(crate) deferred: bool,
    pub(crate) resource_pack: Option<PathBuf>,
    workspaces: Arc<Mutex<BTreeMap<String, Workspace>>>,
    events: broadcast::Sender<WorkspaceEvent>,
    history: Arc<Mutex<VecDeque<ToolCallRecord>>>,
    next_call_id: Arc<AtomicU64>,
    notes: Arc<Mutex<Vec<ProjectNote>>>,
    next_note_id: Arc<AtomicU64>,
    generators: Arc<Mutex<BTreeMap<String, GeneratorDef>>>,
    started_at: Instant,
    state_dir: Option<PathBuf>,
    save_lock: Arc<Mutex<()>>,
    save_seq: Arc<AtomicU64>,
}

struct LocalEdit {
    id: String,
    working: parking_lot::Mutex<Option<Workspace>>,
}

pub(crate) struct EditGuard<'a> {
    parent: &'a SessionManager,
    pub tx: SessionManager,
    edit: Arc<LocalEdit>,
}

impl EditGuard<'_> {
    pub fn has_writes(&self) -> bool {
        self.edit.working.lock().is_some()
    }
}

impl Drop for EditGuard<'_> {
    fn drop(&mut self) {
        let _guard = self.parent.edit_lock.lock();
        let mut map = self.parent.workspaces.lock().unwrap();
        if let Some(mut working) = self.edit.working.lock().take() {
            let committed = map.get_mut(&self.edit.id).expect("reserved workspace");
            if std::thread::panicking() {
                // Leave the last committed geometry intact on unwinding.
                committed.undo = working.undo;
                committed.redo = working.redo;
                committed.sim = working.sim;
                committed.sim_dirty = true;
            } else {
                std::mem::swap(committed, &mut working);
            }
        }
        self.parent.active_edits.lock().remove(&self.edit.id);
    }
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionManager {
    fn check_idle(&self, id: &str) -> Result<(), String> {
        if self.active_edits.lock().contains_key(id) {
            return Err(format!("workspace {id:?} is busy with another edit; retry after it finishes"));
        }
        Ok(())
    }

    pub(crate) fn begin_edit(&self, id: &str) -> Result<EditGuard<'_>, String> {
        let _guard = self.edit_lock.lock();
        self.check_idle(id)?;
        let summary = self.with_ws(id, |w| Ok(w.summary_json()))?;
        let edit = Arc::new(LocalEdit { id: id.into(), working: Default::default() });
        let mut tx = self.clone();
        tx.deferred = true;
        tx.local_edit = Some(edit.clone());
        self.active_edits.lock().insert(id.into(), summary);
        Ok(EditGuard { parent: self, tx, edit })
    }

    pub fn new() -> Self {
        Self::new_with_state_dir(None)
    }

    /// Create a session manager with optional disk persistence under `state_dir`.
    /// If `<state_dir>/session.json` already exists, all workspaces, checkpoints,
    /// dependencies, and coordination notes are restored automatically on startup.
    pub fn new_with_state_dir(state_dir: Option<PathBuf>) -> Self {
        let (tx, _) = broadcast::channel(1024);
        let mgr = Self {
            edit_lock: Default::default(),
            active_edits: Default::default(),
            local_edit: None,
            deferred: false,
            resource_pack: None,
            workspaces: Arc::new(Mutex::new(BTreeMap::new())),
            events: tx,
            history: Arc::new(Mutex::new(VecDeque::with_capacity(256))),
            next_call_id: Arc::new(AtomicU64::new(1)),
            notes: Arc::new(Mutex::new(Vec::new())),
            next_note_id: Arc::new(AtomicU64::new(1)),
            generators: Arc::new(Mutex::new(BTreeMap::new())),
            started_at: Instant::now(),
            state_dir,
            save_lock: Arc::new(Mutex::new(())),
            save_seq: Arc::new(AtomicU64::new(1)),
        };
        if let Some(dir) = mgr.state_dir.as_deref() {
            let state_file = dir.join("session.json");
            if state_file.is_file() {
                if let Err(e) = mgr.load_state_from_dir(dir) {
                    // The next save would overwrite the file we could not read,
                    // so move it aside where it can still be recovered.
                    let backup = dir.join(format!("session.unreadable-{}.json", now_unix_ms()));
                    let kept = match std::fs::rename(&state_file, &backup) {
                        Ok(()) => format!("kept as {}", backup.display()),
                        Err(err) => format!("could not be moved aside: {err}"),
                    };
                    eprintln!(
                        "nucleation-mcp warning: failed to restore state from {}: {e}; the file was {kept}",
                        state_file.display()
                    );
                }
            }
        }
        mgr
    }

    pub fn state_dir(&self) -> Option<&Path> {
        self.state_dir.as_deref()
    }

    /// Return `<workfolder>/library` when this server is backed by a fixed
    /// Nucleation workfolder (`<workfolder>/state`).
    pub fn library_dir(&self) -> Option<PathBuf> {
        let state = self.state_dir.as_deref()?;
        if state.file_name().and_then(|n| n.to_str()) == Some("state") {
            Some(state.parent()?.join("library"))
        } else {
            None
        }
    }

    /// Atomically persist all workspaces, checkpoints, dependencies, and notes to
    /// `<state_dir>/session.json` using a temp file + rename. No-op if `state_dir` is `None`.
    pub fn persist_state(&self) -> Result<(), String> {
        let Some(dir) = self.state_dir.as_deref() else {
            return Ok(());
        };
        let _edit = self.edit_lock.lock();
        let _guard = self.save_lock.lock().unwrap();

        let serialized_workspaces: Vec<Value> = {
            let g = self.workspaces.lock().unwrap();
            let mut list = Vec::with_capacity(g.len());
            for ws in g.values() {
                list.push(ws.to_persisted_json()?);
            }
            list
        };
        let (notes, next_note_id) = {
            let n = self.notes.lock().unwrap();
            (n.clone(), self.next_note_id.load(Ordering::Relaxed))
        };
        let generators = {
            let g = self.generators.lock().unwrap();
            g.clone()
        };

        let payload = json!({
            "version": 1,
            "savedAtMs": now_unix_ms(),
            "nextNoteId": next_note_id,
            "notes": notes,
            "generators": generators,
            "workspaces": serialized_workspaces
        });
        let bytes = serde_json::to_vec_pretty(&payload)
            .map_err(|e| format!("serialize session state: {e}"))?;

        std::fs::create_dir_all(dir)
            .map_err(|e| format!("create state dir {}: {e}", dir.display()))?;
        let seq = self.save_seq.fetch_add(1, Ordering::Relaxed);
        let tmp_path = dir.join(format!(
            ".session.json.tmp.{}.{seq}",
            std::process::id()
        ));
        let target_path = dir.join("session.json");
        std::fs::write(&tmp_path, &bytes)
            .map_err(|e| format!("write temp state {}: {e}", tmp_path.display()))?;
        std::fs::rename(&tmp_path, &target_path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            format!(
                "rename {} -> {}: {e}",
                tmp_path.display(),
                target_path.display()
            )
        })?;
        Ok(())
    }

    /// Best-effort persistence trigger called after mutating operations.
    pub fn persist_if_configured(&self) {
        if let Err(e) = self.persist_state() {
            eprintln!("nucleation-mcp state persist error: {e}");
        }
    }

    /// Restore server workspaces, checkpoints, dependencies, and notes from `<dir>/session.json`.
    pub fn load_state_from_dir(&self, dir: &Path) -> Result<usize, String> {
        let state_file = dir.join("session.json");
        let raw = std::fs::read_to_string(&state_file)
            .map_err(|e| format!("read {}: {e}", state_file.display()))?;
        let root: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("parse {}: {e}", state_file.display()))?;

        let mut restored_ws = BTreeMap::new();
        if let Some(arr) = root.get("workspaces").and_then(Value::as_array) {
            for item in arr {
                let ws = Workspace::from_persisted_json(item)?;
                restored_ws.insert(ws.id.clone(), ws);
            }
        } else if root.get("id").is_some() && root.get("schematicFile").is_some() {
            // Also support loading a directory saved by single-workspace `save_session`
            let ws = Workspace::load_session(None, dir)?;
            restored_ws.insert(ws.id.clone(), ws);
        }

        let restored_notes: Vec<ProjectNote> = root
            .get("notes")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let max_note_id = restored_notes.iter().map(|n| n.id).max().unwrap_or(0);
        let next_note_id = root
            .get("nextNoteId")
            .and_then(Value::as_u64)
            .unwrap_or(max_note_id + 1)
            .max(max_note_id + 1);

        let restored_generators: BTreeMap<String, GeneratorDef> = root
            .get("generators")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();

        for w in restored_ws.values_mut() {
            w.managed = true;
        }
        let count = restored_ws.len();
        {
            let _guard = self.edit_lock.lock();
            let mut g = self.workspaces.lock().unwrap();
            if !self.active_edits.lock().is_empty() {
                return Err("cannot replace the session during an active edit".into());
            }
            *g = restored_ws;
        }
        {
            let mut n = self.notes.lock().unwrap();
            *n = restored_notes;
        }
        {
            let mut gens = self.generators.lock().unwrap();
            *gens = restored_generators;
        }
        self.next_note_id.store(next_note_id, Ordering::Relaxed);
        Ok(count)
    }

    /// Register or update a dynamic procedural tile generator and persist state if configured.
    pub fn register_generator(&self, mut def: GeneratorDef) -> GeneratorDef {
        def.updated_at_ms = now_unix_ms();
        {
            let mut gens = self.generators.lock().unwrap();
            gens.insert(def.name.clone(), def.clone());
        }
        self.persist_if_configured();
        def
    }

    /// Look up a registered dynamic generator by name.
    pub fn get_generator(&self, name: &str) -> Option<GeneratorDef> {
        let gens = self.generators.lock().unwrap();
        gens.get(name).cloned()
    }

    /// List all registered dynamic generators in deterministic name order.
    pub fn list_generators(&self) -> Vec<GeneratorDef> {
        let gens = self.generators.lock().unwrap();
        gens.values().cloned().collect()
    }

    /// Remove a registered dynamic generator by name and persist state if configured.
    pub fn remove_generator(&self, name: &str) -> Result<GeneratorDef, String> {
        let removed = {
            let mut gens = self.generators.lock().unwrap();
            gens.remove(name)
                .ok_or_else(|| format!("unknown generator {name:?}"))?
        };
        self.persist_if_configured();
        Ok(removed)
    }

    /// Subscribe to real-time workspace events (used by `/events` SSE and live progressive web viewer).
    pub fn subscribe(&self) -> broadcast::Receiver<WorkspaceEvent> {
        self.events.subscribe()
    }

    pub fn emit(&self, ev: WorkspaceEvent) {
        let _ = self.events.send(ev);
    }

    /// Record a completed MCP tool call in the ring buffer and broadcast it on `/events`.
    pub fn record_tool_call(
        &self,
        agent_id: String,
        session_id: Option<String>,
        workspace: Option<String>,
        tool: String,
        op: Option<String>,
        duration_ms: u64,
        ok: bool,
        error: Option<String>,
        rev_before: Option<u64>,
        rev_after: Option<u64>,
        blocks_after: Option<usize>,
        dirty_chunks: usize,
    ) -> ToolCallRecord {
        let record = ToolCallRecord {
            id: self.next_call_id.fetch_add(1, Ordering::Relaxed),
            timestamp_ms: now_unix_ms(),
            agent_id,
            session_id,
            workspace,
            tool,
            op,
            duration_ms,
            ok,
            error,
            rev_before,
            rev_after,
            blocks_after,
            dirty_chunks,
        };
        {
            let mut h = self.history.lock().unwrap();
            if h.len() >= MAX_HISTORY {
                h.pop_front();
            }
            h.push_back(record.clone());
        }
        self.emit(WorkspaceEvent::ToolCallCompleted {
            record: record.clone(),
        });
        record
    }

    /// Query recent tool call history (newest first), optionally filtered by workspace or agent.
    pub fn history_json(
        &self,
        limit: usize,
        workspace_filter: Option<&str>,
        agent_filter: Option<&str>,
    ) -> Value {
        let h = self.history.lock().unwrap();
        let total = h.len();
        let items: Vec<ToolCallRecord> = h
            .iter()
            .rev()
            .filter(|r| {
                workspace_filter.map_or(true, |w| r.workspace.as_deref() == Some(w))
                    && agent_filter.map_or(true, |a| r.agent_id == a)
            })
            .take(limit.max(1))
            .cloned()
            .collect();
        json!({
            "totalRecorded": total,
            "returned": items.len(),
            "history": items
        })
    }

    /// Compute live server-wide and per-agent / per-workspace statistics.
    pub fn stats_json(&self) -> Value {
        let workspaces_list = self.list();
        let total_blocks: usize = workspaces_list
            .iter()
            .filter_map(|w| w.get("blocks").and_then(Value::as_u64))
            .map(|n| n as usize)
            .sum();
        let total_chunks: usize = workspaces_list
            .iter()
            .filter_map(|w| w.get("chunks").and_then(Value::as_u64))
            .map(|n| n as usize)
            .sum();

        let h = self.history.lock().unwrap();
        let total_calls = h.len();
        let mut error_calls = 0usize;
        let mut total_ms = 0u64;
        let mut by_tool: BTreeMap<String, usize> = BTreeMap::new();
        let mut by_op: BTreeMap<String, usize> = BTreeMap::new();
        let mut by_agent: BTreeMap<String, (usize, usize, Option<String>, u64)> = BTreeMap::new();
        let mut by_workspace: BTreeMap<String, (usize, usize)> = BTreeMap::new();

        for r in h.iter() {
            if !r.ok {
                error_calls += 1;
            }
            total_ms += r.duration_ms;
            *by_tool.entry(r.tool.clone()).or_insert(0) += 1;
            if let Some(op) = &r.op {
                *by_op.entry(op.clone()).or_insert(0) += 1;
            }
            let ag = by_agent
                .entry(r.agent_id.clone())
                .or_insert((0, 0, None, 0));
            ag.0 += 1;
            if !r.ok {
                ag.1 += 1;
            }
            if r.workspace.is_some() {
                ag.2 = r.workspace.clone();
            }
            ag.3 = r.timestamp_ms;

            if let Some(ws) = &r.workspace {
                let entry = by_workspace.entry(ws.clone()).or_insert((0, 0));
                entry.0 += 1;
                if !r.ok {
                    entry.1 += 1;
                }
            }
        }
        drop(h);

        let notes_count = self.notes.lock().unwrap().len();
        let agents: Vec<Value> = by_agent
            .into_iter()
            .map(|(agent, (calls, errors, last_ws, last_ts))| {
                json!({
                    "agentId": agent,
                    "calls": calls,
                    "errors": errors,
                    "lastWorkspace": last_ws,
                    "lastActiveMs": last_ts
                })
            })
            .collect();
        let workspace_calls: BTreeMap<String, Value> = by_workspace
            .into_iter()
            .map(|(w, (c, e))| (w, json!({ "calls": c, "errors": e })))
            .collect();

        json!({
            "uptimeMs": self.started_at.elapsed().as_millis() as u64,
            "workspacesCount": workspaces_list.len(),
            "totalBlocksInMemory": total_blocks,
            "totalChunksInMemory": total_chunks,
            "notesCount": notes_count,
            "toolCalls": {
                "total": total_calls,
                "errors": error_calls,
                "avgDurationMs": if total_calls == 0 { 0.0 } else { total_ms as f64 / total_calls as f64 },
                "byTool": by_tool,
                "byOp": by_op,
                "byWorkspace": workspace_calls
            },
            "agents": agents,
            "workspaces": workspaces_list
        })
    }

    /// Post a cross-project / inter-agent coordination note (broadcast to `/events`).
    pub fn post_note(
        &self,
        workspace: String,
        author: String,
        topic: String,
        status: Option<String>,
        snapshot: Option<String>,
        body: String,
        meta: Value,
    ) -> ProjectNote {
        let note = ProjectNote {
            id: self.next_note_id.fetch_add(1, Ordering::Relaxed),
            timestamp_ms: now_unix_ms(),
            workspace,
            author,
            topic,
            status,
            snapshot,
            body,
            meta,
        };
        {
            let mut n = self.notes.lock().unwrap();
            if n.len() >= MAX_NOTES {
                n.remove(0);
            }
            n.push(note.clone());
        }
        self.emit(WorkspaceEvent::NotePosted { note: note.clone() });
        self.persist_if_configured();
        note
    }

    /// List coordination notes (newest first), optionally filtered by workspace and/or topic.
    pub fn list_notes(
        &self,
        workspace_filter: Option<&str>,
        topic_filter: Option<&str>,
        limit: usize,
    ) -> Value {
        let n = self.notes.lock().unwrap();
        let items: Vec<ProjectNote> = n
            .iter()
            .rev()
            .filter(|note| {
                workspace_filter.map_or(true, |w| w == "*" || note.workspace == w || note.workspace == "*")
                    && topic_filter.map_or(true, |t| note.topic == t)
            })
            .take(limit.max(1))
            .cloned()
            .collect();
        json!({
            "count": items.len(),
            "notes": items
        })
    }

    /// Inspect upstream (`dependsOn`, with staleness check!) and downstream (`usedBy`) lineage
    /// for a workspace.
    pub fn lineage_json(&self, id: &str) -> Result<Value, String> {
        let _guard = self.edit_lock.lock();
        let g = self.workspaces.lock().unwrap();
        let ws = g
            .get(id)
            .ok_or_else(|| format!("unknown workspace {id:?}"))?;
        let depends_on: Vec<Value> = ws
            .dependencies
            .iter()
            .map(|dep| {
                let latest_rev = g.get(&dep.source_workspace).map(|src| src.revision);
                let stale = latest_rev.is_some_and(|r| r > dep.source_revision);
                json!({
                    "sourceWorkspace": dep.source_workspace,
                    "sourceSnapshot": dep.source_snapshot,
                    "embeddedRevision": dep.source_revision,
                    "latestRevision": latest_rev,
                    "stale": stale,
                    "instanceName": dep.instance_name,
                    "origin": dep.origin,
                    "embeddedAtMs": dep.embedded_at_ms
                })
            })
            .collect();
        let mut used_by = Vec::new();
        for (other_id, other_ws) in g.iter() {
            if other_id == id {
                continue;
            }
            for dep in &other_ws.dependencies {
                if dep.source_workspace == id {
                    used_by.push(json!({
                        "targetWorkspace": other_id,
                        "instanceName": dep.instance_name,
                        "embeddedRevision": dep.source_revision,
                        "stale": ws.revision > dep.source_revision,
                        "origin": dep.origin
                    }));
                }
            }
        }
        Ok(json!({
            "workspace": id,
            "revision": ws.revision,
            "dependsOn": depends_on,
            "usedBy": used_by
        }))
    }

    /// Extract a `Tile` (plus its source revision and public ports) from another workspace
    /// (live or pinned named snapshot) for cross-workspace composition!
    pub fn extract_workspace_tile(
        &self,
        source_id: &str,
        snapshot_label: Option<&str>,
        include_instance_ports: Option<bool>,
    ) -> Result<(Tile, u64, String), String> {
        let _guard = self.edit_lock.lock();
        let g = self.workspaces.lock().unwrap();
        let ws = g
            .get(source_id)
            .ok_or_else(|| format!("unknown source workspace {source_id:?}"))?;

        let (rev, kind, hdl_opt, schem_ref): (u64, WorkspaceKind, Option<&HdlBoardState>, &UniversalSchematic) =
            if let Some(label) = snapshot_label {
                let snap = ws.checkpoints.get(label).ok_or_else(|| {
                    format!("unknown snapshot {label:?} on workspace {source_id:?}")
                })?;
                (snap.revision, snap.kind, snap.hdl.as_ref(), &snap.schematic)
            } else {
                (ws.revision, ws.kind, ws.hdl.as_ref(), &ws.schematic)
            };

        let tag = match snapshot_label {
            Some(l) => format!("Workspace({source_id}@{l})"),
            None => format!("Workspace({source_id}@r{rev})"),
        };

        if let Some(hdl) = hdl_opt {
            if kind == WorkspaceKind::Hdl {
                let mut tile = Tile {
                    build: hdl.router.tile.build.clone(),
                    inputs: hdl.router.tile.inputs.clone(),
                    outputs: hdl.router.tile.outputs.clone(),
                };
                let single_inst_name = if hdl.instances.len() == 1 {
                    hdl.instances.keys().next().cloned()
                } else {
                    None
                };
                let only_auto_prefixed = single_inst_name.as_ref().is_some_and(|iname| {
                    let pfx = format!("{iname}.");
                    tile.inputs.keys().all(|k| k.starts_with(&pfx))
                        && tile.outputs.keys().all(|k| k.starts_with(&pfx))
                });
                let explicit_empty =
                    (tile.inputs.is_empty() && tile.outputs.is_empty()) || only_auto_prefixed;
                let should_inherit = include_instance_ports.unwrap_or(explicit_empty);
                if should_inherit {
                    let single_inst = hdl.instances.len() == 1;
                    for (iname, meta) in &hdl.instances {
                        for (port, pts) in &meta.inputs {
                            let converted: Vec<Point> =
                                pts.iter().map(|p| (p[0], p[1], p[2])).collect();
                            if single_inst {
                                tile.inputs
                                    .entry(port.clone())
                                    .or_insert_with(|| converted.clone());
                            }
                            tile.inputs
                                .entry(format!("{iname}.{port}"))
                                .or_insert(converted);
                        }
                        for (port, pts) in &meta.outputs {
                            let converted: Vec<Point> =
                                pts.iter().map(|p| (p[0], p[1], p[2])).collect();
                            if single_inst {
                                tile.outputs
                                    .entry(port.clone())
                                    .or_insert_with(|| converted.clone());
                            }
                            tile.outputs
                                .entry(format!("{iname}.{port}"))
                                .or_insert(converted);
                        }
                    }
                }
                return Ok((tile, rev, tag));
            }
        }

        // Fallback: schematic-mode workspace -> Tile with internal-labeled cells + any exported ports
        let mut build = Build::default();
        for (bp, bs) in schem_ref.iter_blocks() {
            if bs.name.as_str() != "minecraft:air" {
                let p = (bp.x, bp.y, bp.z);
                build.cells.insert(p, bs.to_string());
                build.labels.insert(p, "internal".to_string());
            }
        }
        let (inputs, outputs) = match hdl_opt {
            Some(hdl) => (
                hdl.router.tile.inputs.clone(),
                hdl.router.tile.outputs.clone(),
            ),
            None => (BTreeMap::new(), BTreeMap::new()),
        };
        Ok((
            Tile {
                build,
                inputs,
                outputs,
            },
            rev,
            tag,
        ))
    }

    pub fn create(
        &self,
        id: &str,
        kind: WorkspaceKind,
        overwrite: bool,
        owner_agent: Option<String>,
        description: Option<String>,
    ) -> Result<Value, String> {
        let _guard = self.edit_lock.lock();
        self.check_idle(id)?;
        let mut g = self.workspaces.lock().unwrap();
        if !overwrite && g.contains_key(id) {
            return Err(format!(
                "workspace {id:?} already exists (pass overwrite=true to replace)"
            ));
        }
        let mut ws = Workspace::new(id, kind);
        ws.owner_agent = owner_agent;
        ws.description = description;
        ws.managed = true;
        let summary = ws.summary_json();
        g.insert(id.to_string(), ws);
        drop(g);
        self.emit(WorkspaceEvent::WorkspaceCreated {
            id: id.to_string(),
            kind,
        });
        self.persist_if_configured();
        Ok(summary)
    }

    pub fn insert(&self, mut ws: Workspace, overwrite: bool) -> Result<Value, String> {
        let id = ws.id.clone();
        let kind = ws.kind;
        let summary = ws.summary_json();
        let _guard = self.edit_lock.lock();
        self.check_idle(&id)?;
        let mut g = self.workspaces.lock().unwrap();
        if !overwrite && g.contains_key(&id) {
            return Err(format!("workspace {id:?} already exists"));
        }
        ws.managed = true;
        g.insert(id.clone(), ws);
        drop(g);
        self.emit(WorkspaceEvent::WorkspaceCreated { id, kind });
        self.persist_if_configured();
        Ok(summary)
    }

    /// Insert a workspace using `ws.id` or a uniquely suffixed ID (`{base}_2`, `{base}_3`, ...)
    /// if the requested ID is already taken. Returns `(final_id, summary_json)`.
    pub fn insert_unique(&self, mut ws: Workspace) -> (String, Value) {
        let _guard = self.edit_lock.lock();
        let mut g = self.workspaces.lock().unwrap();
        let base = if ws.id.is_empty() {
            "imported".to_string()
        } else {
            ws.id.clone()
        };
        let mut candidate = base.clone();
        let mut suffix = 2u32;
        while g.contains_key(&candidate) {
            candidate = format!("{base}_{suffix}");
            suffix += 1;
        }
        ws.id = candidate.clone();
        ws.schematic.metadata.name = Some(candidate.clone());
        let kind = ws.kind;
        ws.managed = true;
        let summary = ws.summary_json();
        g.insert(candidate.clone(), ws);
        drop(g);
        self.emit(WorkspaceEvent::WorkspaceCreated {
            id: candidate.clone(),
            kind,
        });
        self.persist_if_configured();
        (candidate, summary)
    }

    pub fn close(&self, id: &str) -> Result<Value, String> {
        let _guard = self.edit_lock.lock();
        self.check_idle(id)?;
        let mut g = self.workspaces.lock().unwrap();
        g.remove(id)
            .ok_or_else(|| format!("unknown workspace {id:?}"))?;
        drop(g);
        self.emit(WorkspaceEvent::WorkspaceClosed { id: id.to_string() });
        self.persist_if_configured();
        Ok(json!({ "closed": id }))
    }

    pub fn list(&self) -> Vec<Value> {
        let _guard = self.edit_lock.lock();
        let g = self.workspaces.lock().unwrap();
        let active = self.active_edits.lock();
        g.iter().map(|(id, w)| {
            active.get(id).cloned().unwrap_or_else(|| w.summary_json())
        }).collect()
    }

    pub fn count(&self) -> usize {
        self.workspaces.lock().unwrap().len()
    }

    pub fn with_ws<R>(
        &self,
        id: &str,
        f: impl FnOnce(&Workspace) -> Result<R, String>,
    ) -> Result<R, String> {
        if let Some(edit) = self.local_edit.as_ref().filter(|e| e.id == id) {
            if let Some(ws) = edit.working.lock().as_ref() {
                return f(ws);
            }
        }
        let _guard = self.edit_lock.lock();
        let g = self.workspaces.lock().unwrap();
        let ws = g
            .get(id)
            .ok_or_else(|| format!("unknown workspace {id:?} (create one with `workspace`)"))?;
        f(ws)
    }

    pub fn with_ws_mut<R>(
        &self,
        id: &str,
        f: impl FnOnce(&mut Workspace) -> Result<R, String>,
    ) -> Result<R, String> {
        if let Some(edit) = &self.local_edit {
            if id != edit.id {
                return Err("cannot mutate a second workspace inside a transaction".into());
            }
            let mut working = edit.working.lock();
            if working.is_none() {
                // Check out the live workspace lazily. A read-only script never
                // copies its model. Keep history and the simulator on the writer.
                let mut map = self.workspaces.lock().unwrap();
                let ws = map.get_mut(id).expect("reserved workspace");
                let mut view = Workspace::new(id, ws.kind);
                view.restore_snapshot(ws.capture_snapshot());
                view.owner_agent = ws.owner_agent.clone();
                view.description = ws.description.clone();
                view.created_at_ms = ws.created_at_ms;
                view.updated_at_ms = ws.updated_at_ms;
                view.managed = true;
                view.index = ws.index.clone();
                view.checkpoints = ws.checkpoints.iter()
                    .map(|(k, v)| (k.clone(), v.clone_snap())).collect();
                *working = Some(std::mem::replace(ws, view));
            }
            return f(working.as_mut().unwrap());
        }
        let _guard = self.edit_lock.lock();
        self.check_idle(id)?;
        let mut g = self.workspaces.lock().unwrap();
        let ws = g
            .get_mut(id)
            .ok_or_else(|| format!("unknown workspace {id:?} (create one with `workspace`)"))?;
        // External Rust callers can edit the public schematic directly.
        // Only the registry transaction path guarantees tracked writes.
        ws.managed = false;
        ws.index.take();
        let result = f(ws);
        ws.managed = true;
        result
    }

    pub fn with_two_ws<R>(
        &self,
        a: &str,
        b: &str,
        f: impl FnOnce(&Workspace, &Workspace) -> Result<R, String>,
    ) -> Result<R, String> {
        if let Some(edit) = &self.local_edit {
            if let Some(local) = edit.working.lock().as_ref() {
                match (a == edit.id, b == edit.id) {
                    (true, true) => return f(local, local),
                    (true, false) => return self.with_ws(b, |other| f(local, other)),
                    (false, true) => return self.with_ws(a, |other| f(other, local)),
                    _ => {}
                }
            }
        }
        let _guard = self.edit_lock.lock();
        let g = self.workspaces.lock().unwrap();
        let wa = g
            .get(a)
            .ok_or_else(|| format!("unknown workspace {a:?}"))?;
        let wb = g
            .get(b)
            .ok_or_else(|| format!("unknown workspace {b:?}"))?;
        f(wa, wb)
    }
}
