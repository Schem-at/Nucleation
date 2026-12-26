use super::{Checkpoint, EntityEvent, Simulation};
use crate::behaviour::BlockChange;

impl Simulation {
    /// Start recording block changes, for comparison against a vanilla trace.
    ///
    /// Off by default: the tick loop should not pay for observability nobody asked
    /// for, and a simulation used for timing runs millions of ticks.
    pub fn record(&mut self) {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        self.timeline = None;
        self.log = Some(Vec::new());
        self.inv_log = Some(Vec::new());
        self.ent_log = Some(Vec::new());
        self.entity_snapshot.clear();
        for item in &self.item_entities.items {
            self.entity_snapshot.insert(item.id, (item.pos, false));
        }
        for cart in &self.minecarts {
            self.entity_snapshot.insert(cart.id, (cart.pos, false));
        }
        for block in &self.item_entities.falling {
            self.entity_snapshot.insert(block.id, (block.pos, false));
        }
        for arrow in &self.arrows {
            self.entity_snapshot.insert(arrow.id, (arrow.pos, false));
        }
        for wc in &self.wind_charges {
            self.entity_snapshot.insert(wc.id, (wc.pos, false));
        }
    }

    /// Discard and disable ordinary recording and its timeline without changing
    /// simulation state. Update recording remains independent. `record()` can
    /// subsequently start fresh logs.
    pub fn discard_recording(&mut self) {
        self.timeline = None;
        self.log = None;
        self.inv_log = None;
        self.ent_log = None;
        self.entity_snapshot.clear();
    }

    /// Start a rich run timeline, including block deltas, input markers,
    /// piston strokes, and a canonical visible-world fingerprint per tick.
    ///
    /// This is separate from [`Simulation::record`] because state snapshots
    /// deliberately cost work. With timeline recording off the tick loop only
    /// pays one predictable `Option` check at the tick boundary.
    ///
    /// # Invariant: the change log must describe every mutation since `start_tick`
    ///
    /// [`crate::timeline::RunTimeline`] keeps exactly one whole-world
    /// [`StateFrame`](crate::timeline::StateFrame) at `start_tick` plus the
    /// change log, and rebuilds every other frame by replaying that log in
    /// tick order. That only reproduces the world that was actually there if
    /// *every* write since recording began went through the log — a mutation
    /// that bypasses it (a raw `world.set`, or a rewind that swaps the world
    /// out from under the log entirely) makes replay confidently wrong with
    /// nothing to notice it by. [`Simulation::restore`] and
    /// [`Simulation::reset`] uphold this by ending the recording rather than
    /// letting it go stale; anything else that writes to the world outside
    /// the normal tick/behaviour path must do the same or must not run while
    /// a timeline is active.
    pub fn record_timeline(&mut self) {
        self.record();
        self.timeline = Some(crate::timeline::TimelineRecorder::new(
            self.tick,
            &self.world,
            &self.registry,
        ));
    }

    /// End the run timeline, returning it, and stop recording.
    ///
    /// Distinct from what [`Simulation::restore`] does. A rewind *discards* a
    /// recording, because the log no longer describes the world; stopping
    /// leaves the log true and simply ends the span. The caller keeps the
    /// result — the returned [`RunTimeline`](crate::timeline::RunTimeline)
    /// owns its own copy of the changes, so it cannot grow afterwards no
    /// matter how long the simulation runs on.
    ///
    /// The change log itself is deliberately left switched on. It is not the
    /// timeline's private property: [`Simulation::record`] enables it for
    /// conformance comparison and [`Simulation::recorded`] serves it to
    /// callers who never asked for a timeline at all, so switching it off here
    /// would pull it out from under them. A caller that wants the log to stop
    /// costing memory must say so itself.
    ///
    /// `None` if nothing was recording. Stopping twice is not an error.
    pub fn stop_timeline(&mut self) -> Option<crate::timeline::RunTimeline> {
        let finished = self.recorded_timeline()?;
        self.timeline = None;
        Some(finished)
    }

