# The block database

Blockpedia provides Java block states, tags, model geometry, variant families,
physics and texture colors. The Java 26.3 snapshot covers 1,286 blocks and
35,723 states. You can inspect the default state and related blocks from Python.

```python
json.loads(Blocks.get_json("minecraft:oak_stairs"))
# {"kind": "minecraft:stair", "base_block": "minecraft:oak_planks",
#  "tags": ["minecraft:mineable/axe", ...], "full_cube": false, ...}

json.loads(Blocks.variants_of_json("minecraft:oak_planks"))
# [oak_planks, oak_button, oak_fence, oak_fence_gate, oak_pressure_plate, oak_slab, ...]
```

## State properties

For a catalog entry, `BlockFacts::physics()` returns the default state. For
a placed block, `BlockState::physics()` reads its actual properties. For
example, a double slab conducts redstone and a top slab supports dust.

```rust
use nucleation::blockpedia::physics::descriptor;

let top = descriptor("minecraft:oak_slab[type=top]").unwrap();
assert!(top.wire_support());
assert!(!top.redstone_conductor());
let double = descriptor("minecraft:oak_slab[type=double]").unwrap();
assert!(double.redstone_conductor());
```

`full_cube` describes rendered geometry for the selected state. A full
occlusion or collision shape counts for model-rendered blocks. When collision
is inset, a full outline and a six-face unit model also qualify, as for honey.
`transparent` is the inverse of Java's `canOcclude`. This keeps partial opaque
materials such as stairs distinct from glass. A retracted piston is a full
opaque cube and does not conduct redstone. An extended piston is partial.
Use `redstone_conductor` for wiring and `collision_full_cube` for collision.

`requires_support` means the state
fails Java's survival check surrounded by air in daylight. `has_gravity`
covers the Java `Fallable` interface, including conditional falls. Dynamic
shapes such as moving pistons still need world context during simulation.

Missing properties and unknown property values use the block's Java defaults.
Unregistered block IDs return `None`. Short IDs use the Minecraft namespace.

## Placement materials

`blockpedia::materials(&build)` returns one `MaterialCount` per item. The
rows follow descending `count` and then ascending namespaced `item` ID.
`stacks` includes the last partial stack. `stack_size` is the registry
maximum. `facts` is the representative block, so dust uses the wire's color
and string uses tripwire's. `materials_json(&build)` returns the same rows
with block facts embedded.

```rust
use nucleation::{blockpedia, BlockState, UniversalSchematic};

let mut build = UniversalSchematic::new("floor".into());
let slab = BlockState::new("minecraft:oak_slab").with_property("type", "double");
build.set_block(0, 0, 0, &slab);
let rows = blockpedia::materials(&build);
assert_eq!(rows[0].item, "minecraft:oak_slab");
assert_eq!((rows[0].count, rows[0].stacks, rows[0].stack_size), (2, 1, 64));
```

For a single state use `blockpedia::placement_items(&state)`. This returns
all ingredients, including both the plant and its pot or the cake and its
candle. `BlockFacts.items` holds the underlying rules. `item`, `item_count`
and `stack_size` describe the primary ingredient. `ItemCount` is fixed,
depends on a property, or counts attached faces. For other inventory items,
`blockpedia::get_item(id)` returns the ID, stack size and optional block ID.

- Double slabs cost two. Candles, pickles, eggs, snow layers, petals and
  litter use their quantity property.
- The lower half of a door or tall plant and the head of a bed carry the
  whole item cost. An isolated secondary part contributes zero. Missing
  properties use Java defaults, including `part=foot` for a bed.
- A source fluid counts one filled bucket. Flowing fluid, generated piston
  parts, fire, portals and air cost nothing. Unregistered blocks are skipped.
  `placement_rules(id)` distinguishes unknown IDs from empty recipes.
- Overlapping regions follow `UniversalSchematic::get_block`. A higher
  layer's internal air masks lower layers. Allocation padding does not.

The counts describe direct block placement. They include registered
creative items and exclude inventory contents, entities, tool uses, growth,
waterlogging and later changes such as filling a cauldron. They do not
estimate crafting ingredients or the minimum number of reusable buckets.

## Refreshing for a new Minecraft version

