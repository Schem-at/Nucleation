use super::descriptor::DescriptorRef;
use crate::blockpedia::physics;
use crate::entity_kind::{EntityKind, EntityTable};
use crate::state::StateRegistry;

/// The block's explosion resistance. Air contributes no resistance. As before,
/// an unknown block at the explosion site is an error rather than a guess.
pub fn blast_resistance(name: &str) -> Option<f32> {
    let p = physics::descriptor(name)
        .or_else(|| (name == "minecraft:chain").then(|| physics::descriptor("minecraft:iron_chain")).flatten())
        .unwrap_or_else(|| panic!("an explosion reached {name}, whose blast resistance is unknown"));
    (!p.is_air()).then(|| p.blast_resistance())
}

/// Registered default stack size for comparator fullness and hopper merges.
/// Preserve the historical 64-item fallback for unregistered items.
#[inline]
pub fn max_stack(id: &str) -> u8 {
    // Fast direct-mapped thread-local cache avoiding SipHash + memcmp inside
    // blockpedia's global item table on every comparator analog signal query.
    // Falls back to the exact blockpedia lookup on miss.
    std::thread_local! {
        #[allow(clippy::type_complexity)]
        static CACHE: std::cell::RefCell<[Option<(Box<str>, u8)>; 32]> =
            const { std::cell::RefCell::new([const { None }; 32]) };
    }
    let bytes = id.as_bytes();
    let len = bytes.len();
    let slot = if len == 0 {
        0
    } else {
        (len.wrapping_mul(31)
            ^ (bytes[len - 1] as usize)
            ^ ((bytes[len >> 1] as usize) << 2)
            ^ ((bytes[len.saturating_sub(3)] as usize) << 1))
            & 31
    };
    CACHE.with(|cell| {
        if let Ok(cache) = cell.try_borrow() {
            if let Some((ref key, val)) = cache[slot] {
                if key.as_ref() == id {
                    return val;
                }
            }
        }
        let val = physics::item_max_stack_size(id).unwrap_or(64) as u8;
        if let Ok(mut cache) = cell.try_borrow_mut() {
            cache[slot] = Some((Box::from(id), val));
        }
        val
    })
}

/// Every minecart variant shares one hitbox — furnace, chest, hopper and TNT
/// carts included. A furnace minecart is dimensionally an ordinary cart.
///
/// `EntityDimensions.scalable(0.98F, 0.7F)` — float literals, so the real box is
/// 0.9800000190734863 by 0.699999988079071. The width's eighth decimal is
/// observable now that carts clip against each other: `cart_gap` measures a
/// squeezed approach as 0.009999981, which is the float width and not the
/// decimal one.
const CART_BOX: (f64, f64) = (0.98_f32 as f64, 0.7_f32 as f64);

/// The seats measured on a plain minecart; see
/// [`crate::entity_kind::EntityBehaviour::seat_for`].
///
/// Only the plain cart is measured. The container and furnace variants share its
/// *hitbox*, but an attachment point is not a hitbox — none of them was put
/// under the oracle, so none of them is assumed to match, and each carries an
/// empty seat list.
const MINECART_SEATS: &[(&str, [f64; 3])] = &[
    ("minecraft:blaze", [0.0, 0.1875, 0.0]),
    ("minecraft:small_fireball", [0.0, 0.1875, 0.0]),
    ("minecraft:villager", [0.0, 0.0, 0.0]),
    // PassengerProbe.java, 1.20.2, 1.20.4, 24w33a and 1.21.3.
    // The attachment components are floats. Keep their promoted values.
    // Creaking was probed separately in 1.21.5 and 1.21.6.
    ("minecraft:creaking", [0.0, 0.1875, 0.0]),
    ("minecraft:pig", [0.0, 0.1875, 0.0]),
    ("minecraft:chicken", [0.0, 0.1875, 0.0]),
    ("minecraft:zombified_piglin", [0.0, 0.1875 - 0.7_f32 as f64, 0.0]),
    (
        "minecraft:baby_zombified_piglin",
        [0.0, 0.1875 - 0.35_f32 as f64, 0.0],
    ),
    ("minecraft:armadillo", [0.0, 0.1875, 0.0]),
    ("minecraft:pillager", [0.0, 0.1875 - 0.6_f32 as f64, 0.0]),
    ("minecraft:skeleton", [0.0, 0.1875 - 0.7_f32 as f64, 0.0]),
    ("minecraft:wither_skeleton", [0.0, -0.6875, 0.0]),
    ("minecraft:shulker", [0.0, 0.1875, 0.0]),
    ("minecraft:witch", [0.0, 0.1875, 0.0]),
    ("minecraft:allay", [0.0, 0.1875 + 0.04_f32 as f64, 0.0]),
    ("minecraft:strider", [0.0, 0.1875, 0.0]),
    ("minecraft:goat", [0.0, 0.1875, 0.0]),
    ("minecraft:enderman", [0.0, 0.1875, 0.0]),
    ("minecraft:cow", [0.0, 0.1875, 0.0]),
    ("minecraft:llama", [0.0, 0.1875, 0.0]),
    ("minecraft:wolf", [0.0, 0.1875, 0.0]),
    ("minecraft:parrot", [0.0, 0.1875, 0.0]),
    ("minecraft:glow_squid", [0.0, 0.1875, 0.0]),
];

