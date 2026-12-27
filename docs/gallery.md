# The Nucleation Gallery

Ten builds that show what composes, then six [working machines](#working-machines).
The static recipes live in
[`tools/readme-media/generate.py`](https://github.com/Schem-at/Nucleation/blob/master/tools/readme-media/generate.py); the
animated trefoil has its own public-Python generator. Everything is rendered by
Nucleation itself and small enough to read in a sitting. Back to the
[documentation home](index.md).

Snippets below assume `from nucleation import *`, an empty schematic `s`, and a
little `hsv(t)` helper that returns an `(r, g, b)` for a hue in `[0, 1)`.

## Rainbow DNA

Two phase-shifted strands sweeping up an axis, with base-pair rungs between them,
each bead colored by its turn around the helix.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/gallery-dna.png" width="320" alt="A rainbow DNA double helix built from blocks, with white base-pair rungs">
</div>

```python
pal, fill = Palette.concrete(), BuildingTool.fill
for i in range(260):
    t, y = i / 24, round(i * 0.42)
    bead = pal.closest_block(*hsv(i / 260))          # rainbow up the axis
    for phase in (0.0, math.pi):                     # two strands, half a turn apart
        x, z = round(11 * math.cos(t + phase)), round(11 * math.sin(t + phase))
        fill(s, Shape.sphere(x, y, z, 2), Brush.solid(bead))
    if i % 11 == 0:                                  # a base-pair rung across the axis
        ax, az = round(11 * math.cos(t)), round(11 * math.sin(t))
        fill(s, Shape.cylinder_between(ax, y, az, -ax, y, -az, 1),
             Brush.solid("minecraft:white_concrete"))
```

## Trefoil knot

A sampled closed curve thickened into a voxel tube, coloured and partitioned by
arc length in one Rust-side construction operation. A staggered repeating effect
then travels across the loop boundary while the camera completes exactly one
turn per six-second period.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/gallery/trefoil.gif" width="460" alt="An animated trefoil knot assembling and dissolving as a rainbow wave travels around it">
</div>

```python
points = [component
          for i in range(520)
          for component in trefoil(i / 520)]
curve = Curve3D.from_points(points, closed=True)
shape = Shape.tube_along(curve, radius=2.85)

stops = [i / 12 for i in range(13)]
colors = [component for t in stops for component in hsv(1 - t)]
brush = Brush.curve_gradient(stops, colors, InterpolationSpace.Oklab)
brush.set_palette(full_block_palette())

animation = BuildAnimation.create("trefoil")
animation.fill_along_parameter(shape, brush, group_count=90)
animation.set_default_effect(looping_wave(duration_ms=6_000))
animation.set_stagger_total_ms(2_400)
animation.set_stagger_offset_ms(-6_000)  # wave crosses the capture boundary
animation.set_loop_period_ms(6_000)      # samples [0, period), no duplicate frame
camera = AnimationEffect.turntable(6_000)
camera.set_repeat_forever()
animation.animate_camera(camera, 0)
```

[Complete Python generator](https://github.com/Schem-at/Nucleation/blob/master/crates/nucleation/examples/gallery/trefoil/generate.py) ·
[Download the generated schematic](downloads/gallery/trefoil.schem)

## Menger sponge

The classic recursive fractal, four levels deep. Every cell is kept or carved by
the same `mod 3` test, and the whole 81³ volume is one triple loop.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/gallery-menger.png" width="520" alt="A level-4 Menger sponge fractal in blue and white blocks">
</div>

```python
def in_menger(x, y, z, level):
    for _ in range(level):
        if [x % 3, y % 3, z % 3].count(1) >= 2:      # carve the mod-3 centers
            return False
        x, y, z = x // 3, y // 3, z // 3
    return True

pal = flat_art_palette().dithered()              # a rich palette, dithered for smooth ramps
for x in range(81):
    for y in range(81):
        for z in range(81):
            if in_menger(x, y, z, 4):
                s.set_block(x, y, z, pal.closest_block_dithered(*teal_to_ice(y / 81), x, y, z))
```

## Fractal tree

A recursive grower: each branch is a tapering `cylinder_between`, splitting into
three tilted children until the tips bloom into autumn foliage banded by height.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/gallery-tree.png" width="440" alt="A voxel fractal tree with a full autumn canopy fading from green to red">
</div>

```python
def grow(p, d, length, radius, depth, twist):
    q = p + d * length
    fill(s, Shape.cylinder_between(*p, *q, max(1, radius)), Brush.solid("minecraft:spruce_log"))
    if depth == 0:
        fill(s, Shape.sphere(*q, 4), Brush.solid(autumn(q.y)))      # foliage at the tip
        return
    for k in range(3):                                             # three tilted children
        child = rotate(rotate(d, perp(d), radians(34)), d, twist + k * tau / 3)
        grow(q, child, length * 0.74, radius * 0.68, depth - 1, twist + 0.7)

grow(origin, up, length=15, radius=3, depth=7, twist=0.4)
```

## Gyroid

The gyroid is a triply-periodic minimal surface: the set where
`sin·cos + sin·cos + sin·cos` crosses zero. Keep the voxels near that zero and
you get its endless interlocking labyrinth, here tinted iridescent along the
cube's diagonal.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/gallery-gyroid.png" width="520" alt="A gyroid minimal surface in blocks, an interlocking labyrinth tinted rainbow along its diagonal">
</div>

```python
n, k = 64, 2 * math.pi / 16                 # a 16-block period
for x in range(n):
    for y in range(n):
        for z in range(n):
            f = (math.sin(x*k) * math.cos(y*k) + math.sin(y*k) * math.cos(z*k)
                 + math.sin(z*k) * math.cos(x*k))
            if abs(f) < 0.55:               # thicken the zero-surface into a shell
                s.set_block(x, y, z, pal.closest_block(*hsv((x + y + z) / (2 * n))))
```

## Mandelbulb

The power-8 Mandelbulb is authored once as bounded, portable field bytecode:
each point iterates in spherical coordinates, with finite-origin guards and a
12-iteration maximum. The resulting distance estimate is an ordinary `Sdf`, so the
same serialized program runs in Python, Java/Kotlin, JavaScript, C++, or PHP.
Tinted like an ember.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/gallery-mandelbulb.png" width="520" alt="A Mandelbulb 3D fractal in blocks with an ember-red to gold gradient">
</div>

```python
from field_program_mandelbulb import mandelbulb

bulb = mandelbulb().scale(48.0)
# `bulb` remains composable and serializable; this fill crosses no Python
# callback boundary for each voxel.
BuildingTool.fill(s, bulb.to_shape(), ember_brush)
```

## Voxelized fox

Any GLB or OBJ becomes a `Shape`, and `schematic_from_glb_textured` projects its
texture onto the blocks. Here the Khronos low-poly Fox turns into a chunky
character, orange fur, white tail-tip, and dark legs all carried by the texture.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/gallery-fox.png" width="520" alt="The Khronos low-poly Fox model voxelized, its texture giving it orange fur, a white-tipped tail, and dark legs">
</div>

```python
glb = open("Fox.glb", "rb").read()
fox = Voxelizer.schematic_from_glb_textured(glb, 84.0, 0.7, Palette.solid(), "fox")
```

## Supershape

The superformula draws a closed profile with any number of lobes; a spherical
product of two profiles sweeps it into a 3D solid. This one is seven-lobed and
colored by longitude.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/gallery-supershape.png" width="520" alt="A seven-lobed 3D supershape in rainbow blocks, like a mathematical starburst">
</div>

```python
def superformula(a, m, n1, n2, n3):
    return (abs(math.cos(m*a/4))**n2 + abs(math.sin(m*a/4))**n3) ** (-1/n1)

for theta in linspace(-pi, pi, 200):
    r1 = superformula(theta, 7, 0.2, 1.7, 1.7)
    for phi in linspace(-pi/2, pi/2, 100):
        r2 = superformula(phi, 7, 0.2, 1.7, 1.7)          # spherical product
        x = 26 * r1 * math.cos(theta) * r2 * math.cos(phi)
        y = 26 * r2 * math.sin(phi)
        z = 26 * r1 * math.sin(theta) * r2 * math.cos(phi)
        fill(s, Shape.sphere(round(x), round(y), round(z), 1),
             Brush.solid(pal.closest_block(*hsv((theta + pi) / (2 * pi)))))
```

## Wave interference

Two circular sources rippling across a heightfield, animated. Each column rises
to the summed wave and takes the color of its crest, so the interference pattern
reads straight off the surface.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/gallery-wave.gif" width="560" alt="Two interfering circular wave sources rippling across a blocky heightfield, animated">
</div>

```python
for frame in range(40):
    ph = frame / 40 * tau
    for gx in range(88):
        for gz in range(88):
            h = (math.sin(dist(gx, gz, src_a) * 0.5 - 2 * ph)
                 + math.sin(dist(gx, gz, src_b) * 0.5 - 2 * ph))
            s.fill_cuboid(gx, 0, gz, gx, round(10 + h * 4), gz, blue_to_white(h))
    frames.append(render(s))       # fixed camera
```

## Type in blocks

Draw a word to an image, then extrude every letter pixel into a short prism and
sweep a rainbow across it. Any font, any word.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/gallery-logo.png" width="760" alt="The word NUCLEATION set in 3D extruded blocks with a rainbow gradient across the letters">
</div>

```python
img = drawtext("NUCLEATION", font="Impact")     # ffmpeg draws the text
w, h, px = image_pixels(img, 230)
for y in range(h):
    for x in range(w):
        if px[y][x] > 128:                       # a letter pixel
            for d in range(7):                   # extrude toward the camera
                s.set_block(x, h - 1 - y, d, pal.closest_block(*hsv(x / w)))
```

## Working machines

The builds above are sculpture. These are machines, though the last is still being
wired up. The Breeze and TNT films come from `nucleation test --render`, which replays a schematic's own test in the
[tick engine](features/tick-simulation.md). They use Minecraft's own textures,
through `--pack` and a client JAR.

### Breeze against arrow

The arrow bounces off a Breeze, flies back past where it was fired, and drops short
of the target. Minecraft 26.2 misses by the same amount.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/breeze-deflect-arrow.gif" width="640" alt="An arrow flies at a Breeze in a glass pen, bounces back the way it came, and sticks in the wall below a target block">
</div>

```sh
nucleation test worlds/mc-tick-oracle --filter breeze_deflect_arrow_aim --render out/ \
  --yaw 15 --pitch 27 --speed 0.5
```

### TNT against obsidian

A lever lights the TNT at tick 4. At tick 83 the blast destroys the glass beside it,
and the obsidian protects the stone and lamp. The bay's roof and front wall are
barrier blocks here so you can see in; the original below is sealed. The renderer
doesn't draw lit TNT yet, so the block vanishes while its fuse burns.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/tnt-obsidian-shield.gif" width="640" alt="TNT beside a glass block disappears when lit; at tick 83 the blast removes the glass and leaves the obsidian, stone and lamp in place">
</div>

```sh
nucleation test worlds/mc-tick-oracle --filter tnt_fuse_and_obsidian_shield --render out/ \
  --pack client.jar
```

### 471 tests in one world

The [oracle world](https://github.com/Schem-at/Nucleation/blob/master/worlds/mc-tick-oracle/README.md)
is a Minecraft save where every build is a test. Each row is a category, except the one
at the bottom left, which is the flagship cruiser's. Each
build's chest holds a book saying what should happen. `mc-tick` matches Minecraft 26.2
on every tick of 469 of them.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/oracle-world-map.png" width="820" alt="Isometric view of the oracle world: 15 rows of small redstone builds on coloured floor tiles, one row per category">
</div>

Take any of them home as a schematic:

```sh
nucleation port --format schem --out tests/ worlds/mc-tick-oracle
```

### 32-bit adder

One of 121 MIT-licensed
[benchmark circuits](https://github.com/Schem-at/Nucleation/blob/master/benchmarks/schematics/README.md).
A Kogge-Stone adder works out all its carries in parallel. This one is 154,153
blocks, placed and routed by the
[redstone EDA toolchain](https://github.com/Schem-at/Nucleation/blob/master/research/redstone-eda/README.md),
and ships with its tests inside
[the schematic](https://github.com/Schem-at/Nucleation/blob/master/benchmarks/schematics/combinational/kogge_stone_adder32.schem).

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/kogge-stone-adder32.png" width="820" alt="A 32-bit Kogge-Stone adder in redstone: a wide, flat lattice of magenta wiring between rows of small logic cells">
</div>

### Flagship cruiser

Two lanes, three segments each, 72 blocks. Every segment is exactly the 12 blocks a
piston can push. Slime doesn't stick to honey, so the two alternate and no segment
drags its neighbour. It flies 48 blocks at 2 blocks a second, docks, waits two
seconds, and comes home with its minecart.

And it flies in the real game. The full-size ship made this round trip on a Minecraft
26.2 server, and `mc-tick` matched it on all 1,100 ticks: every block, every comparator
and the cart. [The report](https://github.com/Schem-at/Nucleation/blob/master/worlds/mc-tick-oracle/ORACLE_REPORT.md#the-flagship-cruiser-in-the-real-game)
has the timings.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/showcase/cruiser-overview.png" width="820" alt="The slime and honey cruiser in flight between its two docks, above a line of marker buoys">
<br>
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/showcase/cruiser-flight.gif" width="820" alt="The cruiser leaves its home dock, crosses to the far dock, turns round and returns">
</div>

The [schematic](https://github.com/Schem-at/Nucleation/blob/master/research/slimestone-cruiser/flagship_cruiser.schem) carries its own
test, and [its page](https://github.com/Schem-at/Nucleation/blob/master/research/slimestone-cruiser/README.md) explains the mechanism:

```sh
nucleation test research/slimestone-cruiser/flagship_cruiser.schem
```

To design your own with an agent, the MCP server has nine `nuc.slime.*` tools and a
[`slimestone` skill](https://github.com/Schem-at/Nucleation/blob/master/services/mcp/skills/slimestone/SKILL.md).
Its [shuttle recipe](https://github.com/Schem-at/Nucleation/blob/master/services/mcp/skills/slimestone/recipes/shuttle.js)
flies four lanes, slime and honey in turn, between two rows of docks and back.

### Three-floor elevator

Press the button on any floor and the car comes to it, with a minecart on its deck. The
car is 15 blocks: a honey half carrying the deck, and a slime half below it. Going up, the
lower half shoves the upper one, which then pulls the lower half after it. Going down is
the same with the halves swapped, so one machine travels both ways.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/showcase/elevator-overview.png" width="820" alt="The three-floor elevator twice: from the front, with its car passing the middle floor and a minecart on the deck, and from behind, showing the redstone of each floor">
</div>

Six seconds takes you up one floor, ten takes you up two. The
[schematic](https://github.com/Schem-at/Nucleation/blob/master/research/slimestone-cruiser/flagship_elevator.schem) makes
every trip between two floors in `mc-tick`; it hasn't been run in the game itself yet.
[How the stops and calls work](https://github.com/Schem-at/Nucleation/blob/master/research/slimestone-cruiser/README.md#the-elevator).

```sh
nucleation test research/slimestone-cruiser/flagship_elevator.schem
```

The tests inside the elevator and the cruiser were recorded before `mc-tick` learned to
straighten dust that was saved in the wrong shape. Until they are regenerated, both report
those dust shapes as differences. Every other block is as expected.

### Teapot-1

The layout of a RISC-V computer: 362,935 blocks in 128×128×47, 47.1% of the space filled.
The tall block at the back is 8 KiB of memory, one copper bulb per bit. The wall in front
is a 128×128 screen, one bulb per pixel, with a second buffer behind it.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/showcase/teapot-1-computer.png" width="620" alt="Teapot-1 in 3D: the Utah teapot in lit copper bulbs on a 128 by 128 screen, with the computer packed close behind it">
</div>

It can't run a program in redstone yet. The schematic is a floor plan with memory you can
really flash, and wiring it into a working computer is under way. Until then, programs run
in a Rust model of the [design](https://github.com/Schem-at/Nucleation/blob/master/research/riscv-teapot/SPEC.md). This copy has an
early teapot program in its memory, and the picture is a frame the model drew. What
`mc-tick` has tested is the parts: a memory cell, a 32×32 piece of the screen, a one-bit
ALU slice and the branch logic.

```sh
nucleation render research/riscv-teapot/synth/riscv_teapot_flashed_teapot.schem -o teapot-1.png \
  --width 3200 --height 3000 --yaw 33 --pitch 22 --tight
```

The name comes from its [firmware](https://github.com/Schem-at/Nucleation/blob/master/research/riscv-teapot/firmware/README.md). The
newest teapot program hides the lines behind the pot, at about 43,000 instructions a
frame. There are two more demos, a
[Game of Life](https://github.com/Schem-at/Nucleation/blob/master/research/riscv-teapot/firmware/programs/life.S) and a
[bouncing cube](https://github.com/Schem-at/Nucleation/blob/master/research/riscv-teapot/firmware/programs/bouncing_cube.S). These frames come from the
firmware's own emulator. The programs still use the graphics registers of the previous,
deeper layout, so they need porting before this one can run them.

<div align="center">
<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/showcase/utah-teapot-strip.png" width="820" alt="Eight frames of the Utah teapot turning, with the lines behind it hidden, on a 128 by 128 one-bit screen">
</div>

---

Every one of the first ten is a few dozen lines that lean on the same handful of
primitives: shapes, an SDF string, a brush, a palette, a voxelizer. Pick one,
change a number, and it's yours. Back to the [documentation home](index.md).
