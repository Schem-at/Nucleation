//! Vanilla gametest structure SNBT — the flavor `mc_tick::Structure::parse` reads.
//!
//! `formats::structure_snbt` emits the *data flavor* instead (inline
//! `state:"id{k:v}"` strings), which the tick engine rejects, so this module
//! emits the gametest flavor directly and keeps mc-tick's proven parser as the
//! single reader.
//!
//! This lives in `formats` rather than in `bridge` because it is the only path
//! from a `UniversalSchematic` into the tick engine, and tests that drive a
//! saved build through the engine need it whether or not the generated-bindings
//! bridge is compiled in.

#![allow(clippy::needless_range_loop)]

/// The first data version whose block ids are flattened (1.13).
const FLATTENING_DATA_VERSION: i32 = 1519;

/// Run a pre-flattening build through the dataconverter before the engine
/// ever sees it.
///
/// mc-tick's registry is modern-only, so a 1.12 schematic reaches it holding
/// ids that no longer exist. The failure is not a clean "unknown block"
/// either: `minecraft:slime` is the 1.12 id for the *slime block*, and modern
/// `minecraft:slime` does not exist — so a bore whose whole point is sticky
/// movement loads with 59 inert cells and simulates as a machine that cannot
/// fly. Likewise `stone_slab` (now `smooth_stone_slab`), `leaves`, and
/// `fence_gate`. Converting forward is lossless, so this is unconditional
/// for anything older than the flattening.
///
/// Returns `None` when the build is already modern — callers then use their
/// borrow and clone nothing.
fn modernized(schematic: &crate::UniversalSchematic) -> Option<crate::UniversalSchematic> {
    let from = schematic
        .metadata
        .source_data_version
        .or(schematic.metadata.mc_version)?;
    if from >= FLATTENING_DATA_VERSION {
        return None;
    }
    let mut converted = schematic.clone();
    converted.convert_to_data_version(crate::dataconverter::CANONICAL_DATA_VERSION);
    Some(converted)
}

/// One double, written the way mc-tick's `float` reader reads it.
///
/// Finite values are written in full rather than with an exponent: `{}` and not
/// `{:?}`, because Rust's `Display` for `f64` never emits an exponent (it
/// spells `4.3e-59` out in full) while `Debug` does. The parser understands
/// exponents now, so this is belt and braces rather than a requirement — but it
/// keeps the output readable by any stricter SNBT reader, and an exponent is
/// unforgiving when it goes wrong: `4.3e-59` read without exponent support
/// becomes `4.3` followed by a *second* number `-59`, silently turning a
/// three-element `Motion` into four. Display drops the fractional part of
/// integral values, so `.0` goes back on to keep the tag a double.
///
/// `NaN` and `±Infinity` are written out as themselves, and **must not be
/// sanitised**. They are not corrupt data — they are the mechanism. The record
/// 3x3 door is glued together by *nan carts*: minecarts whose velocity was
/// deliberately overflowed to ±Infinity on sloped rails, then collided so that
/// `+Inf + -Inf` = NaN. A NaN velocity is dead physics — the cart does not fall
/// when the block under it goes, and nothing but a piston can move it — which
/// is exactly why the builders use them to pin villagers and other carts at
/// exact positions. Rewriting one as `0.0` turns it back into an ordinary cart
/// that moves, falls, and is shoved by its neighbours, and the door comes apart
/// with no error anywhere. This world really does carry six of them; see
/// `crates/mc-tick/docs/history/entity-abuse-in-record-doors.md`.
///
/// The spelling is Java's `Double.toString` — `NaN`, `Infinity`, `-Infinity` —
/// which is what vanilla's own NBT writer emits, and what mc-tick's `float`
/// reader was taught to accept. The `d` suffix is dropped for these three: no
/// other tag type can hold them, so there is nothing to disambiguate.
/// Serialise a block entity's NBT as SNBT with *correct* string quoting.
///
/// quartz_nbt's `to_snbt` leaves a string like `summon tnt ~ 10000 ~` bare —
/// its `should_quote` misses interior spaces — and no SNBT parser accepts
/// that back, which cost every command-block build its round trip. String
/// values are therefore always quoted here; keys are quoted only when they
/// need it, and everything else follows vanilla's suffix spelling.
fn compound_snbt(map: &crate::utils::NbtMap) -> String {
    use std::fmt::Write as _;
    let mut entries: Vec<(&String, &crate::nbt::NbtValue)> = map.iter().collect();
    // Deterministic output: the same build must emit the same file.
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let mut out = String::from("{");
    for (index, (key, value)) in entries.into_iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        let bare = !key.is_empty()
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_-.+".contains(c));
        if bare {
            out.push_str(key);
        } else {
            let _ = write!(out, "{}", quoted_snbt(key));
        }
        out.push_str(": ");
        out.push_str(&value_snbt(value));
    }
    out.push('}');
    out
}

