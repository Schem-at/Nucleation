//! Item entities: the first floating-point citizens of the engine.
//!
//! Everything here mirrors `ItemEntity.tick` bytecode, arithmetic types
//! included — drag factors are `f32` widened to `f64` exactly where vanilla
//! widens them, because the goal is bit-identical trajectories, verified by
//! RNG-free captures (items authored directly in structure files).
//!
//! # The tick, from bytecode
//!
//! ```text
//! pickupDelay-- (when finite)
//! v.y -= 0.04                                  (applyGravity)
//! resting = onGround && horizSqr(v) <= 1e-5 && (tickCount + id) % 4 != 0
//! if !resting:
//!     move with collision                       (clipped axes zero their velocity)
//!     drag = 0.98f;  ground = drag * frictionOf(block below) when onGround
//!     v = (v.x * ground, v.y * drag, v.z * ground)
//!     if onGround && v.y < 0: v.y *= -0.5       (the landing bounce)
//! age++; despawn at 6000
//! ```
//!
//! The resting skip means a settled item's velocity keeps accumulating gravity
//! and is periodically flushed by a collision — position never changes, which
//! is why traces emit entity events on **position** change only.

use crate::pos::Pos;

/// Air drag per tick, `Entity.getAirDrag`.
pub const AIR_DRAG: f32 = 0.98;

/// Gravity per tick, `ItemEntity.getDefaultGravity`.
pub const ITEM_GRAVITY: f64 = 0.04;

/// Age at which an item despawns, `ItemEntity.LIFETIME`.
pub const ITEM_LIFETIME: u32 = 6000;

/// Half the item hitbox's width (`EntityType.ITEM`: 0.25 × 0.25).
pub const ITEM_HALF_WIDTH: f64 = 0.125;

/// The item hitbox's height.
pub const ITEM_HEIGHT: f64 = 0.25;

/// One item entity.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemEntityState {
    /// Trace-stable id, assigned in spawn order.
    pub id: u32,
    /// `(item id, count)`.
    pub item: (String, u8),
    /// Feet-centre position, vanilla's entity position convention.
    pub pos: [f64; 3],
    /// Velocity, blocks per tick.
    pub vel: [f64; 3],
    /// Whether the last move ended on the ground (`Entity.onGround`).
    pub on_ground: bool,
    /// Ticks since spawn (`Entity.tickCount`), incremented at tick start.
    pub tick_count: u32,
    /// `ItemEntity.age`; despawn at [`ITEM_LIFETIME`].
    pub age: u32,
    /// `ItemEntity.health`; starts at 5, damaged by lava/fire and contact hazards (e.g. cactus).
    pub health: i32,
    /// Player-pickup delay. Tracked for fidelity; hoppers ignore it.
    pub pickup_delay: u32,
    /// Set when discarded; removed (and reported) at end of tick.
    pub removed: bool,
    /// `Entity.stuckSpeedMultiplier`, armed by a cobweb: the next move is
    /// scaled by it per axis and the velocity zeroed, then it clears.
    pub stuck: Option<[f64; 3]>,
    /// Position before the current tick's move (`xo, yo, zo`), used by
    /// swept `entityInside` checks (e.g. fast items crossing a tripwire).
    pub prev_pos: [f64; 3],
    /// Whether it has fallen since it last stood (`Entity.fallDistance > 0`).
    pub fell: bool,
    /// Whether this tick's move ended a fall, which a sculk sensor can hear.
    pub landed: bool,
}

/// A non-item entity as *blocks* see it: an id, a kind, and a world-space box.
///
/// Detector rails and weighted pressure plates ask the world "what is standing
/// here?", and the honest answer includes entities this engine does not
/// otherwise simulate — minecarts, and later fireballs and villagers, which
/// exist in the record doors purely as hitboxes. Mirroring their boxes here
/// keeps that question answerable through the single entity handle a
/// [`crate::behaviour::TickCtx`] already carries, rather than threading a new
/// borrow through forty context literals.
///
/// This is a *view*, rebuilt from the owning entity lists — never the
/// authoritative copy of an entity's position.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityBody {
    /// Trace-stable entity id.
    pub id: u32,
    /// Registry name, e.g. `minecraft:furnace_minecart`.
    pub kind: String,
    /// Box minimum corner.
    pub min: [f64; 3],
    /// Box maximum corner.
    pub max: [f64; 3],
    /// Whether this is an `AbstractMinecart`. Detector rails select on exactly
    /// this class (`DetectorRailBlock.checkPressed` passes
    /// `AbstractMinecart.class` to `getInteractingMinecartOfType`), so a
    /// fireball or a villager standing on one must *not* power it.
    pub is_minecart: bool,
    /// Whether the entity was authored with a leash attachment.
    ///
    /// No behaviour reads this — a tether changes nothing a block can observe.
    /// It is carried because a parked boat and a leashed one are the same box
    /// and not the same entity, and a viewer that cannot tell them apart draws
    /// a boat resting on nothing. The attachment *target* is still not
    /// interpreted, for the reason given on
    /// [`crate::structure::SpawnedBody::leashed`].
    pub leashed: bool,
}

/// Every entity kind vanilla knows, built once.
///
/// The block table is per-simulation because a `StateId` only means anything
/// inside the registry that minted it. An entity kind is a *name*, which means
/// the same thing in every simulation and in every test, so this is a process
/// singleton — and it is what lets [`entity_dimensions`] and its neighbours stay
/// the free functions that forty call sites already use, while all the knowledge
/// they report lives in one registration list.
pub fn vanilla_entities() -> &'static crate::entity_kind::EntityTable {
    static TABLE: std::sync::OnceLock<crate::entity_kind::EntityTable> = std::sync::OnceLock::new();
    TABLE.get_or_init(crate::vanilla::entity_table)
}

/// The behaviour registered for `kind`, or `None` if nothing is.
///
/// `None` is the loud answer, not a fallback: every caller turns it into a
/// refusal naming the kind. See [`crate::entity_kind`].
pub fn entity_behaviour(kind: &str) -> Option<&'static dyn crate::entity_kind::EntityBehaviour> {
    vanilla_entities().get(kind)
}

/// An entity type's hitbox, as `EntityType.sized(width, height)` registered it.
///
/// A lookup into [`vanilla_entities`]; the numbers, and why each of them is the
/// float and not the decimal, are on the rows in [`crate::vanilla::entity_table`]
/// and on [`crate::entity_kind::EntityBehaviour::dimensions`].
///
/// Anything unregistered is *not* guessed. An unknown entity gets no box, and
/// the simulation refuses it by name rather than quietly giving it a default
/// hitbox — a wrong box in this corpus is a wrong door.
pub fn entity_dimensions(kind: &str) -> Option<(f64, f64)> {
    entity_behaviour(kind).map(crate::entity_kind::EntityBehaviour::dimensions)
}

/// The world-space box of an entity of `kind` standing at `pos`.
///
/// Vanilla centres an entity horizontally on its position and hangs the box
/// upward from its feet (`EntityDimensions.makeBoundingBox`). Confirmed by
/// `fireball_reach.json`: the fireballs there sit with their feet exactly at
/// plate level and register, and their horizontal edges land where a centred
/// box puts them.
pub fn body_aabb(kind: &str, pos: [f64; 3]) -> Option<([f64; 3], [f64; 3])> {
    Some(box_at(entity_dimensions(kind)?, pos))
}

pub(crate) fn box_at((width, height): (f64, f64), pos: [f64; 3]) -> crate::piston::ShapeBox {
    let half = width / 2.0;
    (
        [pos[0] - half, pos[1], pos[2] - half],
        [pos[0] + half, pos[1] + height, pos[2] + half],
    )
}

/// Whether a body of `kind` stops a **minecart** that moves into it.
///
/// `None` for a kind with no registry row — unreachable from a loaded world,
/// because spawning refuses those by name.
///
/// A lookup into [`vanilla_entities`]; the measurement, and why it is *not*
/// "living entities are solid", is on
/// [`crate::entity_kind::EntityBehaviour::obstructs_a_cart`]. The row and the
/// hitbox are now the same row, so a kind cannot gain a box without someone
/// deciding what it does to a cart.
pub fn blocks_a_cart(kind: &str) -> Option<bool> {
    entity_behaviour(kind).map(crate::entity_kind::EntityBehaviour::obstructs_a_cart)
}

/// Whether this body's box stops **any** moving entity — vanilla's
/// `Entity.canBeCollidedWith`.
///
/// The default is `false`, and almost nothing overrides it: a blaze, a
/// villager, a minecart and every fireball all answer no, so an entity a
/// piston shoves passes straight through them. `AbstractBoat` (and a shulker)
/// answer yes. This is deliberately **not** [`blocks_a_cart`]: that table is
/// `AbstractMinecart.canCollideWith`'s vehicle rule
/// `canBeCollidedWith() || isPushable()`, which applies only when the moving
/// entity is itself a cart.
pub fn hard_collides(kind: &str) -> bool {
    matches!(
        kind,
        "minecraft:oak_boat"
            | "minecraft:pale_oak_boat"
            | "minecraft:bamboo_chest_raft"
            | "minecraft:shulker"
    )
}

/// Where a passenger sits relative to its vehicle's position, measured.
///
/// This returns the current seats. For older saves, select the version with
/// [`crate::sim::Simulation::set_data_version`] before spawning riders. Every
/// unmeasured pair answers `None`.
pub fn passenger_attachment(vehicle_kind: &str, rider_kind: &str) -> Option<[f64; 3]> {
    entity_behaviour(vehicle_kind)?.seat_for(rider_kind)
}

#[cfg(test)]
mod hitbox_tests {
    use super::*;

    /// `BasePressurePlateBlock.TOUCH_AABB` at a cell, duplicated here so the
    /// geometry check does not depend on the block layer.
    fn touch(x: f64, y: f64, z: f64) -> ([f64; 3], [f64; 3]) {
        (
            [x + 0.0625, y, z + 0.0625],
            [x + 0.9375, y + 0.25, z + 0.9375],
        )
    }

