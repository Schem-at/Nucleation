//! Chicken riders and eggs thrown into an adjacent target.
//!
//! Mechanical random draws use the simulation's `JavaRandom`. An egg setup
//! opts into seed zero by default because a mean trajectory or an assumed
//! hatch rate would give the wrong entity count and target power.

use super::Simulation;
use crate::entity::{BodyPhysics, CollisionWorld, EntityInstance, ItemEntities, ThrownEgg};
use crate::pos::{Dir, Pos};
use crate::rng::JavaRandom;
use crate::schedule::TickPriority;

impl ItemEntities {
    pub(crate) fn egg_rng(&mut self) -> &mut JavaRandom {
        self.rng.get_or_insert_with(|| JavaRandom::new(0))
    }

    pub(crate) fn launch_egg(&mut self, dispenser: Pos, facing: Dir) {
        let (dx, _, dz) = facing.delta();
        let modern = self.data_version.is_some_and(|v| v >= 4058);
        // AbstractProjectileDispenseBehavior aims slightly upwards. The
        // snapshot's ProjectileItem changes the launch position instead.
        let pos = [
            f64::from(dispenser.x) + 0.5 + f64::from(dx) * 0.7,
            f64::from(dispenser.y) + 0.5 + if modern { 0.1 } else { 0.0 },
            f64::from(dispenser.z) + 0.5 + f64::from(dz) * 0.7,
        ];
        let dy = if modern { 0.0 } else { f64::from(0.1_f32) };
        let length = (1.0 + dy * dy).sqrt();
        let rng = self.egg_rng();
        let vel = [f64::from(dx), dy, f64::from(dz)]
            .map(|step| (step / length + rng.triangle(0.0, 0.0172275 * 6.0)) * f64::from(1.1_f32));
        self.next_id += 1;
        self.eggs.push(ThrownEgg {
            pos,
            vel,
            target: dispenser.offset(facing),
            axis: usize::from(facing.axis()),
        });
    }
}

impl ThrownEgg {
    fn signal(&self) -> u8 {
        // VoxelShape.clip starts *inside* the full target. The hit point
        // is 0.001 along the ray. TargetBlock takes the larger deviation
        // from centre on the two axes of the face, even at negative coords.
        let mut distance = 0.0_f64;
        for axis in 0..3 {
            if axis != self.axis {
                let c = self.pos[axis] + self.vel[axis] * 0.001;
                distance = distance.max((c - c.floor() - 0.5).abs());
            }
        }
        ((15.0 * (1.0 - 2.0 * distance)).ceil() as u8).max(1)
    }
}

impl Simulation {
    /// An adult chicken confined in a covered cauldron or hopper basin (1.21+),
    /// including crammed clusters of up to 24 co-occupants.
    pub(super) fn spawn_confined_hen(
        &mut self,
        body: &crate::structure::SpawnedBody,
    ) -> Result<u32, String> {
        let error = || {
            format!("free-standing chicken at {:?} requires a covered cauldron or hopper on 1.21+ and saved laying state", body.pos)
        };
        let egg_lay_time = body.egg_lay_time.ok_or_else(error)?;
        let cell_count = self
            .bodies
            .iter()
            .filter(|e| {
                matches!(e.physics, BodyPhysics::Hen { pos, .. }
                    if pos.map(f64::floor) == body.pos.map(f64::floor))
            })
            .count();
        if !self.data_version.is_some_and(|v| v >= 3953)
            || body.motion[1] >= 0.0
            || body.leashed
            || !body.passengers.is_empty()
            || !self.covered_basin(body.pos)
            || cell_count >= 24
        {
            return Err(error());
        }
        self.item_entities.egg_rng();
        let id = self.item_entities.next_id;
        self.item_entities.next_id += 1;
        self.bodies.push(EntityInstance {
            id,
            kind: body.kind.clone(),
            physics: BodyPhysics::Hen {
                pos: body.pos,
                egg_lay_time,
            },
            leashed: false,
        });
        self.refresh_bodies();
        Ok(id)
    }

    pub(super) fn covered_basin(&self, pos: [f64; 3]) -> bool {
        let [x, y, z] = pos.map(|v| v.floor() as i32);
        let cell = Pos::new(x, y, z);
        let frac_y = pos[1] - f64::from(y);
        let blk = self
            .registry
            .descriptor(self.world.get(cell))
            .map(|d| d.split('[').next().unwrap_or(d));
        let in_basin = match blk {
            Some("minecraft:cauldron") => (0.24..1.0).contains(&frac_y),
            Some("minecraft:hopper") => (0.68..1.0).contains(&frac_y),
            _ => false,
        };
        let above_state = self.world.get(cell.offset(Dir::Up));
        let above_non_air = self
            .registry
            .descriptor(above_state)
            .is_some_and(|d| {
                let name = d.split('[').next().unwrap_or(d);
                !matches!(name, "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")
            });
        in_basin
            && [0, 2]
                .into_iter()
                .all(|axis| (pos[axis] - pos[axis].floor() - 0.5).abs() <= 0.375)
            && above_non_air
    }

