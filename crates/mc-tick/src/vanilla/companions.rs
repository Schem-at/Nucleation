use super::descriptor::{cross_state, Descriptor, DescriptorRef};
use super::environment::is_shulker_box;
use super::register::{canonical_wire_descriptors, face_name};
use super::WIRE_SIDE_VALUES;
use crate::pos::Pos;
use crate::state::{StateId, StateRegistry};
use crate::world::World;
use std::collections::HashSet;
use std::sync::Arc;

/// A command-block command the engine can run, before state resolution.
///
/// The `setblock`/`fill` subset lithium's block-based tests drive machines
/// with: relative (`~`/`~N`) coordinates only, one block state. `None` for
/// anything else — the block will power on and run nothing, exactly like an
/// unparseable command in game.
#[derive(Debug, Clone, PartialEq)]
pub enum ParsedCommand {
    /// `setblock ~dx ~dy ~dz <state>`.
    SetBlock {
        /// Offset from the command block.
        offset: (i32, i32, i32),
        /// The normalised state descriptor to intern and write.
        state: String,
    },
    /// `fill ~.. ~.. ~.. ~.. ~.. ~.. <state>`.
    Fill {
        /// First corner offset.
        a: (i32, i32, i32),
        /// Second corner offset.
        b: (i32, i32, i32),
        /// The normalised state descriptor to intern and write.
        state: String,
    },
    /// `summon <kind> ~dx ~dy ~dz [{nbt}]` — the corpus's three kinds. The
    /// offsets are doubles from the command block's **centre**, which is
    /// where a command block executes.
    Summon {
        /// Normalised entity id, e.g. `minecraft:tnt`.
        kind: String,
        /// Offset from the block centre.
        offset: [f64; 3],
        /// A `{fuse:N}` tag, when present.
        fuse: Option<i32>,
    },
    /// `data merge entity @e[type=item,distance=..N,limit=1] {Item:{id: X}}`
    /// — retype the nearest item entity. The one `/data` shape the corpus
    /// uses; anything else `data`-flavoured stays unsupported.
    RetypeNearestItem {
        /// Selector radius in blocks.
        radius: f64,
        /// The item id to write.
        item: String,
    },
}

/// Parse a command block's command, or `None` for anything this engine does
/// not run.
pub fn parse_command(text: &str) -> Option<ParsedCommand> {
    let mut words = text.trim().trim_start_matches('/').split_whitespace();
    match words.next()? {
        "setblock" => {
            let offset = (
                rel(words.next()?)?,
                rel(words.next()?)?,
                rel(words.next()?)?,
            );
            let state = normalize_command_state(words.next()?);
            words
                .next()
                .is_none()
                .then_some(ParsedCommand::SetBlock { offset, state })
        }
        "fill" => {
            let a = (
                rel(words.next()?)?,
                rel(words.next()?)?,
                rel(words.next()?)?,
            );
            let b = (
                rel(words.next()?)?,
                rel(words.next()?)?,
                rel(words.next()?)?,
            );
            let state = normalize_command_state(words.next()?);
            words
                .next()
                .is_none()
                .then_some(ParsedCommand::Fill { a, b, state })
        }
        "summon" => {
            let kind = words.next()?;
            let kind = if kind.contains(':') {
                kind.to_string()
            } else {
                format!("minecraft:{kind}")
            };
            let offset = [
                rel_f(words.next()?)?,
                rel_f(words.next()?)?,
                rel_f(words.next()?)?,
            ];
            // Only kinds the engine can actually spawn parse; an unsupported
            // kind leaves the command block programless — powering silently,
            // exactly like every other unsupported command shape — which is
            // what keeps spawn_almost_all_entities honest instead of
            // panicking at runtime.
            let spawnable = matches!(
                kind.as_str(),
                "minecraft:tnt"
                    | "minecraft:minecart"
                    | "minecraft:chest_minecart"
                    | "minecraft:hopper_minecart"
                    | "minecraft:tnt_minecart"
            ) || (crate::entity::entity_dimensions(&kind).is_some()
                && crate::entity::mob_health(&kind).is_some());
            if !spawnable {
                return None;
            }
            // The only NBT shapes the corpus writes: `{fuse:N}` and
            // `{PersistenceRequired:1b}` — the latter suppresses despawning,
            // which this engine never does anyway.
            let rest: Vec<&str> = words.collect();
            let rest = rest.join(" ");
            let fuse = rest.split("fuse:").nth(1).and_then(|tail| {
                tail.split(|c: char| !c.is_ascii_digit() && c != '-')
                    .find(|s| !s.is_empty())
                    .and_then(|n| n.parse::<i32>().ok())
            });
            Some(ParsedCommand::Summon { kind, offset, fuse })
        }
        "data" => {
            // `data merge entity @e[type=item,distance=..N,limit=1] {Item:{id: "X"}}`.
            let rest = text.trim().trim_start_matches('/');
            if !rest.contains("merge entity @e[") || !rest.contains("type=item") {
                return None;
            }
            let radius = rest
                .split("distance=..")
                .nth(1)
                .and_then(|tail| {
                    tail.split(|c: char| !c.is_ascii_digit() && c != '.')
                        .next()
                        .and_then(|n| n.parse::<f64>().ok())
                })
                .unwrap_or(2.0);
            let item = rest.split("id:").nth(1)?;
            let item = item.split('"').nth(1)?;
            let item = if item.contains(':') {
                item.to_string()
            } else {
                format!("minecraft:{item}")
            };
            Some(ParsedCommand::RetypeNearestItem { radius, item })
        }
        _ => None,
    }
}