    fn presses(kind: &str, plate: [f64; 3], pos: [f64; 3]) -> bool {
        let (min, max) = body_aabb(kind, pos).expect("known entity");
        let body = EntityBody {
            id: 0,
            kind: kind.into(),
            min,
            max,
            is_minecart: false,
            leashed: false,
        };
        let (tmin, tmax) = touch(plate[0], plate[1], plate[2]);
        body.intersects(tmin, tmax)
    }

    /// The twelve probes of `blaze_reach.entities.log`, replayed against the
    /// engine's own box.
    ///
    /// Nine plates on the floor walk a blaze across their touch box; the last
    /// three are the height rig. Four of the floor probes straddle the width
    /// edges at ±0.0025 and ±0.0075, so the assertion fails if the half-width is
    /// wrong by a hundredth in either direction. The four *baby-villager*
    /// offsets are the discriminator: a 0.49-wide body reads clear at 17.81 and
    /// 27.19 and vanilla read a blaze as touching both, so this cannot pass with
    /// the baby's width either.
    #[test]
    fn the_blaze_box_reproduces_the_captured_plate_probes() {
        // (plate cell x, blaze centre x, what vanilla's `power` said)
        const FLOOR: [(f64, f64, bool); 9] = [
            (2.0, 1.76, false),
            (6.0, 5.77, true),
            (10.0, 11.24, false),
            (14.0, 15.23, true),
            (18.0, 17.81, true),
            (22.0, 21.83, true),
            (26.0, 27.19, true),
            (30.0, 31.17, true),
            (34.0, 34.5, true),
        ];
        for (plate, at, expected) in FLOOR {
            assert_eq!(
                presses("minecraft:blaze", [plate, 1.0, 1.0], [at, 1.0, 1.5]),
                expected,
                "blaze at x={at} against the plate at {plate}"
            );
        }
        // The height rig: a plate two blocks up, and a blaze whose feet straddle
        // the height that just reaches it. 1.205 + h > 3.0 > 1.195 + h pins h to
        // (1.795, 1.805). `blaze_reach_villager_control.entities.log` is the
        // control — a 1.95-tall villager reaches both, so the rig can say yes.
        assert!(presses(
            "minecraft:blaze",
            [44.0, 3.0, 2.0],
            [43.9, 1.205, 2.5]
        ));
        assert!(!presses(
            "minecraft:blaze",
            [48.0, 3.0, 2.0],
            [47.9, 1.195, 2.5]
        ));
        assert!(
            presses("minecraft:villager", [48.0, 3.0, 2.0], [47.9, 1.195, 2.5]),
            "the control: a taller body must reach the plate the blaze misses, or \
             the assertion above is passing because the rig cannot reach at all"
        );
    }

    /// The seat is a property of the *pair*, and the table refuses the rest.
    ///
    /// The villager row is the control: same vehicle, taller rider, different
    /// answer. Any rule derived from the vehicle alone, or from the rider's box,
    /// would have to give these two the same offset — and vanilla does not.
    #[test]
    fn the_measured_seats_disagree_with_each_other() {
        assert_eq!(
            passenger_attachment("minecraft:minecart", "minecraft:blaze"),
            Some([0.0, 0.1875, 0.0])
        );
        assert_eq!(
            passenger_attachment("minecraft:minecart", "minecraft:villager"),
            Some([0.0, 0.0, 0.0])
        );
        // Unmeasured pairs get nothing rather than a plausible default.
        assert_eq!(
            passenger_attachment("minecraft:minecart", "minecraft:creeper"),
            None
        );
        assert_eq!(
            passenger_attachment("minecraft:furnace_minecart", "minecraft:blaze"),
            None,
            "a furnace cart shares the plain cart's hitbox, but an attachment point \
             is not a hitbox and this one was never put under the oracle"
        );
    }

    /// The six probes of `fireball_reach.json`, replayed against the engine's
    /// own boxes. Vanilla answered 1, 1, 0, 1, 1, 0 — the dragon fireball
    /// reaching 0.90 from a plate's centre but not 0.95, the small one 0.55 but
    /// not 0.65. Those pairs straddle the exact half-widths the registry gives
    /// (0.5 and 0.15625), so the test fails if either width is off by more than
    /// a couple of hundredths.
    #[test]
    fn fireball_boxes_reproduce_the_captured_plate_probes() {
        let plate = |x: f64| [x, 1.0, 1.0];
        let at = |x: f64| [x, 1.0, 1.5];
        assert!(presses("minecraft:dragon_fireball", plate(1.0), at(1.5)));
        assert!(presses("minecraft:dragon_fireball", plate(4.0), at(5.4)));
        assert!(!presses("minecraft:dragon_fireball", plate(7.0), at(8.45)));
        assert!(presses("minecraft:small_fireball", plate(10.0), at(10.5)));
        assert!(presses("minecraft:small_fireball", plate(13.0), at(14.05)));
        assert!(!presses("minecraft:small_fireball", plate(16.0), at(17.15)));
    }

    /// The reason the door uses a *dragon* fireball: it is exactly one block
    /// tall, so resting on a cell's floor it spans that whole cell — a plate at
    /// the bottom and the piston above. A small fireball spans 5/16 of it.
    #[test]
    fn a_dragon_fireball_spans_a_whole_block_and_a_small_one_does_not() {
        let (min, max) = body_aabb("minecraft:dragon_fireball", [0.5, 3.0, 0.5]).unwrap();
        assert_eq!(max[1] - min[1], 1.0);
        let (smin, smax) = body_aabb("minecraft:small_fireball", [0.5, 3.0, 0.5]).unwrap();
        assert!(smax[1] - smin[1] < 0.32);
    }

    /// Every cart variant is one hitbox, and it is exactly the 0.98 spacing the
    /// door's furnace-cart chain sits at.
    #[test]
    fn every_minecart_variant_shares_the_plain_cart_box() {
        for kind in [
            "minecraft:minecart",
            "minecraft:furnace_minecart",
            "minecraft:chest_minecart",
            "minecraft:hopper_minecart",
            "minecraft:tnt_minecart",
        ] {
            assert_eq!(
                entity_dimensions(kind),
                Some((0.98_f32 as f64, 0.7_f32 as f64)),
                "{kind}: the vanilla literals are floats"
            );
        }
        // The engine's cart box must agree with the generic table.
        let (min, max) = body_aabb("minecraft:minecart", [0.5, 1.0, 0.5]).unwrap();
        let (cmin, cmax) = crate::minecart::cart_aabb([0.5, 1.0, 0.5]);
        assert_eq!((min, max), (cmin, cmax));
    }

    /// An entity nobody has measured gets no box at all.
    #[test]
    fn an_unmeasured_entity_has_no_hitbox_rather_than_a_guessed_one() {
        assert_eq!(entity_dimensions("minecraft:creeper"), None);
        assert_eq!(body_aabb("minecraft:creeper", [0.0; 3]), None);
    }

    /// The collidability table, and its refusals.
    ///
    /// The two halves are asserted together on purpose: a table that answered
    /// `true` for everything would pass the first loop and fail the second, and
    /// one that answered `false` for everything the other way round. The
    /// numbers behind each row are in [`blocks_a_cart`]'s own documentation.
    #[test]
    fn only_the_measured_bodies_stop_a_cart() {
        for kind in [
            "minecraft:minecart",
            "minecraft:furnace_minecart",
            "minecraft:chest_minecart",
            "minecraft:hopper_minecart",
            "minecraft:tnt_minecart",
            "minecraft:villager",
            "minecraft:blaze",
            "minecraft:silverfish",
            // Not a `LivingEntity`, and it holds a cart up anyway.
            "minecraft:oak_boat",
            "minecraft:pale_oak_boat",
        ] {
            assert_eq!(blocks_a_cart(kind), Some(true), "{kind} was measured solid");
        }
        for kind in [
            "minecraft:small_fireball",
            "minecraft:dragon_fireball",
            "minecraft:fireball",
            "minecraft:item",
            // A `LivingEntity` a cart falls straight through.
            "minecraft:armor_stand",
        ] {
            assert_eq!(
                blocks_a_cart(kind),
                Some(false),
                "{kind} was measured transparent"
            );
        }
        // Every kind with a hitbox has an answer here, and no kind without one
        // does — so a new entity cannot arrive with a box and no decision. A
        // zombie is the pointed example: `cart_body` measured it *stopped*, and
        // it still has no row, so it refuses rather than half-existing.
        for kind in ["minecraft:creeper", "minecraft:zombie"] {
            assert_eq!(
                blocks_a_cart(kind),
                None,
                "{kind} has no box in this engine"
            );
            assert_eq!(entity_dimensions(kind), None);
        }
    }

    /// The pair that refuted "living entities are solid", in one assertion.
    ///
    /// An armor stand *is* a `LivingEntity` and a cart falls through it; a boat
    /// is *not* living and holds one up. Either row alone could be a
    /// coincidence; together they rule the class test out, which is why the
    /// registry carries a measured vehicle predicate and not a name list.
    #[test]
    fn living_is_refuted_as_the_cart_collision_rule() {
        assert_eq!(blocks_a_cart("minecraft:armor_stand"), Some(false));
        assert_eq!(blocks_a_cart("minecraft:oak_boat"), Some(true));
    }