/// PassengerProbe on 1.19.4 and 1.20.1 (DataVersions 3337 and 3465). These offsets are
/// doubles. In particular, a pillager and a skeleton sit at different heights.
pub(crate) fn legacy_minecart_seat(rider: &str) -> Option<[f64; 3]> {
    let y = match rider {
        "minecraft:pig" | "minecraft:chicken" | "minecraft:strider" | "minecraft:goat"
        | "minecraft:cow" | "minecraft:llama" | "minecraft:wolf" | "minecraft:parrot" => 0.14,
        "minecraft:zombified_piglin" | "minecraft:pillager" | "minecraft:witch" => -0.45,
        "minecraft:skeleton" | "minecraft:wither_skeleton" => -0.6,
        "minecraft:shulker" => 0.1875,
        "minecraft:allay" => 0.4,
        "minecraft:blaze"
        | "minecraft:villager"
        | "minecraft:enderman"
        | "minecraft:glow_squid" => 0.0,
        _ => return None,
    };
    Some([0.0, y, 0.0])
}

/// The pale-oak boat seat used by the decorated elevator.
///
/// Captured in vanilla 26.2 with `TraceCapture --spawn ...:ride`: after the
/// first vehicle tick a silverfish is pinned at the boat position plus exactly
/// 3/16 block on Y and remains there. The fixture's 192 saved pairs carry the
/// same offset once their source-world passenger positions are translated back
/// from the litematic region origin.
const PALE_OAK_BOAT_SEATS: &[(&str, [f64; 3])] = &[("minecraft:silverfish", [0.0, 0.1875, 0.0])];

/// Measured bamboo chest raft seat in MC 26.3: raft at y=18.1875 carries a
/// breeze passenger at y=18.6875 (+0.5 exactly).
const BAMBOO_CHEST_RAFT_SEATS: &[(&str, [f64; 3])] = &[("minecraft:breeze", [0.0, 0.5, 0.0])];

/// Measured nested rider seats on chickens (chicken jockeys) and striders
/// (stacked striders) from 1.21–1.21.5 world saves.
const CHICKEN_SEATS: &[(&str, [f64; 3])] = &[
    ("minecraft:baby_zombified_piglin", [0.0, 0.35, 0.0]),
    ("minecraft:zombified_piglin", [0.0, 0.35, 0.0]),
];
const STRIDER_SEATS: &[(&str, [f64; 3])] = &[("minecraft:strider", [0.0, 1.7_f32 as f64, 0.0])];