fn value_snbt(value: &crate::nbt::NbtValue) -> String {
    use crate::nbt::NbtValue as V;
    use std::fmt::Write as _;
    match value {
        V::Byte(v) => format!("{v}b"),
        V::Short(v) => format!("{v}s"),
        V::Int(v) => v.to_string(),
        V::Long(v) => format!("{v}L"),
        V::Float(v) => format!("{v}f"),
        V::Double(v) => format!("{}", snbt_double(*v)),
        V::String(v) => quoted_snbt(v),
        V::ByteArray(values) => {
            let body: Vec<String> = values.iter().map(|v| format!("{v}b")).collect();
            format!("[B; {}]", body.join(", "))
        }
        V::IntArray(values) => {
            let body: Vec<String> = values.iter().map(i32::to_string).collect();
            format!("[I; {}]", body.join(", "))
        }
        V::LongArray(values) => {
            let body: Vec<String> = values.iter().map(|v| format!("{v}L")).collect();
            format!("[L; {}]", body.join(", "))
        }
        V::List(values) => {
            let body: Vec<String> = values.iter().map(value_snbt).collect();
            format!("[{}]", body.join(", "))
        }
        V::Compound(map) => {
            let mut out = String::new();
            let _ = write!(out, "{}", compound_snbt(map));
            out
        }
    }
}

/// Entity NBT has a legacy public value type distinct from block-entity NBT.
/// Keep one faithful SNBT writer for fields that must cross into mc-tick.
fn entity_value_snbt(value: &crate::entity::NbtValue) -> String {
    use crate::entity::NbtValue as V;
    use std::fmt::Write as _;
    match value {
        V::Byte(v) => format!("{v}b"),
        V::Short(v) => format!("{v}s"),
        V::Int(v) => v.to_string(),
        V::Long(v) => format!("{v}L"),
        V::Float(v) => format!("{v}f"),
        V::Double(v) => snbt_double(*v),
        V::String(v) => quoted_snbt(v),
        V::Boolean(v) => format!("{}b", if *v { 1 } else { 0 }),
        V::ByteArray(values) => {
            let body: Vec<String> = values.iter().map(|v| format!("{v}b")).collect();
            format!("[B; {}]", body.join(", "))
        }
        V::IntArray(values) => {
            let body: Vec<String> = values.iter().map(i32::to_string).collect();
            format!("[I; {}]", body.join(", "))
        }
        V::LongArray(values) => {
            let body: Vec<String> = values.iter().map(|v| format!("{v}L")).collect();
            format!("[L; {}]", body.join(", "))
        }
        V::List(values) => {
            let body: Vec<String> = values.iter().map(entity_value_snbt).collect();
            format!("[{}]", body.join(", "))
        }
        V::Compound(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            let mut out = String::from("{");
            for (index, (key, value)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                let bare = !key.is_empty()
                    && key
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "_-.+".contains(c));
                if bare {
                    out.push_str(key);
                } else {
                    let _ = write!(out, "{}", quoted_snbt(key));
                }
                let _ = write!(out, ": {}", entity_value_snbt(value));
            }
            out.push('}');
            out
        }
    }
}

