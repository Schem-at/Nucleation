//! Guarded transitions for repeated input sequences on an isolated simulation.
//! No hashes or layout-only guesses. The caller chooses observation boundaries.
//! A miss runs mc-tick and a hit installs its entire time-shifted successor.
use super::{Checkpoint, Pos, Simulation, StopReason};

/// Counts since the runner was created. A bypass makes no cache lookup.
#[derive(Clone, Copy, Debug, Default)]
pub struct TransitionStats {
    /// Previously evaluated transitions installed.
    pub hits: u64,
    /// New input or unmatched state. Executes normal mc-tick.
    pub misses: u64,
    /// Ineligible requests sent directly to mc-tick.
    pub bypasses: u64,
    /// Time advanced by reusing previous transitions.
    pub reused_ticks: u64,
}

struct Transition {
    input: Option<Pos>,
    ticks: u64,
    before: Checkpoint,
    after: Checkpoint,
    forced_draws: Option<u32>,
    // Prediction only. The complete guard is still checked on every hit.
    next: Option<usize>,
}

struct Offset {
    time: u64,
    blocks: u64,
    fluids: u64,
}

impl Offset {
    fn between(start: &Checkpoint, now: &Simulation) -> Option<Self> {
        Some(Self {
            time: now.tick.checked_sub(start.tick)?,
            blocks: now.ticks.sequence().checked_sub(start.ticks.sequence())?,
            fluids: now.fluids.sequence().checked_sub(start.fluids.sequence())?,
        })
    }

    fn matches(&self, entry: &Transition, s: &Simulation) -> bool {
        let f = &entry.before;
        if f.moves.len() != s.moves.len()
            || f.toggles.len() != s.toggles.len()
            || f.hopper_state.len() != s.hopper_state.len()
            || f.events != s.events
            || !f.ticks.matches_offset(&s.ticks, self.time, self.blocks)
            || !f.fluids.matches_offset(&s.fluids, self.time, self.fluids)
            || f.toggles
                .iter()
                .zip(&s.toggles)
                .any(|((p, t), (q, u))| p != q || t.checked_add(self.time) != Some(*u))
            || !f.hopper_state.iter().all(|(pos, h)| {
                let mut x = *h;
                if x.ticked_at >= 0 {
                    x.ticked_at += self.time as i64;
                }
                s.hopper_state.get(pos) == Some(&x)
            })
            || !f.moves.iter().zip(&s.moves).all(|(m, n)| {
                let mut x = m.clone();
                x.started_on += self.time;
                x.resolve_on += self.time;
                x == *n
            })
            || !f.world.matches_frame(&s.world)
            || f.tickers != s.tickers
            || f.inventories != s.inventories
            || f.comparator_out != s.comparator_out
            || f.command_powered != s.command_powered
        {
            return false;
        }
        // Both endpoints are eligible, so entity vectors are empty. For
        // single-slot droppers we can transfer the exact random stream.
        if f.item_entities == s.item_entities {
            return true;
        }
        if entry.forced_draws.is_none() || s.item_entities.rng.is_none() {
            return false;
        }
        let mut e = f.item_entities.clone();
        e.rng = s.item_entities.rng.clone();
        e == s.item_entities
    }

    fn install(&self, entry: &Transition, s: &mut Simulation) {
        let mut rng = s.item_entities.rng.clone();
        s.restore(&entry.after);
        s.tick += self.time;
        s.ticks
            .translate(self.time, self.blocks)
            .expect("checked offsets");
        s.fluids
            .translate(self.time, self.fluids)
            .expect("checked offsets");
        for m in &mut s.moves {
            m.started_on += self.time;
            m.resolve_on += self.time;
        }
        for (_, tick) in &mut s.toggles {
            *tick += self.time;
        }
        for h in s.hopper_state.values_mut() {
            if h.ticked_at >= 0 {
                h.ticked_at += self.time as i64;
            }
        }
        if let (Some(draws), Some(r)) = (entry.forced_draws, rng.as_mut()) {
            for _ in 0..draws {
                r.next_int(1);
            }
            s.item_entities.rng = rng;
        }
    }
}

/// Owns exclusive access to one simulation. Configuration (physics tables,
/// origin, behavior registry, etc.) stays fixed for the lifetime of the cache.
/// No mutable access escapes without first flushing every learned transition.
pub struct TransitionRunner<'a> {
    sim: &'a mut Simulation,
    cache: Vec<Transition>,
    last: Option<usize>,
    capacity: usize,
    stats: TransitionStats,
}