/// Every entity kind this engine models, in one place.
///
/// The entity-side counterpart of [`register_all`]: one row per type, and a
/// type with no row is refused by name wherever it turns up. See
/// [`crate::entity_kind`] for what a row has to say and why.
///
/// Dimensions are the game's own (`tools/gametest/src/EntityDims.java`); the
/// cart column of `obstructs_a_cart` is measured in
/// `tools/gametest/captures/cart_body*.entities.log`.
pub fn entity_table() -> EntityTable {
    use crate::entity_kind::EntityMotion::{Frozen, Item, Minecart, Projectile};
    let mut table = EntityTable::new();

    // --- minecarts ----------------------------------------------------------
    // Cart on cart: `cart_body` drops one onto another and it rests at
    // 1.699999988079071 — the lower cart's exact float top. The five cart-cart
    // goldens are the horizontal half of the same fact.
    for (name, seats) in [
        ("minecraft:minecart", MINECART_SEATS),
        ("minecraft:furnace_minecart", &[][..]),
        ("minecraft:chest_minecart", &[][..]),
        ("minecraft:hopper_minecart", &[][..]),
        ("minecraft:tnt_minecart", &[][..]),
    ] {
        table.add(EntityKind {
            name,
            width: CART_BOX.0,
            height: CART_BOX.1,
            obstructs_a_cart: true,
            motion: Minecart,
            seats,
        });
    }

    // --- item entities ------------------------------------------------------
    // `cart_body4`: an authored item on the rail, and a cart dropped on one,
    // both reproduce the empty control to the last digit.
    table.add(EntityKind {
        name: "minecraft:item",
        width: 0.25,
        height: 0.25,
        obstructs_a_cart: false,
        motion: Item,
        seats: &[],
    });

    // --- projectiles, frozen ------------------------------------------------
    // Every projectile measured is transparent to a cart, in both axes.
    //
    // Verified against the oracle in `fireball_reach.json`, which walks both
    // fireballs across a weighted plate's touch box and finds the edge exactly
    // where these widths put it: the dragon registers at 0.90 from centre and
    // not at 0.95, the small one at 0.55 and not at 0.65.
    for name in ["minecraft:dragon_fireball", "minecraft:fireball"] {
        table.add(EntityKind {
            name,
            width: 1.0,
            height: 1.0,
            obstructs_a_cart: false,
            motion: Frozen,
            seats: &[],
        });
    }
    table.add(EntityKind {
        name: "minecraft:small_fireball",
        width: 0.3125,
        height: 0.3125,
        obstructs_a_cart: false,
        motion: Frozen,
        seats: &[],
    });

    // PassengerProbe.java measures EntityType dimensions, positionRider and
    // canCollideWith on both the carrier and an unrelated cart. All these
    // adult riders obstruct the latter. Only mounted instances are supported.
    for (name, width, height) in [
        ("minecraft:pig", 0.9_f32, 0.9_f32),
        ("minecraft:chicken", 0.4, 0.7),
        ("minecraft:creaking", 0.9, 2.7),
        ("minecraft:zombified_piglin", 0.6, 1.95),
        ("minecraft:baby_zombified_piglin", 0.3, 0.975),
        ("minecraft:armadillo", 0.7, 0.65),
        ("minecraft:pillager", 0.6, 1.95),
        ("minecraft:skeleton", 0.6, 1.99),
        ("minecraft:wither_skeleton", 0.7, 2.4),
        ("minecraft:shulker", 1.0, 1.0),
        ("minecraft:allay", 0.35, 0.6),
        ("minecraft:strider", 0.9, 1.7),
        ("minecraft:goat", 0.9, 1.3),
        ("minecraft:enderman", 0.6, 2.9),
        ("minecraft:cow", 0.9, 1.4),
        ("minecraft:llama", 0.9, 1.87),
        ("minecraft:wolf", 0.6, 0.85),
        ("minecraft:parrot", 0.5, 0.9),
        ("minecraft:glow_squid", 0.8, 0.8),
    ] {
        let seats = match name {
            "minecraft:chicken" => CHICKEN_SEATS,
            "minecraft:strider" => STRIDER_SEATS,
            _ => &[],
        };
        table.add(EntityKind {
            name,
            width: f64::from(width),
            height: f64::from(height),
            obstructs_a_cart: true,
            motion: crate::entity_kind::EntityMotion::Passenger,
            seats,
        });
    }

    // --- mobs, frozen -------------------------------------------------------
    // `EntityType.VILLAGER` is `sized(0.6F, 1.95F)`, and both literals are
    // **floats**: 0.6000000238418579 by 1.9500000476837158. Written as decimals
    // until a cart could stand on one, at which point the eighth decimal became
    // observable and wrong — `blaze_ride_ai` rests a cart on a villager at
    // exactly `2.950000047683716`, which is 1.0 + 1.95f and not 1.0 + 1.95.
    //
    // `cart_body2`: a furnace cart rolling east stops with its east face at
    // 6.199999988079071, which is the blaze's and the villager's west face to
    // the last bit.
    table.add(EntityKind {
        name: "minecraft:villager",
        width: 0.6_f32 as f64,
        height: 1.95_f32 as f64,
        obstructs_a_cart: true,
        motion: Frozen,
        seats: &[],
    });
    // `EntityType.WITCH` is `sized(0.6F, 1.95F)` — the villager's box. The
    // corpus summons one as an explosion's knockback target; the *type* still
    // registers Frozen, and the summoned instance carries ballistic physics.
    table.add(EntityKind {
        name: "minecraft:witch",
        width: 0.6_f32 as f64,
        height: 1.95_f32 as f64,
        obstructs_a_cart: true,
        motion: Frozen,
        seats: &[],
    });
    // The record 3x3 door's two riders. Registry says `sized(0.6F, 1.8F)`, and
    // `blaze_reach.entities.log` walks a blaze across a weighted plate's touch
    // box at twelve offsets and agrees at all twelve: clear at 1.76 and 11.24,
    // touching at 5.77 and 15.23, which bounds the half-width in (0.2925,
    // 0.3025). The four baby-villager offsets are the cross-check — a 0.49-wide
    // body reads clear at 17.81 and 27.19 and a blaze reads *touching*, so the
    // width cannot be the baby's.
    //
    // Height is bounded the same way by a plate two blocks up: a blaze with its
    // feet at 1.205 reaches it and one at 1.195 does not, so the height is in
    // (1.795, 1.805). `blaze_reach_villager_control.entities.log` is the
    // negative control — the same rig, a 1.95-tall villager, and *both* plates
    // fire. Written as the float the registry holds because the eighth decimal
    // is observable: in `blaze_ride_ai` a cart dropped onto a blaze settles at
    // exactly 1.0 + 1.7999999523162842.
    table.add(EntityKind {
        name: "minecraft:blaze",
        width: 0.6_f32 as f64,
        height: 1.8_f32 as f64,
        obstructs_a_cart: true,
        motion: Frozen,
        seats: &[],
    });

    // --- the two the vehicle predicate was rewritten for ---------------------
    // A boat is **not** a `LivingEntity` and stops a cart dead. Two independent
    // captures put a cart on top of one and it rests at y = 1.5625 on a boat at
    // 1.0 (`cart_body` id 11, `cart_body2` id 22) — a top of 0.5625 exactly. The
    // sideways half is `cart_body2` lane z = 7.5: a furnace cart driving east
    // stops at x = 5.322499990463257, whose east face is 5.322499990463257 +
    // 0.98f/2 = 5.8125, so the boat's west face is 6.5 − 0.6875 and the width is
    // 1.375. The registry agrees exactly: `sized(1.375F, 0.5625F)`. Both
    // literals are dyadic — 11/8 and 9/16 — so float and decimal cannot differ
    // here, unlike the mobs above.
    //
    // No seat: `blaze_ride` measured riders on a *minecart* only, and a boat is
    // the vehicle people actually ride. Until one is put under the oracle, a
    // passenger on a boat refuses.
    table.add(EntityKind {
        name: "minecraft:oak_boat",
        width: 1.375,
        height: 0.5625,
        obstructs_a_cart: true,
        motion: Frozen,
        seats: &[],
    });
    // Every boat wood uses AbstractBoat's 1.375 × 0.5625 box. The pale-oak
    // variant is registered separately because it is the measured carrier in
    // `Elevator Decorated.litematic`, including its silverfish seat.
    table.add(EntityKind {
        name: "minecraft:pale_oak_boat",
        width: 1.375,
        height: 0.5625,
        obstructs_a_cart: true,
        motion: Frozen,
        seats: PALE_OAK_BOAT_SEATS,
    });
    table.add(EntityKind {
        name: "minecraft:bamboo_chest_raft",
        width: 1.375,
        height: 0.5625,
        obstructs_a_cart: true,
        motion: Frozen,
        seats: BAMBOO_CHEST_RAFT_SEATS,
    });
    table.add(EntityKind {
        name: "minecraft:breeze",
        width: 0.6_f32 as f64,
        height: 1.77_f32 as f64,
        obstructs_a_cart: true,
        motion: crate::entity_kind::EntityMotion::Passenger,
        seats: &[],
    });
    table.add(EntityKind {
        name: "minecraft:iron_golem",
        width: 1.4_f32 as f64,
        height: 2.7_f32 as f64,
        obstructs_a_cart: true,
        motion: Frozen,
        seats: &[],
    });
    table.add(EntityKind {
        name: "minecraft:arrow",
        width: 0.5_f32 as f64,
        height: 0.5_f32 as f64,
        obstructs_a_cart: false,
        motion: Projectile,
        seats: &[],
    });
    for name in ["minecraft:breeze_wind_charge", "minecraft:wind_charge"] {
        table.add(EntityKind {
            name,
            width: 0.3125_f32 as f64,
            height: 0.3125_f32 as f64,
            obstructs_a_cart: false,
            motion: Projectile,
            seats: &[],
        });
    }
    // Vanilla 26.2's registry reports `sized(0.4F, 0.3F)`. A furnace cart
    // driven into a no-AI silverfish stops flush at its 0.4f west face, so it
    // participates in the same measured cart-obstacle rule as the other mobs.
    table.add(EntityKind {
        name: "minecraft:silverfish",
        width: 0.4_f32 as f64,
        height: 0.3_f32 as f64,
        obstructs_a_cart: true,
        motion: Frozen,
        seats: &[],
    });
    // An armor stand **is** a `LivingEntity` and a cart falls straight through
    // it — the measurement that refutes "living is solid". `cart_body` drops a
    // cart from y = 3 onto a stand at y = 1 and it lands on the *floor* at 1.0,
    // not on the stand; `cart_body2` lane z = 10.5 drives a furnace cart at it
    // and the cart is still rolling (x = 5.7646, v = 0.0261) on the last tick,
    // where the boat lane one row over stopped dead. `ArmorStand.isPushable` is
    // overridden to `false` and it cannot be collided with, so vanilla's
    // `canBeCollidedWith() || isPushable()` says the same thing.
    //
    // The box is the game's own `sized(0.5F, 1.975F)`; 1.975f is
    // 1.9750000238418579 and is written as the float for the same reason the
    // mobs above are. Nothing measures it yet — a cart never touches it — but a
    // non-marker armor stand does trigger pressure plates
    // (`ArmorStand.isIgnoringBlockTriggers` returns `isMarker()`), so the box is
    // load-bearing the moment one stands on a plate.
    table.add(EntityKind {
        name: "minecraft:armor_stand",
        width: 0.5,
        height: 1.975_f32 as f64,
        obstructs_a_cart: false,
        motion: Frozen,
        seats: &[],
    });
    for name in ["minecraft:item_frame", "minecraft:glow_item_frame"] {
        table.add(EntityKind {
            name,
            width: 0.75,
            height: 0.75,
            obstructs_a_cart: false,
            motion: Frozen,
            seats: &[],
        });
    }

    table
}

