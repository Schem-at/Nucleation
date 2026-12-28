use super::{is_comparator, SimCollision, Simulation, StopReason, MAX_EVENT_CHAIN};
use crate::behaviour::{BlockChange, TickCtx};
use crate::phase::{Phase, PHASE_ORDER};
#[cfg(feature = "live-wire-plans")]
use crate::pos::Dir;
use crate::pos::Pos;
use crate::schedule::BlockEvent;
use crate::state::StateId;

impl Simulation {
    /// Whether the random-tick pass can change anything.
    pub(crate) fn random_ticks_matter(&self) -> bool {
        self.random_tick_speed != 0 && self.behaviours.has_random_tickers()
    }

    /// Draw this tick's cells — `randomTickSpeed` attempts per 4096 blocks —
    /// and keep those whose block reacts.
    fn draw_random_ticks(&mut self) {
        let bounds = self.world.bounds();
        let (min, max) = (bounds.min, bounds.max);
        let size = (
            (max.x - min.x + 1).max(1),
            (max.y - min.y + 1).max(1),
            (max.z - min.z + 1).max(1),
        );
        let volume = i64::from(size.0) * i64::from(size.1) * i64::from(size.2);
        let attempts = ((volume + 4095) / 4096) * i64::from(self.random_tick_speed);
        for _ in 0..attempts {
            let pos = Pos::new(
                min.x + self.random_rng.next_int(size.0),
                min.y + self.random_rng.next_int(size.1),
                min.z + self.random_rng.next_int(size.2),
            );
            // A custom behaviour may turn a later cell into one that reacts.
            if self.behaviours.has_custom || self.behaviours.ticks_randomly(self.world.get(pos)) {
                self.random_hits.push(pos);
            }
        }
    }

    /// One random-tick pass, over the cells already drawn this tick if any.
    fn run_random_ticks(&mut self) {
        if self.random_hits.is_empty() {
            self.draw_random_ticks();
        }
        let mut hits = std::mem::take(&mut self.random_hits);
        for pos in hits.drain(..) {
            let state = self.world.get(pos);
            if !self.behaviours.ticks_randomly(state) {
                continue;
            }
            let Some(behaviour) = self.behaviours.get(state) else {
                continue;
            };
            let mut ctx = TickCtx {
                drain: Some(crate::behaviour::Drain {
                    pending: &mut self.pending,
                    unknown_seen: &mut self.unknown_seen,
                    upd_log: self.upd_log.as_mut(),
                    phase: self.phase,
                }),
                behaviours: Some(&self.behaviours),
                world: &mut self.world,
                ticks: &mut self.ticks,
                fluids: &mut self.fluids,
                events: &mut self.events,
                states: &self.registry,
                tick: self.tick,
                boundary: false,
                updates: &mut self.updates,
                moves: &mut self.moves,
                toggles: &mut self.toggles,
                comparator_out: &mut self.comparator_out,
                inventories: &mut self.inventories,
                hopper_state: &mut self.hopper_state,
                commands: &self.commands,
                command_powered: &mut self.command_powered,
                tickers: &mut self.tickers,
                item_entities: &mut self.item_entities,
                minecarts: &mut self.minecarts,
                conductors: &self.conductors,
                inv_log: self.inv_log.as_mut(),
                log: self.log.as_mut(),
            };
            behaviour.on_random_tick(&mut ctx, pos);
            self.propagate();
        }
        self.random_hits = hits;
    }

    #[cfg(feature = "live-wire-plans")]
    pub(crate) fn flush_and_drop_compiled(&mut self) {
        self.world.clear_compiled_owned();
        if let Some(mut eng) = self.compiled_tick.take() {
            eng.flush_all_into(
                &mut self.world,
                &mut self.comparator_out,
                &mut self.toggles,
                &mut self.ticks,
                self.tick,
            );
        }
        self.compiled_tick_rejected = false;
        self.compiled_tick_cooldown = 0;
        self.compiled_tick_bails = 0;
        self.compiled_tick_clean_ticks = 0;
        self.compiled_hoppers_idle = false;
    }

    /// Flush the compiled engine back to full `Simulation` after a dynamic
    /// boundary event (e.g. a piston move escaping its dynamic pocket) and
    /// schedule adaptive hybrid re-entry once the dynamic activity settles.
    #[cfg(feature = "live-wire-plans")]
    fn bail_compiled_to_dynamic(
        &mut self,
        mut eng: Box<crate::compiled_tick::CompiledTickEngine>,
        in_tick: bool,
    ) {
        let large_graph = eng.node_count() > 4096;
        self.world.clear_compiled_owned();
        eng.flush_all_into(
            &mut self.world,
            &mut self.comparator_out,
            &mut self.toggles,
            &mut self.ticks,
            self.tick,
        );
        self.ticks.set_sequence(eng.next_seq());
        if !self.hybrid_blocked_scratch.is_empty() {
            let blocked = std::mem::take(&mut self.hybrid_blocked_scratch);
            self.in_tick = in_tick;
            for (pos, from, kind) in blocked {
                self.updates
                    .push(crate::behaviour::UpdateEntry::single(pos, from, kind));
                self.propagate();
            }
            self.in_tick = false;
            self.phase = None;
        }
        if self.compiled_tick_clean_ticks >= 32 {
            self.compiled_tick_bails = 0;
        } else {
            self.compiled_tick_bails = self.compiled_tick_bails.saturating_add(1).min(5);
        }
        self.compiled_tick_clean_ticks = 0;
        self.compiled_hoppers_idle = false;
        self.compiled_tick_large = large_graph;
        let base_cd = if large_graph { 40u32 } else { 4u32 };
        self.compiled_tick_cooldown = base_cd << self.compiled_tick_bails.min(3);
    }

    /// Hand the current tick over to the interpreter partway through and run
    /// what is still owed of it: every phase from `from` on. Must run before
    /// `tick` advances: the hand-over schedules relative to it.
    #[cfg(feature = "live-wire-plans")]
    fn finish_bailed_tick(
        &mut self,
        eng: Box<crate::compiled_tick::CompiledTickEngine>,
        from: Phase,
    ) -> Option<StopReason> {
        self.bail_compiled_to_dynamic(eng, true);
        let random_ticks = std::mem::take(&mut self.random_ticks_owed);
        self.in_tick = true;
        for phase in PHASE_ORDER.into_iter().filter(|&phase| phase >= from) {
            if phase == Phase::ChunkManager && !random_ticks {
                continue;
            }
            let stop = self
                .run_phase(phase)
                .or_else(|| self.refusal().map(|_| StopReason::Unsupported));
            if stop.is_some() {
                self.in_tick = false;
                self.phase = None;
                return stop;
            }
        }
        self.emit_entity_events();
        self.evict_out_of_bounds_entities();
        self.in_tick = false;
        self.phase = None;
        None
    }

    /// Whether the compiled tick engine is currently active on this simulation.
    /// Never, without the `live-wire-plans` feature.
    pub fn compiled_tick_active(&self) -> bool {
        #[cfg(feature = "live-wire-plans")]
        return self.compiled_tick.is_some();
        #[cfg(not(feature = "live-wire-plans"))]
        false
    }

    /// Whether the compiled tick engine permanently rejected this circuit as
    /// dynamic/piston-dominated (e.g., giant piston doors, flying machines).
    pub fn compiled_tick_rejected(&self) -> bool {
        #[cfg(feature = "live-wire-plans")]
        {
            self.compiled_tick_rejected
        }
        #[cfg(not(feature = "live-wire-plans"))]
        {
            false
        }
    }

    /// Probe whether this simulation can compile into `CompiledTickEngine`
    /// right now without advancing a tick. Returns `true` if compiled is active,
    /// or `false` if ineligible/deferred (setting `compiled_tick_rejected()`
    /// immediately for piston-dominated builds).
    pub fn probe_compiled_tick(&mut self) -> bool {
        #[cfg(feature = "live-wire-plans")]
        {
            if self.ensure_compiled_tick() {
                return true;
            }
            if !self.compiled_tick_rejected
                && self.compiled_tick.is_none()
                && !self.world.wire_nets_enabled()
            {
                self.compiled_tick_rejected = true;
            }
            false
        }
        #[cfg(not(feature = "live-wire-plans"))]
        {
            false
        }
    }

    /// How many times the compiled tick engine has compiled or re-entered.
    #[cfg(feature = "live-wire-plans")]
    pub fn compiled_tick_compiles(&self) -> u64 {
        self.compiled_tick_compiles
    }