impl Simulation {
    /// Opt into reuse between explicit observation boundaries. Start a fresh
    /// runner when changing a circuit. Recording or entities select normal ticks.
    pub fn transitions(&mut self) -> TransitionRunner<'_> {
        self.flush_and_drop_compiled();
        let cells = self.world.raw_states().len();
        // At most 16 MiB of block states plus scheduler/other checkpoint data.
        let capacity = (4_194_304 / cells.max(1)).min(512);
        TransitionRunner {
            sim: self,
            cache: Vec::new(),
            last: None,
            capacity,
            stats: Default::default(),
        }
    }
}

impl TransitionRunner<'_> {
    /// Read live state at the current observation boundary.
    pub fn simulation(&self) -> &Simulation {
        self.sim
    }
    /// Inspect reuse counters.
    pub fn stats(&self) -> TransitionStats {
        self.stats
    }
    /// Invalidate learned transitions before an edit or configuration change.
    pub fn simulation_mut(&mut self) -> &mut Simulation {
        self.cache.clear();
        self.last = None;
        self.capacity = (4_194_304 / self.sim.world.raw_states().len().max(1)).min(512);
        self.sim
    }
    fn eligible(&self) -> bool {
        let s = &self.sim;
        let e = &s.item_entities;
        self.capacity > 0
            && s.world.raw_states().len() <= 4_194_304 / self.capacity
            && s.tick > 0
            && s.tick < (1u64 << 62)
            && s.ticks.sequence() < (1u64 << 62)
            && s.fluids.sequence() < (1u64 << 62)
            && !s.in_tick
            && !s.behaviours.has_custom
            && s.commands.is_empty()
            && s.log.is_none()
            && s.ent_log.is_none()
            && s.inv_log.is_none()
            && s.upd_log.is_none()
            && s.timeline.is_none()
            && !crate::diagnostics::tracing()
            && s.random_tick_speed == 0
            && s.unknown_seen.is_empty()
            && s.updates.is_empty()
            && s.pending.is_empty()
            && s.bodies.is_empty()
            && s.minecarts.is_empty()
            && s.tnts.is_empty()
            && e.items.is_empty()
            && e.others.is_empty()
            && e.eggs.is_empty()
            && e.powder.is_empty()
            && e.pending_spawns.is_empty()
            && e.wire_orientation.is_none()
            && e.refusal.is_none()
    }
    fn execute(&mut self, input: Option<Pos>, ticks: u64) -> StopReason {
        if let Some(p) = input {
            self.sim.use_block(p);
        }
        self.sim.run(ticks)
    }
    /// Optionally interact once, then advance exactly `ticks` game ticks.
    /// Use one-tick calls to observe each intermediate piston position.
    pub fn advance(&mut self, input: Option<Pos>, ticks: u64) -> StopReason {
        let previous = self.last.take();
        if !self.eligible()
            || ticks > 1_000_000
            || (input.is_none()
                && ticks <= 4
                && self.sim.is_quiescent()
                && self.sim.tickers.is_empty())
        {
            self.stats.bypasses += 1;
            return self.execute(input, ticks);
        }
        let predicted = previous.and_then(|i| self.cache[i].next);
        for i in predicted.into_iter().chain(
            (0..self.cache.len())
                .rev()
                .filter(|&i| Some(i) != predicted),
        ) {
            let entry = &self.cache[i];
            if entry.input != input || entry.ticks != ticks {
                continue;
            }
            let Some(offset) = Offset::between(&entry.before, self.sim) else {
                continue;
            };
            if !offset.matches(entry, self.sim) {
                continue;
            }
            offset.install(entry, self.sim);
            if let Some(prev) = previous {
                self.cache[prev].next = Some(i);
            }
            self.last = Some(i);
            self.stats.hits += 1;
            self.stats.reused_ticks += ticks;
            return StopReason::Completed;
        }
        self.stats.misses += 1;
        let current = self.sim.checkpoint();
        if let Some(rng) = self.sim.item_entities.rng.as_mut() {
            rng.forced_draws = Some(0);
        }
        let result = self.execute(input, ticks);
        let forced_draws = self
            .sim
            .item_entities
            .rng
            .as_mut()
            .and_then(|r| r.forced_draws.take());
        if result == StopReason::Completed
            && self.eligible()
            && current.item_entities.next_id == self.sim.item_entities.next_id
        {
            if self.cache.len() >= self.capacity {
                self.cache.clear();
            } else if let Some(prev) = previous {
                self.cache[prev].next = Some(self.cache.len());
            }
            self.last = Some(self.cache.len());
            self.cache.push(Transition {
                input,
                ticks,
                before: current,
                after: self.sim.checkpoint(),
                forced_draws,
                next: None,
            });
        }
        result
    }
}
