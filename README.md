<div align="center">

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/media/readme-hero.png">
  <img src="docs/media/readme-hero.webp" width="100%" alt="Nucleation: a scorched 3x7 torus knot with a molten core, its braid flowing in a seamless loop">
</picture>

<sub>Every frame of this 3×7 torus knot is a separate schematic, generated and rendered by Nucleation.<br>
Its braid advances while a cellular field cuts scorched plates over a molten core.<br>
<a href="crates/nucleation/examples/readme/hero/">Python source</a> · <a href="docs/downloads/readme/hero/scorched-3x7-frame-000.schem">Frame 0 as a <code>.schem</code></a> · <a href="docs/features/sdf-and-fields.md">How SDFs and fields work</a></sub>

**A Minecraft schematic engine, vanilla-accurate tick simulator and redstone router, written in Rust.**<br>
Use it as a library in seven languages, a command-line tool, a Fabric or Paper/Spigot mod, or an MCP server for agents.

[![GitHub Release](https://img.shields.io/github/v/release/Schem-at/Nucleation)](https://github.com/Schem-at/Nucleation/releases)
[![Crates.io](https://img.shields.io/crates/v/nucleation.svg)](https://crates.io/crates/nucleation)
[![npm](https://img.shields.io/npm/v/nucleation.svg)](https://www.npmjs.com/package/nucleation)
[![PyPI](https://img.shields.io/pypi/v/nucleation.svg)](https://pypi.org/project/nucleation)
[![Dev Tiers](https://github.com/Schem-at/Nucleation/actions/workflows/dev-tiers.yml/badge.svg)](https://github.com/Schem-at/Nucleation/actions/workflows/dev-tiers.yml)
[![Docs](https://github.com/Schem-at/Nucleation/actions/workflows/docs.yml/badge.svg)](https://schem-at.github.io/Nucleation/)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**[Quickstart](#quickstart)** · **[Showcase](#showcase)** · **[Generate](#generate)** · **[Color](#color)** · **[Worlds](#worlds)** · **[Edit and analyze](#edit-and-analyze)** · **[Simulate](#simulate)** · **[Route](#route)** · **[Render](#render-and-animate)** · **[Languages and agents](#languages-and-agents)** · **[Minecraft](#inside-minecraft)** · **[Docs site](https://schem-at.github.io/Nucleation/)**

</div>

```bash
cargo add nucleation        # Rust
pip install nucleation      # Python, CPython 3.12+
npm install nucleation      # JavaScript and TypeScript, Node 18+ or a bundler
```

## What Nucleation Does

| | Area | What you get |
|---|---|---|
| 🧊 | **[Generate](#generate)** | Signed distance fields, a formula language, shapes and brushes, and GLB/OBJ models turned into blocks |
| 🎨 | **[Color](#color)** | Measured block colors, OKLab gradients, ordered dithering, images and textures mapped onto builds |
| 🌍 | **[Worlds](#worlds)** | Infinite generated terrain, real mountains and cities, and chunk streaming in flat memory |
| 🔍 | **[Edit and analyze](#edit-and-analyze)** | Every common schematic format, regions, transforms, diffs, fingerprints, repeat detection and version migration |
| ⏱️ | **[Simulate](#simulate)** | Redstone, pistons, fluids and entities in vanilla phase order, checked on 471 plots against Minecraft 26.2, plus flying-machine analysis and circuits compiled to native code |
| 🔀 | **[Route](#route)** | Multi-bit redstone buses with matched delays, and Verilog compiled to working schematics |
| 🎬 | **[Render and animate](#render-and-animate)** | Headless PNG, GIF and video, GLB and USDZ export, and construction animations |
| 🤖 | **[Languages and agents](#languages-and-agents)** | Seven languages from one API, embedded Lua and JS, and an MCP server with a live 3D Studio |
| ⛏️ | **[Inside Minecraft](#inside-minecraft)** | Fabric and Paper/Spigot mods that run each region at its own tick rate |

Every image below was rendered by Nucleation or captured from its own interface.

## Showcase

### A flying machine that brings itself home

<p align="center">
<a href="research/slimestone-cruiser/README.md"><img src="docs/media/showcase/cruiser-overview.png" width="100%" alt="The slime and honey cruiser in flight between its two docks, above a line of marker buoys"></a>
</p>

The **[flagship cruiser](research/slimestone-cruiser/README.md)** is 72 blocks in six segments. Each segment is exactly the 12 blocks a piston can push. Slime and honey don't stick to each other, so alternating them keeps the segments apart. Release the lever and it flies 48 blocks, docks, turns round and brings its minecart home.

**It flies in the real game too.** On a Minecraft 26.2 server the whole ship made the round trip, and `mc-tick` matched it on every one of 1,100 ticks: each block, each comparator and the cart. The flight is now [a plot in the oracle world](worlds/mc-tick-oracle/ORACLE_REPORT.md#the-flagship-cruiser-in-the-real-game), so any later change that breaks the match fails a test.

Agents can build machines like it with the MCP server's [slimestone tools](#design-flying-machines).

### An elevator that comes when called

<table>
<tr>
<td width="56%" align="center"><a href="research/slimestone-cruiser/README.md#the-elevator"><img src="docs/media/showcase/elevator-overview.png" alt="The three-floor elevator twice: from the front, with its car passing the middle floor and a minecart on the deck, and from behind, showing the redstone of each floor"></a></td>
<td width="44%">

**Three floors, a call button on each, and a car made of 15 blocks.** Press a button and the car comes to that floor, up or down, with a minecart riding on its deck.

- The car is a honey half and a slime half. Each pushes or pulls the other along, so the same two pistons drive it both ways.
- Pistons reach into the shaft to stop the car, and only at the floor that called.
- A copper bulb beside each door lights up while the car is there.

[How it works](research/slimestone-cruiser/README.md#the-elevator). It makes all six trips between floors in `mc-tick`. Unlike the cruiser, it hasn't been run in the game itself yet.

</td>
</tr>
</table>

### Teapot-1, a RISC-V computer in copper bulbs

<table>
<tr>
<td width="46%" align="center"><a href="research/riscv-teapot/SPEC.md"><img src="docs/media/showcase/teapot-1-computer.png" alt="Teapot-1 in 3D: the Utah teapot in lit copper bulbs on a 128 by 128 screen, with the computer packed close behind it"></a></td>
<td width="54%">

**362,935 blocks in 128×128×47**, with 47.1% of the space filled, laid out for an RV32I processor with graphics:

- a **128×128 screen**, one bulb per pixel, with a second buffer behind it
- **8 KiB of memory**, one bulb per bit, so loading a program only means switching bulbs
- hardware lines, sine tables and fixed-point multiply in the [design](research/riscv-teapot/SPEC.md)

**It can't run a program in redstone yet.** The schematic is a floor plan with memory you can really flash; wiring it into a working computer is under way. Until then programs run in a Rust model, which also drew this picture. The memory cell, a 32×32 piece of the screen and the one-bit ALU slice are tested in `mc-tick`.

</td>
</tr>
</table>

<p align="center">
<a href="research/riscv-teapot/firmware/README.md"><img src="docs/media/showcase/utah-teapot-strip.png" width="100%" alt="Eight frames of the Utah teapot turning, with the lines behind it hidden, on a 128 by 128 one-bit screen"></a>
<br><sub>The newest version hides the lines behind the pot. Three demos in RISC-V assembly run in the firmware's emulator: <a href="research/riscv-teapot/firmware/programs/teapot.S">the teapot</a>, <a href="research/riscv-teapot/firmware/programs/life.S">the Game of Life</a> and <a href="research/riscv-teapot/firmware/programs/bouncing_cube.S">a bouncing cube</a>.</sub>
</p>

### Builds that test themselves

<table>
<tr>
<td width="50%" align="center"><a href="#vanilla-parity-and-self-testing-datasets"><img src="docs/media/oracle-world-map.png" alt="The oracle world from above: 15 rows of small redstone builds on coloured floor tiles"></a></td>
<td width="50%" align="center"><a href="benchmarks/schematics/README.md"><img src="docs/media/kogge-stone-adder32.png" alt="A 32-bit Kogge-Stone adder in redstone, one of the benchmark circuits"></a></td>
</tr>
<tr>
<td align="center"><sub><b><a href="worlds/mc-tick-oracle/README.md">471-plot oracle world</a></b>: <code>mc-tick</code> matches Minecraft 26.2 on every tick of 469</sub></td>
<td align="center"><sub><b><a href="benchmarks/schematics/README.md">121 benchmark circuits</a></b>, MIT-licensed, each with its tests inside</sub></td>
</tr>
</table>

## Generate

### Signed distance fields

Describe a form as math and Nucleation finds the blocks. Fields blend, bevel, repeat, twist and warp like clay, and the same field can drive both the geometry and the material.

<table>
<tr>
<td width="50%" align="center"><img src="docs/media/features/sdf-and-fields/sdf_sanctuary.png" alt="A domed sanctuary with a colonnade, composed from blended SDF primitives"></td>
<td width="50%" align="center"><img src="docs/media/features/sdf-and-fields/gyroid-bloom.gif" alt="A gyroid lattice assembling block by block"></td>
</tr>
<tr>
<td align="center"><sub>Architecture from blended primitives and polar repeats</sub></td>
<td align="center"><sub>A gyroid lattice, assembling cluster by cluster</sub></td>
</tr>
<tr>
<td align="center"><img src="docs/media/gallery-mandelbulb.png" alt="A power-8 Mandelbulb fractal in blocks with an ember-red to gold gradient"></td>
<td align="center"><img src="docs/media/gallery-menger.png" alt="A level-4 Menger sponge fractal in blue and white blocks"></td>
</tr>
<tr>
<td align="center"><sub>A power-8 Mandelbulb, <a href="docs/features/sdf-and-fields.md#power-8-mandelbulb-in-18-lines">in 18 lines</a></sub></td>
<td align="center"><sub>A Menger sponge, four levels deep</sub></td>
</tr>
</table>

```python
from nucleation import Brush, BuildingTool, Field, Schematic

gyroid = Field.expr("""
    let q = p * 0.35;
    let shell = abs(sin(q.x)*cos(q.y) + sin(q.y)*cos(q.z) + sin(q.z)*cos(q.x)) - 0.45;
    max(shell / 0.35, sphere(p, 24))
""")

orb = Schematic.create("gyroid_orb")
BuildingTool.fill(orb, gyroid.to_shape_bounded(-24, -24, -24, 24, 24, 24),
                  Brush.solid("minecraft:prismarine"))
orb.save("gyroid.schem")
```

- **Combine** with smooth, chamfered and stepped unions, then hollow, twist, bend or repeat.
- **Add detail** with Perlin, ridged and cellular noise, heightmaps and Voronoi cells.
- **Paint by rule**: grass on flat tops, dirt below, rock by height, water in basins, flowers on top.
- **Expressions are sandboxed**. They are type-checked and always terminate, so untrusted input is safe to compile.

Read more: [SDFs, terrain and fields](docs/features/sdf-and-fields.md) · [Composition](docs/features/composition.md)

### Shapes, brushes and masks

A shape decides where blocks go. A brush decides which block. Any brush works on any shape, including SDFs and voxelized models.

<p align="center">
<img src="docs/media/shapes-gallery.png" width="900" alt="A row of primitive shapes filled with different brushes">
</p>

<table>
<tr>
<td width="38%" align="center"><img src="docs/media/readme/shapes-brushes/torus-sweep.gif" alt="A wool torus assembling around its ring as its colors run through the spectrum"></td>
<td width="62%" align="center"><img src="docs/media/masked-fill.png" alt="Fills limited by a mask, so only the selected blocks change"></td>
</tr>
<tr>
<td align="center"><sub>A gradient that follows the curve of the ring</sub></td>
<td align="center"><sub>Masked fills change only the blocks you name</sub></td>
</tr>
</table>

| Shapes | Brushes |
|---|---|
| Spheres, cuboids, ellipsoids, cylinders, cones, pyramids, prisms | Solid blocks and flat colors |
| Tori, lines, Béziers and tubes along any curve | Linear, bilinear, point and curve gradients |
| Disks, planes and triangles | Shading by surface normal, and spotlights |
| Unions, intersections, differences and hollow shells | Any scalar field, including noise and SDFs |

Read more: [Shapes and brushes](docs/features/shapes-and-brushes.md) · [Fast generation](docs/features/fast-generation.md)

### Voxelize 3D models

GLB and OBJ models load as shapes. Textures project onto the voxels, so each block takes the closest palette color to the surface it covers.

<table>
<tr>
<td width="33%" align="center"><img src="docs/media/textured-duck.png" alt="The Khronos duck voxelized with its texture projected onto blocks"></td>
<td width="33%" align="center"><img src="docs/media/teapot-spotlight.png" alt="The Utah teapot lit by one spotlight through a grayscale block palette"></td>
<td width="33%" align="center"><img src="docs/media/printer.gif" alt="The teapot printing layer by layer inside a glass ghost"></td>
</tr>
<tr>
<td align="center"><sub>Texture projection</sub></td>
<td align="center"><sub>One spotlight, grayscale blocks</sub></td>
<td align="center"><sub>Printed layer by layer</sub></td>
</tr>
</table>

```python
from pathlib import Path
from nucleation import Palette, Voxelizer

duck = Voxelizer.schematic_from_glb_textured(
    Path("duck.glb").read_bytes(), 44.0, 0.7, Palette.solid(), "duck")
duck.save("duck.litematic")
```

It scales to whole scenes. This Rainbow Road is 51,000 blocks with a road eight blocks wide, voxelized in 1.5 seconds.

<p align="center">
<img src="docs/media/mariokart-track.png" width="820" alt="Rainbow Road from Mario Kart 64, voxelized as a glowing rainbow ribbon">
</p>

Read more: [Voxelizing 3D models](docs/features/voxelize.md)

## Color

### Palettes and OKLab gradients

Nucleation knows the measured color of every block. Gradients interpolate in OKLab, so steps look even to the eye, and ordered dithering creates shades the palette doesn't have.

<table>
<tr>
<td width="44%" align="center"><img src="docs/media/palette-ramps.png" alt="Gradient ramps through several block palettes"></td>
<td width="56%" align="center"><img src="docs/media/dither-compare.png" alt="The same gradient with nearest-color matching and with ordered dithering"></td>
</tr>
<tr>
<td align="center"><sub>Ramps through different palettes</sub></td>
<td align="center"><sub>Nearest color against ordered dithering</sub></td>
</tr>
</table>

```python
from nucleation import Brush, BuildingTool, InterpolationSpace, Palette, Schematic, Shape

glow = Brush.linear_gradient(0, -10, 0,  40,  60, 200,     # deep blue at the bottom
                             0,  10, 0, 250, 245, 235,     # warm white at the top
                             InterpolationSpace.Oklab)
glow.set_palette(Palette.concrete().dithered())            # snap to real blocks

orb = Schematic.create("orb")
BuildingTool.fill(orb, Shape.sphere(0, 0, 0, 10.0), glow)
```

Pick a preset (`concrete`, `wool`, `terracotta`, `wood`, `grayscale`, `structural`, `solid`), list your own blocks, or filter by tag, shape, gravity, survival availability and measured color.

### Paint with images, slopes and gradients

<table>
<tr>
<td width="50%" align="center"><img src="docs/media/painting-starry-night.png" alt="Van Gogh's Starry Night reproduced in dithered blocks"></td>
<td width="50%" align="center"><img src="docs/media/compose-torus.gif" alt="A warped torus with lattice holes, wrapped in Starry Night, on a turntable"></td>
</tr>
<tr>
<td align="center"><sub><i>The Starry Night</i>, dithered into blocks</sub></td>
<td align="center"><sub>The same painting wrapped around a warped torus</sub></td>
</tr>
<tr>
<td align="center"><img src="docs/media/slope-paint.png" alt="Terrain painted by slope, with grass on flat ground and rock on steep faces"></td>
<td align="center"><img src="docs/media/gradient-torus.png" alt="A torus with a rainbow gradient running around its ring"></td>
</tr>
<tr>
<td align="center"><sub>Material chosen by slope</sub></td>
<td align="center"><sub>A gradient around a ring</sub></td>
</tr>
</table>

Read more: [Palettes and color](docs/features/palettes-and-color.md) · [Block database](docs/features/block-database.md), with 1,286 blocks and their states, tags, models and colors

## Worlds

### Generate terrain that never ends

A `WorldGenerator` computes any chunk from its coordinates alone. Stream a range straight into a playable Java world while holding one chunk in memory.

<table>
<tr>
<td width="42%" align="center"><img src="docs/media/worldgen-sdf.gif" alt="An SDF island generating chunk by chunk from its center outward"></td>
<td width="58%" align="center"><img src="docs/media/streaming-chunks.png" alt="Terrain visited chunk by chunk from the center outward, tinted by visiting order"></td>
</tr>
<tr>
<td align="center"><sub>An island generated chunk by chunk</sub></td>
<td align="center"><sub>Center-outward traversal, frozen partway</sub></td>
</tr>
</table>

```python
from nucleation import Brush, Field, WorldGenerator, WorldSink

hills = Field.heightmap(12.0, Field.perlin_fbm2(0.018, 42, 5).mul_const(18.0))
caves = Field.expr("let q = p * 0.14; "
                   "abs(sin(q.x)*cos(q.y) + sin(q.y)*cos(q.z) + sin(q.z)*cos(q.x)) - 0.3")
world = WorldGenerator.sdf(hills.subtract(caves), Brush.solid("minecraft:stone"),
                           -32, 64, "hills", "1")

sink = WorldSink.create("hills-world/", "")
stream = world.stream(-4, -4, 3, 3)                  # any chunk range, one chunk in memory
while stream.remaining():
    sink.write_chunk(stream.next().take_view())
sink.finish()                                        # region/*.mca and level.dat, ready to open
```

### Rebuild real places

Pass in elevation grids or OpenStreetMap footprints and get terrain and cities back.

<table>
<tr>
<td width="50%" align="center"><img src="docs/media/geo-mountains.png" alt="The Matterhorn and its surroundings, voxelized from elevation data"></td>
<td width="50%" align="center"><img src="docs/media/geo-city-skyline.png" alt="A low-angle skyline of Manhattan's Financial District in blocks"></td>
</tr>
<tr>
<td align="center"><sub>The Matterhorn from elevation tiles, about 53 m per block</sub></td>
<td align="center"><sub>179 buildings in Manhattan's Financial District, 2.4 million blocks</sub></td>
</tr>
<tr>
<td align="center"><img src="docs/media/worldgen-osm.gif" alt="The Financial District generating chunk by chunk in a diagonal sweep"></td>
<td align="center"><img src="docs/media/globe-day-night.webp" width="300" alt="A voxel Earth turning through day and night"></td>
</tr>
<tr>
<td align="center"><sub>The same district streaming one chunk column at a time</sub></td>
<td align="center"><sub>Every block re-picked by brightness as the Earth turns</sub></td>
</tr>
</table>

The same streaming works on existing saves. Read a world, filter or edit each chunk, and write a copy, or [split a whole world into individual builds](docs/features/world-segmentation.md) with a record of where each one came from.

Read more: [Streaming and worlds](docs/features/streaming-and-worlds.md) · [Geodata](docs/features/geo.md) · [World segmentation](docs/features/world-segmentation.md)

## Edit and analyze

### Formats

Loading detects the format from the file's contents, not its name.

| Format | Extension | Read | Write |
|---|---|:---:|:---:|
| Litematica | `.litematic` | ✅ | ✅ |
| Sponge v2 and v3 | `.schem` | ✅ | ✅ |
| Bedrock structure | `.mcstructure` | ✅ | ✅ |
| Java structure | `.nbt`, `.snbt` | ✅ | ✅ |
| Java world | folder, `.zip` or `.mca` | ✅ | ✅ folder or zip |
| Nucleation snapshot | `.nusn` | ✅ | ✅ |
| Legacy MCEdit | `.schematic` | ✅ | |

<p align="center">
<img src="docs/media/block-entities.png" width="560" alt="A stone-brick vault with chests, barrels, shulker boxes, furnaces, a spawner and an enchanting table">
<br><sub>Inventories, signs, entities and other NBT survive the round trip.</sub>
</p>

Read more: [Formats and I/O](docs/features/formats-and-io.md) · [Block entities and NBT](docs/features/block-entities-nbt.md) · [Storage](docs/features/storage.md) on disk, SSH, S3, Redis or Postgres

### Regions, transforms and stamping

Split a build into named regions, then turn, mirror or move one without disturbing the rest. Block states follow along, so stairs and repeaters still face the right way.

<table>
<tr>
<td width="68%" align="center"><img src="docs/media/regions.png" alt="A quartz keep with two wings as named regions, before and after one wing is rotated in place"></td>
<td width="32%" align="center"><img src="docs/media/transforms.png" alt="A four-fold mandala made by mirroring one petal"></td>
</tr>
<tr>
<td align="center"><sub>Rotate one region in place</sub></td>
<td align="center"><sub>One petal, mirrored four ways</sub></td>
</tr>
</table>

Read more: [Regions and transforms](docs/features/regions-and-transforms.md)

### Diff, fingerprint and extend

<p align="center">
<img src="docs/media/diff-engine.png" width="900" alt="A cottage before an edit, after it, and the difference shown as a ghost">
<br><sub><b>Diff</b> shows what was added, removed, changed or swapped.</sub>
<br><br>
<img src="docs/media/fingerprint.png" width="900" alt="A build, a moved and rotated copy flagged as a duplicate, and a one-block edit flagged as unique">
<br><sub><b>Fingerprint</b> recognizes a copy after it has been moved and turned.</sub>
<br><br>
<img src="docs/media/autostack.png" width="900" alt="A two-unit wall extended to six units">
<br><sub><b>Auto-stack</b> finds the repeating unit and restamps it to any length.</sub>
</p>

```python
import json
from nucleation import Autostack, Diff, Fingerprint, Schematic

wall = Schematic.create("wall")
for x in (0, 4):                                                  # the same bay, twice
    wall.fill_cuboid(x, 0, 0, x + 3, 0, 0, "minecraft:stone_bricks")
    wall.fill_cuboid(x, 1, 0, x + 3, 2, 0, "minecraft:oak_planks")
    wall.fill_cuboid(x + 1, 1, 0, x + 2, 2, 0, "minecraft:glass")
    wall.fill_cuboid(x, 3, 0, x + 3, 3, 0, "minecraft:oak_slab")

json.loads(Autostack.detect_structures(wall))[0]["vectors"]       # [[4, 0, 0]]
longer = Autostack.resize_1d(wall, 4, 0, 0, 6)                    # 2 bays become 6

edited = wall.deep_clone()
edited.set_block(1, 1, 0, "minecraft:gold_block")
Diff.compute(wall, edited, "exact").distance()                    # 1

moved = wall.deep_clone()
moved.rotate_y(90)
Fingerprint.is_duplicate(wall, moved, "shape")                    # True: rotation ignored
```

Read more: [Analysis](docs/features/analysis.md)

### Normalize and migrate

Clean up imported files with a versioned plan you can preview first, then move them between Minecraft versions with a report of anything the target can't represent.

<p align="center">
<img src="docs/media/migration.png" width="820" alt="Blocks from many Minecraft versions, recolored green where they survive a downgrade to 1.12.2 and red where they are lost">
<br><sub>What survives a downgrade to 1.12.2, block by block. Green is kept, red is lost.</sub>
</p>

```python
import json
from nucleation import Schematic, TransformPlan, apply_transform, inspect_transform

build = Schematic.open("incoming.litematic")

plan = TransformPlan.registry_safe()
preview = inspect_transform(build, plan)                  # a dry run: changes nothing
if not preview.rejected and not preview.quarantined:
    apply_transform(build, plan)                          # every pass commits, or none do

report = json.loads(build.convert_to_data_version(1343, build.canonical_data_version()))
lost = [e["path"] for e in report if e["severity"] == "loss"]   # what 1.12.2 cannot hold
```

Java and Bedrock translation uses GeyserMC's mappings.

Read more: [Transformation policies](docs/features/transformation-policies.md) · [Versions and translation](docs/features/versions-and-translation.md) · [Provenance](docs/features/schematic-provenance.md)

## Simulate

### Step a build tick by tick

[`mc-tick`](crates/mc-tick/README.md) runs redstone, pistons, fluids, items and entities in the same phase order as the vanilla server. It is checked against captures from the real game.

<p align="center">
<img src="docs/media/mctick-sim.gif" width="760" alt="A 6x6 sliding piston door closing and reopening one game tick at a time, with a chart of blocks changed on each tick">
<br><sub>A 6×6 sliding door. The bars count blocks changed on each game tick.</sub>
</p>

<table>
<tr>
<td width="33%" align="center"><img src="docs/media/tick-sim/subtick-wave.gif" alt="Redstone updates sweeping a 13x13 dust field within a single game tick"></td>
<td width="33%" align="center"><img src="docs/media/tick-sim/water.gif" alt="Water spreading ring by ring from the middle of a stone basin"></td>
<td width="33%" align="center"><img src="docs/media/tick-sim/hitbox.gif" alt="Three minecarts landing on a villager, in a boat, and through an armor stand"></td>
</tr>
<tr>
<td align="center"><sub>Update order inside one tick</sub></td>
<td align="center"><sub>Fluid spread</sub></td>
<td align="center"><sub>Entity collisions</sub></td>
</tr>
</table>

Read more: [Tick simulation](docs/features/tick-simulation.md) · [Mechanics notes](docs/features/tick-simulation-mechanics.md)

### Treat circuits as functions

Bind levers and lamps to typed ports, then call the circuit with a number and read a number back.

<p align="center">
<img src="docs/media/typed-executor.png" width="820" alt="An 8-bit lamp bus driven to 42 and then to 178">
</p>

<table>
<tr>
<td width="62%" align="center"><img src="docs/media/simulation-byte.gif" alt="Eight lamps lighting in sequence to show the binary pattern 10110010"></td>
<td width="38%" align="center"><img src="docs/media/signal-heatmap.png" alt="Signal strength falling from 15 to 0 along a dust line, drawn as a colored staircase"></td>
</tr>
<tr>
<td align="center"><sub>Eight lines set one after another</sub></td>
<td align="center"><sub>Signal strength read from the circuit and plotted</sub></td>
</tr>
</table>

```python
import json
from nucleation import CircuitBuilder, ExecutionMode, IoType, Schematic

bus, levers, lamps = Schematic.create("bus"), [], []
for z in range(0, 16, 2):                                         # eight lever-dust-lamp lines
    bus.fill_cuboid(0, 0, z, 2, 0, z, "minecraft:gray_concrete")
    bus.set_block(0, 1, z, "minecraft:lever[facing=east,face=floor,powered=false]")
    bus.set_block(1, 1, z, "minecraft:redstone_wire[power=0,east=side,west=side]")
    bus.set_block(2, 1, z, "minecraft:redstone_lamp[lit=false]")
    levers += [0, 1, z]
    lamps += [2, 1, z]

cb = CircuitBuilder.create(bus)
cb.with_input_auto("a", IoType.unsigned_int(8), levers)
cb.with_output_auto("y", IoType.unsigned_int(8), lamps)
result = json.loads(cb.build().execute('{"a": 178}', ExecutionMode.until_stable(2, 100)))
result["outputs"]["y"]["value"]                                   # 178, read off the lamps
```

Read more: [Redstone circuits](docs/features/redstone-simulation.md)

### Vanilla parity and self-testing datasets

Two datasets in this repository test themselves. Every build carries its inputs and expected results in written books, so there is no separate test file to lose.

**[The oracle world](worlds/mc-tick-oracle/README.md)** is a playable Minecraft save with **471 plots in 15 categories**. The same books drive real **Minecraft 26.2** and `mc-tick`, and every tick is compared.

<p align="center">
<a href="worlds/mc-tick-oracle/README.md"><img src="docs/media/oracle-world-map.png" width="900" alt="Isometric view of the oracle world: 15 labelled rows of small redstone builds on coloured floor tiles, one row per category"></a>
<br><sub>All 471 plots, one row per category. The flagship cruiser's plot is too deep for its row, so it has its own at the bottom left.</sub>
</p>

| Engine | Plots it can run | Exact on every tick |
|---|---:|---:|
| `interpreted`, the full simulator | 471 | **469** (99.6%) |
| `compiled` | 153 | **153** (100%) |
| `jit`, dust strength not compared | 71 | **70** |

Neither of the two plots left is a known engine error: in one a chicken lays its egg before recording starts, and in the other the test setup removes the floor around the water. The JIT's one miss is the cruiser, which it leaves at the far dock. These figures were measured after the latest engine fixes; the [oracle report](worlds/mc-tick-oracle/ORACLE_REPORT.md) and the plot-by-plot [PARITY.md](worlds/mc-tick-oracle/PARITY.md) were written before them and still say 463.

<p align="center">
<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/media/oracle/hero-cactus-minecart-test.png">
  <img src="docs/media/oracle/hero-cactus-minecart-test.gif" width="900" alt="A minecart rolling down rails, breaking on a cactus, and dropping into a hopper driving a comparator, repeater, and redstone lamp beside its Insign book">
</picture>
<br><sub>One plot beside its book: a cart breaks on a cactus and drops into a hopper, which lights the lamp.</sub>
</p>

<table>
<tr>
<td width="50%" align="center"><img src="docs/media/tnt-obsidian-shield.gif" alt="TNT beside a glass block disappears when lit; at tick 83 the blast removes the glass and leaves the obsidian, stone and lamp in place"></td>
<td width="50%" align="center"><img src="docs/media/breeze-deflect-arrow.gif" alt="An arrow flies at a Breeze in a glass pen, bounces back the way it came, and sticks in the wall below a target block"></td>
</tr>
<tr>
<td align="center"><sub>TNT: an 80-tick fuse, then a blast that obsidian stops. Cutaway view; lit TNT isn't drawn yet.</sub></td>
<td align="center"><sub>A Breeze deflects an arrow. It falls short of the target, as it does in Minecraft.</sub></td>
</tr>
</table>

**[The benchmark circuits](benchmarks/schematics/README.md)** are **121 original, MIT-licensed schematics** with 165 tests and 12,257 checked steps. They range from a full adder to a 32-bit Kogge-Stone adder, a FIFO, RAM and a 4-bit computer. Each declares typed ports, so you can test it, measure it or call it like a function.

```bash
nucleation test worlds/mc-tick-oracle                                 # check every plot's book
nucleation test worlds/mc-tick-oracle --filter breeze --render out/   # film the plots that match
nucleation port --format schem --out tests/ worlds/mc-tick-oracle     # one .schem per plot
cargo oracle-run                                                      # compare each tick with Minecraft 26.2
cargo schem-bench test benchmarks/schematics                          # run the benchmark circuits
```

The first command passes all 471. It checks only what each book asserts, which is less than the tick-by-tick comparison in the table.

<p align="center">
<img src="docs/media/oracle/cli-schematic-tests.gif" width="840" alt="nucleation test running a folder of self-testing schematics showing pass and fail diagnostics">
<br><sub><code>nucleation test</code> takes schematics, <code>.snbt</code> pairs and whole oracle worlds. <a href="docs/cli-scenes-and-video.md#film-a-test-run">Any run can be filmed</a>.</sub>
</p>

Read more: [Oracle world](worlds/mc-tick-oracle/README.md) · [Benchmark circuits](benchmarks/schematics/README.md) · [`mc-test` harness](crates/mc-test/README.md)

### Design flying machines

Write a slimestone machine as a few lines of text, see what every piston would move, then fly it. When it jams, the report names the tick, the piston and the block in the way.

<p align="center">
<img src="docs/media/slimestone-engine.gif" width="860" alt="An eight-block flying machine of slime, observers and sticky pistons crossing a stone runway one block at a time">
<br><sub>The eight-block engine drawn below. It flies either way, at 2 blocks a second.</sub>
</p>

```text
<O >S S  S       <O >O  observers, pointing at what they watch
S  S  <S >O      <S >S  sticky pistons, pointing where they push
                 S      slime
```

- **For agents**, the MCP server has nine `nuc.slime.*` tools, a [`slimestone` skill](services/mcp/skills/slimestone/SKILL.md) with recipes, and a [flying-machine panel](services/mcp/examples/panels/flying-machine.js) for the Studio.
- **For Rust**, [`mc-lab`](crates/mc-lab/README.md) has the same ideas as a library: a text format, an adhesion graph, push previews, flight analysis and seven tested modules.

```js
const e = nuc.slime.place_module({module: "two_way_engine", facing: "east", sticky: "slime"});
return nuc.slime.test_flight({trigger: e.trigger});   // flying east: 1 block every 10 gt, 2 blocks/s
```

### Performance

Measured on an Apple M2 Max. A normal Minecraft world runs at 10 redstone ticks per second.

**Full simulation**, every tick and every update, with [local wiring plans](crates/mc-tick-jit/README.md#full-tick-simulation-with-local-wiring-plans) on:

| Circuit | Redstone ticks per second | Compared with a normal world |
|---|---:|---:|
| 4-bit counter | 45,869 | 4,587× |
| 4×4 multiplier | 16,146 | 1,615× |
| Bank of 32 sticky pistons | 9,735 | 974× |
| CPU running a sieve program | 1,728 | 173× |
| 32-bit Kogge-Stone adder | 1,625 | 163× |

**Settled outputs only.** [`mc-tick-jit`](crates/mc-tick-jit/README.md) compiles eligible circuits to machine code with Cranelift and skips the ticks in between. Results for a 264,794-block neural network that reads handwritten digits:

| Method | Time per image |
|---|---:|
| Tick by tick in `mc-tick` | 221.8 ms |
| Compiled graph, interpreted | 60.5 µs |
| Native code, one input | 15.4 µs |
| Native SIMD, batches of 32 | 1.25 µs |

Method, raw data and limits: [live simulation](crates/mc-tick-jit/benchmarks/live.md) · [native readout](crates/mc-tick-jit/README.md#measurements)

## Route

### Auto-Bus

Choose two ends and a width, and the router builds the redstone between them. It avoids obstacles, inserts repeaters, matches the delay of every lane and checks for crosstalk.

<p align="center">
<img src="docs/media/autobus-route.gif" width="760" alt="An 8-bit color-coded redstone bus placed lane by lane around an obstacle, then carrying a signal to eight lamps">
<br><sub>Eight bits routed past a tower through two optional waypoints. All eight lamps light on the same tick.</sub>
</p>

Read more: [Auto-Bus in game](minecraft/README.md#auto-bus-router) · [Routing crate](crates/nucleation-routing/README.md)

### Redstone EDA

**Verilog in, simulation-verified `.schem` out.** The toolchain in [`research/redstone-eda/`](research/redstone-eda/README.md) covers combinational and clocked logic, a verified cell library, place and route, and a [browser compositor](apps/eda-studio/README.md).

<p align="center">
<a href="research/redstone-eda/README.md"><img src="research/redstone-eda/docs/img/kogge_stone_32bit.png" width="900" alt="A 32-bit Kogge-Stone adder in redstone, 154,152 blocks, produced by the HDL compiler"></a>
<br><sub>A 32-bit Kogge-Stone adder in 154,152 blocks, produced by the compiler.</sub>
</p>

It ships 18 finished circuits, 221,785 blocks in total, covered by 2,660 checks. Each one is proven in `mc-tick` before it is saved, and saved settled, so what you paste is what was proven.

## Render and animate

Render on a headless machine to PNG, GIF or video, or export GLB and USDZ for browsers, game engines and AR. Films of running machines now render up to **7.8× faster**: a 135-frame GIF of the cruiser went from 3,678 ms to 474 ms, because equal blocks share one mesh and GIF frames are compressed on every core.

<table>
<tr>
<td width="33%" align="center"><img src="docs/media/build-timelapse.gif" alt="A Mandelbrot set assembling itself in blocks"></td>
<td width="33%" align="center"><img src="docs/media/readme/animation/workshop.gif" alt="A small workshop assembling, with each piece dropping or spinning into place"></td>
<td width="33%" align="center"><img src="docs/media/readme/meshing-and-rendering/render-lab-turntable.gif" alt="A glass-walled prismarine room on a turntable"></td>
</tr>
<tr>
<td align="center"><sub>Build timelapse</sub></td>
<td align="center"><sub>Per-piece effects and camera moves</sub></td>
<td align="center"><sub>Opaque, cutout and transparent layers</sub></td>
</tr>
</table>

```python
from pathlib import Path
from nucleation import AnimationEffect, BuildAnimation, RenderConfig

scene = BuildAnimation.create("workshop")
scene.begin_group()                                       # the floor lands as one piece
for x in range(-3, 3):
    for z in range(-2, 3):
        scene.set_block(x, 0, z, "minecraft:oak_planks")
scene.end_group()
scene.with_effect(AnimationEffect.spin_in(600, 1)).set_block(
    -2, 1, -1, "minecraft:furnace[facing=south]")
scene.set_block(1, 1, -1, "minecraft:chest[facing=south]")
scene.animate_camera(AnimationEffect.turntable(3_000), 0)

camera = RenderConfig.create(420, 420)
camera.set_isometric()
camera.set_sphere_fit(True)
scene.render_gif(Path("pack.zip").read_bytes(), camera, "workshop.gif", 18, 1_000)
```

Read more: [Meshing and rendering](docs/features/meshing-and-rendering.md) · [Animating a build](docs/features/animation.md) · [CLI scenes and video](docs/cli-scenes-and-video.md)

## Languages and agents

### Seven languages, one API

<table>
<tr>
<td width="34%" align="center"><img src="docs/media/readme/bindings-and-languages/binding-stack.gif" alt="A four-layer stack assembling, the shared example built by every language"></td>
<td width="66%">

| Language | Get it |
|---|---|
| Rust | `cargo add nucleation` |
| Python | `pip install nucleation` |
| JavaScript, TypeScript | `npm install nucleation` |
| Kotlin and the JVM | JAR on [Releases](https://github.com/Schem-at/Nucleation/releases) |
| PHP, C, C++ | archives on [Releases](https://github.com/Schem-at/Nucleation/releases) |

</td>
</tr>
</table>

The Rust core defines the API once and the other six bindings are generated from it. Release CI fails if they drift. Scripts can also run inside Nucleation through [embedded Lua and JavaScript](docs/features/scripting.md).

Read more: [Bindings and languages](docs/features/bindings-and-languages.md) · [Python](bindings/python/README.md) · [JavaScript](bindings/npm/README.md)

### MCP server and Studio

Agents build, route and simulate in shared workspaces while you watch the same scene in the browser. They can also publish control panels, so a build comes with its own sliders and buttons. Skills teach them the harder jobs, from [redstone HDL](services/mcp/skills/redstone-hdl/SKILL.md) to [flying machines](services/mcp/skills/slimestone/SKILL.md).

<table>
<tr>
<td width="50%" align="center"><img src="docs/media/studio-scene.png" alt="The Studio showing a ringed planet beside sliders for its radius, rings and tilt"></td>
<td width="50%" align="center"><img src="docs/media/studio-bus.png" alt="The Studio driving a 32-bit redstone bus, with byte switches and a readback of the arrival tick"></td>
</tr>
<tr>
<td align="center"><sub><a href="services/mcp/examples/panels/orbit.js"><code>orbit.js</code></a>: a scene rebuilt from its controls</sub></td>
<td align="center"><sub><a href="services/mcp/examples/hdl/byte-stack.js"><code>byte-stack.js</code></a>: a 32-bit word, driven and read back</sub></td>
</tr>
</table>

```bash
./deploy/install/install.sh --start          # Windows: .\deploy\install\install.ps1 -Start
claude mcp add --transport http nucleation http://127.0.0.1:2565/mcp
```

Read more: [MCP server](services/mcp/README.md) · [Custom control panels](services/mcp/examples/panels/README.md)

## Inside Minecraft

[`nucleation-tick`](minecraft/README.md) runs selected regions of a live Fabric or Paper/Spigot server on `mc-tick`. Slow one machine down to watch it work, or run it thousands of times faster, while the rest of the server stays at 20 TPS. Heavy regions can move to another machine with [`nucleation-worker`](services/worker/README.md).

```text
/nuc bind my_door 0 64 0 32 96 32   # or select with WorldEdit and run /nuc bind my_door
/nuc tps 2                          # slow this region down; the server stays at 20 TPS
/nuc hud cockpit                    # live telemetry
```

### New and still evolving

These in-game and browser tools are recent. Expect their controls and layout to keep changing between releases.

<table>
<tr>
<td width="50%" align="center"><a href="minecraft/README.md#omni-wand"><img src="docs/media/omni-wand-dock.png" alt="The five Omni-Wand modes with their models, controls and toolbar"></a></td>
<td width="50%" align="center"><a href="minecraft/README.md#web-workbench"><img src="docs/media/workbench-studio.png" alt="The web workbench with regions, telemetry, a tick scrubber and an oscilloscope, showing demo data"></a></td>
</tr>
<tr>
<td align="center"><sub><b><a href="minecraft/README.md#omni-wand">Omni-Wand</a></b>: one tool, five modes, <kbd>F</kbd> to switch</sub></td>
<td align="center"><sub><b><a href="minecraft/README.md#web-workbench">Web workbench</a></b>: inspect and scrub regions in a browser</sub></td>
</tr>
</table>

Read more: [Minecraft guide](minecraft/README.md) · [Fabric server](minecraft/fabric-server/README.md) · [Fabric client](minecraft/fabric-client/README.md) · [Paper and Spigot](minecraft/spigot-plugin/README.md)

## Gallery

<p align="center">
<a href="docs/gallery.md"><img src="docs/media/gallery-montage.png" width="900" alt="A gyroid, a trefoil knot, a voxelized fox and a fractal tree"></a>
</p>

<table>
<tr>
<td width="25%" align="center"><img src="docs/media/gallery-dna.png" width="130" alt="A rainbow DNA double helix in blocks"></td>
<td width="25%" align="center"><img src="docs/media/gallery-supershape.png" alt="A seven-lobed supershape in rainbow blocks"></td>
<td width="25%" align="center"><img src="docs/media/gallery-wave.gif" alt="Two wave sources interfering across a block heightfield"></td>
<td width="25%" align="center"><img src="docs/media/voronoi-planet.png" alt="A planet divided into Voronoi cells"></td>
</tr>
</table>

Each is a few dozen lines. The **[gallery](docs/gallery.md)** has the code, and the Voronoi planet has [its own snippet](docs/readme-snippets/21-voronoi-planet-python.md).

## Quickstart

### Rust

```bash
cargo add nucleation
```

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

<details>
<summary><b>Python and JavaScript</b></summary>

```bash
pip install nucleation     # CPython 3.12+
npm install nucleation     # Node 18+ or a bundler
```

```python
from nucleation import Schematic

stack = Schematic.create("stack")
stack.fill_cuboid(-3, 0, -3, 3, 0, 3, "minecraft:polished_deepslate")
stack.set_block(0, 1, 0, "minecraft:emerald_block")
stack.save_to_file("stack.schem")
```

```js
import { writeFileSync } from "node:fs";
import { Schematic } from "nucleation";

const stack = Schematic.create("stack");
stack.fillCuboid(-3, 0, -3, 3, 0, 3, "minecraft:polished_deepslate");
stack.setBlock(0, 1, 0, "minecraft:emerald_block");
writeFileSync("stack.schem", Buffer.from(stack.toSchematicB64(), "base64"));
```

Kotlin/JVM, PHP, C and C++ ship as archives on [Releases](https://github.com/Schem-at/Nucleation/releases). See [bindings and languages](docs/features/bindings-and-languages.md).

</details>

### Command line

```bash
git clone https://github.com/Schem-at/Nucleation && cd Nucleation
cargo install --locked --path services/cli

nucleation init my-lamp && nucleation test my-lamp      # a small build with passing tests, to edit
nucleation test my-lamp --render films/                 # the same tests, as GIFs

DOOR=crates/mc-tick/tests/corpus/litematics/6x6_sliding_door.litematic

nucleation info $DOOR                                   # size, palette, metadata
nucleation convert $DOOR -o door.schem                  # change format
nucleation sdf --expr 'smin(torus(p, 9, 3), sphere(p, 6), 3)' \
  --block minecraft:prismarine -o ring.schem            # formula to blocks
nucleation render ring.schem -o ring.png                # headless render
nucleation render $DOOR -o door.gif \
  --ticks 48 --use 4:9,3,0 --use 27:9,3,0               # flip the lever, film it
```

Tab completion covers every command and option:

```bash
eval "$(nucleation completions bash)"       # add to ~/.bashrc
source <(nucleation completions zsh)        # add to ~/.zshrc, after compinit
nucleation completions fish > ~/.config/fish/completions/nucleation.fish
```

Rendering uses the textures of your newest installed Minecraft; pass `--pack` or set `NUCLEATION_PACK` to choose a resource pack. [Scenes and video](docs/cli-scenes-and-video.md) covers cameras, overlays and formats.

### Minecraft server

1. Get the JAR for your server from [Releases](https://github.com/Schem-at/Nucleation/releases), or [build from source](minecraft/README.md#building-from-source) for the newest features:
   - **Fabric 26.3**: `nucleation-tick-<version>.jar` in `mods/`, with Fabric API
   - **Paper / Spigot 1.21+**: `nucleation-tick-spigot-<version>.jar` in `plugins/`
2. In game:

```text
/nuc bind my_door 0 64 0 32 96 32   # or select with WorldEdit and run /nuc bind my_door
/nuc tps 2                          # slow this region down; the server stays at 20 TPS
/nuc hud cockpit                    # live telemetry
/nuc wand                           # the Omni-Wand
```

The [Minecraft guide](minecraft/README.md) has the full command reference. Heavy regions can run on another machine with [`nucleation-worker`](services/worker/README.md).

### MCP server and Studio

```bash
git clone https://github.com/Schem-at/Nucleation && cd Nucleation
./deploy/install/install.sh --start          # Windows: .\deploy\install\install.ps1 -Start
claude mcp add --transport http nucleation http://127.0.0.1:2565/mcp
```

Then open `http://127.0.0.1:2565/?view=overview` to watch workspaces live. [Other clients and options](services/mcp/README.md#client-setup-one-liners).

## Architecture

```mermaid
flowchart TB
  mods["Fabric and Paper/Spigot mods"]
  tools["nucleation CLI, MCP server and Studio"]
  sdk["Python, JS, Kotlin, PHP, C, C++"]
  worker["nucleation-worker (optional)"]
  jni["mc-tick-jni"]
  core["nucleation: formats, SDF, voxelizer, palettes, rendering"]
  jit["mc-tick-jit (Cranelift)"]
  tick["mc-tick"]
  route["nucleation-routing + pnr-core"]
  mods -. "TCP" .-> worker
  mods --> jni
  worker --> jni
  tools --> core
  sdk --> core
  jni --> jit
  jni --> core
  jit --> tick
  core --> tick
  core --> route
```

## Guides

| Topic | Guides |
|---|---|
| **Schematics** | [Basics](docs/features/basics.md) · [Formats and I/O](docs/features/formats-and-io.md) · [Regions and transforms](docs/features/regions-and-transforms.md) · [Block entities and NBT](docs/features/block-entities-nbt.md) · [Versions and translation](docs/features/versions-and-translation.md) · [Provenance](docs/features/schematic-provenance.md) · [Normalization and content policies](docs/features/transformation-policies.md) |
| **Building** | [SDF and fields](docs/features/sdf-and-fields.md) · [Shapes and brushes](docs/features/shapes-and-brushes.md) · [Palettes and color](docs/features/palettes-and-color.md) · [Voxelizing models](docs/features/voxelize.md) · [Composition](docs/features/composition.md) · [Geodata](docs/features/geo.md) |
| **Simulation** | [Tick simulation](docs/features/tick-simulation.md) · [Mechanics notes](docs/features/tick-simulation-mechanics.md) · [Redstone circuits](docs/features/redstone-simulation.md) |
| **Rendering** | [Meshing and rendering](docs/features/meshing-and-rendering.md) · [CLI scenes and video](docs/cli-scenes-and-video.md) · [Animating a build](docs/features/animation.md) |
| **Worlds and data** | [Streaming and worlds](docs/features/streaming-and-worlds.md) · [World segmentation](docs/features/world-segmentation.md) · [Analysis: diff, fingerprint, auto-stack](docs/features/analysis.md) · [Block database](docs/features/block-database.md) · [Storage backends](docs/features/storage.md) |
| **Languages** | [Bindings](docs/features/bindings-and-languages.md) · [Lua and JS scripting](docs/features/scripting.md) · [Documentation index](docs/README.md) |

## Repository Layout

| Directory | Contents |
|---|---|
| [`crates/`](crates/) | Publishable & embeddable Rust libraries: `nucleation` (core schematic engine), `blockpedia-core`, `mc-tick` (`#![forbid(unsafe_code)]` vanilla-accurate tick simulator), `mc-tick-jit` (Cranelift native JIT), `mc-tick-trace`, `mc-test`, [`mc-lab`](crates/mc-lab/README.md) (fuzzer, genetic optimizer & slimestone toolkit), `mc-tick-jni`, `pnr-core`, `nucleation-routing`, `nucleation-hdl` |
| [`services/`](services/) | Standalone Rust binaries & daemons: [`cli`](services/cli/) (`nucleation` CLI/TUI), [`mcp`](services/mcp/README.md) (MCP 2026 server + Studio UI), and [`worker`](services/worker/README.md) (`nucleation-worker` remote TCP compute daemon with `/healthz`, `/readyz`, `/metrics`) |
| [`minecraft/`](minecraft/README.md) | Unified Gradle multi-project: [`common`](minecraft/common/) (shared pure-Java `RegionBackend`, pipelined `RemoteWorkerBackend`, 2× HiDPI `HudSpriteAssets`), [`fabric-server`](minecraft/fabric-server/README.md) (`nucleation-tick`), [`fabric-client`](minecraft/fabric-client/README.md) (`nucleation-client` G4mespeed per-region clock companion), [`spigot-plugin`](minecraft/spigot-plugin/README.md), and [`gametest`](minecraft/gametest/README.md) |
| [`bindings/`](bindings/) | Diplomat-generated FFI & language SDKs (`c`, `cpp`, `js`, `npm`, `kotlin`, `php`, `python`) |
| [`apps/`](apps/) | Web & WebAssembly applications (`eda-studio`, `door-cert`, `flying-ga`, `schematic-atlas`, `sim-lab-wasm`, `web`) |
| [`deploy/`](deploy/) | Containers ([`docker/`](deploy/docker/)), Kubernetes manifests ([`k8s/nucleation-worker.yaml`](deploy/k8s/nucleation-worker.yaml)), systemd unit ([`systemd/`](deploy/systemd/)), and installers ([`install/`](deploy/install/)) |
| [`research/`](research/) | Prototypes, EDA corpus, reference circuits, and design notes (`redstone-eda`, `riscv-teapot`, `slimestone-cruiser`, `circuit-adapters`, `computational-schematics`, `samples`, `notes`) |
| [`docs/`](docs/) & [`tools/`](tools/) | Material for MkDocs documentation site (`docs/overrides/`) and developer/benchmark tooling (`tools/tick/`, `tools/docs/`, `tools/mc-data/`). [`docs/scripts/`](docs/scripts/README.md) renders GIFs and videos for the docs |

## Development

**Start here: [`docs/DEV.md`](docs/DEV.md) — the iteration recipe.** The crate
builds under many feature combinations, and each one recompiles all 159
dependencies into its own artifacts; picking features ad hoc is what turned
edit-check loops into hour-long ones. `docs/DEV.md` has the canonical feature
set, the tier table, and the disk-hygiene rules.

```bash
brew install sccache                # optional: used automatically when on PATH
tools/dev.sh fast [crate]           # the loop — seconds
tools/dev.sh pre-land               # tests + wasm32 + studio + smoke — minutes
tools/dev.sh full                   # the merge gate — exhaustive, all features
tools/doctor.sh                     # "why is my loop slow?" / disk hygiene

cargo test                          # core suite (default-members = crates/nucleation)
./tools/gen-bindings.sh             # regenerate bindings (diplomat-tool fork)
./crates/nucleation/examples/bridge_smoke/js/run.sh   # end-to-end smoke per language
```

`.github/workflows/dev-tiers.yml` runs those same tiers on push and PR with
sccache and target caching. The release/manual CI matrix regenerates bindings
and fails on drift, exercises every built wheel and the assembled JAR, and
smoke-tests all seven language bindings.

The documentation site is built with Material for MkDocs. Preview it with:

```bash
python -m venv .venv
.venv/bin/pip install -r requirements-docs.txt
.venv/bin/mkdocs serve
```

See the [release notes](RELEASE_NOTES.md) for what changed in each version.

## License

MIT. See [LICENSE](LICENSE).