/// Always-quoted SNBT string: double quotes unless the content prefers single.
fn quoted_snbt(text: &str) -> String {
    if text.contains('"') && !text.contains('\'') {
        format!("'{text}'")
    } else {
        let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    }
}

fn snbt_double(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value.is_sign_positive() {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_string();
    }
    let mut text = format!("{value}");
    if !text.contains('.') {
        text.push_str(".0");
    }
    text.push('d');
    text
}

/// Any numeric NBT tag as `f64`, whatever width the file happened to use.
fn nbt_number(value: &crate::entity::NbtValue) -> Option<f64> {
    use crate::entity::NbtValue as V;
    match value {
        V::Double(v) => Some(*v),
        V::Float(v) => Some(f64::from(*v)),
        V::Int(v) => Some(f64::from(*v)),
        V::Short(v) => Some(f64::from(*v)),
        V::Byte(v) => Some(f64::from(*v)),
        V::Long(v) => Some(*v as f64),
        _ => None,
    }
}

/// A three-element numeric NBT list — `Motion`, in practice.
///
/// A missing or malformed one is zero rather than an error: vanilla omits
/// `Motion` on a resting entity, and that is exactly what zero means.
fn nbt_vec3(value: Option<&crate::entity::NbtValue>) -> [f64; 3] {
    if let Some(crate::entity::NbtValue::List(items)) = value {
        if items.len() == 3 {
            let parsed: Vec<f64> = items.iter().filter_map(nbt_number).collect();
            if parsed.len() == 3 {
                return [parsed[0], parsed[1], parsed[2]];
            }
        }
    }
    [0.0; 3]
}

/// Apply the same coordinate translation and default namespace as for roots.
/// Leave malformed entries intact so that the parser can reject them.
fn localize_passengers(value: &mut crate::entity::NbtValue, min: (i32, i32, i32)) {
    use crate::entity::NbtValue as V;
    let V::List(riders) = value else { return };
    for rider in riders {
        let V::Compound(fields) = rider else { continue };
        if let Some(V::String(id)) = fields.get_mut("id") {
            if !id.contains(':') {
                id.insert_str(0, "minecraft:");
            }
        }
        if let Some(V::List(pos)) = fields.get_mut("Pos") {
            for (coordinate, origin) in pos.iter_mut().zip([min.0, min.1, min.2]) {
                if let Some(x) = nbt_number(coordinate) {
                    *coordinate = V::Double(x - f64::from(origin));
                }
            }
        }
        if let Some(nested) = fields.get_mut("Passengers") {
            localize_passengers(nested, min);
        }
    }
}

