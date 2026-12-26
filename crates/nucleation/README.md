<div align="center">

# nucleation

**Read, build, convert, simulate and render Minecraft schematics in Rust.**

[Install](#install) · [Quickstart](#quickstart) · [Features](#cargo-features) · [Modules](#modules) · [Working on the crate](#working-on-the-crate) · [Project README](../../README.md)

<img src="../../docs/media/gallery-montage.png" width="900" alt="A gyroid, a trefoil knot, a voxelized fox and a fractal tree, all built with this crate">

</div>

This is the core library. The [CLI](../../services/cli), the [MCP server](../../services/mcp/README.md), the [Minecraft mods](../../minecraft/README.md) and every [language binding](../../docs/features/bindings-and-languages.md) are built on it.

## Install

```bash
cargo add nucleation
```

## Quickstart

```rust
use nucleation::UniversalSchematic;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut stack = UniversalSchematic::new("stack".into());
    stack.fill_cuboid_str((-3, 0, -3), (3, 0, 3), "minecraft:polished_deepslate");
    stack.fill_cuboid_str((-2, 1, -2), (2, 1, 2), "minecraft:light_blue_concrete");
    stack.set_block_from_string(0, 2, 0, "minecraft:emerald_block")?;

    std::fs::write("stack.schem", stack.to_schematic()?)?;
    Ok(())
}
```

[Basics](../../docs/features/basics.md) continues from here. [Formats and I/O](../../docs/features/formats-and-io.md) covers loading and conversion.

## What you can do

### Generate

<table>
<tr>
<td width="33%" align="center"><img src="../../docs/media/features/sdf-and-fields/sdf_mandelbulb.png" alt="A Mandelbulb fractal in blocks"></td>
<td width="33%" align="center"><img src="../../docs/media/readme/shapes-brushes/orbital-garden.png" alt="An orbital garden made of shapes and brushes"></td>
<td width="33%" align="center"><img src="../../docs/media/teapot-spotlight.png" alt="The Utah teapot in blocks under a spotlight"></td>
</tr>
<tr>
<td align="center"><sub><a href="../../docs/features/sdf-and-fields.md">Formulas</a> to blocks</sub></td>
<td align="center"><sub><a href="../../docs/features/shapes-and-brushes.md">Shapes and brushes</a></sub></td>
<td align="center"><sub><a href="../../docs/features/voxelize.md">Voxelized models</a></sub></td>
</tr>
</table>

### Color

<table>
<tr>
<td width="44%" align="center"><img src="../../docs/media/palette-ramps.png" alt="Gradient ramps through several block palettes"></td>
<td width="56%" align="center"><img src="../../docs/media/dither-compare.png" alt="Nearest-color matching beside ordered dithering"></td>
</tr>
<tr>
<td align="center"><sub><a href="../../docs/features/palettes-and-color.md">OKLab ramps</a></sub></td>
<td align="center"><sub>Ordered dithering</sub></td>
</tr>
</table>

### Compare and extend

<p align="center">
<img src="../../docs/media/diff-engine.png" width="860" alt="A cottage before an edit, after it, and the difference">
<br><sub><a href="../../docs/features/analysis.md">Structural diffs</a>, fingerprints and repeat detection.</sub>
</p>

### Animate

<table>
<tr>
<td width="50%" align="center"><img src="../../docs/media/readme/fast-generation/bulk-campus.gif" alt="A geometric campus assembling in batches"></td>
<td width="50%" align="center"><img src="../../docs/media/readme/meshing-and-rendering/render-lab-turntable.gif" alt="A glass-walled room on a turntable"></td>
</tr>
<tr>
<td align="center"><sub><a href="../../docs/features/fast-generation.md">Bulk writes</a>, replayed as batches</sub></td>
<td align="center"><sub><a href="../../docs/features/meshing-and-rendering.md">Headless rendering</a></sub></td>
</tr>
</table>

## Cargo features

`store-fs`, `autostack` and `legacy-upgrade` are on by default. The rest are opt-in, so a plain build stays small.

Features marked † need crates that aren't on crates.io, so the published package leaves them out. Use the git repository for those:

```toml
nucleation = { git = "https://github.com/Schem-at/Nucleation", features = ["mc-tick"] }
```

| Feature | Adds | Guide |
|---|---|---|
| `autostack` *(default)* | Detect repeating structure and resize it | [Analysis](../../docs/features/analysis.md) |
| `legacy-upgrade` *(default)* | Upgrade data from old Minecraft versions | [Versions](../../docs/features/versions-and-translation.md) |
| `mc-tick` † | The vanilla-accurate tick engine | [Tick simulation](../../docs/features/tick-simulation.md) |
| `simulation` † | MCHPRS redpiler circuit simulation | [Redstone circuits](../../docs/features/redstone-simulation.md) |
| `routing` † | Redstone place-and-route, DRC and timing | [`nucleation-routing`](../nucleation-routing/README.md) |
| `hdl` † | Compile BLIF logic into redstone | [`nucleation-hdl`](../nucleation-hdl) |
| `voxelize` | Turn GLB and OBJ models into blocks | [Voxelizing](../../docs/features/voxelize.md) |
| `meshing` / `rendering` | GLB export / GPU images and video | [Meshing and rendering](../../docs/features/meshing-and-rendering.md) |
| `world-segment` | Split a world into separate builds | [World segmentation](../../docs/features/world-segmentation.md) |
| `scripting-lua` / `scripting-js` | Embedded script engines (`scripting` for both) | [Scripting](../../docs/features/scripting.md) |
| `store-fs` *(default)*, `store-ssh`, `store-s3`, `store-redis`, `store-pg` | Storage backends | [Storage](../../docs/features/storage.md) |
| `bridge` / `bridge-full` | The API that the language bindings are generated from | [Bindings](../../docs/features/bindings-and-languages.md) |

## Modules

| Path | What is there |
|---|---|
| [`src/universal_schematic`](src/universal_schematic) | `UniversalSchematic`, the type everything else reads and writes |
| [`src/formats`](src/formats) | Litematic, Sponge `.schem`, structure NBT, `.mcstructure`, worlds and snapshots |
| [`src/building`](src/building), [`src/sdf`](src/sdf) | Shapes, brushes, signed distance fields |
| [`src/blockpedia`](src/blockpedia), [`data/blockpedia`](data/blockpedia) | The block database and its compressed source data |
| [`src/diff`](src/diff), [`src/fingerprint`](src/fingerprint), [`src/autostack`](src/autostack) | Compare, identify and extend builds |
| [`src/tick.rs`](src/tick.rs), [`src/routing.rs`](src/routing.rs) | The seams to `mc-tick` and `nucleation-routing`, which never depend on this crate |
| [`src/bridge`](src/bridge) | The binding surface; [`PORTING.md`](src/bridge/PORTING.md) has its rules |

## Working on the crate

Run these from the repository root. `cargo test` and `cargo run` default to this crate.

```bash
tools/dev.sh fast                                   # the edit loop: check + quick tests
cargo test --locked --test building_tests           # one integration suite
cargo bench --bench block_placement                 # one benchmark
cargo run --release --example rust_fluent_api       # one example
```

[`docs/DEV.md`](../../docs/DEV.md) explains the check tiers. Benchmarks are described in [`benches/README.md`](benches/README.md), fuzz targets in [`fuzz/README.md`](fuzz/README.md), and self-testing builds in [`tests/scenarios`](tests/scenarios/README.md).

## License

[MIT](../../LICENSE)
