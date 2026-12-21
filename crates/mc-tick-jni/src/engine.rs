//! Core Fabric server region simulation backend wrapping `mc-tick`
//! (`live-wire-plans` hybrid compiled engine) + `mc-tick-jit` (Cranelift
//! `NativeTickGraph` native machine-code JIT).
//!
//! Designed to be completely JVM-independent so every lifecycle path — region
//! ingestion, tiered JIT promotion/fallback, live player interaction, external
//! block edits, pending-tick handoff, and net delta flushing — is verified by
//! native Rust tests.

use std::collections::HashMap;
use std::time::Instant;

use mc_tick::inventory::{Inventory, ItemStack};
use mc_tick::structure::{
    SpawnedArrow, SpawnedBody, SpawnedEntity, SpawnedItem, SpawnedMinecart, SpawnedWindCharge,
};
use mc_tick::{Bounds, Pos, Simulation, StateId, StopReason, TickPriority};
use mc_tick_jit::{NativeTickGraph, TickGraph};

/// Padding margin around the bound region inside `mc-tick` so edge blocks see air
/// cleanly without out-of-bounds panics.
const MARGIN: i32 = 4;
/// Default maximum hot gates compiled into native Cranelift machine code.
const DEFAULT_MAX_JIT_NODES: usize = 4096;

/// Which execution tier handled the most recent step/warp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ExecutionTier {
    /// Full dynamic vanilla-exact simulation (pistons, entities, fluids, crafters, etc.).
    Dynamic = 0,
    /// `mc-tick` live hybrid `CompiledTickEngine` (compiles static redstone, bails on pistons/entities).
    LiveCompiled = 1,
    /// `mc-tick-jit` Cranelift native x86_64/ARM64 `NativeTickGraph`.
    CraneliftJit = 2,
}

/// Summary statistics returned from `step` / `warp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepStats {
    pub ticks_run: u64,
    pub stop_reason: u8,
    pub tier: ExecutionTier,
    pub compiled_compiles: u64,
    pub jit_code_bytes: u64,
    pub elapsed_ns: u64,
    pub total_ticks: u64,
}

/// Authored container snapshot supplied when binding a region from `ServerLevel`.
#[derive(Debug, Clone)]
pub struct ContainerSnapshot {
    pub pos: Pos,
    pub block_name: String,
    pub stacks: Vec<ItemStack>,
    pub blocked_slots: u16,
}

/// Pending scheduled block tick imported from `ServerLevel.getBlockTicks()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduledTickSnapshot {
    pub pos: Pos,
    pub delay: u64,
    pub priority: i32,
}

/// Initial region snapshot copied from a Minecraft `ServerLevel`.
#[derive(Debug, Clone)]
pub struct RegionSnapshot {
    pub origin: Pos,
    pub size: (i32, i32, i32),
    pub data_version: i32,
    pub palette: Vec<String>,
    /// Non-air blocks in local `(0..size)` coordinates: `(local_pos, palette_index)`.
    pub blocks: Vec<(Pos, usize)>,
    pub block_entities: Vec<Pos>,
    pub comparator_outputs: Vec<(Pos, u8)>,
    pub containers: Vec<ContainerSnapshot>,
    pub pending_ticks: Vec<ScheduledTickSnapshot>,
    pub entities: Vec<SpawnedEntity>,
}

/// A single inventory slot change to flush back into a `ServerLevel` block entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventorySlotDelta {
    pub pos: Pos,
    pub slot: u8,
    pub count: u8,
    pub item_id: String,
}

/// One accelerated region hosted inside a Minecraft Fabric server.
pub struct FabricRegionEngine {
    pub origin: Pos,
    pub size: (i32, i32, i32),
    sim: Simulation,
    jit_enabled: bool,
    jit_graph: Option<NativeTickGraph>,
    /// Whether `jit_graph` has unsynced state that must be flushed back into `sim`
    /// before reading block/comparator deltas or falling back to `sim`.
    jit_dirty: bool,
    /// Dense snapshot (`y * sx * sz + z * sx + x`) of the last `StateId` flushed
    /// back to `ServerLevel`. Row-slice SIMD `memcmp` makes net diffs sub-ms even
    /// on multi-million-cell regions like PurplersSudokuGenerator.
    flushed_states: Vec<StateId>,
    /// `sim.world().state_gen()` at the last completed block-delta flush.
    last_flushed_gen: u64,
    /// Dense `u8` table (`y * sx * sz + z * sx + x`) of last flushed comparator
    /// `OutputSignal` values — O(1) array indexing with zero hashing per flush.
    flushed_comparators: Vec<u8>,
    /// `sim.world().state_gen()` at the last completed comparator-delta flush.
    last_comp_flushed_gen: u64,
    /// All container positions in the region (used as fallback if moving
    /// minecarts/item entities are present).
    all_container_positions: Vec<Pos>,
    /// Containers that can actively mutate without entities (active item-movers
    /// like hoppers/droppers/dispensers/crafters/jukeboxes and their 6-neighbors).
    /// Skips tens of thousands of static ROM barrels in large circuits.
    active_container_positions: Vec<Pos>,
    /// Last flushed inventory snapshots per container `Pos`.
    flushed_inventories: HashMap<Pos, Vec<ItemStack>>,
    last_tier: ExecutionTier,
}