    /// Whether every registered block-entity ticker (hopper) is currently
    /// guaranteed to be a no-op (zero cooldown, and either disabled or empty
    /// with no non-empty container above and no nearby/moving item entity).
    #[cfg(feature = "live-wire-plans")]
    fn all_hoppers_idle(&self) -> bool {
        if self.tickers.is_empty() {
            return true;
        }
        if !self.minecarts.is_empty() || !self.world.working.is_empty() {
            return false;
        }
        let mut any_moving_item = false;
        for item in &self.item_entities.items {
            if !item.removed
                && (!item.on_ground
                    || item.vel[0] != 0.0
                    || item.vel[2] != 0.0
                    || item.stuck.is_some())
            {
                any_moving_item = true;
                break;
            }
        }
        let rules = self.behaviours.vanilla_rules();
        for &tpos in &self.tickers {
            if self
                .hopper_state
                .get(&tpos)
                .is_some_and(|h| h.cooldown > 0)
            {
                return false;
            }
            let state = self.world.get(tpos);
            let flags = self.behaviours.flags_of(state);
            if flags & crate::behaviour::FLAG_HOPPER_DISABLED != 0 {
                continue;
            }
            if flags & crate::behaviour::FLAG_NON_TOPO_BOUNDARY == 0 {
                return false;
            }
            if any_moving_item {
                return false;
            }
            if !self.item_entities.items.is_empty() {
                let smin = [
                    f64::from(tpos.x),
                    f64::from(tpos.y) + 0.6875,
                    f64::from(tpos.z),
                ];
                let smax = [
                    f64::from(tpos.x) + 1.0,
                    f64::from(tpos.y) + 2.0,
                    f64::from(tpos.z) + 1.0,
                ];
                for item in &self.item_entities.items {
                    if item.removed {
                        continue;
                    }
                    let (emin, emax) = crate::entity::item_aabb(item.pos);
                    if emin[0] < smax[0]
                        && emax[0] > smin[0]
                        && emin[1] < smax[1]
                        && emax[1] > smin[1]
                        && emin[2] < smax[2]
                        && emax[2] > smin[2]
                    {
                        return false;
                    }
                }
            }
            if self
                .inventories
                .get(&tpos)
                .is_some_and(|inv| !inv.is_empty())
            {
                return false;
            }
            let above = tpos.offset(Dir::Up);
            if self
                .inventories
                .get(&above)
                .is_some_and(|inv| !inv.is_empty())
            {
                return false;
            }
            if let Some(ref r) = rules {
                if let Some((segs, len)) =
                    crate::components::PowerSource::container_segments_fast(
                        r.as_ref(),
                        &self.world,
                        above,
                    )
                {
                    for &(seg_pos, _) in &segs[..len] {
                        if self
                            .inventories
                            .get(&seg_pos)
                            .is_some_and(|inv| !inv.is_empty())
                        {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    /// Suppress or re-enable internal `CompiledTickEngine` auto-promotion
    /// (used by external hybrid Cranelift JIT partitions that own the static
    /// logic domain themselves while keeping `Simulation` for dynamic pockets).
    pub fn set_compiled_tick_suppressed(&mut self, suppressed: bool) {
        #[cfg(feature = "live-wire-plans")]
        {
            self.compiled_tick_suppressed = suppressed;
            if suppressed {
                self.flush_and_drop_compiled();
            }
        }
        #[cfg(not(feature = "live-wire-plans"))]
        let _ = suppressed;
    }

    #[cfg(feature = "live-wire-plans")]
    fn compiled_eligible(&self) -> bool {
        if self.compiled_tick_suppressed
            || !self.world.wire_nets_enabled()
            || self.behaviours.has_custom
            || self.log.is_some()
            || self.upd_log.is_some()
            || self.timeline.is_some()
            || crate::diagnostics::tracing()
            || self.ticking.is_some()
            || !self.fluids.is_empty()
            || !self.commands.is_empty()
            || !self.world.jukebox_ticks.is_empty()
            || !self.world.creaking_hearts.is_empty()
            || !self.world.item_frames.is_empty()
            || !self.item_entities.eggs.is_empty()
            || !self.item_entities.falling.is_empty()
            || !self.item_entities.pending_spawns.is_empty()
            || self.item_entities.wire_orientation.is_some()
            || !self.minecarts.is_empty()
            || !self.tnts.is_empty()
            || !self.arrows.is_empty()
            || !self.wind_charges.is_empty()
            || !self.breeze_ai.is_empty()
            || (self.world.sim_bounds().is_some() && !self.item_entities.items.is_empty())
            || self
                .bodies
                .iter()
                .any(|b| !matches!(b.physics, crate::entity::BodyPhysics::Frozen { .. }))
            || self.refusal().is_some()
        {
            return false;
        }
        // Only allow hopper tickers in hybrid compiled mode; jukeboxes and
        // creaking hearts run in dynamic mode.
        for &tpos in &self.tickers {
            let state = self.world.get(tpos);
            if self.behaviours.flags_of(state) & crate::behaviour::FLAG_NON_TOPO_BOUNDARY == 0 {
                return false;
            }
        }
        true
    }

    #[cfg(feature = "live-wire-plans")]
    fn ensure_compiled_tick(&mut self) -> bool {
        if self.compiled_tick.is_some() {
            if self.compiled_eligible() {
                return true;
            }
            let eng = self.compiled_tick.take().unwrap();
            self.bail_compiled_to_dynamic(eng, false);
            return false;
        }
        if self.compiled_tick_rejected
            || self.compiled_tick_cooldown > 0
            || !self.moves.is_empty()
            || !self.events.is_empty()
            || !self.compiled_eligible()
        {
            return false;
        }
        let has_projectiles = !self.arrows.is_empty()
            || !self.wind_charges.is_empty()
            || !self.breeze_ai.is_empty();
        let outcome = loop {
            let outcome = crate::compiled_tick::CompiledTickEngine::try_compile(
                &self.world,
                &self.behaviours,
                &self.comparator_out,
                &self.inventories,
                &self.minecarts,
                &self.ticks,
                &self.toggles,
                &self.compiled_dynamic_sources,
                &self.compiled_dynamic_zone,
                has_projectiles,
            );
            match outcome {
                crate::compiled_tick::TryCompileOutcome::Racing(gates) => {
                    self.compiled_dynamic_zone.extend(gates);
                }
                outcome => break outcome,
            }
        };
        match outcome {
            crate::compiled_tick::TryCompileOutcome::Compiled(mut eng) => {
                // Keep any pending Boundary/DynamicEmitter ticks in `self.ticks`;
                // remove only compiled-node ticks now owned by `eng`.
                let _ = self
                    .ticks
                    .extract_matching(|p| eng.contains_compiled_node(p));
                eng.sync_seq(self.ticks.sequence());
                let owned = eng.take_compiled_owned();
                self.world.set_compiled_owned(owned);
                self.compiled_hoppers_idle = self.all_hoppers_idle();
                self.compiled_tick = Some(eng);
                self.compiled_tick_clean_ticks = 0;
                self.compiled_tick_compiles += 1;
                true
            }
            crate::compiled_tick::TryCompileOutcome::Racing(_)
            | crate::compiled_tick::TryCompileOutcome::RetryLater => {
                self.compiled_tick_cooldown = self.compiled_tick_cooldown.max(8);
                false
            }
            crate::compiled_tick::TryCompileOutcome::Ineligible => {
                self.compiled_tick_rejected = true;
                // Piston-dominated builds that are permanently ineligible for
                // CompiledTickEngine avoid live-wire-plan invalidation overhead
                // (2x-5x faster on piston map displays!).
                self.world.set_live_wire_plans(false);
                false
            }
        }
    }

    #[cfg(feature = "live-wire-plans")]
    fn dispatch_boundary_hits(&mut self, hits: Vec<crate::compiled_tick::BoundaryHit>) {
        for hit in hits {
            let count = self.ticks.number_from(hit.seq);
            if hit.own_shapes {
                self.updates
                    .push(crate::behaviour::UpdateEntry::own_shapes(hit.pos));
                self.propagate();
            }
            self.updates
                .push(crate::behaviour::UpdateEntry::single(hit.pos, hit.from, hit.kind));
            self.propagate();
            self.ticks.number_on(count);
        }
    }

    #[cfg(feature = "live-wire-plans")]
    fn run_one_dynamic_tick(&mut self, entry: crate::schedule::ScheduledTick) {
        self.ticks.starting(entry.pos);
        let state = self.world.get(entry.pos);
        let mut ctx = TickCtx {
            drain: Some(crate::behaviour::Drain {
                pending: &mut self.pending,
                unknown_seen: &mut self.unknown_seen,
                upd_log: self.upd_log.as_mut(),
                phase: self.phase,
            }),
            behaviours: Some(&self.behaviours),
            world: &mut self.world,
            ticks: &mut self.ticks,
            fluids: &mut self.fluids,
            events: &mut self.events,
            states: &self.registry,
            tick: self.tick,
            boundary: false,
            updates: &mut self.updates,
            moves: &mut self.moves,
            toggles: &mut self.toggles,
            comparator_out: &mut self.comparator_out,
            inventories: &mut self.inventories,
            hopper_state: &mut self.hopper_state,
            commands: &self.commands,
            command_powered: &mut self.command_powered,
            tickers: &mut self.tickers,
            item_entities: &mut self.item_entities,
            minecarts: &mut self.minecarts,
            conductors: &self.conductors,
            inv_log: self.inv_log.as_mut(),
            log: self.log.as_mut(),
        };
        if !self
            .behaviours
            .dispatch_scheduled_tick(state, &mut ctx, entry.pos)
        {
            self.unknown_seen.push(state);
        }
        self.propagate();
    }

    /// Validate changes produced by a dynamic boundary/pocket pass (due
    /// dynamic ticks, `boundary_hits`, `BlockEvents`, `Entities`, or
    /// `BlockEntities`). Returns `true` if all mutations stayed inside the
    /// dynamic zone and were safely reflected into `eng`, or `false` if a full
    /// bailout to Dynamic mode is required.
    #[cfg(feature = "live-wire-plans")]
    fn apply_hybrid_changes(
        &mut self,
        eng: &mut Box<crate::compiled_tick::CompiledTickEngine>,
        now: u64,
    ) -> bool {
        let mut changed = std::mem::take(&mut self.hybrid_changed_scratch);
        let mut dirty_invs = std::mem::take(&mut self.hybrid_invs_scratch);
        let mut dirty_comps = std::mem::take(&mut self.hybrid_comps_scratch);
        let mut blocked = std::mem::take(&mut self.hybrid_blocked_scratch);
        self.world
            .end_hybrid_tracking(&mut changed, &mut dirty_invs, &mut dirty_comps, &mut blocked);
        eng.sync_seq(self.ticks.sequence());

        let mut ok = self.fluids.is_empty()
            && self.item_entities.eggs.is_empty()
            && self.item_entities.falling.is_empty()
            && self.item_entities.pending_spawns.is_empty()
            && self.minecarts.is_empty()
            && self.refusal().is_none()
            && self.compiled_eligible();

        if ok {
            for &(pos, prev, next) in &changed {
                if self.world.is_compiled_owned(pos) {
                    self.compiled_dynamic_zone.insert(pos);
                    ok = false;
                    break;
                }
                let same = self.registry.same_block(prev, next);
                if same
                    && (eng.is_dynamic_emitter(pos)
                        || eng.is_wire_state(prev)
                        || (self.behaviours.flags_of(prev)
                            & crate::behaviour::FLAG_NON_TOPO_BOUNDARY
                            != 0))
                {
                    continue;
                }
                if eng.is_d_core(&self.world, pos)
                    || eng.check_isolated_dynamic_change(&self.world, pos)
                {
                    continue;
                }
                self.compiled_dynamic_zone.insert(pos);
                ok = false;
                break;
            }
        }

        if ok {
            for &(pos, prev, next) in &changed {
                let seen = !self.behaviours.only_locks(prev, next);
                if !eng.sync_dynamic_emitter(&self.world, &self.comparator_out, pos, seen, now)
                {
                    eng.notify_external_shape_change(pos, now);
                    // A copper bulb changes its comparator reading in place.
                    if !self.registry.same_block(prev, next)
                        || eng.has_analog_signal(
                            &self.world,
                            &self.inventories,
                            &self.minecarts,
                            pos,
                        )
                    {
                        eng.refresh_analog_near(
                            &self.world,
                            &self.inventories,
                            &self.minecarts,
                            pos,
                            now,
                        );
                    }
                }
            }
            for &cpos in &dirty_comps {
                eng.sync_dynamic_emitter(&self.world, &self.comparator_out, cpos, false, now);
            }
            if !dirty_invs.is_empty() {
                self.compiled_hoppers_idle = false;
                for &cpos in &dirty_invs {
                    eng.refresh_analog_near(
                        &self.world,
                        &self.inventories,
                        &self.minecarts,
                        cpos,
                        now,
                    );
                }
            }
            let extracted = self
                .ticks
                .extract_matching(|p| eng.contains_compiled_node(p));
            for entry in extracted {
                eng.absorb_compiled_tick(entry);
            }
            for (pos, from, kind) in blocked.drain(..) {
                match kind {
                    crate::behaviour::UpdateKind::Neighbor => eng.wake_lamp(pos, now),
                    crate::behaviour::UpdateKind::Shape => eng.update_dust_shape(pos, from, now),
                }
            }
        }
        // Otherwise `blocked` stays: the hand-over delivers what is in it.

        changed.clear();
        dirty_invs.clear();
        dirty_comps.clear();
        self.hybrid_changed_scratch = changed;
        self.hybrid_invs_scratch = dirty_invs;
        self.hybrid_comps_scratch = dirty_comps;
        self.hybrid_blocked_scratch = blocked;
        ok
    }

    #[cfg(feature = "live-wire-plans")]
    fn drain_hybrid_boundary_hits(
        &mut self,
        eng: &mut Box<crate::compiled_tick::CompiledTickEngine>,
        in_tick: bool,
    ) -> bool {
        let mut rounds = 0u8;
        while eng.has_boundary_hits() {
            rounds += 1;
            if rounds > 16 {
                return false;
            }
            eng.sync_seam_to_world(&mut self.world, &mut self.comparator_out);
            let hits = eng.take_boundary_hits();
            self.ticks.set_sequence(eng.next_seq());
            self.in_tick = in_tick;
            self.world.begin_hybrid_tracking();
            self.dispatch_boundary_hits(hits);
            self.in_tick = false;
            self.phase = None;
            self.compiled_hoppers_idle = false;
            // Between ticks, delays count from the last completed tick.
            let now = self.tick.saturating_sub(u64::from(!in_tick));
            if !self.apply_hybrid_changes(eng, now) {
                return false;
            }
        }
        true
    }

    /// Execute one tick in hybrid compiled mode (co-executing non-topology
    /// boundaries and isolated dynamic piston/dispenser/item pockets without
    /// bailing or recompiling the surrounding compiled redstone graph).
    /// Returns the stop reason, if any, and, if the interpreter has to take
    /// over, the first phase of this tick it still owes. A phase that has run
    /// must not run again: entities would move twice.
    #[cfg(feature = "live-wire-plans")]
    fn step_compiled_hybrid(
        &mut self,
        eng: &mut Box<crate::compiled_tick::CompiledTickEngine>,
    ) -> (Option<StopReason>, Option<Phase>) {
        let dyn_due = self.ticks.has_due(self.tick);
        let has_items = !self.item_entities.items.is_empty();
        let has_projectiles = !self.arrows.is_empty()
            || !self.wind_charges.is_empty()
            || !self.breeze_ai.is_empty();
        // What stands on a plate keeps it down; nothing else a body does matters here.
        let has_bodies = !self.bodies.is_empty() && self.behaviours.any_entity_inside;
        let has_moves = !self.moves.is_empty();
        self.random_ticks_owed = self.random_ticks_matter();

        if !dyn_due
            && !self.random_ticks_owed
            && self.compiled_hoppers_idle
            && !has_moves
            && !has_items
            && !has_bodies
            && !has_projectiles
            && self.events.is_empty()
        {
            // Ultra-fast pure compiled tick path: runs the whole tick in one
            // tight burst unless a boundary hit occurs mid-tick, in which case
            // we dispatch the boundary at that exact sub-tick point and resume!
            eng.collect_due(self.tick);
            let total_c = eng.due_len();
            let mut ci = eng.run_due_range(self.tick, 0, total_c);
            if ci == total_c && !eng.has_boundary_hits() {
                eng.finish_step(self.tick);
                return (None, None);
            }
            while eng.has_boundary_hits() || ci < total_c {
                if eng.has_boundary_hits() && !self.drain_hybrid_boundary_hits(eng, true) {
                    eng.requeue_due_range(ci, total_c);
                    return (None, Some(Phase::BlockTicks));
                }
                if ci < total_c {
                    ci = eng.run_due_range(self.tick, ci, total_c);
                }
            }
            eng.finish_step(self.tick);
        } else {
            // 1. BlockTicks: exact 2-way `(priority, seq)` merge between compiled
            //    and dynamic queues so priority/sequence ordering matches vanilla.
            eng.collect_due(self.tick);
            let total_c = eng.due_len();
            if !dyn_due {
                let mut ci = 0usize;
                while ci < total_c {
                    ci = eng.run_due_range(self.tick, ci, total_c);
                    if eng.has_boundary_hits() && !self.drain_hybrid_boundary_hits(eng, true) {
                        eng.requeue_due_range(ci, total_c);
                        return (None, Some(Phase::BlockTicks));
                    }
                }
            } else {
                let mut dyn_due_vec = std::mem::take(&mut self.hybrid_due_scratch);
                self.ticks.collect_due_into(self.tick, &mut dyn_due_vec);
                eng.expect_lamps(&dyn_due_vec);
                let total_d = dyn_due_vec.len();
                let mut ci = 0usize;
                let mut di = 0usize;
                let mut bailed = false;
                while ci < total_c || di < total_d {
                    if ci < total_c
                        && (di >= total_d
                            || eng.due_entry_key(ci)
                                <= (dyn_due_vec[di].priority, dyn_due_vec[di].sequence))
                    {
                        let mut end_c = ci + 1;
                        while end_c < total_c
                            && (di >= total_d
                                || eng.due_entry_key(end_c)
                                    <= (dyn_due_vec[di].priority, dyn_due_vec[di].sequence))
                        {
                            end_c += 1;
                        }
                        ci = eng.run_due_range(self.tick, ci, end_c);
                        if eng.has_boundary_hits() && !self.drain_hybrid_boundary_hits(eng, true) {
                            bailed = true;
                            break;
                        }
                    } else {
                        eng.sync_seam_to_world(&mut self.world, &mut self.comparator_out);
                        self.ticks.set_sequence(eng.next_seq());
                        self.in_tick = true;
                        self.phase = Some(Phase::BlockTicks);
                        self.world.begin_hybrid_tracking();
                        let entry = dyn_due_vec[di];
                        di += 1;
                        eng.interpreted_turn(entry.pos);
                        self.run_one_dynamic_tick(entry);
                        // The next one may read a gate through compiled dust.
                        let unheard = |world: &crate::world::World,
                                       eng: &crate::compiled_tick::CompiledTickEngine| {
                            let (blocks, comparators) = world.hybrid_changes();
                            !blocks.iter().any(|&(pos, ..)| eng.listens_to(pos))
                                && !comparators.iter().any(|&pos| eng.listens_to(pos))
                        };
                        while di < total_d
                            && unheard(&self.world, eng)
                            && (ci >= total_c
                                || (dyn_due_vec[di].priority, dyn_due_vec[di].sequence)
                                    < eng.due_entry_key(ci))
                        {
                            let next_entry = dyn_due_vec[di];
                            di += 1;
                            eng.interpreted_turn(next_entry.pos);
                            self.run_one_dynamic_tick(next_entry);
                        }
                        self.in_tick = false;
                        self.phase = None;
                        self.compiled_hoppers_idle = false;
                        if !self.apply_hybrid_changes(eng, self.tick)
                            || (eng.has_boundary_hits() && !self.drain_hybrid_boundary_hits(eng, true))
                        {
                            bailed = true;
                            break;
                        }
                    }
                }
                if bailed {
                    eng.requeue_due_range(ci, total_c);
                    for entry in &dyn_due_vec[di..total_d] {
                        self.ticks.starting(entry.pos);
                        self.ticks.adopt(crate::schedule::ScheduledTick {
                            target: entry.target.max(self.tick),
                            ..*entry
                        });
                    }
                    dyn_due_vec.clear();
                    self.hybrid_due_scratch = dyn_due_vec;
                    return (None, Some(Phase::BlockTicks));
                }
                dyn_due_vec.clear();
                self.hybrid_due_scratch = dyn_due_vec;
            }
            eng.finish_step(self.tick);
            if eng.has_boundary_hits() && !self.drain_hybrid_boundary_hits(eng, true) {
                return (None, Some(Phase::BlockTicks));
            }
        }

        // Random ticks. Melting ice sets water flowing, which is the interpreter's job.
        if self.random_ticks_owed {
            self.draw_random_ticks();
            if !self.random_hits.is_empty() {
                return (None, Some(Phase::ChunkManager));
            }
            self.random_ticks_owed = false;
        }

        // 2. BlockEvents (pistons, note blocks, etc.)
        if !self.events.is_empty() {
            if eng.has_seam_dirty() {
                eng.sync_seam_to_world(&mut self.world, &mut self.comparator_out);
            }
            self.ticks.set_sequence(eng.next_seq());
            self.in_tick = true;
            self.world.begin_hybrid_tracking();
            let stop = self.run_phase(Phase::BlockEvents);
            self.in_tick = false;
            self.phase = None;
            self.compiled_hoppers_idle = false;
            if stop.is_some()
                || !self.apply_hybrid_changes(eng, self.tick)
                || (eng.has_boundary_hits() && !self.drain_hybrid_boundary_hits(eng, true))
            {
                return (stop, Some(Phase::BlockEvents));
            }
        }

        // 3. Entities (dropped item entities + Breeze/arrow/wind-charge look detectors)
        if !self.item_entities.items.is_empty() || has_bodies || has_projectiles {
            if !self.behaviours.any_entity_inside
                && self.minecarts.is_empty()
                && self.tnts.is_empty()
            {
                // Zero-sync fast path for item-entity and projectile motion:
                // collision queries never read compiled redstone power states.
                if !self.item_entities.items.is_empty() {
                    let in_flight = if has_moves {
                        self.blocks_in_flight_to_ordinary_motion()
                    } else {
                        Vec::new()
                    };
                    let collision = SimCollision {
                        world: &self.world,
                        solidity: &self.solidity,
                        frictions: &self.frictions,
                        heights: &self.heights,
                        shapes: &self.shapes,
                        physics_origin: self.physics_origin,
                        webs: &self.webs,
                        water_kinds: &self.water_kinds,
                        lava_kinds: &self.lava_kinds,
                        bubble_kinds: &self.bubble_kinds,
                        rails: &self.rails,
                        conductors: &self.conductors,
                        data_version: self.data_version,
                    };
                    let mut any_moved = false;
                    for index in 0..self.item_entities.items.len() {
                        if self.item_entities.items[index].removed {
                            continue;
                        }
                        let before = self.item_entities.items[index].pos;
                        let id = self.item_entities.items[index].id;
                        let escape_rng = matches!(
                            self.data_version,
                            Some(3465..=3700 | 3953 | 4058)
                        )
                        .then(|| {
                            self.item_entities
                                .escape_rng
                                .get_or_insert_with(|| crate::rng::JavaRandom::new(0))
                        });
                        let alive = crate::entity::tick_item_versioned(
                            &mut self.item_entities.items[index],
                            &collision,
                            &in_flight,
                            self.data_version,
                            self.item_entities.rest_phase.get(&id).copied(),
                            escape_rng,
                        );
                        if !alive {
                            any_moved = true;
                            continue;
                        }
                        let after = self.item_entities.items[index].pos;
                        if after != before {
                            any_moved = true;
                        }
                        let crossed = before[0].floor() != after[0].floor()
                            || before[1].floor() != after[1].floor()
                            || before[2].floor() != after[2].floor();
                        let interval = if crossed { 2 } else { 40 };
                        if self.item_entities.items[index].tick_count.is_multiple_of(interval) {
                            crate::entity::merge_neighbours(&mut self.item_entities, index);
                        }
                    }
                    if any_moved {
                        self.compiled_hoppers_idle = false;
                    }
                }
                if has_projectiles {
                    let (target_hits, wind_bursts) = self.step_breezes_and_projectiles_motion();
                    // A sculk sensor ticks, which keeps this engine from taking
                    // over: nothing here can hear.
                    self.item_entities.heard.clear();
                    if !target_hits.is_empty() || !wind_bursts.is_empty() {
                        if eng.has_seam_dirty() {
                            eng.sync_seam_to_world(&mut self.world, &mut self.comparator_out);
                        }
                        self.ticks.set_sequence(eng.next_seq());
                        self.in_tick = true;
                        self.phase = Some(Phase::Entities);
                        self.world.begin_hybrid_tracking();
                        self.apply_projectile_world_hits(target_hits, wind_bursts);
                        self.in_tick = false;
                        self.phase = None;
                        self.compiled_hoppers_idle = false;
                        if self.refusal().is_some()
                            || !self.apply_hybrid_changes(eng, self.tick)
                            || (eng.has_boundary_hits() && !self.drain_hybrid_boundary_hits(eng, true))
                        {
                            return (self.refusal().map(|_| StopReason::Unsupported), Some(Phase::BlockEntities));
                        }
                    }
                }
            } else {
                if eng.has_seam_dirty() {
                    eng.sync_seam_to_world(&mut self.world, &mut self.comparator_out);
                }
                self.ticks.set_sequence(eng.next_seq());
                self.in_tick = true;
                self.world.begin_hybrid_tracking();
                let stop = self.run_phase(Phase::Entities);
                self.in_tick = false;
                self.phase = None;
                self.compiled_hoppers_idle = false;
                if stop.is_some()
                    || !self.apply_hybrid_changes(eng, self.tick)
                    || (eng.has_boundary_hits() && !self.drain_hybrid_boundary_hits(eng, true))
                {
                    return (stop, Some(Phase::BlockEntities));
                }
            }
        }

        // 4. BlockEntities (piston move landings + hoppers)
        let need_be = !self.moves.is_empty()
            || (!self.tickers.is_empty() && !self.compiled_hoppers_idle);
        if need_be {
            if eng.has_seam_dirty() {
                eng.sync_seam_to_world(&mut self.world, &mut self.comparator_out);
            }
            self.ticks.set_sequence(eng.next_seq());
            self.in_tick = true;
            self.world.begin_hybrid_tracking();
            let be_stop = self.run_phase(Phase::BlockEntities);
            self.in_tick = false;
            self.phase = None;
            if be_stop.is_some()
                || !self.apply_hybrid_changes(eng, self.tick)
                || (eng.has_boundary_hits() && !self.drain_hybrid_boundary_hits(eng, true))
            {
                return (be_stop, Some(Phase::PlayerInputs));
            }
            self.compiled_hoppers_idle = self.all_hoppers_idle();
        }

        if !self.item_entities.items.is_empty() {
            self.item_entities.items.retain(|item| !item.removed);
        }
        (None, None)
    }

    /// Run exactly one tick, walking all ten phases in order.
    pub fn step(&mut self) -> StopReason {
        if self.refusal().is_some() {
            return StopReason::Unsupported;
        }
        self.world.ensure_power_chunks(
            self.behaviours.power_rules_ptr(),
            self.behaviours.chunk_meta_version(),
            self.behaviours.power_emit_mask(),
        );
        #[cfg(feature = "live-wire-plans")]
        if self.ensure_compiled_tick() {
            let mut eng = self.compiled_tick.take().unwrap();
            let (stop, bail) = self.step_compiled_hybrid(&mut eng);
            if let Some(stop) = stop {
                self.bail_compiled_to_dynamic(eng, true);
                return stop;
            }
            if let Some(from) = bail {
                if let Some(stop) = self.finish_bailed_tick(eng, from) {
                    return stop;
                }
            } else {
                eng.sync_dirty_to_world(
                    &mut self.world,
                    &mut self.comparator_out,
                    &mut self.toggles,
                );
                self.compiled_tick_clean_ticks = self.compiled_tick_clean_ticks.saturating_add(1);
                self.compiled_tick = Some(eng);
            }
            self.tick += 1;
            return StopReason::Completed;
        }
        self.in_tick = true;
        for phase in PHASE_ORDER {
            let stop = self.run_phase(phase).or_else(|| self.refusal().map(|_| StopReason::Unsupported));
            if let Some(stop) = stop {
                // A phase-level failure ends the tick immediately; continuing
                // would build further state on top of a known-bad tick.
                self.in_tick = false;
                self.phase = None;
                return stop;
            }
        }
        self.emit_entity_events();
        self.evict_out_of_bounds_entities();
        self.in_tick = false;
        self.phase = None;
        self.tick += 1;
        #[cfg(feature = "live-wire-plans")]
        if self.compiled_tick_cooldown > 0 {
            if self.moves.is_empty() && self.events.is_empty() && self.fluids.is_empty() {
                self.compiled_tick_cooldown -= 1;
            } else {
                let min_cd = if self.compiled_tick_large { 40 } else { 4 };
                self.compiled_tick_cooldown = self.compiled_tick_cooldown.max(min_cd);
            }
        }
        // Burnout only looks back a fixed window, so anything older is dead weight.
        if !self.toggles.is_empty() {
            let horizon = self
                .tick
                .saturating_sub(crate::components::TORCH_BURNOUT_WINDOW);
            self.toggles.retain(|(_, t)| *t >= horizon);
        }
        StopReason::Completed
    }

    /// Run one tick while accumulating elapsed nanoseconds per [`Phase`] into
    /// `phase_ns` (indexed by [`PHASE_ORDER`]). Forces the full dynamic path
    /// so phase attribution is exact.
    pub fn step_profiled(&mut self, phase_ns: &mut [u64; 10]) -> StopReason {
        if self.refusal().is_some() {
            return StopReason::Unsupported;
        }
        self.world.ensure_power_chunks(
            self.behaviours.power_rules_ptr(),
            self.behaviours.chunk_meta_version(),
            self.behaviours.power_emit_mask(),
        );
        #[cfg(feature = "live-wire-plans")]
        if !self.compiled_tick_rejected && self.compiled_tick.is_none() {
            self.compiled_tick_rejected = true;
            self.world.set_live_wire_plans(false);
        }
        self.in_tick = true;
        for (idx, phase) in PHASE_ORDER.into_iter().enumerate() {
            let t0 = std::time::Instant::now();
            let stop = self
                .run_phase(phase)
                .or_else(|| self.refusal().map(|_| StopReason::Unsupported));
            phase_ns[idx] += t0.elapsed().as_nanos() as u64;
            if let Some(stop) = stop {
                self.in_tick = false;
                self.phase = None;
                return stop;
            }
        }
        self.emit_entity_events();
        self.evict_out_of_bounds_entities();
        self.in_tick = false;
        self.phase = None;
        self.tick += 1;
        if !self.toggles.is_empty() {
            let horizon = self
                .tick
                .saturating_sub(crate::components::TORCH_BURNOUT_WINDOW);
            self.toggles.retain(|(_, t)| *t >= horizon);
        }
        StopReason::Completed
    }

    /// Opt-in fast (Alternate-Current-style) wire-network collapsing.
    ///
    /// Default `false` keeps 100% vanilla-exact update order and collapses only
    /// provably equivalent dust networks. Enabling `true` collapses all eligible
    /// wire networks in O(N), including those with pistons or observers attached.
    #[cfg(feature = "live-wire-plans")]
    pub fn set_fast_wire(&mut self, enabled: bool) {
        self.world.set_fast_wire(enabled);
    }

    /// Whether opt-in fast wire-network collapsing is enabled.
    #[cfg(feature = "live-wire-plans")]
    pub fn fast_wire(&self) -> bool {
        self.world.fast_wire()
    }

    /// Inspect wire-network collapsing statistics.
    #[cfg(feature = "live-wire-plans")]
    pub fn wire_net_stats(&self) -> crate::WireNetStats {
        self.world.wire_net_stats()
    }

    /// Whether entities and block entities have nothing to do but count down.
    /// Block ticks are not looked at.
    fn only_countdowns_left(&self) -> bool {
        if !self.fluids.is_empty()
            || !self.events.is_empty()
            || !self.moves.is_empty()
            || self.random_ticks_matter()
            || !self.world.creaking_hearts.is_empty()
            || !self.world.working.is_empty()
            || !self.item_entities.items.is_empty()
            || !self.tnts.is_empty()
            || !self.arrows.is_empty()
            || !self.wind_charges.is_empty()
            || !self.breeze_ai.is_empty()
            || !self.item_entities.eggs.is_empty()
            || !self.item_entities.falling.is_empty()
            || !self.item_entities.pending_spawns.is_empty()
            || self.bodies_dirty
        {
            return false;
        }
        let cur_gen = (
            self.world.state_gen(),
            self.world.inv_gen(),
            self.entity_edit_gen,
        );
        let ent_blk_gen = self.world.entity_block_gen();
        let entities_quiet = (self.cart_physics_rest_gen == Some((ent_blk_gen, cur_gen.2))
            && (!self.has_hopper_carts
                || self.hopper_cart_rest_gen == Some((ent_blk_gen, cur_gen.1, cur_gen.2))))
            || (self.minecarts.is_empty() && self.bodies.is_empty());
        let tickers_quiet = self.tickers_rest_gen == Some(cur_gen)
            || (self.tickers.is_empty() && self.world.jukebox_ticks.is_empty());
        entities_quiet && tickers_quiet
    }

    /// Whether nothing will ever change unless something outside acts.
    ///
    /// Stricter than [`is_quiescent`](Self::is_quiescent), which only asks
    /// whether anything is *scheduled*: a rolling cart, a falling item or a
    /// hopper with something to move is quiescent and may switch a block in the
    /// next tick. A build with such parts is found at rest once it has run a
    /// tick in which none of them did anything.
    pub fn is_at_rest(&self) -> bool {
        self.is_quiescent()
            && !self.has_egg_layers
            && self.only_countdowns_left()
            && !self
                .tickers
                .iter()
                .any(|pos| self.hopper_state.get(pos).is_some_and(|h| h.cooldown > 0))
    }

    /// Fast-forward across consecutive pure-timer / idle ticks when all entities,
    /// block-entity hoppers, fluids, moves, and events are at a verified exact
    /// fixed point. Stops strictly before the next scheduled block tick, jukebox
    /// expiry, or chicken egg lay so every observable event fires on the exact
    /// vanilla tick.
    fn try_fast_forward(&mut self, max_ticks: u64) -> u64 {
        if max_ticks <= 1
            || self.ent_log.is_some()
            || self.timeline.is_some()
            || crate::diagnostics::tracing()
            || self.refusal().is_some()
            || !self.only_countdowns_left()
        {
            return 0;
        }

        let mut jump = max_ticks;
        if !self.tickers.is_empty()
            || !self.world.jukebox_ticks.is_empty()
            || self.has_egg_layers
        {
            jump = jump.min(i32::MAX as u64);
        }
        if let Some(next_sched) = self.ticks.next_due() {
            if next_sched <= self.tick {
                return 0;
            }
            jump = jump.min(next_sched - self.tick);
        }
        for &pos in &self.tickers {
            if let Some(h) = self.hopper_state.get(&pos) {
                if h.cooldown > 0 {
                    if h.cooldown <= 1 {
                        return 0;
                    }
                    jump = jump.min((h.cooldown - 1) as u64);
                }
            }
        }
        for &left in self.world.jukebox_ticks.values() {
            let safe = u64::from(left.saturating_sub(1));
            if safe == 0 {
                return 0;
            }
            jump = jump.min(safe);
        }
        if self.has_egg_layers {
            for body in &self.bodies {
                let timer = match body.physics {
                    crate::entity::BodyPhysics::Rider {
                        egg_lay_time: Some(t),
                        ..
                    }
                    | crate::entity::BodyPhysics::Hen {
                        egg_lay_time: t, ..
                    } => t,
                    _ => continue,
                };
                if timer <= 1 {
                    return 0;
                }
                let safe = (timer - 1) as u64;
                jump = jump.min(safe);
            }
        }
        if jump <= 1 {
            return 0;
        }
        self.tick += jump;
        let jump_u32 = jump.min(u64::from(u32::MAX)) as u32;
        if !self.tickers.is_empty() {
            let last_tick = (self.tick - 1) as i64;
            let jump_i32 = jump as i32;
            for &pos in &self.tickers {
                if let Some(h) = self.hopper_state.get_mut(&pos) {
                    if h.cooldown > 0 {
                        h.cooldown -= jump_i32;
                    }
                    h.ticked_at = last_tick;
                }
            }
        }
        for left in self.world.jukebox_ticks.values_mut() {
            *left -= jump_u32;
        }
        if self.has_egg_layers {
            let jump_i32 = jump as i32;
            for body in &mut self.bodies {
                match &mut body.physics {
                    crate::entity::BodyPhysics::Rider {
                        egg_lay_time: Some(t),
                        ..
                    }
                    | crate::entity::BodyPhysics::Hen {
                        egg_lay_time: t, ..
                    } => {
                        *t -= jump_i32;
                    }
                    _ => {}
                }
            }
        }
        #[cfg(feature = "live-wire-plans")]
        if self.compiled_tick_cooldown > 0 {
            self.compiled_tick_cooldown = self.compiled_tick_cooldown.saturating_sub(jump_u32);
        }
        if !self.toggles.is_empty() {
            let horizon = self
                .tick
                .saturating_sub(crate::components::TORCH_BURNOUT_WINDOW);
            self.toggles.retain(|(_, t)| *t >= horizon);
        }
        jump
    }

    /// Run `ticks` ticks, stopping early only on failure.
    pub fn run(&mut self, ticks: u64) -> StopReason {
        if self.refusal().is_some() {
            return StopReason::Unsupported;
        }
        #[cfg(feature = "live-wire-plans")]
        if ticks > 0 && self.ensure_compiled_tick() {
            let mut eng = self.compiled_tick.take().unwrap();
            let mut remaining = ticks;
            while remaining > 0 {
                let (stop, bail) = self.step_compiled_hybrid(&mut eng);
                if let Some(stop) = stop {
                    self.bail_compiled_to_dynamic(eng, true);
                    return stop;
                }
                remaining -= 1;
                if let Some(from) = bail {
                    if let Some(stop) = self.finish_bailed_tick(eng, from) {
                        return stop;
                    }
                    self.tick += 1;
                    return self.run(remaining);
                }
                self.tick += 1;
                self.compiled_tick_clean_ticks = self.compiled_tick_clean_ticks.saturating_add(1);
            }
            eng.sync_dirty_to_world(&mut self.world, &mut self.comparator_out, &mut self.toggles);
            self.compiled_tick = Some(eng);
            return StopReason::Completed;
        }
        let mut remaining = ticks;
        while remaining > 0 {
            let skipped = self.try_fast_forward(remaining);
            if skipped > 0 {
                remaining -= skipped;
                if remaining == 0 {
                    break;
                }
            }
            match self.step() {
                StopReason::Completed => {
                    remaining -= 1;
                    #[cfg(feature = "live-wire-plans")]
                    if remaining > 0 && self.compiled_tick.is_some() {
                        return self.run(remaining);
                    }
                }
                other => return other,
            }
        }
        StopReason::Completed
    }

    /// Run until nothing is scheduled, or `budget` ticks elapse.
    pub fn run_until_quiescent(&mut self, budget: u64) -> StopReason {
        if self.refusal().is_some() {
            return StopReason::Unsupported;
        }
        #[cfg(feature = "live-wire-plans")]
        if budget > 0 && !self.is_quiescent() && self.ensure_compiled_tick() {
            let mut eng = self.compiled_tick.take().unwrap();
            let mut remaining = budget;
            while remaining > 0 {
                if eng.is_quiescent()
                    && self.ticks.is_empty()
                    && self.moves.is_empty()
                    && self.events.is_empty()
                    && self.compiled_hoppers_idle
                {
                    eng.sync_dirty_to_world(
                        &mut self.world,
                        &mut self.comparator_out,
                        &mut self.toggles,
                    );
                    self.compiled_tick = Some(eng);
                    return StopReason::Quiescent;
                }
                let (stop, bail) = self.step_compiled_hybrid(&mut eng);
                if let Some(stop) = stop {
                    self.bail_compiled_to_dynamic(eng, true);
                    return stop;
                }
                remaining -= 1;
                if let Some(from) = bail {
                    if let Some(stop) = self.finish_bailed_tick(eng, from) {
                        return stop;
                    }
                    self.tick += 1;
                    return self.run_until_quiescent(remaining);
                }
                self.tick += 1;
                self.compiled_tick_clean_ticks = self.compiled_tick_clean_ticks.saturating_add(1);
            }
            let quiet = eng.is_quiescent() && self.ticks.is_empty() && self.compiled_hoppers_idle;
            eng.sync_dirty_to_world(&mut self.world, &mut self.comparator_out, &mut self.toggles);
            self.compiled_tick = Some(eng);
            return if quiet {
                StopReason::Quiescent
            } else {
                StopReason::BudgetExhausted
            };
        }
        let mut remaining = budget;
        while remaining > 0 {
            if self.is_quiescent() {
                return StopReason::Quiescent;
            }
            let skipped = self.try_fast_forward(remaining);
            if skipped > 0 {
                remaining -= skipped;
                if remaining == 0 {
                    break;
                }
                continue;
            }
            match self.step() {
                StopReason::Completed => {
                    remaining -= 1;
                    #[cfg(feature = "live-wire-plans")]
                    if remaining > 0 && self.compiled_tick.is_some() {
                        return self.run_until_quiescent(remaining);
                    }
                }
                other => return other,
            }
        }
        if self.is_quiescent() {
            StopReason::Quiescent
        } else {
            StopReason::BudgetExhausted
        }
    }

    /// Deliver queued neighbour updates exactly as `CollectingNeighborUpdater`
    /// does: after every single notification, entries queued during it join
    /// the stack in call order and run depth-first before the current entry's
    /// remaining notifications.
    ///
    /// Bounded (vanilla's `maxChainedNeighborUpdates` is a million): a circuit
    /// that keeps re-notifying itself reports rather than hangs.
    #[inline]
    pub(super) fn propagate(&mut self) {
        if self.updates.is_empty() && self.pending.is_empty() {
            return;
        }
        let mut ctx = self.ctx();
        ctx.drain();
    }

    /// Before the first block runs, note the dust that was saved floating: a
    /// contraption or fixture drawn that way is taken as authored, and only
    /// dust that loses its floor pops.
    #[inline]
    fn note_floating_dust(&mut self) {
        if self.world.floating_dust.is_none() {
            let rules = self.behaviours.vanilla_rules();
            self.world.floating_dust =
                Some(rules.map_or_else(Default::default, |r| r.floating_dust(&self.world)));
        }
    }

    /// A dispatch context over this simulation, with the update pump wired in
    /// so a behaviour can drain mid-handler.
    pub(super) fn ctx(&mut self) -> TickCtx<'_> {
        self.note_floating_dust();
        TickCtx {
            drain: Some(crate::behaviour::Drain {
                pending: &mut self.pending,
                unknown_seen: &mut self.unknown_seen,
                upd_log: self.upd_log.as_mut(),
                phase: self.phase,
            }),
            behaviours: Some(&self.behaviours),
            world: &mut self.world,
            ticks: &mut self.ticks,
            fluids: &mut self.fluids,
            events: &mut self.events,
            states: &self.registry,
            tick: self.tick,
            // A cascade running outside a phase walk is a boundary action; its
            // schedules use last-completed-tick time. See TickCtx::boundary.
            boundary: !self.in_tick,
            updates: &mut self.updates,
            moves: &mut self.moves,
            toggles: &mut self.toggles,
            comparator_out: &mut self.comparator_out,
            inventories: &mut self.inventories,
            hopper_state: &mut self.hopper_state,
            commands: &self.commands,
            command_powered: &mut self.command_powered,
            tickers: &mut self.tickers,
            item_entities: &mut self.item_entities,
            minecarts: &mut self.minecarts,
            conductors: &self.conductors,
            inv_log: self.inv_log.as_mut(),
            log: self.log.as_mut(),
        }
    }

    fn queue_neighbors_at(&mut self, pos: Pos) {
        self.updates
            .push(crate::behaviour::UpdateEntry::neighbors_at(pos));
    }

    fn queue_neighbor_shapes(&mut self, pos: Pos) {
        self.updates
            .push(crate::behaviour::UpdateEntry::neighbor_shapes(pos));
    }

    fn queue_own_shapes(&mut self, pos: Pos) {
        self.updates
            .push(crate::behaviour::UpdateEntry::own_shapes(pos));
    }

    /// Notify the neighbours of `pos`, as an external change would.
    ///
    /// This is how a lever flip or a block break enters the simulation.
    pub fn notify_neighbors(&mut self, pos: Pos) {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        self.queue_neighbors_at(pos);
        self.propagate();
    }

    /// Write `state` at `pos` (flushing any active compiled engine first so
    /// stale state cannot overwrite `pos`), then notify only the specified
    /// `(target, from_dir)` neighbours and propagate (used by hybrid JIT seams).
    pub fn set_block_and_notify_targets(
        &mut self,
        pos: Pos,
        state: StateId,
        targets: &[(Pos, crate::Dir)],
    ) {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        self.world.set(pos, state);
        // A repeater locks, and an observer fires, on the shape update.
        for &(target, from_dir) in targets {
            if target.offset(from_dir) == pos {
                self.updates.push(crate::behaviour::UpdateEntry::single(
                    target,
                    from_dir,
                    crate::behaviour::UpdateKind::Shape,
                ));
                self.propagate();
            }
        }
        for &(target, from_dir) in targets {
            self.updates.push(crate::behaviour::UpdateEntry::single(
                target,
                from_dir,
                crate::behaviour::UpdateKind::Neighbor,
            ));
        }
        self.propagate();
    }

    /// Remove any pending scheduled block ticks whose position matches `pred`
    /// (used by hybrid static/dynamic engines so `Simulation` never double-ticks
    /// gates owned by a compiled static JIT partition).
    ///
    /// Only looks at ticks queued since the call that returned `since`; pass 0
    /// the first time. Returns the mark to pass next time.
    pub fn cancel_pending_ticks_matching(
        &mut self,
        since: u64,
        pred: impl FnMut(Pos) -> bool,
    ) -> u64 {
        let now = self.ticks.sequence();
        if now != since {
            self.ticks.extract_matching_since(since, pred);
        }
        now
    }

    /// Give every non-air block a chance to react, as placing a build does.
    ///
    /// Vanilla blocks receive `onPlace` when they are put down, and several use it
    /// to evaluate their surroundings immediately — `PistonBaseBlock.onPlace` calls
    /// `checkIfExtend`, which is why a piston with a quasi-connectivity source
    /// diagonally above it extends the moment a structure is placed, without any
    /// neighbour of the piston having changed.
    ///
    /// Call this after loading a structure and before running. Without it a build
    /// sits inert until something happens to touch it, which is not what the game
    /// does and made an early conformance run produce no events at all.
    ///
    /// Each block is notified **from all six directions**, not once nominally.
    /// `StructureTemplate.placeInWorld` ends with an update pass that hands every
    /// placed block shape updates from every side, and observers depend on the
    /// difference: an observer pulses when the side it *faces* reports a change,
    /// so structure placement pulses every observer once. Captured with the
    /// manual-engine build — all its observers fire on placement, whatever they
    /// face. The duplicate piston events this produces are collapsed by the
    /// event queue's set semantics, as vanilla's are.
    ///
    /// # Quiet loading
    ///
    /// Vanilla also supports placement **without** the update pass
    /// (`StructurePlaceSettings.knownShape`), and a capture shows it dispatches
    /// *nothing* — no observer pulses, and even a quasi-connected piston stays
    /// put until something else touches it. The engine equivalent is simply not
    /// calling this method: load, and go. That is the mode a timing product
    /// wants — instantiate a contraption at rest, then actuate and measure —
    /// and `manual_engine_quiet_click.json` pins it: a quietly placed engine
    /// sits completely still until its note block is clicked.
    pub fn settle(&mut self) {
        let occupied: Vec<Pos> = self.world.iter_non_air().map(|(pos, _)| pos).collect();
        self.settle_with_order(&occupied);
    }

    /// Give every placed block its `onPlace`, in placement order.
    ///
    /// `LevelChunk.setBlockState` calls `onPlace` on the new state, and that
    /// happens for **every** flag combination a structure placement uses —
    /// including `knownShape`, which suppresses the neighbour and shape passes
    /// but not this. So even a "silent" placement wakes a piston that is
    /// already powered (`PistonBaseBlock.onPlace` → `checkIfExtend`) and lets
    /// an observer saved mid-pulse clear itself.
    ///
    /// Without it a quietly loaded community build never starts: the engine
    /// sat at zero events while the game did twelve on tick 0.
    /// The walk is *incremental*: the structure's blocks are lifted back out of
    /// the world and written one at a time, so a block's `onPlace` sees only
    /// what vanilla had written by that point. It matters more than it sounds —
    /// a comparator's `updateNeighborsInFront` fires into the repeater beside
    /// it, and whether that repeater exists yet decides whether it books a tick
    /// during placement or waits to be woken later.
    ///
    /// Writes straight to the world via `world.set` rather than through the
    /// change log, so it must not be used while a timeline is recording — see
    /// the invariant on [`Simulation::record_timeline`].
    pub fn place_on_place(&mut self, order: &[Pos]) {
        self.note_floating_dust();
        if order.is_empty() {
            return;
        }
        let mut min = order[0];
        let mut max = order[0];
        for &p in &order[1..] {
            min = Pos::new(min.x.min(p.x), min.y.min(p.y), min.z.min(p.z));
            max = Pos::new(max.x.max(p.x), max.y.max(p.y), max.z.max(p.z));
        }
        let sx = (i64::from(max.x) - i64::from(min.x) + 1) as u64;
        let sy = (i64::from(max.y) - i64::from(min.y) + 1) as u64;
        let sz = (i64::from(max.z) - i64::from(min.z) + 1) as u64;
        let dense_vol = sx.saturating_mul(sy).saturating_mul(sz);
        let (dense_index, sparse_index): (Option<Vec<u32>>, Option<std::collections::HashMap<Pos, usize>>) =
            if dense_vol <= 2_000_000 {
                let mut grid = vec![u32::MAX; dense_vol as usize];
                let stride_y = (sx * sz) as usize;
                let stride_z = sx as usize;
                for (i, &pos) in order.iter().enumerate() {
                    let idx = (pos.y - min.y) as usize * stride_y
                        + (pos.z - min.z) as usize * stride_z
                        + (pos.x - min.x) as usize;
                    grid[idx] = i as u32;
                }
                (Some(grid), None)
            } else {
                let mut map = std::collections::HashMap::with_capacity(order.len());
                for (i, &pos) in order.iter().enumerate() {
                    map.insert(pos, i);
                }
                (None, Some(map))
            };
        let stride_y = (sx * sz) as usize;
        let stride_z = sx as usize;
        let placed_before = |target: Pos, current: usize| -> bool {
            if let Some(ref grid) = dense_index {
                let dx = target.x.wrapping_sub(min.x) as u32;
                let dy = target.y.wrapping_sub(min.y) as u32;
                let dz = target.z.wrapping_sub(min.z) as u32;
                if (dx as u64) >= sx || (dy as u64) >= sy || (dz as u64) >= sz {
                    return false;
                }
                let idx = dy as usize * stride_y + dz as usize * stride_z + dx as usize;
                (grid[idx] as usize) < current
            } else {
                sparse_index
                    .as_ref()
                    .and_then(|m| m.get(&target))
                    .is_some_and(|&placed| placed < current)
            }
        };

        let placed: Vec<StateId> = order.iter().map(|pos| self.world.get(*pos)).collect();
        for pos in order {
            self.world.set(*pos, StateId::AIR);
        }
        for (i, pos) in order.iter().enumerate() {
            self.world.set(*pos, placed[i]);
            // The write's own shape propagation: `markAndNotifyBlock` skips it
            // only for `UPDATE_KNOWN_SHAPE`, which a structure placement does
            // not set on its block writes — so this happens even under
            // `knownShape`, and it is how an observer gets its pulse scheduled
            // in a build the game places "silently". Only blocks already down
            // can hear it.
            let mut items: smallvec::SmallVec<[(Pos, crate::pos::Dir, crate::behaviour::UpdateKind); 6]> =
                smallvec::SmallVec::new();
            for dir in crate::pos::UPDATE_SHAPE_ORDER {
                let target = pos.offset(dir);
                if placed_before(target, i) {
                    items.push((target, dir.opposite(), crate::behaviour::UpdateKind::Shape));
                }
            }
            if !items.is_empty() {
                let entry = if items.len() == 1 {
                    let (p, d, k) = items[0];
                    crate::behaviour::UpdateEntry::single(p, d, k)
                } else {
                    crate::behaviour::UpdateEntry::new(items.into_vec())
                };
                self.updates.push(entry);
                self.propagate();
            }

            let state = self.world.get(*pos);
            if state == StateId::AIR {
                continue;
            }
            if self.behaviours.flags_of(state) & crate::behaviour::FLAG_INERT == 0 {
                let Some(behaviour) = self.behaviours.get(state) else {
                    self.unknown_seen.push(state);
                    continue;
                };
                let mut ctx = TickCtx {
                    drain: Some(crate::behaviour::Drain {
                        pending: &mut self.pending,
                        unknown_seen: &mut self.unknown_seen,
                        upd_log: self.upd_log.as_mut(),
                        phase: self.phase,
                    }),
                    behaviours: Some(&self.behaviours),
                    world: &mut self.world,
                    ticks: &mut self.ticks,
                    fluids: &mut self.fluids,
                    events: &mut self.events,
                    states: &self.registry,
                    tick: self.tick,
                    boundary: true,
                    updates: &mut self.updates,
                    moves: &mut self.moves,
                    toggles: &mut self.toggles,
                    comparator_out: &mut self.comparator_out,
                    inventories: &mut self.inventories,
                    hopper_state: &mut self.hopper_state,
                    commands: &self.commands,
                    command_powered: &mut self.command_powered,
                    tickers: &mut self.tickers,
                    item_entities: &mut self.item_entities,
                    minecarts: &mut self.minecarts,
                    conductors: &self.conductors,
                    inv_log: self.inv_log.as_mut(),
                    log: self.log.as_mut(),
                };
                behaviour.on_placed(&mut ctx, *pos);
                self.propagate();
            }

            // `markAndNotifyBlock` after the write: flag 1 is set (the harness
            // places with flags 3), so every block notifies its neighbours as
            // it lands. `knownShape` gates the *update pass* that follows the
            // placement loop, not this — which is why a "silent" placement
            // still schedules torches and wakes pistons.
            //
            // The order within a write is `onPlace`, then this: a block reacts
            // to its own arrival before the neighbourhood hears about it.
            self.queue_neighbors_at(*pos);
            self.propagate();
        }

        // `placeInWorld` ends each block's turn with `BlockEntity.setChanged()`
        // for anything carrying NBT — and that runs even under `knownShape`,
        // where nothing else does. `setChanged` calls
        // `Level.updateNeighbourForOutputSignal`, so every placed container
        // pokes the comparators around it. Without it a comparator saved
        // `powered=true` over a barrel is never told to re-read, sits lit, and
        // locks the repeater beside it — which was the whole of the tick-1 gap.
        if !self.block_entities.is_empty() {
            let containers: Vec<Pos> = order
                .iter()
                .copied()
                .filter(|pos| self.block_entities.contains(pos))
                .collect();
            for pos in containers {
                self.update_neighbour_for_output_signal(pos);
                self.propagate();
            }
        }
    }

    /// Run block hooks between ticks, with the behaviour table at hand.
    pub(super) fn at_boundary(&mut self, hooks: impl FnOnce(&crate::behaviour::BehaviourTable, &mut TickCtx<'_>)) {
        self.note_floating_dust();
        // Field-disjoint borrows: `self.ctx()` would reborrow `behaviours`
        // mutably.
        let mut ctx = TickCtx {
            drain: Some(crate::behaviour::Drain {
                pending: &mut self.pending,
                unknown_seen: &mut self.unknown_seen,
                upd_log: self.upd_log.as_mut(),
                phase: self.phase,
            }),
            behaviours: Some(&self.behaviours),
            world: &mut self.world,
            ticks: &mut self.ticks,
            fluids: &mut self.fluids,
            events: &mut self.events,
            states: &self.registry,
            tick: self.tick,
            boundary: true,
            updates: &mut self.updates,
            moves: &mut self.moves,
            toggles: &mut self.toggles,
            comparator_out: &mut self.comparator_out,
            inventories: &mut self.inventories,
            hopper_state: &mut self.hopper_state,
            commands: &self.commands,
            command_powered: &mut self.command_powered,
            tickers: &mut self.tickers,
            item_entities: &mut self.item_entities,
            minecarts: &mut self.minecarts,
            conductors: &self.conductors,
            inv_log: self.inv_log.as_mut(),
            log: self.log.as_mut(),
        };
        hooks(&self.behaviours, &mut ctx);
    }

    /// Place one block the way a player's hand does.
    ///
    /// Vanilla's placement derives the block's state from its surroundings
    /// *before* anything reacts — `getStateForPlacement` plus the
    /// `updateShape` chain — so a wire arrives already connected, and only
    /// then does `onPlace` run and the neighbourhood hear about it. The
    /// engine's equivalent, in order:
    ///
    /// 1. write the state, and deliver a shape update *to* the placed block
    ///    from all six sides — the placed state re-derives itself in place;
    /// 2. `on_placed` — the genuine-placement hook (a wire recomputes its
    ///    power, a repeater its lock);
    /// 3. the flag-3 notification: neighbour updates plus the shape pass.
    ///
    /// This differs from [`Self::place_block`], which is an *actuator write*
    /// (a dropped-in redstone block, a test harness poke): that path runs
    /// `on_state_changed` and never the placement derivation, which is why a
    /// wire written through it stays shaped as authored.
    pub fn place_block_by_hand(&mut self, pos: Pos, state: StateId) {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        let previous = self.world.get(pos);
        if previous == state {
            return;
        }
        self.world.set(pos, state);
        if self.inventories.remove(&pos).is_some() {
            self.world.bump_inv_gen();
        }
        if let Some(log) = self.log.as_mut() {
            log.push(BlockChange {
                tick: self.tick,
                pos,
                from: previous,
                to: state,
            });
        }

        // 0. The block that was here says goodbye.
        if self.behaviours.has_on_removed(previous) && !self.registry.same_block(previous, state) {
            self.at_boundary(|table, ctx| {
                if let Some(old) = table.get(previous) {
                    old.on_removed(ctx, pos);
                }
            });
            self.propagate();
        }

        // 1. The placement derivation: the placed block hears a shape update
        //    from every side, in vanilla's own shape order.
        let items: Vec<(Pos, crate::pos::Dir, crate::behaviour::UpdateKind)> =
            crate::pos::UPDATE_SHAPE_ORDER
                .iter()
                .map(|dir| (pos, *dir, crate::behaviour::UpdateKind::Shape))
                .collect();
        self.updates.push(crate::behaviour::UpdateEntry::new(items));
        self.propagate();

        // 2. `onPlace`, on whatever the derivation left in the cell.
        let state = self.world.get(pos);
        if state != StateId::AIR {
            if self.behaviours.get(state).is_some() {
                self.at_boundary(|table, ctx| {
                    if let Some(behaviour) = table.get(state) {
                        behaviour.on_placed(ctx, pos);
                    }
                });
            } else {
                self.unknown_seen.push(state);
            }
            self.propagate();
        }

        // 2b. Vanilla's `getStateForPlacement` also reads the *inputs* — a
        //     repeater arrives already knowing whether it should turn on. The
        //     engine derives that lazily instead: one neighbour-changed poke
        //     to the placed block, so anything input-driven schedules its own
        //     check. Idempotent for everything else (a wire just recomputes
        //     the power it already has).
        self.updates.push(crate::behaviour::UpdateEntry::single(
            pos,
            crate::pos::Dir::Down,
            crate::behaviour::UpdateKind::Neighbor,
        ));
        self.propagate();

        // 3. markAndNotifyBlock, flag 3: neighbours, comparators that can read
        //    the block, and the observer pass.
        self.queue_neighbors_at(pos);
        self.queue_analog_output(pos);
        self.queue_neighbor_shapes(pos);
        self.propagate();
    }

    /// Notify horizontal comparators (directly and through one conductive block)
    /// that the container inventory at `pos` changed from outside the simulation.
    pub fn notify_comparator_output_changed(&mut self, pos: Pos) {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        self.update_neighbour_for_output_signal(pos);
        self.propagate();
    }

    /// The comparator half of `Level.markAndNotifyBlock`, for a block that has
    /// an analog output.
    fn queue_analog_output(&mut self, pos: Pos) {
        if self.behaviours.has_analog_output(self.world.get(pos)) {
            self.update_neighbour_for_output_signal(pos);
        }
    }

    /// `Level.updateNeighbourForOutputSignal`: the *comparator* notification a
    /// changed container sends.
    ///
    /// Narrower than its name suggests, and the narrowness is the point: only
    /// the four **horizontal** neighbours, and only if the block there is a
    /// comparator — or, past a block that conducts, the comparator one step
    /// beyond it. Everything else adjacent hears nothing at all.
    ///
    /// Reading it as "notify all six neighbours" put four comparators on the
    /// schedule that vanilla leaves alone, the moment the door fixtures
    /// regained their block entities.
    fn update_neighbour_for_output_signal(&mut self, pos: Pos) {
        const HORIZONTAL: [crate::pos::Dir; 4] = [
            crate::pos::Dir::North,
            crate::pos::Dir::East,
            crate::pos::Dir::South,
            crate::pos::Dir::West,
        ];
        for dir in HORIZONTAL {
            let side = pos.offset(dir);
            let state = self.world.get(side);
            if self.registry.descriptor(state).is_some_and(is_comparator) {
                self.updates.push(crate::behaviour::UpdateEntry::single(
                    side,
                    dir.opposite(),
                    crate::behaviour::UpdateKind::Neighbor,
                ));
            } else if self
                .conductors
                .get(state.raw() as usize)
                .copied()
                .unwrap_or(false)
            {
                let beyond = side.offset(dir);
                let state = self.world.get(beyond);
                if self.registry.descriptor(state).is_some_and(is_comparator) {
                    self.updates.push(crate::behaviour::UpdateEntry::single(
                        beyond,
                        dir.opposite(),
                        crate::behaviour::UpdateKind::Neighbor,
                    ));
                }
            }
        }
    }

    /// [`Simulation::settle`] with an explicit placement order — the structure
    /// file's block list, which is the order `StructureTemplate.placeInWorld`
    /// walks.
    ///
    /// Per block vanilla runs `updateFromNeighbourShapes` and then
    /// `updateNeighborsAt(pos)`, each cascade fully drained before the next
    /// block. The shape pass is **not** a neighbour dispatch — it calls
    /// `updateShape`, which only rewrites the block's own state (fence
    /// connections, dust shapes) — so this engine, whose shapes come from the
    /// structure file, has nothing to do for it. Dispatching it as a
    /// neighbour-change was wrong and fired every piston in a door a tick
    /// early; a block hears about placement only through its *neighbours'*
    /// `updateNeighborsAt` passes, which is also how an observer facing a
    /// placed block pulses.
    pub fn settle_with_order(&mut self, order: &[Pos]) {
        // Pass 1 (the `setBlock` loop's shape propagation and `onPlace`) is
        // [`Simulation::place_on_place`], which runs for quiet placement too.
        self.update_shape_at_edge(order);
        // Pass 3 — the update pass: `updateFromNeighbourShapes` then a fully
        // drained `updateNeighborsAt`, per block.
        for pos in order {
            if self.world.get(*pos) == StateId::AIR {
                continue;
            }
            self.queue_own_shapes(*pos);
            self.propagate();
            self.queue_neighbors_at(*pos);
            self.propagate();
        }
    }

    /// Pass 2 of `placeInWorld`: `StructureTemplate.updateShapeAtEdge`.
    ///
    /// Before the per-block update pass, the game walks the *surface* of what it
    /// just placed and shape-updates each boundary pair — the placed block and
    /// the world block outside it, both ways. `DiscreteVoxelShape.forAllFaces`
    /// drives it, and its order has nothing to do with placement order: three
    /// sweeps, one per axis (`AxisCycle` NONE, FORWARD, BACKWARD), each scanning
    /// along that axis and emitting a face wherever filled meets empty —
    /// negative-facing on entering a run, positive-facing on leaving it.
    ///
    /// That is the order two observers on opposite faces of a build pulse in,
    /// so it decides races that placement order has no say in.
    fn update_shape_at_edge(&mut self, order: &[Pos]) {
        if order.is_empty() {
            return;
        }
        let mut min = order[0];
        let mut max = order[0];
        for &p in &order[1..] {
            min = Pos::new(min.x.min(p.x), min.y.min(p.y), min.z.min(p.z));
            max = Pos::new(max.x.max(p.x), max.y.max(p.y), max.z.max(p.z));
        }
        let sx = (i64::from(max.x) - i64::from(min.x) + 1) as u64;
        let sy = (i64::from(max.y) - i64::from(min.y) + 1) as u64;
        let sz = (i64::from(max.z) - i64::from(min.z) + 1) as u64;
        let dense_vol = sx.saturating_mul(sy).saturating_mul(sz);
        let (dense_filled, sparse_filled): (Option<Vec<bool>>, Option<std::collections::HashSet<Pos>>) =
            if dense_vol <= 2_000_000 {
                let mut grid = vec![false; dense_vol as usize];
                let stride_y = (sx * sz) as usize;
                let stride_z = sx as usize;
                for &pos in order {
                    let idx = (pos.y - min.y) as usize * stride_y
                        + (pos.z - min.z) as usize * stride_z
                        + (pos.x - min.x) as usize;
                    grid[idx] = true;
                }
                (Some(grid), None)
            } else {
                (None, Some(order.iter().copied().collect()))
            };
        let stride_y = (sx * sz) as usize;
        let stride_z = sx as usize;
        let is_filled = |p: Pos| -> bool {
            if let Some(ref grid) = dense_filled {
                let idx = (p.y - min.y) as usize * stride_y
                    + (p.z - min.z) as usize * stride_z
                    + (p.x - min.x) as usize;
                grid[idx]
            } else {
                sparse_filled.as_ref().is_some_and(|set| set.contains(&p))
            }
        };

        // (outer axis, middle axis, scan axis) per sweep, with the face pair the
        // scan axis emits.
        let sweeps: [(usize, usize, usize, crate::pos::Dir, crate::pos::Dir); 3] = [
            (0, 1, 2, crate::pos::Dir::North, crate::pos::Dir::South),
            (2, 0, 1, crate::pos::Dir::Down, crate::pos::Dir::Up),
            (1, 2, 0, crate::pos::Dir::West, crate::pos::Dir::East),
        ];
        let lo = [min.x, min.y, min.z];
        let hi = [max.x, max.y, max.z];
        for (outer, middle, scan, negative, positive) in sweeps {
            for l in lo[outer]..=hi[outer] {
                for m in lo[middle]..=hi[middle] {
                    let mut inside = false;
                    for s in lo[scan]..=hi[scan] + 1 {
                        let at = |v: i32| {
                            let mut c = [0i32; 3];
                            c[outer] = l;
                            c[middle] = m;
                            c[scan] = v;
                            Pos::new(c[0], c[1], c[2])
                        };
                        let full = s <= hi[scan] && is_filled(at(s));
                        if !inside && full {
                            self.shape_update_pair(at(s), negative);
                        }
                        if inside && !full {
                            self.shape_update_pair(at(s - 1), positive);
                        }
                        inside = full;
                    }
                }
            }
        }
    }

    /// One face of the edge walk: the placed block hears from the world block
    /// across the face, then that block hears back.
    fn shape_update_pair(&mut self, pos: Pos, dir: crate::pos::Dir) {
        self.updates.push(crate::behaviour::UpdateEntry::single(
            pos,
            dir,
            crate::behaviour::UpdateKind::Shape,
        ));
        self.propagate();
        self.updates.push(crate::behaviour::UpdateEntry::single(
            pos.offset(dir),
            dir.opposite(),
            crate::behaviour::UpdateKind::Shape,
        ));
        self.propagate();
    }

    /// Write `state` at `pos` from outside the simulation — a placed or broken
    /// block, the way an actuation reaches a real world.
    ///
    /// A boundary action: the write is observed by the upcoming tick (and logged
    /// against it), while anything it schedules uses last-completed-tick time,
    /// exactly as a block placed between server ticks behaves. Breaking a block
    /// is placing air.
    pub fn place_block(&mut self, pos: Pos, state: StateId) {
        self.note_floating_dust();
        if let Some(timeline) = self.timeline.as_mut() {
            timeline
                .inputs
                .push(crate::timeline::InputAction::PlaceBlock {
                    tick: self.tick,
                    pos,
                    state,
                });
        }
        #[cfg(feature = "live-wire-plans")]
        {
            if let Some(mut eng) = self.compiled_tick.take() {
                let previous = self.world.get(pos);
                if previous == state {
                    self.compiled_tick = Some(eng);
                    return;
                }
                if self.timeline.is_none()
                    && self.log.is_none()
                    && self.upd_log.is_none()
                    && !self.inventories.contains_key(&pos)
                    && eng.try_set_external_source(
                        &self.world,
                        &self.behaviours,
                        &self.inventories,
                        &self.minecarts,
                        pos,
                        previous,
                        state,
                        self.tick,
                    )
                {
                    eng.sync_dirty_to_world(
                        &mut self.world,
                        &mut self.comparator_out,
                        &mut self.toggles,
                    );
                    let hits = eng.take_boundary_hits();
                    if !hits.is_empty() {
                        self.dispatch_boundary_hits(hits);
                    }
                    let pair = if eng.is_redstone_block(state) {
                        (previous, state)
                    } else {
                        (state, previous)
                    };
                    self.compiled_dynamic_sources.insert(pos, pair);
                    self.compiled_tick = Some(eng);
                    return;
                }
                if eng.is_redstone_block_toggle(previous, state) {
                    let pair = if eng.is_redstone_block(state) {
                        (previous, state)
                    } else {
                        (state, previous)
                    };
                    self.compiled_dynamic_sources.insert(pos, pair);
                }
                self.compiled_tick = Some(eng);
                self.flush_and_drop_compiled();
            } else {
                let previous = self.world.get(pos);
                if previous != state {
                    if self.registry.descriptor(state) == Some("minecraft:redstone_block") {
                        self.compiled_dynamic_sources.insert(pos, (previous, state));
                    } else if self.registry.descriptor(previous) == Some("minecraft:redstone_block")
                    {
                        self.compiled_dynamic_sources.insert(pos, (state, previous));
                    }
                }
                self.flush_and_drop_compiled();
            }
        }
        let previous = self.world.get(pos);
        if previous == state {
            return;
        }
        self.world.set(pos, state);
        // Breaking a container takes its contents with it.
        if self.inventories.remove(&pos).is_some() {
            self.world.bump_inv_gen();
        }
        if let Some(log) = self.log.as_mut() {
            log.push(BlockChange {
                tick: self.tick,
                pos,
                from: previous,
                to: state,
            });
        }
        // `LevelChunk.setBlockState` runs the old block's
        // `affectNeighborsAfterRemoval`, then `onPlace`, before
        // `markAndNotifyBlock` reaches the neighbours — same as `TickCtx::set`,
        // at the boundary. Skipped for pinned external halo cells (outside
        // `sim_bounds`) so host-owned wires/repeaters keep their exact vanilla
        // state while still notifying interior blocks via the passes below.
        if self.world.in_sim_bounds(pos) {
            let new_block = !self.registry.same_block(previous, state);
            self.at_boundary(|table, ctx| {
                if new_block && table.has_on_removed(previous) {
                    if let Some(old) = table.get(previous) {
                        old.on_removed(ctx, pos);
                    }
                }
                let Some(new) = table.get(state) else { return };
                // Hooks with no "is this a new block" guard in the game are
                // `on_state_changed`; the guarded ones are `on_placed`.
                if !new_block || table.has_on_state_changed(state) {
                    new.on_state_changed(ctx, pos);
                } else {
                    new.on_placed(ctx, pos);
                }
            });
        }
        // markAndNotifyBlock, flag 3: the neighbour updates AND the shape pass
        // observers listen to. Sending only the neighbour half left every
        // observer blind to placed and removed blocks — the repro is
        // `a_placed_block_pulses_the_watching_observer`, and vanilla's own
        // record of the same write (`--at` uses setBlock flag 3) shows the
        // pulse. Queue both, drain once: the documented flag-3 order. Between
        // them come the comparators, if the block is one they can read.
        self.queue_neighbors_at(pos);
        self.queue_analog_output(pos);
        self.queue_neighbor_shapes(pos);
        // When a host-world block 2 cells outside `sim_bounds` changes (e.g. a
        // vanilla repeater strongly powering an opaque block at distance 1, or
        // a QC source 2 blocks above a boundary piston), forward neighbor
        // updates through its distance-1 halo neighbors so interior blocks
        // touching those halo blocks re-evaluate their power immediately.
        if !self.world.in_sim_bounds(pos) {
            for dir in crate::pos::ALL_DIRS {
                let nb = pos.offset(dir);
                if !self.world.in_sim_bounds(nb)
                    && crate::pos::ALL_DIRS
                        .into_iter()
                        .any(|d2| self.world.in_sim_bounds(nb.offset(d2)))
                {
                    self.queue_neighbors_at(nb);
                }
            }
        }
        self.propagate();
    }

    /// Right-click the block at `pos` with an empty hand, as a player would.
    ///
    /// This is the `Phase::PlayerInputs` input path. Vanilla processes use-block
    /// packets in the server loop *between* level ticks — which is why the phase
    /// list places player inputs last — so the click executes immediately as a
    /// boundary action rather than being queued into the next phase walk: its
    /// changes are observed by the upcoming tick, and anything it schedules uses
    /// last-completed-tick time. Captured with a note block and an observer: the
    /// note cycles on the click's tick, the observer pulses one tick later.
    pub fn use_block(&mut self, pos: Pos) {
        if let Some(timeline) = self.timeline.as_mut() {
            timeline
                .inputs
                .push(crate::timeline::InputAction::UseBlock {
                    tick: self.tick,
                    pos,
                });
        }
        #[cfg(feature = "live-wire-plans")]
        if self.ensure_compiled_tick() {
            let mut eng = self.compiled_tick.take().unwrap();
            if eng.try_use_block(pos, self.tick) {
                eng.sync_dirty_to_world(
                    &mut self.world,
                    &mut self.comparator_out,
                    &mut self.toggles,
                );
                self.compiled_tick = Some(eng);
                return;
            }
            // Clicked a non-lever/button block or triggered a boundary hit:
            // flush cleanly and let normal `use_block` handle it if not mutated.
            if eng.has_boundary_hits() {
                eng.sync_dirty_to_world(
                    &mut self.world,
                    &mut self.comparator_out,
                    &mut self.toggles,
                );
                if self.drain_hybrid_boundary_hits(&mut eng, false) {
                    eng.sync_dirty_to_world(
                        &mut self.world,
                        &mut self.comparator_out,
                        &mut self.toggles,
                    );
                    self.compiled_tick = Some(eng);
                } else {
                    self.bail_compiled_to_dynamic(eng, false);
                }
                return;
            }
            self.bail_compiled_to_dynamic(eng, false);
        }
        let state = self.world.get(pos);
        if self.behaviours.get(state).is_none() {
            if state != StateId::AIR {
                self.unknown_seen.push(state);
            }
            return;
        }
        self.at_boundary(|table, ctx| {
            if let Some(behaviour) = table.get(state) {
                behaviour.on_used(ctx, pos);
            }
        });
        self.propagate();
    }

    /// Run one phase. `Some(stop)` aborts the tick.
    pub(super) fn run_phase(&mut self, phase: Phase) -> Option<StopReason> {
        self.phase = Some(phase);
        if crate::diagnostics::var_os("MC_TICK_TRACE_EVENTS").is_some() {
            eprintln!("[t{}] --- phase {}", self.tick, phase.name());
        }
        match phase {
            // Not simulated. Named and walked so the order stays structurally
            // right and filling one in never re-plumbs its neighbours.
            Phase::WorldBorder | Phase::Weather | Phase::Raids => None,

            // Random ticks live in chunk ticking. See `set_random_ticks` for
            // what is exact (the rate) and what is approximate (the cells).
            Phase::ChunkManager => {
                if self.random_ticks_matter() {
                    self.run_random_ticks();
                }
                None
            }

            Phase::BlockTicks => {
                // Drain first, then dispatch: a behaviour may schedule further
                // ticks, and those belong to a later tick rather than extending
                // this drain. Reusing `due_ticks` avoids per-tick allocation.
                let mut due = std::mem::take(&mut self.moving_phase_scratch.due_ticks);
                self.ticks.collect_due_into(self.tick, &mut due);
                if crate::diagnostics::var("MC_TICK_TRACE_SCHEDULE").is_ok() {
                    let names: Vec<String> = due
                        .iter()
                        .map(|e| {
                            let d = self
                                .registry
                                .descriptor(self.world.get(e.pos))
                                .unwrap_or("?");
                            format!(
                                "{:?}{}",
                                (e.pos.x, e.pos.y, e.pos.z),
                                &d[10..d.len().min(28)]
                            )
                        })
                        .collect();
                    eprintln!("[t{}] block ticks: {}", self.tick, names.join(" | "));
                }
                if !due.is_empty() {
                    let mut ctx = TickCtx {
                        drain: Some(crate::behaviour::Drain {
                            pending: &mut self.pending,
                            unknown_seen: &mut self.unknown_seen,
                            upd_log: self.upd_log.as_mut(),
                            phase: self.phase,
                        }),
                        behaviours: Some(&self.behaviours),
                        world: &mut self.world,
                        ticks: &mut self.ticks,
                        fluids: &mut self.fluids,
                        events: &mut self.events,
                        states: &self.registry,
                        tick: self.tick,
                        boundary: false,
                        updates: &mut self.updates,
                        moves: &mut self.moves,
                        toggles: &mut self.toggles,
                        comparator_out: &mut self.comparator_out,
                        inventories: &mut self.inventories,
                        hopper_state: &mut self.hopper_state,
                        commands: &self.commands,
                        command_powered: &mut self.command_powered,
                        tickers: &mut self.tickers,
                        item_entities: &mut self.item_entities,
                        minecarts: &mut self.minecarts,
                        conductors: &self.conductors,
                        inv_log: self.inv_log.as_mut(),
                        log: self.log.as_mut(),
                    };
                    for entry in due.iter().copied() {
                        ctx.ticks.starting(entry.pos);
                        let state = ctx.world.get(entry.pos);
                        if !self.behaviours.dispatch_scheduled_tick(state, &mut ctx, entry.pos) {
                            if let Some(d) = ctx.drain.as_mut() {
                                d.unknown_seen.push(state);
                            }
                            continue;
                        }
                        if ctx.item_entities.refusal.is_some() {
                            due.clear();
                            self.moving_phase_scratch.due_ticks = due;
                            return Some(StopReason::Unsupported);
                        }
                        if !ctx.updates.is_empty()
                            || ctx.drain.as_ref().is_some_and(|d| !d.pending.is_empty())
                        {
                            ctx.drain();
                        }
                    }
                }
                due.clear();
                self.moving_phase_scratch.due_ticks = due;
                None
            }

            Phase::FluidTicks => {
                // Identical mechanics to the block-ticks phase, from vanilla's
                // separate fluid queue — `LevelTicks<Fluid>` drains right after
                // `LevelTicks<Block>` and water spread happens here.
                let mut due = std::mem::take(&mut self.moving_phase_scratch.due_ticks);
                due.clear();
                self.fluids.drain_due_into(self.tick, &mut due);
                for &entry in &due {
                    let state = self.world.get(entry.pos);
                    let Some(behaviour) = self.behaviours.get(state) else {
                        self.unknown_seen.push(state);
                        continue;
                    };
                    let mut ctx = TickCtx {
                        drain: Some(crate::behaviour::Drain {
                            pending: &mut self.pending,
                            unknown_seen: &mut self.unknown_seen,
                            upd_log: self.upd_log.as_mut(),
                            phase: self.phase,
                        }),
                        behaviours: Some(&self.behaviours),
                        world: &mut self.world,
                        ticks: &mut self.ticks,
                        fluids: &mut self.fluids,
                        events: &mut self.events,
                        states: &self.registry,
                        tick: self.tick,
                        boundary: false,
                        updates: &mut self.updates,
                        moves: &mut self.moves,
                        toggles: &mut self.toggles,
                        comparator_out: &mut self.comparator_out,
                        inventories: &mut self.inventories,
                        hopper_state: &mut self.hopper_state,
                        commands: &self.commands,
                        command_powered: &mut self.command_powered,
                        tickers: &mut self.tickers,
                        item_entities: &mut self.item_entities,
                        minecarts: &mut self.minecarts,
                        conductors: &self.conductors,
                        inv_log: self.inv_log.as_mut(),
                        log: self.log.as_mut(),
                    };
                    behaviour.on_fluid_tick(&mut ctx, entry.pos);
                    self.propagate();
                }
                due.clear();
                self.moving_phase_scratch.due_ticks = due;
                None
            }

            Phase::BlockEvents => self.run_block_events(),

            Phase::BlockEntities => {
                // Fast-path: when zero-cooldown hoppers, entities, and moving
                // pistons are at a verified fixed point, only active hopper
                // cooldowns (> 1) and live jukebox timers (> 1) can advance.
                let be_gen = (
                    self.world.state_gen(),
                    self.world.inv_gen(),
                    self.entity_edit_gen,
                );
                let ent_blk_gen = self.world.entity_block_gen();
                let entities_quiet = (self.cart_physics_rest_gen == Some((ent_blk_gen, be_gen.2))
                    && (!self.has_hopper_carts
                        || self.hopper_cart_rest_gen == Some((ent_blk_gen, be_gen.1, be_gen.2))))
                    || (self.minecarts.is_empty() && self.bodies.is_empty());
                if self.moves.is_empty()
                    && self.tickers_rest_gen == Some(be_gen)
                    && entities_quiet
                    && self.world.creaking_hearts.is_empty()
                    && self.world.working.is_empty()
                    && self.item_entities.items.is_empty()
                    && self.tickers.iter().all(|p| {
                        self.hopper_state
                            .get(p)
                            .is_none_or(|h| h.cooldown == 0 || h.cooldown > 1)
                    })
                    && self.world.jukebox_ticks.values().all(|&left| left > 1)
                {
                    let now = self.tick as i64;
                    for &pos in &self.tickers {
                        if let Some(h) = self.hopper_state.get_mut(&pos) {
                            if h.cooldown > 0 {
                                h.cooldown -= 1;
                            }
                            h.ticked_at = now;
                        }
                    }
                    for left in self.world.jukebox_ticks.values_mut() {
                        *left -= 1;
                    }
                    return None;
                }
                // Ticking block entities first: they were registered at load
                // time, so they precede any moving-piston block entity in
                // vanilla's insertion-ordered list.
                // A hopper inserting a record creates the jukebox ticker
                // during this pass. Like Level.pendingBlockEntityTickers,
                // snapshot the active order so it first runs next tick.
                let be_ticks_before = self.ticks.len();
                let use_hot_tickers = !self.tickers.is_empty()
                    && self.item_entities.items.is_empty()
                    && self.minecarts.is_empty()
                    && self.bodies.is_empty()
                    && self.world.creaking_hearts.is_empty()
                    && self.world.working.is_empty()
                    && self.world.jukebox_ticks.is_empty();
                let active = if use_hot_tickers {
                    let key = (self.world.inv_gen(), self.tickers.len());
                    if self.hot_tickers_key != Some(key) {
                        self.hot_tickers.clear();
                        let empty_jukebox = if matches!(self.data_version, Some(3953..)) {
                            self.registry.get("minecraft:jukebox[has_record=false]")
                        } else {
                            None
                        };
                        for &p in &self.tickers {
                            let st = self.world.get(p);
                            if empty_jukebox == Some(st) {
                                continue;
                            }
                            let is_hopper = self
                                .behaviours
                                .get(st)
                                .is_some_and(|b| b.name() == "hopper");
                            if !is_hopper {
                                self.hot_tickers.push(p);
                                continue;
                            }
                            let has_cd = self
                                .hopper_state
                                .get(&p)
                                .is_some_and(|h| h.cooldown > 0);
                            if has_cd
                                || self.inventories.get(&p).is_some_and(|i| !i.is_empty())
                                || self
                                    .behaviours
                                    .get(self.world.get(p.offset(crate::pos::Dir::Up)))
                                    .is_some_and(|b| b.name() == "composter")
                                || crate::pos::UPDATE_ORDER.iter().any(|&d| {
                                    self.inventories
                                        .get(&p.offset(d))
                                        .is_some_and(|i| !i.is_empty())
                                })
                            {
                                self.hot_tickers.push(p);
                            }
                        }
                        self.hot_tickers_key = Some(key);
                    }
                    None
                } else if !self.tickers.is_empty()
                    && matches!(self.data_version, Some(3953..))
                {
                    self.registry.get("minecraft:jukebox[has_record=false]").map(|empty| {
                        self.tickers.iter().copied()
                            .filter(|&p| self.world.get(p) != empty)
                            .collect::<smallvec::SmallVec<[Pos; 32]>>()
                    })
                } else {
                    None
                };
                let ticker_len = if use_hot_tickers {
                    self.hot_tickers.len()
                } else {
                    active.as_deref().unwrap_or(&self.tickers).len()
                };
                if ticker_len > 0 {
                    let mut ctx = TickCtx {
                        drain: Some(crate::behaviour::Drain {
                            pending: &mut self.pending,
                            unknown_seen: &mut self.unknown_seen,
                            upd_log: self.upd_log.as_mut(),
                            phase: self.phase,
                        }),
                        behaviours: Some(&self.behaviours),
                        world: &mut self.world,
                        ticks: &mut self.ticks,
                        fluids: &mut self.fluids,
                        events: &mut self.events,
                        states: &self.registry,
                        tick: self.tick,
                        boundary: false,
                        updates: &mut self.updates,
                        moves: &mut self.moves,
                        toggles: &mut self.toggles,
                        comparator_out: &mut self.comparator_out,
                        inventories: &mut self.inventories,
                        hopper_state: &mut self.hopper_state,
                        commands: &self.commands,
                        command_powered: &mut self.command_powered,
                        tickers: &mut self.tickers,
                        item_entities: &mut self.item_entities,
                        minecarts: &mut self.minecarts,
                        conductors: &self.conductors,
                        inv_log: self.inv_log.as_mut(),
                        log: self.log.as_mut(),
                    };
                    // Once an item has moved, a hopper left out of `hot_tickers`
                    // may have something to do: go on through all of the rest.
                    let inv_gen = ctx.world.inv_gen();
                    let mut rest: Option<Vec<Pos>> = None;
                    let mut next = 0;
                    loop {
                        let index = next;
                        next += 1;
                        let pos = if let Some(rest) = &rest {
                            let Some(&pos) = rest.get(index) else {
                                break;
                            };
                            pos
                        } else if index >= ticker_len {
                            break;
                        } else if use_hot_tickers {
                            self.hot_tickers[index]
                        } else if let Some(ref act) = active {
                            act[index]
                        } else {
                            ctx.tickers[index]
                        };
                        let state = ctx.world.get(pos);
                        let Some(behaviour) = self.behaviours.get(state) else {
                            if state != StateId::AIR {
                                if let Some(d) = ctx.drain.as_mut() {
                                    d.unknown_seen.push(state);
                                }
                            }
                            continue;
                        };
                        behaviour.on_block_entity_tick(&mut ctx, pos);
                        if !ctx.updates.is_empty()
                            || ctx.drain.as_ref().is_some_and(|d| !d.pending.is_empty())
                        {
                            ctx.drain();
                        }
                        if use_hot_tickers && rest.is_none() && ctx.world.inv_gen() != inv_gen {
                            let after = ctx.tickers.iter().skip_while(|&&p| p != pos).skip(1);
                            // As above, a record just put in starts to play next tick.
                            let later = matches!(self.data_version, Some(3953..));
                            let started = |p: &Pos| ctx.world.jukebox_ticks.contains_key(p);
                            rest = Some(after.copied().filter(|p| !later || !started(p)).collect());
                            next = 0;
                        }
                    }
                }
                // A hopper that finds a container cart draws from the rng every time.
                let hoppers_draw = self.item_entities.rng.is_some()
                    && self.minecarts.iter().any(|cart| cart.inventory.is_some());
                if self.moves.is_empty()
                    && !hoppers_draw
                    && self.world.creaking_hearts.is_empty()
                    && self.world.working.is_empty()
                    && self.item_entities.items.is_empty()
                    && entities_quiet
                    && (self.world.state_gen(), self.world.inv_gen(), self.entity_edit_gen)
                        == be_gen
                    && self.ticks.len() == be_ticks_before
                {
                    self.tickers_rest_gen = Some(be_gen);
                } else {
                    self.tickers_rest_gen = None;
                }
                // Entities in the way of anything still in flight. A moving
                // piston's block-entity tick moves entities *before* the tick
                // on which it lands, so this runs alongside the landings and
                // not after them.
                // 1.20 walks ticking block entities in insertion order.
                // Every ordinary landing is older than every outstanding
                // half-step. A detector pressed by a later shove must not
                // power an earlier landing's neighbour update retroactively.
                let land_first = !self.shapes.is_empty() && !self.moves.is_empty();
                if !land_first {
                    self.displace_entities_by_pistons();
                }
                // Where a moving piston's blocks land, two ticks after the block
                // event that started them. Captured from vanilla:
                //   tick 0  stone -> moving_piston
                //   tick 2  moving_piston -> stone (at its destination)
                if self.moves.is_empty() {
                    return None;
                }
                let mut due = self.take_due_moves();
                if due.len() > 1 && !due.is_sorted_by_key(|m| m.resolve_on) {
                    due.sort_by_key(|m| m.resolve_on);
                }
                let observing = self.upd_log.is_some()
                    || crate::diagnostics::trace_updates_enabled()
                    || crate::diagnostics::trace_notify_enabled();
                let trace_events = crate::diagnostics::trace_events_enabled();
                let mut ctx = TickCtx {
                    drain: Some(crate::behaviour::Drain {
                        pending: &mut self.pending,
                        unknown_seen: &mut self.unknown_seen,
                        upd_log: self.upd_log.as_mut(),
                        phase: self.phase,
                    }),
                    behaviours: Some(&self.behaviours),
                    world: &mut self.world,
                    ticks: &mut self.ticks,
                    fluids: &mut self.fluids,
                    events: &mut self.events,
                    states: &self.registry,
                    tick: self.tick,
                    boundary: false,
                    updates: &mut self.updates,
                    moves: &mut self.moves,
                    toggles: &mut self.toggles,
                    comparator_out: &mut self.comparator_out,
                    inventories: &mut self.inventories,
                    hopper_state: &mut self.hopper_state,
                    commands: &self.commands,
                    command_powered: &mut self.command_powered,
                    tickers: &mut self.tickers,
                    item_entities: &mut self.item_entities,
                    minecarts: &mut self.minecarts,
                    conductors: &self.conductors,
                    inv_log: self.inv_log.as_mut(),
                    log: self.log.as_mut(),
                };
                ctx.world
                    .set_landing_carried(due.iter().map(|m| (m.pos, m.state)));
                for mut entry in due.drain(..) {
                    ctx.world.advance_landing_cursor();
                    if !ctx.world.in_sim_bounds(entry.pos) {
                        continue;
                    }
                    // Vanilla `PistonMovingBlockEntity.tick`: any moved block with
                    // `WATERLOGGED == true` clears `waterlogged=false` on landing.
                    if let Some(dry_id) = self
                        .dry_waterlogged
                        .get(entry.state.raw() as usize)
                        .copied()
                        .flatten()
                    {
                        entry.state = dry_id;
                    }
                    let Some((previous, land_base, land_interior)) =
                        ctx.world.swap_with_index(entry.pos, entry.state)
                    else {
                        continue;
                    };
                    let land_bounds_gen = ctx.world.bounds_gen();
                    if trace_events {
                        eprintln!(
                            "[t{}] land   ({}, {}, {}) -> {}",
                            self.tick,
                            entry.pos.x,
                            entry.pos.y,
                            entry.pos.z,
                            self.registry.descriptor(entry.state).unwrap_or_default()
                        );
                    }
                    // Record here too. These writes bypass TickCtx, and leaving
                    // them out of the log made a trace end two ticks early —
                    // the movement landed but the diff never saw it.
                    if let Some(log) = ctx.log.as_deref_mut() {
                        log.push(BlockChange {
                            tick: self.tick,
                            pos: entry.pos,
                            from: previous,
                            to: entry.state,
                        });
                    }
                    let pos = entry.pos;
                    // `PistonMovingBlockEntity.finalTick` runs the landed state
                    // through `updateFromNeighbourShapes` — a shape update from
                    // every side — and then `neighborChanged`s the position
                    // itself. The landed block re-examines its world, which is
                    // how an observer that was *moved* pulses two ticks after it
                    // lands, and how a landed piston notices power waiting for it.
                    let initial_flags = self.behaviours.flags_of(entry.state);
                    let skip_own_shapes = !observing
                        && (initial_flags
                            & (crate::behaviour::FLAG_INERT
                                | crate::behaviour::FLAG_NO_SHAPE_UPDATE)
                            != 0);
                    if !skip_own_shapes {
                        ctx.update_self_shapes(pos);
                        // Drained per landing, not once at the end. Each moving
                        // block entity's tick completes — shapes, onPlace, neighbour
                        // updates — before the next one starts, so a neighbour woken
                        // by the first landing sees the rest of the column still in
                        // flight.
                        ctx.drain();
                    }
                    let post_shape_state = if skip_own_shapes {
                        entry.state
                    } else {
                        ctx.world.get(pos)
                    };
                    {
                        let post_is_inert =
                            self.behaviours.flags_of(post_shape_state)
                                & crate::behaviour::FLAG_INERT
                                != 0;
                        if !post_is_inert {
                            if self
                                .behaviours
                                .dispatch_on_placed(post_shape_state, &mut ctx, pos)
                            {
                                if !ctx.updates.is_empty() {
                                    ctx.drain();
                                }
                            } else if post_shape_state != StateId::AIR {
                                if let Some(d) = ctx.drain.as_mut() {
                                    d.unknown_seen.push(post_shape_state);
                                }
                            }
                        }
                        if post_is_inert && !observing {
                            let direct_ok = if land_interior
                                && ctx.world.bounds_gen() == land_bounds_gen
                            {
                                let row = ctx.world.size_x() as isize;
                                let layer = ctx.world.layer_stride() as isize;
                                ctx.try_direct_set_notify_at(pos, land_base, row, layer)
                            } else {
                                ctx.try_direct_set_notify(pos)
                            };
                            if !direct_ok {
                                if land_interior && ctx.world.bounds_gen() == land_bounds_gen {
                                    ctx.update_neighbors_and_drain_at(pos, land_base);
                                } else {
                                    ctx.update_neighbors_and_drain(pos);
                                }
                                ctx.poke_analog_output(pos, post_shape_state);
                                if land_interior && ctx.world.bounds_gen() == land_bounds_gen {
                                    ctx.update_neighbour_shapes_and_drain_at(pos, land_base);
                                } else {
                                    ctx.update_neighbour_shapes_and_drain(pos);
                                }
                                let final_state = if ctx.world.bounds_gen() == land_bounds_gen {
                                    ctx.world.raw_states()[land_base]
                                } else {
                                    ctx.world.get(pos)
                                };
                                if final_state != post_shape_state {
                                    let final_flags = self.behaviours.flags_of(final_state);
                                    if final_flags
                                        & (crate::behaviour::FLAG_INERT
                                            | crate::behaviour::FLAG_NO_NEIGHBOR)
                                        == 0
                                    {
                                        if ctx.updates.is_empty() {
                                            self.behaviours.dispatch_neighbor(
                                                final_state,
                                                &mut ctx,
                                                pos,
                                                crate::pos::Dir::Down,
                                            );
                                            if !ctx.updates.is_empty() {
                                                ctx.drain();
                                            }
                                        } else {
                                            ctx.updates.push(crate::behaviour::UpdateEntry::single(
                                                pos,
                                                crate::pos::Dir::Down,
                                                crate::behaviour::UpdateKind::Neighbor,
                                            ));
                                            ctx.drain();
                                        }
                                    }
                                }
                            }
                        } else {
                            let gen_after_placed = ctx.world.state_gen();
                            let moves_after_placed = ctx.moves.len();
                            let cur_after_placed = if ctx.world.bounds_gen() == land_bounds_gen {
                                ctx.world.raw_states()[land_base]
                            } else {
                                ctx.world.get(pos)
                            };
                            if cur_after_placed == post_shape_state {
                                let direct_ok = if land_interior
                                    && ctx.world.bounds_gen() == land_bounds_gen
                                {
                                    let row = ctx.world.size_x() as isize;
                                    let layer = ctx.world.layer_stride() as isize;
                                    ctx.try_direct_set_notify_at(pos, land_base, row, layer)
                                } else {
                                    ctx.try_direct_set_notify(pos)
                                };
                                if !direct_ok {
                                    if land_interior && ctx.world.bounds_gen() == land_bounds_gen {
                                        ctx.update_neighbors_and_drain_at(pos, land_base);
                                    } else {
                                        ctx.update_neighbors_and_drain(pos);
                                    }
                                    ctx.poke_analog_output(pos, post_shape_state);
                                    if land_interior && ctx.world.bounds_gen() == land_bounds_gen {
                                        ctx.update_neighbour_shapes_and_drain_at(pos, land_base);
                                    } else {
                                        ctx.update_neighbour_shapes_and_drain(pos);
                                    }
                                }
                            }
                            let final_state = if ctx.world.bounds_gen() == land_bounds_gen {
                                ctx.world.raw_states()[land_base]
                            } else {
                                ctx.world.get(pos)
                            };
                            let final_flags = self.behaviours.flags_of(final_state);
                            let skip_dup_piston = !observing
                                && final_state == post_shape_state
                                && (final_flags & crate::behaviour::FLAG_VANILLA_PISTON != 0)
                                && ctx.world.state_gen() == gen_after_placed
                                && ctx.moves.len() == moves_after_placed;
                            if !skip_dup_piston
                                && (observing
                                    || (final_flags
                                        & (crate::behaviour::FLAG_INERT
                                            | crate::behaviour::FLAG_NO_NEIGHBOR)
                                        == 0))
                            {
                                if !observing && ctx.updates.is_empty() {
                                    self.behaviours.dispatch_neighbor(
                                        final_state,
                                        &mut ctx,
                                        pos,
                                        crate::pos::Dir::Down,
                                    );
                                    if !ctx.updates.is_empty() {
                                        ctx.drain();
                                    }
                                } else {
                                    ctx.updates.push(crate::behaviour::UpdateEntry::single(
                                        pos,
                                        crate::pos::Dir::Down,
                                        crate::behaviour::UpdateKind::Neighbor,
                                    ));
                                    crate::behaviour::trace_update("neighbor", pos);
                                    ctx.drain();
                                }
                            }
                        }
                    }
                }
                ctx.world.clear_landing_carried();
                self.moving_phase_scratch.due = due;
                if land_first {
                    self.displace_entities_by_pistons();
                }
                None
            }

            Phase::Entities => {
                if self.minecarts.is_empty()
                    && self.item_entities.items.is_empty()
                    && self.item_entities.others.is_empty()
                    && self.bodies.is_empty()
                    && self.tnts.is_empty()
                    && self.arrows.is_empty()
                    && self.wind_charges.is_empty()
                    && self.breeze_ai.is_empty()
                    && self.item_entities.eggs.is_empty()
                    && self.item_entities.falling.is_empty()
                    && self.item_entities.pending_spawns.is_empty()
                {
                    return None;
                }
                if !self.item_entities.pending_spawns.is_empty() {
                    self.drain_dispensed_carts();
                }
                // Fixed-point sleep fast-path: cart/body physics and
                // entityInside depend only on blocks in `entity_watch`
                // (`entity_block_gen`) and entity edits (`entity_edit_gen`),
                // completely independent of unrelated block changes or
                // container inventory mutations (`inv_gen`). When cart/body
                // physics are at a verified fixed point and no moving piston
                // overlaps `entity_watch`, skip all cart collision, obstacle
                // scans, body refreshes, and entityInside sweeps in O(1); only
                // check hopper-cart pulls when `inv_gen` has changed.
                let cart_gen_before = (self.world.entity_block_gen(), self.entity_edit_gen);
                let full_gen_before = (
                    cart_gen_before.0,
                    self.world.inv_gen(),
                    cart_gen_before.1,
                );
                let moves_clear = self.moves.is_empty()
                    || (self.world.entity_watch_active()
                        && self.moves.iter().all(|m| {
                            !self.world.is_entity_watched_pos(m.pos)
                                && m.sweep.is_none_or(|s| {
                                    !self
                                        .world
                                        .is_entity_watched_pos(m.pos.offset(s.travel.opposite()))
                                })
                        }));
                let sleep_eligible = moves_clear
                    && self.item_entities.items.is_empty()
                    && self.tnts.is_empty()
                    && self.arrows.is_empty()
                    && self.wind_charges.is_empty()
                    && self.breeze_ai.is_empty()
                    && self.item_entities.eggs.is_empty()
                    && self.item_entities.falling.is_empty()
                    && self.item_entities.pending_spawns.is_empty()
                    && !self.bodies_dirty
                    && self.ent_log.is_none();
                if sleep_eligible && self.cart_physics_rest_gen == Some(cart_gen_before) {
                    if self.has_hopper_carts && self.hopper_cart_rest_gen != Some(full_gen_before) {
                        let t_before = self.ticks.len();
                        self.tick_hopper_carts();
                        if (
                            self.world.entity_block_gen(),
                            self.world.inv_gen(),
                            self.entity_edit_gen,
                        ) == full_gen_before
                            && self.ticks.len() == t_before
                        {
                            self.hopper_cart_rest_gen = Some(full_gen_before);
                        } else {
                            self.hopper_cart_rest_gen = None;
                        }
                    }
                    if self.has_egg_layers && self.tick_eggs_lay_only() {
                        self.cart_physics_rest_gen = None;
                        self.hopper_cart_rest_gen = None;
                        self.tickers_rest_gen = None;
                    }
                    return None;
                }
                let ent_ticks_before = self.ticks.len();
                // Entity.rideTick runs the living passenger's tick before
                // positionRider. In 1.21.5+ its block effects see the
                // previous feet position, even after a piston moved only
                // the vehicle. The new seat still applies to later physics.
                let mut rider_contacts = Vec::new();
                if matches!(self.data_version, Some(4310..)) {
                    for body in &self.bodies {
                        if matches!(body.physics, crate::entity::BodyPhysics::Rider { .. }) {
                            if let Some(bounds) = self.body_position(body)
                                .and_then(|p| crate::entity::body_aabb(&body.kind, p))
                            {
                                rider_contacts.push((body.id, bounds));
                            }
                        }
                    }
                }
                // Item entities tick in spawn order — vanilla's entity list
                // order. Merging runs at the captured intervals: every 2 ticks
                // while crossing block boundaries, every 40 at rest.
                let collision = SimCollision {
                    world: &self.world,
                    solidity: &self.solidity,
                    frictions: &self.frictions,
                    heights: &self.heights,
                    shapes: &self.shapes,
                    physics_origin: self.physics_origin,
                    webs: &self.webs,
                    water_kinds: &self.water_kinds,
                    lava_kinds: &self.lava_kinds,
                    bubble_kinds: &self.bubble_kinds,
                    rails: &self.rails,
                    conductors: &self.conductors,
                    data_version: self.data_version,
                };
                // Carts tick before items here. Vanilla interleaves by entity
                // list order; nothing implemented couples the two yet, so the
                // simplification is invisible — documented in case it stops
                // being.
                let mut obstacles = std::mem::take(&mut self.moving_phase_scratch.cart_obstacles);
                let other_carts = self.fill_cart_obstacle_prefix(&mut obstacles);
                let mut moving = if self.minecarts.is_empty() {
                    smallvec::SmallVec::new()
                } else {
                    self.moving_cart_obstacles()
                };
                let prefix = obstacles.len();
                let mut slot = 0;
                // Reuse heap scratch for cart snapshots (zero stack footprint
                // in `run_phase`), and only snapshot when sleep is eligible so
                // active piston/item ticks pay nothing.
                let mut before_carts =
                    std::mem::take(&mut self.moving_phase_scratch.before_carts);
                before_carts.clear();
                if sleep_eligible && !self.minecarts.is_empty() {
                    before_carts.extend(self.minecarts.iter().map(|c| {
                        (
                            [c.pos[0].to_bits(), c.pos[1].to_bits(), c.pos[2].to_bits()],
                            [c.vel[0].to_bits(), c.vel[1].to_bits(), c.vel[2].to_bits()],
                            c.on_ground,
                            c.on_rails,
                            c.web_stuck,
                            c.removed,
                            c.fuse.is_some(),
                        )
                    }));
                }
                let mut any_cart_pos_changed = false;
                let mut tnt_cart_pre_positions: smallvec::SmallVec<[(u32, [f64; 3]); 4]> =
                    smallvec::SmallVec::new();
                // Snapshot existing item count before carts tick so a cart
                // broken by a cactus this tick spawns its dropped item for the
                // *next* tick's entity pass (matching `Level.addFreshEntity`).
                let items_ticked_len = self.item_entities.items.len();
                for index in 0..self.minecarts.len() {
                    if self.minecarts[index].removed {
                        continue;
                    }
                    let pos_before = self.minecarts[index].pos;
                    if self.has_tnt_minecarts && self.minecarts[index].kind == "minecraft:tnt_minecart" {
                        tnt_cart_pre_positions.push((self.minecarts[index].id, pos_before));
                    }
                    let was_removed = self.minecarts[index].removed;
                    // Riders follow vehicles that already moved this phase.
                    obstacles.truncate(prefix);
                    let cart_id = self.minecarts[index].id;
                    let passenger =
                        Self::cart_obstacle_bodies(&mut moving, cart_id, &mut obstacles);
                    if self.experimental_minecarts {
                        crate::minecart::tick_experimental_off_rail(
                            &mut self.minecarts,
                            index,
                            &collision,
                            &obstacles,
                        );
                    } else {
                        crate::minecart::tick_minecart_blocked(
                            &mut self.minecarts[index],
                            &collision,
                            &obstacles,
                        );
                        // The push half of the same cart's tick, in the same pass:
                        // a cart shoves its neighbours the moment it has finished
                        // moving, before the next cart ticks. That interleaving is
                        // observable — in `cart_collide` the pushed cart travels on
                        // its own tick, later the same tick it did the pushing.
                        if !self.minecarts[index].removed {
                            crate::minecart::push_neighbours_versioned(
                                &mut self.minecarts,
                                index,
                                !self.shapes.is_empty(),
                            );
                        }
                    }
                    let pos_after = self.minecarts[index].pos;
                    if !was_removed && self.minecarts[index].removed {
                        let drop_kind = self.minecarts[index].kind.clone();
                        let throw = crate::entity::MEAN_ITEM_THROW;
                        self.item_entities.spawn((drop_kind, 1), pos_after, throw, 10);
                    }
                    if pos_after[0].to_bits() != pos_before[0].to_bits()
                        || pos_after[1].to_bits() != pos_before[1].to_bits()
                        || pos_after[2].to_bits() != pos_before[2].to_bits()
                        || self.minecarts[index].removed
                    {
                        any_cart_pos_changed = true;
                    }
                    // Neighbour pushes only change velocity. Replacing the next
                    // live cart's box with ours moves the exclusion forward:
                    // [B,C,D] -> [A',C,D] -> [A',B',D] -> [A',B',C'].
                    if slot < other_carts {
                        obstacles[slot] = crate::minecart::cart_aabb(pos_after);
                        slot += 1;
                    }
                    // ServerLevel.tickPassenger runs after this vehicle,
                    // before a later cart can query its rider's box.
                    if let Some(rider) = passenger {
                        if self.data_version == Some(3953) && self.bodies[rider.body].kind == "minecraft:allay" {
                            if let Some(bounds) = rider.bounds {
                                Self::push_from_rider(&mut self.minecarts, cart_id, bounds);
                            }
                        }
                        if let crate::entity::BodyPhysics::Rider { piston_pos, .. } =
                            &mut self.bodies[rider.body].physics
                        {
                            *piston_pos = None;
                            rider.bounds = self.cart_body_obstacle(&self.bodies[rider.body]);
                        }
                    }
                }
                let mut any_cart_changed = !sleep_eligible;
                if sleep_eligible {
                    for (c, before) in self.minecarts.iter().zip(before_carts.iter()) {
                        let after = (
                            [c.pos[0].to_bits(), c.pos[1].to_bits(), c.pos[2].to_bits()],
                            [c.vel[0].to_bits(), c.vel[1].to_bits(), c.vel[2].to_bits()],
                            c.on_ground,
                            c.on_rails,
                            c.web_stuck,
                            c.removed,
                            c.fuse.is_some(),
                        );
                        if after != *before || after.6 {
                            any_cart_changed = true;
                            break;
                        }
                    }
                }
                before_carts.clear();
                self.moving_phase_scratch.before_carts = before_carts;
                obstacles.clear();
                self.moving_phase_scratch.cart_obstacles = obstacles;
                // Reseat passengers of stationary vehicles such as boats.
                let mut any_body_moved = any_cart_pos_changed
                    || !self.tnts.is_empty()
                    || !self.item_entities.falling.is_empty()
                    || !self.item_entities.pending_spawns.is_empty()
                    || !self.item_entities.eggs.is_empty()
                    || !rider_contacts.is_empty();
                let mut need_body_tick = !self.tnts.is_empty() || self.has_tnt_minecarts;
                let mut has_chick = false;
                for body in &mut self.bodies {
                    match &mut body.physics {
                        crate::entity::BodyPhysics::Rider { piston_pos, .. } => {
                            if piston_pos.take().is_some() {
                                any_body_moved = true;
                            }
                        }
                        crate::entity::BodyPhysics::Ballistic { .. }
                        | crate::entity::BodyPhysics::Boat { .. } => {
                            need_body_tick = true;
                        }
                        crate::entity::BodyPhysics::Chick { .. } => {
                            need_body_tick = true;
                            has_chick = true;
                            any_body_moved = true;
                        }
                        crate::entity::BodyPhysics::Hen { .. }
                        | crate::entity::BodyPhysics::Frozen { .. } => {}
                    }
                }
                // A hopper cart's own pull, part of the same entity pass —
                // vanilla runs it inside `MinecartHopper.tick`, right after
                // the movement above. The item loop below rebuilds its
                // collision view because a transfer can change inventory
                // and the HAS_RECORD state of a jukebox.
                if self.has_hopper_carts {
                    self.tick_hopper_carts();
                }
                let ent_ticks_after_hopper = self.ticks.len();
                let tnt_or_body_changed = if need_body_tick {
                    self.tick_tnt_and_bodies(&tnt_cart_pre_positions)
                } else {
                    false
                };
                if tnt_or_body_changed {
                    any_body_moved = true;
                }
                // Items spawned by a falling block breaking during this entity
                // phase first tick on the next server tick, matching vanilla's
                // EntityTickList snapshot semantics.
                let items_before_falling = self.item_entities.items.len();
                if !self.item_entities.falling.is_empty() {
                    self.tick_falling();
                }
                if self.refusal().is_some() {
                    return Some(StopReason::Unsupported);
                }
                let items_to_tick = items_ticked_len.min(items_before_falling);
                if items_to_tick > 0 {
                    let in_flight = if self.moves.is_empty() {
                        Vec::new()
                    } else {
                        self.blocks_in_flight_to_ordinary_motion()
                    };
                    for index in 0..items_to_tick {
                        if self.item_entities.items[index].removed {
                            continue;
                        }
                        let before = self.item_entities.items[index].pos;
                        self.item_entities.items[index].prev_pos = before;
                        let id = self.item_entities.items[index].id;
                        let alive = {
                            let collision = SimCollision {
                                world: &self.world,
                                solidity: &self.solidity,
                                frictions: &self.frictions,
                                heights: &self.heights,
                                shapes: &self.shapes,
                                physics_origin: self.physics_origin,
                                webs: &self.webs,
                                water_kinds: &self.water_kinds,
                                lava_kinds: &self.lava_kinds,
                                bubble_kinds: &self.bubble_kinds,
                                rails: &self.rails,
                                conductors: &self.conductors,
                                data_version: self.data_version,
                            };
                            let escape_rng =
                                matches!(self.data_version, Some(3465..=3700 | 3953 | 4058)).then(
                                    || {
                                        self.item_entities
                                            .escape_rng
                                            .get_or_insert_with(|| crate::rng::JavaRandom::new(0))
                                    },
                                );
                            let alive = crate::entity::tick_item_versioned(
                                &mut self.item_entities.items[index],
                                &collision,
                                &in_flight,
                                self.data_version,
                                self.item_entities.rest_phase.get(&id).copied(),
                                escape_rng,
                            );
                            if alive {
                                let (emin, emax) =
                                    crate::entity::item_aabb(self.item_entities.items[index].pos);
                                if crate::entity::touches_cactus(emin, emax, &collision) {
                                    let item = &mut self.item_entities.items[index];
                                    item.health = item.health.saturating_sub(1);
                                    if item.health <= 0 {
                                        item.removed = true;
                                    }
                                }
                            }
                            alive && !self.item_entities.items[index].removed
                        };
                        if !alive {
                            continue;
                        }
                        let after = self.item_entities.items[index].pos;
                        let item = &self.item_entities.items[index];
                        if item.landed && !crate::sculk::dampens(&item.item.0) {
                            let (min, max) = crate::entity::item_aabb(after);
                            self.hear_landing(after, min, max);
                        }
                        if self.behaviours.any_entity_inside {
                            let (pmin, pmax) = crate::entity::item_aabb(before);
                            let (amin, amax) = crate::entity::item_aabb(after);
                            let smin = [
                                pmin[0].min(amin[0]),
                                pmin[1].min(amin[1]),
                                pmin[2].min(amin[2]),
                            ];
                            let smax = [
                                pmax[0].max(amax[0]),
                                pmax[1].max(amax[1]),
                                pmax[2].max(amax[2]),
                            ];
                            self.notify_entity_inside(smin, smax);
                            if self.item_entities.items[index].removed {
                                continue;
                            }
                        }
                        self.item_entities.items[index].prev_pos = after;
                        let crossed = before[0].floor() != after[0].floor()
                            || before[1].floor() != after[1].floor()
                            || before[2].floor() != after[2].floor();
                        let interval = if crossed { 2 } else { 40 };
                        if self.item_entities.items[index].tick_count.is_multiple_of(interval) {
                            crate::entity::merge_neighbours(&mut self.item_entities, index);
                        }
                    }
                }
                // Entities summoned this tick materialise now — they first
                // *act* next tick, which is when vanilla's entity list picks
                // up a mid-tick addition.
                self.drain_pending_spawns();
                self.tick_eggs();
                self.tick_breezes_and_projectiles();
                if self.refusal().is_some() {
                    return Some(StopReason::Unsupported);
                }
                // The carts have finished moving, so the box view behaviours
                // read has to catch up before entityInside runs. Skip when no
                // body/cart/falling block moved or spawned since the last refresh.
                if any_body_moved || self.bodies_dirty {
                    self.refresh_bodies();
                }
                for (id, (min, max)) in &rider_contacts {
                    if let Some(body) = self.item_entities.others.iter_mut().find(|b| b.id == *id) {
                        body.min = *min;
                        body.max = *max;
                    }
                }
                // entityInside: every cell an entity overlaps hears about it —
                // how a wooden pressure plate notices the item on it, and how a
                // detector rail notices the cart. Fast-skip completely when no
                // block in this world implements `on_entity_inside`.
                if self.behaviours.any_entity_inside {
                    let mut cells: smallvec::SmallVec<[Pos; 16]> = smallvec::SmallVec::new();
                    // Items already ticked above ran `notify_entity_inside` in
                    // Vanilla's per-entity order; only items spawned later in
                    // this phase (e.g. a newly laid egg) haven't notified yet.
                    for item in self.item_entities.items.iter().skip(items_ticked_len) {
                        if item.removed {
                            continue;
                        }
                        let (emin, emax) = crate::entity::item_aabb(item.pos);
                        for x in (emin[0].floor() as i32)..=(emax[0].floor() as i32) {
                            for y in (emin[1].floor() as i32)..=(emax[1].floor() as i32) {
                                for z in (emin[2].floor() as i32)..=(emax[2].floor() as i32) {
                                    let cell = Pos::new(x, y, z);
                                    let state = self.world.get(cell);
                                    if state != StateId::AIR
                                        && (self.behaviours.flags_of(state)
                                            & crate::behaviour::FLAG_HAS_ENTITY_INSIDE
                                            != 0)
                                        && !cells.contains(&cell)
                                    {
                                        cells.push(cell);
                                    }
                                }
                            }
                        }
                    }
                    {
                        let b = self.world.bounds();
                        let states = self.world.states_slice();
                        let flags = self.behaviours.flags_slice();
                        let sx = self.world.size_x();
                        let layer = self.world.layer_stride();
                        let bmin = b.min;
                        let bmax = b.max;
                        for body in &self.item_entities.others {
                            let (emin, emax) = (body.min, body.max);
                            let x0 = (emin[0].floor() as i32).max(bmin.x);
                            let x1 = (emax[0].floor() as i32).min(bmax.x);
                            let y0 = (emin[1].floor() as i32).max(bmin.y);
                            let y1 = (emax[1].floor() as i32).min(bmax.y);
                            let z0 = (emin[2].floor() as i32).max(bmin.z);
                            let z1 = (emax[2].floor() as i32).min(bmax.z);
                            if x0 > x1 || y0 > y1 || z0 > z1 {
                                continue;
                            }
                            for y in y0..=y1 {
                                let y_base = (y - bmin.y) as usize * layer;
                                for z in z0..=z1 {
                                    let z_base = y_base + (z - bmin.z) as usize * sx;
                                    for x in x0..=x1 {
                                        let state = states[z_base + (x - bmin.x) as usize];
                                        if state != StateId::AIR
                                            && (flags
                                                .get(state.raw() as usize)
                                                .copied()
                                                .unwrap_or(0)
                                                & crate::behaviour::FLAG_HAS_ENTITY_INSIDE
                                                != 0)
                                        {
                                            let cell = Pos::new(x, y, z);
                                            if !cells.contains(&cell) {
                                                cells.push(cell);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        for &(start, end) in &self.item_entities.arrow_swept_segments {
                            let (pmin, pmax) = crate::projectiles::arrow_aabb_at(start);
                            let (amin, amax) = crate::projectiles::arrow_aabb_at(end);
                            let emin = [
                                pmin[0].min(amin[0]),
                                pmin[1].min(amin[1]),
                                pmin[2].min(amin[2]),
                            ];
                            let emax = [
                                pmax[0].max(amax[0]),
                                pmax[1].max(amax[1]),
                                pmax[2].max(amax[2]),
                            ];
                            let x0 = (emin[0].floor() as i32).max(bmin.x);
                            let x1 = (emax[0].floor() as i32).min(bmax.x);
                            let y0 = (emin[1].floor() as i32).max(bmin.y);
                            let y1 = (emax[1].floor() as i32).min(bmax.y);
                            let z0 = (emin[2].floor() as i32).max(bmin.z);
                            let z1 = (emax[2].floor() as i32).min(bmax.z);
                            if x0 > x1 || y0 > y1 || z0 > z1 {
                                continue;
                            }
                            for y in y0..=y1 {
                                let y_base = (y - bmin.y) as usize * layer;
                                for z in z0..=z1 {
                                    let z_base = y_base + (z - bmin.z) as usize * sx;
                                    for x in x0..=x1 {
                                        let state = states[z_base + (x - bmin.x) as usize];
                                        if state != StateId::AIR
                                            && (flags
                                                .get(state.raw() as usize)
                                                .copied()
                                                .unwrap_or(0)
                                                & crate::behaviour::FLAG_HAS_ENTITY_INSIDE
                                                != 0)
                                        {
                                            let cell = Pos::new(x, y, z);
                                            if !cells.contains(&cell) {
                                                cells.push(cell);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    for cell in cells {
                        let state = self.world.get(cell);
                        if state == StateId::AIR {
                            continue;
                        }
                        let Some(behaviour) = self.behaviours.get(state) else {
                            continue;
                        };
                        let mut ctx = TickCtx {
                            drain: Some(crate::behaviour::Drain {
                                pending: &mut self.pending,
                                unknown_seen: &mut self.unknown_seen,
                                upd_log: self.upd_log.as_mut(),
                                phase: self.phase,
                            }),
                            behaviours: Some(&self.behaviours),
                            world: &mut self.world,
                            ticks: &mut self.ticks,
                            fluids: &mut self.fluids,
                            events: &mut self.events,
                            states: &self.registry,
                            tick: self.tick,
                            boundary: false,
                            updates: &mut self.updates,
                            moves: &mut self.moves,
                            toggles: &mut self.toggles,
                            comparator_out: &mut self.comparator_out,
                            inventories: &mut self.inventories,
                            hopper_state: &mut self.hopper_state,
                            commands: &self.commands,
                            command_powered: &mut self.command_powered,
                            tickers: &mut self.tickers,
                            item_entities: &mut self.item_entities,
                            minecarts: &mut self.minecarts,
                            conductors: &self.conductors,
                            inv_log: self.inv_log.as_mut(),
                            log: self.log.as_mut(),
                        };
                        behaviour.on_entity_inside(&mut ctx, cell);
                        self.propagate();
                    }
                }
                if !rider_contacts.is_empty() {
                    self.refresh_bodies();
                }
                // Record exact fixed-point rest states independently for
                // cart/body physics (`(entity_block_gen, entity_edit_gen)`) and
                // hopper-cart pulls (`(entity_block_gen, inv_gen, entity_edit_gen)`).
                if !any_cart_changed
                    && !any_body_moved
                    && !has_chick
                    && !self.minecarts.iter().any(|c| !c.removed && c.damage > 0.0)
                    && moves_clear
                    && self.item_entities.items.is_empty()
                    && self.tnts.is_empty()
                    && self.arrows.is_empty()
                    && self.wind_charges.is_empty()
                    && self.breeze_ai.is_empty()
                    && self.item_entities.eggs.is_empty()
                    && self.item_entities.falling.is_empty()
                    && self.item_entities.pending_spawns.is_empty()
                    && !self.bodies_dirty
                    && self.ent_log.is_none()
                    && self.refusal().is_none()
                    && (self.world.entity_block_gen(), self.entity_edit_gen) == cart_gen_before
                    && self.ticks.len() == ent_ticks_after_hopper
                {
                    if !self.world.entity_watch_active() {
                        self.rebuild_entity_watch();
                    }
                    let cart_gen_now = (self.world.entity_block_gen(), self.entity_edit_gen);
                    self.cart_physics_rest_gen = Some(cart_gen_now);
                    if self.world.inv_gen() == full_gen_before.1
                        && self.ticks.len() == ent_ticks_before
                    {
                        self.hopper_cart_rest_gen =
                            Some((cart_gen_now.0, full_gen_before.1, cart_gen_now.1));
                    } else {
                        self.hopper_cart_rest_gen = None;
                    }
                } else {
                    self.cart_physics_rest_gen = None;
                    self.hopper_cart_rest_gen = None;
                }
                None
            }

            Phase::PlayerInputs => None,
        }
    }

    /// The block-events phase: drain, handle, repeat until empty.
    fn run_block_events(&mut self) -> Option<StopReason> {
        if self.events.is_empty() {
            return None;
        }
        let mut refused = std::mem::take(&mut self.moving_phase_scratch.events_refused);
        refused.clear();
        let res = self.drain_block_events(&mut refused);
        // Compact any O(1)-tombstoned piston moves cancelled during this phase.
        if self.moves.iter().any(|m| m.resolve_on == u64::MAX) {
            self.moves.retain(|m| m.resolve_on != u64::MAX);
            self.world.move_pos_invalidate();
        }
        refused.clear();
        self.moving_phase_scratch.events_refused = refused;
        res
    }

    fn drain_block_events(&mut self, refused: &mut Vec<BlockEvent>) -> Option<StopReason> {
        let trace_events = crate::diagnostics::trace_events_enabled();
        let mut batch = std::mem::take(&mut self.moving_phase_scratch.events_batch);
        let mut result = Some(StopReason::EventChainLimit);
        for _ in 0..MAX_EVENT_CHAIN {
            self.events.drain_into(&mut batch);
            if batch.is_empty() {
                result = None;
                break;
            }
            // Each batch may enqueue the next, which is why this loops rather
            // than draining once — the game chains block events within a tick and
            // piston contraptions depend on it.
            let mut ctx = TickCtx {
                drain: Some(crate::behaviour::Drain {
                    pending: &mut self.pending,
                    unknown_seen: &mut self.unknown_seen,
                    upd_log: self.upd_log.as_mut(),
                    phase: self.phase,
                }),
                behaviours: Some(&self.behaviours),
                world: &mut self.world,
                ticks: &mut self.ticks,
                fluids: &mut self.fluids,
                events: &mut self.events,
                states: &self.registry,
                tick: self.tick,
                boundary: false,
                updates: &mut self.updates,
                moves: &mut self.moves,
                toggles: &mut self.toggles,
                comparator_out: &mut self.comparator_out,
                inventories: &mut self.inventories,
                hopper_state: &mut self.hopper_state,
                commands: &self.commands,
                command_powered: &mut self.command_powered,
                tickers: &mut self.tickers,
                item_entities: &mut self.item_entities,
                minecarts: &mut self.minecarts,
                conductors: &self.conductors,
                inv_log: self.inv_log.as_mut(),
                log: self.log.as_mut(),
            };
            for event in batch.drain(..) {
                let state = ctx.world.get(event.pos);
                // `doBlockEvent`: an event whose position no longer holds the
                // block it was queued for is refused and dropped. Properties may
                // differ; only the block has to match.
                if !ctx.states.same_block(state, event.block) {
                    if trace_events {
                        eprintln!(
                            "[t{}] refuse(identity) {:?} id={} want={} have={}",
                            self.tick,
                            (event.pos.x, event.pos.y, event.pos.z),
                            event.id,
                            ctx.states.descriptor(event.block).unwrap_or("?"),
                            ctx.states.descriptor(state).unwrap_or("?")
                        );
                    }
                    refused.push(event);
                    continue;
                }
                let piston = self.timeline.as_ref().and_then(|_| {
                    crate::timeline::piston_event(
                        self.tick,
                        event,
                        ctx.states.descriptor(state).unwrap_or_default(),
                        ctx.log.as_ref().map_or(0, |l| l.len()),
                    )
                });
                if trace_events {
                    eprintln!(
                        "[t{}] run    {:?} id={} on {}",
                        self.tick,
                        (event.pos.x, event.pos.y, event.pos.z),
                        event.id,
                        ctx.states.descriptor(state).unwrap_or("?")
                    );
                }
                let Some(handled) = self.behaviours.dispatch_block_event(
                    state,
                    &mut ctx,
                    event.pos,
                    event.id,
                    event.param,
                ) else {
                    if let Some(d) = ctx.drain.as_mut() {
                        d.unknown_seen.push(state);
                    }
                    continue;
                };
                if trace_events && !handled {
                    eprintln!(
                        "[t{}] refuse {:?} id={}",
                        self.tick,
                        (event.pos.x, event.pos.y, event.pos.z),
                        event.id
                    );
                }
                if !handled {
                    refused.push(event);
                }
                if handled {
                    if self.record_block_events {
                        self.recorded_block_events.push(super::RecordedBlockEvent {
                            pos: event.pos,
                            state,
                            id: event.id,
                            param: event.param,
                        });
                    }
                    if let (Some(timeline), Some(piston)) = (self.timeline.as_mut(), piston) {
                        timeline.pistons.push(piston);
                    }
                }
                if !ctx.updates.is_empty()
                    || ctx.drain.as_ref().is_some_and(|d| !d.pending.is_empty())
                {
                    ctx.drain();
                }
            }
        }
        batch.clear();
        self.moving_phase_scratch.events_batch = batch;
        // Still not empty after the cap: report instead of spinning.
        if result.is_none() || self.events.is_empty() {
            None
        } else {
            Some(StopReason::EventChainLimit)
        }
    }
}
