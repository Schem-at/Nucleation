//! Serializable, self-contained simulation scenarios.
//!
//! A [`Scenario`] captures everything needed to reproduce a single run
//! bit-for-bit: schematic label/path, world origin, optional RNG seed, warmup
//! ticks, timed player/world actions, and settle horizon. Any failure produced
//! by a fuzzer or sweep exports a [`Scenario`] JSON that can be replayed
//! deterministically in the CLI, rendered to video, or stepped in-game.

use mc_tick::structure::SpawnedItem;
use mc_tick::{Pos, Simulation, StopReason};
use serde::{Deserialize, Serialize};

/// One deterministic input event injected at a scheduled tick.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// Right-click a lever, button, or note block at local coordinates.
    UseBlock {
        /// Local `[x, y, z]` coordinates.
        pos: [i32; 3],
    },
    /// Replace a block state at local coordinates.
    SetBlock {
        /// Local `[x, y, z]` coordinates.
        pos: [i32; 3],
        /// Full Minecraft block-state descriptor (e.g. `minecraft:redstone_block`).
        state: String,
    },
    /// Spawn a dropped item entity with explicit position and initial velocity.
    SpawnItem {
        /// Local `[x, y, z]` spawn coordinates.
        pos: [f64; 3],
        /// Initial `[vx, vy, vz]` velocity in blocks/tick.
        vel: [f64; 3],
        /// Item ID (e.g. `minecraft:shulker_box`).
        item_id: String,
        /// Stack count (`1..=64`).
        count: u8,
    },
    /// Update a virtual player's look angles `(yaw, pitch)` for Look Detectors.
    SetPlayerLook {
        /// Player UUID packed as four big-endian `i32`s.
        uuid: [i32; 4],
        /// Yaw in degrees.
        yaw: f32,
        /// Pitch in degrees.
        pitch: f32,
    },
}

/// An [`Action`] scheduled to fire at a specific tick offset (relative to
/// post-warmup tick 0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimedAction {
    /// Tick offset after warmup when this action fires.
    pub tick: u64,
    /// Action payload.
    #[serde(flatten)]
    pub action: Action,
}

/// Self-contained reproducible experiment recipe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Scenario {
    /// Optional human-readable label or schematic path for replay tooling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schematic: Option<String>,
    /// World hash origin `[x, y, z]` (controls locational wire-update order).
    #[serde(default)]
    pub origin: [i32; 3],
    /// Optional 64-bit RNG seed passed to [`Simulation::set_rng_seed`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rng_seed: Option<i64>,
    /// Ticks to advance before capturing the baseline and injecting actions.
    #[serde(default)]
    pub warmup_ticks: u64,
    /// Ordered or unordered list of timed actions (executed in tick order).
    #[serde(default)]
    pub actions: Vec<TimedAction>,
    /// Maximum ticks to advance after the final scheduled action.
    #[serde(default = "default_settle_ticks")]
    pub settle_ticks: u64,
    /// When `true`, stop early once the simulation becomes quiescent.
    #[serde(default = "default_true")]
    pub stop_on_quiescent: bool,
    /// Optional metadata tag describing which sweep perturbation produced this scenario.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

fn default_settle_ticks() -> u64 {
    160
}

fn default_true() -> bool {
    true
}

impl Default for Scenario {
    fn default() -> Self {
        Self {
            schematic: None,
            origin: [0, 0, 0],
            rng_seed: None,
            warmup_ticks: 0,
            actions: Vec::new(),
            settle_ticks: default_settle_ticks(),
            stop_on_quiescent: true,
            label: None,
        }
    }
}