fn is_active_item_mover(block_name: &str) -> bool {
    matches!(
        block_name,
        "minecraft:hopper"
            | "minecraft:dropper"
            | "minecraft:dispenser"
            | "minecraft:crafter"
            | "minecraft:jukebox"
    )
}

fn priority_from_i32(p: i32) -> TickPriority {
    match p {
        -3 => TickPriority::ExtremelyHigh,
        -2 => TickPriority::VeryHigh,
        -1 => TickPriority::High,
        0 => TickPriority::Normal,
        1 => TickPriority::Low,
        2 => TickPriority::VeryLow,
        _ => TickPriority::ExtremelyLow,
    }
}

impl FabricRegionEngine {
    /// Build a live simulation engine from a parsed `mc-tick` [`mc_tick::structure::Structure`].
    pub fn from_structure(
        structure: &mc_tick::structure::Structure,
        origin: Pos,
    ) -> Result<Self, String> {
        let mut block_names: HashMap<Pos, String> = HashMap::new();
        for &(pos, pidx) in &structure.blocks {
            if let Some(desc) = structure.palette.get(pidx) {
                let name = desc.split('[').next().unwrap_or(desc);
                if mc_tick::vanilla::container_slots(name).is_some() {
                    block_names.insert(pos, name.to_string());
                }
            }
        }
        let mut inv_map: HashMap<Pos, Vec<ItemStack>> = HashMap::new();
        for (pos, stacks) in &structure.inventories {
            inv_map.insert(*pos, stacks.clone());
        }
        let mut containers = Vec::with_capacity(block_names.len());
        for (pos, block_name) in block_names {
            let stacks = inv_map.remove(&pos).unwrap_or_default();
            let blocked_slots = structure.blocked_slots_at(pos);
            containers.push(ContainerSnapshot {
                pos,
                block_name,
                stacks,
                blocked_slots,
            });
        }
        Self::from_snapshot(RegionSnapshot {
            origin,
            size: structure.size,
            data_version: structure.data_version.unwrap_or(5023),
            palette: structure.palette.clone(),
            blocks: structure.blocks.clone(),
            block_entities: structure.block_entities.clone(),
            comparator_outputs: structure.comparator_outputs.clone(),
            containers,
            pending_ticks: Vec::new(),
            entities: structure.entities.clone(),
        })
    }