    /// Borrow the timeline recording in progress, copying nothing.
    ///
    /// Prefer this to [`Simulation::recorded_timeline`] for anything that only
    /// reads the event vectors — counting per-tick activity, finding the
    /// inputs, listing piston strokes. Materialising a whole
    /// [`RunTimeline`](crate::timeline::RunTimeline) copies the initial frame,
    /// which is every non-air block in the world, and a caller that polls is
    /// then copying it over and over.
    ///
    /// `None` if nothing is recording.
    pub fn timeline_view(&self) -> Option<crate::timeline::TimelineView<'_>> {
        self.timeline
            .as_ref()
            .map(|recorder| recorder.view(self.log.as_deref().unwrap_or(&[]), self.tick))
    }

    /// Clone the timeline recorded since [`Simulation::record_timeline`].
    ///
    /// **Copies the initial frame** — every non-air block in the world — along
    /// with the whole change log. Right for work that needs a whole timeline
    /// (replay, cycle detection, cutting a selection); use
    /// [`Simulation::timeline_view`] for anything that just reads the events.
    pub fn recorded_timeline(&self) -> Option<crate::timeline::RunTimeline> {
        self.timeline_view().map(|view| view.to_timeline())
    }

    /// The entity events recorded since [`Simulation::record`].
    pub fn recorded_entities(&self) -> &[(u64, EntityEvent)] {
        self.ent_log.as_deref().unwrap_or(&[])
    }

    /// The container-slot changes recorded since [`Simulation::record`].
    pub fn recorded_inventory(&self) -> &[crate::behaviour::InventoryChange] {
        self.inv_log.as_deref().unwrap_or(&[])
    }

    /// The changes recorded since [`Simulation::record`], in order.
    pub fn recorded(&self) -> &[BlockChange] {
        self.log.as_deref().unwrap_or(&[])
    }

    /// Discard the recorded block changes, leaving recording as it was.
    ///
    /// The log grows for as long as recording runs, so a long-lived instance
    /// that records across many actions needs a way to free it without
    /// stopping — the block-change counterpart to
    /// [`Simulation::clear_updates`]. Do not call [`Simulation::record`] to
    /// achieve this: that reallocates all three of its logs and also ends
    /// any [`Simulation::record_timeline`] in progress.
    ///
    /// **Refuses while a run timeline ([`Simulation::record_timeline`]) is
    /// recording**, and leaves the log untouched — it does *not* preserve the
    /// timeline by clearing around it, because there is no way to do that. A
    /// timeline is a seed frame at `start_tick` plus this log; every reader
    /// that replays it ([`Simulation::recorded_timeline`],
    /// [`Simulation::timeline_view`], and everything built on those —
    /// `frame_at`, `digests`, `detect_cycles`, animation and selection
    /// export) trusts that the log describes every mutation since
    /// `start_tick`. Emptying it here would leave the seed with nothing to
    /// replay forward from, and every [`crate::timeline::PistonEvent`]'s
    /// `change_index` — an index into this same log, held by the recorder —
    /// would point past a log that had just gotten shorter. Both failures
    /// are silent to every caller downstream: replay does not error, it just
    /// answers wrong.
    ///
    /// Returns `true` if the log was actually cleared, `false` if the call
    /// was refused. A caller that ignores the return value is exactly the
    /// host this guards against: one that believes it freed memory which in
    /// fact kept growing.
    pub fn clear_recorded(&mut self) -> bool {
        if self.timeline.is_some() {
            return false;
        }
        if let Some(log) = self.log.as_mut() {
            log.clear();
        }
        true
    }

    /// Start (or stop) recording every delivered update.
    ///
    /// Off by default and deliberately separate from [`Simulation::record`]:
    /// a door's cycle produces several updates per block change, and only a
    /// propagation view wants them.
    ///
    /// Turning it *off* stops recording but keeps what was recorded — a
    /// caller that records a cycle, switches the recorder off to run an
    /// unwatched settle, and only then reads the log gets the cycle rather
    /// than nothing. Turning it back *on* starts a fresh log; use
    /// [`Simulation::clear_updates`] to drop one without changing the
    /// recording state.
    pub fn record_updates(&mut self, on: bool) {
        if on {
            #[cfg(feature = "live-wire-plans")]
            self.flush_and_drop_compiled();
            self.upd_saved = None;
            self.upd_log = Some(Vec::new());
        } else {
            // Retained, not dropped: `recorded_updates` reads through to it.
            self.upd_saved = self.upd_log.take();
        }
        self.world.recording_updates = on;
    }

    /// Discard the recorded updates, leaving recording as it was.
    ///
    /// The log is the largest thing a simulation holds — a 6x6 door cycle is
    /// tens of megabytes — so a long-lived instance that records many cycles
    /// needs a way to free one without stopping.
    pub fn clear_updates(&mut self) {
        if let Some(log) = self.upd_log.as_mut() {
            log.clear();
        }
        self.upd_saved = None;
    }

    /// The updates recorded since [`Simulation::record_updates`], in delivery
    /// order — which is `(tick, seq)` order. Survives the recorder being
    /// switched off; emptied by [`Simulation::clear_updates`].
    pub fn recorded_updates(&self) -> &[crate::behaviour::UpdateRecord] {
        self.upd_log
            .as_deref()
            .or(self.upd_saved.as_deref())
            .unwrap_or(&[])
    }

    /// Record entity movements and removals for this tick, then drop the dead.
    ///
    /// Emission is by **position** change, mirroring what a snapshot capture
    /// can see. A resting item's velocity oscillates as gravity accumulates and
    /// collisions flush it — invisible here, on both sides, by construction.
    pub(super) fn emit_entity_events(&mut self) {
        if self.item_entities.items.is_empty()
            && self.minecarts.is_empty()
            && self.item_entities.falling.is_empty()
            && self.arrows.is_empty()
            && self.wind_charges.is_empty()
            && self.entity_snapshot.is_empty()
        {
            return;
        }
        // Keep removal events after all movement events, including those
        // of newly spawned entities. The snapshot still holds vanished ids.
        self.item_entities.items.retain(|item| !item.removed);
        self.minecarts.retain(|cart| !cart.removed);
        self.arrows.retain(|arrow| !arrow.removed);
        self.wind_charges.retain(|wc| !wc.removed);
        let Some(log) = self.ent_log.as_mut() else {
            return;
        };
        let items = self
            .item_entities
            .items
            .iter()
            .map(|item| (item.id, "minecraft:item", item.pos, item.vel));
        let carts = self
            .minecarts
            .iter()
            .map(|cart| (cart.id, cart.kind.as_str(), cart.pos, cart.vel));
        // Keep the last *emitted* position for sub-threshold movements.
        // Marking it in place avoids building a second set of live ids.
        let falling = self.item_entities.falling.iter().map(|p| {
            (p.id, "minecraft:falling_block", p.pos, [0.0, p.vy, 0.0])
        });
        let arrows = self
            .arrows
            .iter()
            .map(|a| (a.id, "minecraft:arrow", a.pos, a.vel));
        let wind_charges = self
            .wind_charges
            .iter()
            .map(|wc| (wc.id, wc.kind.as_str(), wc.pos, wc.vel));
        for (id, kind, pos, velocity) in items
            .chain(carts)
            .chain(falling)
            .chain(arrows)
            .chain(wind_charges)
        {
            use std::collections::hash_map::Entry;
            match self.entity_snapshot.entry(id) {
                Entry::Occupied(mut entry) => {
                    let (last, seen) = entry.get_mut();
                    *seen = true;
                    if !last.iter().zip(&pos).any(|(a, b)| (a - b).abs() > 1.0e-9) {
                        continue;
                    }
                    *last = pos;
                }
                Entry::Vacant(entry) => {
                    entry.insert((pos, true));
                }
            }
            log.push((
                self.tick,
                EntityEvent::Moved {
                    id,
                    entity_type: kind.to_owned(),
                    pos,
                    velocity,
                },
            ));
        }
        self.entity_snapshot.retain(|&id, (_, seen)| {
            if std::mem::take(seen) {
                true
            } else {
                log.push((self.tick, EntityEvent::Removed { id }));
                false
            }
        });
    }

    /// Capture the current state.
    pub fn checkpoint(&self) -> Checkpoint {
        #[cfg(feature = "live-wire-plans")]
        let mut ticks = self.ticks.clone();
        #[cfg(not(feature = "live-wire-plans"))]
        let ticks = self.ticks.clone();
        #[cfg(feature = "live-wire-plans")]
        if let Some(eng) = &self.compiled_tick {
            eng.export_ticks_into(&mut ticks, self.tick);
        }
        Checkpoint {
            tick: self.tick,
            tickers: self.tickers.clone(),
            world: self.world.clone(),
            ticks,
            fluids: self.fluids.clone(),
            events: self.events.clone(),
            moves: self.moves.clone(),
            toggles: self.toggles.clone(),
            comparator_out: self.comparator_out.clone(),
            inventories: self.inventories.clone(),
            hopper_state: self.hopper_state.clone(),
            command_powered: self.command_powered.clone(),
            item_entities: self.item_entities.clone(),
            minecarts: self.minecarts.clone(),
            bodies: self.bodies.clone(),
            tnts: self.tnts.clone(),
            arrows: self.arrows.clone(),
            wind_charges: self.wind_charges.clone(),
            breeze_ai: self.breeze_ai.clone(),
            players: self.players.clone(),
        }
    }

    /// Return to a captured state.
    ///
    /// The registry is intentionally not restored: interning more states is
    /// additive and monotonic, and ids already handed out must keep meaning the
    /// same thing. Rolling it back would invalidate every `StateId` a caller
    /// holds.
    ///
    /// A run timeline, if one is recording, is dropped: rewinding `tick` and
    /// `world` out from under it leaves the change log describing a branch
    /// that no longer exists, and replay has no way to notice. See
    /// [`Simulation::record_timeline`].
    pub fn restore(&mut self, checkpoint: &Checkpoint) {
        #[cfg(feature = "live-wire-plans")]
        {
            self.compiled_tick = None;
            self.compiled_tick_rejected = false;
            self.compiled_tick_cooldown = 0;
            self.compiled_tick_bails = 0;
            self.compiled_tick_clean_ticks = 0;
            self.compiled_tick_compiles = 0;
            self.compiled_hoppers_idle = false;
            self.compiled_tick_large = false;
            self.compiled_dynamic_sources.clear();
        }
        self.timeline = None;
        self.tick = checkpoint.tick;
        self.tickers.clone_from(&checkpoint.tickers);
        self.hot_tickers_key = None;
        self.tickers_rest_gen = None;
        self.world = checkpoint.world.clone();
        self.world.recording_updates = self.upd_log.is_some();
        self.ticks = checkpoint.ticks.clone();
        self.fluids = checkpoint.fluids.clone();
        self.events = checkpoint.events.clone();
        self.moves = checkpoint.moves.clone();
        self.world.move_pos_invalidate();
        self.toggles = checkpoint.toggles.clone();
        self.comparator_out = checkpoint.comparator_out.clone();
        self.inventories = checkpoint.inventories.clone();
        self.hopper_state = checkpoint.hopper_state.clone();
        self.command_powered = checkpoint.command_powered.clone();
        self.item_entities = checkpoint.item_entities.clone();
        self.minecarts = checkpoint.minecarts.clone();
        self.bodies = checkpoint.bodies.clone();
        self.bodies_dirty = true;
        self.invalidate_entity_sleep();
        self.has_hopper_carts = self
            .minecarts
            .iter()
            .any(|c| !c.removed && c.kind == "minecraft:hopper_minecart");
        self.has_tnt_minecarts = self
            .minecarts
            .iter()
            .any(|c| !c.removed && c.kind == "minecraft:tnt_minecart");
        self.has_egg_layers = self.bodies.iter().any(|b| {
            matches!(
                b.physics,
                crate::entity::BodyPhysics::Rider {
                    egg_lay_time: Some(_),
                    ..
                } | crate::entity::BodyPhysics::Hen { .. }
            )
        });
        self.has_hard_colliding_bodies = self
            .bodies
            .iter()
            .any(|b| crate::entity::hard_collides(&b.kind));
        self.has_cart_blocking_bodies = self.bodies.iter().any(|b| {
            matches!(b.physics, crate::entity::BodyPhysics::Frozen { .. })
                && crate::entity::entity_behaviour(&b.kind)
                    .is_some_and(|k| k.obstructs_a_cart())
        });
        self.has_riders = self
            .bodies
            .iter()
            .any(|b| matches!(b.physics, crate::entity::BodyPhysics::Rider { .. }));
        self.tnts = checkpoint.tnts.clone();
        self.arrows = checkpoint.arrows.clone();
        self.sync_arrow_aabbs();
        self.wind_charges = checkpoint.wind_charges.clone();
        self.breeze_ai = checkpoint.breeze_ai.clone();
        self.players = checkpoint.players.clone();
        self.pending_exited_items.clear();
        self.pending_exited_minecarts.clear();
        self.pending_exited_arrows.clear();
        // Event emission restarts from the restored state.
        self.entity_snapshot.clear();
        for item in &self.item_entities.items {
            self.entity_snapshot.insert(item.id, (item.pos, false));
        }
        for cart in &self.minecarts {
            self.entity_snapshot.insert(cart.id, (cart.pos, false));
        }
        for block in &self.item_entities.falling {
            self.entity_snapshot.insert(block.id, (block.pos, false));
        }
        for arrow in &self.arrows {
            self.entity_snapshot.insert(arrow.id, (arrow.pos, false));
        }
        for wc in &self.wind_charges {
            self.entity_snapshot.insert(wc.id, (wc.pos, false));
        }
    }
}