impl Scenario {
    /// Serialize this scenario as pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Deserialize a scenario from JSON.
    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

/// Lightweight telemetry captured from running one [`Scenario`].
#[derive(Debug, Clone)]
pub struct RunSummary {
    /// Number of game ticks executed (excluding pre-captured warmup).
    pub ticks_run: u64,
    /// Final stop reason returned by the engine.
    pub stop_reason: StopReason,
    /// Optional refusal string if the engine refused a block/entity.
    pub refusal: Option<String>,
    /// Number of live item entities remaining at the end of the run.
    pub lingering_items: usize,
    /// Total item count across all containers and live item entities at end.
    pub total_items: u64,
}

/// Apply one [`Action`] to a live [`Simulation`].
pub fn apply_action(sim: &mut Simulation, action: &Action) -> Result<(), String> {
    match action {
        Action::UseBlock { pos } => {
            sim.use_block(Pos::new(pos[0], pos[1], pos[2]));
            Ok(())
        }
        Action::SetBlock { pos, state } => {
            let sid = if let Some(existing) = sim.registry().get(state) {
                existing
            } else {
                let id = sim
                    .registry_mut()
                    .intern(state)
                    .map_err(|e| format!("intern `{state}`: {e:?}"))?;
                mc_tick::intern_companions(sim.registry_mut());
                let mut table = std::mem::take(sim.behaviours_mut());
                mc_tick::register_all(sim.registry_mut(), &mut table);
                *sim.behaviours_mut() = table;
                id
            };
            sim.place_block(Pos::new(pos[0], pos[1], pos[2]), sid);
            Ok(())
        }
        Action::SpawnItem {
            pos,
            vel,
            item_id,
            count,
        } => {
            let spawned = SpawnedItem {
                pos: *pos,
                motion: *vel,
                item: (item_id.clone(), (*count).clamp(1, 64)),
                pickup_delay: 0,
                age: 0,
                on_ground: false,
            };
            sim.spawn_authored_item(&spawned);
            Ok(())
        }
        Action::SetPlayerLook { uuid, yaw, pitch } => {
            sim.set_player_look(*uuid, *yaw, *pitch);
            Ok(())
        }
    }
}

/// Count all items across every container and every live item entity.
pub fn count_total_items(sim: &Simulation) -> u64 {
    let container_items: u64 = sim
        .inventories()
        .values()
        .flat_map(|inv| inv.stacks.iter())
        .map(|s| u64::from(s.count))
        .sum();
    let entity_items: u64 = sim
        .item_entities()
        .iter()
        .map(|e| u64::from(e.item.1))
        .sum();
    container_items + entity_items
}

/// Execute `scenario` on a prepared (already warmed-up) [`Simulation`].
///
/// If `scenario.rng_seed` is `Some(seed)`, [`Simulation::set_rng_seed`] is
/// applied before the first action or tick.
pub fn execute_scenario(sim: &mut Simulation, scenario: &Scenario) -> RunSummary {
    if let Some(seed) = scenario.rng_seed {
        sim.set_rng_seed(seed);
    }

    let start_tick = sim.tick_count();
    let mut actions = scenario.actions.clone();
    actions.sort_by_key(|a| a.tick);

    let mut elapsed = 0u64;
    let mut last_reason = StopReason::Completed;
    let mut action_err: Option<String> = None;

    for timed in &actions {
        if timed.tick > elapsed {
            let gap = timed.tick - elapsed;
            last_reason = sim.run(gap);
            elapsed = timed.tick;
            if sim.refusal().is_some()
                || matches!(
                    last_reason,
                    StopReason::Unsupported | StopReason::EventChainLimit
                )
            {
                break;
            }
        }
        if let Err(e) = apply_action(sim, &timed.action) {
            action_err = Some(e);
            break;
        }
    }

    if action_err.is_none()
        && sim.refusal().is_none()
        && !matches!(
            last_reason,
            StopReason::Unsupported | StopReason::EventChainLimit
        )
        && scenario.settle_ticks > 0
    {
        last_reason = if scenario.stop_on_quiescent {
            sim.run_until_quiescent(scenario.settle_ticks)
        } else {
            sim.run(scenario.settle_ticks)
        };
    }

    let ticks_run = sim.tick_count().saturating_sub(start_tick);
    let refusal = action_err.or_else(|| sim.refusal().map(ToString::to_string));
    RunSummary {
        ticks_run,
        stop_reason: last_reason,
        refusal,
        lingering_items: sim.item_entities().len(),
        total_items: count_total_items(sim),
    }
}
