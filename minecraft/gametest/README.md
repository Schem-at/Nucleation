# The vanilla oracle

Runs structure-based tests inside **real Minecraft**, headless, so the Rust tick
engine (`crates/mc-tick`) can be validated against the game rather than against a
reading of its source.

```sh
minecraft/gametest/run.sh                    # run every test
minecraft/gametest/run.sh --tests nucleation # filter
```

Output is a JUnit XML report at `tools/gametest/work/report.xml`.

## Why this is far simpler than expected

The plan assumed a Fabric mod with Mixins, Loom, and Yarn mappings. None of that
is needed, because of one discovery:

**Minecraft 26.2 ships its server jar unobfuscated.** Real names —
`ServerLevel.tick`, `runBlockEvents`, `ObjectLinkedOpenHashSet blockEvents`. That
is why Yarn has *zero* builds for 26.2 and why the version manifest no longer
carries `server_mappings` (1.21.4 and 1.20.4 still do).

So the whole oracle is `javac` plus the server jar's own bundled classpath. No
Gradle, no Loom, no Yarn, no Mixins, no mod loader.

**No EULA is required**, because we never boot a public server: Mojang's own
`GameTestServer` runs in-process for testing.

## How it works

1. `run.sh` downloads the 26.2 server jar (cached in `work/`), extracts the inner
   `server-26.2.jar` and its 39 bundled libraries, and builds a classpath.
2. Structures authored as **`.snbt`** in `pack/data/nucleation/structure/` are
   converted to the binary `.nbt` that datapacks require, using **the game's own
   `TagParser`/`NbtIo`** — so the conversion cannot disagree with the game.
3. `GameTestMainUtil.runGameTestServer` boots `GameTestServer`, loads the datapack,
   places each structure, and runs it.

`SharedConstants.tryDetectVersion()` must be called before
`runGameTestServer` — it calls `Bootstrap.bootStrap()` but not that, and without it
`DataFixers` dies at class-init with "Game version not set".

## Writing a test

A test is a **structure plus a JSON file**, and needs no Java at all.

`pack/data/nucleation/test_instance/<name>.json`:

```json
{
  "type": "minecraft:block_based",
  "environment": "nucleation:default",
  "structure": "nucleation:<name>",
  "max_ticks": 40,
  "setup_ticks": 0,
  "required": true
}
```

`pack/data/nucleation/structure/<name>.snbt` contains the contraption plus test
blocks. `minecraft:test_block` has four modes (`TestBlockMode`):

| mode | meaning |
|---|---|
| `start` | powered when the test begins — wire this into your circuit's input |
| `accept` | powering it passes the test |
| `fail` | powering it fails the test |
| `log` | powering it logs |

So a redstone test *is* a redstone circuit: `start` → your contraption → `accept`.
That is also why this doubles as a bug-report format — a user can build a failing
contraption in-game, export the structure, and hand over something that runs.

## Facts worth keeping

- `pack_format` for 26.2 is **107** (`version.json` → `pack_version.data_major`).
  A wrong value makes the pack load silently as nothing.
- `DataVersion` for 26.2 is **4903** (`version.json` → `world_version`).
- `--packs <dir>` expects a directory *containing* pack directories, not a pack
  itself. Point it at a pack and it copies nothing, the tests never register, and
  the run still reports success from vanilla's own `always_pass` — which is why
  `run.sh` asserts that the expected tests actually appeared in the report.
- Datapack structures must be binary `.nbt`; vanilla ships zero `.snbt` in its jar.
  SNBT loading exists but only via `DirectoryTemplateSource(loadAsText = true)`,
  which reads from world directories rather than datapacks.

## Guarding against a green run that tested nothing

The most dangerous failure here is a harness that reports success while running no
tests. It happened during development: with a malformed `--packs` layout the run
printed "All 1 required tests passed" — entirely from vanilla's `always_pass`.

Two defences:

1. `run.sh` fails if a test named in the pack is missing from the report.
2. Every test in this pack is verified against a **negative control** — the
   contraption is deliberately broken and the test confirmed to *fail*. A test that
   cannot fail is worthless. `torch_inverts` was validated this way: with the wire,
   pass; with the wire removed, "Didn't succeed or fail within 40 ticks".

## Saved door captures

`run_door_capture.py` uses a matching Java server for each reviewed save. Supply
the official `server.jar` and `server_mappings` (named `server.txt`) under
`$RUNTIME/<version>/`, e.g. `$RUNTIME/1.20.4/` for case `99`. Keep the archives,
runtime and reference frames outside the checkout. Use JDK 21.

```sh
python3 minecraft/gametest/run_door_capture.py --case 99 \
    --runtime "$RUNTIME" --jdk "$JAVA_HOME" --output /tmp/door-reference
```

The corpus defaults to `../door-corpus`. Set `DOOR_CORPUS` or pass `--corpus`
to select the parent of `Regular/`. Omit `--case` for
all five cases. Missing inputs print `SKIP`. Checksums and a fresh output path
are required. The harness runs a playerless, muted, headless server in a
temporary directory. It loads overworld chunks and entities at their saved
coordinates and restores the game rules, difficulty and clock. It does not
load the save's packs. The 24w33a case enables the save's experiments.

