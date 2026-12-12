//! Vertical, dry concrete powder. A scheduled block tick turns a block
//! into an entity. Its first movement is in the same server tick, and
//! entities landing later in the column see earlier landings immediately.

use super::{SimCollision, Simulation};
use crate::behaviour::{BlockBehaviour, TickCtx};
use crate::pos::{Dir, Pos, UPDATE_ORDER};
use crate::schedule::TickPriority;
use crate::state::StateId;

pub(crate) struct ConcretePowder;

impl BlockBehaviour for ConcretePowder {
    fn name(&self) -> &'static str {
        "concrete_powder"
    }

    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        // FallingBlock.updateShape schedules even while supported. A lower
        // block's earlier tick in the same batch can remove that support.
        self.on_state_changed(ctx, pos);
    }

    fn on_placed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        self.on_state_changed(ctx, pos);
    }

    fn on_state_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if matches!(ctx.item_entities.data_version, Some(3953 | 4433..=4440)) {
            ctx.schedule(pos, 2, TickPriority::Normal);
        }
    }

    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let below = pos.offset(Dir::Down);
        let wet = UPDATE_ORDER.iter().any(|&dir| {
            ctx.states
                .descriptor(ctx.get(pos.offset(dir)))
                .is_some_and(|s| {
                    matches!(crate::state::block_name(s), "minecraft:water" | "minecraft:bubble_column")
                        || crate::state::prop(s, "waterlogged") == Some("true")
                })
        });
        if wet {
            ctx.item_entities
                .refusal
                .get_or_insert_with(|| format!("concrete powder at {pos:?} contacts water"));
            return;
        }
        if ctx.get(below) != StateId::AIR {
            return;
        }
        let state = ctx.get(pos);
        ctx.set(pos, StateId::AIR);
        let id = ctx.item_entities.next_id;
        ctx.item_entities.next_id += 1;
        ctx.item_entities.powder.push(FallingPowder {
            id,
            state,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y),
                f64::from(pos.z) + 0.5,
            ],
            vy: 0.0,
            age: 0,
        });
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FallingPowder {
    pub id: u32,
    pub pos: [f64; 3],
    pub vy: f64,
    state: StateId,
    age: u16,
}

impl FallingPowder {
    pub fn bounds(&self) -> crate::piston::ShapeBox {
        let size = f64::from(0.98f32);
        crate::entity::box_at((size, size), self.pos)
    }
}

impl Simulation {
    pub(super) fn tick_powder(&mut self) {
        if self.item_entities.powder.is_empty() {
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
        let mut falling = std::mem::take(&mut self.item_entities.powder);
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
                bubble_kinds: &self.bubble_kinds,
                rails: &self.rails,
                conductors: &self.conductors,
            };
            entity.age += 1;
            entity.vy -= 0.04;
            let (min, max) = entity.bounds();
            let (delta, hit) = crate::entity::collide_move_among(
                &collision,
                min,
                max,
                [0.0, entity.vy, 0.0],
                &supports,
            );
            let origin = self.physics_origin[1];
            entity.pos[1] = (entity.pos[1] + origin + delta[1]) - origin;
            entity.vy *= 0.98;
            let [x, y, z] = entity.pos.map(|v| v.floor() as i32);
            let pos = Pos::new(x, y, z);
            if !self.world.contains(pos) || entity.age > 600 || self.world.get(pos) != StateId::AIR
            {
                self.item_entities.refusal.get_or_insert_with(|| {
                    let state = self
                        .registry
                        .descriptor(self.world.get(pos))
                        .unwrap_or("unknown");
                    format!("falling concrete powder left the dry air column at {pos:?} ({state})")
                });
                return true;
            }
            if !hit[1] {
                return true;
            }
            let support = self.world.get(pos.offset(Dir::Down));
            if entity.pos[1] != f64::from(y) || support == StateId::AIR {
                self.item_entities.refusal.get_or_insert_with(|| {
                    format!("falling concrete powder has partial or moving support at {pos:?}")
                });
                return true;
            }
            self.ctx().set(pos, entity.state);
            self.propagate();
            false
        });
        self.item_entities.powder = falling;
    }
}