    /// The boat's box, from the game's registry and from the captures.
    ///
    /// `EntityDims` prints `sized(1.375F, 0.5625F)`, and both captures agree:
    /// a cart dropped on a boat at y = 1.0 rests at 1.5625 (`cart_body` id 11,
    /// `cart_body2` id 22), and a furnace cart driving east stops at
    /// x = 5.322499990463257, whose east face is the boat's west face.
    #[test]
    fn the_boat_box_reproduces_the_captured_cart_rests() {
        assert_eq!(
            entity_dimensions("minecraft:oak_boat"),
            Some((1.375, 0.5625))
        );
        assert_eq!(
            entity_dimensions("minecraft:pale_oak_boat"),
            Some((1.375, 0.5625))
        );
        let (_, max) = body_aabb("minecraft:oak_boat", [2.5, 1.0, 16.5]).unwrap();
        assert_eq!(max[1], 1.5625, "a cart rests on the boat's top");
        let (min, _) = body_aabb("minecraft:oak_boat", [6.5, 1.0, 7.5]).unwrap();
        // The stopped furnace cart's east face, to the last bit.
        assert_eq!(min[0], 5.322_499_990_463_257 + (0.98_f32 as f64) / 2.0);
    }

    /// The armor stand's box is the game's float, not a decimal.
    ///
    /// Nothing measures it — a cart never touches it — but a non-marker armor
    /// stand triggers pressure plates, so the box matters the moment one stands
    /// on one. `sized(0.5F, 1.975F)`, and 1.975f is 1.9750000238418579.
    #[test]
    fn the_armor_stand_box_is_the_registrys_float() {
        assert_eq!(
            entity_dimensions("minecraft:armor_stand"),
            Some((0.5, 1.975_f32 as f64))
        );
        assert_eq!(
            entity_dimensions("minecraft:armor_stand").unwrap().1,
            1.975_000_023_841_858
        );
    }

    /// Every row in the table is internally consistent.
    ///
    /// The registry is now the only place any of these facts is written down, so
    /// this is what stops a new row from contradicting itself: a kind that ticks
    /// minecart physics but is not an `AbstractMinecart` would break detector
    /// rails, and a kind the engine calls frozen but that claims to tick physics
    /// would silently never be ticked. Neither is reachable through
    /// [`crate::vanilla::entity_table`]'s public shape, and this says so out loud
    /// rather than leaving it to whoever adds the next row.
    #[test]
    fn every_registered_kind_agrees_with_itself() {
        use crate::entity_kind::EntityMotion;
        let table = vanilla_entities();
        assert!(!table.kinds().is_empty());
        for kind in table.kinds() {
            let row = table.get(kind).expect("listed kinds are registered");
            assert_eq!(row.kind(), kind, "a row is registered under its own name");
            let (width, height) = row.dimensions();
            assert!(width > 0.0 && height > 0.0, "{kind} has a real box");
            assert_eq!(
                row.is_minecart(),
                row.motion() == EntityMotion::Minecart,
                "{kind}: detector rails select on the minecart class"
            );
            assert_eq!(
                row.motion().ticks_physics(),
                matches!(
                    row.motion(),
                    EntityMotion::Item | EntityMotion::Minecart | EntityMotion::Projectile
                ),
                "{kind}: a frozen body is the one that is never ticked"
            );
            // A seat is only meaningful on something that can carry a rider, and
            // only the measured pairs answer at all.
            assert_eq!(
                row.carries_passengers(),
                row.seat_for("minecraft:blaze").is_some()
                    || row.seat_for("minecraft:silverfish").is_some()
                    || row.seat_for("minecraft:breeze").is_some()
                    || row.seat_for("minecraft:baby_zombified_piglin").is_some()
                    || row.seat_for("minecraft:strider").is_some()
            );
            assert_eq!(
                row.seat_for("minecraft:creeper"),
                None,
                "{kind}: unmeasured pairs refuse"
            );
        }
        // The one vehicle with measured seats, so the assertion above is not
        // vacuously true for every row at once.
        assert!(table
            .get("minecraft:minecart")
            .unwrap()
            .carries_passengers());
        assert!(!table
            .get("minecraft:furnace_minecart")
            .unwrap()
            .carries_passengers());
        assert!(table
            .get("minecraft:pale_oak_boat")
            .unwrap()
            .carries_passengers());
    }

    /// A boat carries no passenger, because nobody has measured one.
    ///
    /// The obvious guess — a boat is what people actually ride — is exactly the
    /// one the seat table refuses, for the same reason it refuses a villager on
    /// a chest cart: an attachment point is a property of two types and is not
    /// derivable from the boxes.
    #[test]
    fn an_oak_boat_has_no_measured_seat() {
        for rider in [
            "minecraft:villager",
            "minecraft:blaze",
            "minecraft:armor_stand",
        ] {
            assert_eq!(passenger_attachment("minecraft:oak_boat", rider), None);
        }
    }

    /// Vanilla 26.2 places the elevator's silverfish exactly 3/16 block above
    /// its pale-oak boat after the first vehicle tick.
    #[test]
    fn the_elevator_boat_has_its_measured_silverfish_seat() {
        assert_eq!(
            passenger_attachment("minecraft:pale_oak_boat", "minecraft:silverfish"),
            Some([0.0, 0.1875, 0.0])
        );
        assert_eq!(
            entity_dimensions("minecraft:silverfish"),
            Some((0.4_f32 as f64, 0.3_f32 as f64))
        );
        assert_eq!(blocks_a_cart("minecraft:silverfish"), Some(true));
    }
}

impl EntityBody {
    /// Whether this body overlaps a box, by vanilla's strict `AABB.intersects`
    /// (touching faces do not count).
    pub fn intersects(&self, min: [f64; 3], max: [f64; 3]) -> bool {
        self.min[0] < max[0]
            && self.max[0] > min[0]
            && self.min[1] < max[1]
            && self.max[1] > min[1]
            && self.min[2] < max[2]
            && self.max[2] > min[2]
    }
}

/// One entity that carries no physics of its own: an id, a kind, and how it
/// holds its position.
///
/// This replaced two parallel `Vec`s of anonymous tuples — `(u32, String,
/// [f64;3])` for standing bodies and `(u32, String, u32, [f64;3])` for
/// passengers — in which a fireball, a villager and a blaze were all a `String`
/// in a tuple. The kind is still a `String` because that is genuinely an
/// entity's identity, but everything the engine *knows* about that string now
/// comes from one registry row (see [`crate::entity_kind`]) rather than from a
/// `match` in whichever function happened to need it.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityInstance {
    /// Trace-stable id, from the one shared entity counter.
    pub id: u32,
    /// Registry name, e.g. `minecraft:oak_boat`.
    pub kind: String,
    /// Where it is, and what decides that.
    pub physics: BodyPhysics,
    /// Whether it was authored with a leash attachment. Surfaced through
    /// [`EntityBody::leashed`]; nothing in the simulation branches on it.
    pub leashed: bool,
}

/// How an instance comes by its position. A type with a measured passenger
/// hitbox does not necessarily have free-standing physics.
#[derive(Debug, Clone, PartialEq)]
pub enum BodyPhysics {
    /// Standing where it was put. Only a piston sweep moves it.
    Frozen {
        /// Feet-centre position, which a piston shove updates in place.
        pos: [f64; 3],
    },
    /// Falling and flying under `LivingEntity.travel` with no AI input:
    /// gravity 0.08, 0.98 vertical drag, 0.91 air / friction ground
    /// horizontal drag. What a summoned mob does, and the only physics an
    /// explosion's knockback needs.
    Ballistic {
        /// Feet-centre position.
        pos: [f64; 3],
        /// Velocity, blocks per tick.
        vel: [f64; 3],
        /// Whether the last move ended on the ground.
        on_ground: bool,
        /// Health left — explosion damage subtracts, zero removes the body.
        hp: f32,
    },
    /// An adult chicken at rest in a covered cauldron.
    Hen {
        /// Feet position on the cauldron floor.
        pos: [f64; 3],
        /// Remaining EggLayTime.
        egg_lay_time: i32,
    },
    /// A newly hatched chicken confined by solid blocks.
    Chick {
        /// Feet position.
        pos: [f64; 3],
        /// Velocity after the last chicken movement tick.
        vel: [f64; 3],
        /// Health points, with four at hatch.
        hp: u8,
        /// Remaining invulnerability to repeated suffocation hits.
        hurt_time: u8,
        /// Death animation progress.
        death_time: u8,
    },
    /// Riding a vehicle. `Entity.positionRider` seats the rider at the end
    /// of the vehicle tick. Pistons tick later and move either box separately.
    Rider {
        /// The vehicle's entity id.
        vehicle: u32,
        /// The measured attachment offset; see
        /// [`crate::entity_kind::EntityBehaviour::seat_for`].
        seat: [f64; 3],
        /// Absolute feet position during and after piston sweeps, until
        /// `positionRider` places the rider on the vehicle again.
        piston_pos: Option<[f64; 3]>,
        /// A non-jockey chicken continues to lay while mounted.
        egg_lay_time: Option<i32>,
    },
    /// An un-leashed boat with Vanilla `AbstractBoat` buoyancy and fluid drag.
    Boat {
        /// Feet-centre position.
        pos: [f64; 3],
        /// Velocity, blocks per tick.
        vel: [f64; 3],
        /// Current water/land contact status (`AbstractBoat.Status`).
        status: BoatStatus,
        /// Previous tick's status (`oldStatus`).
        old_status: BoatStatus,
        /// Highest water surface inside the boat's AABB (`waterLevel`).
        water_level: f64,
    },
}

/// `AbstractBoat.Status` for boat buoyancy & fluid drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoatStatus {
    /// Floating at the water surface.
    InWater,
    /// Submerged beneath still water.
    UnderWater,
    /// Submerged beneath flowing water.
    UnderFlowingWater,
    /// Resting on solid blocks.
    OnLand,
    /// Airborne.
    InAir,
}

/// `createAttributes().add(MAX_HEALTH, ...)` for the mobs a summon can
/// produce. `None` refuses at spawn — a body an explosion can hit needs a
/// real number to die honestly, and a guessed one dies wrong.
pub fn mob_health(kind: &str) -> Option<f32> {
    match kind {
        "minecraft:witch" => Some(26.0),
        "minecraft:villager" | "minecraft:zombie" => Some(20.0),
        "minecraft:blaze" => Some(20.0),
        "minecraft:armor_stand" => Some(20.0),
        _ => None,
    }
}