/// Render a schematic's mobile entities as the gametest `entities` list.
///
/// The shape is the one `mc_tick::structure`'s `entity_entry` reads:
/// `{pos: [..], blockPos: [..], nbt: {id, Motion, Item, PickupDelay}}`. Only
/// `pos` and `nbt` are consumed; `blockPos` is skipped by the parser but
/// written anyway so the output stays a real structure file rather than a
/// private dialect that only we can read.
///
/// Positions shift by the same `bb.min` the blocks use, because the parser
/// places entities in the structure's own frame, not the schematic's.
///
/// Every entity is emitted, including types the engine cannot model. That is
/// deliberate: the parser refuses those by name, which is the whole point —
/// filtering here would restore the silent drop this replaced.
fn entities_snbt(schematic: &crate::UniversalSchematic, min: (i32, i32, i32)) -> String {
    use crate::entity::NbtValue as V;
    use std::fmt::Write as _;

    let (mx, my, mz) = min;
    let mut out = String::new();
    for entity in schematic.get_entities_as_list() {
        // The parser matches ids exactly (`minecraft:item`), and some writers
        // store the short form. Namespace it here so a bare `item` is not
        // mistaken for a type we cannot simulate.
        let id = if entity.id.contains(':') {
            entity.id.clone()
        } else {
            format!("minecraft:{}", entity.id)
        };
        let pos = [
            entity.position.0 - f64::from(mx),
            entity.position.1 - f64::from(my),
            entity.position.2 - f64::from(mz),
        ];
        let motion = nbt_vec3(entity.nbt.get("Motion"));

        if !out.is_empty() {
            out.push_str(",\n    ");
        }
        let _ = write!(
            out,
            "{{pos: [{}, {}, {}], blockPos: [{}, {}, {}], nbt: {{id: \"{id}\"",
            snbt_double(pos[0]),
            snbt_double(pos[1]),
            snbt_double(pos[2]),
            pos[0].floor() as i32,
            pos[1].floor() as i32,
            pos[2].floor() as i32,
        );
        let _ = write!(
            out,
            ", Motion: [{}, {}, {}]",
            snbt_double(motion[0]),
            snbt_double(motion[1]),
            snbt_double(motion[2])
        );
        // An item entity is nothing without its stack, and the engine refuses
        // one that arrives without an `Item`.
        if let Some(V::Compound(stack)) = entity.nbt.get("Item") {
            if let Some(V::String(item_id)) = stack.get("id") {
                // Both spellings are in the wild — `Count` before the item
                // components rework, `count` after — and the engine's reader
                // takes either, so normalise to one rather than guess.
                let count = stack
                    .get("count")
                    .or_else(|| stack.get("Count"))
                    .and_then(nbt_number)
                    .unwrap_or(1.0);
                let _ = write!(
                    out,
                    ", Item: {{id: \"{item_id}\", count: {}b}}",
                    count as i64
                );
            }
        }
        if let Some(delay) = entity.nbt.get("PickupDelay").and_then(nbt_number) {
            let _ = write!(out, ", PickupDelay: {}s", delay as i64);
        }
        // `Rotation` is mechanism, not decoration. A cart's yaw gates whether
        // it can push a neighbour at all, so dropping the tag here silently
        // turned every parked cart in a loaded world into one facing +X. In the
        // record 3x3 door that is the difference between a motionless top row
        // and a row that shoves itself apart on tick 2 — see
        // `mc_tick::structure::SpawnedFurnaceMinecart::yaw`.
        if let Some(V::List(rotation)) = entity.nbt.get("Rotation") {
            if let Some(yaw) = rotation.first().and_then(nbt_number) {
                let pitch = rotation.get(1).and_then(nbt_number).unwrap_or(0.0);
                let fmt_f = |v: f64| {
                    let mut text = format!("{v}");
                    if !text.contains('.') && !text.contains('e') && !text.contains('E') {
                        text.push_str(".0");
                    }
                    text
                };
                let _ = write!(out, ", Rotation: [{}f, {}f]", fmt_f(yaw), fmt_f(pitch));
            }
        }
        // A leash is mechanism for the one nonzero-motion body pose the tick
        // engine can currently identify: `boat_fence.litematic`'s oak boat at
        // tether rest. Dropping the tag here made that boat indistinguishable
        // from a free-moving one, so the engine correctly refused it even
        // though the litematic importer had preserved the attachment.
        //
        // Keep both spellings. 26.2 writes lowercase `leash`; older saves use
        // the `Leash` compound. The tick reader only needs presence today, but
        // carrying the payload keeps this a real structure file and leaves the
        // anchor available when full tether physics lands.
        if let Some(value) = entity.nbt.get("UUID") {
            let _ = write!(out, ", UUID: {}", entity_value_snbt(value));
        }
        for key in [
            "Owner",
            "inGround",
            "inBlockState",
            "life",
            "pickup",
            "damage",
            "LeftOwner",
            "acceleration_power",
            "leash",
            "Leash",
            "OnGround",
            "Age",
            "IsChickenJockey",
            "EggLayTime",
            "NoAI",
            "NoGravity",
            "Small",
            "Marker",
            "Health",
            "Facing",
            "ItemRotation",
            "Fixed",
            "Invisible",
            "TileX",
            "TileY",
            "TileZ",
        ] {
            if let Some(value) = entity.nbt.get(key) {
                let _ = write!(out, ", {key}: {}", entity_value_snbt(value));
            }
        }
        // A furnace cart's self-drive. Every one in that door reads zero, but
        // the engine *refuses* a fuelled cart rather than running it as an
        // unfuelled one, and a writer that never emits `Fuel` makes that
        // refusal unreachable — the exact shape of silent wrongness the
        // refusal exists to prevent.
        for (tag, key) in [("Fuel", "Fuel"), ("PushX", "PushX"), ("PushZ", "PushZ")] {
            if let Some(value) = entity.nbt.get(key).and_then(nbt_number) {
                if value != 0.0 {
                    if tag == "Fuel" {
                        let _ = write!(out, ", Fuel: {}s", value as i64);
                    } else {
                        let _ = write!(out, ", {tag}: {}", snbt_double(value));
                    }
                }
            }
        }
        // A container cart's inventory — a hopper or chest minecart parked on
        // a detector rail *is* a comparator input, and a cart emitted without
        // its `Items` reads as empty on the other side.
        if let Some(V::List(items)) = entity.nbt.get("Items") {
            let mut body = String::new();
            for item in items {
                let V::Compound(fields) = item else { continue };
                let Some(V::String(id)) = fields.get("id") else {
                    continue;
                };
                let slot = match fields.get("Slot") {
                    Some(V::Byte(v)) => i64::from(*v),
                    Some(V::Int(v)) => i64::from(*v),
                    _ => 0,
                };
                let count = match fields.get("count").or_else(|| fields.get("Count")) {
                    Some(V::Byte(v)) => i64::from(*v),
                    Some(V::Int(v)) => i64::from(*v),
                    _ => 1,
                };
                if !body.is_empty() {
                    body.push_str(", ");
                }
                let _ = write!(body, "{{Slot: {slot}b, count: {count}, id: \"{id}\"}}");
            }
            if !body.is_empty() {
                let _ = write!(out, ", Items: [{body}]");
            }
        }
        // `Passengers` — riders nested inside their vehicle's compound rather
        // than listed beside it. Dropping this tag is a *silent under-report of
        // the world*: `55_3x3.zip` holds 22 top-level entities and vanilla's own
        // capture of the same save counts 24, and the two missing bodies are
        // blazes riding two of its nan carts. Whether they are there decides
        // whether two hitboxes the build is glued together with exist at all.
        //
        // The rider's `Pos` is shifted like every other position so the file
        // stays coherent, though the engine does not use it — a rider's seat is
        // re-derived from its vehicle every tick. See
        // `mc_tick::entity::passenger_attachment`.
        if let Some(passengers) = entity.nbt.get("Passengers") {
            // Preserve variant tags and nested passengers. Filtering to id and
            // position would silently turn a baby into an adult or lose a rider.
            let mut riders = passengers.clone();
            localize_passengers(&mut riders, min);
            let _ = write!(out, ", Passengers: {}", entity_value_snbt(&riders));
        }
        out.push_str("}}");
    }
    out
}