Normal builds compile the compressed snapshots in `crates/nucleation/data/blockpedia/` into
static lookup tables offline. Only refreshing the data needs a JDK on
`PATH` that can run the target server and compile the source probe.
For Java Edition 26.3 use JDK 25 or newer.

```bash
# 1. Generate the state report, physics profiles, item registry and placement rules.
cargo run --release --bin refresh-block-data --features mc-data-refresh

# 2. Texture colors: downloads the client jar, extracts block textures,
#    regenerates color_cache.json.gz (alpha-weighted averages + biome tints).
cargo run --release --bin fetch-texture-colors --features mc-data-refresh
```

Pass a version such as `-- 26.3` to both tools to pin the release.
Otherwise each uses the manifest's latest release. Run `cargo build` afterwards.

The converter measures every registered state with `BlockPhysics.java` against
the target server classes, without starting a client or loading a world.
`block_physics.json.gz` stores the defaults and only the state axes that
change an answer. The refresh fails if a Java method is unavailable or the
state counts disagree. A new Java API may require adapting the probe.

`BlockMaterials.java` reads the initialized item components, the block-item
registry, block loot conditions and Java state properties. It checks derived
placements against pick-block results and loot so ore drops and crop yields
do not become placement costs. The refresh checks the maximum stack size
of each item against the item report and writes `placement.json.gz`.

`block_semantics.json.gz` stores model geometry, resolved server tags, block
entity presence and variant links. When the report omits block definitions,
as in 26.3, the converter preserves existing concrete kinds and base links.
A new kind requires an unambiguous match on the exact Java class. Other
classes get `nucleation:unknown` for review. Model textures can supply missing
base links. The color cache uses those links for missing colors.

The PrismarineJS `blocks.json` schema is kept as the on-disk format (PrismarineJS itself has
no 26.x data). `crates/nucleation/tests/blockpedia_data_refresh.rs` guards data currency.

## Automated refreshes

The refresh is also automated: `.github/workflows/data-refresh.yml` runs weekly (and on
manual dispatch, optionally with an explicit version), compares the version manifest's
`latest.release` against `crates/nucleation/data/blockpedia/DATA_VERSION` (a plain-text marker
`refresh-block-data` rewrites on every run). When Mojang ships a new release, it
regenerates the snapshots and opens or updates a PR on
`data-refresh/<version>`. The PR body
carries the added/removed-block diff, file size deltas, and color coverage. Two failure
modes are tolerated by design: `refresh-bedrock-mappings` may fail while GeyserMC's
mappings lag the Java release (noted in the PR, previous mappings kept), and `cargo test`
may fail because new blocks need human test updates (the PR is still opened, marked
failing, with the failure tail).

## Java ↔ Bedrock mappings

- `geyser_mappings.json.gz`: regenerated from **GeyserMC/mappings** (`blocks.nbt` @
  [`efe0f2c`](https://github.com/GeyserMC/mappings/commit/efe0f2cabeaf4c8147c45e63f2d744e90d3b4156),
  "Mappings for Minecraft Java **26.2**"). GeyserMC retired the old `mappings-generator`
  JSON dumps; the canonical data is now gzipped NBT: a `bedrock_mappings` list with one
  compound per Java blockstate **in runtime state-id order** (java side implicit by index;
  `bedrock_identifier` absent ⇒ same name as Java, `state` absent ⇒ bedrock default state).
  `refresh-bedrock-mappings` converts that back into the JSON schema `build.rs` consumes,
  reconstructing the java side from `prismarinejs_blocks.json.gz` (state-id enumeration
  validated 32,366/32,366 against the vanilla 26.2 report). All 32,366 Java 26.2 states are
  mapped (was 29,671 at the 1.21.x pin; all carried-over entries identical, +2,695 gained,
  none lost), so the identity fallback for unmapped blocks is currently unused:

  ```bash
  cargo run --release --bin refresh-bedrock-mappings --features mc-data-refresh -- \
      --data-version 4903   # java world data version, for provenance only
  ```

- `bedrock_block_states.json.gz`: PrismarineJS `data/bedrock/1.26.30/blockStates.json`
  gzipped verbatim (content-identical to the previous snapshot; the per-state `version`
  field `1.21.60.33` is Bedrock's *state-format* version, which hasn't bumped since:   the palette content is current and includes the 26.x cinnabar/sulfur blocks). Every
  `bedrock_identifier` emitted by the mappings exists in this palette.