/// `ItemEntity`'s constructor throws a stack up at 0.2 and up to 0.1 sideways,
/// out of the new entity's own random. No seed reaches that one, so this engine
/// throws at the mean.
pub(crate) const MEAN_ITEM_THROW: [f64; 3] = [0.0, 0.2, 0.0];

/// An entity a command block asked for, waiting for the entity pass.
///
/// A block behaviour runs with a `TickCtx` that cannot reach the
/// simulation's cart and body lists, so `summon` queues here and the
/// simulation materialises the queue before entities tick — the spawn
/// exists the tick the command ran and first *acts* the tick after, which
/// is when vanilla's entity list picks a mid-tick addition up.
#[derive(Debug, Clone, PartialEq)]
pub enum PendingSpawn {
    /// A `PrimedTnt` with an explicit or default (80) fuse.
    Tnt {
        /// Spawn position (feet centre).
        pos: [f64; 3],
        /// Ticks until detonation.
        fuse: i32,
    },
    /// A `PrimedTnt` lit by `TntBlock` or a dispenser in this tick's block phase.
    /// Ticks in the entity phase of the very tick it ignites (matching vanilla).
    IgnitedTnt {
        /// Spawn position (feet centre).
        pos: [f64; 3],
        /// The hop it takes off with.
        vel: [f64; 3],
        /// Ticks until detonation.
        fuse: i32,
    },
    /// Any minecart kind, dropped onto whatever is there.
    Minecart {
        /// Registry name, e.g. `minecraft:tnt_minecart`.
        kind: &'static str,
        /// Spawn position.
        pos: [f64; 3],
    },
    /// A cart a dispenser set down. It moves in the entity phase of the very
    /// tick it appears.
    DispensedMinecart {
        /// Registry name.
        kind: &'static str,
        /// Spawn position.
        pos: [f64; 3],
    },
    /// A living body with ballistic physics — what an explosion can throw.
    Body {
        /// Registry name, e.g. `minecraft:witch`.
        kind: &'static str,
        /// Spawn position.
        pos: [f64; 3],
    },
    /// A projectile arrow fired by a dispenser (`ArrowDispenseBehavior`).
    Arrow {
        /// Spawn position (dispenser mouth).
        pos: [f64; 3],
        /// Initial velocity in blocks/tick.
        vel: [f64; 3],
        /// Vanilla pickup flag (`1` = allowed).
        pickup: u8,
        /// Base damage (`2.0`).
        damage: f64,
    },
    /// A wind charge fired by a dispenser (`WindChargeItem`).
    WindCharge {
        /// Registry id (`minecraft:wind_charge`).
        kind: &'static str,
        /// Spawn position (dispenser mouth).
        pos: [f64; 3],
        /// Initial velocity in blocks/tick.
        vel: [f64; 3],
    },
}

/// A projectile launched inside a neighbouring target. It hits the target
/// on its first entity tick, after the dispenser has consumed its item.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ThrownEgg {
    pub pos: [f64; 3],
    pub vel: [f64; 3],
    pub target: Pos,
    pub axis: usize,
}

impl EntityInstance {
    pub(crate) fn bounds(&self, pos: [f64; 3]) -> Option<crate::piston::ShapeBox> {
        if matches!(self.physics, BodyPhysics::Chick { .. }) {
            Some(box_at((f64::from(0.2_f32), f64::from(0.35_f32)), pos))
        } else {
            body_aabb(&self.kind, pos)
        }
    }
}

/// All item entities plus the id counter — one bundle so the tick context
/// carries a single handle.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ItemEntities {
    /// First unmodelled interaction seen by a block or entity handler.
    pub(crate) refusal: Option<String>,
    /// The random stream for items being forced out of solid blocks.
    pub(crate) escape_rng: Option<crate::rng::JavaRandom>,
    /// 24w33a wire orientation draws are separate from dispenser draws.
    pub(crate) wire_orientation: Option<crate::rng::JavaRandom>,
    /// A saved grounded item's motion can identify its rest cycle even if
    /// the server's numeric entity ids are absent from the file.
    pub(crate) rest_phase: std::collections::HashMap<u32, u32>,
    /// Egg launches join the entity list this tick after the existing bodies.
    pub(crate) eggs: Vec<ThrownEgg>,
    pub(crate) falling: Vec<crate::sim::falling::FallingBlock>,
    /// Save version for versioned block-entity updates and dispenser launches.
    pub(crate) data_version: Option<i32>,
    /// In spawn order, which is also vanilla's entity-list iteration order.
    pub items: Vec<ItemEntityState>,
    /// Non-item entities' boxes, mirrored from the simulation's own lists so
    /// block behaviours can see every entity, not just the items. Rebuilt by
    /// [`crate::sim::Simulation::refresh_bodies`]; see [`EntityBody`].
    pub others: Vec<EntityBody>,
    /// Live `minecraft:arrow` AABBs, mirrored from `Simulation::arrows` so
    /// wooden buttons, pressure plates, and tripwires can detect overlapping
    /// arrows during both `on_entity_inside` and scheduled recheck ticks.
    pub arrow_aabbs: Vec<([f64; 3], [f64; 3])>,
    /// Live `minecraft:arrow` `(prev_pos, pos)` movement segments for the
    /// current tick, used for swept `entityInside` checks (e.g. fast arrows
    /// crossing tripwire lines within a single tick).
    pub arrow_swept_segments: Vec<([f64; 3], [f64; 3])>,
    /// The next id to assign.
    pub next_id: u32,
    /// Every id ever spawned with its item, surviving removal — a renderer
    /// needs to know what a vacuumed item *was*.
    pub name_log: Vec<(u32, String)>,
    /// Container contents carried *by an item* — a dropped shulker box keeps
    /// its slots. Keyed by entity id; moves with the item through hoppers.
    pub contents: std::collections::HashMap<u32, Vec<crate::inventory::ItemStack>>,
    /// What entities did this tick for a sculk sensor to hear, with where.
    pub(crate) heard: Vec<([f64; 3], u8)>,
    /// Entities queued by `summon`, drained by the simulation's entity pass.
    pub pending_spawns: Vec<PendingSpawn>,
    /// The seeded random source, when the simulation opted in
    /// ([`crate::sim::Simulation::set_rng_seed`]). Lives here rather than on
    /// `TickCtx` because every consumer today — dispense jitter, dispenser
    /// slot choice, destroy drops — is an item-spawning path that already
    /// holds this handle. `None` keeps every behaviour on its deterministic
    /// mean, which is what the conformance goldens were recorded against.
    pub rng: Option<crate::rng::JavaRandom>,
    /// When true, baby chicks hatched from thrown eggs that fall out of
    /// their target block are quietly discarded instead of refusing the tick.
    pub(crate) allow_ambient_chicks: bool,
}

impl ItemEntities {
    /// Spawn with an explicit id — the id participates in vanilla's rest-flush
    /// phase (`(tickCount + id) % 4`), so a conformance run must use the
    /// server's captured entity ids or its flush ticks land differently.
    pub fn spawn_with_id(
        &mut self,
        id: u32,
        item: (String, u8),
        pos: [f64; 3],
        vel: [f64; 3],
        pickup_delay: u32,
    ) -> u32 {
        self.next_id = self.next_id.max(id + 1);
        self.push_spawn(id, item, pos, vel, pickup_delay);
        id
    }

    /// Spawn an item entity, returning its id.
    pub fn spawn(
        &mut self,
        item: (String, u8),
        pos: [f64; 3],
        vel: [f64; 3],
        pickup_delay: u32,
    ) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.push_spawn(id, item, pos, vel, pickup_delay);
        id
    }

    fn push_spawn(
        &mut self,
        id: u32,
        item: (String, u8),
        pos: [f64; 3],
        vel: [f64; 3],
        pickup_delay: u32,
    ) {
        self.name_log.push((id, item.0.clone()));
        self.items.push(ItemEntityState {
            id,
            item,
            pos,
            vel,
            on_ground: false,
            tick_count: 0,
            age: 0,
            health: 5,
            pickup_delay,
            removed: false,
            stuck: None,
            prev_pos: pos,
            fell: false,
            landed: false,
        });
    }
}