/// Render a schematic as vanilla gametest structure SNBT — the flavor
/// `mc_tick::Structure::parse` reads (`palette` + indexed `blocks` +
/// bracketless `Properties`, block-entity `nbt` inline). The
/// `formats::structure_snbt` exporter emits the *data-flavor* instead
/// (inline `state:"id{k:v}"` strings), which mc-tick rejects — so this
/// builds the gametest flavor directly and keeps mc-tick's proven parser
/// as the single reader.
///
/// Pre-flattening builds are converted first; see [`modernized`].
pub fn to_gametest_snbt(schematic: &crate::UniversalSchematic) -> String {
    // Decided *before* any block conversion, and threaded through it.
    //
    // `Entity.load`'s handling of a non-finite `Motion` changed at 1.21.11, so
    // the stamped version is what tells a reader whether this build's NaN
    // velocities are real. Modernising blocks does not reinterpret entities, so
    // the answer is the version the *save* was written at either way — which is
    // why this is read here rather than off the converted clone below, whose
    // `source_data_version` has been rewritten to the canonical one.
    let data_version = source_data_version(schematic);
    let features = &schematic.metadata.source_enabled_features;
    if let Some(modern) = modernized(schematic) {
        return render(&modern, data_version, features);
    }
    render(schematic, data_version, features)
}

