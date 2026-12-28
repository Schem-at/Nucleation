use super::{eggs, CartObstacle, SimCollision, Simulation};
use crate::behaviour::{PendingMove, TickCtx};
use crate::pos::{Dir, Pos};
use crate::state::StateId;

/// Whether a saved body is the one nonzero-motion frozen pose we can identify
/// without pretending to have general boat physics.
///
/// `boat_fence.litematic` is a boat hanging almost vertically from a fence
/// knot. Vanilla saves its tether-rest correction as
/// `(roundoff, 0.011681267954871115, roundoff)` even though its authored pose is
/// the stable collision geometry the build needs. The leash tag proves this is
/// that bounded state rather than a free boat. The envelope is intentionally
/// one-sided and tight: no horizontal travel beyond floating-point dust, and
/// less than 1/64 block/tick upward. A falling, rowing or swinging boat still
/// refuses until real boat/leash physics exists.
fn supported_parked_boat(body: &crate::structure::SpawnedBody, motion: [f64; 3]) -> bool {
    const HORIZONTAL_DUST: f64 = 2.0 * f64::EPSILON;
    const MAX_TETHER_REST_RISE: f64 = 1.0 / 64.0;

    if body.kind == "minecraft:oak_boat" {
        return body.leashed
            && motion[0].abs() <= HORIZONTAL_DUST
            && (0.0..=MAX_TETHER_REST_RISE).contains(&motion[1])
            && motion[2].abs() <= HORIZONTAL_DUST;
    }

    // `Elevator Decorated.litematic` contains 24 vertical chains of eight pale
    // oak boats. Each carries one silverfish; seven boats in each chain are
    // leashed to the next boat and the root is not. Vanilla 26.2 measures the
    // silverfish seat at [0, 0.1875, 0]. The settled save's tether corrections
    // are horizontal only and bounded below 1/4096 block/tick; every free root
    // contains floating-point dust only. This identifies that authored rest
    // network without accepting a free rowing, falling or drifting boat.
    let silverfish_rider = matches!(
        body.passengers.as_slice(),
        [crate::structure::SpawnedEntity::Body(rider)]
            if rider.kind == "minecraft:silverfish"
    );
    let tether_residue = body.leashed
        && motion[0].abs() <= 1.0 / 4096.0
        && motion[1] == 0.0
        && motion[2].abs() <= 1.0 / 4096.0;
    let free_root_at_rest = !body.leashed
        && motion[0].abs() <= HORIZONTAL_DUST
        && motion[1].abs() <= HORIZONTAL_DUST
        && motion[2].abs() <= HORIZONTAL_DUST;

    body.kind == "minecraft:pale_oak_boat"
        && silverfish_rider
        && (tether_residue || free_root_at_rest)
}

/// An item entity that crossed outside `world.sim_bounds()` and should be
/// handed off back to the host server (or an adjacent region).
#[derive(Debug, Clone)]
pub struct ExitedItem {
    /// Namespaced item identifier (e.g. `minecraft:diamond`).
    pub item_id: String,
    /// Stack size (`1..=64`).
    pub count: u8,
    /// Region-local feet position `[x, y, z]`.
    pub pos: [f64; 3],
    /// Velocity `[vx, vy, vz]` in blocks per tick.
    pub vel: [f64; 3],
    /// Item age in ticks.
    pub age: u32,
    /// Remaining pickup delay in ticks.
    pub pickup_delay: u32,
    /// Nested container contents (for dropped shulker boxes).
    pub contents: Vec<crate::inventory::ItemStack>,
}

/// A minecart that crossed outside `world.sim_bounds()` and should be released
/// back to vanilla physics (or adopted by an adjacent region).
#[derive(Debug, Clone)]
pub struct ExitedMinecart {
    /// Native simulation entity id.
    pub id: u32,
    /// Namespaced minecart entity id (e.g. `minecraft:chest_minecart`).
    pub kind: String,
    /// Region-local feet position `[x, y, z]`.
    pub pos: [f64; 3],
    /// Velocity `[vx, vy, vz]` in blocks per tick.
    pub vel: [f64; 3],
    /// Polar yaw angle in degrees.
    pub yaw: f64,
    /// Container inventory stacks for chest/hopper minecarts.
    pub inventory: Vec<crate::inventory::ItemStack>,
}

/// An arrow projectile that flew outside `sim_bounds()` and should be handed
/// back to vanilla physics (or adopted by an adjacent region).
#[derive(Debug, Clone)]
pub struct ExitedArrow {
    /// Native simulation entity id.
    pub id: u32,
    /// Region-local position `[x, y, z]`.
    pub pos: [f64; 3],
    /// Velocity `[vx, vy, vz]` in blocks per tick.
    pub vel: [f64; 3],
    /// Optional 4-int shooter UUID.
    pub owner: Option<[i32; 4]>,
    /// Vanilla pickup flag (`0` = disallowed, `1` = allowed, `2` = creative only).
    pub pickup: u8,
    /// Base arrow damage.
    pub damage: f64,
}

impl Simulation {
    /// Immediately evict any live item, minecart, or airborne arrow that has
    /// crossed outside `self.world.sim_bounds()` into the pending exit queues.
    /// Called at the end of every single `Simulation::step()` so multi-tick
    /// batches in fast regions capture exact boundary exit positions/velocities
    /// on the exact crossing tick instead of overshooting into empty margin air.
    pub(super) fn evict_out_of_bounds_entities(&mut self) {
        let Some(bounds) = self.world.sim_bounds() else {
            return;
        };
        let min_x = f64::from(bounds.min.x);
        let max_x = f64::from(bounds.max.x + 1);
        let min_y = f64::from(bounds.min.y);
        let max_y = f64::from(bounds.max.y + 1);
        let min_z = f64::from(bounds.min.z);
        let max_z = f64::from(bounds.max.z + 1);

        let is_outside = |pos: [f64; 3]| -> bool {
            pos[0] < min_x
                || pos[0] >= max_x
                || pos[1] < min_y
                || pos[1] >= max_y
                || pos[2] < min_z
                || pos[2] >= max_z
        };

        if !self.item_entities.items.is_empty()
            && self
                .item_entities
                .items
                .iter()
                .any(|it| !it.removed && is_outside(it.pos))
        {
            let mut keep = Vec::with_capacity(self.item_entities.items.len());
            let old = std::mem::take(&mut self.item_entities.items);
            for item in old {
                if item.removed {
                    continue;
                }
                if is_outside(item.pos) {
                    let contents = self
                        .item_entities
                        .contents
                        .remove(&item.id)
                        .unwrap_or_default();
                    self.item_entities.rest_phase.remove(&item.id);
                    self.pending_exited_items.push(ExitedItem {
                        item_id: item.item.0,
                        count: item.item.1,
                        pos: item.pos,
                        vel: item.vel,
                        age: item.age,
                        pickup_delay: item.pickup_delay,
                        contents,
                    });
                } else {
                    keep.push(item);
                }
            }
            self.item_entities.items = keep;
        }

        if !self.minecarts.is_empty()
            && self
                .minecarts
                .iter()
                .any(|c| !c.removed && is_outside(c.pos))
        {
            let mut exited_ids = Vec::new();
            for cart in &mut self.minecarts {
                if cart.removed {
                    continue;
                }
                if is_outside(cart.pos) {
                    cart.removed = true;
                    exited_ids.push(cart.id);
                    self.pending_exited_minecarts.push(ExitedMinecart {
                        id: cart.id,
                        kind: cart.kind.clone(),
                        pos: cart.pos,
                        vel: cart.vel,
                        yaw: cart.yaw,
                        inventory: cart
                            .inventory
                            .as_ref()
                            .map(|inv| inv.stacks.clone())
                            .unwrap_or_default(),
                    });
                }
            }
            if !exited_ids.is_empty() {
                self.minecarts.retain(|c| !c.removed);
                self.item_entities
                    .others
                    .retain(|b| !exited_ids.contains(&b.id));
                self.invalidate_entity_sleep();
            }
        }

        if !self.arrows.is_empty()
            && self
                .arrows
                .iter()
                .any(|a| !a.removed && !a.in_ground && is_outside(a.pos))
        {
            let mut any = false;
            for arrow in &mut self.arrows {
                if arrow.removed || arrow.in_ground {
                    continue;
                }
                if is_outside(arrow.pos) {
                    arrow.removed = true;
                    any = true;
                    self.pending_exited_arrows.push(ExitedArrow {
                        id: arrow.id,
                        pos: arrow.pos,
                        vel: arrow.vel,
                        owner: arrow.owner,
                        pickup: arrow.pickup,
                        damage: arrow.damage,
                    });
                }
            }
            if any {
                self.arrows.retain(|a| !a.removed);
            }
        }
    }

    /// Drain all live item entities whose position has crossed outside
    /// `self.world.sim_bounds()`, removing them from the simulation so the host
    /// world (or an adjacent region) can seamlessly take ownership.
    pub fn take_exited_item_entities(&mut self) -> Vec<ExitedItem> {
        self.evict_out_of_bounds_entities();
        std::mem::take(&mut self.pending_exited_items)
    }

    /// Export all live item entities (e.g. when unbinding a region so items
    /// return cleanly to vanilla `ServerLevel`).
    pub fn export_all_item_entities(&self) -> Vec<ExitedItem> {
        self.item_entities
            .items
            .iter()
            .filter(|i| !i.removed)
            .map(|item| ExitedItem {
                item_id: item.item.0.clone(),
                count: item.item.1,
                pos: item.pos,
                vel: item.vel,
                age: item.age,
                pickup_delay: item.pickup_delay,
                contents: self
                    .item_entities
                    .contents
                    .get(&item.id)
                    .cloned()
                    .unwrap_or_default(),
            })
            .collect()
    }

    /// Drain all live minecarts whose position has crossed outside
    /// `self.world.sim_bounds()`, marking them removed and stripping their
    /// collision obstacle mirror so the host server can resume vanilla rail
    /// physics seamlessly.
    pub fn take_exited_minecarts(&mut self) -> Vec<ExitedMinecart> {
        self.evict_out_of_bounds_entities();
        std::mem::take(&mut self.pending_exited_minecarts)
    }

    /// Drain all airborne arrows that flew outside `self.world.sim_bounds()`
    /// so the host server (or an adjacent region) can resume vanilla arrow
    /// flight seamlessly.
    pub fn take_exited_arrows(&mut self) -> Vec<ExitedArrow> {
        self.evict_out_of_bounds_entities();
        std::mem::take(&mut self.pending_exited_arrows)
    }

    /// Spawn an item entity with the id a capture recorded for it — the id
    /// feeds vanilla's rest-flush phase, so conformance runs must match it.
    pub fn spawn_item_with_id(
        &mut self,
        id: u32,
        item: (String, u8),
        pos: [f64; 3],
        vel: [f64; 3],
        pickup_delay: u32,
    ) -> u32 {
        #[cfg(feature = "live-wire-plans")]
        if self.world.sim_bounds().is_some() {
            self.flush_and_drop_compiled();
        }
        self.item_entities
            .spawn_with_id(id, item, pos, vel, pickup_delay)
    }

    /// Spawn an item entity, as loading a structure's entity list does.
    pub fn spawn_item(
        &mut self,
        item: (String, u8),
        pos: [f64; 3],
        vel: [f64; 3],
        pickup_delay: u32,
    ) -> u32 {
        #[cfg(feature = "live-wire-plans")]
        if self.world.sim_bounds().is_some() {
            self.flush_and_drop_compiled();
        }
        self.item_entities.spawn(item, pos, vel, pickup_delay)
    }

    /// Load a saved item, including its remaining lifetime and ground contact.
    pub fn spawn_authored_item(&mut self, item: &crate::structure::SpawnedItem) -> u32 {
        let id = self.spawn_item(item.item.clone(), item.pos, item.motion, item.pickup_delay);
        let spawned = self.item_entities.items.last_mut().expect("just spawned");
        spawned.age = item.age;
        spawned.on_ground = item.on_ground;
        if item.on_ground && item.age > 0 && item.motion[0].powi(2) + item.motion[2].powi(2) <= 1e-5 {
            // An idle item skips movement for three ticks, accumulating
            // gravity, then hits the ground and clears vertical velocity.
            if let Some(phase) = (0..4).find(|&n| item.motion[1] == -f64::from(n) * crate::entity::ITEM_GRAVITY) {
                self.item_entities.rest_phase.insert(id, phase);
            }
        }
        id
    }

    /// The live item entities.
    pub fn item_entities(&self) -> &[crate::entity::ItemEntityState] {
        &self.item_entities.items
    }

    /// Every item entity ever spawned: `(id, item id)`, surviving removal.
    /// Container contents carried by an item entity — a dropped shulker box's
    /// slots. Empty for ordinary items.
    pub fn item_contents(&self, id: u32) -> Option<&[crate::inventory::ItemStack]> {
        self.item_entities.contents.get(&id).map(Vec::as_slice)
    }

    /// Every item entity ever spawned as `(id, item)`, removed ones included.
    pub fn item_name_log(&self) -> &[(u32, String)] {
        &self.item_entities.name_log
    }

    /// Spawn a minecart. Ids come from the shared entity counter, so carts
    /// and items interleave exactly as a placed structure's entity list does.
    pub fn spawn_minecart(&mut self, kind: String, pos: [f64; 3], vel: [f64; 3]) -> u32 {
        let id = self.item_entities.next_id;
        self.item_entities.next_id += 1;
        self.push_minecart(id, kind, pos, vel);
        id
    }

    /// Spawn a minecart with the id a capture recorded for it.
    pub fn spawn_minecart_with_id(
        &mut self,
        id: u32,
        kind: String,
        pos: [f64; 3],
        vel: [f64; 3],
    ) -> u32 {
        self.item_entities.next_id = self.item_entities.next_id.max(id + 1);
        self.push_minecart(id, kind, pos, vel);
        id
    }

    /// Spawn an authored minecart, carrying everything the structure said about
    /// it — including its yaw, which the three-argument spawns cannot express
    /// and which decides whether the cart can be pushed at all.
    ///
    /// Takes the parsed entity rather than loose arguments so that a new field
    /// on [`crate::structure::SpawnedMinecart`] reaches the simulation by being
    /// read here, instead of by being silently dropped at a call site that was
    /// never updated. `id` is the id a capture recorded, when there is one.
    pub fn spawn_authored_minecart(
        &mut self,
        cart: &crate::structure::SpawnedMinecart,
        id: Option<u32>,
    ) -> u32 {
        let id = match id {
            Some(id) => {
                self.item_entities.next_id = self.item_entities.next_id.max(id + 1);
                id
            }
            None => {
                let id = self.item_entities.next_id;
                self.item_entities.next_id += 1;
                id
            }
        };
        let motion = self.motion_semantics.load_motion(cart.motion, [0.0; 3]);
        self.push_minecart(id, cart.kind.clone(), cart.pos, motion);
        if let Some(spawned) = self.minecarts.last_mut() {
            spawned.yaw = cart.yaw;
            spawned.no_gravity = cart.no_gravity;
            spawned.on_ground = cart.on_ground;
            if !cart.items.is_empty() {
                if let Some(inv) = spawned.inventory.as_mut() {
                    inv.stacks = cart.items.clone();
                }
            }
        }
        id
    }

    /// Spawn an authored frozen body: a hitbox, and nothing more.
    ///
    /// One method for fireballs, villagers, blazes, boats and armor stands,
    /// because the engine does exactly one thing with each of them and the
    /// refusal below is exactly the same sentence about each of them. What
    /// differs between them — box, solidity to a cart, seats — is entirely in
    /// [`crate::vanilla::entity_table`].
    ///
    /// Refuses one that is actually *moving*, with one measured exception: a
    /// leashed oak boat at tether rest may carry a sub-1/64 upward correction
    /// and floating-point dust horizontally. `boat_fence.litematic` is that
    /// state, and its authored pose is kept as the stationary hard collider.
    /// Free, falling, rowing and swinging boats still refuse.
    ///
    /// Otherwise the bar is lower than it looks. The record doors' fireballs
    /// are caught mid-flight by a
    /// piston-and-cobweb trick and have zero motion, so modelling them as a
    /// stationary box is what the game does with them — but a fireball with real
    /// velocity is a projectile and there is no projectile physics here; a
    /// villager is a wall and a floor, and one with velocity is *doing*
    /// something, with no AI, pathfinding or gravity here to do it with; `noai`
    /// is what holds a blaze still in `blaze_ride.entities.log`, and a blaze with
    /// AI hovers, strafes and shoots. In every case a stationary box would be a
    /// wrong answer that looks like a right one, so it refuses by name instead.
    ///
    /// The record 3x3 door has no free-standing blaze — both of its blazes are
    /// passengers, and go through [`Simulation::spawn_authored_rider`].
    pub fn spawn_authored_body(
        &mut self,
        body: &crate::structure::SpawnedBody,
    ) -> Result<u32, String> {
        let motion = self.motion_semantics.load_motion(body.motion, [0.0; 3]);
        if let Some((facing, signal)) = body.item_frame {
            let id = self.item_entities.next_id;
            self.item_entities.next_id += 1;
            let cell = Pos::new(
                body.pos[0].floor() as i32,
                body.pos[1].floor() as i32,
                body.pos[2].floor() as i32,
            );
            self.world.item_frames.push((cell, facing, signal));
            return Ok(id);
        }
        if body.kind == "minecraft:chicken" {
            return self.spawn_confined_hen(body);
        }
        if body.kind == "minecraft:armadillo"
            && !body.leashed
            && body.motion[1] < 0.0
            && self.covered_basin(body.pos)
        {
            let id = self.item_entities.next_id;
            self.item_entities.next_id += 1;
            self.bodies.push(crate::entity::EntityInstance {
                id,
                kind: body.kind.clone(),
                physics: crate::entity::BodyPhysics::Frozen { pos: body.pos },
                leashed: false,
            });
            self.refresh_bodies();
            return Ok(id);
        }
        // Stationary NoAI Breeze (`structure.rs` enforces `NoAI:1b` and zero
        // Motion): kept as a frozen hitbox so incoming arrows deflect and
        // incoming wind charges burst on contact.
        if body.kind == "minecraft:breeze" && !body.leashed && motion == [0.0; 3] {
            let id = self.item_entities.next_id;
            self.item_entities.next_id += 1;
            self.bodies.push(crate::entity::EntityInstance {
                id,
                kind: body.kind.clone(),
                physics: crate::entity::BodyPhysics::Frozen { pos: body.pos },
                leashed: false,
            });
            self.refresh_bodies();
            return Ok(id);
        }
        // A normal armor stand at rest on a shulker (or water/cobweb) retains
        // one step of downward gravity. It actually falls when support moves
        // out from under it.
        if body.kind == "minecraft:armor_stand"
            && matches!(self.data_version, Some(3465..))
            && motion[0] == 0.0
            && motion[2] == 0.0
            && motion[1] < 0.0
            && motion[1] >= -0.08
            && !body.leashed
        {
            let id = self.item_entities.next_id;
            self.item_entities.next_id += 1;
            self.bodies.push(crate::entity::EntityInstance {
                id,
                kind: body.kind.clone(),
                physics: crate::entity::BodyPhysics::Ballistic {
                    pos: body.pos,
                    vel: motion,
                    on_ground: true,
                    hp: 20.0,
                },
                leashed: false,
            });
            self.refresh_bodies();
            return Ok(id);
        }
        // Vanilla saves every grounded living mob (such as a caged iron golem)
        // with one step of gravity (-0.08 * 0.98f). Keep it stationary at its
        // authored position without requiring general mob pathfinding AI.
        if body.kind == "minecraft:iron_golem"
            && motion == [0.0, -0.08 * f64::from(0.98_f32), 0.0]
            && !body.leashed
        {
            return self.spawn_frozen_entity_leashed(body.kind.clone(), body.pos, false);
        }
        if motion.iter().any(|v| *v != 0.0) && !supported_parked_boat(body, motion) {
            return Err(format!(
                "{} at {:?} has Motion {:?}: this engine models it only as a frozen \
                 hitbox, and has no projectile physics, mob AI, flight or gravity to \
                 move one with",
                body.kind, body.pos, motion
            ));
        }
        if matches!(
            body.kind.as_str(),
            "minecraft:oak_boat" | "minecraft:pale_oak_boat" | "minecraft:bamboo_chest_raft"
        ) && !body.leashed
            && body.passengers.is_empty()
            && motion == [0.0; 3]
            && matches!(self.data_version, Some(4671..))
        {
            let id = self.item_entities.next_id;
            self.item_entities.next_id += 1;
            self.bodies.push(crate::entity::EntityInstance {
                id,
                kind: body.kind.clone(),
                physics: crate::entity::BodyPhysics::Boat {
                    pos: body.pos,
                    vel: [0.0; 3],
                    status: crate::entity::BoatStatus::OnLand,
                    old_status: crate::entity::BoatStatus::OnLand,
                    water_level: 0.0,
                },
                leashed: false,
            });
            self.refresh_bodies();
            return Ok(id);
        }
        self.spawn_frozen_entity_leashed(body.kind.clone(), body.pos, body.leashed)
    }