    /// Build a live simulation engine from a `ServerLevel` region snapshot.
    pub fn from_snapshot(snap: RegionSnapshot) -> Result<Self, String> {
        let (sx, sy, sz) = snap.size;
        if sx <= 0 || sy <= 0 || sz <= 0 {
            return Err(format!("invalid region size {sx}x{sy}x{sz}"));
        }
        let vol = (sx as usize)
            .checked_mul(sy as usize)
            .and_then(|v| v.checked_mul(sz as usize))
            .ok_or_else(|| "region volume overflow".to_string())?;
        if vol > 8_000_000 {
            return Err(format!(
                "region volume {vol} exceeds 8,000,000 cell safety limit"
            ));
        }

        let bounds = Bounds::new(
            Pos::new(-MARGIN, -MARGIN, -MARGIN),
            Pos::new(sx - 1 + MARGIN, sy - 1 + MARGIN, sz - 1 + MARGIN),
        );
        let mut sim = Simulation::new(bounds);
        sim.set_data_version(snap.data_version);
        sim.set_physics_origin(snap.origin);

        // Intern palette in order so StateIds are deterministic.
        let mut palette_ids: Vec<StateId> = Vec::with_capacity(snap.palette.len());
        {
            let (registry, world) = sim.registry_and_world_mut();
            for desc in &snap.palette {
                let id = registry
                    .intern(desc)
                    .map_err(|e| format!("interning `{desc}`: {e:?}"))?;
                palette_ids.push(id);
            }
            for &(pos, pidx) in &snap.blocks {
                let Some(&sid) = palette_ids.get(pidx) else {
                    return Err(format!("palette index {pidx} out of bounds"));
                };
                world.set(pos, sid);
            }
        }

        // Intern dispensable states from container items & redstone_block actuator.
        let mut extra_states: Vec<String> = vec!["minecraft:redstone_block".to_string()];
        for c in &snap.containers {
            for stack in &c.stacks {
                extra_states.extend(mc_tick::vanilla::dispensable_states(&stack.id));
            }
        }
        for desc in &extra_states {
            let _ = sim.registry_mut().intern(desc);
        }

        for &pos in &snap.block_entities {
            sim.mark_block_entity(pos);
        }
        let mut flushed_comparators = vec![0u8; vol];
        for &(pos, strength) in &snap.comparator_outputs {
            sim.set_comparator_output(pos, strength);
            if pos.x >= 0 && pos.x < sx && pos.y >= 0 && pos.y < sy && pos.z >= 0 && pos.z < sz {
                flushed_comparators[Self::cell_index(sx, sz, pos.x, pos.y, pos.z)] = strength;
            }
        }

        let mut all_container_positions = Vec::with_capacity(snap.containers.len());
        let mut mover_positions: std::collections::HashSet<Pos> = std::collections::HashSet::new();
        let mut flushed_inventories = HashMap::with_capacity(snap.containers.len());
        for c in &snap.containers {
            let Some(slots) = mc_tick::vanilla::container_slots(&c.block_name) else {
                continue;
            };
            sim.set_inventory(
                c.pos,
                Inventory {
                    slots,
                    stacks: c.stacks.clone(),
                    blocked_slots: c.blocked_slots,
                },
            );
            all_container_positions.push(c.pos);
            if is_active_item_mover(&c.block_name) {
                mover_positions.insert(c.pos);
            }
            flushed_inventories.insert(c.pos, c.stacks.clone());
        }
        let mut active_container_positions = Vec::new();
        for &pos in &all_container_positions {
            let is_active = mover_positions.contains(&pos)
                || mover_positions.contains(&Pos::new(pos.x + 1, pos.y, pos.z))
                || mover_positions.contains(&Pos::new(pos.x - 1, pos.y, pos.z))
                || mover_positions.contains(&Pos::new(pos.x, pos.y + 1, pos.z))
                || mover_positions.contains(&Pos::new(pos.x, pos.y - 1, pos.z))
                || mover_positions.contains(&Pos::new(pos.x, pos.y, pos.z + 1))
                || mover_positions.contains(&Pos::new(pos.x, pos.y, pos.z - 1));
            if is_active {
                active_container_positions.push(pos);
            }
        }

        mc_tick::intern_companions(sim.registry_mut());
        {
            let mut table = std::mem::take(sim.behaviours_mut());
            mc_tick::register_all_at(sim.registry_mut(), &mut table, snap.origin);
            *sim.behaviours_mut() = table;
        }
        if let Some(report) = sim.unknown_report() {
            return Err(format!("blocks without behaviour: {report}"));
        }

        {
            let (solidity, frictions, heights, webs) =
                mc_tick::vanilla::physics_tables(sim.registry());
            sim.set_physics_tables(solidity, frictions, heights, webs);
            let (water_kinds, bubble_kinds) = mc_tick::vanilla::fluid_tables(sim.registry());
            sim.set_fluid_tables(water_kinds, bubble_kinds);
            let lava = mc_tick::vanilla::lava_table(sim.registry());
            sim.set_lava_table(lava);
            let (rails, conductors) = mc_tick::vanilla::rail_tables(sim.registry());
            sim.set_rail_tables(rails, conductors);
        }

        // Import any live pending block ticks so active clocks never stall on bind.
        for t in &snap.pending_ticks {
            sim.schedule_tick(t.pos, t.delay.max(1), priority_from_i32(t.priority));
        }

        // Spawn entities in exact order.
        let mut refused = Vec::new();
        for ent in &snap.entities {
            if let Err(why) = Self::spawn_entity_into(&mut sim, ent) {
                refused.push(why);
            }
        }
        if !refused.is_empty() {
            return Err(format!(
                "unsupported entities in bound region:\n  - {}",
                refused.join("\n  - ")
            ));
        }

        // Register ticking block entities (e.g. hoppers).
        for &(pos, _) in &snap.blocks {
            let state = sim.world().get(pos);
            let is_ticker = sim
                .behaviours()
                .get(state)
                .is_some_and(|b| b.ticks_as_block_entity());
            if is_ticker {
                sim.add_block_entity_ticker(pos);
            }
        }

        // Snapshot initial block states so we can compute exact net diffs after any warp.
        let mut flushed_states = vec![StateId::AIR; vol];
        let row_len = sx as usize;
        for y in 0..sy {
            for z in 0..sz {
                let dst_start = Self::cell_index(sx, sz, 0, y, z);
                if let Some(src) = sim.world().row_slice(0, y, z, row_len) {
                    flushed_states[dst_start..dst_start + row_len].copy_from_slice(src);
                } else {
                    for x in 0..sx {
                        flushed_states[dst_start + x as usize] =
                            sim.world().get(Pos::new(x, y, z));
                    }
                }
            }
        }

        // Keep recording disabled so `CompiledTickEngine` can activate automatically!
        sim.discard_recording();
        let last_flushed_gen = sim.world().state_gen();

        let mut engine = Self {
            origin: snap.origin,
            size: snap.size,
            sim,
            jit_enabled: true,
            jit_graph: None,
            jit_dirty: false,
            flushed_states,
            last_flushed_gen,
            flushed_comparators,
            last_comp_flushed_gen: last_flushed_gen,
            all_container_positions,
            active_container_positions,
            flushed_inventories,
            last_tier: ExecutionTier::Dynamic,
        };
        engine.try_compile_jit();
        Ok(engine)
    }