/// How many inventory slots a container block has.
///
/// Sizes are the block entities' declared container sizes (`BarrelBlockEntity`
/// and `ChestBlockEntity` are 27, `HopperBlockEntity` 5, `DispenserBlockEntity`
/// 9). Hoppers, droppers and dispensers appear here so their inventories load,
/// even though their behaviours are not implemented yet — they stay
/// unregistered and loud until they are.
pub fn container_slots(name: &str) -> Option<u32> {
    slots_for(name, is_shulker_box(name))
}

pub(super) fn slots_for(name: &str, shulker: bool) -> Option<u32> {
    match name {
        "minecraft:barrel" | "minecraft:chest" | "minecraft:trapped_chest" => Some(27),
        _ if shulker => Some(27),
        "minecraft:hopper" => Some(5),
        "minecraft:jukebox" | "minecraft:decorated_pot" => Some(1),
        "minecraft:dropper" | "minecraft:dispenser" | "minecraft:crafter" => Some(9),
        "minecraft:furnace" | "minecraft:blast_furnace" | "minecraft:smoker" => Some(3),
        "minecraft:chiseled_bookshelf" => Some(6),
        _ => None,
    }
}

/// Java evaluates these predicates separately. Soul sand conducts despite
/// its inset collision shape, while glass fills a cell without conducting.
pub(super) fn is_conductor(descriptor: &DescriptorRef<'_>) -> bool {
    descriptor.physics.is_some_and(|p| p.redstone_conductor())
}

pub(super) fn is_full_cube(descriptor: &DescriptorRef<'_>) -> bool {
    descriptor.physics.is_some_and(|p| p.collision_full_cube())
}

/// Collision and friction tables for item physics, indexed by `StateId`.
///
/// Friction is `Block.getFriction` from the `Blocks` static initialiser: 0.6
/// default, slime 0.8, ice/packed/frosted 0.98, blue ice 0.989. The third
/// table is each solid state's collision-box height (soul sand tops at 14/16;
/// everything else solid is a full cube here). The fourth marks cobwebs,
/// whose `entityInside` sets the stuck-speed multiplier.
pub fn physics_tables(registry: &StateRegistry) -> (Vec<bool>, Vec<f32>, Vec<f32>, Vec<bool>) {
    let descriptors = parsed_descriptors(registry);
    physics_tables_from(&descriptors)
}

