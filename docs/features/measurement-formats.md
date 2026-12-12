# Measuring exported structures

For a reproducible measurement, retain the source save, the crop bounds, the game version, the entity trees and the world coordinates of the first cell. Redstone update order can depend on coordinates. The simulator uses local positions relative to the loaded bounding box minimum.

## Rust loading path

With the `mc-tick` feature, use the same loader for a script, a website job and a local run. Configure smaller `DecodeLimits` to fit the upload service's memory and time budgets.

```rust
use nucleation::formats::manager::get_manager;
use nucleation::tick::{from_schematic, Pos, TickSettleMode};

let schematic = get_manager().lock().unwrap().read_bounded(bytes, &limits)?;
let (x, y, z) = schematic.simulation_origin().ok_or("missing original world minimum")?;
let sim = from_schematic(&schematic, TickSettleMode::InWorld, Pos::new(x,y,z), &[])?;
```

For a save, `nucleation::formats::world::from_world_zip_bounded(bytes, x0, y0, z0, x1, y1, z1)` selects inclusive world coordinates. Pass the result through the same origin helper and loader. To export, call `get_manager().lock().unwrap().write_auto("door.nbt", &schematic, None)` or substitute `.litematic` or `.schem`. Supply `Some("v2")` or `Some("v3")` for a specific Sponge version. Binary Java structures also have the direct functions `formats::structure_nbt::{to_structure_nbt, from_structure_nbt, from_structure_nbt_bounded}`. The parser accepts gzip and uncompressed big-endian NBT. It rejects a choice of several palettes.

## Recovering the original location

`UniversalSchematic::simulation_origin() -> Option<(i32, i32, i32)>` adds the schematic's current bounding box minimum to the world location of its coordinate zero. It returns `None` when that location is unknown or the sum overflows. The current minimum can change during export if empty margins are trimmed. Convert each saved world control position to local coordinates by subtracting the returned minimum. Do this again after reloading.

| Input | Location information |
| --- | --- |
| Anvil | Block positions are absolute. Coordinate zero maps to world zero. |
| Litematica | Region `Position` is relative to the schematic. Region positions alone leave the world location unknown. |
| Sponge v2 | Recognized WorldEdit metadata identifies `Offset` as the original minimum. See the [WorldEdit v2 writer](https://github.com/EngineHub/WorldEdit/blob/master/worldedit-core/src/main/java/com/sk89q/worldedit/extent/clipboard/io/sponge/SpongeSchematicV2Writer.java#L89-L126). |
| Sponge v3 | Combine `Metadata.WorldEdit.Origin` and the paste `Offset`. An isolated paste offset leaves the world location unknown. See the [WorldEdit v3 writer](https://github.com/EngineHub/WorldEdit/blob/master/worldedit-core/src/main/java/com/sk89q/worldedit/extent/clipboard/io/sponge/SpongeSchematicV3Writer.java#L71-L129). |
| Java structure | The standard local block and entity positions give no reliable world anchor. An entity's internal NBT can refer to a previous placement. |

Nucleation writes a small `NucleationSource` compound under `Metadata` in Litematica and Sponge and at the root in Java structures. Its optional `Origin` int array describes the world location of **the exported file's coordinate zero**. The exporter adjusts it when rebasing. A known `metadata.provenance.origin` supplies a fallback if `metadata.source_origin` is missing. The standard Java data version header is retained. A distinct original save version travels as `NucleationSource.DataVersion` and the save's feature flags as `NucleationSource.EnabledFeatures`. If the daylight cycle is disabled the saved Overworld time travels as `NucleationSource.FixedDayTime`. A running clock cannot establish a fixed night for a creaking heart.

## Measurement limits

Vehicle positions and nested `Passengers` move together across rebasing. The full rider payload, including motion, UUIDs and egg timers when present, travels with the vehicle. Block entity positions use the address in the enclosing structure entry. Malformed root entities fail import. The simulator applies its own support checks to the resulting data.

A third-party editor may drop extensions, vehicles or passengers. A missing entity list cannot distinguish an empty build from a save made with entities disabled. Native binary snapshots also omit the transient source fields. For record submissions require an export with entities enabled, retain the original minimum, source version and experiment flags in a trusted sidecar and check those values on reload. Use the source save to resolve missing entities or conflicting information. Treat user-supplied metadata as a claim until verified. A schematic is not a running world checkpoint. Use a quiescent save and verify a repeatable cycle because the formats cannot reliably carry pending tick queues, game time or random state.

Run `cargo test --no-default-features --features mc-tick --test measurement_formats`. The synthetic tests need no builder saves. With `DOOR_CORPUS` pointing to the external corpus, the additional 4×4 door check compares both cycles in the bounded world and four exports, including block states, entity collision bounds, cart velocities, closure and clearance.

For the optional long round trips, set `NUCLEATION_LONG_DOOR_TESTS=1` and
run `cargo test --release --locked --no-default-features --features mc-tick --test measurement_formats`.
This checks opening times after reloading all four exports for the three 209
builds and the 608. Each recording uses the minimum recovered from its own
export. The 209 crops include empty margins that the importer can trim.