/// What item physics needs to know about the world.
pub trait CollisionWorld {
    /// Whether the block at `pos` is a full collision cube.
    fn is_solid(&self, pos: Pos) -> bool;
    /// `Block.getFriction` of the block at `pos` (0.6 for almost everything).
    fn friction(&self, pos: Pos) -> f32;
    /// The water at `pos`, if any (`getFluidState`) — waterlogged blocks and
    /// bubble columns included.
    fn water(&self, _pos: Pos) -> Option<crate::fluid::WaterKind> {
        None
    }
    /// The lava at `pos`, if any (`minecraft:lava`).
    fn lava(&self, _pos: Pos) -> Option<crate::fluid::WaterKind> {
        None
    }
    /// The bubble column at `pos`: `Some(drag_down)` — `true` pulls entities
    /// down (magma), `false` pushes them up (soul sand).
    fn bubble(&self, _pos: Pos) -> Option<bool> {
        None
    }
    /// Whether `pos` is literally air — the bubble-column top check
    /// (`BubbleColumnBlock.entityInside` reads the state *above*).
    fn is_air(&self, _pos: Pos) -> bool {
        false
    }
    /// Whether `pos` acts as open space above a bubble column
    /// (`collisionShape.isEmpty() && fluidState.isEmpty()`, e.g. air or tripwire).
    fn is_bubble_column_top(&self, pos: Pos) -> bool {
        self.is_air(pos)
    }
    /// Whether `pos` is a slime block (bounces falling entities).
    fn is_slime(&self, pos: Pos) -> bool {
        self.friction(pos) == 0.8
    }
    /// Whether `pos` is a cactus block (hurts touching entities).
    fn is_cactus(&self, _pos: Pos) -> bool {
        false
    }
    /// `Level.findSupportingBlock`: nearest solid/partial-shape block overlapping
    /// the thin probe box `(min, max)` beneath an entity's feet.
    fn find_supporting_block(&self, _pos: [f64; 3], _min: [f64; 3], _max: [f64; 3]) -> Option<Pos> {
        None
    }
    /// `Entity.getBlockSpeedFactor` using `mainSupportingBlockPos` when present.
    fn movement_factor_at(&self, pos: [f64; 3], supporting: Option<Pos>) -> f64 {
        let _ = supporting;
        self.movement_factor(pos)
    }
    /// The collision-box height of a solid block at `pos` (1.0 for full
    /// cubes; soul sand answers 0.875).
    fn solid_height(&self, _pos: Pos) -> f64 {
        1.0
    }
    /// Whether `Entity.move` uses 1.20's `lengthSqr() > 1e-7` gate instead of
    /// 1.21.2+/26.2's `lengthSqr() > 1e-7 || reqSqr - lengthSqr < 1e-7` gate.
    fn legacy_move_gate(&self) -> bool {
        self.legacy_cart_physics()
    }
    /// Use 1.20.1–1.20.4 movement and velocity rules for minecarts.
    fn legacy_cart_physics(&self) -> bool {
        false
    }
    /// Translation to server space for floating-point movement.
    fn physics_origin(&self) -> [f64; 3] {
        [0.0; 3]
    }
    /// Entity.getBlockSpeedFactor at the entity's feet.
    fn movement_factor(&self, _pos: [f64; 3]) -> f64 {
        1.0
    }
    /// The region anything solid lies in, if known. A sweep looks no further,
    /// so that a step of any length ends.
    fn solid_bounds(&self) -> Option<crate::pos::Bounds> {
        None
    }
    /// Whether collision queries should include shapes extending beyond a cell.
    fn has_partial_shapes(&self) -> bool {
        false
    }
    /// Occupied pieces of a block's discrete voxel grid for a sweep along
    /// `axis`. Empty means to use the ordinary solidity and height tables.
    fn collision_slices(&self, _pos: Pos, _axis: usize) -> &[crate::piston::ShapeBox] {
        &[]
    }
    /// Clip one component against blocks. Dispatch once per sweep so that
    /// the concrete world's cell, solidity and shape lookups inline together.
    fn clip_block_axis(&self, min: [f64; 3], max: [f64; 3], axis: usize, delta: f64) -> f64 {
        clip_axis(self, min, max, axis, delta)
    }
    /// Whether `pos` is a cobweb (`WebBlock.entityInside`).
    fn is_web(&self, _pos: Pos) -> bool {
        false
    }
    /// The rail at `pos`, if any — what cart physics runs on.
    fn rail(&self, _pos: Pos) -> Option<crate::minecart::Rail> {
        None
    }
    /// `isRedstoneConductor` — the powered-rail launch check reads it.
    fn is_conductor(&self, _pos: Pos) -> bool {
        false
    }
}

/// The web's stuck-speed multiplier, `WebBlock.entityInside`'s
/// `Vec3(0.25, 0.05f, 0.25)`.
pub(crate) const WEB_MULTIPLIER: [f64; 3] = [0.25, 0.05000000074505806, 0.25];

/// Scan the cells the item's box overlaps and re-arm the stuck multiplier if
/// any is a cobweb — the `checkInsideBlocks` dispatch that runs with (and, via
/// `applyEffectsFromBlocksForLastMovements`, without) a move.
fn apply_webs(entity: &mut ItemEntityState, world: &dyn CollisionWorld) {
    let (min, max) = item_aabb(entity.pos);
    const EPSILON: f64 = 1.0e-7;
    for x in ((min[0] + EPSILON).floor() as i32)..=((max[0] - EPSILON).floor() as i32) {
        for y in ((min[1] + EPSILON).floor() as i32)..=((max[1] - EPSILON).floor() as i32) {
            for z in ((min[2] + EPSILON).floor() as i32)..=((max[2] - EPSILON).floor() as i32) {
                if world.is_web(Pos::new(x, y, z)) {
                    entity.stuck = Some(WEB_MULTIPLIER);
                    return;
                }
            }
        }
    }
}

/// The `EntityFluidInteraction.update` scan for water: the max surface height
/// above the box floor and the accumulated flow currents, walked over every
/// cell the interaction box (bounding box deflated 0.001) overlaps in
/// vanilla's x-outer/z-inner order.
fn water_interaction(entity: &ItemEntityState, world: &dyn CollisionWorld) -> (f64, [f64; 3]) {
    let (bmin, bmax) = item_aabb(entity.pos);
    water_in_box(bmin, bmax, world)
}

/// Generic `EntityFluidInteraction.update` water scan for any entity AABB.
pub(crate) fn water_in_box(
    bmin: [f64; 3],
    bmax: [f64; 3],
    world: &dyn CollisionWorld,
) -> (f64, [f64; 3]) {
    if !bmin.iter().all(|v| v.is_finite()) || !bmax.iter().all(|v| v.is_finite()) {
        return (0.0, [0.0; 3]);
    }
    let min = [bmin[0] + 0.001, bmin[1] + 0.001, bmin[2] + 0.001];
    let max = [bmax[0] - 0.001, bmax[1] - 0.001, bmax[2] - 0.001];
    let mut height = 0.0f64;
    let mut flow_sum = [0.0f64; 3];
    let water_at = |pos: Pos| world.water(pos);
    let solid_at = |pos: Pos| world.is_solid(pos);
    for x in (min[0].floor() as i32)..=(max[0].ceil() as i32).saturating_sub(1) {
        for y in (min[1].floor() as i32)..=(max[1].ceil() as i32).saturating_sub(1) {
            for z in (min[2].floor() as i32)..=(max[2].ceil() as i32).saturating_sub(1) {
                let cell = Pos::new(x, y, z);
                let Some(kind) = world.water(cell) else {
                    continue;
                };
                let above = world.water(cell.offset(crate::pos::Dir::Up)).is_some();
                let surface = f64::from(y) + f64::from(crate::fluid::surface_height(kind, above));
                if surface < min[1] {
                    continue;
                }
                // The skip check uses the deflated box; the height itself is
                // measured from the **raw** bounding-box floor (the bytecode
                // stores both, and the 0.001 difference decides the float-or-
                // sink branch in blocks-deep shallows).
                height = height.max(surface - bmin[1]);
                let mut flow = crate::fluid::flow_vector(&water_at, &solid_at, cell);
                if height < 0.4 {
                    for axis in &mut flow {
                        *axis *= height;
                    }
                }
                for (sum, axis) in flow_sum.iter_mut().zip(flow) {
                    *sum += axis;
                }
            }
        }
    }
    (height, flow_sum)
}

/// `Tracker.applyCurrentTo` for a non-player entity: normalize the summed
/// current and push with `waterPushSpeed` 0.014. Below the 1e-5 length² floor
/// nothing happens.
fn apply_water_current(entity: &mut ItemEntityState, flow_sum: [f64; 3]) {
    let length_sqr =
        flow_sum[0] * flow_sum[0] + flow_sum[1] * flow_sum[1] + flow_sum[2] * flow_sum[2];
    if length_sqr < 1.0e-5 {
        return;
    }
    let length = length_sqr.sqrt();
    if length < 1.0e-4 {
        return;
    }
    for (vel, axis) in entity.vel.iter_mut().zip(flow_sum) {
        *vel += axis / length * 0.014;
    }
}

/// Check whether an AABB overlaps any cactus cell (`CactusBlock.entityInside`).
pub(crate) fn touches_cactus(min: [f64; 3], max: [f64; 3], world: &dyn CollisionWorld) -> bool {
    const EPSILON: f64 = 1.0e-7;
    if !min.iter().all(|v| v.is_finite()) || !max.iter().all(|v| v.is_finite()) {
        return false;
    }
    for x in ((min[0] + EPSILON).floor() as i32)..=((max[0] - EPSILON).floor() as i32) {
        for y in ((min[1] + EPSILON).floor() as i32)..=((max[1] - EPSILON).floor() as i32) {
            for z in ((min[2] + EPSILON).floor() as i32)..=((max[2] - EPSILON).floor() as i32) {
                if world.is_cactus(Pos::new(x, y, z)) {
                    return true;
                }
            }
        }
    }
    false
}

/// `Entity.onInsideBubbleColumn` / `onAboveBubbleColumn`, dispatched for every
/// bubble-column cell the item's box overlaps — the clamps come straight from
/// the bytecode.
fn apply_bubble_columns(entity: &mut ItemEntityState, world: &dyn CollisionWorld) {
    let (min, max) = item_aabb(entity.pos);
    const EPSILON: f64 = 1.0e-7;
    for x in ((min[0] + EPSILON).floor() as i32)..=((max[0] - EPSILON).floor() as i32) {
        for y in ((min[1] + EPSILON).floor() as i32)..=((max[1] - EPSILON).floor() as i32) {
            for z in ((min[2] + EPSILON).floor() as i32)..=((max[2] - EPSILON).floor() as i32) {
                let cell = Pos::new(x, y, z);
                let Some(drag_down) = world.bubble(cell) else {
                    continue;
                };
                let vy = entity.vel[1];
                entity.vel[1] = if world.is_bubble_column_top(cell.offset(crate::pos::Dir::Up)) {
                    if drag_down {
                        (vy - 0.03).max(-0.9)
                    } else {
                        (vy + 0.1).min(1.8)
                    }
                } else if drag_down {
                    (vy - 0.03).max(-0.3)
                } else {
                    (vy + 0.06).min(0.7)
                };
            }
        }
    }
}