    /// Seat a passenger on a measured vehicle.
    ///
    /// A rider has no independent movement inputs here. Vanilla's
    /// `Entity.rideTick` zeroes the passenger's velocity, ticks it, and then the
    /// vehicle's `positionRider` **hard-sets** the passenger to
    /// `vehicle.position() + seat` with no collision check. After that the
    /// block-entity phase can move the passenger and its vehicle independently.
    /// Their displaced positions remain observable until the next vehicle tick.
    ///
    /// Measured over twenty ticks in `blaze_ride.entities.log`, four ways:
    /// a cart at rest holds its rider at a fixed offset; a cart rolling east
    /// carries the rider's x with it to the last digit; a cart falling through
    /// air carries the rider down and lands it. A **NaN** cart pins its rider
    /// in place in the absence of piston shoves. `blaze_ride_ai.entities.log` repeats the last two with AI
    /// enabled and gets the same positions, with the rider's velocity reading
    /// `(0, -0.0784000015258789, 0)` on every tick and never moving it: the
    /// velocity is real, it is one step of gravity, and it is overwritten before
    /// it can do anything. The record door's saved riders carry that exact
    /// number.
    ///
    /// The seat comes from [`crate::entity::passenger_attachment`], which
    /// refuses any vehicle/rider pair it has not measured. There is no fallback:
    /// a guessed seat puts a real hitbox in the wrong place.
    pub fn spawn_authored_rider(
        &mut self,
        vehicle_id: u32,
        rider: &crate::structure::SpawnedEntity,
    ) -> Result<u32, String> {
        let vehicle_kind = self
            .minecarts
            .iter()
            .find(|cart| cart.id == vehicle_id && !cart.removed)
            .map(|cart| cart.kind.clone())
            .or_else(|| {
                self.bodies
                    .iter()
                    .find(|body| body.id == vehicle_id)
                    .map(|body| body.kind.clone())
            });
        let Some(vehicle_kind) = vehicle_kind else {
            return Err(format!(
                "passenger seated on missing entity {vehicle_id}: its vehicle did not \
                 spawn, so its seat cannot be derived"
            ));
        };
        let rider_kind = rider.kind().to_string();
        let mut egg_lay_time = None;
        let mut nested_passengers: &[crate::structure::SpawnedEntity] = &[];
        if let crate::structure::SpawnedEntity::Body(body) = rider {
            egg_lay_time = body.egg_lay_time;
            if egg_lay_time.is_some()
                && (rider_kind != "minecraft:chicken"
                    || !crate::vanilla::measured_egg_version(self.data_version))
            {
                return Err(format!(
                    "EggLayTime on {rider_kind}: no laying behaviour measured for DataVersion {:?}",
                    self.data_version
                ));
            }
            if body.leashed {
                return Err(format!("{rider_kind}: leashed riders are unsupported"));
            }
            nested_passengers = &body.passengers;
        }
        if self.bodies.iter().any(|body| {
            matches!(body.physics, crate::entity::BodyPhysics::Rider { vehicle, .. } if vehicle == vehicle_id)
        }) {
            return Err(format!("{vehicle_kind}: no measured second seat for {rider_kind}"));
        }
        let seat = match (vehicle_kind.as_str(), rider_kind.as_str(), self.data_version) {
            ("minecraft:minecart", _, Some(3337..=3465)) => {
                crate::vanilla::legacy_minecart_seat(&rider_kind)
            }
            ("minecraft:minecart", _, Some(version))
                if version < 3578 || (rider_kind == "minecraft:creaking" && version < 4082) =>
            {
                return Err(format!(
                    "{rider_kind} riding {vehicle_kind}: no seat measured for DataVersion {version}"
                ));
            }
            ("minecraft:chicken", "minecraft:baby_zombified_piglin", Some(version))
                if version >= 4082 =>
            {
                Some([0.0, -0.1725, 0.0])
            }
            _ => crate::entity::passenger_attachment(&vehicle_kind, &rider_kind),
        };
        let Some(seat) = seat else {
            return Err(format!(
                "{rider_kind} riding {vehicle_kind}: no seat offset has been measured \
                 for that pair, and it cannot be derived from the hitboxes — on one and \
                 the same minecart a blaze sits 0.1875 above it and a villager sits at \
                 0.0. Measure it with tools/gametest/capture.sh --spawn '...:ride' and \
                 add it to the vehicle's `seats` in vanilla::entity_table()."
            ));
        };
        // A rider's own `Motion` is not checked the way a free-standing
        // villager's is. It cannot mean the same thing: `rideTick` overwrites it
        // every tick, so a saved rider's non-zero velocity is a *result* of
        // being carried, not a statement that it is going somewhere.
        if crate::entity::entity_dimensions(&rider_kind).is_none() {
            return Err(format!(
                "unknown passenger {rider_kind}: no hitbox is known for it, and \
                 guessing one would silently change the simulation."
            ));
        }
        if egg_lay_time.is_some() {
            self.item_entities.egg_rng();
        }
        let id = self.item_entities.next_id;
        self.item_entities.next_id += 1;
        if rider_kind == "minecraft:breeze" {
            self.breeze_ai
                .insert(id, crate::projectiles::BreezeAiState::default());
        }
        self.bodies.push(crate::entity::EntityInstance {
            id,
            kind: rider_kind,
            physics: crate::entity::BodyPhysics::Rider {
                vehicle: vehicle_id,
                seat,
                piston_pos: None,
                egg_lay_time,
            },
            // A passenger is held by its seat, not by a rope.
            leashed: false,
        });
        for nested in nested_passengers {
            self.spawn_authored_rider(id, nested)?;
        }
        self.refresh_bodies();
        Ok(id)
    }

    /// Resolve the structure's UUID links after its vehicles and riders have
    /// spawned in file order. The rider stores an absolute world home.
    pub fn bind_creaking_hearts(&mut self, structure: &crate::structure::Structure) -> Result<(), String> {
        if structure.creaking_hearts.is_empty() {
            return Ok(());
        }
        let riders: Vec<_> = self.bodies.iter()
            .filter(|b| b.kind == "minecraft:creaking")
            .map(|b| b.id)
            .collect();
        for &(pos, ordinal, home) in &structure.creaking_hearts {
            let absolute = [pos.x, pos.y, pos.z].map(f64::from);
            let expected = [home.x, home.y, home.z].map(f64::from);
            if (0..3).any(|i| absolute[i] + self.physics_origin[i] != expected[i]) {
                return Err(format!("creaking heart at {pos:?} disagrees with rider home_pos {home:?}. Check the world origin"));
            }
            let id = *riders.get(ordinal).ok_or_else(|| format!("missing creaking rider for {pos:?}"))?;
            self.world.creaking_hearts.insert(pos, (id, 0));
        }
        Ok(())
    }

    /// Spawn an authored furnace minecart.
    ///
    /// A furnace cart is dimensionally an ordinary cart — one hitbox for every
    /// variant, measured — so an *unfuelled* one needs nothing the plain cart
    /// does not already have. All fifteen in the record 3x3 door carry
    /// `Fuel: 0` with `PushX`/`PushZ` zero, which makes them pure mass.
    ///
    /// A fuelled one drives itself, and that is not implemented. It refuses
    /// rather than running as a plain cart, because a cart that should be
    /// accelerating and is not produces a plausible-looking wrong trace.
    ///
    /// `id` is the id a capture recorded, when there is one — same contract as
    /// [`Simulation::spawn_authored_minecart`], so a conformance run can line
    /// its carts up with the golden's.
    pub fn spawn_authored_furnace_minecart(
        &mut self,
        cart: &crate::structure::SpawnedFurnaceMinecart,
        id: Option<u32>,
    ) -> Result<u32, String> {
        if cart.fuel != 0 || cart.push != [0.0, 0.0] {
            return Err(format!(
                "minecraft:furnace_minecart at {:?} has Fuel {} and Push {:?}: \
                 self-propulsion is not implemented, and running a fuelled cart as \
                 an unfuelled one would silently drop its acceleration",
                cart.pos, cart.fuel, cart.push
            ));
        }
        let motion = self.motion_semantics.load_motion(cart.motion, [0.0; 3]);
        let id = match id {
            Some(id) => {
                self.item_entities.next_id = self.item_entities.next_id.max(id + 1);
                id
            }
            None => {
                let id = self.item_entities.next_id;
                self.item_entities.next_id += 1;
                id
            }
        };
        self.push_minecart(
            id,
            "minecraft:furnace_minecart".to_string(),
            cart.pos,
            motion,
        );
        // Same reason as `spawn_authored_minecart`: yaw is the push gate, and a
        // furnace cart is an `AbstractMinecart` like any other. Leaving it at
        // the spawn default here is what made the record door's top row shove
        // itself apart — see `SpawnedFurnaceMinecart::yaw`.
        if let Some(spawned) = self.minecarts.last_mut() {
            spawned.yaw = cart.yaw;
            spawned.no_gravity = cart.no_gravity;
            spawned.on_ground = cart.on_ground;
        }
        Ok(id)
    }

    /// Set down carts dispensed and TNT ignited this tick, ahead of the entity pass.
    pub(super) fn drain_dispensed_carts(&mut self) {
        let mut carts = Vec::new();
        let mut tnts = Vec::new();
        self.item_entities.pending_spawns.retain(|spawn| match spawn {
            crate::entity::PendingSpawn::DispensedMinecart { kind, pos } => {
                carts.push((*kind, *pos));
                false
            }
            crate::entity::PendingSpawn::IgnitedTnt { pos, vel, fuse } => {
                tnts.push((*pos, *vel, *fuse));
                false
            }
            _ => true,
        });
        for (kind, pos) in carts {
            self.spawn_minecart(kind.to_string(), pos, [0.0; 3]);
        }
        for (pos, vel, fuse) in tnts {
            let id = self.item_entities.next_id;
            self.item_entities.next_id += 1;
            self.tnts.push(crate::explosion::PrimedTnt {
                id,
                pos,
                vel,
                fuse,
                removed: false,
            });
        }
    }

    /// Materialise everything `summon` queued this tick.
    pub(super) fn drain_pending_spawns(&mut self) {
        let pending: Vec<crate::entity::PendingSpawn> =
            std::mem::take(&mut self.item_entities.pending_spawns);
        for spawn in pending {
            // A summoned TNT starts at rest; only the block's constructor hops.
            let vel = match &spawn {
                crate::entity::PendingSpawn::IgnitedTnt { vel, .. } => *vel,
                _ => [0.0; 3],
            };
            match spawn {
                crate::entity::PendingSpawn::Tnt { pos, fuse }
                | crate::entity::PendingSpawn::IgnitedTnt { pos, fuse, .. } => {
                    let id = self.item_entities.next_id;
                    self.item_entities.next_id += 1;
                    self.tnts.push(crate::explosion::PrimedTnt {
                        id,
                        pos,
                        vel,
                        fuse,
                        removed: false,
                    });
                }
                crate::entity::PendingSpawn::Minecart { kind, pos }
                | crate::entity::PendingSpawn::DispensedMinecart { kind, pos } => {
                    self.spawn_minecart(kind.to_string(), pos, [0.0; 3]);
                }
                crate::entity::PendingSpawn::Body { kind, pos } => {
                    let Some((_, height)) = crate::entity::entity_dimensions(kind) else {
                        panic!(
                            "summon {kind} at {pos:?}: this engine has no measured \
                             dimensions for that kind — add its EntityType row first"
                        );
                    };
                    let _ = height;
                    let Some(hp) = crate::entity::mob_health(kind) else {
                        panic!(
                            "summon {kind} at {pos:?}: no measured max health — a \
                             body an explosion can hit needs one to die honestly"
                        );
                    };
                    let id = self.item_entities.next_id;
                    self.item_entities.next_id += 1;
                    self.bodies.push(crate::entity::EntityInstance {
                        id,
                        kind: kind.to_string(),
                        physics: crate::entity::BodyPhysics::Ballistic {
                            pos,
                            vel: [0.0; 3],
                            on_ground: false,
                            hp,
                        },
                        // `/summon` has no leash argument.
                        leashed: false,
                    });
                }
                crate::entity::PendingSpawn::Arrow {
                    pos,
                    vel,
                    pickup,
                    damage,
                } => {
                    let id = self.item_entities.next_id;
                    self.item_entities.next_id += 1;
                    self.arrows.push(crate::projectiles::ArrowState {
                        id,
                        pos,
                        prev_pos: pos,
                        vel,
                        owner: None,
                        in_ground: false,
                        last_state: None,
                        last_state_id: None,
                        life: 0,
                        tick_count: 0,
                        pickup,
                        damage,
                        left_owner: true,
                        deflected_by_entity_id: None,
                        removed: false,
                    });
                    self.sync_arrow_aabbs();
                }
                crate::entity::PendingSpawn::WindCharge { kind, pos, vel } => {
                    let id = self.item_entities.next_id;
                    self.item_entities.next_id += 1;
                    self.wind_charges.push(crate::projectiles::WindChargeState {
                        id,
                        kind: kind.to_string(),
                        pos,
                        vel,
                        acceleration_power: 0.0,
                        owner: None,
                        shooter_entity_id: None,
                        tick_count: 0,
                        deflected: false,
                        removed: false,
                    });
                }
            }
        }
    }

