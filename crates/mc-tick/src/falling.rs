//! Falling blocks: sand, gravel, concrete powder and scaffolding.
//!
//! A scheduled block tick turns a block into an entity. Its first movement is
//! in the same server tick, and entities landing later in the column see
//! earlier landings immediately.

use super::{SimCollision, Simulation};
use crate::behaviour::{BlockBehaviour, TickCtx};
use crate::pos::{Dir, Pos};
use crate::schedule::TickPriority;
use crate::state::StateId;
use crate::vanilla::VanillaRules;
use crate::World;
use std::sync::Arc;

/// `FallingBlock.getDelayAfterPlace`.
const FALL_DELAY: u64 = 2;

/// Sand, gravel or concrete powder.
pub(crate) struct Loose {
    /// What water turns the block into, for concrete powder.
    pub sets_as: Option<StateId>,
    pub rules: Arc<VanillaRules>,
}

impl Loose {
    /// `ConcretePowderBlock.touchesLiquid`. Water below never counts.
    fn touches_water(&self, ctx: &TickCtx<'_>, pos: Pos) -> bool {
        ctx.states.has_any_wet()
            && [Dir::Up, Dir::North, Dir::South, Dir::West, Dir::East]
                .into_iter()
                .any(|dir| {
                    let state = ctx.get(pos.offset(dir));
                    ctx.states.is_wet(state) && !self.rules.sturdy_face(state, dir.opposite())
                })
    }
}

impl BlockBehaviour for Loose {
    fn name(&self) -> &'static str {
        "falling_block"
    }

    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        if let Some(solid) = self.sets_as.filter(|_| self.touches_water(ctx, pos)) {
            ctx.set_shape_only(pos, solid);
            return;
        }
        // Scheduled even while supported. A lower block's earlier tick in the
        // same batch can remove that support.
        ctx.schedule(pos, FALL_DELAY, TickPriority::Normal);
    }

    fn on_placed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        ctx.schedule(pos, FALL_DELAY, TickPriority::Normal);
    }

    fn on_state_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        ctx.schedule(pos, FALL_DELAY, TickPriority::Normal);
    }

    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if can_fall(ctx.world, ctx.states, pos) {
            fall(ctx, pos, ctx.get(pos), StateId::AIR);
        }
    }

    fn on_landed(&self, ctx: &mut TickCtx<'_>, pos: Pos, replaced: StateId) {
        if let Some(solid) = self.sets_as {
            if ctx.states.is_wet(replaced) || self.touches_water(ctx, pos) {
                ctx.set(pos, solid);
            }
        }
    }
}

/// `FallingBlock.isFree` below `pos`, with something further down to land on.
///
/// A column with nothing in it down to the edge of the world is taken to rest
/// on ground the build does not include: falling out of the world would take
/// the sand floor of every schematic with it.
fn can_fall(world: &World, states: &crate::StateRegistry, pos: Pos) -> bool {
    states.is_replaceable(world.get(pos.offset(Dir::Down))) && has_ground(world, states, pos)
}

pub(crate) fn has_ground(world: &World, states: &crate::StateRegistry, pos: Pos) -> bool {
    (world.bounds().min.y..pos.y).any(|y| !states.is_replaceable(world.get(Pos::new(pos.x, y, pos.z))))
}