/// Lava height overlapping an item's deflated AABB (`Entity.updateFluidHeightAndDoFluidPushing`).
fn lava_height(entity: &ItemEntityState, world: &dyn CollisionWorld) -> f64 {
    let (bmin, bmax) = item_aabb(entity.pos);
    let min = [bmin[0] + 0.001, bmin[1] + 0.001, bmin[2] + 0.001];
    let max = [bmax[0] - 0.001, bmax[1] - 0.001, bmax[2] - 0.001];
    let mut height = 0.0f64;
    for x in (min[0].floor() as i32)..=(max[0].ceil() as i32).saturating_sub(1) {
        for y in (min[1].floor() as i32)..=(max[1].ceil() as i32).saturating_sub(1) {
            for z in (min[2].floor() as i32)..=(max[2].ceil() as i32).saturating_sub(1) {
                let cell = Pos::new(x, y, z);
                let Some(kind) = world.lava(cell) else {
                    continue;
                };
                let above = world.lava(cell.offset(crate::pos::Dir::Up)).is_some();
                let surface = f64::from(y) + f64::from(crate::fluid::surface_height(kind, above));
                if surface < min[1] {
                    continue;
                }
                height = height.max(surface - bmin[1]);
            }
        }
    }
    height
}

fn is_fire_resistant_item(id: &str) -> bool {
    let name = id.strip_prefix("minecraft:").unwrap_or(id);
    name.starts_with("netherite_") || matches!(name, "ancient_debris" | "nether_star")
}

/// Advance one item entity by one tick. Returns `true` while it lives.
pub fn tick_item(entity: &mut ItemEntityState, world: &dyn CollisionWorld) -> bool {
    tick_item_versioned(entity, world, &[], None, None, None)
}

/// Legacy ItemEntity.tick widened the horizontal drag from a float,
/// but used a double for vertical velocity.
pub(crate) fn tick_item_versioned(
    entity: &mut ItemEntityState,
    world: &dyn CollisionWorld,
    in_flight: &[([f64; 3], [f64; 3])],
    version: Option<i32>,
    rest_phase: Option<u32>,
    escape_rng: Option<&mut crate::rng::JavaRandom>,
) -> bool {
    // Overworld minimum build height (-64), then the 64-block void margin.
    if matches!(version, Some(3465..=4058)) && entity.pos[1] + world.physics_origin()[1] < -128.0 {
        entity.removed = true;
        return false;
    }
    entity.tick_count += 1;
    entity.landed = false;
    if entity.pickup_delay > 0 && entity.pickup_delay != 32767 {
        entity.pickup_delay -= 1;
    }

    // Entity.baseTick → EntityFluidInteraction: fluid heights and current
    // pushing happen before the gravity/buoyancy decision. ItemEntity.tick
    // runs the same update **again** after movement and drag (so a second
    // 0.014 push lands every tick — the stream capture's velocities prove
    // both, exactly).
    let (water_height, flow_sum) = water_interaction(entity, world);
    if water_height > 0.0 {
        entity.fell = false;
    }
    apply_water_current(entity, flow_sum);
    let lava_h = lava_height(entity, world);
    if lava_h > 0.0 && !is_fire_resistant_item(&entity.item.0) {
        // `Entity.baseTick` -> `Entity.lavaHurt`: 4 fire damage against item health 5.
        entity.health -= 4;
        if entity.health <= 0 {
            entity.removed = true;
            return false;
        }
    }

    if water_height > f64::from(0.1f32) {
        // setUnderwaterMovement: horizontal drag 0.99f, and a nudge of 5e-4f
        // upward while rising slower than 0.06f — items float, slowly.
        entity.vel[0] *= f64::from(0.99f32);
        entity.vel[2] *= f64::from(0.99f32);
        if entity.vel[1] < f64::from(0.06f32) {
            entity.vel[1] += f64::from(5.0e-4f32);
        }
    } else if lava_h > f64::from(0.1f32) {
        // setUnderLavaMovement: horizontal drag 0.95f, gentle upward drift.
        entity.vel[0] *= f64::from(0.95f32);
        entity.vel[2] *= f64::from(0.95f32);
        if entity.vel[1] < f64::from(0.06f32) {
            entity.vel[1] += f64::from(5.0e-4f32);
        }
    } else {
        entity.vel[1] -= ITEM_GRAVITY;
    }

    // A trapdoor can rotate into a resting item. ItemEntity tests its
    // deflated box before the resting skip, and ignores collisions for the
    // whole move while intersecting a block.
    let no_physics = escape_rng.is_some_and(|rng| {
        if !embedded_item(entity.pos, world) {
            return false;
        }
        escape_block(entity, world, rng);
        true
    });
    let horizontal_sqr = entity.vel[0] * entity.vel[0] + entity.vel[2] * entity.vel[2];
    let resting =
        entity.on_ground && horizontal_sqr <= 1.0e-5 && !(entity.tick_count + rest_phase.unwrap_or(entity.id)).is_multiple_of(4);
    if resting {
        // Even a rest-skipped tick re-applies block effects from the last
        // movements (`applyEffectsFromBlocksForLastMovements`): a sunk item in
        // a drag column keeps its velocity pinned downward, which is why the
        // flush tick never lifts it off the floor.
        apply_bubble_columns(entity, world);
        apply_webs(entity, world);
    } else {
        // Entity.move: an armed stuck multiplier scales this move per axis and
        // zeroes the velocity, then clears — a cobweb re-arms it every tick
        // the box still touches it.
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
        if no_physics {
            for (coordinate, distance) in entity.pos.iter_mut().zip(movement) {
                *coordinate += distance;
            }
        } else {
            move_with_collision(entity, world, in_flight, movement, version);
        }
        // Bubble columns and webs act during the move (`checkInsideBlocks`),
        // before drag.
        apply_bubble_columns(entity, world);
        apply_webs(entity, world);
        let drag = AIR_DRAG;
        let mut ground_drag = drag;
        if entity.on_ground {
            let below = block_below_affecting_movement(entity);
            ground_drag *= world.friction(below);
        }
        entity.vel[0] *= f64::from(ground_drag);
        entity.vel[1] *= if matches!(version, Some(3465..=4058)) {
            0.98
        } else {
            f64::from(drag)
        };
        entity.vel[2] *= f64::from(ground_drag);
        if entity.on_ground && entity.vel[1] < 0.0 {
            entity.vel[1] *= -0.5;
        }
    }

    // The second fluid pass, `updateFluidInteraction()` near the tail of
    // ItemEntity.tick: heights and currents recomputed at the post-move
    // position, and the current push applied again.
    let (_, flow_sum) = water_interaction(entity, world);
    apply_water_current(entity, flow_sum);
    if lava_height(entity, world) > 0.0 && !is_fire_resistant_item(&entity.item.0) {
        // `LavaFluid.entityInside` / `checkInsideBlocks` post-move lava hurt.
        entity.health -= 4;
        if entity.health <= 0 {
            entity.removed = true;
            return false;
        }
    }

    entity.age += 1;
    if entity.age >= ITEM_LIFETIME {
        entity.removed = true;
    }
    !entity.removed
}

/// ItemEntity's deflated overlap query tests the actual voxel shapes:
/// a vertical trapdoor intersects the item even when its cell centre is air.
fn embedded_item(pos: [f64; 3], world: &dyn CollisionWorld) -> bool {
    let (lo, hi) = item_aabb(pos);
    let min = lo.map(|x| x + 1.0e-7);
    let max = hi.map(|x| x - 1.0e-7);
    let cell_min = min.map(|x| x.floor() as i32);
    let cell_max = max.map(|x| x.floor() as i32);
    for x in cell_min[0]..=cell_max[0] {
        for y in cell_min[1].saturating_sub(1)..=cell_max[1] {
            for z in cell_min[2]..=cell_max[2] {
                let cell = Pos::new(x, y, z);
                let origin = [x, y, z].map(f64::from);
                let pieces = world.collision_slices(cell, 1);
                let hit = if pieces.is_empty() {
                    world.is_solid(cell) && min[1] < origin[1] + world.solid_height(cell)
                } else {
                    pieces.iter().any(|(a, b)| (0..3).all(|axis|
                        min[axis] < b[axis] + origin[axis] && max[axis] > a[axis] + origin[axis]
                    ))
                };
                if hit { return true; }
            }
        }
    }
    false
}

/// Entity.moveTowardsClosestSpace chooses the nearest of five open
/// neighbours. Only the selected axis gets a random kick.
fn escape_block(item: &mut ItemEntityState, world: &dyn CollisionWorld, rng: &mut crate::rng::JavaRandom) {
    use crate::pos::Dir;
    let [x, y, z] = item.pos;
    let centre = [x, y + ITEM_HEIGHT * 0.5, z];
    let [i, j, k] = centre.map(|c| c.floor() as i32);
    let cell = Pos::new(i, j, k);
    let mut best = (f64::INFINITY, Dir::Up, 1.0_f32);
    for dir in [Dir::North, Dir::South, Dir::West, Dir::East, Dir::Up] {
        let neighbour = cell.offset(dir);
        if world.is_solid(neighbour) && world.solid_height(neighbour) == 1.0
            && world.collision_slices(neighbour, 1).is_empty() {
            continue;
        }
        let c = centre[usize::from(dir.axis())];
        let fraction = c - c.floor();
        let (distance, sign) = if matches!(dir, Dir::South | Dir::East | Dir::Up) {
            (1.0 - fraction, 1.0)
        } else {
            (fraction, -1.0)
        };
        if distance < best.0 {
            best = (distance, dir, sign);
        }
    }
    item.vel = item.vel.map(|v| v * 0.75);
    item.vel[usize::from(best.1.axis())] = f64::from(best.2 * (rng.next_float() * 0.2 + 0.1));
}

/// `Entity.getBlockPosBelowThatAffectsMyMovement`: 0.500001 below the feet.
fn block_below_affecting_movement(entity: &ItemEntityState) -> Pos {
    Pos::new(
        entity.pos[0].floor() as i32,
        (entity.pos[1] - 0.500001).floor() as i32,
        entity.pos[2].floor() as i32,
    )
}