fn parsed_descriptors(registry: &StateRegistry) -> Vec<Option<DescriptorRef<'_>>> {
    registry
        .descriptors_slice()
        .iter()
        .map(|d| {
            let s: &str = d;
            // Air and redstone_wire have all-default environment properties
            // (non-solid, friction 0.6, height 1.0, not web/water/lava/rail/conductor).
            if s == "minecraft:air" || s.starts_with("minecraft:redstone_wire") {
                None
            } else {
                Some(DescriptorRef::parse(s))
            }
        })
        .collect()
}

fn physics_tables_from(
    descriptors: &[Option<DescriptorRef<'_>>],
) -> (Vec<bool>, Vec<f32>, Vec<f32>, Vec<bool>) {
    let mut solidity = Vec::with_capacity(descriptors.len());
    let mut frictions = Vec::with_capacity(descriptors.len());
    let mut heights = Vec::with_capacity(descriptors.len());
    let mut webs = Vec::with_capacity(descriptors.len());
    for descriptor in descriptors {
        let (solid, friction, height, web) = match descriptor {
            None => (false, 0.6, 1.0, false),
            Some(d) => {
                let friction = match d.name {
                    "minecraft:slime_block" => 0.8,
                    "minecraft:ice" | "minecraft:packed_ice" | "minecraft:frosted_ice" => 0.98,
                    "minecraft:blue_ice" => 0.989,
                    _ => 0.6,
                };
                match d.name {
                    "minecraft:soul_sand" => (true, friction, 0.875, false),
                    "minecraft:cobweb" => (false, friction, 1.0, true),
                    "minecraft:piston" | "minecraft:sticky_piston" => (true, friction, 1.0, false),
                    _ if matches!(d.kind(), "minecraft:carpet" | "minecraft:wool_carpet" | "minecraft:mossy_carpet") => {
                        (true, friction, 0.0625, false)
                    }
                    _ if d.trapdoor()
                        && d.get("half") == Some("top")
                        && d.get("open") == Some("false") =>
                    {
                        (true, friction, 1.0, false)
                    }
                    "minecraft:hopper" => (true, friction, 0.6875, false),
                    _ => (is_full_cube(d), friction, 1.0, false),
                }
            }
        };
        solidity.push(solid);
        frictions.push(friction);
        heights.push(height);
        webs.push(web);
    }
    (solidity, frictions, heights, webs)
}

/// Fluid tables for item physics, indexed by `StateId`: the water in each
/// state and whether it is a bubble column (`Some(drag_down)`).
pub fn fluid_tables(
    registry: &StateRegistry,
) -> (Vec<Option<crate::fluid::WaterKind>>, Vec<Option<bool>>) {
    let descriptors = parsed_descriptors(registry);
    fluid_tables_from(&descriptors)
}

fn fluid_tables_from(
    descriptors: &[Option<DescriptorRef<'_>>],
) -> (Vec<Option<crate::fluid::WaterKind>>, Vec<Option<bool>>) {
    let mut water_kinds = Vec::with_capacity(descriptors.len());
    let mut bubble_kinds = Vec::with_capacity(descriptors.len());
    for descriptor in descriptors {
        let (water, bubble) = match descriptor {
            None => (None, None),
            Some(d) => match d.name {
                "minecraft:water" => {
                    let level = d.get("level").and_then(|l| l.parse().ok()).unwrap_or(0);
                    (Some(crate::fluid::WaterKind::from_level(level)), None)
                }
                "minecraft:bubble_column" => (
                    Some(crate::fluid::WaterKind::Source),
                    Some(d.get("drag") == Some("true")),
                ),
                _ if d.get("waterlogged") == Some("true") => {
                    (Some(crate::fluid::WaterKind::Source), None)
                }
                _ => (None, None),
            },
        };
        water_kinds.push(water);
        bubble_kinds.push(bubble);
    }
    (water_kinds, bubble_kinds)
}

/// Lava per state, indexed by `StateId` — the lava analog of
/// [`fluid_tables`], separate because most wiring recipes never need it.
/// Lava reuses the water-kind vocabulary: source / flowing(n) / falling is
/// a property of the level, not the material.
pub fn lava_table(registry: &StateRegistry) -> Vec<Option<crate::fluid::WaterKind>> {
    let descriptors = parsed_descriptors(registry);
    lava_table_from(&descriptors)
}

fn lava_table_from(descriptors: &[Option<DescriptorRef<'_>>]) -> Vec<Option<crate::fluid::WaterKind>> {
    let mut lava_kinds = Vec::with_capacity(descriptors.len());
    for descriptor in descriptors {
        lava_kinds.push(match descriptor {
            Some(d) if d.name == "minecraft:lava" => {
                let level = d.get("level").and_then(|l| l.parse().ok()).unwrap_or(0);
                Some(crate::fluid::WaterKind::from_level(level))
            }
            _ => None,
        });
    }
    lava_kinds
}

/// All construction-time physics tables, parsing each descriptor once.
///
/// The nested tuples are the values returned by [`physics_tables`],
/// [`fluid_tables`], [`lava_table`] and [`rail_tables`], in that order.
#[allow(clippy::type_complexity)]
pub fn environment_tables(
    registry: &StateRegistry,
) -> (
    (Vec<bool>, Vec<f32>, Vec<f32>, Vec<bool>),
    (Vec<Option<crate::fluid::WaterKind>>, Vec<Option<bool>>),
    Vec<Option<crate::fluid::WaterKind>>,
    (Vec<Option<crate::minecart::Rail>>, Vec<bool>),
) {
    let descriptors = parsed_descriptors(registry);
    (
        physics_tables_from(&descriptors),
        fluid_tables_from(&descriptors),
        lava_table_from(&descriptors),
        rail_tables_from(&descriptors),
    )
}


/// Whether a block descriptor is a full collision cube — `isCollisionShapeFullBlock`
/// against an empty world, which is what `StructureTemplate.addToLists` uses to
/// decide a placed block's update-pass group.
pub fn is_collision_full_cube(descriptor: &str) -> bool {
    physics::descriptor(descriptor).is_some_and(|p| p.collision_full_cube())
}

/// Whether a block's shape depends on its surroundings (`hasDynamicShape`).
pub fn has_dynamic_shape(descriptor: &str) -> bool {
    physics::descriptor(descriptor).is_some_and(|p| p.dynamic_shape())
}

pub(crate) fn is_shulker_box(name: &str) -> bool {
    physics::descriptor(name).is_some_and(|p| p.kind() == "minecraft:shulker_box")
}


/// Admission policy for material without simulated behaviour. It deliberately
/// does not decide collision, conduction, or resistance. Those remain state
/// facts even for an unimplemented block. The registration pass gives explicit
/// behaviours (including leaves, powder, fences and walls) priority.
///
/// Keep unknown kinds out, even if they have an ordinary cube's geometry.
/// These are reviewed vanilla block types and selected decorations from types
/// where the whole family has not been admitted.
pub(super) fn is_material(d: &DescriptorRef<'_>) -> bool {
    // A fallback block kind alone does not guarantee inert material. A bush
    // that cannot survive in air, for example, needs a survival update.
    if matches!(d.kind(), "minecraft:block" | "minecraft:rotated_pillar") {
        return d.physics.is_some_and(|p| {
            !p.requires_support() && !p.has_gravity() && !p.signal_source() && !p.has_block_entity()
        });
    }
    matches!(
        d.kind(),
        "minecraft:amethyst"
            | "minecraft:amethyst_cluster"
            | "minecraft:anvil"
            | "minecraft:bamboo_sapling"
            | "minecraft:banner"
            | "minecraft:base_coral_fan"
            | "minecraft:base_coral_plant"
            | "minecraft:base_coral_wall_fan"
            | "minecraft:beacon"
            | "minecraft:beehive"
            | "minecraft:bonemealable_feature_placer"
            | "minecraft:brewing_stand"
            | "minecraft:budding_amethyst"
            | "minecraft:cactus_flower"
            | "minecraft:cake"
            | "minecraft:carpet"
            | "minecraft:cartography_table"
            | "minecraft:cave_vines"
            | "minecraft:ceiling_hanging_sign"
            | "minecraft:chain"
            | "minecraft:chiseled_book_shelf"
            | "minecraft:chorus_flower"
            | "minecraft:colored_falling"
            | "minecraft:concrete_powder"
            | "minecraft:conduit"
            | "minecraft:coral"
            | "minecraft:coral_fan"
            | "minecraft:coral_plant"
            | "minecraft:coral_wall_fan"
            | "minecraft:crafting_table"
            | "minecraft:crying_obsidian"
            | "minecraft:decorated_pot"
            | "minecraft:dragon_egg"
            | "minecraft:drop_experience"
            | "minecraft:dry_vegetation"
            | "minecraft:enchantment_table"
            | "minecraft:end_portal_frame"
            | "minecraft:end_rod"
            | "minecraft:fence"
            | "minecraft:firefly_bush"
            | "minecraft:flower_pot"
            | "minecraft:glazed_terracotta"
            | "minecraft:glow_lichen"
            | "minecraft:grass"
            | "minecraft:grindstone"
            | "minecraft:half_transparent"
            | "minecraft:hanging_roots"
            | "minecraft:hay"
            | "minecraft:heavy_core"
            | "minecraft:huge_mushroom"
            | "minecraft:ice"
            | "minecraft:infested"
            | "minecraft:infested_rotated_pillar"
            | "minecraft:iron_bars"
            | "minecraft:ladder"
            | "minecraft:lantern"
            | "minecraft:loom"
            | "minecraft:magma"
            | "minecraft:mangrove_leaves"
            | "minecraft:mangrove_roots"
            | "minecraft:mossy_carpet"
            | "minecraft:mud"
            | "minecraft:mushroom"
            | "minecraft:nether_roots"
            | "minecraft:nether_sprouts"
            | "minecraft:netherrack"
            | "minecraft:nylium"
            | "minecraft:piglinwallskull"
            | "minecraft:player_head"
            | "minecraft:player_wall_head"
            | "minecraft:powder_snow"
            | "minecraft:pumpkin"
            | "minecraft:redstone_ore"
            | "minecraft:respawn_anchor"
            | "minecraft:sand"
            | "minecraft:sapling"
            | "minecraft:sculk"
            | "minecraft:sea_pickle"
            | "minecraft:short_dry_grass"
            | "minecraft:skull"
            | "minecraft:slab"
            | "minecraft:smithing_table"
            | "minecraft:sniffer_egg"
            | "minecraft:snow_layer"
            | "minecraft:spawner"
            | "minecraft:sponge"
            | "minecraft:stained_glass"
            | "minecraft:stained_glass_pane"
            | "minecraft:stair"
            | "minecraft:standing_sign"
            | "minecraft:stonecutter"
            | "minecraft:sweet_berry_bush"
            | "minecraft:tall_dry_grass"
            | "minecraft:tinted_glass"
            | "minecraft:tinted_particle_leaves"
            | "minecraft:transparent"
            | "minecraft:trial_spawner"
            | "minecraft:turtle_egg"
            | "minecraft:twisting_vines"
            | "minecraft:untinted_particle_leaves"
            | "minecraft:vault"
            | "minecraft:wall"
            | "minecraft:wall_banner"
            | "minecraft:wall_hanging_sign"
            | "minecraft:wall_sign"
            | "minecraft:wall_skull"
            | "minecraft:waterlogged_transparent"
            | "minecraft:weathering_copper_bar"
            | "minecraft:weathering_copper_chain"
            | "minecraft:weathering_copper_full"
            | "minecraft:weathering_copper_grate"
            | "minecraft:weathering_copper_slab"
            | "minecraft:weathering_copper_stair"
            | "minecraft:weathering_lantern"
            | "minecraft:weeping_vines"
            | "minecraft:wet_sponge"
            | "minecraft:wither_skull"
            | "minecraft:wither_wall_skull"
            | "minecraft:wool_carpet"
    ) || matches!(
        d.name,
        "minecraft:black_candle"
            | "minecraft:blue_candle"
            | "minecraft:blue_orchid"
            | "minecraft:brown_candle"
            | "minecraft:carved_pumpkin"
            | "minecraft:chiseled_copper"
            | "minecraft:copper_block"
            | "minecraft:copper_torch"
            | "minecraft:copper_wall_torch"
            | "minecraft:cut_copper"
            | "minecraft:cyan_candle"
            | "minecraft:fern"
            | "minecraft:flower_pot"
            | "minecraft:gray_candle"
            | "minecraft:green_candle"
            | "minecraft:infested_chiseled_stone_bricks"
            | "minecraft:infested_cracked_stone_bricks"
            | "minecraft:infested_mossy_stone_bricks"
            | "minecraft:infested_stone"
            | "minecraft:infested_stone_bricks"
            | "minecraft:jack_o_lantern"
            | "minecraft:large_fern"
            | "minecraft:light_blue_candle"
            | "minecraft:light_gray_candle"
            | "minecraft:lime_candle"
            | "minecraft:magenta_candle"
            | "minecraft:orange_candle"
            | "minecraft:orange_tulip"
            | "minecraft:pink_candle"
            | "minecraft:pink_tulip"
            | "minecraft:potted_acacia_sapling"
            | "minecraft:potted_azalea_bush"
            | "minecraft:potted_birch_sapling"
            | "minecraft:potted_blue_orchid"
            | "minecraft:potted_brown_mushroom"
            | "minecraft:potted_cherry_sapling"
            | "minecraft:potted_crimson_roots"
            | "minecraft:potted_dark_oak_sapling"
            | "minecraft:potted_dead_bush"
            | "minecraft:potted_fern"
            | "minecraft:potted_flowering_azalea_bush"
            | "minecraft:potted_jungle_sapling"
            | "minecraft:potted_oak_sapling"
            | "minecraft:potted_orange_tulip"
            | "minecraft:potted_pale_oak_sapling"
            | "minecraft:potted_pink_tulip"
            | "minecraft:potted_poplar_sapling"
            | "minecraft:potted_red_mushroom"
            | "minecraft:potted_red_tulip"
            | "minecraft:potted_spruce_sapling"
            | "minecraft:potted_warped_roots"
            | "minecraft:potted_white_tulip"
            | "minecraft:purple_candle"
            | "minecraft:red_candle"
            | "minecraft:red_tulip"
            | "minecraft:rose_bush"
            | "minecraft:short_grass"
            | "minecraft:soul_lantern"
            | "minecraft:soul_torch"
            | "minecraft:soul_wall_torch"
            | "minecraft:tall_grass"
            | "minecraft:torch"
            | "minecraft:wall_torch"
            | "minecraft:waxed_copper_lantern"
            | "minecraft:waxed_exposed_copper_lantern"
            | "minecraft:waxed_oxidized_copper_lantern"
            | "minecraft:waxed_weathered_copper_lantern"
            | "minecraft:white_candle"
            | "minecraft:white_tulip"
            | "minecraft:yellow_candle"
    )
}

/// Whether a block belongs to the active component that should be simulated
/// around a local edit.
///
/// Ordinary building material is deliberately excluded: a continuous stone
/// floor must not turn two otherwise independent circuits into one enormous
/// component. Unknown blocks are included conservatively, as are blocks with
/// implemented behaviour, signal sources, piston structure, and inventories.
/// The local-simulation caller adds passive blocks back as read-only spatial
/// context after it has found the active component.
pub fn is_simulation_component(descriptor: &str) -> bool {
    use crate::machine_graph::PartKind;

    let d = DescriptorRef::parse(descriptor);
    let name = d.name;
    if d.physics.is_some_and(|p| p.is_air()) {
        return false;
    }
    if !matches!(crate::machine_graph::classify_with(descriptor, d.physics), PartKind::Solid) {
        return true;
    }

    // These participate in simulation even when their current state emits no
    // power. Several are intentionally inert under neighbour updates but own
    // inventory/ticker/movement state read by another active block.
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    if matches!(
        short,
        "piston_head"
            | "moving_piston"
            | "redstone_lamp"
            | "note_block"
            | "scaffolding"
            | "lectern"
            | "jukebox"
            | "creaking_heart"
            | "hopper"
            | "dropper"
            | "dispenser"
            | "crafter"
            | "barrel"
            | "chest"
            | "trapped_chest"
            | "furnace"
            | "blast_furnace"
            | "smoker"
            | "brewing_stand"
            | "chiseled_bookshelf"
            | "decorated_pot"
            | "composter"
            | "tripwire"
            | "tripwire_hook"
            | "powered_rail"
            | "activator_rail"
            | "test_block"
    ) || d.kind() == "minecraft:shulker_box"
        || d.door()
        || d.trapdoor()
        || d.kind() == "minecraft:fence_gate"
        || d.cross_kind().is_some()
        || d.kind() == "minecraft:wall"
        || d.bulb()
        || name == "minecraft:candle"
        || name.ends_with("_candle")
    {
        return true;
    }

    // Unknown or modded blocks stay visible to the simulation's refusal gate.
    !is_material(&d)
}

/// All ground note-block instruments (`!NoteBlockInstrument.worksAboveNoteBlock()`),
/// matching Vanilla's `NoteBlockInstrument` enum in MC 26.2.
pub const NOTE_INSTRUMENTS: [&str; 20] = [
    "harp",
    "basedrum",
    "snare",
    "hat",
    "bass",
    "flute",
    "bell",
    "guitar",
    "chime",
    "xylophone",
    "iron_xylophone",
    "cow_bell",
    "didgeridoo",
    "bit",
    "banjo",
    "pling",
    "trumpet",
    "trumpet_exposed",
    "trumpet_weathered",
    "trumpet_oxidized",
];

/// Map a ground note-block instrument name to its dense index in [`NOTE_INSTRUMENTS`].
/// Returns `0` (`"harp"`) for mob-head or unknown instruments.
#[inline]
pub fn note_instrument_id(instrument: &str) -> u8 {
    NOTE_INSTRUMENTS
        .iter()
        .position(|&name| name == instrument)
        .unwrap_or(0) as u8
}

/// Instrument supplied by a supporting block (`NoteBlockInstrument.byState`).
/// Mob-head instruments only activate when placed *above* a note block; when
/// placed underneath they fall back to `"harp"`.
pub fn instrument_below(name: &str) -> &'static str {
    let Some(instrument) = physics::descriptor(name).map(|p| p.instrument()) else {
        return "harp";
    };
    NOTE_INSTRUMENTS
        .iter()
        .copied()
        .find(|&known| known == instrument)
        .unwrap_or("harp")
}

/// Whether flowing water destroys this block: one that neither blocks motion
/// nor holds water itself (`FlowingFluid.canHoldAnyFluid`).
pub(super) fn washes_away(d: &DescriptorRef<'_>) -> bool {
    if d.get("waterlogged").is_some() {
        return false;
    }
    let name = d.name.strip_prefix("minecraft:").unwrap_or(d.name);
    matches!(
        name,
        "redstone_wire" | "repeater" | "comparator" | "lever" | "tripwire" | "tripwire_hook"
            | "cobweb" | "fire" | "soul_fire" | "snow" | "vine" | "flower_pot"
            | "short_grass" | "tall_grass" | "fern" | "large_fern" | "bush" | "dead_bush"
            | "short_dry_grass" | "tall_dry_grass" | "leaf_litter" | "nether_sprouts"
            | "warped_roots" | "crimson_roots" | "wheat" | "carrots" | "potatoes" | "beetroots"
            | "nether_wart" | "sweet_berry_bush" | "brown_mushroom" | "red_mushroom"
    ) || ["torch", "_button", "_carpet", "_sapling"].iter().any(|end| name.ends_with(end))
        || name.starts_with("potted_")
        || matches!(d.kind(), "minecraft:flower" | "minecraft:tall_flower" | "minecraft:stem")
}

/// The item a block leaves when water takes it, for the blocks that always
/// leave themselves. Plants with a loot table of their own drop nothing here.
pub(crate) fn washed_item(name: &str) -> Option<String> {
    let bare = name.strip_prefix("minecraft:").unwrap_or(name);
    match bare {
        "redstone_wire" => Some("minecraft:redstone".into()),
        "tripwire" | "cobweb" => Some("minecraft:string".into()),
        "repeater" | "comparator" | "lever" | "tripwire_hook" | "flower_pot"
        | "brown_mushroom" | "red_mushroom" => Some(name.to_string()),
        _ if bare.ends_with("torch") => {
            Some(name.replace("wall_torch", "torch"))
        }
        _ if ["_button", "_carpet", "_sapling"].iter().any(|end| bare.ends_with(end)) => {
            Some(name.to_string())
        }
        _ => None,
    }
}

/// Rail and conductor tables for cart physics, indexed by `StateId`.
pub fn rail_tables(registry: &StateRegistry) -> (Vec<Option<crate::minecart::Rail>>, Vec<bool>) {
    let descriptors = parsed_descriptors(registry);
    rail_tables_from(&descriptors)
}

fn rail_tables_from(
    descriptors: &[Option<DescriptorRef<'_>>],
) -> (Vec<Option<crate::minecart::Rail>>, Vec<bool>) {
    let mut rails = Vec::with_capacity(descriptors.len());
    let mut conductors = Vec::with_capacity(descriptors.len());
    for descriptor in descriptors {
        let (rail, conductor) = match descriptor {
            None => (None, false),
            Some(d) => {
                let rail = match d.name {
                    "minecraft:rail"
                    | "minecraft:powered_rail"
                    | "minecraft:detector_rail"
                    | "minecraft:activator_rail" => d
                        .get("shape")
                        .and_then(crate::minecart::RailShape::from_name)
                        .map(|shape| crate::minecart::Rail {
                            shape,
                            powered_rail: d.name == "minecraft:powered_rail",
                            activator: d.name == "minecraft:activator_rail",
                            powered: d.flag("powered"),
                        }),
                    _ => None,
                };
                (rail, is_conductor(d))
            }
        };
        rails.push(rail);
        conductors.push(conductor);
    }
    (rails, conductors)
}
