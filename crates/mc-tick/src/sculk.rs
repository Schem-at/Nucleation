//! Vibrations and the sculk sensors that hear them.
//!
//! Heard here is what blocks do (levers, buttons, plates, doors, gates,
//! pistons, note blocks, tripwire hooks, composters, jukeboxes, dispensers and
//! explosions), the landing of a falling block, item or arrow, and an arrow
//! being shot. The steps of entities make no vibration in this engine.

use crate::behaviour::{BlockBehaviour, TickCtx};
use crate::components::PowerSource;
use crate::pos::{Dir, Pos, ALL_DIRS};
use crate::schedule::TickPriority;
use crate::state::StateId;
use crate::vanilla::VanillaRules;
use crate::world::{Working, World};
use std::sync::Arc;

/// `VibrationSystem.VIBRATION_FREQUENCY_FOR_EVENT`, for the events made here.
pub(crate) const LANDS: u8 = 2;
pub(crate) const SHOOTS: u8 = 3;
pub(crate) const CLOSES: u8 = 9;
pub(crate) const OPENS: u8 = 10;
pub(crate) const CHANGES: u8 = 11;
pub(crate) const DESTROYED: u8 = 12;
pub(crate) const FLUID_TAKEN: u8 = 12;
pub(crate) const PLACED: u8 = 13;
pub(crate) const SPAWNED: u8 = 14;
pub(crate) const EXPLODES: u8 = 15;

/// Ticks a sensor stays deaf after it was active.
const COOLDOWN_TICKS: u64 = 10;

/// A vibration a sensor has caught.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Vibration {
    /// Blocks from its source to the sensor, which it takes as many ticks to
    /// cross.
    distance: f32,
    /// The same between the two block positions, which sets the signal strength
    /// (`Listener.distanceBetweenInBlocks`).
    in_blocks: f32,
    frequency: u8,
}

/// What a sensor's block entity is busy with (`VibrationSystem.Data`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Listening {
    /// The best vibration of game tick `at`, picked up once that tick is over.
    Heard { vibration: Vibration, at: i64 },
    /// On its way, one block a tick.
    Travelling { vibration: Vibration, left: u32 },
    /// Arrived. A comparator reads the frequency while the sensor is active.
    Active { frequency: u8 },
}

/// Whether a block or item is tagged `dampens_vibrations`: wool and its carpets.
pub(crate) fn dampens(name: &str) -> bool {
    name.ends_with("_wool") || name.ends_with("_carpet") && !name.ends_with("moss_carpet")
}

/// The middle of a block, where its vibrations come from.
pub(crate) fn middle(pos: Pos) -> [f64; 3] {
    [pos.x, pos.y, pos.z].map(|c| f64::from(c) + 0.5)
}

fn block_at(point: [f64; 3]) -> Pos {
    let [x, y, z] = point.map(|c| c.floor() as i32);
    Pos::new(x, y, z)
}

impl TickCtx<'_> {
    /// `Level.gameEvent`: let every sensor hear what happened at `pos`.
    #[inline]
    pub(crate) fn vibrate(&mut self, pos: Pos, frequency: u8) {
        if self.behaviours.is_some_and(|table| table.any_listeners) {
            self.vibrate_from(middle(pos), frequency);
        }
    }

    pub(crate) fn vibrate_from(&mut self, origin: [f64; 3], frequency: u8) {
        let Some(table) = self.behaviours.filter(|table| table.any_listeners) else {
            return;
        };
        for pos in self.tickers.clone() {
            if let Some(listener) = table.get(self.world.get(pos)) {
                listener.on_vibration(self, pos, origin, frequency);
            }
        }
    }
}

/// A sculk sensor, plain or calibrated.
pub(crate) struct Sensor {
    pub(crate) phase: Phase,
    /// Where a calibrated sensor faces; it is tuned from behind.
    pub(crate) calibrated: Option<Dir>,
    /// This sensor inactive, cooling down, and active at every power.
    pub(crate) inactive: StateId,
    pub(crate) cooldown: StateId,
    pub(crate) active: [StateId; 16],
    pub(crate) rules: Arc<VanillaRules>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Inactive,
    Active,
    Cooldown,
}

impl Sensor {
    fn radius(&self) -> i32 {
        if self.calibrated.is_some() { 16 } else { 8 }
    }

    /// `VibrationUser.canReceiveVibration`, bar the phase.
    fn tuned_to(&self, ctx: &TickCtx<'_>, pos: Pos, frequency: u8) -> bool {
        let Some(facing) = self.calibrated else {
            return true;
        };
        let behind = pos.offset(facing.opposite());
        let wanted = self.rules.signal_strength(ctx.world, ctx.comparator_out, behind, facing);
        wanted == 0 || wanted == frequency
    }

    /// `SculkSensorBlock.updateNeighbours`, after the write itself.
    fn write(&self, ctx: &mut TickCtx<'_>, pos: Pos, state: StateId, delay: u64) {
        ctx.set(pos, state);
        ctx.poke_container_output(pos);
        ctx.schedule(pos, delay, TickPriority::Normal);
        self.update_neighbours(ctx, pos);
    }

    fn update_neighbours(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        ctx.update_neighbors_at(pos);
        ctx.update_neighbors_at(pos.offset(Dir::Down));
    }