    /// Tick ballistic bodies and primed TNT — the entity pass between carts
    /// and items. TNT carts whose fuses run out explode after it all, in
    /// trigger order: one going off before a later entity moves is unmeasured.
    pub(super) fn tick_tnt_and_bodies(&mut self, tnt_cart_pre_positions: &[(u32, [f64; 3])]) -> bool {
        let mut cart_explosions: Vec<[f64; 3]> = Vec::new();
        let mut any_changed = false;
        {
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
            let mut supports = Vec::new();
            if self.bodies.iter().any(|body| {
                body.kind == "minecraft:armor_stand"
                    && matches!(body.physics, crate::entity::BodyPhysics::Ballistic { .. })
                    || matches!(body.physics, crate::entity::BodyPhysics::Chick { .. })
            }) {
                supports = self.blocks_in_flight_to_ordinary_motion();
                for body in &self.bodies {
                    if crate::entity::hard_collides(&body.kind) {
                        if let Some(bounds) = self
                            .body_position(body)
                            .and_then(|p| crate::entity::body_aabb(&body.kind, p))
                        {
                            supports.push(bounds);
                        }
                    }
                }
            }
            // `LivingEntity.travel` with no AI input: move, then
            // `x *= friction`, `y = (y - 0.08) * 0.98`, `z *= friction`,
            // friction 0.91 airborne and `0.6 * 0.91` on ordinary ground. In
            // lava the branch is different: the fluid current pushes first
            // (`updateFluidHeightAndDoFluidPushing`, scale 0.0023333333333333335),
            // then move, then a uniform 0.5 drag and a quarter of gravity.
            let allow_ambient_chicks = self.item_entities.allow_ambient_chicks;
            for body in &mut self.bodies {
                if matches!(body.physics, crate::entity::BodyPhysics::Chick { .. }) {
                    any_changed = true;
                    if let Err(why) = eggs::tick_chick(
                        body,
                        &collision,
                        &supports,
                        allow_ambient_chicks,
                        |eye| {
                            self.registry
                                .descriptor(self.world.get(eye))
                                .is_some_and(|d| d.starts_with("minecraft:target["))
                        },
                    ) {
                        self.item_entities.refusal = Some(why);
                        return true;
                    }
                    continue;
                }
                if let crate::entity::BodyPhysics::Boat {
                    pos,
                    vel,
                    status,
                    old_status,
                    water_level,
                } = &mut body.physics
                {
                    use crate::entity::{BoatStatus, CollisionWorld};
                    let before_pos = [pos[0].to_bits(), pos[1].to_bits(), pos[2].to_bits()];
                    let before_vel = [vel[0].to_bits(), vel[1].to_bits(), vel[2].to_bits()];
                    let before_status = *status;
                    let Some((bmin, bmax)) = crate::entity::body_aabb(&body.kind, *pos) else {
                        continue;
                    };
                    // 1. `AbstractBoat.getStatus()`: check underwater, then water surface, else land/air.
                    let (mut next_status, mut next_water_level, mut land_friction) =
                        (BoatStatus::InAir, f64::NEG_INFINITY, 0.0f32);
                    // `isUnderwater`: probe slightly above boat top (`maxY + 0.001 .. maxY + 0.01`).
                    let u_x0 = bmin[0].floor() as i32;
                    let u_x1 = bmax[0].ceil() as i32;
                    let u_y0 = bmax[1].floor() as i32;
                    let u_y1 = (bmax[1] + 0.01).ceil() as i32;
                    let u_z0 = bmin[2].floor() as i32;
                    let u_z1 = bmax[2].ceil() as i32;
                    let mut under = false;
                    let mut under_flowing = false;
                    let mut max_water = f64::NEG_INFINITY;
                    for x in u_x0..u_x1 {
                        for y in u_y0..u_y1 {
                            for z in u_z0..u_z1 {
                                let cell = Pos::new(x, y, z);
                                let Some(kind) = collision.water(cell) else {
                                    continue;
                                };
                                let above = collision.water(cell.offset(Dir::Up)).is_some();
                                let surf = f64::from(y)
                                    + f64::from(crate::fluid::surface_height(kind, above));
                                if bmax[1] < surf {
                                    under = true;
                                    max_water = max_water.max(surf);
                                    if !kind.is_source() {
                                        under_flowing = true;
                                    }
                                }
                            }
                        }
                    }
                    if under {
                        next_status = if under_flowing {
                            BoatStatus::UnderFlowingWater
                        } else {
                            BoatStatus::UnderWater
                        };
                        next_water_level = max_water;
                    } else {
                        // `checkInWater`: scan cells overlapping `[minY, minY + 0.001]`.
                        let w_y0 = bmin[1].floor() as i32;
                        let w_y1 = (bmin[1] + 0.001).ceil() as i32;
                        let mut in_w = false;
                        for x in u_x0..u_x1 {
                            for y in w_y0..w_y1 {
                                for z in u_z0..u_z1 {
                                    let cell = Pos::new(x, y, z);
                                    let Some(kind) = collision.water(cell) else {
                                        continue;
                                    };
                                    let above = collision.water(cell.offset(Dir::Up)).is_some();
                                    let surf = f64::from(y)
                                        + f64::from(crate::fluid::surface_height(kind, above));
                                    max_water = max_water.max(surf);
                                    if bmin[1] < surf {
                                        in_w = true;
                                    }
                                }
                            }
                        }
                        if in_w {
                            next_status = BoatStatus::InWater;
                            next_water_level = max_water;
                        } else {
                            // `getGroundFriction`: check solid blocks right beneath `[minY - 0.001, minY]`.
                            let probe_min = [bmin[0], bmin[1] - 0.001, bmin[2]];
                            let probe_max = [bmax[0], bmin[1], bmax[2]];
                            if let Some(sup) =
                                collision.find_supporting_block(*pos, probe_min, probe_max)
                            {
                                next_status = BoatStatus::OnLand;
                                land_friction = collision.friction(sup);
                            }
                        }
                    }
                    *old_status = *status;
                    *status = next_status;
                    if next_water_level.is_finite() {
                        *water_level = next_water_level;
                    }
                    // 2. `Entity.baseTick` -> water current push (`0.014` scale).
                    let (_, flow_sum) = crate::entity::water_in_box(bmin, bmax, &collision);
                    let len_sqr = flow_sum[0] * flow_sum[0]
                        + flow_sum[1] * flow_sum[1]
                        + flow_sum[2] * flow_sum[2];
                    if len_sqr >= 1.0e-5 {
                        let len = len_sqr.sqrt();
                        if len >= 1.0e-4 {
                            for axis in 0..3 {
                                vel[axis] += flow_sum[axis] / len * 0.014;
                            }
                        }
                    }
                    // 3. `AbstractBoat.floatBoat()`.
                    let mut gravity = -0.04f64;
                    let mut buoyancy = 0.0f64;
                    let inv_friction: f32 = match *status {
                        BoatStatus::InWater => {
                            buoyancy = (*water_level - pos[1]) / 0.5625;
                            0.9
                        }
                        BoatStatus::UnderFlowingWater => {
                            gravity = -7.0e-4;
                            0.9
                        }
                        BoatStatus::UnderWater => {
                            buoyancy = 0.01_f32 as f64;
                            0.45
                        }
                        BoatStatus::InAir => 0.9,
                        BoatStatus::OnLand => land_friction,
                    };
                    vel[0] *= f64::from(inv_friction);
                    vel[1] += gravity;
                    vel[2] *= f64::from(inv_friction);
                    if buoyancy > 0.0 {
                        vel[1] = (vel[1] + buoyancy * (0.04 / 0.65)) * 0.75;
                    }
                    // 4. `Entity.move(MoverType.SELF, vel)`.
                    let (delta, hit) =
                        crate::entity::collide_move_among(&collision, bmin, bmax, *vel, &[]);
                    let sqr = delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2];
                    if sqr > 1.0e-14 {
                        for axis in 0..3 {
                            pos[axis] += delta[axis];
                        }
                    }
                    for axis in 0..3 {
                        if hit[axis] {
                            vel[axis] = 0.0;
                        }
                    }
                    if [pos[0].to_bits(), pos[1].to_bits(), pos[2].to_bits()] != before_pos
                        || [vel[0].to_bits(), vel[1].to_bits(), vel[2].to_bits()] != before_vel
                        || *status != before_status
                    {
                        any_changed = true;
                    }
                    continue;
                }
                let kind = body.kind.clone();
                let crate::entity::BodyPhysics::Ballistic {
                    pos,
                    vel,
                    on_ground,
                    ..
                } = &mut body.physics
                else {
                    continue;
                };
                let before_pos = [pos[0].to_bits(), pos[1].to_bits(), pos[2].to_bits()];
                let before_vel = [vel[0].to_bits(), vel[1].to_bits(), vel[2].to_bits()];
                let before_ground = *on_ground;
                let Some((min, max)) = crate::entity::body_aabb(&kind, *pos) else {
                    continue;
                };
                if kind == "minecraft:armor_stand" {
                    // `LivingEntity.aiStep`: tiny horizontal velocities under
                    // 0.003 are zeroed before `travel`.
                    if vel[0].abs() < 0.003 {
                        vel[0] = 0.0;
                    }
                    if vel[2].abs() < 0.003 {
                        vel[2] = 0.0;
                    }
                    let (delta, hit) =
                        crate::entity::collide_move_among(&collision, min, max, *vel, &supports);
                    *on_ground = hit[1] && vel[1] < 0.0;
                    for axis in 0..3 {
                        pos[axis] += delta[axis];
                        if hit[axis] {
                            vel[axis] = 0.0;
                        }
                    }
                    let h_friction = if *on_ground {
                        let below = Pos::new(
                            pos[0].floor() as i32,
                            (pos[1] - 0.500001).floor() as i32,
                            pos[2].floor() as i32,
                        );
                        f64::from(
                            crate::entity::CollisionWorld::friction(&collision, below) * 0.91_f32,
                        )
                    } else {
                        f64::from(0.91_f32)
                    };
                    vel[0] *= h_friction;
                    vel[1] = (vel[1] - 0.08) * f64::from(0.98_f32);
                    vel[2] *= h_friction;
                    // `ArmorStand.pushEntities`: after `travel`, push any
                    // overlapping rideable minecart within `distanceToSqr <= 0.2`.
                    if let Some((smin, smax)) = crate::entity::body_aabb(&kind, *pos) {
                        for cart in &mut self.minecarts {
                            if cart.removed || cart.kind != "minecraft:minecart" {
                                continue;
                            }
                            let (cmin, cmax) = crate::minecart::cart_aabb(cart.pos);
                            let overlaps = cmin[0] < smax[0]
                                && cmax[0] > smin[0]
                                && cmin[1] < smax[1]
                                && cmax[1] > smin[1]
                                && cmin[2] < smax[2]
                                && cmax[2] > smin[2];
                            if !overlaps {
                                continue;
                            }
                            let dx = cart.pos[0] - pos[0];
                            let dy = cart.pos[1] - pos[1];
                            let dz = cart.pos[2] - pos[2];
                            if dx * dx + dy * dy + dz * dz <= 0.2
                                && crate::minecart::push_non_cart(cart, *pos, vel)
                            {
                                any_changed = true;
                            }
                        }
                    }
                    if [pos[0].to_bits(), pos[1].to_bits(), pos[2].to_bits()] != before_pos
                        || [vel[0].to_bits(), vel[1].to_bits(), vel[2].to_bits()] != before_vel
                        || *on_ground != before_ground
                    {
                        any_changed = true;
                    }
                    continue;
                }
                // Which lava cells the body stands in, and their net flow.
                let mut flow = [0.0f64; 3];
                let mut in_lava = false;
                for x in (min[0].floor() as i32)..=((max[0] - 1e-9).floor() as i32) {
                    for y in (min[1].floor() as i32)..=((max[1] - 1e-9).floor() as i32) {
                        for z in (min[2].floor() as i32)..=((max[2] - 1e-9).floor() as i32) {
                            let cell = Pos::new(x, y, z);
                            let state = self.world.get(cell);
                            let Some(kind) =
                                self.lava_kinds.get(state.raw() as usize).copied().flatten()
                            else {
                                continue;
                            };
                            in_lava = true;
                            // `FlowingFluid.getFlow`, reduced to the measured
                            // case: amount gradients across the four
                            // horizontals; an empty passable neighbour reads
                            // as amount 0.
                            let own = f64::from(kind.amount());
                            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                                let npos = Pos::new(x + dx, y, z + dz);
                                let nstate = self.world.get(npos);
                                let namount = match self
                                    .lava_kinds
                                    .get(nstate.raw() as usize)
                                    .copied()
                                    .flatten()
                                {
                                    Some(nkind) => f64::from(nkind.amount()),
                                    None if self
                                        .solidity
                                        .get(nstate.raw() as usize)
                                        .copied()
                                        .unwrap_or(false) =>
                                    {
                                        continue; // solid wall: no gradient
                                    }
                                    None => 0.0,
                                };
                                let delta = own - namount;
                                flow[0] += f64::from(dx) * delta;
                                flow[2] += f64::from(dz) * delta;
                            }
                        }
                    }
                }
                if in_lava {
                    let norm = (flow[0] * flow[0] + flow[1] * flow[1] + flow[2] * flow[2]).sqrt();
                    if norm > 0.0 {
                        let scale = 0.002_333_333_333_333_333_5;
                        for axis in 0..3 {
                            vel[axis] += flow[axis] / norm * scale;
                        }
                    }
                }
                let (moved, grounded) = crate::explosion::move_box(&collision, min, max, *vel);
                for axis in 0..3 {
                    pos[axis] += moved[axis];
                    if moved[axis] != vel[axis] {
                        vel[axis] = 0.0;
                    }
                }
                *on_ground = grounded;
                if in_lava {
                    for v in vel.iter_mut() {
                        *v *= 0.5;
                    }
                    vel[1] -= 0.08 / 4.0;
                } else {
                    let friction = if grounded { 0.6 * 0.91 } else { 0.91 };
                    vel[0] *= friction;
                    vel[1] = (vel[1] - 0.08) * 0.98;
                    vel[2] *= friction;
                }
                if grounded && vel[1] < 0.0 {
                    vel[1] = 0.0;
                }
                if [pos[0].to_bits(), pos[1].to_bits(), pos[2].to_bits()] != before_pos
                    || [vel[0].to_bits(), vel[1].to_bits(), vel[2].to_bits()] != before_vel
                    || *on_ground != before_ground
                {
                    any_changed = true;
                }
            }
            self.bodies.retain(|body| !matches!(
                body.physics,
                crate::entity::BodyPhysics::Chick { death_time: 20.., .. }
            ));
            // Vanilla `MinecartTNT.tick()` (26.2) runs `super.tick()`, which may
            // prime the fuse at 80, then burns one tick or, on a fuse already
            // at 0, explodes. Burning the old fuse before looking at the rail
            // and exploding on reaching 0 lands on the same tick, 80 after the
            // priming one, and never burns a fuse in the tick that lit it.
            if self.has_tnt_minecarts {
                for cart in &mut self.minecarts {
                    if cart.removed || cart.kind != "minecraft:tnt_minecart" {
                        continue;
                    }
                    if let Some(fuse) = cart.fuse.as_mut() {
                        any_changed = true;
                        *fuse -= 1;
                        if *fuse <= 0 {
                            cart.removed = true;
                            // `MinecartTNT.explode(speedSq)`: parked, the speed
                            // term is zero and the power is exactly 4.
                            cart_explosions.push(cart.pos);
                            continue;
                        }
                    }
                    if cart.fuse.is_none() {
                        let pre_pos = tnt_cart_pre_positions
                            .iter()
                            .find(|(id, _)| *id == cart.id)
                            .map(|(_, p)| *p)
                            .unwrap_or(cart.pos);
                        let cell = Pos::new(
                            pre_pos[0].floor() as i32,
                            pre_pos[1].floor() as i32,
                            pre_pos[2].floor() as i32,
                        );
                        let on_rail = [cell, Pos::new(cell.x, cell.y - 1, cell.z)]
                            .into_iter()
                            .find(|p| crate::entity::CollisionWorld::rail(&collision, *p).is_some());
                        if let Some(rail_cell) = on_rail {
                            let descriptor = self
                                .registry
                                .descriptor(self.world.get(rail_cell))
                                .unwrap_or("");
                            // `ActivatorRailBlock` → `activateMinecart(powered)`
                            // → `MinecartTNT.primeFuse`: 80 ticks.
                            if crate::state::block_name(descriptor) == "minecraft:activator_rail"
                                && crate::state::prop(descriptor, "powered") == Some("true")
                            {
                                cart.fuse = Some(80);
                                any_changed = true;
                            }
                        }
                    }
                }
            }
        }
        any_changed |= self.tick_tnts();
        for center in cart_explosions {
            any_changed = true;
            self.explode(center, 4.0, true);
        }
        any_changed
    }

    /// Tick primed TNT, oldest first. Each charge goes off in its own turn, so
    /// the ones after it move with its push already, and the ones it lights
    /// start next tick.
    fn tick_tnts(&mut self) -> bool {
        if self.tnts.is_empty() {
            return false;
        }
        let moving = self.blocks_in_flight_to_ordinary_motion();
        let mut any_changed = false;
        for index in 0..self.tnts.len() {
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
            let tnt = &mut self.tnts[index];
            if tnt.removed {
                continue;
            }
            any_changed = true;
            if crate::explosion::tick_tnt(tnt, &collision, &moving) {
                tnt.removed = true;
                // `PrimedTnt.explode`: centred at `y + height * 0.0625`.
                let [x, y, z] = tnt.pos;
                self.explode([x, y + 0.98 * 0.0625, z], 4.0, false);
            }
        }
        any_changed
    }

    /// `ServerExplosion.explode`: destruction rays, entity knockback and
    /// damage, then block removal — in that order, so line-of-sight reads
    /// the pre-blast world exactly as vanilla's does.
    ///
    /// `rail_shielded` carries `MinecartTNT`'s damage calculator: while
    /// primed, a TNT cart's blast reads every rail — and every block
    /// directly *under* a rail — as resistance 0 and indestructible
    /// (`BlockTags.RAILS` in both overrides). A block-drop TNT passes
    /// `false`.
    pub fn explode(&mut self, center: [f64; 3], power: f32, rail_shielded: bool) {
        self.ctx().vibrate_from(center, crate::sculk::EXPLODES);
        // Phase A: read-only sweeps.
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
        let registry = &self.registry;
        let world = &self.world;
        let rng = &mut self.item_entities.rng;
        let rails = &self.rails;
        let is_rail = |pos: Pos| {
            rails
                .get(world.get(pos).raw() as usize)
                .copied()
                .flatten()
                .is_some()
        };
        let shielded = |pos: Pos| {
            rail_shielded && (is_rail(pos) || is_rail(Pos::new(pos.x, pos.y + 1, pos.z)))
        };
        let reached = crate::explosion::destruction_set(
            center,
            power,
            || match rng.as_mut() {
                Some(rng) => rng.next_float(),
                None => 0.5,
            },
            |pos| {
                let state = world.get(pos);
                if state == StateId::AIR {
                    return None;
                }
                if shielded(pos) {
                    return Some(0.0);
                }
                let descriptor = registry.descriptor(state).unwrap_or("minecraft:air");
                let name = descriptor.split('[').next().unwrap_or(descriptor);
                let block_res = crate::vanilla::blast_resistance(name);
                // Vanilla `ExplosionDamageCalculator.getBlockExplosionResistance`:
                // `Math.max(block.getExplosionResistance(), fluidState.getExplosionResistance())`.
                // Waterlogged blocks (trapdoors, walls, stairs, coral) have water's 100.0 resistance!
                let in_water = self
                    .water_kinds
                    .get(state.raw() as usize)
                    .copied()
                    .flatten()
                    .is_some();
                if in_water {
                    Some(block_res.unwrap_or(0.0).max(100.0))
                } else {
                    block_res
                }
            },
            |pos| !shielded(pos),
        );
        // Entity sweep: `radius * 2` reach, feet-distance falloff, eye-height
        // direction (feet for another primed TNT), seen-percent scaling.
        let reach = f64::from(power) * 2.0;
        enum Hit {
            Item(usize),
            Cart(usize),
            Tnt(usize),
            Body(usize),
        }
        let mut hits: Vec<(Hit, [f64; 3], f32)> = Vec::new();
        {
            let mut consider = |slot: Hit, feet: [f64; 3], eye_y: f64, bb: ([f64; 3], [f64; 3])| {
                let d = ((feet[0] - center[0]).powi(2)
                    + (feet[1] - center[1]).powi(2)
                    + (feet[2] - center[2]).powi(2))
                .sqrt()
                    / reach;
                if d > 1.0 {
                    return;
                }
                let dir = [feet[0] - center[0], eye_y - center[1], feet[2] - center[2]];
                let norm = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
                if norm == 0.0 {
                    return;
                }
                let seen = crate::explosion::seen_percent(center, bb.0, bb.1, &collision);
                let impact = (1.0 - d) * seen;
                if impact <= 0.0 {
                    return;
                }
                let push = [
                    dir[0] / norm * impact,
                    dir[1] / norm * impact,
                    dir[2] / norm * impact,
                ];
                // `((impact² + impact) / 2) * 7 * diameter + 1`.
                let damage = ((impact * impact + impact) / 2.0 * 7.0 * reach + 1.0) as f32;
                hits.push((slot, push, damage));
            };
            for (index, item) in self.item_entities.items.iter().enumerate() {
                if item.removed {
                    continue;
                }
                let bb = crate::entity::item_aabb(item.pos);
                consider(Hit::Item(index), item.pos, item.pos[1] + 0.25 * 0.85, bb);
            }
            for (index, cart) in self.minecarts.iter().enumerate() {
                if cart.removed {
                    continue;
                }
                let bb = crate::minecart::cart_aabb(cart.pos);
                consider(Hit::Cart(index), cart.pos, cart.pos[1] + 0.7 * 0.85, bb);
            }
            for (index, tnt) in self.tnts.iter().enumerate() {
                if tnt.removed {
                    continue;
                }
                let bb = crate::explosion::tnt_aabb(tnt.pos);
                // The one eye-height exception: another primed TNT is pushed
                // from its feet.
                consider(Hit::Tnt(index), tnt.pos, tnt.pos[1], bb);
            }
            for (index, body) in self.bodies.iter().enumerate() {
                let crate::entity::BodyPhysics::Ballistic { pos, .. } = body.physics else {
                    // A frozen body is scaffolding this engine does not blow
                    // around; nothing measured explodes near one.
                    continue;
                };
                let Some(bb) = body.bounds(pos) else {
                    continue;
                };
                let eye = pos[1] + (bb.1[1] - bb.0[1]) * 0.85;
                consider(Hit::Body(index), pos, eye, bb);
            }
        }
        // Phase B: apply. Deaths are collected and removed after the loop —
        // removing mid-loop would shift the indices later hits carry.
        let mut dead_bodies: Vec<u32> = Vec::new();
        for (slot, push, damage) in hits {
            match slot {
                Hit::Item(index) => {
                    // An item entity has 5 health and explosion damage is
                    // never below 1 at nonzero impact — it dies.
                    let _ = damage;
                    self.item_entities.items[index].removed = true;
                }
                Hit::Cart(index) => {
                    for axis in 0..3 {
                        self.minecarts[index].vel[axis] += push[axis];
                    }
                }
                Hit::Tnt(index) => {
                    for axis in 0..3 {
                        self.tnts[index].vel[axis] += push[axis];
                    }
                }
                Hit::Body(index) => {
                    let id = self.bodies[index].id;
                    let crate::entity::BodyPhysics::Ballistic { vel, hp, .. } =
                        &mut self.bodies[index].physics
                    else {
                        unreachable!("collected as ballistic above");
                    };
                    *hp -= damage;
                    if *hp <= 0.0 {
                        // Dead: the body leaves the world (drops unmodelled).
                        dead_bodies.push(id);
                        continue;
                    }
                    for axis in 0..3 {
                        vel[axis] += push[axis];
                    }
                }
            }
        }
        self.bodies.retain(|body| !dead_bodies.contains(&body.id));
        // Phase C: the destruction. Every write goes through the context so
        // neighbour updates, observers and ticker reconciliation all fire as
        // for any other removal.
        let rng = self.item_entities.rng.as_mut();
        for pos in crate::explosion::interaction_order(reached, self.physics_origin, rng) {
            let state = self.world.get(pos);
            if state == StateId::AIR {
                continue;
            }
            let lights = self.registry.descriptor(state).is_some_and(|text| {
                crate::state::block_name(text) == "minecraft:tnt"
            });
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
            ctx.set(pos, StateId::AIR);
            self.propagate();
            if lights {
                // `TntBlock.wasExploded`: lit, with a short fuse of its own.
                let mut rng = self.item_entities.rng.as_mut();
                let vel = crate::explosion::ignition_hop(rng.as_deref_mut());
                let fuse = rng.map_or(19, |rng| rng.next_int(80 / 4) + 80 / 8);
                self.item_entities
                    .pending_spawns
                    .push(crate::entity::PendingSpawn::IgnitedTnt {
                        pos: [
                            f64::from(pos.x) + 0.5,
                            f64::from(pos.y),
                            f64::from(pos.z) + 0.5,
                        ],
                        vel,
                        fuse,
                    });
            }
        }
    }

    /// An entity came down on what holds the box `min..max` up. A sculk sensor
    /// hears that, unless it came down on wool.
    pub(super) fn hear_landing(&mut self, at: [f64; 3], min: [f64; 3], max: [f64; 3]) {
        if !self.behaviours.any_listeners {
            return;
        }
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
        // `Entity.checkSupportingBlock`.
        let under = [min[0], min[1] - 1.0e-6, min[2]];
        let floor = crate::entity::CollisionWorld::find_supporting_block(
            &collision,
            at,
            under,
            [max[0], min[1], max[2]],
        );
        let soft = floor
            .and_then(|floor| self.registry.descriptor(self.world.get(floor)))
            .is_some_and(|text| crate::sculk::dampens(crate::state::block_name(text)));
        if !soft {
            self.ctx().vibrate_from(at, crate::sculk::LANDS);
        }
    }

    /// Let the sensors hear what the projectiles did.
    pub(super) fn drain_heard(&mut self) {
        for (at, frequency) in std::mem::take(&mut self.item_entities.heard) {
            self.ctx().vibrate_from(at, frequency);
        }
    }

    /// `MinecartHopper.tick`: an enabled hopper cart pulls **one item per
    /// game tick** — no transfer cooldown; the 8-a-second hopper cadence is a
    /// block-entity affair the cart does not share. The source is the
    /// container block above the cart's head (`suckInItems` checks the cell
    /// at `y + 1`).
    ///
    /// Loose eggs can be collected when there is no container above.
    /// Other loose items are unmeasured.
    /// A double chest above reads as its own half only:
    /// the cart path does not walk segments.
    pub(super) fn tick_hopper_carts(&mut self) {
        for index in 0..self.minecarts.len() {
            let above = {
                let cart = &self.minecarts[index];
                if cart.removed || cart.locked || cart.kind != "minecraft:hopper_minecart" {
                    continue;
                }
                // `Hopper.getLevelY` for a cart is `getY() + 0.5`, and
                // `suckInItems` looks one block above that — a cart parked
                // under a top-half trapdoor still reaches the container over
                // the gap.
                Pos::new(
                    cart.pos[0].floor() as i32,
                    (cart.pos[1] + 1.5).floor() as i32,
                    cart.pos[2].floor() as i32,
                )
            };
            let above_state = self.world.get(above);
            let source = if above_state == StateId::AIR {
                None
            } else {
                self.registry
                    .descriptor(above_state)
                    .map(|descriptor| descriptor.split('[').next().unwrap_or(descriptor))
            };
            let source_block = source.and_then(crate::vanilla::container_slots).is_some();
            // With no container *block* there, `getSourceContainer` falls to
            // the entity container in that cell — a chest cart resting where
            // the block was. Never the pulling cart itself.
            let source_cart = if source_block {
                None
            } else {
                // Only the block lookup floors coordinates. The entity
                // search uses the cart's own centre and extends half a
                // block in each direction, even across a cell boundary.
                let [x, y, z] = self.minecarts[index].pos;
                let center = [x, y + 1.5, z];
                let mut found: Option<usize> = None;
                for (other, cart) in self.minecarts.iter().enumerate() {
                    if other == index || cart.removed || cart.inventory.is_none() {
                        continue;
                    }
                    let (emin, emax) = crate::minecart::cart_aabb(cart.pos);
                    let hit = (0..3).all(|axis| {
                        emin[axis] < center[axis] + 0.5 && emax[axis] > center[axis] - 0.5
                    });
                    if hit && found.is_none_or(|prev: usize| cart.id < self.minecarts[prev].id) {
                        found = Some(other);
                    }
                }
                if found.is_none() {
                    self.suck_cart_items(index, true);
                    continue;
                }
                found
            };
            let furnace = matches!(
                source,
                Some("minecraft:furnace" | "minecraft:blast_furnace" | "minecraft:smoker")
            );
            // First occupied source slot, in slot order.
            let source_stacks = match source_cart {
                Some(other) => self.minecarts[other]
                    .inventory
                    .as_ref()
                    .map(|inv| &inv.stacks),
                None => self.inventories.get(&above).map(|inv| &inv.stacks),
            };
            let Some((source_slot, id, count)) = source_stacks.and_then(|stacks| {
                stacks
                    .iter()
                    .filter(|stack| stack.count > 0)
                    // A furnace gives its output, then empty buckets.
                    .filter(|stack| match (furnace, stack.slot) {
                        (true, 0) => false,
                        (true, 1) => stack.id.ends_with("bucket"),
                        _ => true,
                    })
                    .min_by_key(|stack| if furnace { 2 - stack.slot } else { stack.slot })
                    .map(|stack| (stack.slot, stack.id.clone(), stack.count))
            }) else {
                self.suck_cart_items(index, false);
                continue;
            };
            // First cart slot that takes it: stackable or empty, one walk —
            // `HopperBlockEntity.addItem`'s loop.
            let target_slot = {
                let inv = self.minecarts[index]
                    .inventory
                    .as_ref()
                    .expect("a hopper cart always has its 5 slots");
                let mut found = None;
                for slot in 0..inv.slots.min(255) as u8 {
                    match inv.stacks.iter().find(|s| s.slot == slot && s.count > 0) {
                        None => {
                            found = Some((slot, 1));
                            break;
                        }
                        Some(stack)
                            if stack.id == id && stack.count < crate::vanilla::max_stack(&id) =>
                        {
                            found = Some((slot, stack.count + 1));
                            break;
                        }
                        Some(_) => {}
                    }
                }
                found
            };
            let Some((target_slot, new_count)) = target_slot else {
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
            let remaining = count - 1;
            match source_cart {
                Some(other) => ctx.set_cart_slot(
                    other,
                    source_slot,
                    (remaining > 0).then(|| (id.clone(), remaining)),
                ),
                None => ctx.set_inventory_slot(
                    above,
                    source_slot,
                    (remaining > 0).then(|| (id.clone(), remaining)),
                ),
            }
            if furnace {
                crate::components::Furnace::wake(&mut ctx, above);
            }
            if source == Some("minecraft:jukebox") {
                crate::components::Jukebox::take_record(&mut ctx, above);
            }
            ctx.set_cart_slot(index, target_slot, Some((id, new_count)));
            self.propagate();
        }
    }

    fn push_minecart(&mut self, id: u32, kind: String, pos: [f64; 3], vel: [f64; 3]) {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        let inventory =
            crate::minecart::cart_container_slots(&kind).map(crate::inventory::Inventory::empty);
        self.minecarts.push(crate::minecart::MinecartState {
            no_gravity: false,
            web_stuck: false,
            id,
            kind,
            pos,
            vel,
            on_ground: false,
            on_rails: false,
            removed: false,
            // Vanilla's default for an entity spawned without a `Rotation`
            // tag. The structure reader does not carry rotation, so a build
            // that means to park a cart on a stale heading cannot say so yet —
            // see `push_neighbours`, which gates on this.
            inventory,
            locked: false,
            fuse: None,
            yaw: 0.0,
            damage: 0.0,
            supporting_block: None,
            on_ground_no_blocks: false,
        });
        self.refresh_bodies();
    }

    /// Spawn an entity that is **only** a hitbox: it holds its position and
    /// takes part in every presence question, and has no physics of its own.
    ///
    /// This is what the record doors' frozen fireballs are. Caught mid-flight
    /// by a piston-and-cobweb trick, they have zero motion and no gravity, so
    /// vanilla's own physics leaves them exactly where they are — and a piston
    /// arm shoves them onto a pressure plate. Modelling them as a box that does
    /// not move is not a simplification here; it is what the game does with
    /// them.
    ///
    /// Refuses an unrecognised entity **by name** rather than inventing a
    /// hitbox for it. A wrong box silently produces a wrong door.
    pub fn spawn_frozen_entity(&mut self, kind: String, pos: [f64; 3]) -> Result<u32, String> {
        self.spawn_frozen_entity_leashed(kind, pos, false)
    }

    /// [`Simulation::spawn_frozen_entity`], recording whether the entity was
    /// authored on a leash.
    ///
    /// Separate rather than a fourth argument on the original because every
    /// existing caller means `false` and should keep saying so by saying
    /// nothing. Nothing in the simulation branches on the flag — see
    /// [`crate::entity::EntityBody::leashed`] for what it is for.
    pub fn spawn_frozen_entity_leashed(
        &mut self,
        kind: String,
        pos: [f64; 3],
        leashed: bool,
    ) -> Result<u32, String> {
        if crate::entity::entity_behaviour(&kind)
            .is_some_and(|row| row.motion() == crate::entity_kind::EntityMotion::Passenger)
        {
            return Err(format!(
                "{kind} at {pos:?} is supported only as a minecart passenger"
            ));
        }
        if crate::entity::entity_dimensions(&kind).is_none() {
            return Err(format!(
                "unknown entity {kind}: no hitbox is known for it, and guessing one \
                 would silently change the simulation. Measure it with \
                 tools/gametest/src/EntityDims.java, decide whether it stops a cart \
                 with tools/gametest/capture.sh, and add one row to \
                 vanilla::entity_table()."
            ));
        }
        let id = self.item_entities.next_id;
        self.item_entities.next_id += 1;
        self.bodies.push(crate::entity::EntityInstance {
            id,
            kind,
            physics: crate::entity::BodyPhysics::Frozen { pos },
            leashed,
        });
        self.refresh_bodies();
        Ok(id)
    }

    /// Shove entities standing in a moving piston's path — the one thing that
    /// can move an entity whose own physics are dead.
    ///
    /// This is `PistonMovingBlockEntity.moveCollidedEntities`, and the record
    /// doors are built on it: a NaN minecart ignores gravity, collisions and
    /// players, but a piston arm still displaces it, and frozen fireballs are
    /// pushed onto pressure plates by piston heads. The geometry is
    /// [`crate::piston::sweep_displacement`], fitted bit-exactly to
    /// `piston_entity.json`.
    ///
    /// **Displacement only.** Vanilla calls `entity.move(MoverType.PISTON, …)`
    /// and never touches `deltaMovement`, so a pushed cart ends the shove with
    /// exactly the velocity it started with — and a NaN cart keeps its NaN.
    /// The capture confirms all four lanes end at zero velocity.
    ///
    /// A move that is in flight but frozen outside the block-ticking bounds
    /// does not sweep, for the same reason it does not land: its block entity
    /// is not ticking.
    pub(super) fn displace_entities_by_pistons(&mut self) {
        let tick = self.tick;
        let ticking = self.ticking;
        // `pistonDeltasGameTime`: the running per-axis totals reset once a tick.
        if !self.piston_deltas.is_empty() {
            self.piston_deltas.clear();
        }
        // With no possible target or outstanding probe, the reference loop
        // only builds/discards geometry and refreshes an already-empty view.
        // Recheck live lists every pass: callbacks can introduce entities.
        if self.can_skip_piston_displacement() {
            return;
        }
        if self.moves.is_empty() {
            self.notify_piston_probes();
            return;
        }
        // Insertion order, which is what `tickBlockEntities` walks — and the
        // index rides along, because *when* another move's cell turns solid
        // depends on whether its block entity has already ticked this tick.
        let mut scratch = std::mem::take(&mut self.piston_displace_scratch);
        scratch.sweeps.clear();
        for (index, m) in self.moves.iter().enumerate() {
            if !ticking.as_ref().is_none_or(|bounds| bounds.contains(m.pos)) {
                continue;
            }
            let Some(sweep) = m.sweep else {
                continue;
            };
            let progress = match m.resolve_on.checked_sub(tick) {
                Some(2) => 0.0,
                Some(1) => crate::piston::PISTON_STEP,
                _ => continue,
            };
            scratch
                .sweeps
                .push((index, m.pos, sweep, progress, m.source_piston, m.state));
        }
        if scratch.sweeps.is_empty() {
            self.piston_displace_scratch = scratch;
            return;
        }
        if self.bodies_dirty {
            self.refresh_bodies();
        }
        let mut riders_snapshotted = false;
        let mut any_shoved = false;
        let mut cart_contact = smallvec::SmallVec::<[bool; 32]>::new();
        if self.experimental_minecarts {
            cart_contact.resize(self.minecarts.len(), false);
        }
        let mut slots: smallvec::SmallVec<[Slot; 32]> = smallvec::SmallVec::new();
        let mut boxes: smallvec::SmallVec<[crate::piston::SweptBox; 8]> = smallvec::SmallVec::new();
        let slime_state = self.registry.get("minecraft:slime_block");
        let honey_state = self.registry.get("minecraft:honey_block");
        // Persistent 3D 4x4x4 `(X, Y, Z)` spatial grid with tight dynamic
        // margins and cached `(width, height)` dims over eligible non-rider bodies.
        // Rebuilt only when entities are added/removed/restored or non-Frozen
        // bodies exist; incremental updates keep it exact across piston shoves.
        let initial_bodies_len = self.bodies.len();
        let mut use_body_grid = initial_bodies_len > 16;
        let can_reuse_grid = use_body_grid
            && scratch.grid_valid
            && scratch.grid_all_frozen
            && scratch.grid_edit_gen == self.entity_edit_gen
            && scratch.grid_bodies_len == initial_bodies_len;
        let mut grid_min_bx: i32 = scratch.grid_min_bx;
        let mut grid_last_bx: i32 = scratch.grid_last_bx;
        let mut grid_min_by: i32 = scratch.grid_min_by;
        let mut grid_last_by: i32 = scratch.grid_last_by;
        let mut grid_min_bz: i32 = scratch.grid_min_bz;
        let mut grid_last_bz: i32 = scratch.grid_last_bz;
        let mut grid_ny: usize = scratch.grid_ny;
        let mut grid_nz: usize = scratch.grid_nz;
        let mut margin_xz_lo: f64 = scratch.margin_xz_lo;
        let mut margin_xz_hi: f64 = scratch.margin_xz_hi;
        let mut margin_y_lo: f64 = scratch.margin_y_lo;
        let mut margin_y_hi: f64 = scratch.margin_y_hi;
        let mut env_min = scratch.env_min;
        let mut env_max = scratch.env_max;
        if use_body_grid && !can_reuse_grid {
            env_min = [f64::INFINITY; 3];
            env_max = [f64::NEG_INFINITY; 3];
            scratch.body_pos_cache.clear();
            scratch.body_pos_cache.resize(initial_bodies_len, [f64::NAN; 3]);
            scratch.body_bucket.clear();
            scratch.body_bucket.resize(initial_bodies_len, u32::MAX);
            scratch.body_dims.clear();
            scratch.body_dims.resize(initial_bodies_len, None);
            scratch.rider_indices.clear();
            let mut all_frozen = true;
            let mut min_bx = i32::MAX;
            let mut max_bx = i32::MIN;
            let mut min_by = i32::MAX;
            let mut max_by = i32::MIN;
            let mut min_bz = i32::MAX;
            let mut max_bz = i32::MIN;
            let mut max_half_w: f64 = 0.5;
            let mut max_h: f64 = 1.0;
            for (index, body) in self.bodies.iter().enumerate() {
                let maybe_pos = match body.physics {
                    crate::entity::BodyPhysics::Frozen { pos } => Some(pos),
                    crate::entity::BodyPhysics::Hen { pos, .. }
                    | crate::entity::BodyPhysics::Chick { pos, .. }
                    | crate::entity::BodyPhysics::Boat { pos, .. } => {
                        all_frozen = false;
                        Some(pos)
                    }
                    crate::entity::BodyPhysics::Ballistic { pos, .. }
                        if body.kind == "minecraft:armor_stand" =>
                    {
                        all_frozen = false;
                        Some(pos)
                    }
                    crate::entity::BodyPhysics::Rider { .. } => {
                        all_frozen = false;
                        scratch.rider_indices.push(index);
                        None
                    }
                    _ => {
                        all_frozen = false;
                        None
                    }
                };
                if let Some(pos) = maybe_pos {
                    scratch.body_pos_cache[index] = pos;
                    let dims = if let Some(&(mid, md, _, _)) = scratch.body_meta.get(index) {
                        if mid == body.id {
                            md
                        } else {
                            crate::entity::entity_dimensions(&body.kind)
                        }
                    } else {
                        crate::entity::entity_dimensions(&body.kind)
                    };
                    scratch.body_dims[index] = dims;
                    if let Some((w, h)) = dims {
                        max_half_w = max_half_w.max(w * 0.5);
                        max_h = max_h.max(h);
                    }
                    let bx = (pos[0].floor() as i32) >> 2;
                    let by = (pos[1].floor() as i32) >> 2;
                    let bz = (pos[2].floor() as i32) >> 2;
                    min_bx = min_bx.min(bx);
                    max_bx = max_bx.max(bx);
                    min_by = min_by.min(by);
                    max_by = max_by.max(by);
                    min_bz = min_bz.min(bz);
                    max_bz = max_bz.max(bz);
                    for a in 0..3 {
                        env_min[a] = env_min[a].min(pos[a]);
                        env_max[a] = env_max[a].max(pos[a]);
                    }
                }
            }
            margin_xz_lo = 1.0 + max_half_w + 0.05;
            margin_xz_hi = 2.0 + max_half_w + 0.05;
            margin_y_lo = 1.0 + max_h + 0.05;
            margin_y_hi = 2.05;
            let nx_raw = if min_bx <= max_bx {
                (max_bx as i64 - min_bx as i64) + 33
            } else {
                0
            };
            let ny_raw = if min_by <= max_by {
                (max_by as i64 - min_by as i64) + 5
            } else {
                0
            };
            let nz_raw = if min_bz <= max_bz {
                (max_bz as i64 - min_bz as i64) + 5
            } else {
                0
            };
            if nx_raw > 0 && ny_raw > 0 && nz_raw > 0 && nx_raw * ny_raw * nz_raw <= 32_768 {
                grid_min_bx = min_bx - 16;
                grid_min_by = min_by - 2;
                grid_min_bz = min_bz - 2;
                let nx = nx_raw as usize;
                grid_ny = ny_raw as usize;
                grid_nz = nz_raw as usize;
                grid_last_bx = (nx - 1) as i32;
                grid_last_by = (grid_ny - 1) as i32;
                grid_last_bz = (grid_nz - 1) as i32;
                let num_buckets = nx * grid_ny * grid_nz;
                if scratch.grid_buckets.len() < num_buckets {
                    scratch.grid_buckets.resize_with(num_buckets, Vec::new);
                }
                for b in &mut scratch.grid_buckets[..num_buckets] {
                    b.clear();
                }
                let words = (num_buckets + 63) >> 6;
                scratch.grid_nonempty.clear();
                scratch.grid_nonempty.resize(words, 0);
                for (index, pos) in scratch.body_pos_cache.iter().enumerate() {
                    if !pos[0].is_nan() {
                        let bx = (((pos[0].floor() as i32) >> 2) - grid_min_bx)
                            .clamp(0, grid_last_bx) as usize;
                        let by = (((pos[1].floor() as i32) >> 2) - grid_min_by)
                            .clamp(0, grid_last_by) as usize;
                        let bz = (((pos[2].floor() as i32) >> 2) - grid_min_bz)
                            .clamp(0, grid_last_bz) as usize;
                        let b = (bx * grid_ny + by) * grid_nz + bz;
                        scratch.body_bucket[index] = b as u32;
                        scratch.grid_buckets[b].push(index);
                        scratch.grid_nonempty[b >> 6] |= 1u64 << (b & 63);
                    }
                }
                scratch.grid_valid = true;
                scratch.grid_all_frozen = all_frozen;
                scratch.grid_edit_gen = self.entity_edit_gen;
                scratch.grid_bodies_len = initial_bodies_len;
                scratch.grid_min_bx = grid_min_bx;
                scratch.grid_last_bx = grid_last_bx;
                scratch.grid_min_by = grid_min_by;
                scratch.grid_last_by = grid_last_by;
                scratch.grid_min_bz = grid_min_bz;
                scratch.grid_last_bz = grid_last_bz;
                scratch.grid_ny = grid_ny;
                scratch.grid_nz = grid_nz;
                scratch.margin_xz_lo = margin_xz_lo;
                scratch.margin_xz_hi = margin_xz_hi;
                scratch.margin_y_lo = margin_y_lo;
                scratch.margin_y_hi = margin_y_hi;
            } else {
                use_body_grid = false;
                scratch.grid_valid = false;
            }
        }
        #[derive(Clone, Copy)]
        enum Slot {
            Cart(usize),
            Body(usize),
            Tnt(usize),
            Falling(usize),
            Item(usize),
        }
        // Per-tick tight envelopes across carts, TNTs, items, and all bodies so
        // distant piston sweeps reject in ~2 ns before scanning any entity list.
        let initial_carts_len = self.minecarts.len();
        let initial_tnts_len = self.tnts.len();
        let initial_items_len = self.item_entities.items.len();
        let mut carts_min = [f64::INFINITY; 3];
        let mut carts_max = [f64::NEG_INFINITY; 3];
        let mut has_carts = false;
        for cart in &self.minecarts {
            if !cart.removed {
                has_carts = true;
                for a in 0..3 {
                    carts_min[a] = carts_min[a].min(cart.pos[a]);
                    carts_max[a] = carts_max[a].max(cart.pos[a]);
                }
            }
        }
        let mut tnts_min = [f64::INFINITY; 3];
        let mut tnts_max = [f64::NEG_INFINITY; 3];
        let mut has_tnts = false;
        for tnt in &self.tnts {
            if !tnt.removed {
                has_tnts = true;
                for a in 0..3 {
                    tnts_min[a] = tnts_min[a].min(tnt.pos[a]);
                    tnts_max[a] = tnts_max[a].max(tnt.pos[a]);
                }
            }
        }
        let mut items_min = [f64::INFINITY; 3];
        let mut items_max = [f64::NEG_INFINITY; 3];
        let mut has_items = false;
        for item in &self.item_entities.items {
            if !item.removed {
                has_items = true;
                for a in 0..3 {
                    items_min[a] = items_min[a].min(item.pos[a]);
                    items_max[a] = items_max[a].max(item.pos[a]);
                }
            }
        }
        let mut all_min = [f64::INFINITY; 3];
        let mut all_max = [f64::NEG_INFINITY; 3];
        if has_carts {
            for a in 0..3 {
                all_min[a] = all_min[a].min(carts_min[a]);
                all_max[a] = all_max[a].max(carts_max[a]);
            }
        }
        if has_tnts {
            for a in 0..3 {
                all_min[a] = all_min[a].min(tnts_min[a]);
                all_max[a] = all_max[a].max(tnts_max[a]);
            }
        }
        if has_items {
            for a in 0..3 {
                all_min[a] = all_min[a].min(items_min[a]);
                all_max[a] = all_max[a].max(items_max[a]);
            }
        }
        let mut has_bodies_in_env = false;
        if use_body_grid {
            if env_min[0] <= env_max[0] {
                has_bodies_in_env = true;
                for a in 0..3 {
                    all_min[a] = all_min[a].min(env_min[a]);
                    all_max[a] = all_max[a].max(env_max[a]);
                }
            }
            for &index in &scratch.rider_indices {
                if let Some(pos) = self.body_position(&self.bodies[index]) {
                    has_bodies_in_env = true;
                    for a in 0..3 {
                        all_min[a] = all_min[a].min(pos[a]);
                        all_max[a] = all_max[a].max(pos[a]);
                    }
                }
            }
        } else {
            for body in &self.bodies {
                if let Some(pos) = self.body_position(body) {
                    has_bodies_in_env = true;
                    for a in 0..3 {
                        all_min[a] = all_min[a].min(pos[a]);
                        all_max[a] = all_max[a].max(pos[a]);
                    }
                }
            }
        }
        let all_xz_lo = if use_body_grid {
            margin_xz_lo.max(2.0)
        } else {
            2.0
        };
        let all_xz_hi = if use_body_grid {
            margin_xz_hi.max(3.0)
        } else {
            3.0
        };
        let all_y_lo = if use_body_grid {
            margin_y_lo.max(4.5)
        } else {
            4.5
        };
        let all_y_hi = if use_body_grid {
            margin_y_hi.max(3.0)
        } else {
            3.0
        };
        let has_falling = !self.item_entities.falling.is_empty();
        if !has_falling && !has_carts && !has_tnts && !has_items && !has_bodies_in_env {
            self.piston_displace_scratch = scratch;
            self.notify_piston_probes();
            return;
        }
        let sweep_count = scratch.sweeps.len();
        for sweep_idx in 0..sweep_count {
            let (shover, destination, sweep, progress, source_piston, state) =
                scratch.sweeps[sweep_idx];
            if use_body_grid && self.bodies.len() != initial_bodies_len {
                use_body_grid = false;
            }
            if self.bodies.len() != initial_bodies_len
                || self.minecarts.len() != initial_carts_len
                || self.tnts.len() != initial_tnts_len
                || self.item_entities.items.len() != initial_items_len
            {
                all_min = [f64::NEG_INFINITY; 3];
                all_max = [f64::INFINITY; 3];
                carts_min = [f64::NEG_INFINITY; 3];
                carts_max = [f64::INFINITY; 3];
                tnts_min = [f64::NEG_INFINITY; 3];
                tnts_max = [f64::INFINITY; 3];
                items_min = [f64::NEG_INFINITY; 3];
                items_max = [f64::INFINITY; 3];
                has_carts = !self.minecarts.is_empty();
                has_tnts = !self.tnts.is_empty();
                has_items = !self.item_entities.items.is_empty();
            }
            let fx = f64::from(destination.x);
            let fy = f64::from(destination.y);
            let fz = f64::from(destination.z);
            if !has_falling
                && (fx + all_xz_hi < all_min[0]
                    || fx - all_xz_lo > all_max[0]
                    || fy + all_y_hi < all_min[1]
                    || fy - all_y_lo > all_max[1]
                    || fz + all_xz_hi < all_min[2]
                    || fz - all_xz_lo > all_max[2])
            {
                continue;
            }
            let shape_built = false;
            // Carts first, followed by the other bodies including riders.
            slots.clear();
            let carts_near = has_carts
                && fx + 3.0 >= carts_min[0]
                && fx - 2.0 <= carts_max[0]
                && fy + 3.0 >= carts_min[1]
                && fy - 2.5 <= carts_max[1]
                && fz + 3.0 >= carts_min[2]
                && fz - 2.0 <= carts_max[2];
            if carts_near {
                for (index, cart) in self.minecarts.iter().enumerate() {
                    if !cart.removed {
                        let pos = cart.pos;
                        if pos[0] >= fx - 2.0
                            && pos[0] <= fx + 3.0
                            && pos[2] >= fz - 2.0
                            && pos[2] <= fz + 3.0
                            && pos[1] >= fy - 2.5
                            && pos[1] <= fy + 3.0
                        {
                            slots.push(Slot::Cart(index));
                        }
                    }
                }
            }
            let body_slot_start = slots.len();
            if use_body_grid {
                let x_lo = fx - margin_xz_lo;
                let x_hi = fx + margin_xz_hi;
                let y_lo = fy - margin_y_lo;
                let y_hi = fy + margin_y_hi;
                let z_lo = fz - margin_xz_lo;
                let z_hi = fz + margin_xz_hi;
                if x_hi >= env_min[0]
                    && x_lo <= env_max[0]
                    && y_hi >= env_min[1]
                    && y_lo <= env_max[1]
                    && z_hi >= env_min[2]
                    && z_lo <= env_max[2]
                {
                    let bx0 = (((x_lo.floor() as i32) >> 2) - grid_min_bx)
                        .clamp(0, grid_last_bx) as usize;
                    let bx1 = (((x_hi.floor() as i32) >> 2) - grid_min_bx)
                        .clamp(0, grid_last_bx) as usize;
                    let by0 = (((y_lo.floor() as i32) >> 2) - grid_min_by)
                        .clamp(0, grid_last_by) as usize;
                    let by1 = (((y_hi.floor() as i32) >> 2) - grid_min_by)
                        .clamp(0, grid_last_by) as usize;
                    let bz0 = (((z_lo.floor() as i32) >> 2) - grid_min_bz)
                        .clamp(0, grid_last_bz) as usize;
                    let bz1 = (((z_hi.floor() as i32) >> 2) - grid_min_bz)
                        .clamp(0, grid_last_bz) as usize;
                    for bx in bx0..=bx1 {
                        let x_base = bx * grid_ny;
                        for by in by0..=by1 {
                            let xy_base = (x_base + by) * grid_nz;
                            for bz in bz0..=bz1 {
                                let b = xy_base + bz;
                                if (scratch.grid_nonempty[b >> 6] >> (b & 63)) & 1 == 0 {
                                    continue;
                                }
                                let bucket = &scratch.grid_buckets[b];
                                for &index in bucket {
                                    let pos = scratch.body_pos_cache[index];
                                    if pos[0] >= x_lo
                                        && pos[0] <= x_hi
                                        && pos[2] >= z_lo
                                        && pos[2] <= z_hi
                                        && pos[1] >= y_lo
                                        && pos[1] <= y_hi
                                    {
                                        slots.push(Slot::Body(index));
                                    }
                                }
                            }
                        }
                    }
                }
                for &index in &scratch.rider_indices {
                    let body = &self.bodies[index];
                    let eligible = match body.physics {
                        crate::entity::BodyPhysics::Rider { piston_pos, .. } => {
                            if riders_snapshotted {
                                piston_pos.is_some()
                            } else {
                                self.body_position(body).is_some()
                            }
                        }
                        _ => false,
                    };
                    if eligible {
                        if let Some(pos) = self.body_position(body) {
                            if pos[0] >= fx - 2.0
                                && pos[0] <= fx + 3.0
                                && pos[2] >= fz - 2.0
                                && pos[2] <= fz + 3.0
                                && pos[1] >= fy - 4.5
                                && pos[1] <= fy + 3.0
                            {
                                slots.push(Slot::Body(index));
                            }
                        }
                    }
                }
                if slots.len() - body_slot_start > 1 {
                    slots[body_slot_start..].sort_unstable_by_key(|s| match s {
                        Slot::Body(i) => *i,
                        _ => usize::MAX,
                    });
                }
            } else {
                for (index, body) in self.bodies.iter().enumerate() {
                    let eligible = match body.physics {
                        crate::entity::BodyPhysics::Frozen { .. }
                        | crate::entity::BodyPhysics::Hen { .. }
                        | crate::entity::BodyPhysics::Chick { .. }
                        | crate::entity::BodyPhysics::Boat { .. } => true,
                        crate::entity::BodyPhysics::Rider { piston_pos, .. } => {
                            if riders_snapshotted {
                                piston_pos.is_some()
                            } else {
                                self.body_position(body).is_some()
                            }
                        }
                        crate::entity::BodyPhysics::Ballistic { .. } => {
                            body.kind == "minecraft:armor_stand"
                        }
                    };
                    if eligible {
                        if let Some(pos) = self.body_position(body) {
                            if pos[0] >= fx - 2.0
                                && pos[0] <= fx + 3.0
                                && pos[2] >= fz - 2.0
                                && pos[2] <= fz + 3.0
                                && pos[1] >= fy - 4.5
                                && pos[1] <= fy + 3.0
                            {
                                slots.push(Slot::Body(index));
                            }
                        }
                    }
                }
            }
            let tnts_near = has_tnts
                && fx + 3.0 >= tnts_min[0]
                && fx - 2.0 <= tnts_max[0]
                && fy + 3.0 >= tnts_min[1]
                && fy - 2.5 <= tnts_max[1]
                && fz + 3.0 >= tnts_min[2]
                && fz - 2.0 <= tnts_max[2];
            if tnts_near {
                for (index, tnt) in self.tnts.iter().enumerate() {
                    if !tnt.removed {
                        let pos = tnt.pos;
                        if pos[0] >= fx - 2.0
                            && pos[0] <= fx + 3.0
                            && pos[2] >= fz - 2.0
                            && pos[2] <= fz + 3.0
                            && pos[1] >= fy - 2.5
                            && pos[1] <= fy + 3.0
                        {
                            slots.push(Slot::Tnt(index));
                        }
                    }
                }
            }
            if has_falling {
                for (index, block) in self.item_entities.falling.iter().enumerate() {
                    let pos = block.pos;
                    if pos[0] >= fx - 2.0
                        && pos[0] <= fx + 3.0
                        && pos[2] >= fz - 2.0
                        && pos[2] <= fz + 3.0
                        && pos[1] >= fy - 2.5
                        && pos[1] <= fy + 3.0
                    {
                        slots.push(Slot::Falling(index));
                    }
                }
            }
            let items_near = has_items
                && fx + 3.0 >= items_min[0]
                && fx - 2.0 <= items_max[0]
                && fy + 3.0 >= items_min[1]
                && fy - 2.5 <= items_max[1]
                && fz + 3.0 >= items_min[2]
                && fz - 2.0 <= items_max[2];
            if items_near {
                for (index, item) in self.item_entities.items.iter().enumerate() {
                    if !item.removed {
                        let pos = item.pos;
                        if pos[0] >= fx - 2.0
                            && pos[0] <= fx + 3.0
                            && pos[2] >= fz - 2.0
                            && pos[2] <= fz + 3.0
                            && pos[1] >= fy - 2.5
                            && pos[1] <= fy + 3.0
                        {
                            slots.push(Slot::Item(index));
                        }
                    }
                }
            }
            if !slots.is_empty() {
            if !shape_built {
                let parts = (!self.shapes.is_empty()).then(|| self.carried_shape(state));
                crate::piston::shove_shape_with_parts_into(
                    destination,
                    sweep,
                    progress,
                    source_piston,
                    parts,
                    &mut boxes,
                );
            }
            if self.data_version == Some(3953) {
                // A loaded section visits a passenger immediately after its
                // vehicle. It may move out of the path of a later cart on
                // the same sweep. The loader assigns ids in spawn order.
                slots.sort_by_key(|slot| match slot {
                    Slot::Cart(index) => self.minecarts[*index].id,
                    Slot::Body(index) => self.bodies[*index].id,
                    Slot::Tnt(index) => self.tnts[*index].id,
                    Slot::Falling(index) => self.item_entities.falling[*index].id,
                    Slot::Item(index) => self.item_entities.items[*index].id,
                });
            }
            let is_slime_block = slime_state.is_some_and(|s| s == state);
            let mut sweep_shoved = false;
            let trace_shove = crate::diagnostics::var_os("MC_TICK_TRACE_SHOVE").is_some();
            #[derive(Clone, Copy)]
            struct CachedFrozenShove {
                min: [f64; 3],
                max: [f64; 3],
                amount: f64,
                moved: [f64; 3],
                state_gen: u64,
            }
            // Cache identical stacked non-hard-colliding Frozen body shoves
            // (e.g. 16 stacked fireballs at the exact same AABB) within one sweep.
            let mut cached_frozen_shove: Option<CachedFrozenShove> = None;
            let mut others_hint: usize = 0;
            for slot_i in 0..slots.len() {
                let slot = slots[slot_i];
                let (id, is_cart, min, max) = match &slot {
                    Slot::Cart(index) => {
                        let cart = &self.minecarts[*index];
                        let (min, max) = crate::minecart::cart_aabb(cart.pos);
                        (cart.id, true, min, max)
                    }
                    Slot::Body(index) => {
                        let body = &self.bodies[*index];
                        if use_body_grid
                            && *index < scratch.body_pos_cache.len()
                            && scratch.body_bucket[*index] != u32::MAX
                        {
                            let pos = scratch.body_pos_cache[*index];
                            let Some(dims) = scratch.body_dims[*index] else {
                                continue;
                            };
                            let (min, max) = crate::entity::box_at(dims, pos);
                            (body.id, false, min, max)
                        } else {
                            let Some(pos) = self.body_position(body) else {
                                continue;
                            };
                            let Some((min, max)) = body.bounds(pos) else {
                                continue;
                            };
                            (body.id, false, min, max)
                        }
                    }
                    Slot::Tnt(index) => {
                        let tnt = &self.tnts[*index];
                        let (min, max) = crate::explosion::tnt_aabb(tnt.pos);
                        (tnt.id, false, min, max)
                    }
                    Slot::Falling(index) => {
                        let block = &self.item_entities.falling[*index];
                        let (min, max) = block.bounds();
                        (block.id, false, min, max)
                    }
                    Slot::Item(index) => {
                        let item = &self.item_entities.items[*index];
                        let (min, max) = crate::entity::item_aabb(item.pos);
                        (item.id, false, min, max)
                    }
                };
                // Fast path for identical stacked Frozen non-hard-colliding bodies
                // in the same sweep (zero redundant `shove`/`collide_move_among`/`notify_entity_inside`).
                if !trace_shove
                    && !self.has_hard_colliding_bodies
                    && (sweep.extending || !source_piston)
                {
                    if let (
                        Slot::Body(index),
                        Some(CachedFrozenShove {
                            min: cmin,
                            max: cmax,
                            amount: camount,
                            moved: cmoved,
                            state_gen: cgen,
                        }),
                    ) = (slot, cached_frozen_shove)
                    {
                        if min == cmin
                            && max == cmax
                            && self.world.state_gen() == cgen
                            && matches!(
                                self.bodies[index].physics,
                                crate::entity::BodyPhysics::Frozen { .. }
                            )
                        {
                            let distance = crate::piston::moved_shape_displacement(
                                &boxes,
                                sweep.travel,
                                min,
                                max,
                            );
                            let amount = distance
                                .and_then(|d| self.limit_piston_movement(id, sweep.travel, d));
                            if amount == Some(camount) {
                                sweep_shoved = true;
                                if let crate::entity::BodyPhysics::Frozen { pos } =
                                    &mut self.bodies[index].physics
                                {
                                    for axis in 0..3 {
                                        pos[axis] += cmoved[axis];
                                        all_min[axis] = all_min[axis].min(pos[axis]);
                                        all_max[axis] = all_max[axis].max(pos[axis]);
                                    }
                                    if use_body_grid
                                        && index < scratch.body_pos_cache.len()
                                        && scratch.body_bucket[index] != u32::MAX
                                    {
                                        let new_pos = *pos;
                                        scratch.body_pos_cache[index] = new_pos;
                                        for a in 0..3 {
                                            env_min[a] = env_min[a].min(new_pos[a]);
                                            env_max[a] = env_max[a].max(new_pos[a]);
                                        }
                                        let bx = (((new_pos[0].floor() as i32) >> 2) - grid_min_bx)
                                            .clamp(0, grid_last_bx)
                                            as usize;
                                        let by = (((new_pos[1].floor() as i32) >> 2) - grid_min_by)
                                            .clamp(0, grid_last_by)
                                            as usize;
                                        let bz = (((new_pos[2].floor() as i32) >> 2) - grid_min_bz)
                                            .clamp(0, grid_last_bz)
                                            as usize;
                                        let new_b = (bx * grid_ny + by) * grid_nz + bz;
                                        let old_b = scratch.body_bucket[index] as usize;
                                        if new_b != old_b {
                                            if let Some(p) = scratch.grid_buckets[old_b]
                                                .iter()
                                                .position(|&i| i == index)
                                            {
                                                scratch.grid_buckets[old_b].swap_remove(p);
                                            }
                                            if scratch.grid_buckets[old_b].is_empty() {
                                                scratch.grid_nonempty[old_b >> 6] &=
                                                    !(1u64 << (old_b & 63));
                                            }
                                            scratch.grid_buckets[new_b].push(index);
                                            scratch.grid_nonempty[new_b >> 6] |=
                                                1u64 << (new_b & 63);
                                            scratch.body_bucket[index] = new_b as u32;
                                        }
                                    }
                                }
                                if cmoved.iter().any(|&d| d != 0.0) {
                                    let nmin = [
                                        min[0] + cmoved[0],
                                        min[1] + cmoved[1],
                                        min[2] + cmoved[2],
                                    ];
                                    let nmax = [
                                        max[0] + cmoved[0],
                                        max[1] + cmoved[1],
                                        max[2] + cmoved[2],
                                    ];
                                    let others = &mut self.item_entities.others;
                                    if others.get(others_hint).is_some_and(|b| b.id == id) {
                                        others[others_hint].min = nmin;
                                        others[others_hint].max = nmax;
                                        others_hint += 1;
                                    } else if let Some(s) = others.iter().position(|b| b.id == id) {
                                        others[s].min = nmin;
                                        others[s].max = nmax;
                                        others_hint = s + 1;
                                    }
                                }
                                continue;
                            }
                        }
                    }
                }
                // `moveCollidedEntities`: the shape's swept slabs, max
                // penetration, capped at the step plus the overshoot.
                let Some(distance) =
                    crate::piston::moved_shape_displacement(&boxes, sweep.travel, min, max)
                else {
                    continue;
                };
                if !riders_snapshotted {
                    // Snapshot absolute rider positions right before the first
                    // actual shove so moving a vehicle never drags its rider.
                    for index in 0..self.bodies.len() {
                        if matches!(
                            self.bodies[index].physics,
                            crate::entity::BodyPhysics::Rider { .. }
                        ) {
                            let pos = self.body_position(&self.bodies[index]);
                            if let crate::entity::BodyPhysics::Rider { piston_pos, .. } =
                                &mut self.bodies[index].physics
                            {
                                *piston_pos = pos;
                            }
                        }
                    }
                    riders_snapshotted = true;
                }
                sweep_shoved = true;
                if trace_shove {
                    eprintln!(
                        "t{tick} SHOVE id={id} cart={is_cart} dest={destination:?} \
                         sweep={sweep:?} progress={progress} src={source_piston} \
                         dist={distance} min={min:?}",
                    );
                }
                let mut current = (min, max);
                let mut last_moved = [0.0; 3];
                let mut last_had_inside = true;
                let mut apply = |sim: &mut Self, from: ([f64; 3], [f64; 3]), travel: Dir, amount| {
                    let Some(amount) = amount else {
                        // When the piston cap swallows a second shove, Entity.move
                        // returns without updating the collision flags. The outer
                        // 24w33a AbstractMinecart.move still checks those flags.
                        if let Slot::Cart(i) = slot {
                            if sim.experimental_minecarts && cart_contact[i] {
                                crate::minecart::experimental_contact(&mut sim.minecarts, i);
                            }
                        }
                        return from;
                    };
                    let amount = if let Slot::Cart(i) = slot {
                        let cart = &mut sim.minecarts[i];
                        if std::mem::take(&mut cart.web_stuck) {
                            cart.vel = [0.0; 3];
                            amount * crate::entity::WEB_MULTIPLIER[travel.axis() as usize]
                        } else {
                            amount
                        }
                    } else {
                        amount
                    };
                    let moved = sim.shove(
                        from.0,
                        from.1,
                        travel,
                        amount,
                        id,
                        is_cart,
                        (shover, sweep.travel),
                        &mut scratch.shove_obstacles,
                    );
                    last_moved = moved;
                    if trace_shove {
                        eprintln!(
                            "        APPLY id={id} travel={travel:?} asked={amount} moved={moved:?}"
                        );
                    }
                    let mut nmin = from.0;
                    let mut nmax = from.1;
                    for axis in 0..3 {
                        nmin[axis] += moved[axis];
                        nmax[axis] += moved[axis];
                    }
                    match &slot {
                        Slot::Cart(index) => {
                            let cart = &mut sim.minecarts[*index];
                            let mut collision = false;
                            // Entity.move updates ground contact even for a horizontal
                            // piston shove. A blocked move kills the clipped velocity.
                            if !sim.shapes.is_empty() {
                                let (x, y, z) = travel.delta();
                                let axis = travel.axis() as usize;
                                let requested = f64::from([x, y, z][axis]) * amount;
                                let hit = if axis == 1 {
                                    moved[axis] != requested
                                } else {
                                    (moved[axis] - requested).abs() >= 1e-5
                                };
                                collision = hit;
                                cart.on_ground = axis == 1 && requested < 0.0 && hit;
                                if hit {
                                    cart.vel[axis] *= 0.0;
                                }
                            }
                            for axis in 0..3 {
                                let offset = if sim.shapes.is_empty() {
                                    0.0
                                } else {
                                    sim.physics_origin[axis]
                                };
                                cart.pos[axis] = (cart.pos[axis] + offset + moved[axis]) - offset;
                                carts_min[axis] = carts_min[axis].min(cart.pos[axis]);
                                carts_max[axis] = carts_max[axis].max(cart.pos[axis]);
                                all_min[axis] = all_min[axis].min(cart.pos[axis]);
                                all_max[axis] = all_max[axis].max(cart.pos[axis]);
                            }
                            if !sim.shapes.is_empty() {
                                let factor = crate::collision::cart_speed_factor(
                                    &sim.world,
                                    &sim.shapes,
                                    &sim.solidity,
                                    cart.pos,
                                    cart.on_ground,
                                    |cell| {
                                        // Earlier piston block entities that just
                                        // finished step two have a landed shape.
                                        sim.moves[..shover].iter().find_map(|m| {
                                            (m.pos == cell && m.sweep.is_some() && m.resolve_on == tick + 1)
                                                .then_some(m.state)
                                        })
                                    },
                                );
                                cart.vel[0] *= factor;
                                cart.vel[2] *= factor;
                            }
                            cart.web_stuck = crate::minecart::touches_cobweb(cart.pos, |cell| {
                                sim.webs.get(sim.world.get(cell).raw() as usize).copied().unwrap_or(false)
                            });
                            if is_slime_block {
                                let (dx, dy, dz) = travel.delta();
                                let axis = travel.axis() as usize;
                                let mut v = cart.vel;
                                v[axis] = f64::from([dx, dy, dz][axis]);
                                if v.iter().all(|c| c.is_finite()) {
                                    cart.vel = v;
                                }
                            }
                            if sim.experimental_minecarts {
                                cart_contact[*index] = collision;
                                if collision {
                                    crate::minecart::experimental_contact(&mut sim.minecarts, *index);
                                }
                            }
                        }
                        Slot::Body(index) => {
                            // Slime flings what it hits. A shove clipped by a block
                            // then cancels the velocity along it, a fall's as well.
                            if sim.bodies[*index].kind == "minecraft:armor_stand" {
                                if let crate::entity::BodyPhysics::Ballistic { vel, .. } =
                                    &mut sim.bodies[*index].physics
                                {
                                    let (dx, dy, dz) = travel.delta();
                                    let axis = travel.axis() as usize;
                                    if is_slime_block {
                                        vel[axis] = f64::from([dx, dy, dz][axis]);
                                    }
                                    let clipped = if axis == 1 {
                                        moved[1].abs() != amount
                                    } else {
                                        amount - moved[axis].abs() >= 1e-5
                                    };
                                    if clipped {
                                        vel[axis] *= 0.0;
                                    }
                                }
                            }
                            if let crate::entity::BodyPhysics::Frozen { pos }
                            | crate::entity::BodyPhysics::Hen { pos, .. }
                            | crate::entity::BodyPhysics::Chick { pos, .. }
                            | crate::entity::BodyPhysics::Ballistic { pos, .. }
                            | crate::entity::BodyPhysics::Boat { pos, .. }
                            | crate::entity::BodyPhysics::Rider {
                                piston_pos: Some(pos),
                                ..
                            } = &mut sim.bodies[*index].physics
                            {
                                for axis in 0..3 {
                                    pos[axis] += moved[axis];
                                    all_min[axis] = all_min[axis].min(pos[axis]);
                                    all_max[axis] = all_max[axis].max(pos[axis]);
                                }
                                if use_body_grid
                                    && *index < scratch.body_pos_cache.len()
                                    && scratch.body_bucket[*index] != u32::MAX
                                {
                                    let new_pos = *pos;
                                    scratch.body_pos_cache[*index] = new_pos;
                                    for a in 0..3 {
                                        env_min[a] = env_min[a].min(new_pos[a]);
                                        env_max[a] = env_max[a].max(new_pos[a]);
                                    }
                                    let bx = (((new_pos[0].floor() as i32) >> 2) - grid_min_bx)
                                        .clamp(0, grid_last_bx) as usize;
                                    let by = (((new_pos[1].floor() as i32) >> 2) - grid_min_by)
                                        .clamp(0, grid_last_by) as usize;
                                    let bz = (((new_pos[2].floor() as i32) >> 2) - grid_min_bz)
                                        .clamp(0, grid_last_bz) as usize;
                                    let new_b = (bx * grid_ny + by) * grid_nz + bz;
                                    let old_b = scratch.body_bucket[*index] as usize;
                                    if new_b != old_b {
                                        if let Some(p) = scratch.grid_buckets[old_b]
                                            .iter()
                                            .position(|&i| i == *index)
                                        {
                                            scratch.grid_buckets[old_b].swap_remove(p);
                                        }
                                        if scratch.grid_buckets[old_b].is_empty() {
                                            scratch.grid_nonempty[old_b >> 6] &=
                                                !(1u64 << (old_b & 63));
                                        }
                                        scratch.grid_buckets[new_b].push(*index);
                                        scratch.grid_nonempty[new_b >> 6] |=
                                            1u64 << (new_b & 63);
                                        scratch.body_bucket[*index] = new_b as u32;
                                    }
                                }
                            }
                        }
                        Slot::Tnt(index) => {
                            let tnt = &mut sim.tnts[*index];
                            for (a, (p, &m)) in tnt.pos.iter_mut().zip(&moved).enumerate() {
                                *p += m;
                                tnts_min[a] = tnts_min[a].min(*p);
                                tnts_max[a] = tnts_max[a].max(*p);
                                all_min[a] = all_min[a].min(*p);
                                all_max[a] = all_max[a].max(*p);
                            }
                            if is_slime_block {
                                let (dx, dy, dz) = travel.delta();
                                let axis = travel.axis() as usize;
                                tnt.vel[axis] = f64::from([dx, dy, dz][axis]);
                            }
                        }
                        Slot::Falling(index) => {
                            let block = &mut sim.item_entities.falling[*index];
                            for (a, (p, &m)) in block.pos.iter_mut().zip(&moved).enumerate() {
                                *p += m;
                                all_min[a] = all_min[a].min(*p);
                                all_max[a] = all_max[a].max(*p);
                            }
                            if is_slime_block {
                                let (dx, dy, dz) = travel.delta();
                                let axis = travel.axis() as usize;
                                block.vel[axis] = f64::from([dx, dy, dz][axis]);
                            }
                            sim.bodies_dirty = true;
                        }
                        Slot::Item(index) => {
                            let item = &mut sim.item_entities.items[*index];
                            let (dx, dy, dz) = travel.delta();
                            let axis = travel.axis() as usize;
                            let requested = f64::from([dx, dy, dz][axis]) * amount;
                            let hit = moved[axis] != requested;
                            item.on_ground = axis == 1 && requested < 0.0 && hit;
                            for (a, (p, &m)) in item.pos.iter_mut().zip(&moved).enumerate() {
                                *p += m;
                                items_min[a] = items_min[a].min(*p);
                                items_max[a] = items_max[a].max(*p);
                                all_min[a] = all_min[a].min(*p);
                                all_max[a] = all_max[a].max(*p);
                            }
                            if is_slime_block {
                                item.vel[axis] = f64::from([dx, dy, dz][axis]);
                            }
                        }
                    }
                    // `moveEntityByPiston` ends with `applyEffectsFromBlocks`:
                    // `entityInside` fires the moment the entity lands, within
                    // the same block-entity tick — which is how the record
                    // door's plate presses on the very tick the drag delivers
                    // its fireball, and why it counts 1 and not 2: the second
                    // fireball has not moved yet when the first one is counted.
                    // The body view is updated to this entity's new box only,
                    // leaving everyone else where this instant has them.
                    if moved.iter().any(|&d| d != 0.0) {
                        last_had_inside = sim.notify_shoved(id, nmin, nmax, &mut others_hint);
                    } else {
                        last_had_inside = false;
                    }
                    (nmin, nmax)
                };
                let amount = self.limit_piston_movement(id, sweep.travel, distance);
                current = apply(self, current, sweep.travel, amount);
                // `fixEntityWithinPistonBase`: after every shove by a retracting
                // source piston, an entity still overlapping the piston's own
                // full cell is pushed back out of it, against the head's travel.
                // The box the drag reached is a real intermediate the fix takes
                // back, and `entityInside` has already fired at it above — that
                // transient is what presses the record door's plates.
                if !sweep.extending && source_piston {
                    if let Some(fix) = crate::piston::base_fix_displacement(
                        destination,
                        sweep.travel,
                        current.0,
                        current.1,
                    ) {
                        let out = sweep.travel.opposite();
                        let amount = self.limit_piston_movement(id, out, fix);
                        apply(self, current, out, amount);
                    }
                } else if !last_had_inside && !self.has_hard_colliding_bodies {
                    if let (Slot::Body(index), Some(amt)) = (slot, amount) {
                        if matches!(
                            self.bodies[index].physics,
                            crate::entity::BodyPhysics::Frozen { .. }
                        ) {
                            cached_frozen_shove = Some(CachedFrozenShove {
                                min,
                                max,
                                amount: amt,
                                moved: last_moved,
                                state_gen: self.world.state_gen(),
                            });
                        }
                    }
                }
            }
            if sweep_shoved {
                any_shoved = true;
                if self.bodies_dirty {
                    self.refresh_bodies();
                }
            }
            } // end if !slots.is_empty()
            // Vanilla `PistonMovingBlockEntity.moveStuckEntities`: a horizontally
            // moving `minecraft:honey_block` carries on-ground entities standing on
            // (or within 0.500001 blocks above) its top face by exactly `PISTON_STEP`.
            if (carts_near || tnts_near || items_near || !self.bodies.is_empty())
                && honey_state.is_some_and(|h| h == state)
                && sweep.travel.axis() != 1
            {
                let (tdx, _tdy, tdz) = sweep.travel.delta();
                let shift = progress - 1.0;
                let smin = [
                    fx + f64::from(tdx) * shift,
                    fy + 0.9375,
                    fz + f64::from(tdz) * shift,
                ];
                let smax = [
                    fx + 1.0 + f64::from(tdx) * shift,
                    fy + 1.5000010000000001,
                    fz + 1.0 + f64::from(tdz) * shift,
                ];
                let aabb_hits = |amin: [f64; 3], amax: [f64; 3]| -> bool {
                    amin[0] < smax[0]
                        && amax[0] > smin[0]
                        && amin[1] < smax[1]
                        && amax[1] > smin[1]
                        && amin[2] < smax[2]
                        && amax[2] > smin[2]
                };
                let rides = |pos: [f64; 3]| {
                    pos[0] >= smin[0] && pos[0] <= smax[0] && pos[2] >= smin[2] && pos[2] <= smax[2]
                };
                let mut stuck_moved = false;
                if carts_near {
                for ci in 0..self.minecarts.len() {
                    if self.minecarts[ci].removed || !self.minecarts[ci].on_ground {
                        continue;
                    }
                    let pos = self.minecarts[ci].pos;
                    if pos[0] < smin[0] || pos[0] > smax[0] || pos[2] < smin[2] || pos[2] > smax[2]
                    {
                        continue;
                    }
                    let (min, max) = crate::minecart::cart_aabb(pos);
                    if !aabb_hits(min, max) {
                        continue;
                    }
                    let id = self.minecarts[ci].id;
                    if let Some(amount) =
                        self.limit_piston_movement(id, sweep.travel, crate::piston::PISTON_STEP)
                    {
                        let moved = self.shove(
                            min,
                            max,
                            sweep.travel,
                            amount,
                            id,
                            true,
                            (shover, sweep.travel),
                            &mut scratch.shove_obstacles,
                        );
                        if moved.iter().any(|&d| d != 0.0) {
                            for (a, (p, &m)) in
                                self.minecarts[ci].pos.iter_mut().zip(&moved).enumerate()
                            {
                                *p += m;
                                carts_min[a] = carts_min[a].min(*p);
                                carts_max[a] = carts_max[a].max(*p);
                                all_min[a] = all_min[a].min(*p);
                                all_max[a] = all_max[a].max(*p);
                            }
                            let nmin = [min[0] + moved[0], min[1] + moved[1], min[2] + moved[2]];
                            let nmax = [max[0] + moved[0], max[1] + moved[1], max[2] + moved[2]];
                            let mut hint = 0;
                            self.notify_shoved(id, nmin, nmax, &mut hint);
                            stuck_moved = true;
                        }
                    }
                }
                }
                if tnts_near {
                for ti in 0..self.tnts.len() {
                    if self.tnts[ti].removed {
                        continue;
                    }
                    let pos = self.tnts[ti].pos;
                    if pos[0] < smin[0] || pos[0] > smax[0] || pos[2] < smin[2] || pos[2] > smax[2]
                    {
                        continue;
                    }
                    let (min, max) = crate::explosion::tnt_aabb(pos);
                    if !aabb_hits(min, max) {
                        continue;
                    }
                    let id = self.tnts[ti].id;
                    if let Some(amount) =
                        self.limit_piston_movement(id, sweep.travel, crate::piston::PISTON_STEP)
                    {
                        let moved = self.shove(
                            min,
                            max,
                            sweep.travel,
                            amount,
                            id,
                            false,
                            (shover, sweep.travel),
                            &mut scratch.shove_obstacles,
                        );
                        if moved.iter().any(|&d| d != 0.0) {
                            for (a, (p, &m)) in
                                self.tnts[ti].pos.iter_mut().zip(&moved).enumerate()
                            {
                                *p += m;
                                tnts_min[a] = tnts_min[a].min(*p);
                                tnts_max[a] = tnts_max[a].max(*p);
                                all_min[a] = all_min[a].min(*p);
                                all_max[a] = all_max[a].max(*p);
                            }
                            stuck_moved = true;
                        }
                    }
                }
                }
                if items_near {
                    for index in 0..self.item_entities.items.len() {
                        let item = &self.item_entities.items[index];
                        let (id, pos) = (item.id, item.pos);
                        let (min, max) = crate::entity::item_aabb(pos);
                        if item.removed || !item.on_ground || !rides(pos) || !aabb_hits(min, max) {
                            continue;
                        }
                        let Some(moved) =
                            self.carry_on_honey(id, min, max, (shover, sweep.travel), &mut scratch)
                        else {
                            continue;
                        };
                        let item = &mut self.item_entities.items[index];
                        // `Entity.move` finds no floor in a sideways move.
                        item.on_ground = false;
                        for (a, (p, &m)) in item.pos.iter_mut().zip(&moved).enumerate() {
                            *p += m;
                            items_min[a] = items_min[a].min(*p);
                            items_max[a] = items_max[a].max(*p);
                            all_min[a] = all_min[a].min(*p);
                            all_max[a] = all_max[a].max(*p);
                        }
                        stuck_moved = true;
                    }
                }
                for index in 0..self.bodies.len() {
                    let body = &self.bodies[index];
                    let crate::entity::BodyPhysics::Ballistic { pos, on_ground: true, .. } =
                        body.physics
                    else {
                        continue;
                    };
                    let Some((min, max)) = body.bounds(pos) else {
                        continue;
                    };
                    if body.kind != "minecraft:armor_stand" || !rides(pos) || !aabb_hits(min, max) {
                        continue;
                    }
                    let id = body.id;
                    let Some(moved) =
                        self.carry_on_honey(id, min, max, (shover, sweep.travel), &mut scratch)
                    else {
                        continue;
                    };
                    if let crate::entity::BodyPhysics::Ballistic { pos, on_ground, .. } =
                        &mut self.bodies[index].physics
                    {
                        *on_ground = false;
                        for (a, (p, &m)) in pos.iter_mut().zip(&moved).enumerate() {
                            *p += m;
                            all_min[a] = all_min[a].min(*p);
                            all_max[a] = all_max[a].max(*p);
                        }
                    }
                    // The grid still holds the stand where it was.
                    use_body_grid = false;
                    stuck_moved = true;
                }
                if stuck_moved {
                    any_shoved = true;
                    if self.bodies_dirty {
                        self.refresh_bodies();
                    }
                }
            }
        }
        scratch.env_min = env_min;
        scratch.env_max = env_max;
        if !use_body_grid {
            scratch.grid_valid = false;
        }
        self.piston_displace_scratch = scratch;
        if any_shoved || self.bodies_dirty {
            self.refresh_bodies();
        }
        if self.piston_displace_scratch.grid_valid
            && self.piston_displace_scratch.grid_bodies_len == self.bodies.len()
        {
            // Keep our incrementally-maintained spatial grid valid across the
            // entity_edit_gen bump that `refresh_bodies` just performed.
            self.piston_displace_scratch.grid_edit_gen = self.entity_edit_gen;
        }
        self.notify_piston_probes();
    }

    /// `moveStuckEntities` for the box `min..max` of entity `id`: half a block
    /// along with the honey, as far as there is room. `None` if it stays put.
    fn carry_on_honey(
        &mut self,
        id: u32,
        min: [f64; 3],
        max: [f64; 3],
        shover: (usize, Dir),
        scratch: &mut super::PistonDisplaceScratch,
    ) -> Option<[f64; 3]> {
        let amount = self.limit_piston_movement(id, shover.1, crate::piston::PISTON_STEP)?;
        let obstacles = &mut scratch.shove_obstacles;
        let moved = self.shove(min, max, shover.1, amount, id, false, shover, obstacles);
        let nmin = [min[0] + moved[0], min[1] + moved[1], min[2] + moved[2]];
        let nmax = [max[0] + moved[0], max[1] + moved[1], max[2] + moved[2]];
        self.notify_shoved(id, nmin, nmax, &mut 0);
        Some(moved)
    }

    #[inline]
    pub(super) fn can_skip_piston_displacement(&self) -> bool {
        self.minecarts.is_empty()
            && self.bodies.is_empty()
            && self.item_entities.items.is_empty()
            && self.item_entities.others.is_empty()
            && self.tnts.is_empty()
            && self.item_entities.falling.is_empty()
            && self.piston_probes.is_empty()
    }

    pub(super) fn take_due_moves(&mut self) -> Vec<PendingMove> {
        let mut due = std::mem::take(&mut self.moving_phase_scratch.due);
        debug_assert!(due.is_empty());
        if self.moves.is_empty() {
            return due;
        }
        let tick = self.tick;
        let ticking = self.ticking;
        if ticking.is_none() {
            let mut any_ready = false;
            let mut all_ready = true;
            for m in &self.moves {
                if m.resolve_on <= tick {
                    any_ready = true;
                } else {
                    all_ready = false;
                }
            }
            if !any_ready {
                return due;
            }
            if all_ready {
                std::mem::swap(&mut self.moves, &mut due);
                self.world.move_pos_invalidate();
                return due;
            }
        }
        // Stable extraction finishes before any callback. A callback can
        // inspect, clear or append moves without touching this phase's snapshot.
        self.moves.retain(|m| {
            let ready = m.resolve_on <= tick
                && ticking.as_ref().is_none_or(|bounds| bounds.contains(m.pos));
            if ready { due.push(*m); }
            !ready
        });
        if !due.is_empty() {
            self.world.move_pos_invalidate();
        }
        due
    }

    /// `Entity.limitPistonMovement` + `applyPistonMovementRestriction`: clamp
    /// this tick's running piston displacement to ±0.51 per axis and zero a
    /// residual under 1e-5.
    ///
    /// `distance` is nonnegative along `travel`; the return value is too, and
    /// `None` means the move is swallowed entirely (`Vec3.ZERO`). The
    /// accumulator records what was *asked*, not what collision later grants —
    /// vanilla runs this at the top of `Entity.move`, before `collide`.
    fn limit_piston_movement(
        &mut self,
        id: u32,
        travel: crate::pos::Dir,
        distance: f64,
    ) -> Option<f64> {
        let (dx, dy, dz) = travel.delta();
        let axis = if dx != 0 {
            0
        } else if dy != 0 {
            1
        } else {
            2
        };
        let sign = f64::from([dx, dy, dz][axis]);
        let acc = self.piston_deltas.entry(id).or_insert([0.0; 3]);
        let requested = sign * distance;
        let clamped = (requested + acc[axis]).clamp(
            -crate::piston::PISTON_MAX_STEP,
            crate::piston::PISTON_MAX_STEP,
        );
        let amount = clamped - acc[axis];
        acc[axis] = clamped;
        if amount.abs() <= f64::from(1.0e-5f32) {
            return None;
        }
        Some(amount * sign)
    }

    /// `applyEffectsFromBlocks` for one piston-moved entity: update its view
    /// box to where the move just put it and fire `entityInside` there.
    ///
    /// The view is *advanced*, not swapped and restored: the entity really is
    /// at the new box now, and anything counting bodies mid-tick — a weighted
    /// plate pressed by the first of two stacked fireballs — must see exactly
    /// this instant's arrangement, later movers still at their old boxes.
    fn notify_shoved(&mut self, id: u32, min: [f64; 3], max: [f64; 3], hint: &mut usize) -> bool {
        let others = &mut self.item_entities.others;
        if others.get(*hint).is_some_and(|b| b.id == id) {
            others[*hint].min = min;
            others[*hint].max = max;
            *hint += 1;
        } else if let Some(slot) = others.iter().position(|b| b.id == id) {
            others[slot].min = min;
            others[slot].max = max;
            *hint = slot + 1;
        }
        self.notify_entity_inside(min, max)
    }

    /// Fire `entityInside` at each intermediate box a piston carried an entity
    /// through this tick.
    ///
    /// This is `Entity.move(MoverType.PISTON, …)` running `applyEffectsFromBlocks`
    /// at the far end of the shove, inside `tickBlockEntities`, before the step's
    /// correction pulls the entity back. The body view is pointed at the probe
    /// box for the duration so that a plate *counts* the entity there and not in
    /// two places at once — `piston_plate_clip` reads `power=1`, never 2 — and
    /// restored from the authoritative lists afterwards.
    fn notify_piston_probes(&mut self) {
        let probes = std::mem::take(&mut self.piston_probes);
        for (id, min, max) in probes {
            let Some(slot) = self.item_entities.others.iter().position(|b| b.id == id) else {
                continue;
            };
            let settled = (
                self.item_entities.others[slot].min,
                self.item_entities.others[slot].max,
            );
            self.item_entities.others[slot].min = min;
            self.item_entities.others[slot].max = max;
            self.notify_entity_inside(min, max);
            // `notify_entity_inside` can move blocks, which rebuilds the view.
            if let Some(slot) = self.item_entities.others.iter().position(|b| b.id == id) {
                self.item_entities.others[slot].min = settled.0;
                self.item_entities.others[slot].max = settled.1;
            }
        }
    }

    /// `entityInside` for every cell one box overlaps.
    /// Returns `true` if any overlapped cell had `FLAG_HAS_ENTITY_INSIDE`.
    pub(super) fn notify_entity_inside(&mut self, emin: [f64; 3], emax: [f64; 3]) -> bool {
        if !self.behaviours.any_entity_inside {
            return false;
        }
        let mut cells: smallvec::SmallVec<[Pos; 8]> = smallvec::SmallVec::new();
        for x in (emin[0].floor() as i32)..=(emax[0].floor() as i32) {
            for y in (emin[1].floor() as i32)..=(emax[1].floor() as i32) {
                for z in (emin[2].floor() as i32)..=(emax[2].floor() as i32) {
                    let cell = Pos::new(x, y, z);
                    let state = self.world.get(cell);
                    if state != StateId::AIR
                        && self.behaviours.flags_of(state) & crate::behaviour::FLAG_HAS_ENTITY_INSIDE
                            != 0
                    {
                        cells.push(cell);
                    }
                }
            }
        }
        if cells.is_empty() {
            return false;
        }
        for cell in cells {
            let state = self.world.get(cell);
            if state == StateId::AIR {
                continue;
            }
            if self.behaviours.flags_of(state) & crate::behaviour::FLAG_HAS_ENTITY_INSIDE == 0 {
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
        true
    }

    /// One `moveEntityByPiston`: displace a box `distance` along `travel`,
    /// clipped by whatever is in the way.
    ///
    /// Vanilla's is `entity.move(MoverType.PISTON, …)`, which collides against
    /// blocks and other entities like any other move — the NOCLIP flag exempts
    /// only moving blocks travelling the shove's own way, which is why the
    /// stroke's own blocks do not wall their cargo in.
    ///
    /// **Which bodies stop the entity depends on who is being shoved.**
    /// `Entity.collide` asks `getEntityCollisions`, whose predicate is
    /// `source.canCollideWith(other)` — and `AbstractMinecart` overrides it to
    /// the vehicle rule `other.canBeCollidedWith() || other.isPushable()`,
    /// which is [`crate::entity::blocks_a_cart`]'s measured table, while every
    /// other entity keeps `Entity`'s default of `other.canBeCollidedWith()`
    /// alone — true for a boat, false for a blaze, a cart, a villager and every
    /// fireball. So a piston-shoved cart is stopped by a blaze, and a
    /// piston-shoved fireball passes straight through one. The record 3x3 door
    /// depends on the second half: its dragon fireballs return east *through*
    /// the blaze wall its nan carts are seating.
    ///
    /// The block clipping **is** measured, and it was the last thing holding the
    /// record 3x3 door shut — see [`Simulation::blocks_in_flight`] for the
    /// surface that does it and the capture that pins it, and
    /// [`Simulation::retracting_base_boxes`] for the 12/16 slab a retracting
    /// piston's own square keeps solid.
    #[allow(clippy::too_many_arguments)]
    fn shove(
        &self,
        min: [f64; 3],
        max: [f64; 3],
        travel: crate::pos::Dir,
        distance: f64,
        moving_id: u32,
        moving_is_cart: bool,
        shover: (usize, Dir),
        obstacles: &mut Vec<([f64; 3], [f64; 3])>,
    ) -> [f64; 3] {
        let (dx, dy, dz) = travel.delta();
        let movement = [
            f64::from(dx) * distance,
            f64::from(dy) * distance,
            f64::from(dz) * distance,
        ];
        // Swept AABB of the shoved entity — obstacles outside this envelope
        // cannot clip the movement on any axis.
        let smin = [
            min[0].min(min[0] + movement[0]) - 1e-4,
            min[1].min(min[1] + movement[1]) - 1e-4,
            min[2].min(min[2] + movement[2]) - 1e-4,
        ];
        let smax = [
            max[0].max(max[0] + movement[0]) + 1e-4,
            max[1].max(max[1] + movement[1]) + 1e-4,
            max[2].max(max[2] + movement[2]) + 1e-4,
        ];
        obstacles.clear();
        // A vehicle and its passenger never stop each other. Their boxes
        // normally overlap but a previous piston shove may have split them.
        if moving_is_cart || self.has_hard_colliding_bodies {
            let attached = if self.has_riders {
                self.bodies.iter().find_map(|body| match body.physics {
                    crate::entity::BodyPhysics::Rider { vehicle, .. } if vehicle == moving_id => {
                        Some(body.id)
                    }
                    crate::entity::BodyPhysics::Rider { vehicle, .. } if body.id == moving_id => {
                        Some(vehicle)
                    }
                    _ => None,
                })
            } else {
                None
            };
            for body in &self.item_entities.others {
                if body.id == moving_id || Some(body.id) == attached {
                    continue;
                }
                if body.max[0] <= smin[0]
                    || body.min[0] >= smax[0]
                    || body.max[1] <= smin[1]
                    || body.min[1] >= smax[1]
                    || body.max[2] <= smin[2]
                    || body.min[2] >= smax[2]
                {
                    continue;
                }
                let blocks = if moving_is_cart {
                    crate::entity::blocks_a_cart(&body.kind) == Some(true)
                } else {
                    crate::entity::hard_collides(&body.kind)
                };
                if blocks {
                    obstacles.push((body.min, body.max));
                }
            }
        }
        // What each in-flight cell contributes depends on whether its block
        // entity has already ticked this tick, which is insertion order:
        //
        // * a move on its **second step** whose entity ran *before* the shover
        //   has set `progress = 1.0` by now, so `getCollisionShape` answers
        //   with the landed block at its destination — a full cube, if what
        //   lands is one. This is the "solid at its destination on the second
        //   step" the wide-body capture measured, made per-observer: to its own
        //   shove a cell is never its landed cube;
        // * every other in-flight cell still has `progress < 1.0`, and the
        //   shover's NOCLIP exemption reduces it to
        //   `getCollisionShape`'s early return: the extended base's 12/16 slab
        //   for a retracting source piston, nothing at all otherwise.
        // A moving block's collision shape always lies inside
        // `[m.pos - 1, m.pos + 2]`, so distant moves cannot clip this shove.
        let mx_lo = (smin[0] - 2.0).floor() as i32;
        let mx_hi = (smax[0] + 1.0).ceil() as i32;
        let my_lo = (smin[1] - 2.0).floor() as i32;
        let my_hi = (smax[1] + 1.0).ceil() as i32;
        let mz_lo = (smin[2] - 2.0).floor() as i32;
        let mz_hi = (smax[2] + 1.0).ceil() as i32;
        for (index, m) in self.moves.iter().enumerate() {
            if m.pos.x < mx_lo
                || m.pos.x > mx_hi
                || m.pos.y < my_lo
                || m.pos.y > my_hi
                || m.pos.z < mz_lo
                || m.pos.z > mz_hi
            {
                continue;
            }
            let Some(sw) = m.sweep else { continue };
            let steps_left = m.resolve_on.saturating_sub(self.tick);
            if !(1..=2).contains(&steps_left) {
                continue;
            }
            if !self.shapes.is_empty() {
                let progress = 1.0 - 0.5 * (steps_left - u64::from(index < shover.0)) as f64;
                // Even the correction pointing out of a retracting base
                // exempts the direction of the original shove.
                self.moving_shape(m, progress, Some(shover.1), obstacles);
            } else if steps_left == 1 && index < shover.0 {
                if self
                    .solidity
                    .get(m.state.raw() as usize)
                    .copied()
                    .unwrap_or(false)
                {
                    let lo = [f64::from(m.pos.x), f64::from(m.pos.y), f64::from(m.pos.z)];
                    obstacles.push((lo, [lo[0] + 1.0, lo[1] + 1.0, lo[2] + 1.0]));
                }
            } else if m.source_piston && !sw.extending {
                obstacles.push(crate::piston::retracting_base_box(m.pos, sw.travel));
            }
        }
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
        let (clipped, _) =
            crate::entity::collide_move_among(&collision, min, max, movement, obstacles);
        clipped
    }

    pub(super) fn carried_shape(&self, state: StateId) -> &[crate::piston::ShapeBox] {
        let id = state.raw() as usize;
        if let Some(shape) = self.shapes.get(id).filter(|shape| !shape.parts.is_empty()) {
            &shape.parts
        } else if self.solidity.get(id) == Some(&true) {
            &[([0.0; 3], [1.0; 3])]
        } else {
            &[]
        }
    }

    /// 1.20 PistonMovingBlockEntity.getCollisionShape. The retracting base
    /// stays in place, even while a shove exempts the moving part of the
    /// stroke. Each moving cell can be at a different half-step.
    fn moving_shape(
        &self,
        m: &PendingMove,
        progress: f64,
        noclip: Option<crate::pos::Dir>,
        out: &mut Vec<crate::piston::ShapeBox>,
    ) {
        let Some(sw) = m.sweep else { return };
        if m.source_piston && !sw.extending {
            let (mut lo, mut hi) = crate::piston::retracting_base_box(m.pos, sw.travel);
            let axis = sw.travel.axis() as usize;
            if progress == 1.0 {
                let base = [m.pos.x, m.pos.y, m.pos.z].map(f64::from);
                out.push((base, base.map(|n| n + 1.0)));
                return;
            }
            for _ in 0..3 {
                hi[axis] = lo[axis] + 0.25;
                out.push((lo, hi));
                lo[axis] = hi[axis];
            }
        }
        if progress < 1.0 && noclip == Some(sw.travel) {
            return;
        }
        let parts = if m.source_piston {
            let facing = if sw.extending {
                sw.travel
            } else {
                sw.travel.opposite()
            };
            let short = sw.extending != (1.0 - progress < 0.25);
            &crate::collision::Shape::head(facing, short).slices[..]
        } else {
            &self.shapes[m.state.raw() as usize].slices[..]
        };
        let (x, y, z) = sw.travel.delta();
        let origin = [m.pos.x, m.pos.y, m.pos.z];
        // Each split only adds a face normal to its own axis. The other
        // two axes see the same cross-section as the original shape.
        let full = if parts[0].is_empty() {
            self.carried_shape(m.state)
        } else {
            &[]
        };
        for &(mut lo, mut hi) in parts.iter().flatten().chain(full) {
            for axis in 0..3 {
                let offset =
                    f64::from(origin[axis]) + (progress - 1.0) * f64::from([x, y, z][axis]);
                lo[axis] += offset;
                hi[axis] += offset;
            }
            out.push((lo, hi));
        }
    }

    /// The in-flight cells' boxes, for an entity moving under its **own** power.
    ///
    /// [`Simulation::shove`] answers for the entity a piston is shoving, and
    /// there the cells turn solid one by one, in block-entity order, because
    /// vanilla exempts the shove's own stroke: `PistonMovingBlockEntity
    /// .getCollisionShape` skips the shape while `progress < 1.0` *and* the
    /// entity's NOCLIP direction matches the stroke. An entity falling of its
    /// own accord matches neither clause, so it gets the shape on both steps of
    /// every move — and that is the only difference between this list and the
    /// per-shover set `shove` builds.
    ///
    /// That was recorded as an open question here ("a minecart rolling of its
    /// own accord still passes through a moving block, which is a separate and
    /// unmeasured question"). It is measured now.
    /// `piston_cart_support.json` retracts a west-facing piston out from under a
    /// furnace cart resting on its top face: the base cell holds a
    /// `moving_piston` for the two ticks the head takes to come home, and the
    /// cart does not move a thousandth in either of them. Without this the cart
    /// took gravity for those two ticks, ended up inside the cell the retracted
    /// base was about to reoccupy, and fell out of the world from there — three
    /// of the record door's fifteen furnace carts, ids 14, 21 and 23, each
    /// standing over a `sticky_piston` that fires when the button is pressed.
    ///
    /// For 1.20 use the collision shapes at the actual half-step. The
    /// default table counts only cells whose landed state is solid.
    pub(super) fn blocks_in_flight_to_ordinary_motion(&self) -> Vec<crate::piston::ShapeBox> {
        let mut obstacles = Vec::new();
        self.append_blocks_in_flight(&mut obstacles);
        obstacles
    }

    fn append_blocks_in_flight_near(
        &self,
        obstacles: &mut Vec<crate::piston::ShapeBox>,
        env: Option<([i32; 3], [i32; 3])>,
    ) {
        if !self.shapes.is_empty() {
            for m in &self.moves {
                if let Some((lo, hi)) = env {
                    if m.pos.x < lo[0]
                        || m.pos.x > hi[0]
                        || m.pos.y < lo[1]
                        || m.pos.y > hi[1]
                        || m.pos.z < lo[2]
                        || m.pos.z > hi[2]
                    {
                        continue;
                    }
                }
                let progress = 1.0 - 0.5 * m.resolve_on.saturating_sub(self.tick) as f64;
                self.moving_shape(m, progress, None, obstacles);
            }
            return;
        }
        for m in &self.moves {
            if let Some((lo, hi)) = env {
                if m.pos.x < lo[0]
                    || m.pos.x > hi[0]
                    || m.pos.y < lo[1]
                    || m.pos.y > hi[1]
                    || m.pos.z < lo[2]
                    || m.pos.z > hi[2]
                {
                    continue;
                }
            }
            if m.sweep.is_some() && self.solidity.get(m.state.raw() as usize) == Some(&true) {
                let lo = [f64::from(m.pos.x), f64::from(m.pos.y), f64::from(m.pos.z)];
                obstacles.push((lo, lo.map(|v| v + 1.0)));
            }
        }
    }

    fn append_blocks_in_flight(&self, obstacles: &mut Vec<crate::piston::ShapeBox>) {
        self.append_blocks_in_flight_near(obstacles, None);
    }

    /// Start with the cart order used by `tick_minecart_among`, excluding the
    /// first live cart. Piston shapes and frozen bodies stay fixed throughout
    /// the cart loop, so append those just once, in their original order.
    pub(super) fn fill_cart_obstacle_prefix(&self, out: &mut Vec<crate::piston::ShapeBox>) -> usize {
        out.clear();
        let mut cmin = [f64::INFINITY; 3];
        let mut cmax = [f64::NEG_INFINITY; 3];
        let mut first = true;
        let mut other_carts = 0usize;
        for cart in &self.minecarts {
            if cart.removed {
                continue;
            }
            let pad_x = cart.vel[0].abs() + 3.0;
            let pad_y = cart.vel[1].abs() + 3.0;
            let pad_z = cart.vel[2].abs() + 3.0;
            cmin[0] = cmin[0].min(cart.pos[0] - pad_x);
            cmax[0] = cmax[0].max(cart.pos[0] + pad_x);
            cmin[1] = cmin[1].min(cart.pos[1] - pad_y);
            cmax[1] = cmax[1].max(cart.pos[1] + pad_y);
            cmin[2] = cmin[2].min(cart.pos[2] - pad_z);
            cmax[2] = cmax[2].max(cart.pos[2] + pad_z);
            if first {
                first = false;
            } else {
                out.push(crate::minecart::cart_aabb(cart.pos));
                other_carts += 1;
            }
        }
        if first {
            return 0;
        }
        let env = (
            [
                cmin[0].floor() as i32,
                cmin[1].floor() as i32,
                cmin[2].floor() as i32,
            ],
            [
                cmax[0].ceil() as i32,
                cmax[1].ceil() as i32,
                cmax[2].ceil() as i32,
            ],
        );
        self.append_blocks_in_flight_near(out, Some(env));
        if self.has_cart_blocking_bodies {
            for body in &self.bodies {
                if matches!(body.physics, crate::entity::BodyPhysics::Frozen { .. }) {
                    if let Some(bounds) = self.cart_body_obstacle(body) {
                        out.push(bounds);
                    }
                }
            }
        }
        other_carts
    }

    pub(super) fn cart_body_obstacle(
        &self,
        body: &crate::entity::EntityInstance,
    ) -> Option<crate::piston::ShapeBox> {
        // Frozen bodies include projectiles, which are transparent to carts.
        let kind = crate::entity::entity_behaviour(&body.kind)?;
        if !kind.obstructs_a_cart() {
            return None;
        }
        let pos = self.body_position(body)?;
        let dims = if matches!(body.physics, crate::entity::BodyPhysics::Chick { .. }) {
            (f64::from(0.2_f32), f64::from(0.35_f32))
        } else {
            kind.dimensions()
        };
        Some(crate::entity::box_at(dims, pos))
    }

    /// LivingEntity.pushEntities runs before the old rider position is
    /// replaced by the vehicle attachment. AbstractMinecart.push(Entity)
    /// has no alignment gate against a non-cart. A rider's own velocity
    /// is cleared on its next rideTick.
    pub(super) fn push_from_rider(carts: &mut [crate::minecart::MinecartState], vehicle: u32,
        (min, max): crate::piston::ShapeBox) {
        for cart in carts {
            if cart.removed || cart.id == vehicle {
                continue;
            }
            let (lo, hi) = crate::minecart::cart_aabb(cart.pos);
            if !(0..3).all(|i| min[i] < hi[i] && max[i] > lo[i]) {
                continue;
            }
            let dx = cart.pos[0] - (min[0] + max[0]) * 0.5;
            let dz = cart.pos[2] - (min[2] + max[2]) * 0.5;
            let sq = dx * dx + dz * dz;
            if sq >= 1.0e-4 {
                let dist = sq.sqrt();
                let scale = (1.0 / dist).min(1.0);
                cart.vel[0] += dx / dist * scale * f64::from(0.05_f32);
                cart.vel[2] += dz / dist * scale * f64::from(0.05_f32);
            }
        }
    }

    pub(super) fn moving_cart_obstacles(&self) -> smallvec::SmallVec<[CartObstacle; 4]> {
        use crate::entity::BodyPhysics;
        let mut bodies = smallvec::SmallVec::new();
        for (index, body) in self.bodies.iter().enumerate() {
            let vehicle = match body.physics {
                BodyPhysics::Frozen { .. } => continue, // already in the prefix
                BodyPhysics::Rider { vehicle, .. } => Some(vehicle),
                BodyPhysics::Ballistic { .. }
                | BodyPhysics::Chick { .. }
                | BodyPhysics::Hen { .. }
                | BodyPhysics::Boat { .. } => None,
            };
            bodies.push(CartObstacle {
                body: index,
                vehicle,
                bounds: self.cart_body_obstacle(body),
            });
        }
        bodies
    }

    /// Append in the original order, excluding the moving cart's own
    /// passenger. Return its slot so we can update it before the next cart.
    pub(super) fn cart_obstacle_bodies<'a>(
        bodies: &'a mut [CartObstacle],
        moving_cart: u32,
        out: &mut Vec<crate::piston::ShapeBox>,
    ) -> Option<&'a mut CartObstacle> {
        let mut passenger = None;
        for body in bodies {
            if body.vehicle == Some(moving_cart) {
                passenger = Some(body);
            } else if let Some(bounds) = body.bounds {
                out.push(bounds);
            }
        }
        passenger
    }

    /// Standing bodies and piston-displaced riders have stored positions.
    /// An undisplaced rider follows the attachment point on its vehicle.
    ///
    /// `None` for a rider whose vehicle has been removed — a removed vehicle
    /// takes its rider's box with it, which is why the lookup is a filter and
    /// not an unwrap.
    pub(super) fn body_position(&self, body: &crate::entity::EntityInstance) -> Option<[f64; 3]> {
        self.body_position_depth(body, 0)
    }

    fn body_position_depth(
        &self,
        body: &crate::entity::EntityInstance,
        depth: u8,
    ) -> Option<[f64; 3]> {
        if depth > 4 {
            return None;
        }
        match body.physics {
            crate::entity::BodyPhysics::Frozen { pos }
            | crate::entity::BodyPhysics::Hen { pos, .. }
            | crate::entity::BodyPhysics::Chick { pos, .. }
            | crate::entity::BodyPhysics::Ballistic { pos, .. }
            | crate::entity::BodyPhysics::Boat { pos, .. } => Some(pos),
            crate::entity::BodyPhysics::Rider {
                vehicle,
                seat,
                piston_pos,
                ..
            } => {
                let vehicle_pos = self
                    .minecarts
                    .iter()
                    .find(|cart| cart.id == vehicle && !cart.removed)
                    .map(|cart| cart.pos)
                    .or_else(|| {
                        self.bodies.iter().find_map(|candidate| {
                            if candidate.id != vehicle {
                                return None;
                            }
                            self.body_position_depth(candidate, depth + 1)
                        })
                    })?;
                Some(piston_pos.unwrap_or([
                    vehicle_pos[0] + seat[0],
                    vehicle_pos[1] + seat[1],
                    vehicle_pos[2] + seat[2],
                ]))
            }
        }
    }

    /// Rebuild the entity-box view block behaviours read
    /// ([`crate::entity::EntityBody`]).
    ///
    /// Vanilla answers `getEntitiesOfClass` against the live entity list, so
    /// this has to be current wherever a behaviour might ask: after the carts
    /// move, and after any spawn. It is a derived view — cheap to rebuild and
    /// never the authoritative copy.
    pub(super) fn refresh_bodies(&mut self) {
        // Reuse each slot's name buffer. Several refreshes can occur within
        // one piston tick and almost all keep the same order and types.
        let mut bodies = std::mem::take(&mut self.item_entities.others);
        let mut count = 0;
        let mut write = |id, kind: &str, (min, max), is_minecart, leashed| {
            if let Some(slot) = bodies.get_mut(count) {
                if slot.kind != kind {
                    kind.clone_into(&mut slot.kind);
                }
                slot.id = id;
                slot.min = min;
                slot.max = max;
                slot.is_minecart = is_minecart;
                slot.leashed = leashed;
            } else {
                bodies.push(crate::entity::EntityBody {
                    id,
                    kind: kind.to_owned(),
                    min,
                    max,
                    is_minecart,
                    leashed,
                });
            }
            count += 1;
        };
        let mut has_hopper_carts = false;
        let mut has_tnt_minecarts = false;
        for cart in &self.minecarts {
            if !cart.removed {
                if cart.kind == "minecraft:hopper_minecart" {
                    has_hopper_carts = true;
                } else if cart.kind == "minecraft:tnt_minecart" {
                    has_tnt_minecarts = true;
                }
                write(
                    cart.id,
                    &cart.kind,
                    crate::minecart::cart_aabb(cart.pos),
                    true,
                    false,
                );
            }
        }
        self.has_hopper_carts = has_hopper_carts;
        self.has_tnt_minecarts = has_tnt_minecarts;
        // Sync per-body metadata cache (`dims`, `hard_collides`, `obstructs_cart`)
        // keyed by entity id so repeated refreshes do zero `EntityTable::get`
        // string HashMap lookups.
        let mut body_meta = std::mem::take(&mut self.piston_displace_scratch.body_meta);
        let meta_match = body_meta.len() == self.bodies.len()
            && body_meta
                .iter()
                .zip(self.bodies.iter())
                .all(|(&(id, _, _, _), b)| id == b.id);
        if !meta_match {
            body_meta.clear();
            body_meta.reserve(self.bodies.len());
            for b in &self.bodies {
                let dims = crate::entity::entity_dimensions(&b.kind);
                let hard = crate::entity::hard_collides(&b.kind);
                let obstructs = crate::entity::entity_behaviour(&b.kind)
                    .is_some_and(|k| k.obstructs_a_cart());
                body_meta.push((b.id, dims, hard, obstructs));
            }
        }
        let mut has_egg_layers = false;
        let mut has_hard_colliding = false;
        let mut has_cart_blocking = false;
        let mut has_riders = false;
        for (b, &(_, _, hard, obstructs)) in self.bodies.iter().zip(body_meta.iter()) {
            match b.physics {
                crate::entity::BodyPhysics::Rider {
                    egg_lay_time: Some(_),
                    ..
                } => {
                    has_egg_layers = true;
                    has_riders = true;
                }
                crate::entity::BodyPhysics::Rider { .. } => {
                    has_riders = true;
                }
                crate::entity::BodyPhysics::Hen { .. } => {
                    has_egg_layers = true;
                }
                crate::entity::BodyPhysics::Frozen { .. }
                    if obstructs => {
                        has_cart_blocking = true;
                    }
                _ => {}
            }
            if hard {
                has_hard_colliding = true;
            }
        }
        self.has_egg_layers = has_egg_layers;
        self.has_hard_colliding_bodies = has_hard_colliding;
        self.has_cart_blocking_bodies = has_cart_blocking;
        self.has_riders = has_riders;
        self.invalidate_entity_sleep();
        // Standing bodies, then riders — two passes over the one collection,
        // because the order this view is built in is observable (it is the order
        // `entityInside` visits cells in) and this is the order it has always
        // had.
        //
        // Refreshing this view is not a vehicle tick. A piston-displaced
        // rider keeps its live position across refreshes and checkpoints.
        for standing in [true, false] {
            for (idx, body) in self.bodies.iter().enumerate() {
                if matches!(body.physics, crate::entity::BodyPhysics::Frozen { .. }) != standing {
                    continue;
                }
                let Some(pos) = self.body_position(body) else {
                    continue;
                };
                // Refused at spawn if the kind had no dimensions, so this cannot
                // fall back to a guessed box.
                let dims = if matches!(body.physics, crate::entity::BodyPhysics::Chick { .. }) {
                    Some((f64::from(0.2_f32), f64::from(0.35_f32)))
                } else {
                    body_meta[idx].1
                };
                let Some(dims) = dims else {
                    continue;
                };
                let (min, max) = crate::entity::box_at(dims, pos);
                // Detector rails select carts, never their riders.
                write(body.id, &body.kind, (min, max), false, body.leashed);
            }
        }
        self.piston_displace_scratch.body_meta = body_meta;
        for block in &self.item_entities.falling {
            write(block.id, "minecraft:falling_block", block.bounds(), false, false);
        }
        bodies.truncate(count);
        self.item_entities.others = bodies;
        self.bodies_dirty = false;
    }

    /// The live passenger positions, including temporary piston displacement.
    ///
    /// `(rider id, kind, position)`. Exposed for the same reason
    /// [`Simulation::entity_bodies`] is: a rider has no state beyond where it
    /// is, so its position *is* the entity.
    pub fn riders(&self) -> Vec<(u32, String, [f64; 3])> {
        self.bodies
            .iter()
            .filter(|body| matches!(body.physics, crate::entity::BodyPhysics::Rider { .. }))
            .filter_map(|body| Some((body.id, body.kind.clone(), self.body_position(body)?)))
            .collect()
    }

    /// Every non-item entity's world-space box, as block behaviours see it.
    ///
    /// The only public view of a frozen entity's position: it has no state
    /// beyond a box, so exposing the box *is* exposing the entity.
    pub fn entity_bodies(&self) -> &[crate::entity::EntityBody] {
        &self.item_entities.others
    }

    /// The live minecarts.
    pub fn minecarts(&self) -> &[crate::minecart::MinecartState] {
        &self.minecarts
    }

    /// The live primed TNT entities.
    pub fn primed_tnts(&self) -> &[crate::explosion::PrimedTnt] {
        &self.tnts
    }

    /// The live non-minecart body/rider instances.
    pub fn bodies(&self) -> &[crate::entity::EntityInstance] {
        &self.bodies
    }

    /// Resolve the current region-local position of any body or rider instance.
    pub fn live_body_position(&self, body: &crate::entity::EntityInstance) -> Option<[f64; 3]> {
        self.body_position(body)
    }

    /// Live `minecraft:arrow` projectiles.
    pub fn arrows(&self) -> &[crate::projectiles::ArrowState] {
        &self.arrows
    }

    /// Live `minecraft:breeze_wind_charge` / `minecraft:wind_charge` projectiles.
    pub fn wind_charges(&self) -> &[crate::projectiles::WindChargeState] {
        &self.wind_charges
    }

    /// Register or update a virtual player's look direction `(yaw, pitch)` in
    /// degrees (vanilla `yRot` / `xRot`) keyed by their 4-int NBT `UUID`.
    ///
    /// Any arrow whose `Owner` matches `uuid` uses this player's exact vanilla
    /// `getLookAngle()` when deflecting a `breeze_wind_charge` or `wind_charge`
    /// via `ProjectileDeflection.AIM_DEFLECT`.
    pub fn set_player_look(&mut self, uuid: [i32; 4], yaw: f32, pitch: f32) {
        self.players
            .entry(uuid)
            .and_modify(|p| {
                p.yaw = yaw;
                p.pitch = pitch;
            })
            .or_insert(crate::projectiles::VirtualPlayer {
                uuid,
                pos: [0.0; 3],
                yaw,
                pitch,
            });
    }

    /// Register or update a virtual player's position and look direction.
    pub fn set_player(&mut self, uuid: [i32; 4], pos: [f64; 3], yaw: f32, pitch: f32) {
        self.players.insert(
            uuid,
            crate::projectiles::VirtualPlayer {
                uuid,
                pos,
                yaw,
                pitch,
            },
        );
    }

    /// Remove a virtual player by UUID.
    pub fn remove_player(&mut self, uuid: [i32; 4]) {
        self.players.remove(&uuid);
    }

    /// Look up a virtual player's current `(yaw, pitch)` in degrees.
    pub fn player_look(&self, uuid: [i32; 4]) -> Option<(f32, f32)> {
        self.players.get(&uuid).map(|p| (p.yaw, p.pitch))
    }

    /// Spawn an authored `minecraft:arrow`, preserving its `Owner` UUID and
    /// `inGround` / `inBlockState` state.
    pub fn spawn_authored_arrow(&mut self, arrow: &crate::structure::SpawnedArrow) -> u32 {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        let id = self.item_entities.next_id;
        self.item_entities.next_id += 1;
        let motion = self.motion_semantics.load_motion(arrow.motion, [0.0; 3]);
        // Saved arrows that have already spent `life` ticks in ground already
        // have full `tickCount >= 8` (margin = 0.3f).
        let tick_count = if arrow.in_ground || arrow.life > 0 {
            arrow.life.max(20)
        } else {
            0
        };
        let last_state_id = arrow
            .in_block_state
            .as_deref()
            .and_then(|d| self.registry.get(d));
        self.arrows.push(crate::projectiles::ArrowState {
            id,
            pos: arrow.pos,
            prev_pos: arrow.pos,
            vel: motion,
            owner: arrow.owner,
            in_ground: arrow.in_ground,
            last_state: arrow.in_block_state.clone(),
            last_state_id,
            life: arrow.life,
            tick_count,
            pickup: arrow.pickup,
            damage: arrow.damage,
            left_owner: arrow.left_owner,
            deflected_by_entity_id: None,
            removed: false,
        });
        self.sync_arrow_aabbs();
        id
    }

    /// Spawn a `minecraft:arrow` programmatically.
    pub fn spawn_arrow(
        &mut self,
        pos: [f64; 3],
        vel: [f64; 3],
        owner: Option<[i32; 4]>,
    ) -> u32 {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        let id = self.item_entities.next_id;
        self.item_entities.next_id += 1;
        self.arrows.push(crate::projectiles::ArrowState {
            id,
            pos,
            prev_pos: pos,
            vel,
            owner,
            in_ground: false,
            last_state: None,
            last_state_id: None,
            life: 0,
            tick_count: 0,
            pickup: 0,
            damage: 2.0,
            left_owner: true,
            deflected_by_entity_id: None,
            removed: false,
        });
        self.sync_arrow_aabbs();
        id
    }

    /// Refresh the mirrored live-arrow AABB and swept-segment tables read by
    /// block behaviours.
    pub(super) fn sync_arrow_aabbs(&mut self) {
        self.item_entities.arrow_aabbs.clear();
        self.item_entities.arrow_swept_segments.clear();
        for arrow in &self.arrows {
            if !arrow.removed {
                self.item_entities.arrow_aabbs.push(arrow.aabb());
                self.item_entities
                    .arrow_swept_segments
                    .push((arrow.prev_pos, arrow.pos));
            }
        }
    }

    /// Spawn an authored `minecraft:breeze_wind_charge` or `minecraft:wind_charge`.
    pub fn spawn_authored_wind_charge(
        &mut self,
        wc: &crate::structure::SpawnedWindCharge,
    ) -> u32 {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        let id = self.item_entities.next_id;
        self.item_entities.next_id += 1;
        let motion = self.motion_semantics.load_motion(wc.motion, [0.0; 3]);
        self.wind_charges.push(crate::projectiles::WindChargeState {
            id,
            kind: wc.kind.clone(),
            pos: wc.pos,
            vel: motion,
            acceleration_power: wc.acceleration_power,
            owner: wc.owner,
            shooter_entity_id: None,
            tick_count: 0,
            deflected: false,
            removed: false,
        });
        id
    }

    /// Spawn a wind charge programmatically.
    pub fn spawn_wind_charge(
        &mut self,
        kind: &str,
        pos: [f64; 3],
        vel: [f64; 3],
        owner: Option<[i32; 4]>,
    ) -> u32 {
        let id = self.item_entities.next_id;
        self.item_entities.next_id += 1;
        self.wind_charges.push(crate::projectiles::WindChargeState {
            id,
            kind: kind.to_string(),
            pos,
            vel,
            acceleration_power: 0.0,
            owner,
            shooter_entity_id: None,
            tick_count: 0,
            deflected: false,
            removed: false,
        });
        id
    }

    /// Tick mounted Breezes (`Shoot` / `ShootWhenStuck`), `minecraft:arrow`s
    /// (with `Projectile.onRedirectProjectile` → `AIM_DEFLECT`), and
    /// `minecraft:breeze_wind_charge` / `minecraft:wind_charge` projectiles.
    pub(super) fn tick_breezes_and_projectiles(&mut self) {
        if self.breeze_ai.is_empty() && self.arrows.is_empty() && self.wind_charges.is_empty() {
            if !self.item_entities.arrow_aabbs.is_empty() {
                self.item_entities.arrow_aabbs.clear();
            }
            if !self.item_entities.arrow_swept_segments.is_empty() {
                self.item_entities.arrow_swept_segments.clear();
            }
            return;
        }
        // 1. Existing wind charges tick after Breeze spawns & arrow intercepts.
        let (target_hits, wind_bursts) = self.step_breezes_and_projectiles_motion();
        self.sync_arrow_aabbs();
        self.drain_heard();
        self.apply_projectile_world_hits(target_hits, wind_bursts);
    }

    /// Advance Breeze AI, arrows, and wind charges without mutating world
    /// blocks, returning any `(target_hits, wind_bursts)` to apply.
    #[allow(clippy::type_complexity)]
    pub(super) fn step_breezes_and_projectiles_motion(
        &mut self,
    ) -> (
        smallvec::SmallVec<[(Pos, [f64; 3], Dir, bool); 4]>,
        smallvec::SmallVec<[([f64; 3], f64); 4]>,
    ) {
        #[allow(clippy::type_complexity)]
        let mut target_hits: smallvec::SmallVec<[(Pos, [f64; 3], Dir, bool); 4]> =
            smallvec::SmallVec::new();
        let mut wind_bursts: smallvec::SmallVec<[([f64; 3], f64); 4]> =
            smallvec::SmallVec::new();
        if self.breeze_ai.is_empty() && self.arrows.is_empty() && self.wind_charges.is_empty() {
            return (target_hits, wind_bursts);
        }
        // Lazily populate `colliders` if a unit test never called `set_physics_tables`.
        if self.colliders.len() < self.registry.len() {
            self.colliders =
                crate::projectiles::build_collider_table(&self.registry, &self.solidity);
        }
        if self.bodies_dirty {
            self.refresh_bodies();
        }

        let existing_wc_len = self.wind_charges.len();

        // 2. Tick mounted Breezes (stack-allocated, zero heap allocations,
        //    reading precomputed boxes from `item_entities.others` so there are
        //    zero `vanilla_entities()` HashMap lookups or vehicle scans).
        let mut new_wind_charges: smallvec::SmallVec<[crate::projectiles::WindChargeState; 4]> =
            smallvec::SmallVec::new();
        if !self.breeze_ai.is_empty() {
            if self.bodies_dirty {
                self.refresh_bodies();
            }
            #[allow(clippy::type_complexity)]
            let mut targets: smallvec::SmallVec<[([f64; 3], [f64; 3], [f64; 3], f64); 4]> =
                smallvec::SmallVec::new();
            let mut breeze_ids: smallvec::SmallVec<[(u32, [f64; 3]); 4]> =
                smallvec::SmallVec::new();
            for body in &self.item_entities.others {
                if body.kind == "minecraft:iron_golem" {
                    let tpos = [
                        (body.min[0] + body.max[0]) * 0.5,
                        body.min[1],
                        (body.min[2] + body.max[2]) * 0.5,
                    ];
                    targets.push((tpos, body.min, body.max, body.max[1] - body.min[1]));
                } else if body.kind == "minecraft:breeze" {
                    let bpos = [
                        (body.min[0] + body.max[0]) * 0.5,
                        body.min[1],
                        (body.min[2] + body.max[2]) * 0.5,
                    ];
                    breeze_ids.push((body.id, bpos));
                }
            }
            for &(bid, bpos) in &breeze_ids {
                let Some(ai) = self.breeze_ai.get_mut(&bid) else {
                    continue;
                };
                let target = targets
                    .iter()
                    .filter_map(|&(tpos, tmin, tmax, th)| {
                        let cx = bpos[0].clamp(tmin[0], tmax[0]);
                        let cy = bpos[1].clamp(tmin[1], tmax[1]);
                        let cz = bpos[2].clamp(tmin[2], tmax[2]);
                        let d2 = crate::projectiles::dist_sqr(bpos, [cx, cy, cz]);
                        (d2 < 256.0).then_some((d2, tpos, th))
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                let Some((_, tpos, th)) = target else {
                    continue;
                };
                if ai.shoot_memory_ttl == 0 {
                    ai.shoot_memory_ttl = 60;
                } else {
                    ai.shoot_memory_ttl -= 1;
                }
                match ai.phase {
                    crate::projectiles::BreezeShootPhase::Cooldown(t) => {
                        if t <= 1 {
                            ai.phase = crate::projectiles::BreezeShootPhase::Charging(15);
                        } else {
                            ai.phase = crate::projectiles::BreezeShootPhase::Cooldown(t - 1);
                        }
                    }
                    crate::projectiles::BreezeShootPhase::Charging(t) => {
                        if t <= 1 {
                            let fire_y = crate::projectiles::breeze_firing_y(bpos[1]);
                            let fire_pos = [bpos[0], fire_y, bpos[2]];
                            let dx = tpos[0] - bpos[0];
                            let dy = (tpos[1] + th * 0.3) - fire_y;
                            let dz = tpos[2] - bpos[2];
                            let len = (dx * dx + dy * dy + dz * dz).sqrt();
                            let scale = f64::from(0.7_f32);
                            let vel = if len > 1.0e-9 {
                                [dx / len * scale, dy / len * scale, dz / len * scale]
                            } else {
                                [0.0, 0.0, 0.0]
                            };
                            let wid = self.item_entities.next_id;
                            self.item_entities.next_id += 1;
                            new_wind_charges.push(crate::projectiles::WindChargeState {
                                id: wid,
                                kind: "minecraft:breeze_wind_charge".to_string(),
                                pos: fire_pos,
                                vel,
                                acceleration_power: 0.0,
                                owner: None,
                                shooter_entity_id: Some(bid),
                                tick_count: 0,
                                deflected: false,
                                removed: false,
                            });
                            ai.phase = crate::projectiles::BreezeShootPhase::Recovering(4);
                        } else {
                            ai.phase = crate::projectiles::BreezeShootPhase::Charging(t - 1);
                        }
                    }
                    crate::projectiles::BreezeShootPhase::Recovering(t) => {
                        if t <= 1 {
                            ai.phase = crate::projectiles::BreezeShootPhase::Cooldown(10);
                        } else {
                            ai.phase = crate::projectiles::BreezeShootPhase::Recovering(t - 1);
                        }
                    }
                }
            }
        }
        self.wind_charges.extend(new_wind_charges);

        // 3. Tick arrows (`AbstractArrow.tick`) with O(1) precomputed colliders
        //    and cached `StateId` ground-state checks.
        let mut moving_boxes: Vec<crate::piston::ShapeBox> = Vec::new();
        let colliders = &self.colliders;
        let listened = self.behaviours.any_listeners;
        // `Projectile.onHit`: heard where the block is, unless it is wool.
        let hits_loudly = |registry: &crate::state::StateRegistry, state| {
            listened
                && !registry
                    .descriptor(state)
                    .is_some_and(|text| crate::sculk::dampens(crate::state::block_name(text)))
        };
        // `Projectile.tick` comes last: the first one is the shot, heard from
        // where that tick took the projectile.
        let is_shot = |removed: bool, ticks: u32| listened && !removed && ticks == 0;
        let shot_arrows: smallvec::SmallVec<[usize; 4]> = (0..self.arrows.len())
            .filter(|&i| is_shot(self.arrows[i].removed, self.arrows[i].tick_count))
            .collect();
        let shot_charges: smallvec::SmallVec<[usize; 4]> = (0..existing_wc_len)
            .filter(|&i| is_shot(self.wind_charges[i].removed, self.wind_charges[i].tick_count))
            .collect();
        for ai in 0..self.arrows.len() {
            if self.arrows[ai].removed {
                continue;
            }
            self.arrows[ai].tick_count += 1;
            let pos = self.arrows[ai].pos;
            self.arrows[ai].prev_pos = pos;
            // `Entity.baseTick` -> `updateInWaterStateAndDoFluidPushing` runs
            // before `AbstractArrow.tick` moves the arrow, testing the deflated
            // pre-move AABB against each overlapping cell's `FluidState.getHeight`.
            let in_water = {
                let (bmin, bmax) = self.arrows[ai].aabb();
                let min = [bmin[0] + 0.001, bmin[1] + 0.001, bmin[2] + 0.001];
                let max = [bmax[0] - 0.001, bmax[1] - 0.001, bmax[2] - 0.001];
                let mut wet = false;
                if min.iter().all(|v| v.is_finite()) && max.iter().all(|v| v.is_finite()) {
                    'water: for x in (min[0].floor() as i32)..=(max[0].ceil() as i32).saturating_sub(1) {
                        for y in (min[1].floor() as i32)..=(max[1].ceil() as i32).saturating_sub(1) {
                            for z in (min[2].floor() as i32)..=(max[2].ceil() as i32).saturating_sub(1) {
                                let cell = Pos::new(x, y, z);
                                let Some(kind) = self
                                    .water_kinds
                                    .get(self.world.get(cell).raw() as usize)
                                    .copied()
                                    .flatten()
                                else {
                                    continue;
                                };
                                let above = self
                                    .water_kinds
                                    .get(self.world.get(cell.offset(Dir::Up)).raw() as usize)
                                    .copied()
                                    .flatten()
                                    .is_some();
                                let surface = f64::from(y)
                                    + f64::from(crate::fluid::surface_height(kind, above));
                                if surface >= min[1] {
                                    wet = true;
                                    break 'water;
                                }
                            }
                        }
                    }
                }
                wet
            };
            let block_pos = Pos::new(
                pos[0].floor() as i32,
                pos[1].floor() as i32,
                pos[2].floor() as i32,
            );
            let block_state = self.world.get(block_pos);
            if block_state != StateId::AIR
                && crate::projectiles::point_inside_collider(colliders, block_state, block_pos, pos)
            {
                self.arrows[ai].vel = [0.0; 3];
                self.arrows[ai].in_ground = true;
            }

            if self.arrows[ai].in_ground {
                let state_changed = if let Some(last_id) = self.arrows[ai].last_state_id {
                    last_id != block_state
                } else {
                    let current_desc = self.registry.descriptor(block_state).unwrap_or("");
                    self.arrows[ai]
                        .last_state
                        .as_deref()
                        .is_some_and(|last| last != current_desc)
                };
                if state_changed {
                    let (imin, imax) = crate::projectiles::aabb_inflate(pos, pos, 0.06);
                    let mut clear = crate::projectiles::no_block_collision_fast(
                        &self.world,
                        colliders,
                        imin,
                        imax,
                    );
                    if clear && !self.moves.is_empty() {
                        moving_boxes.clear();
                        let env = (
                            [
                                (imin[0] - 2.0).floor() as i32,
                                (imin[1] - 2.0).floor() as i32,
                                (imin[2] - 2.0).floor() as i32,
                            ],
                            [
                                (imax[0] + 1.0).ceil() as i32,
                                (imax[1] + 1.0).ceil() as i32,
                                (imax[2] + 1.0).ceil() as i32,
                            ],
                        );
                        self.append_blocks_in_flight_near(&mut moving_boxes, Some(env));
                        if moving_boxes
                            .iter()
                            .any(|&(bmin, bmax)| crate::projectiles::aabb_intersects(imin, imax, bmin, bmax))
                        {
                            clear = false;
                        }
                    }
                    if clear {
                        self.arrows[ai].in_ground = false;
                        self.arrows[ai].vel = [
                            self.arrows[ai].vel[0] * 0.1,
                            self.arrows[ai].vel[1] * 0.1,
                            self.arrows[ai].vel[2] * 0.1,
                        ];
                        self.arrows[ai].life = 0;
                        continue;
                    }
                }
                self.arrows[ai].life += 1;
                if self.arrows[ai].life >= 1200 {
                    self.arrows[ai].removed = true;
                }
                continue;
            }

            // Airborne arrow: `stepMoveAndHit`.
            let start = self.arrows[ai].pos;
            let vel = self.arrows[ai].vel;
            let mut end = [start[0] + vel[0], start[1] + vel[1], start[2] + vel[2]];
            if !end.iter().all(|v| v.is_finite()) {
                self.arrows[ai].removed = true;
                continue;
            }
            let block_hit = crate::projectiles::clip_blocks_fast(&self.world, colliders, start, end);
            if let Some(bh) = block_hit {
                end = bh.hit_loc;
            }

            // `findHitEntities` against live wind charges (`REDIRECTABLE_PROJECTILE`)
            // and `minecraft:breeze` bodies (`EntityTypeTags.DEFLECTS_PROJECTILES`).
            let margin = crate::projectiles::compute_projectile_margin(self.arrows[ai].tick_count);
            let mut best_wc: Option<(usize, f64, [f64; 3])> = None;
            for (wi, wc) in self.wind_charges.iter().enumerate() {
                if wc.removed {
                    continue;
                }
                let (wmin, wmax) = wc.aabb();
                if let Some(hit_loc) = crate::projectiles::clip_entity_with_margin_fast(
                    &self.world,
                    colliders,
                    wmin,
                    wmax,
                    start,
                    end,
                    margin,
                    false,
                    false,
                ) {
                    let d2 = crate::projectiles::dist_sqr(start, hit_loc);
                    if best_wc.is_none_or(|b| d2 < b.1) {
                        best_wc = Some((wi, d2, hit_loc));
                    }
                }
            }
            if let Some(deflector_id) = self.arrows[ai].deflected_by_entity_id {
                let (amin, amax) = self.arrows[ai].aabb();
                let still_near = self.item_entities.others.iter().any(|body| {
                    if body.id != deflector_id {
                        return false;
                    }
                    let (bmin, bmax) = crate::projectiles::aabb_inflate(body.min, body.max, 1.0);
                    crate::projectiles::aabb_intersects(amin, amax, bmin, bmax)
                });
                if !still_near {
                    self.arrows[ai].deflected_by_entity_id = None;
                }
            }
            let ignore_breeze = self.arrows[ai].deflected_by_entity_id;
            let mut best_breeze: Option<(u32, f64, [f64; 3])> = None;
            for body in &self.item_entities.others {
                if body.kind != "minecraft:breeze" || ignore_breeze == Some(body.id) {
                    continue;
                }
                if let Some(hit_loc) = crate::projectiles::clip_entity_with_margin_fast(
                    &self.world,
                    colliders,
                    body.min,
                    body.max,
                    start,
                    end,
                    margin,
                    false,
                    true,
                ) {
                    let d2 = crate::projectiles::dist_sqr(start, hit_loc);
                    if best_breeze.is_none_or(|b| d2 < b.1) {
                        best_breeze = Some((body.id, d2, hit_loc));
                    }
                }
            }

            let breeze_closer = match (best_breeze, best_wc) {
                (Some((_, bd2, _)), Some((_, wd2, _))) => bd2 < wd2,
                (Some(_), None) => true,
                _ => false,
            };

            if breeze_closer {
                let (bid, _, hit_loc) = best_breeze.unwrap();
                // `Breeze.deflection(arrow)` -> `ProjectileDeflection.REVERSE`:
                // reverses velocity by `-0.5`, sets owner to the Breeze (so
                // `canHitEntity` skips it until the arrow leaves), then
                // continues end-of-tick drag & gravity.
                self.arrows[ai].pos = hit_loc;
                self.arrows[ai].vel = [vel[0] * -0.5, vel[1] * -0.5, vel[2] * -0.5];
                self.arrows[ai].deflected_by_entity_id = Some(bid);
            } else if let Some((wi, _, hit_loc)) = best_wc {
                self.arrows[ai].pos = hit_loc;
                if let Some(owner_uuid) = self.arrows[ai].owner {
                    if let Some(player) = self.players.get(&owner_uuid) {
                        let look = player.look_angle();
                        let wc = &mut self.wind_charges[wi];
                        wc.vel = look;
                        wc.owner = Some(owner_uuid);
                        wc.acceleration_power = 0.1;
                        wc.deflected = true;
                    }
                }
                let nv = [
                    self.arrows[ai].vel[0] * -0.1,
                    self.arrows[ai].vel[1] * -0.1,
                    self.arrows[ai].vel[2] * -0.1,
                ];
                self.arrows[ai].vel = nv;
                let l2 = nv[0] * nv[0] + nv[1] * nv[1] + nv[2] * nv[2];
                if l2 < 1.0e-7 {
                    self.arrows[ai].removed = true;
                    continue;
                }
            } else if let Some(bh) = block_hit {
                // If the arrow crossed outside `sim_bounds()` and would strike a
                // host-owned halo block (e.g. a vanilla Target Block just outside
                // the region), hand it off airborne at `start` with its exact
                // velocity so the host world (or adjacent region) processes the hit!
                if let Some(sb) = self.world.sim_bounds() {
                    if !sb.contains(bh.block_pos) {
                        let a = &mut self.arrows[ai];
                        a.removed = true;
                        self.pending_exited_arrows.push(ExitedArrow {
                            id: a.id,
                            pos: start,
                            vel,
                            owner: a.owner,
                            pickup: a.pickup,
                            damage: a.damage,
                        });
                        continue;
                    }
                }
                let hit_state = self.world.get(bh.block_pos);
                let is_target = colliders
                    .get(hit_state.raw() as usize)
                    .is_some_and(|m| m.flags & crate::projectiles::PROJ_FLAG_TARGET != 0);
                if is_target {
                    target_hits.push((bh.block_pos, bh.hit_loc, bh.face, true));
                }
                if hits_loudly(&self.registry, hit_state) {
                    let at = crate::sculk::middle(bh.block_pos);
                    self.item_entities.heard.push((at, crate::sculk::LANDS));
                }
                // Exact Vanilla 1.21.2+ / 26.2 `AbstractArrow.onHitBlock`:
                // pulls back along `signum(vel) * 0.05f` from `hit_loc`.
                let signum = |x: f64| -> f64 {
                    if x > 0.0 {
                        1.0
                    } else if x < 0.0 {
                        -1.0
                    } else {
                        0.0
                    }
                };
                let step = f64::from(0.05_f32);
                let final_pos = [
                    bh.hit_loc[0] - signum(vel[0]) * step,
                    bh.hit_loc[1] - signum(vel[1]) * step,
                    bh.hit_loc[2] - signum(vel[2]) * step,
                ];
                self.arrows[ai].pos = final_pos;
                self.arrows[ai].vel = [0.0; 3];
                self.arrows[ai].in_ground = true;
                self.arrows[ai].last_state_id = Some(hit_state);
                self.arrows[ai].last_state = self.registry.descriptor(hit_state).map(str::to_owned);
                continue;
            } else {
                self.arrows[ai].pos = end;
            }

            let drag = if in_water {
                f64::from(0.6_f32)
            } else {
                f64::from(0.99_f32)
            };
            self.arrows[ai].vel[0] *= drag;
            self.arrows[ai].vel[1] *= drag;
            self.arrows[ai].vel[2] *= drag;
            if !self.arrows[ai].in_ground {
                self.arrows[ai].vel[1] -= 0.05;
            }
            if self.world.sim_bounds().is_none() {
                let p = self.arrows[ai].pos;
                let cell = Pos::new(p[0].floor() as i32, p[1].floor() as i32, p[2].floor() as i32);
                if !self.world.bounds().contains(cell) {
                    self.arrows[ai].removed = true;
                }
            }
        }

        // 4. Tick pre-existing wind charges (`AbstractHurtingProjectile.tick` +
        //    `AbstractWindCharge.tick`) with O(1) precomputed colliders.
        let bounds = self.world.bounds();
        for wi in 0..existing_wc_len {
            if self.wind_charges[wi].removed {
                continue;
            }
            self.wind_charges[wi].tick_count += 1;
            let acc = self.wind_charges[wi].acceleration_power;
            let vel = self.wind_charges[wi].vel;
            if acc != 0.0 {
                let len = (vel[0] * vel[0] + vel[1] * vel[1] + vel[2] * vel[2]).sqrt();
                if len > 1.0e-12 {
                    self.wind_charges[wi].vel = [
                        vel[0] + (vel[0] / len) * acc,
                        vel[1] + (vel[1] / len) * acc,
                        vel[2] + (vel[2] / len) * acc,
                    ];
                }
            }
            let start = self.wind_charges[wi].pos;
            let vel = self.wind_charges[wi].vel;
            let mut end = [start[0] + vel[0], start[1] + vel[1], start[2] + vel[2]];
            // Vanilla never holds a velocity that is not a number of blocks
            // (`Entity.setDeltaMovement` drops it), so there is nowhere for
            // this one to go.
            if !end.iter().all(|v| v.is_finite()) {
                self.wind_charges[wi].removed = true;
                continue;
            }
            let block_hit = crate::projectiles::clip_blocks_fast(&self.world, colliders, start, end);
            if let Some(bh) = block_hit {
                end = bh.hit_loc;
            }
            // `ProjectileUtil.getHitResultOnMoveVector(..., 0.3f)` against Breezes:
            // `Breeze.deflection(wind_charge) == NONE`, so the charge bursts on contact.
            // Once a deflected charge exits its original shooter Breeze's AABB,
            // clear `shooter_entity_id` so returning charges can strike it.
            if self.wind_charges[wi].deflected {
                if let Some(sid) = self.wind_charges[wi].shooter_entity_id {
                    let (wmin, wmax) = self.wind_charges[wi].aabb();
                    let still_near = self.item_entities.others.iter().any(|body| {
                        if body.id != sid {
                            return false;
                        }
                        let (bmin, bmax) =
                            crate::projectiles::aabb_inflate(body.min, body.max, 0.3);
                        crate::projectiles::aabb_intersects(wmin, wmax, bmin, bmax)
                    });
                    if !still_near {
                        self.wind_charges[wi].shooter_entity_id = None;
                    }
                }
            }
            let shooter = self.wind_charges[wi].shooter_entity_id;
            let mut best_breeze: Option<(f64, [f64; 3])> = None;
            for body in &self.item_entities.others {
                if body.kind != "minecraft:breeze" || shooter == Some(body.id) {
                    continue;
                }
                if let Some(hit_loc) = crate::projectiles::clip_entity_with_margin_fast(
                    &self.world,
                    colliders,
                    body.min,
                    body.max,
                    start,
                    end,
                    f64::from(0.3_f32),
                    false,
                    false,
                ) {
                    let d2 = crate::projectiles::dist_sqr(start, hit_loc);
                    if best_breeze.is_none_or(|b| d2 < b.0) {
                        best_breeze = Some((d2, hit_loc));
                    }
                }
            }
            if let Some((_, hit_loc)) = best_breeze {
                self.wind_charges[wi].pos = hit_loc;
                wind_bursts.push((hit_loc, self.wind_charges[wi].explosion_radius()));
                self.wind_charges[wi].removed = true;
            } else if let Some(bh) = block_hit {
                self.wind_charges[wi].pos = bh.hit_loc;
                let hit_state = self.world.get(bh.block_pos);
                let is_target = colliders
                    .get(hit_state.raw() as usize)
                    .is_some_and(|m| m.flags & crate::projectiles::PROJ_FLAG_TARGET != 0);
                if is_target {
                    target_hits.push((bh.block_pos, bh.hit_loc, bh.face, false));
                }
                if hits_loudly(&self.registry, hit_state) {
                    let at = crate::sculk::middle(bh.block_pos);
                    self.item_entities.heard.push((at, crate::sculk::LANDS));
                }
                let (nx, ny, nz) = bh.face.delta();
                let burst_pos = [
                    bh.hit_loc[0] + f64::from(nx) * 0.25,
                    bh.hit_loc[1] + f64::from(ny) * 0.25,
                    bh.hit_loc[2] + f64::from(nz) * 0.25,
                ];
                wind_bursts.push((burst_pos, self.wind_charges[wi].explosion_radius()));
                self.wind_charges[wi].removed = true;
            } else {
                self.wind_charges[wi].pos = end;
                let cell = Pos::new(
                    end[0].floor() as i32,
                    end[1].floor() as i32,
                    end[2].floor() as i32,
                );
                if !bounds.contains(cell) || self.wind_charges[wi].tick_count > 400 {
                    self.wind_charges[wi].removed = true;
                }
            }
        }

        let shot = shot_arrows.iter().map(|&i| self.arrows[i].pos);
        let shot = shot.chain(shot_charges.iter().map(|&i| self.wind_charges[i].pos));
        self.item_entities.heard.extend(shot.map(|at| (at, crate::sculk::SHOOTS)));

        (target_hits, wind_bursts)
    }

    /// Apply projectile target hits and wind-charge trigger bursts to the world.
    #[allow(clippy::type_complexity)]
    pub(super) fn apply_projectile_world_hits(
        &mut self,
        target_hits: smallvec::SmallVec<[(Pos, [f64; 3], Dir, bool); 4]>,
        wind_bursts: smallvec::SmallVec<[([f64; 3], f64); 4]>,
    ) {
        const TARGET_DESCS: [&str; 16] = [
            "minecraft:target[power=0]",
            "minecraft:target[power=1]",
            "minecraft:target[power=2]",
            "minecraft:target[power=3]",
            "minecraft:target[power=4]",
            "minecraft:target[power=5]",
            "minecraft:target[power=6]",
            "minecraft:target[power=7]",
            "minecraft:target[power=8]",
            "minecraft:target[power=9]",
            "minecraft:target[power=10]",
            "minecraft:target[power=11]",
            "minecraft:target[power=12]",
            "minecraft:target[power=13]",
            "minecraft:target[power=14]",
            "minecraft:target[power=15]",
        ];
        // 5. Apply `TargetBlock.onProjectileHit` outputs & schedule decay ticks.
        for (tpos, hit_loc, face, is_arrow) in target_hits {
            if self.ticks.is_pending(tpos) {
                continue;
            }
            let strength = crate::projectiles::target_redstone_strength(hit_loc, face);
            let delay = if is_arrow { 20 } else { 8 };
            let desc = TARGET_DESCS[(strength as usize).min(15)];
            if let Some(state) = self.registry.get(desc) {
                let mut ctx = self.ctx();
                ctx.set(tpos, state);
                ctx.schedule(tpos, delay, crate::schedule::TickPriority::Normal);
                self.propagate();
            }
        }

        // 6. Apply `AbstractWindCharge.explode()` (`ExplosionInteraction.TRIGGER`)
        //    using Vanilla's exact 16x16x16 ray march (`wind_trigger_set`) and
        //    in-tick (`boundary: false`) block activation so button durations
        //    match Vanilla to the exact game tick.
        for (center, radius) in wind_bursts {
            let reached = {
                let rng = &mut self.item_entities.rng;
                crate::projectiles::wind_trigger_set(
                    &self.world,
                    &self.colliders,
                    center,
                    radius as f32,
                    || match rng.as_mut() {
                        Some(r) => r.next_float(),
                        // Deterministic envelope of the 1352 independent rays.
                        None => 1.0,
                    },
                )
            };
            let rng = self.item_entities.rng.as_mut();
            let mut to_click =
                crate::explosion::interaction_order(reached, self.physics_origin, rng);
            to_click.retain(|&p| {
                self.colliders
                    .get(self.world.get(p).raw() as usize)
                    .is_some_and(|m| m.flags & crate::projectiles::PROJ_FLAG_WIND_TRIGGER != 0)
            });
            for p in to_click {
                self.trigger_wind_charge_block(p);
            }
        }
    }

    /// Trigger a block hit by a wind charge burst inside `Phase::Entities`
    /// (`boundary: false`, so scheduled durations count from `self.tick`).
    fn trigger_wind_charge_block(&mut self, pos: Pos) {
        let state = self.world.get(pos);
        if state == StateId::AIR {
            return;
        }
        let Some(behaviour) = self.behaviours.get(state) else {
            self.unknown_seen.push(state);
            return;
        };
        let mut ctx = crate::behaviour::TickCtx {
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
        behaviour.on_used(&mut ctx, pos);
        self.propagate();
    }

}