/// `~` / `~N`: a relative coordinate. Absolute coordinates are refused —
/// a structure-local program must not write at world-absolute positions.
/// `~` / `~N` with a fractional part — summon offsets are doubles measured
/// from the block centre, and the corpus writes `~.5` and `~-3.5`.
fn rel_f(token: &str) -> Option<f64> {
    let rest = token.strip_prefix('~')?;
    if rest.is_empty() {
        Some(0.0)
    } else {
        // Rust's float grammar takes `.5` and `-3.5` both.
        rest.parse().ok()
    }
}

fn rel(token: &str) -> Option<i32> {
    let rest = token.strip_prefix('~')?;
    if rest.is_empty() {
        Some(0)
    } else {
        rest.parse().ok()
    }
}

/// Normalise a command's block token into a full engine descriptor.
///
/// Commands write states with vanilla's *default* properties filled in
/// (`setblock ~ ~ ~ chest` places `chest[facing=north,type=single,...]`).
/// The engine has no per-block default tables, so the blocks the corpus
/// actually setblocks are listed here; anything else passes through as
/// written and had better be a complete descriptor.
fn normalize_command_state(token: &str) -> String {
    let (name, explicit) = match token.split_once('[') {
        Some((name, props)) => (name, props.trim_end_matches(']')),
        None => (token, ""),
    };
    let name = if name.contains(':') {
        name.to_string()
    } else {
        format!("minecraft:{name}")
    };
    let defaults: &[(&str, &str)] = match name.as_str() {
        "minecraft:chest" | "minecraft:trapped_chest" => &[
            ("facing", "north"),
            ("type", "single"),
            ("waterlogged", "false"),
        ],
        "minecraft:hopper" => &[("enabled", "true"), ("facing", "down")],
        "minecraft:redstone_wire" => &[
            ("east", "none"),
            ("north", "none"),
            ("power", "0"),
            ("south", "none"),
            ("west", "none"),
        ],
        "minecraft:activator_rail" => &[
            ("powered", "false"),
            ("shape", "north_south"),
            ("waterlogged", "false"),
        ],
        _ => &[],
    };
    let mut props: Vec<(String, String)> = explicit
        .split(',')
        .filter(|p| !p.is_empty())
        .filter_map(|p| {
            p.split_once('=')
                .map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect();
    for (key, value) in defaults {
        if !props.iter().any(|(k, _)| k == key) {
            props.push((key.to_string(), value.to_string()));
        }
    }
    if props.is_empty() {
        return name;
    }
    props.sort_unstable();
    let joined: Vec<String> = props.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("{name}[{}]", joined.join(","))
}


/// Check a loaded container before settle can trigger its dispenser.
///
/// A thrown egg can hatch even when the dispenser points straight into a
/// target. The 1.20.x captures show an eight-tick signal and occasional
/// chicks at the impact point. Ejecting an item would miss both effects.
/// Eggs in droppers and other containers are ordinary inventory items.
pub fn validate_dispenser_contents(
    world: &World,
    states: &StateRegistry,
    pos: Pos,
    stacks: &[crate::ItemStack],
) -> Result<(), String> {
    validate_dispenser_contents_for_version(world, states, pos, stacks, None)
}

/// Validate a dispenser with its save version. Only horizontal launch into
/// an adjacent target has a measured trajectory, impact and hatch lifecycle.
pub fn validate_dispenser_contents_for_version(
    world: &World,
    states: &StateRegistry,
    pos: Pos,
    stacks: &[crate::ItemStack],
    version: Option<i32>,
) -> Result<(), String> {
    let dispenser = DescriptorRef::parse(states.descriptor(world.get(pos)).unwrap_or_default());
    if dispenser.name != "minecraft:dispenser" {
        return Ok(());
    }
    let target = dispenser.facing().map(|d| pos.offset(d)).filter(|&front| {
        let block = states.descriptor(world.get(front)).unwrap_or_default();
        DescriptorRef::parse(block).name == "minecraft:target"
    });
    for stack in stacks {
        if stack.count == 0 || !is_projectile_egg(&stack.id) {
            continue;
        }
        if target.is_some() && dispenser.facing().is_some_and(|d| d.axis() != 1)
            && matches!(stack.id.as_str(), "egg" | "minecraft:egg")
            && measured_egg_version(version)
        {
            continue;
        }
        let detail = target.map(|front| format!(" facing an adjacent target at {front:?}"))
            .unwrap_or_default();
        return Err(format!(
            "dispenser at {pos:?}{detail} holds {} in slot {}. Egg projectiles and hatching \
             require plain eggs, a horizontal launch directly into a target and measured DataVersion \
             3465, 3578, 3700 or 4058 (got {version:?})",
            stack.id, stack.slot
        ));
    }
    Ok(())
}

pub(crate) fn is_projectile_egg(id: &str) -> bool {
    let item = id.split('[').next().unwrap_or_default();
    matches!(item.strip_prefix("minecraft:").unwrap_or(item), "egg" | "blue_egg" | "brown_egg")
}

pub(crate) fn measured_egg_version(version: Option<i32>) -> bool {
    matches!(version, Some(3465..))
}

/// What a **dispenser** does with a bucket in its slot.
///
/// Vanilla splits the bucket family in two (`DispenseItemBehavior`'s static
/// registration, `$3` and `$4`): every *filled* bucket empties its contents
/// into the cell in front, and the *empty* bucket picks a placeable block back
/// up. Both are measured end to end — `bucket_dispense.json` and
/// `bucket_pickup.json`, five and six lanes, both directions on the same
/// geometry — and both leave the dispenser holding the other half of the pair.
///
/// The third arm is why this is a table and not an `if`. `$3` is registered for
/// ten items, and seven of them are mob buckets whose `emptyContents` *also*
/// spawns a mob. That is not measured, and the default eject is not what
/// vanilla does with them, so they are named rather than approximated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BucketDispense {
    /// A filled bucket. `emptyContents` writes `block` into the front cell —
    /// `SolidBucketItem` gates on `isEmptyBlock` (strictly air) and writes with
    /// flags 3, so the landing block hands out ordinary neighbour updates and
    /// an observer watching that cell pulses two ticks later. The dispenser is
    /// left holding `minecraft:bucket`.
    ///
    /// A non-air front cell is *not* a refusal: `emptyContents` returns false
    /// and `$3` falls through to `DefaultDispenseItemBehavior`, ejecting the
    /// filled bucket as an item entity. Lane `z=6` of `bucket_dispense.json`
    /// is that case — the slot empties and no block changes.
    Empties {
        /// The block state the contents become.
        block: &'static str,
    },
    /// The empty bucket. `BucketPickup.pickupBlock` on the front cell, then the
    /// same `consumeWithRemainder`. See [`bucket_pickup`] for what the front
    /// cell may be.
    Fills,
    /// Vanilla gives this bucket a dispense behaviour this engine has not
    /// measured. Refused by name at dispense time: falling through to the
    /// default eject would be a plausible, wrong answer.
    Unmeasured,
}

/// [`BucketDispense`] for an item id, or `None` for an item vanilla gives no
/// bucket behaviour at all (`minecraft:milk_bucket` is the one that looks like
/// it should and does not — it appears nowhere in `DispenseItemBehavior`).
pub fn bucket_dispense(item: &str) -> Option<BucketDispense> {
    let name = item.split('[').next().unwrap_or(item);
    Some(match name {
        // `bucket_dispense.json` tick 13: lanes z=0 and z=8.
        "minecraft:powder_snow_bucket" => {
            BucketDispense::Empties { block: "minecraft:powder_snow" }
        }
        // Lane z=2. `level=0` — a source, not flowing.
        "minecraft:water_bucket" => BucketDispense::Empties { block: "minecraft:water[level=0]" },
        // Lane z=4.
        "minecraft:lava_bucket" => BucketDispense::Empties { block: "minecraft:lava[level=0]" },
        // `bucket_pickup.json` tick 13, all six lanes.
        "minecraft:bucket" => BucketDispense::Fills,
        // `MobBucketItem.emptyContents` places the fluid *and* spawns the mob
        // it carries. The block half would be easy; the entity half is a whole
        // subsystem, so the pair is refused rather than half-modelled.
        "minecraft:cod_bucket"
        | "minecraft:salmon_bucket"
        | "minecraft:pufferfish_bucket"
        | "minecraft:tropical_fish_bucket"
        | "minecraft:axolotl_bucket"
        | "minecraft:tadpole_bucket"
        // Registered alongside them in `$3`'s item list and equally unmeasured.
        | "minecraft:sulfur_cube_bucket" => BucketDispense::Unmeasured,
        _ => return None,
    })
}

/// What the **empty** bucket finds in the cell in front of the dispenser.
///
/// Exactly four types implement `BucketPickup` in 26.2 — `LiquidBlock`,
/// `PowderSnowBlock`, `BubbleColumnBlock` and every `SimpleWaterloggedBlock`.
/// Cauldrons do **not**, which is worth stating because they used to and a
/// remembered rule would have added them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BucketPickupOutcome {
    /// `pickupBlock` writes air (flags 11 — neighbour updates included, so the
    /// observers fire) and yields this item.
    Yields(&'static str),
    /// `SimpleWaterloggedBlock.pickupBlock`: the block stays, dry, and the
    /// bucket fills with water.
    Drains,
    /// A `BucketPickup` whose pickup this engine has not measured. Named, not
    /// guessed.
    Unmeasured,
    /// Not a pickup: `$4` falls through to `DefaultDispenseItemBehavior` and
    /// the empty bucket is ejected as an item entity. Lane `z=6` of
    /// `bucket_pickup.json` — an air front cell — is that case.
    Ejects,
}

/// [`BucketPickupOutcome`] for the block state in front of the dispenser.
pub fn bucket_pickup(descriptor: &str) -> BucketPickupOutcome {
    let name = descriptor.split('[').next().unwrap_or(descriptor);
    match name {
        // `bucket_pickup.json` lanes z=0, z=8, z=10.
        "minecraft:powder_snow" => BucketPickupOutcome::Yields("minecraft:powder_snow_bucket"),
        // Lanes z=2 and z=4. `LiquidBlock.pickupBlock` yields a bucket only for
        // `level=0`; for a flowing level it returns an empty stack and the
        // bucket is ejected instead. That fall-through is legible in the
        // bytecode but no capture of ours exercises it, so it is refused.
        "minecraft:water" if crate::state::prop(descriptor, "level") == Some("0") => {
            BucketPickupOutcome::Yields("minecraft:water_bucket")
        }
        "minecraft:lava" if crate::state::prop(descriptor, "level") == Some("0") => {
            BucketPickupOutcome::Yields("minecraft:lava_bucket")
        }
        "minecraft:water" | "minecraft:lava" | "minecraft:bubble_column" => {
            BucketPickupOutcome::Unmeasured
        }
        // `waterlogged=false` is a plain empty return and ejects.
        _ if crate::state::prop(descriptor, "waterlogged") == Some("true") => BucketPickupOutcome::Drains,
        _ => BucketPickupOutcome::Ejects,
    }
}

/// Every block state a dispenser could have to write because it holds `item`.
///
/// Behaviours bind to *interned* states, so a block a dispenser can produce out
/// of an item has to be in the registry before the behaviour table is built —
/// it is by definition not in the build's own palette. Every loader performs
/// this pre-intern; it lives here so the three of them cannot drift.
pub fn dispensable_states(item: &str) -> Vec<String> {
    let name = item.split('[').next().unwrap_or(item);
    if is_shulker_box(name) {
        return ["up", "down", "north", "south", "west", "east"]
            .iter()
            .map(|facing| format!("{name}[facing={facing}]"))
            .collect();
    }
    match bucket_dispense(name) {
        Some(BucketDispense::Empties { block }) => vec![block.to_string()],
        // The empty bucket only ever *removes* a block, and air is always
        // interned.
        _ => Vec::new(),
    }
}

/// Intern every state a block needs, including the ones it transitions into.
///
/// A structure only contains the states it was saved with: an unextended piston
/// has no reason to mention `extended=true`, and a build never mentions
/// `moving_piston` at all. Without their counterparts a block cannot change state,
/// so a simulation would silently freeze.
pub fn intern_companions(registry: &mut StateRegistry) {
    let existing: Vec<Arc<str>> = (0..registry.len())
        .filter_map(|i| registry.descriptor_arc(StateId(i as u16)))
        .collect();
    let mut wire_families = HashSet::new();
    let mut wall_families = HashSet::new();
    let mut cross_families = HashSet::new();
    let mut repeater_facings = HashSet::new();
    let mut note_instruments_done = HashSet::new();
    let mut composter_done = false;
    // A dispenser can empty a water bucket into whatever stands before it. The
    // bucket is an item, but `dispensable_states` has interned its water.
    let soakable = registry.get("minecraft:water[level=0]").is_some()
        && existing.iter().any(|text| crate::state::block_name(text) == "minecraft:dispenser");
    const POWER_STRS: [&str; 16] = [
        "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15",
    ];

    for text in &existing {
        let descriptor = DescriptorRef::parse(text);
        let companions: Vec<String> = match descriptor.name {
            "minecraft:repeater" => {
                // All 4 delays, both powered states, and both locked states:
                // `locked` is derived by updateShape and `delay` is cycled by
                // player right-click (`useWithoutItem`).
                if !repeater_facings.insert(descriptor.get("facing").unwrap_or("").to_string()) {
                    continue;
                }
                let mut all = Vec::with_capacity(16);
                for delay in ["1", "2", "3", "4"] {
                    for locked in ["false", "true"] {
                        all.push(descriptor.with_values([
                            ("delay", delay),
                            ("locked", locked),
                            ("powered", "false"),
                        ]));
                        all.push(descriptor.with_values([
                            ("delay", delay),
                            ("locked", locked),
                            ("powered", "true"),
                        ]));
                    }
                }
                all
            }
            // A click changes the mode.
            "minecraft:comparator" => ["compare", "subtract"]
                .iter()
                .flat_map(|mode| {
                    ["false", "true"]
                        .map(|on| descriptor.with_values([("mode", *mode), ("powered", on)]))
                })
                .collect(),
            "minecraft:observer"
            | "minecraft:lever" => {
                vec![
                    descriptor.with("powered", "false"),
                    descriptor.with("powered", "true"),
                ]
            }
            n if n == "minecraft:lightning_rod" || n.ends_with("_lightning_rod") => {
                ["false", "true"]
                    .into_iter()
                    .flat_map(|wl| {
                        ["false", "true"].map(|powered| {
                            descriptor.with_values([("powered", powered), ("waterlogged", wl)])
                        })
                    })
                    .collect()
            }
            // String loses and gains its sides, and shows whether hooks hold it.
            "minecraft:tripwire" => (0..64u8)
                .map(|bits| {
                    let on = |bit: u8| if bits & (1 << bit) != 0 { "true" } else { "false" };
                    descriptor.with_values([
                        ("attached", on(0)),
                        ("powered", on(1)),
                        ("north", on(2)),
                        ("south", on(3)),
                        ("east", on(4)),
                        ("west", on(5)),
                    ])
                })
                .collect(),
            "minecraft:tripwire_hook" => [("false", "false"), ("false", "true"), ("true", "false"), ("true", "true")]
                .map(|(attached, powered)| {
                    descriptor.with_values([("attached", attached), ("powered", powered)])
                })
                .to_vec(),
            "minecraft:sculk_sensor" | "minecraft:calibrated_sculk_sensor" => {
                let state = |phase: &str, power: &str| {
                    descriptor.with_values([("sculk_sensor_phase", phase), ("power", power)])
                };
                [state("inactive", "0"), state("cooldown", "0")]
                    .into_iter()
                    .chain(POWER_STRS.iter().map(|power| state("active", power)))
                    .collect()
            }
            "minecraft:chiseled_bookshelf" => (0..1u8 << crate::inventory::SHELF_SLOTS)
                .map(|books| crate::components::bookshelf_with(text, books))
                .collect(),
            "minecraft:furnace"
            | "minecraft:blast_furnace"
            | "minecraft:smoker"
            | "minecraft:redstone_torch"
            | "minecraft:redstone_wall_torch" => {
                vec![
                    descriptor.with("lit", "false"),
                    descriptor.with("lit", "true"),
                ]
            }
            n if n == "minecraft:candle" || n.ends_with("_candle") => {
                vec![
                    descriptor.with("lit", "false"),
                    descriptor.with("lit", "true"),
                ]
            }
            "minecraft:redstone_wire" => {
                // Every member of one wire family reaches the same 1,296
                // `(power, north, south, east, west)` states. Preserve any
                // future non-wire properties in the key rather than assuming
                // the mutable five are the whole descriptor.
                let mut family: smallvec::SmallVec<[(&str, &str); 2]> = descriptor
                    .properties
                    .iter()
                    .copied()
                    .filter(|(key, _)| {
                        !matches!(*key, "power" | "north" | "south" | "east" | "west")
                    })
                    .collect();
                family.sort_unstable();
                let family_key: Vec<(String, String)> = family
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect();
                if !wire_families.insert(family_key) {
                    continue;
                }
                if family.is_empty() {
                    // Fast path: reuse process-wide pre-allocated canonical wire Arc<str>s
                    // with a single block-name lookup and upfront HashMap reservation.
                    if let Ok(block) = registry.intern_block_name("minecraft:redstone_wire") {
                        let wires = canonical_wire_descriptors();
                        registry.reserve_states(wires.len());
                        for desc in wires {
                            let _ = registry.intern_arc_with_block(Arc::clone(desc), block);
                        }
                    }
                    continue;
                }
                let mut all = Vec::with_capacity(16 * 81);
                for power in POWER_STRS {
                    for north in WIRE_SIDE_VALUES {
                        for south in WIRE_SIDE_VALUES {
                            for east in WIRE_SIDE_VALUES {
                                for west in WIRE_SIDE_VALUES {
                                    all.push(descriptor.with_values([
                                        ("power", power),
                                        ("north", north),
                                        ("south", south),
                                        ("east", east),
                                        ("west", west),
                                    ]));
                                }
                            }
                        }
                    }
                }
                all
            }
            n if descriptor.cross_kind().is_some() => {
                if !cross_families.insert(n) {
                    continue;
                }
                let mut all: Vec<String> = (0..=8)
                    .map(|l| format!("minecraft:water[level={l}]"))
                    .collect();
                for mask in 0..16 {
                    let sides = std::array::from_fn(|i| mask & (1 << i) != 0);
                    for waterlogged in [false, true] {
                        all.push(cross_state(&descriptor, sides, waterlogged));
                    }
                }
                all
            }
            // Every distance a leaf can take. `register_all` interns these too,
            // for the family it writes into — but it does so while iterating a
            // snapshot of the registry, so a distance the schematic never held
            // would exist as a state with no behaviour attached. A leaf pulled
            // to distance 1 by a log then went inert: it could no longer book
            // its own re-check, and the observer watching it never fired again.
            _ if descriptor.kind() == "minecraft:wall" => {
                let key = descriptor.with_values([("north", "none"), ("east", "none"),
                    ("south", "none"), ("west", "none"), ("up", "false"), ("waterlogged", "false")]);
                if !wall_families.insert(key) { continue; }
                let mut all: Vec<String> = (0..=8).map(|l| format!("minecraft:water[level={l}]")).collect();
                for n in crate::wall::VALUES { for e in crate::wall::VALUES {
                    for s in crate::wall::VALUES { for w in crate::wall::VALUES {
                        for up in ["false", "true"] { for wet in ["false", "true"] {
                            all.push(descriptor.with_values([("north",n), ("east",e), ("south",s),
                                ("west",w), ("up",up), ("waterlogged",wet)]));
                        }}
                    }}
                }}
                all
            }
            "minecraft:rail" => [
                "north_south", "east_west", "ascending_east", "ascending_west", "ascending_north",
                "ascending_south", "south_east", "south_west", "north_west", "north_east",
            ]
            .map(|shape| descriptor.with("shape", shape))
            .to_vec(),
            "minecraft:scaffolding" => {
                let mut all: Vec<String> = (0..=8).map(|l| format!("minecraft:water[level={l}]")).collect();
                for distance in 0..=7 {
                    for bottom in ["false", "true"] {
                        for waterlogged in ["false", "true"] {
                            all.push(descriptor.with_values([("distance", &distance.to_string()),
                                ("bottom", bottom), ("waterlogged", waterlogged)]));
                        }
                    }
                }
                all
            }
            _ if descriptor.kind() == "minecraft:concrete_powder" => descriptor
                .name
                .strip_suffix("_powder")
                .map(str::to_string)
                .into_iter()
                .collect(),
            _ if descriptor.leaves() => (1u8..=7)
                .map(|d| descriptor.with("distance", &d.to_string()))
                .collect(),
            _ if matches!(descriptor.kind(), "minecraft:button" | "minecraft:pressure_plate")
                || descriptor.name == "minecraft:wither_skeleton_skull" =>
            {
                vec![
                    descriptor.with("powered", "false"),
                    descriptor.with("powered", "true"),
                ]
            }
            "minecraft:redstone_lamp" => {
                vec![
                    descriptor.with("lit", "false"),
                    descriptor.with("lit", "true"),
                ]
            }
            "minecraft:grass_block" | "minecraft:mycelium" | "minecraft:podzol" => {
                vec![
                    descriptor.with("snowy", "false"),
                    descriptor.with("snowy", "true"),
                ]
            }
            // Melting needs somewhere to melt to.
            "minecraft:ice" => vec!["minecraft:water[level=0]".to_string()],
            // An accept test_block's latched variant must exist before its
            // behaviour can bind to it — see `TestAccept`.
            "minecraft:test_block" if descriptor.get("mode") == Some("accept") => {
                vec![
                    descriptor.with("fired", "false"),
                    descriptor.with("fired", "true"),
                ]
            }
            // A bulb's `lit` survives losing power, so any of the four
            // `(lit, powered)` pairings is reachable and all four must exist
            // before a behaviour can bind to them.
            _ if descriptor.bulb() => {
                let mut variants = Vec::new();
                for lit in ["false", "true"] {
                    let with_lit = Descriptor::parse(&descriptor.with("lit", lit));
                    for powered in ["false", "true"] {
                        variants.push(with_lit.with("powered", powered));
                    }
                }
                variants
            }
            // Doors and fence gates write `open` and `powered` together, as a
            // trapdoor does, but a structure may hold any of the four.
            _ if descriptor.door() || descriptor.kind() == "minecraft:fence_gate" => {
                let mut variants = Vec::new();
                for open in ["false", "true"] {
                    let opened = Descriptor::parse(&descriptor.with("open", open));
                    for powered in ["false", "true"] {
                        variants.push(opened.with("powered", powered));
                    }
                }
                variants
            }
            // A trapdoor's power write flips `open` and `powered` together,
            // but a structure may hold any of the four combinations; and
            // piston-moved or infinite-water-flooded trapdoors transition
            // between `waterlogged=false` and `waterlogged=true`.
            _ if descriptor.trapdoor() => {
                let mut variants = Vec::new();
                let wet_vals: &[&str] = if descriptor.get("waterlogged").is_some() {
                    &["false", "true"]
                } else {
                    &[""]
                };
                for &wet in wet_vals {
                    let base = if wet.is_empty() {
                        descriptor.to_owned()
                    } else {
                        Descriptor::parse(&descriptor.with("waterlogged", wet))
                    };
                    for open in ["false", "true"] {
                        let opened = Descriptor::parse(&base.with("open", open));
                        for powered in ["false", "true"] {
                            variants.push(opened.with("powered", powered));
                        }
                    }
                }
                variants
            }
            "minecraft:jukebox" => {
                vec![
                    descriptor.with("has_record", "false"),
                    descriptor.with("has_record", "true"),
                ]
            }
            "minecraft:hopper" => {
                vec![
                    descriptor.with("enabled", "false"),
                    descriptor.with("enabled", "true"),
                ]
            }
            "minecraft:dropper" | "minecraft:dispenser" => {
                vec![
                    descriptor.with("triggered", "false"),
                    descriptor.with("triggered", "true"),
                ]
            }
            "minecraft:crafter" => {
                let mut variants = Vec::with_capacity(4);
                for crafting in ["false", "true"] {
                    let with_crafting = Descriptor::parse(&descriptor.with("crafting", crafting));
                    for triggered in ["false", "true"] {
                        variants.push(with_crafting.with("triggered", triggered));
                    }
                }
                variants
            }
            "minecraft:composter" => {
                if composter_done {
                    continue;
                }
                composter_done = true;
                (0u8..=8)
                    .map(|level| format!("minecraft:composter[level={level}]"))
                    .collect()
            }
            "minecraft:note_block" => {
                // Every pitch, powered and not, across all ground instruments
                // (`NOTE_INSTRUMENTS`) plus whatever instrument this note block
                // already carries (e.g. a mob head above it). Deduplicated per
                // instrument so a build with many note blocks interns each
                // instrument family once.
                let mut all = Vec::new();
                let own = descriptor.get("instrument").unwrap_or("harp");
                for instrument in super::environment::NOTE_INSTRUMENTS
                    .iter()
                    .copied()
                    .chain(std::iter::once(own))
                {
                    if !note_instruments_done.insert(instrument.to_string()) {
                        continue;
                    }
                    let at_inst = Descriptor::parse(&descriptor.with("instrument", instrument));
                    for note in 0..crate::components::NOTE_VALUES {
                        let at_note = Descriptor::parse(&at_inst.with("note", &note.to_string()));
                        all.push(at_note.with("powered", "false"));
                        all.push(at_note.with("powered", "true"));
                    }
                }
                all
            }
            "minecraft:powered_rail"
            | "minecraft:activator_rail"
            | "minecraft:detector_rail" => {
                let mut all = Vec::with_capacity(12);
                for shape in [
                    "north_south",
                    "east_west",
                    "ascending_east",
                    "ascending_west",
                    "ascending_north",
                    "ascending_south",
                ] {
                    for powered in ["false", "true"] {
                        all.push(descriptor.with_values([("shape", shape), ("powered", powered)]));
                    }
                }
                all
            }
            "minecraft:bell" => {
                vec![
                    descriptor.with("powered", "false"),
                    descriptor.with("powered", "true"),
                ]
            }
            // Every analog signal strength.
            "minecraft:target"
            | "minecraft:light_weighted_pressure_plate"
            | "minecraft:heavy_weighted_pressure_plate" => (0u8..16)
                .map(|power| descriptor.with("power", &power.to_string()))
                .collect(),
            "minecraft:water" | "minecraft:bubble_column" => {
                // Every level a flow can take, plus both bubble-column states so
                // soul_sand / magma_block columns can toggle water <-> bubble_column.
                let mut v: Vec<String> = (0u8..=8)
                    .map(|l| format!("minecraft:water[level={l}]"))
                    .collect();
                v.push("minecraft:bubble_column[drag=false]".into());
                v.push("minecraft:bubble_column[drag=true]".into());
                v
            }
            "minecraft:lava" => {
                let mut v: Vec<String> = (0u8..=8)
                    .map(|l| format!("minecraft:lava[level={l}]"))
                    .collect();
                v.push("minecraft:cobblestone".into());
                v.push("minecraft:obsidian".into());
                v.push("minecraft:stone".into());
                v.push("minecraft:basalt".into());
                v
            }
            "minecraft:soul_sand" | "minecraft:magma_block" => vec![
                "minecraft:bubble_column[drag=false]".into(),
                "minecraft:bubble_column[drag=true]".into(),
            ],
            "minecraft:piston" | "minecraft:sticky_piston" => {
                let sticky = descriptor.name == "minecraft:sticky_piston";
                let kind = if sticky { "sticky" } else { "normal" };
                let Some(facing) = descriptor.facing() else {
                    continue;
                };
                vec![
                    descriptor.with("extended", "false"),
                    descriptor.with("extended", "true"),
                    format!(
                        "minecraft:piston_head[facing={},short=false,type={kind}]",
                        face_name(facing)
                    ),
                    // Never placed by the simulation — the game only ever
                    // *draws* it, while a moving head is within half a block of
                    // its body. Interned so that a renderer can be handed the
                    // state instead of assembling one; see
                    // `MovingBlock::carried_short`.
                    format!(
                        "minecraft:piston_head[facing={},short=true,type={kind}]",
                        face_name(facing)
                    ),
                    format!(
                        "minecraft:moving_piston[facing={},type={kind}]",
                        face_name(facing)
                    ),
                    // Moved blocks always ride a type=normal placeholder, even
                    // when a sticky piston does the moving.
                    format!(
                        "minecraft:moving_piston[facing={},type=normal]",
                        face_name(facing)
                    ),
                ]
            }
            _ => Vec::new(),
        };
        for companion in companions {
            let _ = registry.intern(&companion);
        }
        // Water runs out of it, and is left when the block goes.
        if descriptor.get("waterlogged") == Some("true") {
            let _ = registry.intern(&descriptor.with("waterlogged", "false"));
            for level in 0u8..=8 {
                let _ = registry.intern(&format!("minecraft:water[level={level}]"));
            }
        }
        if soakable && takes_water(&descriptor) {
            let _ = registry.intern(&descriptor.with("waterlogged", "true"));
        }
    }
}

/// `SimpleWaterloggedBlock.canPlaceLiquid`, which `SlabBlock` refuses for a
/// double slab.
fn takes_water(descriptor: &DescriptorRef<'_>) -> bool {
    descriptor.get("waterlogged") == Some("false")
        && !(descriptor.kind() == "minecraft:slab" && descriptor.get("type") == Some("double"))
}

/// The state a waterlogged `state` is without its water.
pub(crate) fn without_water(registry: &StateRegistry, state: StateId) -> Option<StateId> {
    let descriptor = DescriptorRef::parse(registry.descriptor(state)?);
    registry.get(&descriptor.with("waterlogged", "false"))
}

/// The waterlogged state a bucket of water makes of `state`, if it takes one.
pub(crate) fn with_water(registry: &StateRegistry, state: StateId) -> Option<StateId> {
    let descriptor = DescriptorRef::parse(registry.descriptor(state)?);
    takes_water(&descriptor)
        .then(|| registry.get(&descriptor.with("waterlogged", "true")))
        .flatten()
}