/// The version to stamp: what the file says, else the canonical one.
///
/// A build that states nothing gets today's canonical version, which selects the
/// modern NaN-dropping rule. That is the right default — a schematic with no
/// provenance is not evidence of an old save — but it is a default, and a file
/// that does state a version always wins over it.
fn source_data_version(schematic: &crate::UniversalSchematic) -> i32 {
    schematic
        .metadata
        .source_data_version
        .or(schematic.metadata.mc_version)
        .unwrap_or(crate::dataconverter::CANONICAL_DATA_VERSION)
}

/// Render `schematic`, stamping `data_version`, with no further conversion.
fn render(schematic: &crate::UniversalSchematic, data_version: i32, features: &[String]) -> String {
    use std::collections::HashMap;
    use std::fmt::Write as _;

    let bb = schematic.get_bounding_box();
    let (mx, my, mz) = bb.min;
    let size = (bb.max.0 - mx + 1, bb.max.1 - my + 1, bb.max.2 - mz + 1);

    let mut nbt_at: HashMap<(i32, i32, i32), String> = HashMap::new();
    for be in schematic.get_block_entities_as_list() {
        nbt_at.insert(be.position, compound_snbt(&be.nbt));
    }

    // Block-state field names follow the stamped version: `Name`/`Properties`
    // before 26.3's data version 5006, `id`/`properties` from it on.
    let (name_key, props_key) = crate::dataconverter::block_state_keys(data_version);
    let mut palette: Vec<String> = Vec::new();
    let mut palette_index: HashMap<String, usize> = HashMap::new();
    let mut blocks = String::new();
    for (pos, state) in schematic.iter_blocks() {
        if state.name == "minecraft:air" {
            continue;
        }
        let mut props: Vec<(&str, &str)> = state
            .properties
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        props.sort();
        let mut entry = format!("{{{name_key}:\"{}\"", state.name);
        if !props.is_empty() {
            let _ = write!(entry, ", {props_key}:{{");
            for (i, (k, v)) in props.iter().enumerate() {
                if i > 0 {
                    entry.push_str(", ");
                }
                let _ = write!(entry, "{k}: \"{v}\"");
            }
            entry.push('}');
        }
        entry.push('}');
        let index = *palette_index.entry(entry.clone()).or_insert_with(|| {
            palette.push(entry);
            palette.len() - 1
        });
        if !blocks.is_empty() {
            blocks.push_str(",\n    ");
        }
        let _ = write!(
            blocks,
            "{{pos: [{}, {}, {}], state: {}",
            pos.x - mx,
            pos.y - my,
            pos.z - mz,
            index
        );
        if let Some(nbt) = nbt_at.get(&(pos.x, pos.y, pos.z)) {
            let _ = write!(blocks, ", nbt: {nbt}");
        }
        blocks.push('}');
    }

    // A snapshot can run either physics model at one DataVersion. Keep the
    // original flags through gametest_snbt -> from_snbt as well as direct loads.
    let mut flags = String::new();
    if let Some(time) = schematic.metadata.source_fixed_day_time {
        let _ = writeln!(flags, "  fixed_day_time: {time}L,");
    }
    if !features.is_empty() {
        let entries = features.iter().map(|s| quoted_snbt(s)).collect::<Vec<_>>();
        let _ = writeln!(flags, "  enabled_features: [{}],", entries.join(", "));
    }
    format!(
        "{{\n  DataVersion: {},\n{flags}  size: [{}, {}, {}],\n  palette: [\n    {}\n  ],\n  blocks: [\n    {}\n  ],\n  entities: [\n    {}\n  ]\n}}\n",
        data_version,
        size.0,
        size.1,
        size.2,
        palette.join(",\n    "),
        blocks,
        entities_snbt(schematic, (mx, my, mz))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gametest_snbt_preserves_the_boat_fence_leash() {
        let mut schematic = crate::UniversalSchematic::new("boat fence".to_string());
        schematic.set_block(
            1,
            6,
            3,
            &crate::BlockState::new("minecraft:oak_fence".to_string()),
        );
        let mut boat = crate::Entity::new(
            "minecraft:oak_boat".to_string(),
            (
                1.488_202_109_234_411,
                0.045_043_285_781_332_54,
                2.812_601_257_115_602_5,
            ),
        );
        boat.nbt.insert(
            "Motion".to_string(),
            crate::NbtValue::List(vec![
                crate::NbtValue::Double(-4.323_888_315_084_626_6e-16),
                crate::NbtValue::Double(0.011_681_267_954_871_115),
                crate::NbtValue::Double(-3.611_030_807_389_778_4e-85),
            ]),
        );
        boat.nbt.insert(
            "leash".to_string(),
            crate::NbtValue::IntArray(vec![-23, -52, -46]),
        );
        schematic.add_entity(boat);

        let snbt = to_gametest_snbt(&schematic);
        assert!(snbt.contains("leash: [I; -23, -52, -46]"), "{snbt}");
    }

    #[test]
    fn gametest_snbt_preserves_elevator_vehicle_and_rider_identity() {
        use std::collections::HashMap;

        let mut schematic = crate::UniversalSchematic::new("elevator boat".to_string());
        schematic.set_block(
            0,
            0,
            0,
            &crate::BlockState::new("minecraft:stone".to_string()),
        );
        let mut boat = crate::Entity::new("minecraft:pale_oak_boat".to_string(), (0.5, 1.0, 0.5));
        boat.nbt.insert(
            "Motion".to_string(),
            crate::NbtValue::List(vec![
                crate::NbtValue::Double(0.0),
                crate::NbtValue::Double(0.0),
                crate::NbtValue::Double(-5.0e-6),
            ]),
        );
        boat.nbt.insert(
            "UUID".to_string(),
            crate::NbtValue::IntArray(vec![1, 2, 3, 4]),
        );
        let mut leash = HashMap::new();
        leash.insert(
            "UUID".to_string(),
            crate::NbtValue::IntArray(vec![5, 6, 7, 8]),
        );
        boat.nbt
            .insert("leash".to_string(), crate::NbtValue::Compound(leash));
        let mut rider = HashMap::new();
        rider.insert(
            "id".to_string(),
            crate::NbtValue::String("minecraft:silverfish".to_string()),
        );
        rider.insert(
            "UUID".to_string(),
            crate::NbtValue::IntArray(vec![9, 10, 11, 12]),
        );
        rider.insert(
            "Pos".to_string(),
            crate::NbtValue::List(vec![
                crate::NbtValue::Double(0.5),
                crate::NbtValue::Double(1.1875),
                crate::NbtValue::Double(0.5),
            ]),
        );
        boat.nbt.insert(
            "Passengers".to_string(),
            crate::NbtValue::List(vec![crate::NbtValue::Compound(rider)]),
        );
        schematic.add_entity(boat);

        let snbt = to_gametest_snbt(&schematic);
        assert!(snbt.contains("UUID: [I; 1, 2, 3, 4]"), "{snbt}");
        assert!(snbt.contains("leash: {UUID: [I; 5, 6, 7, 8]}"), "{snbt}");
        assert!(snbt.contains("UUID: [I; 9, 10, 11, 12]"), "{snbt}");
        let structure = mc_tick::Structure::parse(&snbt).expect("rendered structure parses");
        let mc_tick::structure::SpawnedEntity::Body(boat) = &structure.entities[0] else {
            panic!("expected pale-oak boat body");
        };
        assert!(boat.leashed);
        assert_eq!(boat.passengers.len(), 1);
        assert_eq!(boat.passengers[0].kind(), "minecraft:silverfish");
    }
}