    /// Fast path when all entities and blocks are at a verified fixed point:
    /// no eggs are in flight and all basins are unchanged, so only chicken/hen
    /// `egg_lay_time` timers need to count down. Returns `true` if any egg spawned.
    pub(super) fn tick_eggs_lay_only(&mut self) -> bool {
        let mut laid = false;
        for index in 0..self.bodies.len() {
            let timer = match &mut self.bodies[index].physics {
                BodyPhysics::Rider {
                    egg_lay_time: Some(timer),
                    ..
                }
                | BodyPhysics::Hen {
                    egg_lay_time: timer,
                    ..
                } => timer,
                _ => continue,
            };
            *timer = timer.wrapping_sub(1);
            if *timer > 0 {
                continue;
            }
            let rng = self.item_entities.egg_rng();
            let vel = [
                rng.next_double() * 0.2 - 0.1,
                0.2,
                rng.next_double() * 0.2 - 0.1,
            ];
            *timer = 6000 + rng.next_int(6000);
            if let Some(pos) = self.body_position(&self.bodies[index]) {
                self.item_entities
                    .spawn(("minecraft:egg".into(), 1), pos, vel, 10);
                laid = true;
            }
        }
        laid
    }

    pub(super) fn tick_eggs(&mut self) {
        // Chicken.aiStep runs during the vehicle's passenger tick. A laid
        // item does not get its own movement tick until the next game tick.
        for index in 0..self.bodies.len() {
            if let BodyPhysics::Hen { pos, .. } = self.bodies[index].physics {
                if !self.covered_basin(pos) {
                    self.item_entities.refusal = Some(format!(
                        "chicken at {pos:?} needs movement AI after its covered cauldron changed"
                    ));
                    return;
                }
            }
            let timer = match &mut self.bodies[index].physics {
                BodyPhysics::Rider {
                    egg_lay_time: Some(timer),
                    ..
                }
                | BodyPhysics::Hen {
                    egg_lay_time: timer,
                    ..
                } => timer,
                _ => continue,
            };
            *timer = timer.wrapping_sub(1);
            if *timer > 0 {
                continue;
            }
            let rng = self.item_entities.egg_rng();
            let vel = [
                rng.next_double() * 0.2 - 0.1,
                0.2,
                rng.next_double() * 0.2 - 0.1,
            ];
            *timer = 6000 + rng.next_int(6000);
            if let Some(pos) = self.body_position(&self.bodies[index]) {
                self.item_entities
                    .spawn(("minecraft:egg".into(), 1), pos, vel, 10);
            }
        }
        // A dispenser fired in scheduled ticks. Its new projectile ticks
        // after existing entities, then the chicks join the *next* tick.
        for egg in std::mem::take(&mut self.item_entities.eggs) {
            let block = self
                .registry
                .descriptor(self.world.get(egg.target))
                .unwrap_or_default();
            if block.split('[').next() != Some("minecraft:target") {
                self.item_entities.refusal = Some(format!(
                    "egg target at {:?} replaced by {block} before impact",
                    egg.target
                ));
                return;
            }
            if !self.ticks.is_pending(egg.target) {
                let Some(state) = self
                    .registry
                    .get(&format!("minecraft:target[power={}]", egg.signal()))
                else {
                    self.item_entities.refusal = Some(format!(
                        "missing companion states for egg target at {:?}",
                        egg.target
                    ));
                    return;
                };
                let mut ctx = self.ctx();
                ctx.set(egg.target, state);
                ctx.schedule(egg.target, 8, TickPriority::Normal);
                self.propagate();
            }
            let rng = self.item_entities.egg_rng();
            if rng.next_int(8) != 0 {
                continue;
            }
            let count = if rng.next_int(32) == 0 { 4 } else { 1 };
            // In 24w33a+ ThrownEgg additionally checks whether the chick
            // can fit before adding it. Inside this full cube it never can.
            if self.data_version.is_some_and(|v| v >= 4058) {
                continue;
            }
            for _ in 0..count {
                let id = self.item_entities.next_id;
                self.item_entities.next_id += 1;
                self.bodies.push(EntityInstance {
                    id,
                    kind: "minecraft:chicken".into(),
                    physics: BodyPhysics::Chick {
                        pos: egg.pos,
                        vel: [0.0; 3],
                        hp: 4,
                        hurt_time: 0,
                        death_time: 0,
                    },
                    leashed: false,
                });
            }
        }
    }