    fn receive(&self, ctx: &mut TickCtx<'_>, pos: Pos, vibration: Vibration) {
        let Vibration { in_blocks, frequency, .. } = vibration;
        if self.phase != Phase::Inactive {
            ctx.world.working.remove(&pos);
            return;
        }
        ctx.world.working.insert(pos, Working::Sculk(Listening::Active { frequency }));
        // `getRedstoneStrengthForDistance`.
        let lost = (15.0 / f64::from(self.radius()) * f64::from(in_blocks)).floor() as i32;
        let power = (15 - lost).max(1) as usize;
        let delay = if self.calibrated.is_some() { 10 } else { 30 };
        self.write(ctx, pos, self.active[power], delay);
        // Amethyst beside a sensor passes on what it heard.
        for dir in ALL_DIRS {
            let beside = pos.offset(dir);
            if self.rules.resonates(ctx.world.get(beside)) {
                ctx.vibrate(beside, frequency);
            }
        }
    }
}

impl BlockBehaviour for Sensor {
    fn hears_vibrations(&self) -> bool {
        true
    }

    fn on_vibration(&self, ctx: &mut TickCtx<'_>, pos: Pos, origin: [f64; 3], frequency: u8) {
        if self.phase != Phase::Inactive {
            return;
        }
        // Between ticks the game time still reads the last one.
        let now = ctx.tick as i64 - i64::from(ctx.boundary);
        let best = match ctx.world.working.get(&pos) {
            Some(Working::Sculk(Listening::Heard { vibration, at })) if *at == now => {
                Some(*vibration)
            }
            Some(_) => return,
            None => None,
        };
        let source = block_at(origin);
        let apart = [source.x - pos.x, source.y - pos.y, source.z - pos.z];
        let apart_sqr = apart.iter().map(|d| d * d).sum::<i32>();
        if apart_sqr > self.radius() * self.radius()
            || (source == pos && frequency == DESTROYED)
            || !self.tuned_to(ctx, pos, frequency)
            || muffled(&self.rules, ctx.world, middle(source), middle(pos))
        {
            return;
        }
        let to = middle(pos);
        let distance = (0..3).map(|i| (origin[i] - to[i]).powi(2)).sum::<f64>().sqrt() as f32;
        // `VibrationSelector`: the nearest wins, then the highest frequency.
        let better = best.is_none_or(|best| {
            distance < best.distance || (distance == best.distance && frequency > best.frequency)
        });
        if better {
            let in_blocks = f64::from(apart_sqr).sqrt() as f32;
            let vibration = Vibration { distance, in_blocks, frequency };
            ctx.world.working.insert(pos, Working::Sculk(Listening::Heard { vibration, at: now }));
        }
    }

    /// `VibrationSystem.Ticker.tick`.
    fn on_block_entity_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let (vibration, left) = match ctx.world.working.get(&pos) {
            Some(Working::Sculk(Listening::Heard { vibration, at })) if *at < ctx.tick as i64 => {
                (*vibration, vibration.distance.floor() as u32)
            }
            Some(Working::Sculk(Listening::Travelling { vibration, left })) => (*vibration, *left),
            _ => return,
        };
        let left = left.saturating_sub(1);
        if left == 0 {
            self.receive(ctx, pos, vibration);
        } else {
            let travelling = Listening::Travelling { vibration, left };
            ctx.world.working.insert(pos, Working::Sculk(travelling));
        }
    }

    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        match self.phase {
            Phase::Active => {
                ctx.world.working.remove(&pos);
                self.write(ctx, pos, self.cooldown, COOLDOWN_TICKS);
            }
            Phase::Cooldown => ctx.set(pos, self.inactive),
            Phase::Inactive => {}
        }
    }

    fn on_removed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        ctx.world.working.remove(&pos);
        if self.phase == Phase::Active {
            self.update_neighbours(ctx, pos);
        }
    }

    fn ticks_as_block_entity(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "sculk_sensor"
    }
}

/// `VibrationSystem.Listener.isOccluded`: wool lies on all six lines from just
/// beside the source's middle to the sensor.
fn muffled(rules: &VanillaRules, world: &World, from: [f64; 3], to: [f64; 3]) -> bool {
    ALL_DIRS.iter().all(|dir| {
        const NUDGE: f64 = 9.999999747378752e-6;
        let (dx, dy, dz) = dir.delta();
        let nudged = [
            from[0] + NUDGE * f64::from(dx),
            from[1] + NUDGE * f64::from(dy),
            from[2] + NUDGE * f64::from(dz),
        ];
        wool_between(rules, world, nudged, to)
    })
}

/// `BlockGetter.traverseBlocks`, stopping at the first wool.
fn wool_between(rules: &VanillaRules, world: &World, from: [f64; 3], to: [f64; 3]) -> bool {
    let lerp = |t: f64, a: f64, b: f64| a + t * (b - a);
    let end: [f64; 3] = std::array::from_fn(|i| lerp(-1.0e-7, to[i], from[i]));
    let start: [f64; 3] = std::array::from_fn(|i| lerp(-1.0e-7, from[i], to[i]));
    let mut cell = start.map(|c| c.floor() as i32);
    let wool = |cell: [i32; 3]| rules.muffles(world.get(Pos::new(cell[0], cell[1], cell[2])));
    if wool(cell) {
        return true;
    }
    let mut sign = [0i32; 3];
    let mut step = [f64::MAX; 3];
    let mut next = [f64::MAX; 3];
    for i in 0..3 {
        let along = end[i] - start[i];
        if along == 0.0 {
            continue;
        }
        sign[i] = if along > 0.0 { 1 } else { -1 };
        step[i] = f64::from(sign[i]) / along;
        let into = start[i] - start[i].floor();
        next[i] = step[i] * if along > 0.0 { 1.0 - into } else { into };
    }
    while next.iter().any(|&t| t <= 1.0) {
        let axis = if next[0] < next[1] {
            if next[0] < next[2] { 0 } else { 2 }
        } else if next[1] < next[2] {
            1
        } else {
            2
        };
        cell[axis] += sign[axis];
        next[axis] += step[axis];
        if wool(cell) {
            return true;
        }
    }
    false
}