    fn spawn_entity_into(sim: &mut Simulation, ent: &SpawnedEntity) -> Result<(), String> {
        match ent {
            SpawnedEntity::Item(item) => {
                sim.spawn_authored_item(item);
                Ok(())
            }
            SpawnedEntity::Minecart(cart) => {
                let vehicle = sim.spawn_authored_minecart(cart, None);
                for rider in &cart.passengers {
                    sim.spawn_authored_rider(vehicle, rider)?;
                }
                Ok(())
            }
            SpawnedEntity::FurnaceMinecart(cart) => {
                sim.spawn_authored_furnace_minecart(cart, None)?;
                Ok(())
            }
            SpawnedEntity::Body(body) => {
                let vehicle = sim.spawn_authored_body(body)?;
                for rider in &body.passengers {
                    sim.spawn_authored_rider(vehicle, rider)?;
                }
                Ok(())
            }
            SpawnedEntity::Arrow(arrow) => {
                sim.spawn_authored_arrow(arrow);
                Ok(())
            }
            SpawnedEntity::WindCharge(wc) => {
                sim.spawn_authored_wind_charge(wc);
                Ok(())
            }
        }
    }

    #[inline]
    fn cell_index(sx: i32, sz: i32, x: i32, y: i32, z: i32) -> usize {
        (y as usize) * (sx as usize) * (sz as usize) + (z as usize) * (sx as usize) + (x as usize)
    }

    #[inline]
    fn in_bounds(&self, pos: Pos) -> bool {
        pos.x >= 0
            && pos.x < self.size.0
            && pos.y >= 0
            && pos.y < self.size.1
            && pos.z >= 0
            && pos.z < self.size.2
    }

    /// Attempt to compile the current `Simulation` into a Cranelift native
    /// `NativeTickGraph` (Tier 2). Silently keeps `None` if the region contains
    /// pistons, observers, crafters, hoppers, or entities — in which case Tier 1
    /// `CompiledTickEngine` + Tier 0 dynamic `Simulation` handle it automatically.
    fn try_compile_jit(&mut self) {
        if !self.jit_enabled || self.jit_graph.is_some() {
            return;
        }
        if !self.sim.is_quiescent()
            || !self.sim.minecarts().is_empty()
            || !self.sim.entity_bodies().is_empty()
            || !self.sim.item_entities().is_empty()
            || !self.sim.arrows().is_empty()
            || !self.sim.wind_charges().is_empty()
        {
            return;
        }
        if let Ok(graph) = TickGraph::compile(&self.sim) {
            if let Ok(native) = NativeTickGraph::compile(graph, DEFAULT_MAX_JIT_NODES) {
                self.jit_graph = Some(native);
                self.jit_dirty = false;
            }
        }
    }

    /// Flush any unsynced Cranelift JIT state back into `self.sim`.
    fn flush_jit_to_sim(&mut self) {
        if self.jit_dirty {
            if let Some(ref mut jit) = self.jit_graph {
                jit.sync_to_sim(&mut self.sim);
            }
            self.jit_dirty = false;
        }
    }

    /// Drop any active Cranelift JIT plan (e.g. after an external block edit or entity spawn).
    fn drop_jit(&mut self) {
        self.flush_jit_to_sim();
        self.jit_graph = None;
    }

    /// Spawn an entity into a live engine (drops Tier 2 JIT if active).
    pub fn spawn_entity(&mut self, ent: &SpawnedEntity) -> Result<(), String> {
        self.drop_jit();
        Self::spawn_entity_into(&mut self.sim, ent)
    }

    /// Schedule a pending block tick (e.g. imported from `ServerLevel`).
    pub fn schedule_pending_tick(&mut self, pos: Pos, delay: u64, priority: i32) {
        self.drop_jit();
        self.sim
            .schedule_tick(pos, delay.max(1), priority_from_i32(priority));
    }

    /// Export currently pending block ticks as `(local_pos, remaining_delay)` so
    /// unbinding can hand active clocks back to vanilla `ServerLevel`.
    pub fn export_pending_ticks(&mut self) -> Vec<(Pos, u64)> {
        self.flush_jit_to_sim();
        let now = self.sim.tick_count();
        self.sim
            .pending_ticks()
            .into_iter()
            .filter(|&(_, pos)| self.in_bounds(pos))
            .map(|(at, pos)| (pos, at.saturating_sub(now).max(1)))
            .collect()
    }

    /// Toggle Tier 2 Cranelift native JIT compilation on/off.
    pub fn set_jit_enabled(&mut self, enabled: bool) {
        self.jit_enabled = enabled;
        if !enabled {
            self.drop_jit();
        } else {
            self.try_compile_jit();
        }
    }