/// `FallingBlockEntity.fall`: `state` leaves `pos` as an entity, and `behind`
/// (air, or the water it held) stays.
pub(crate) fn fall(ctx: &mut TickCtx<'_>, pos: Pos, state: StateId, behind: StateId) {
    ctx.set(pos, behind);
    let id = ctx.item_entities.next_id;
    ctx.item_entities.next_id += 1;
    ctx.item_entities.falling.push(FallingBlock {
        id,
        state,
        pos: [
            f64::from(pos.x) + 0.5,
            f64::from(pos.y),
            f64::from(pos.z) + 0.5,
        ],
        vel: [0.0; 3],
        age: 0,
        stuck: None,
    });
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FallingBlock {
    pub id: u32,
    pub pos: [f64; 3],
    pub vel: [f64; 3],
    state: StateId,
    age: u16,
    stuck: Option<[f64; 3]>,
}

impl FallingBlock {
    pub fn bounds(&self) -> crate::piston::ShapeBox {
        let size = f64::from(0.98f32);
        crate::entity::box_at((size, size), self.pos)
    }
}

impl Simulation {
    /// Whether some block is about to change by itself: a furnace or crafter at
    /// work, or a loose block that is falling or has nothing under it.
    pub fn has_restless_block(&self) -> bool {
        !self.world.working.is_empty()
            || !self.item_entities.falling.is_empty()
            || self.world.iter_non_air().any(|(pos, state)| {
                self.behaviours.get(state).is_some_and(|b| b.name() == "falling_block")
                    && can_fall(&self.world, &self.registry, pos)
            })
    }

    pub(super) fn tick_falling(&mut self) {
        if self.item_entities.falling.is_empty() {
            return;
        }
        let mut supports = self.blocks_in_flight_to_ordinary_motion();
        for body in &self.bodies {
            if crate::entity::hard_collides(&body.kind) {
                if let Some(bounds) = self.body_position(body).and_then(|p| body.bounds(p)) {
                    supports.push(bounds);
                }
            }
        }
        let mut falling = std::mem::take(&mut self.item_entities.falling);
        falling.retain_mut(|entity| {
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
            entity.age += 1;
            entity.vel[1] -= 0.04;
            let fell_from = entity.pos[1];
            let movement = match entity.stuck.take() {
                Some(multiplier) => {
                    let scaled = [
                        entity.vel[0] * multiplier[0],
                        entity.vel[1] * multiplier[1],
                        entity.vel[2] * multiplier[2],
                    ];
                    entity.vel = [0.0; 3];
                    scaled
                }
                None => entity.vel,
            };
            let attempted_vy = movement[1];
            let (min, max) = entity.bounds();
            let (delta, hit) = crate::entity::collide_move_among(
                &collision,
                min,
                max,
                movement,
                &supports,
            );
            for axis in 0..3 {
                let origin = self.physics_origin[axis];
                entity.pos[axis] = (entity.pos[axis] + origin + delta[axis]) - origin;
                if hit[axis] {
                    entity.vel[axis] = 0.0;
                }
            }
            // `Entity.checkInsideBlocks` -> `WebBlock.entityInside`: re-arm
            // cobweb slow-down while overlapping any cobweb cell.
            {
                let (wmin, wmax) = entity.bounds();
                const EPSILON: f64 = 1.0e-7;
                'web: for x in
                    ((wmin[0] + EPSILON).floor() as i32)..=((wmax[0] - EPSILON).floor() as i32)
                {
                    for y in
                        ((wmin[1] + EPSILON).floor() as i32)..=((wmax[1] - EPSILON).floor() as i32)
                    {
                        for z in ((wmin[2] + EPSILON).floor() as i32)
                            ..=((wmax[2] - EPSILON).floor() as i32)
                        {
                            if crate::entity::CollisionWorld::is_web(
                                &collision,
                                Pos::new(x, y, z),
                            ) {
                                entity.stuck = Some(crate::entity::WEB_MULTIPLIER);
                                break 'web;
                            }
                        }
                    }
                }
            }
            let mut pos = {
                let [x, y, z] = entity.pos.map(|v| v.floor() as i32);
                Pos::new(x, y, z)
            };
            if !self.world.contains(pos) {
                self.item_entities.refusal.get_or_insert_with(|| {
                    format!("a falling block left the simulated world at {pos:?}")
                });
                return true;
            }
            let state = entity.state;
            let name = crate::state::block_name(self.registry.descriptor(state).unwrap_or_default());
            let is_powder = name.ends_with("_concrete_powder");
            let mut in_water = is_powder && self.registry.is_wet(self.world.get(pos));
            if is_powder && entity.vel[1] * entity.vel[1] > 1.0 {
                // Fast enough to pass a cell: vanilla clips against sources.
                let crossed = (pos.y..=fell_from.floor() as i32).rev().map(|y| Pos::new(pos.x, y, pos.z));
                if let Some(source) = crossed.into_iter().find(|&at| {
                    let state = self.world.get(at);
                    let level = self.registry.descriptor(state).and_then(|d| crate::state::prop(d, "level"));
                    self.registry.is_wet(state) && level.is_none_or(|level| level == "0")
                }) {
                    pos = source;
                    in_water = true;
                }
            }
            let item = name.to_string();
            let on_ground = hit[1] && attempted_vy < 0.0;
            if !on_ground && !in_water {
                for v in &mut entity.vel {
                    *v *= 0.98;
                }
                if entity.age > 600 {
                    self.drop_fallen(&item, entity.pos);
                    return false;
                }
                return true;
            }
            entity.vel[0] *= 0.7;
            entity.vel[1] *= -0.5;
            entity.vel[2] *= 0.7;
            let replaced = self.world.get(pos);
            let descriptor = self.registry.descriptor(replaced).unwrap_or_default();
            if crate::state::block_name(descriptor) == "minecraft:moving_piston" {
                for v in &mut entity.vel {
                    *v *= 0.98;
                }
                return true;
            }
            let deep_snow = crate::state::prop(descriptor, "layers").is_some_and(|layers| layers != "1");
            let below = self.world.get(pos.offset(Dir::Down));
            let keeps_falling = self.registry.is_replaceable(below) && !in_water;
            let mut fits = self.registry.is_replaceable(replaced) && !deep_snow && !keeps_falling;
            let mut ctx = self.ctx();
            let behaviour = ctx.behaviours.and_then(|table| table.get(state));
            fits = fits && behaviour.is_none_or(|b| b.can_land(&ctx, pos));
            if fits {
                ctx.set(pos, state);
                ctx.drain();
                if let Some(behaviour) = behaviour {
                    behaviour.on_landed(&mut ctx, pos, replaced);
                }
            }
            self.propagate();
            if !fits {
                self.drop_fallen(&item, entity.pos);
            }
            false
        });
        self.item_entities.falling = falling;
    }

    /// `Entity.spawnAtLocation` for a block that broke on landing.
    fn drop_fallen(&mut self, item: &str, at: [f64; 3]) {
        let velocity = match self.item_entities.rng.as_mut() {
            Some(rng) => [
                rng.next_double() * 0.2 - 0.1,
                0.2,
                rng.next_double() * 0.2 - 0.1,
            ],
            None => [0.0, 0.2, 0.0],
        };
        self.item_entities.spawn((item.to_string(), 1), at, velocity, 10);
    }
}