/// The item's AABB: `(min, max)`.
pub fn item_aabb(pos: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    (
        [pos[0] - ITEM_HALF_WIDTH, pos[1], pos[2] - ITEM_HALF_WIDTH],
        [
            pos[0] + ITEM_HALF_WIDTH,
            pos[1] + ITEM_HEIGHT,
            pos[2] + ITEM_HALF_WIDTH,
        ],
    )
}

/// Move with axis-clipped collision against solid blocks: Y first, then the
/// larger horizontal axis — `Entity.collideBoundingBox`'s order. A clipped
/// axis zeroes its velocity component; a downward Y clip sets `on_ground`.
/// `movement` is usually the velocity, but a stuck multiplier scales it.
/// `in_flight` are the boxes of blocks that pistons are moving.
fn move_with_collision(
    entity: &mut ItemEntityState,
    world: &dyn CollisionWorld,
    in_flight: &[([f64; 3], [f64; 3])],
    movement: [f64; 3],
    version: Option<i32>,
) {
    let (mut min, mut max) = item_aabb(entity.pos);
    let mut movement = movement;

    let attempted_y = movement[1];
    let clipped_y = {
        let clipped = world.clip_block_axis(min, max, 1, movement[1]);
        let clipped = clip_boxes(min, max, 1, clipped, in_flight);
        let hit = clipped != movement[1];
        min[1] += clipped;
        max[1] += clipped;
        movement[1] = clipped;
        hit
    };
    let x_first = movement[0].abs() > movement[2].abs();
    let order = if x_first { [0usize, 2] } else { [2, 0] };
    let mut clipped_horizontal = [false, false];
    for (index, &axis) in order.iter().enumerate() {
        let clipped = world.clip_block_axis(min, max, axis, movement[axis]);
        let clipped = clip_boxes(min, max, axis, clipped, in_flight);
        clipped_horizontal[index] = if world.has_partial_shapes() {
            // Entity.move uses Mth.equal for horizontal collision.
            (clipped - movement[axis]).abs() >= 1.0e-5
        } else {
            clipped != movement[axis]
        };
        min[axis] += clipped;
        max[axis] += clipped;
        movement[axis] = clipped;
    }

    // Entity.move only applies the position when the collided movement is
    // longer than sqrt(1e-7) — a gliding item's last sub-millimetre drifts
    // never land, which is what finally parks it. Collision flags and the
    // velocity zeroing below still run either way.
    let sqr = movement[0] * movement[0] + movement[1] * movement[1] + movement[2] * movement[2];
    if sqr > 1.0e-7 {
        entity.pos[0] += movement[0];
        entity.pos[1] += movement[1];
        entity.pos[2] += movement[2];
    }

    // Vanilla zeroes collided components and derives onGround from a downward
    // vertical collision of the attempted movement. Landing on a slime block
    // applies MC 26.2 bounce restitution (0.8 for non-living entities, with
    // partial gravity and linear partial air drag until landing, stopping
    // cleanly when `|vy| < gravity`).
    entity.on_ground = clipped_y && attempted_y < 0.0;
    // `Entity.checkFallDamage`.
    entity.fell |= movement[1] < 0.0;
    if entity.on_ground {
        entity.landed = std::mem::take(&mut entity.fell);
    }
    if clipped_y {
        // MC 26.2 bounced when `-vy >= gravity` (`iflt`); MC 26.4+ (`v5116`)
        // tightened `Entity.restituteMovementAfterCollisions` to `-vy > gravity` (`ifle`).
        let bounces_speed = if matches!(version, Some(5116..)) {
            entity.vel[1] < -ITEM_GRAVITY
        } else {
            entity.vel[1] <= -ITEM_GRAVITY
        };
        let bounced = if entity.on_ground && bounces_speed && attempted_y < 0.0 {
            let below = Pos::new(
                entity.pos[0].floor() as i32,
                (entity.pos[1] - 0.2).floor() as i32,
                entity.pos[2].floor() as i32,
            );
            if world.is_slime(below) {
                let frac = movement[1] / attempted_y;
                let drag = f64::from(AIR_DRAG);
                entity.vel[1] =
                    -(entity.vel[1] - ITEM_GRAVITY * frac) * 0.8 * (1.0 - (1.0 - drag) * frac);
                true
            } else {
                false
            }
        } else {
            false
        };
        if !bounced {
            entity.vel[1] = 0.0;
        }
    }
    if clipped_horizontal[0] || clipped_horizontal[1] {
        if order[0] == 0 && clipped_horizontal[0] || order[1] == 0 && clipped_horizontal[1] {
            entity.vel[0] = 0.0;
        }
        if order[0] == 2 && clipped_horizontal[0] || order[1] == 2 && clipped_horizontal[1] {
            entity.vel[2] = 0.0;
        }
    }
}

/// `Entity.collideBoundingBox` for any box: clip `movement` (Y first, then
/// the larger horizontal axis) and report which axes hit. Shared by items and
/// minecarts.
/// The same sweep, plus a list of other entities' boxes to clip against.
///
/// `Entity.collide` feeds `level.getEntityCollisions(this, box.expandTowards(v))`
/// into the same sweep the blocks go through, so an entity that collides with
/// entities is stopped by them exactly as it is stopped by a wall. Minecarts do,
/// and it turns out to be the whole story behind chains of touching carts: a
/// cart shoved into a neighbour it is already flush against does not move at
/// all, and has that axis of its velocity zeroed.
pub(crate) fn collide_move_among(
    world: &dyn CollisionWorld,
    mut min: [f64; 3],
    mut max: [f64; 3],
    movement: [f64; 3],
    obstacles: &[([f64; 3], [f64; 3])],
) -> ([f64; 3], [bool; 3]) {
    let mut movement = movement;
    let mut hit = [false; 3];
    if movement[1] != 0.0 {
        let clipped = clip_boxes(
            min,
            max,
            1,
            world.clip_block_axis(min, max, 1, movement[1]),
            obstacles,
        );
        hit[1] = clipped != movement[1];
        // Older servers gather possible obstacles from the original box,
        // expanded only by positive/negative travel. A NaN Y component gives
        // no expansion. Preserve that Y range for the horizontal sweeps so a
        // distant block cannot become an obstacle via a NaN-to-zero cast.
        if !clipped.is_nan() || !world.legacy_cart_physics() {
            min[1] += clipped;
            max[1] += clipped;
        }
        movement[1] = clipped;
    }
    let x_first = movement[0].abs() > movement[2].abs();
    let order: [usize; 2] = if x_first { [0, 2] } else { [2, 0] };
    for &axis in &order {
        if movement[axis] == 0.0 {
            continue;
        }
        let clipped = clip_boxes(
            min,
            max,
            axis,
            world.clip_block_axis(min, max, axis, movement[axis]),
            obstacles,
        );
        hit[axis] = hit[axis] || clipped != movement[axis];
        min[axis] += clipped;
        max[axis] += clipped;
        movement[axis] = clipped;
    }
    (movement, hit)
}

#[inline]
fn transverse_axes(axis: usize) -> [usize; 2] {
    match axis {
        0 => [1, 2],
        1 => [0, 2],
        _ => [0, 1],
    }
}

/// Clip a single-axis movement against other entities' boxes — `VoxelShape.collide`.
///
/// The `1e-7` slack is vanilla's, and it is load-bearing rather than cosmetic:
/// two carts parked at exactly 0.98 have boxes that miss touching by about
/// 1.8e-15 one way or 1.9e-8 the other, purely from the float arithmetic in
/// `0.98F`, and only a tolerance this size makes them reliably block each other.
#[inline]
pub(crate) fn clip_boxes(
    min: [f64; 3],
    max: [f64; 3],
    axis: usize,
    mut delta: f64,
    obstacles: &[([f64; 3], [f64; 3])],
) -> f64 {
    const EPSILON: f64 = 1.0e-7;
    if delta.is_nan() {
        return delta;
    }
    if delta.abs() < EPSILON {
        return 0.0;
    }
    let [a, b] = transverse_axes(axis);
    for (omin, omax) in obstacles {
        if delta.abs() < EPSILON {
            return 0.0;
        }
        // A box only blocks this axis if it overlaps on the other two.
        // Keep the disjoint tests in this direction: a NaN coordinate
        // satisfies neither comparison and does not reject the box.
        if min[a] >= omax[a] - EPSILON
            || max[a] <= omin[a] + EPSILON
            || min[b] >= omax[b] - EPSILON
            || max[b] <= omin[b] + EPSILON
        {
            continue;
        }
        // Written so NaN takes neither branch, as it does in Java: `f64::min`
        // and `max` discard NaN where this must propagate it.
        if delta > 0.0 {
            let room = omin[axis] - max[axis];
            if room >= -EPSILON && room < delta {
                delta = room;
            }
        } else if delta < 0.0 {
            let room = omax[axis] - min[axis];
            if room <= EPSILON && room > delta {
                delta = room;
            }
        }
    }
    delta
}

/// Clip a single-axis movement of the box `(min, max)` against solid blocks.
fn clip_axis<W: CollisionWorld + ?Sized>(
    world: &W,
    min: [f64; 3],
    max: [f64; 3],
    axis: usize,
    delta: f64,
) -> f64 {
    if delta == 0.0 {
        return 0.0;
    }
    // No gap compares smaller or larger than NaN. Keep the component
    // untouched and let the other axes clip in their usual order.
    if delta.is_nan() {
        return delta;
    }
    // Resolve the sweep direction once. Each cell and its voxel slices
    // can then use fixed indices for all three coordinates.
    match axis {
        0 => clip_block_sweep::<0, _>(world, min, max, delta),
        1 => clip_block_sweep::<1, _>(world, min, max, delta),
        2 => clip_block_sweep::<2, _>(world, min, max, delta),
        _ => unreachable!("a sweep needs a spatial axis"),
    }
}