    /// Toggle opt-in fast wire-network collapsing on `mc-tick`.
    pub fn set_fast_wire(&mut self, enabled: bool) {
        self.sim.set_fast_wire(enabled);
    }

    /// Return the current block-state descriptor strings for indices `from_index..len`.
    pub fn palette_descriptors_since(&self, from_index: usize) -> Vec<String> {
        let reg = self.sim.registry();
        let total = reg.len();
        if from_index >= total {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(total - from_index);
        for i in from_index..total {
            out.push(
                reg.descriptor(StateId(i as u16))
                    .unwrap_or("minecraft:air")
                    .to_string(),
            );
        }
        out
    }

    /// Forward a player right-click on a lever, button, or note block inside the region.
    pub fn use_block(&mut self, local_pos: Pos) -> Result<(), String> {
        if !self.in_bounds(local_pos) {
            return Err(format!("pos {local_pos:?} out of region bounds"));
        }
        if let Some(ref mut jit) = self.jit_graph {
            if jit.use_block(local_pos).is_ok() {
                self.jit_dirty = true;
                return Ok(());
            }
            // Block wasn't a JIT-managed lever/button (e.g. note block) -> drop back to sim.
            self.drop_jit();
        }
        self.sim.use_block(local_pos);
        Ok(())
    }

    /// Forward an external block edit (player placement/break, WorldEdit, Axiom).
    pub fn set_block(&mut self, local_pos: Pos, descriptor: &str) -> Result<(), String> {
        if !self.in_bounds(local_pos) {
            return Err(format!("pos {local_pos:?} out of region bounds"));
        }
        self.drop_jit();

        let state = if let Some(existing) = self.sim.registry().get(descriptor) {
            existing
        } else {
            let sid = self
                .sim
                .registry_mut()
                .intern(descriptor)
                .map_err(|e| format!("interning `{descriptor}`: {e:?}"))?;
            mc_tick::intern_companions(self.sim.registry_mut());
            let mut table = std::mem::take(self.sim.behaviours_mut());
            mc_tick::register_all_at(self.sim.registry_mut(), &mut table, self.origin);
            *self.sim.behaviours_mut() = table;
            let (solidity, frictions, heights, webs) =
                mc_tick::vanilla::physics_tables(self.sim.registry());
            self.sim.set_physics_tables(solidity, frictions, heights, webs);
            let (water_kinds, bubble_kinds) = mc_tick::vanilla::fluid_tables(self.sim.registry());
            self.sim.set_fluid_tables(water_kinds, bubble_kinds);
            let lava = mc_tick::vanilla::lava_table(self.sim.registry());
            self.sim.set_lava_table(lava);
            let (rails, conductors) = mc_tick::vanilla::rail_tables(self.sim.registry());
            self.sim.set_rail_tables(rails, conductors);
            sid
        };

        self.sim.place_block(local_pos, state);
        // If an external edit places an active item-mover or container, track it
        // (and its 6-neighbors) in `active_container_positions`.
        let block_name = descriptor.split('[').next().unwrap_or(descriptor);
        if mc_tick::vanilla::container_slots(block_name).is_some() {
            if !self.all_container_positions.contains(&local_pos) {
                self.all_container_positions.push(local_pos);
            }
            if !self.active_container_positions.contains(&local_pos) {
                self.active_container_positions.push(local_pos);
            }
        }
        if is_active_item_mover(block_name) {
            for d in [
                Pos::new(1, 0, 0),
                Pos::new(-1, 0, 0),
                Pos::new(0, 1, 0),
                Pos::new(0, -1, 0),
                Pos::new(0, 0, 1),
                Pos::new(0, 0, -1),
            ] {
                let nb = Pos::new(local_pos.x + d.x, local_pos.y + d.y, local_pos.z + d.z);
                if self.all_container_positions.contains(&nb)
                    && !self.active_container_positions.contains(&nb)
                {
                    self.active_container_positions.push(nb);
                }
            }
        }
        // Mark the edited block as already present in Minecraft so we don't echo it back
        // unless subsequent redstone updates mutate it.
        let idx = Self::cell_index(
            self.size.0,
            self.size.2,
            local_pos.x,
            local_pos.y,
            local_pos.z,
        );
        self.flushed_states[idx] = state;
        Ok(())
    }

    /// Update a player's look vector `(yaw, pitch)` for `AIM_DEFLECT`.
    pub fn set_player_look(&mut self, uuid: [i32; 4], yaw: f32, pitch: f32) {
        self.sim.set_player_look(uuid, yaw, pitch);
    }

    /// Update a player's position and look vector in local coordinates.
    pub fn set_player(&mut self, uuid: [i32; 4], pos: [f64; 3], yaw: f32, pitch: f32) {
        self.sim.set_player(uuid, pos, yaw, pitch);
    }

    /// Advance the region by up to `ticks` game ticks (optionally stopping early on quiescence).
    pub fn step(&mut self, ticks: u64, stop_on_quiescent: bool) -> StepStats {
        let t0 = Instant::now();

        if self.jit_enabled && self.jit_graph.is_none() {
            self.try_compile_jit();
        }

        if let Some(ref mut jit) = self.jit_graph {
            let (ticks_run, stop_reason) = if stop_on_quiescent {
                let ran = jit.run_until_quiescent(ticks);
                let reason = if jit.is_quiescent() { 1 } else { 2 };
                (ran, reason)
            } else {
                jit.run(ticks);
                (ticks, 0)
            };
            if ticks_run > 0 {
                self.jit_dirty = true;
            }
            self.last_tier = ExecutionTier::CraneliftJit;
            let elapsed_ns = t0.elapsed().as_nanos().min(u64::MAX as u128) as u64;
            return StepStats {
                ticks_run,
                stop_reason,
                tier: ExecutionTier::CraneliftJit,
                compiled_compiles: self.sim.compiled_tick_compiles(),
                jit_code_bytes: jit.code_bytes() as u64,
                elapsed_ns,
                total_ticks: jit.tick_count(),
            };
        }

        let start_tick = self.sim.tick_count();
        let reason = if stop_on_quiescent {
            self.sim.run_until_quiescent(ticks)
        } else {
            self.sim.run(ticks)
        };
        let ticks_run = self.sim.tick_count().saturating_sub(start_tick);

        let tier = if self.sim.compiled_tick_active() {
            ExecutionTier::LiveCompiled
        } else {
            ExecutionTier::Dynamic
        };
        self.last_tier = tier;
        let stop_reason = match reason {
            StopReason::Completed => 0,
            StopReason::Quiescent => 1,
            StopReason::BudgetExhausted => 2,
            StopReason::EventChainLimit => 3,
            StopReason::Unsupported => 4,
        };
        let elapsed_ns = t0.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        StepStats {
            ticks_run,
            stop_reason,
            tier,
            compiled_compiles: self.sim.compiled_tick_compiles(),
            jit_code_bytes: 0,
            elapsed_ns,
            total_ticks: self.sim.tick_count(),
        }
    }

    /// Compute and drain net changed blocks since the last flush as packed
    /// `[lx, ly, lz, state_id_raw, ...]`.
    ///
    /// Fast paths:
    /// 1. O(1) skip when `world.state_gen() == last_flushed_gen` (idle / unchanged ticks).
    /// 2. Row-slice SIMD `memcmp` (`cur_row == flushed_row`) skips unchanged rows
    ///    across multi-million-cell regions in microseconds.
    pub fn drain_block_deltas(&mut self) -> Vec<i32> {
        self.flush_jit_to_sim();
        let cur_gen = self.sim.world().state_gen();
        if cur_gen == self.last_flushed_gen {
            return Vec::new();
        }
        self.last_flushed_gen = cur_gen;

        let (sx, sy, sz) = self.size;
        let row_len = sx as usize;
        let mut out = Vec::new();
        let world = self.sim.world();
        let mut row_base = 0usize;
        for y in 0..sy {
            for z in 0..sz {
                let flushed_row = &mut self.flushed_states[row_base..row_base + row_len];
                if let Some(cur_row) = world.row_slice(0, y, z, row_len) {
                    if cur_row != flushed_row {
                        for x in 0..row_len {
                            let cur = cur_row[x];
                            if cur != flushed_row[x] {
                                flushed_row[x] = cur;
                                out.push(x as i32);
                                out.push(y);
                                out.push(z);
                                out.push(i32::from(cur.raw()));
                            }
                        }
                    }
                } else {
                    for x in 0..row_len {
                        let cur = world.get(Pos::new(x as i32, y, z));
                        if cur != flushed_row[x] {
                            flushed_row[x] = cur;
                            out.push(x as i32);
                            out.push(y);
                            out.push(z);
                            out.push(i32::from(cur.raw()));
                        }
                    }
                }
                row_base += row_len;
            }
        }
        out
    }

    /// Compute and drain changed comparator `OutputSignal` values as packed
    /// `[lx, ly, lz, signal, ...]`.
    pub fn drain_comparator_deltas(&mut self) -> Vec<i32> {
        self.flush_jit_to_sim();
        let cur_gen = self.sim.world().state_gen();
        if cur_gen == self.last_comp_flushed_gen {
            return Vec::new();
        }
        self.last_comp_flushed_gen = cur_gen;

        let (sx, _, sz) = self.size;
        let mut out = Vec::new();
        for (&pos, &strength) in self.sim.comparator_outputs() {
            if !self.in_bounds(pos) {
                continue;
            }
            let idx = Self::cell_index(sx, sz, pos.x, pos.y, pos.z);
            if self.flushed_comparators[idx] != strength {
                self.flushed_comparators[idx] = strength;
                out.push(pos.x);
                out.push(pos.y);
                out.push(pos.z);
                out.push(i32::from(strength));
            }
        }
        out
    }

    /// Compute and drain changed container slots since the last flush.
    ///
    /// In vanilla Java Edition, block inventories only mutate via active item-movers
    /// (`hopper`, `dropper`, `dispenser`, `crafter`, `jukebox`), their 6-neighbors,
    /// or `hopper_minecart`s pulling from the block directly above them. Static ROM
    /// barrels/chests/furnaces/composters far from movers cannot change and are
    /// skipped in O(1).
    pub fn drain_inventory_deltas(&mut self) -> Vec<InventorySlotDelta> {
        let mut out = Vec::new();
        for i in 0..self.active_container_positions.len() {
            let pos = self.active_container_positions[i];
            self.collect_inventory_delta(pos, &mut out);
        }
        // If minecarts exist, a hopper_minecart can also pull from the container directly above it.
        if !self.sim.minecarts().is_empty() {
            let cart_above: Vec<Pos> = self
                .sim
                .minecarts()
                .iter()
                .map(|c| {
                    Pos::new(
                        c.pos[0].floor() as i32,
                        c.pos[1].floor() as i32 + 1,
                        c.pos[2].floor() as i32,
                    )
                })
                .collect();
            for pos in cart_above {
                self.collect_inventory_delta(pos, &mut out);
            }
        }
        out
    }

    fn collect_inventory_delta(&mut self, pos: Pos, out: &mut Vec<InventorySlotDelta>) {
        let Some(inv) = self.sim.inventory(pos) else {
            return;
        };
        let prev = self.flushed_inventories.get(&pos);
        if prev.is_some_and(|p| p == &inv.stacks) {
            return;
        }
        let max_slots = inv.slots as u8;
        for slot in 0..max_slots {
            let cur_stack = inv.stacks.iter().find(|s| s.slot == slot);
            let prev_stack = prev.and_then(|p| p.iter().find(|s| s.slot == slot));
            let changed = match (cur_stack, prev_stack) {
                (None, None) => false,
                (Some(a), Some(b)) => a.id != b.id || a.count != b.count,
                _ => true,
            };
            if changed {
                match cur_stack {
                    Some(s) => out.push(InventorySlotDelta {
                        pos,
                        slot,
                        count: s.count,
                        item_id: s.id.clone(),
                    }),
                    None => out.push(InventorySlotDelta {
                        pos,
                        slot,
                        count: 0,
                        item_id: String::new(),
                    }),
                }
            }
        }
        self.flushed_inventories.insert(pos, inv.stacks.clone());
    }

    /// Read refusal error if the simulation stopped with `StopReason::Unsupported`.
    pub fn refusal(&self) -> Option<&str> {
        self.sim.refusal()
    }

    /// Current execution tier.
    pub fn last_tier(&self) -> ExecutionTier {
        self.last_tier
    }

    /// Number of currently queued ticks.
    pub fn pending_tick_count(&self) -> usize {
        self.sim.pending_ticks().len()
    }

    /// Helper to construct a `SpawnedEntity::Arrow`.
    #[allow(clippy::too_many_arguments)]
    pub fn build_spawned_arrow(
        pos: [f64; 3],
        motion: [f64; 3],
        owner: Option<[i32; 4]>,
        in_ground: bool,
        in_block_state: Option<String>,
        life: u32,
        pickup: u8,
        damage: f64,
        left_owner: bool,
    ) -> SpawnedEntity {
        SpawnedEntity::Arrow(SpawnedArrow {
            pos,
            motion,
            owner,
            in_ground,
            in_block_state,
            life,
            pickup,
            damage,
            left_owner,
        })
    }

    pub fn build_spawned_wind_charge(
        kind: String,
        pos: [f64; 3],
        motion: [f64; 3],
        acceleration_power: f64,
        owner: Option<[i32; 4]>,
    ) -> SpawnedEntity {
        SpawnedEntity::WindCharge(SpawnedWindCharge {
            kind,
            pos,
            motion,
            acceleration_power,
            owner,
        })
    }

    pub fn build_spawned_body(
        kind: String,
        pos: [f64; 3],
        motion: [f64; 3],
        leashed: bool,
        passengers: Vec<SpawnedEntity>,
    ) -> SpawnedEntity {
        SpawnedEntity::Body(SpawnedBody {
            egg_lay_time: None,
            kind,
            pos,
            motion,
            leashed,
            passengers,
        })
    }

    pub fn build_spawned_item(
        pos: [f64; 3],
        motion: [f64; 3],
        item_id: String,
        count: u8,
        pickup_delay: u32,
        age: u32,
        on_ground: bool,
    ) -> SpawnedEntity {
        SpawnedEntity::Item(SpawnedItem {
            age,
            on_ground,
            pos,
            motion,
            item: (item_id, count),
            pickup_delay,
        })
    }

    pub fn build_spawned_minecart(
        kind: String,
        pos: [f64; 3],
        motion: [f64; 3],
        yaw: f64,
        items: Vec<ItemStack>,
        passengers: Vec<SpawnedEntity>,
    ) -> SpawnedEntity {
        SpawnedEntity::Minecart(SpawnedMinecart {
            no_gravity: false,
            on_ground: true,
            kind,
            items,
            pos,
            motion,
            yaw,
            passengers,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_logic_region_promotes_to_cranelift_jit_and_flushes_net_deltas() {
        let snap = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (4, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:lever[face=floor,facing=east,powered=false]".into(),
                "minecraft:repeater[delay=2,facing=west,locked=false,powered=false]".into(),
                "minecraft:redstone_lamp[lit=false]".into(),
            ],
            blocks: vec![
                (Pos::new(0, 0, 0), 0),
                (Pos::new(1, 0, 0), 0),
                (Pos::new(2, 0, 0), 0),
                (Pos::new(0, 1, 0), 1),
                (Pos::new(1, 1, 0), 2),
                (Pos::new(2, 1, 0), 3),
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        engine.use_block(Pos::new(0, 1, 0)).expect("flip lever");
        let stats = engine.step(20, true);
        assert_eq!(stats.tier, ExecutionTier::CraneliftJit);
        assert!(stats.jit_code_bytes > 0);
        assert_eq!(stats.stop_reason, 1); // Quiescent

        let deltas = engine.drain_block_deltas();
        assert!(!deltas.is_empty());
        let mut lamp_lit = false;
        let palette = engine.palette_descriptors_since(0);
        for chunk in deltas.chunks_exact(4) {
            if chunk[0] == 2 && chunk[1] == 1 && chunk[2] == 0 {
                let desc = &palette[chunk[3] as usize];
                assert_eq!(desc, "minecraft:redstone_lamp[lit=true]");
                lamp_lit = true;
            }
        }
        assert!(lamp_lit, "expected lit lamp delta");
        assert!(engine.drain_block_deltas().is_empty());
    }

    #[test]
    fn dynamic_crafter_region_flushes_inventory_deltas() {
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (3, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:lever[face=floor,facing=east,powered=false]".into(),
                "minecraft:crafter[crafting=false,orientation=east_up,triggered=false]".into(),
                "minecraft:barrel[facing=up,open=false]".into(),
            ],
            blocks: vec![
                (Pos::new(0, 0, 0), 0),
                (Pos::new(1, 0, 0), 0),
                (Pos::new(2, 0, 0), 0),
                (Pos::new(0, 1, 0), 1),
                (Pos::new(1, 1, 0), 2),
                (Pos::new(2, 1, 0), 3),
            ],
            block_entities: vec![Pos::new(1, 1, 0), Pos::new(2, 1, 0)],
            comparator_outputs: vec![],
            containers: vec![
                ContainerSnapshot {
                    pos: Pos::new(1, 1, 0),
                    block_name: "minecraft:crafter".into(),
                    stacks: (0..9)
                        .map(|s| ItemStack {
                            slot: s,
                            id: "minecraft:iron_ingot".into(),
                            count: 1,
                            contents: None,
                        })
                        .collect(),
                    blocked_slots: 0,
                },
                ContainerSnapshot {
                    pos: Pos::new(2, 1, 0),
                    block_name: "minecraft:barrel".into(),
                    stacks: vec![],
                    blocked_slots: 0,
                },
            ],
            pending_ticks: vec![],
            entities: vec![],
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        engine.use_block(Pos::new(0, 1, 0)).expect("power crafter");
        let stats = engine.step(20, true);
        assert_ne!(stats.tier, ExecutionTier::CraneliftJit);
        assert_eq!(stats.stop_reason, 1);

        let inv_deltas = engine.drain_inventory_deltas();
        assert!(
            inv_deltas
                .iter()
                .any(|d| d.pos == Pos::new(2, 1, 0) && d.item_id == "minecraft:iron_block" && d.count == 1),
            "expected iron_block crafted into barrel, got {inv_deltas:?}"
        );
        assert!(engine.drain_inventory_deltas().is_empty());
    }

    #[test]
    fn pending_ticks_round_trip_on_bind_and_unbind() {
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (2, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:repeater[delay=4,facing=west,locked=false,powered=true]".into(),
            ],
            blocks: vec![
                (Pos::new(0, 0, 0), 0),
                (Pos::new(0, 1, 0), 1),
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![ScheduledTickSnapshot {
                pos: Pos::new(0, 1, 0),
                delay: 5,
                priority: -1,
            }],
            entities: vec![],
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        let exported = engine.export_pending_ticks();
        assert_eq!(exported, vec![(Pos::new(0, 1, 0), 5)]);
        engine.step(2, false);
        let exported2 = engine.export_pending_ticks();
        assert_eq!(exported2, vec![(Pos::new(0, 1, 0), 3)]);
    }
}