`capture.properties` gives the inclusive bounds, aperture and input tick
numbers. The game toggles the original lever or presses the button immediately
before each numbered tick. `frames.jsonl` includes frame zero after loading and
40 idle ticks. Compare `passable` for full block collision clearance and the
stationary blocks in the aperture for closure. Adjacent moving pistons can
obstruct an all-air aperture. A return to the same blocks alone says nothing
about inventory consumption, entity positions or velocities. The 209 variants
use egg dispensers and can spawn different numbers of chickens on successive
runs. See `--help` for the row format and `aabbs.json` for per-state collision
boxes, voxel coordinates and redstone conduction.

After building the Python bindings with `bridge-full`, run the cross-check
and the Rust aperture regression from the repository root.

```sh
python3 minecraft/gametest/verify_door.py /tmp/door-reference
cargo test --locked --features bridge,mc-tick --lib record_four_by_four
```

The Python check verifies aperture clearance, every block descriptor, all 14 body identities and
positions, and every cart velocity over both cycles. It compares finite
coordinates with an absolute tolerance of 1e-10 and checks NaNs explicitly.
The Rust test checks collision clearance, stationary closure and block reset
after each cycle. The Python verifier also checks the closing panel on
312b, 364b, 432, 493 and 608 and the expected refusals on unsupported
builds. The corpus tests skip when their external saves are absent. For full
glass cycle checks, set `NUCLEATION_LONG_DOOR_TESTS=1` and run
`cargo test --release --locked --no-default-features --features mc-tick --test glass_replay`
with `DOOR_CORPUS` pointing to the external corpus.

To measure simulation throughput with the installed Python binding, run
`python3 minecraft/gametest/verify_door.py --benchmark /tmp/door-reference`.
After verifying the 99 trace, the script restores a checkpoint taken after
40 idle ticks. It measures lever input and batched `run` calls, excluding
setup, restoration and frame inspection. Active time sums the close and
open times for each run, excluding the 154 ticks spent waiting between them.
Replay includes all 800 ticks. Each row uses the median of 101 measurements
after five warmups. TPS is simulated ticks divided by elapsed seconds.

`summary.json` reports the number of game ticks from each input to the first
frame reaching the requested state and to the first frame holding that state
through the end of the stroke. The first tick after the input counts as one.
`returned_to_initial` compares each cycle end with frame zero, including the
identity of entities when checking positions and velocities. Snapshots keep
all loaded entities. Reset comparisons include those whose positions are in
the measured area at each endpoint, so a cart leaving the area breaks a
reset and an unrelated build elsewhere does not. For the two-cycle
runs, `different_block_frames` counts mismatches at corresponding ticks.

### Two-cycle 209 replay

Run from the repository root with JDK 21, Python and Cargo. Use an empty
external output directory. The three full traces require about 600 MB.

```sh
python3 minecraft/gametest/run_door_capture.py --egg-seed 8 \
    --case 209-1.20.1 --case 209-1.20.2 --case 209-24w33a \
    --runtime "$RUNTIME" --jdk "$JAVA_HOME" --output /tmp/door-eggs
python3 minecraft/gametest/verify_egg_doors.py /tmp/door-eggs
```

The default capture leaves the server's random sources untouched. The
optional `--egg-seed` uses a test-only Java agent with JDK 21's internal ASM
package. It redirects the random draws for dispenser/dropper slots, projectile
spread, hatching, item launch and chicken timer resets to one seeded
`java.util.Random`. Escape impulses of trapped item entities use a separate
stream initialized with the same seed. The server still performs the original
selection, physics and redstone updates. The jars are never rewritten.
`draws.tsv` records the seed, number of transformed sites and each intercepted
draw by input tick, site, bound or spread, and result. This is a controlled
replay. Unseeded traces may have different hatch counts and item trajectories.

The 24w33a harness freezes game ticks while waiting for both chunks to load,
then unfreezes the world for the usual 40 idle ticks. Both experimental flags
are checked on the server. The simulator supports off-rail experimental
minecarts and isolated dust on DataVersion 4058. Other versions with these
flags, experimental rail layouts and connected experimental dust refuse.

The verifier streams the save to the Rust `door_trace` example through stdin.
It checks every block, aperture collision, occupied block and minecart
inventory slot, comparator output, entity identity and position, plus cart
and dropped-item velocities. Body velocities for riders and chicks are
outside this comparison. The absolute tolerance is 1e-10, with explicit
NaN matching. Seated chicken AI can shift a newly laid egg horizontally by
up to 0.0049 blocks before reseating. Only eggs created on a logged lay tick
have this allowance. Height, velocity, lifetime and pickup still have their
original checks. The verifier prints the maximum observed shift and affected
frame count. Each cycle closes at tick 47, clears briefly after 3,737 opening
ticks and stays clear from opening tick 3,745.

For the other saves use the numeric prefix in `--case` (for example `312`
for 312b). Select `888-long` to press the 11×11 door's button a second time.
These runs can take several minutes per world. By default the second input
follows 5,000 closed-cycle ticks. The run ends after 2,000 consecutive clear
ticks or the requested opening budget.

```sh
python3 minecraft/gametest/run_door_capture.py --case 608 --opening-budget 300000 \
    --runtime "$RUNTIME" --jdk "$JAVA_HOME" --output /tmp/door-reference
```

Long runs query collision every tick. To keep traces small their
`frames.jsonl` stores changes in panel coverage and clearance. Quartz and
white stained glass count only in their finished positions. The center-glass
doors require a quartz border. Complete snapshots are written
to `frame<T>.json` at the endpoints, before the second input and on each
transition to clear. For opening, a null `first_ticks` means no clearance in
the observed window. A null `stable_ticks` means the door did not stay clear
for 2,000 observed ticks. Use `--hold` and `--opening-budget` to vary the input schedule.