    /// `MinecartHopper.suckInItems`:
    /// 1. When `try_above` is true (no container block/cart above), checks
    ///    `HopperBlockEntity.getItemsAtAndAbove` with `SUCK_AABB` translated
    ///    to `(x - 0.5, y, z - 0.5)` — pulling cleanly through full blocks,
    ///    slabs, and soul sand because `MinecartHopper.isGridAligned()` is false.
    /// 2. Falls back to `getBoundingBox().inflate(0.25, 0.0, 0.25)` for any
    ///    dropped `ItemEntity`. Player pickup delay is immaterial.
    pub(super) fn suck_cart_items(&mut self, cart: usize, try_above: bool) {
        if self.item_entities.items.is_empty() {
            return;
        }
        let pos = self.minecarts[cart].pos;
        if try_above {
            let suck_min = [pos[0] - 0.5, pos[1] + 0.6875, pos[2] - 0.5];
            let suck_max = [pos[0] + 0.5, pos[1] + 2.0, pos[2] + 0.5];
            if self.try_suck_cart_items_in_box(cart, suck_min, suck_max) {
                return;
            }
        }
        let (min, max) = crate::minecart::cart_aabb(pos);
        let fallback_min = [min[0] - 0.25, min[1], min[2] - 0.25];
        let fallback_max = [max[0] + 0.25, max[1], max[2] + 0.25];
        self.try_suck_cart_items_in_box(cart, fallback_min, fallback_max);
    }

    fn try_suck_cart_items_in_box(
        &mut self,
        cart: usize,
        box_min: [f64; 3],
        box_max: [f64; 3],
    ) -> bool {
        let count_items = self.item_entities.items.len();
        for index in 0..count_items {
            let (id, orig_count) = {
                let item = &self.item_entities.items[index];
                if item.removed {
                    continue;
                }
                let (lo, hi) = crate::entity::item_aabb(item.pos);
                let hit = lo[0] < box_max[0]
                    && hi[0] > box_min[0]
                    && lo[1] < box_max[1]
                    && hi[1] > box_min[1]
                    && lo[2] < box_max[2]
                    && hi[2] > box_min[2];
                if !hit {
                    continue;
                }
                item.item.clone()
            };
            let mut left = orig_count;
            let mut landed_slot = None;
            let mut ctx = self.ctx();
            for slot in 0..5 {
                let count = match ctx.cart_slot(cart, slot) {
                    None => 0,
                    Some((existing, n)) if existing == id => n,
                    _ => continue,
                };
                let inserted = left.min(crate::vanilla::max_stack(&id).saturating_sub(count));
                if inserted > 0 {
                    ctx.set_cart_slot(cart, slot, Some((id.clone(), count + inserted)));
                    landed_slot = Some(slot);
                    left -= inserted;
                    if left == 0 {
                        break;
                    }
                }
            }
            if left == 0 {
                let entity_id = ctx.item_entities.items[index].id;
                ctx.item_entities.items[index].removed = true;
                if let Some(carried) = ctx.item_entities.contents.remove(&entity_id) {
                    if let Some(slot) = landed_slot {
                        ctx.set_cart_slot_contents(cart, slot, Some(carried));
                    }
                }
                drop(ctx);
                self.propagate();
                return true;
            } else if left < orig_count {
                ctx.item_entities.items[index].item.1 = left;
                drop(ctx);
                self.propagate();
                return true;
            }
        }
        false
    }
}

/// Confined hatchlings fall even inside a solid block. Suffocation hits
/// every ten ticks and the death animation still participates in gravity
/// and piston displacement for twenty ticks.
pub(super) fn tick_chick(
    body: &mut EntityInstance,
    world: &dyn CollisionWorld,
    supports: &[crate::piston::ShapeBox],
    allow_ambient_chicks: bool,
    inside_target: impl Fn(Pos) -> bool,
) -> Result<(), String> {
    let BodyPhysics::Chick {
        pos,
        vel,
        hp,
        hurt_time,
        death_time,
    } = &mut body.physics
    else {
        return Ok(());
    };
    *hurt_time = hurt_time.saturating_sub(1);
    let eye = Pos::new(
        pos[0].floor() as i32,
        (pos[1] + f64::from(0.35_f32 * 0.85)).floor() as i32,
        pos[2].floor() as i32,
    );
    if *hp > 0 && !inside_target(eye) {
        if allow_ambient_chicks {
            *hp = 0;
            *death_time = 20;
            return Ok(());
        }
        return Err(format!(
            "hatched chicken at {pos:?} escaped the target and needs free movement AI"
        ));
    }
    if *hp > 0 && *hurt_time == 0 {
        *hp -= 1;
        *hurt_time = 10;
    }
    if *hp == 0 {
        *death_time += 1;
    }
    let (min, max) = crate::entity::box_at((f64::from(0.2_f32), f64::from(0.35_f32)), *pos);
    let (delta, hit) = crate::entity::collide_move_among(world, min, max, *vel, supports);
    let grounded = hit[1] && vel[1] < 0.0;
    for axis in 0..3 {
        pos[axis] += delta[axis];
        if hit[axis] {
            vel[axis] = 0.0;
        }
    }
    vel[1] = (vel[1] - 0.08) * f64::from(0.98_f32);
    if !grounded && vel[1] < 0.0 {
        vel[1] *= 0.6;
    }
    Ok(())
}