fn clip_block_sweep<const AXIS: usize, W: CollisionWorld + ?Sized>(
    world: &W,
    min: [f64; 3],
    max: [f64; 3],
    mut delta: f64,
) -> f64 {
    let axis = AXIS;
    let [a, b] = transverse_axes(axis);
    // The swept region: everywhere the box passes through along this axis.
    let mut sweep_min = min;
    let mut sweep_max = max;
    if delta > 0.0 {
        sweep_max[axis] += delta;
    } else {
        sweep_min[axis] += delta;
    }
    const EPSILON: f64 = 1.0e-7;

    let lo = |v: f64| (v + EPSILON).floor() as i32;
    let hi = |v: f64| (v - EPSILON).floor() as i32;
    let partial = world.has_partial_shapes();
    let halo = i32::from(partial);
    let mut cell_min = [0, 1, 2].map(|i: usize| lo(sweep_min[i]).saturating_sub(halo));
    let mut cell_max = [0, 1, 2].map(|i: usize| hi(sweep_max[i]).saturating_add(halo));
    if let Some(b) = world.solid_bounds() {
        cell_min[axis] = cell_min[axis].max([b.min.x, b.min.y, b.min.z][axis]);
        cell_max[axis] = cell_max[axis].min([b.max.x, b.max.y, b.max.z][axis]);
    }
    let range = |axis: usize| cell_min[axis]..=cell_max[axis];
    for x in range(0) {
        for y in range(1) {
            for z in range(2) {
                if delta == 0.0 {
                    return delta;
                }
                let cell = Pos::new(x, y, z);
                if partial {
                    let pieces = world.collision_slices(cell, axis);
                    if !pieces.is_empty() {
                        let local = |[a, b, c]: [f64; 3]| {
                            [a - f64::from(x), b - f64::from(y), c - f64::from(z)]
                        };
                        delta = clip_boxes(local(min), local(max), axis, delta, pieces);
                        continue;
                    }
                }
                if !world.is_solid(cell) {
                    continue;
                }
                let block_min = [f64::from(x), f64::from(y), f64::from(z)];
                let block_max = [
                    block_min[0] + 1.0,
                    // Partial-height solids (soul sand: 14/16) top out early.
                    block_min[1] + world.solid_height(cell),
                    block_min[2] + 1.0,
                ];
                // BlockCollisions discards a full cube that merely touches
                // the swept bounds. Do the addition in server coordinates:
                // (14.02 - 0.02) touches exactly even though 14.02 - 14
                // is slightly less than 0.02.
                if partial {
                    let offset = world.physics_origin()[axis];
                    if min[axis] + offset + delta.min(0.0) >= block_max[axis] + offset
                        || max[axis] + offset + delta.max(0.0) <= block_min[axis] + offset
                    {
                        continue;
                    }
                }
                // Must overlap on the other two axes to matter.
                if !(min[a] + EPSILON < block_max[a]
                    && max[a] - EPSILON > block_min[a]
                    && min[b] + EPSILON < block_max[b]
                    && max[b] - EPSILON > block_min[b])
                {
                    continue;
                }
                if delta > 0.0 {
                    let gap = block_min[axis] - max[axis];
                    if gap >= -EPSILON && gap < delta {
                        delta = gap.max(0.0);
                    }
                } else {
                    let gap = block_max[axis] - min[axis];
                    if gap <= EPSILON && gap > delta {
                        delta = gap.min(0.0);
                    }
                }
            }
        }
    }
    delta
}

/// `ItemEntity.isMergable`.
fn is_mergable(entity: &ItemEntityState) -> bool {
    !entity.removed && entity.item.1 < 64 && entity.age < ITEM_LIFETIME
}

/// `mergeWithNeighbours` for the entity at `index`: absorb into the larger
/// stack within ±0.5 horizontally. The receiver keeps its id; an emptied
/// entity is discarded.
pub fn merge_neighbours(entities: &mut ItemEntities, index: usize) {
    if !is_mergable(&entities.items[index]) {
        return;
    }
    // An item carrying container contents (a dropped shulker box) never merges:
    // vanilla's `areMergable` fails on the component mismatch, and shulker
    // boxes stack to 1 anyway.
    if entities.contents.contains_key(&entities.items[index].id) {
        return;
    }
    let (pos, item_id) = {
        let e = &entities.items[index];
        (e.pos, e.item.0.clone())
    };
    let (min, max) = item_aabb(pos);
    for other_index in 0..entities.items.len() {
        if other_index == index {
            continue;
        }
        let other = &entities.items[other_index];
        if !is_mergable(other) || other.item.0 != item_id {
            continue;
        }
        if entities.contents.contains_key(&other.id) {
            continue;
        }
        let (omin, omax) = item_aabb(other.pos);
        let intersects = omin[0] < max[0] + 0.5
            && omax[0] > min[0] - 0.5
            && omin[1] < max[1]
            && omax[1] > min[1]
            && omin[2] < max[2] + 0.5
            && omax[2] > min[2] - 0.5;
        if !intersects {
            continue;
        }
        let total = entities.items[index].item.1 as u32 + other.item.1 as u32;
        if total > 64 {
            continue; // areMergable refuses over-full merges
        }
        // `tryToMerge`: the larger stack receives, and of two equal ones the
        // stack that is not looking.
        let (receiver, giver) = if entities.items[other_index].item.1 < entities.items[index].item.1
        {
            (index, other_index)
        } else {
            (other_index, index)
        };
        let (delay, age) = (entities.items[giver].pickup_delay, entities.items[giver].age);
        let kept = &mut entities.items[receiver];
        kept.item.1 = total as u8;
        kept.pickup_delay = kept.pickup_delay.max(delay);
        kept.age = kept.age.min(age);
        entities.items[giver].item.1 = 0;
        entities.items[giver].removed = true;
        if entities.items[index].removed {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    struct Floor;

    #[test]
    fn clipping_checks_both_transverse_axes_and_preserves_nan_comparisons() {
        for axis in 0..3 {
            let mut lo = [0.0; 3];
            lo[axis] = 1.25;
            let obstacle = [(lo, [2.0; 3])];
            let clip = |max| clip_boxes([0.0; 3], max, axis, 0.5, &obstacle);
            assert_eq!(clip([1.0; 3]), 0.25);
            for other in (0..3).filter(|&i| i != axis) {
                let mut max = [1.0; 3];
                max[other] = 1.0e-7;
                assert_eq!(clip(max), 0.5);
                max[other] = f64::NAN;
                assert_eq!(clip(max), 0.25);
            }
        }
    }

    impl CollisionWorld for Floor {
        fn is_solid(&self, pos: Pos) -> bool {
            pos.y < 0
        }
        fn friction(&self, _pos: Pos) -> f32 {
            0.6
        }
    }

    fn item_at(y: f64) -> ItemEntityState {
        ItemEntityState {
            id: 0,
            item: ("minecraft:redstone".to_string(), 1),
            pos: [0.5, y, 0.5],
            vel: [0.0; 3],
            on_ground: false,
            tick_count: 0,
            age: 0,
            health: 5,
            pickup_delay: 0,
            removed: false,
            stuck: None,
            prev_pos: [0.5, y, 0.5],
            fell: false,
            landed: false,
        }
    }

    #[test]
    fn a_falling_item_accelerates_with_gravity_and_drag() {
        // First tick: v.y = (0 - 0.04) * 0.98, applied before the multiply —
        // position moves by the pre-drag velocity.
        let mut item = item_at(3.0);
        tick_item(&mut item, &Floor);
        assert!((item.pos[1] - (3.0 - 0.04)).abs() < 1e-12);
        assert!((item.vel[1] - (-0.04 * 0.98f32 as f64)).abs() < 1e-9);
    }

    #[test]
    fn an_item_lands_on_the_floor_and_stays() {
        let mut item = item_at(2.0);
        for _ in 0..200 {
            tick_item(&mut item, &Floor);
        }
        assert!(item.on_ground, "must come to rest");
        assert!(
            (item.pos[1] - 0.0).abs() < 1e-9,
            "rests exactly on the floor: {}",
            item.pos[1]
        );
    }

    #[test]
    fn resting_items_do_not_move() {
        let mut item = item_at(1.0);
        for _ in 0..100 {
            tick_item(&mut item, &Floor);
        }
        let rest = item.pos;
        for _ in 0..100 {
            tick_item(&mut item, &Floor);
        }
        assert_eq!(rest, item.pos, "a settled item's position is fixed");
    }

    #[test]
    fn merging_prefers_the_larger_stack_and_discards_the_other() {
        let mut entities = ItemEntities::default();
        entities.spawn(
            ("minecraft:redstone".to_string(), 3),
            [0.4, 0.0, 0.5],
            [0.0; 3],
            0,
        );
        entities.spawn(
            ("minecraft:redstone".to_string(), 5),
            [0.6, 0.0, 0.5],
            [0.0; 3],
            0,
        );
        merge_neighbours(&mut entities, 0);
        let alive: Vec<_> = entities.items.iter().filter(|e| !e.removed).collect();
        assert_eq!(alive.len(), 1);
        assert_eq!(alive[0].item.1, 8, "counts combine");
        assert_eq!(alive[0].id, 1, "the larger stack is the receiver");
    }

    #[test]
    fn ids_are_assigned_in_spawn_order() {
        let mut entities = ItemEntities::default();
        let a = entities.spawn(("minecraft:stone".to_string(), 1), [0.0; 3], [0.0; 3], 0);
        let b = entities.spawn(("minecraft:stone".to_string(), 1), [0.0; 3], [0.0; 3], 0);
        assert_eq!((a, b), (0, 1));
        let ids: HashSet<u32> = entities.items.iter().map(|e| e.id).collect();
        assert_eq!(ids.len(), 2);
    }
}
