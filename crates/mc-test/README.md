<div align="center">

# mc-test

**Write a redstone test as JSON, and run it in mc-tick.**

[Run tests](#run-tests) · [A test](#a-test) · [What a check can assert](#what-a-check-can-assert) · [From Rust](#from-rust) · [Full format](../mc-tick/tests/cases/README.md)

<img src="../../docs/media/mctick-sim.gif" width="700" alt="A 6x6 sliding piston door closing and reopening, with a chart of blocks changed on each tick">

<sub>The door tested in the <a href="#a-test">example below</a>: closed by one click, opened by the next.</sub>

</div>

A test is a structure, a list of player actions, and checks at chosen ticks. Checks look at results, such as "the doorway is filled at tick 40", so a faster engine that still opens the door passes the same test.

## Run tests

The [`nucleation` CLI](../../services/cli) finds and runs them:

```bash
cargo install --locked --path services/cli

nucleation test worlds/mc-tick-oracle                # 469-plot Vanilla 26.2 Anvil oracle world
nucleation test worlds/mc-tick-oracle/showcase       # standalone self-testing .schem files
nucleation test crates/nucleation/tests/scenarios    # tests stored inside .litematic files
nucleation test crates/mc-tick/tests/cases           # .test.json files beside .snbt structures
nucleation test --filter door --json crates/mc-tick/tests/cases

# Opt-in headless 3D rendering (GIF/MP4/WebM/MOV/PNG) with camera controls
nucleation test worlds/mc-tick-oracle/showcase --render out/ --yaw 34 --pitch 28 --zoom 1.1
nucleation test worlds/mc-tick-oracle --render-failures diffs/ --render-format mp4 \
    --camera 0:30,25,1.0 --camera 40:60,32,1.25
```

It exits with status 1 if any test fails. A failure lists every missed check, plus the last block changes before it. Passing `--render <DIR>` or `--render-failures <DIR>` renders clean headless 3D animations (with `--pack` or built-in procedural block textures) and includes the output path in both human and `--json` output.

| Where the test lives | Format |
|---|---|
| Anvil world (`level.dat` + `region/`) | [Insign](../../worlds/mc-tick-oracle/README.md) written books inside plot chests |
| `<name>.test.json` beside `<name>.snbt` | One test, or an array of tests |
| Inside a `.litematic` or `.schem` | The same JSON, in a root `NucleationTest` tag |

`nucleation port --out <dir> [--format schem|litematic] [--filter <substr>] <paths>` converts `.snbt` gametest structures or Anvil oracle worlds into self-contained `.litematic` or `.schem` test files. See [`worlds/mc-tick-oracle/README.md`](../../worlds/mc-tick-oracle/README.md) for the 469-plot Minecraft 26.2 parity dataset.

## A test

```json
{
  "name": "6x6 door: the lever closes it, then opens it again",
  "structure": "../corpus/structures/door_6x6_inworld.snbt",
  "origin": [15, -64, 0],
  "settle": "in-world",
  "actions": [
    { "tick": 10, "use": [10, 4, 1] },
    { "tick": 60, "use": [10, 4, 1] }
  ],
  "checks": [
    { "tick": 60, "expect": "changed" },
    { "tick": 95, "expect": "initial" },
    { "tick": 95, "expect": "air", "region": [[8, 4, 2], [13, 9, 4]] }
  ]
}
```

This is a shortened [`door_6x6_cycle.test.json`](../mc-tick/tests/cases/door_6x6_cycle.test.json). `origin` is where the build stood in its world, because dust update order depends on position. `use` is a right-click. `place` with a `state` writes a block, and `minecraft:air` breaks one.

## What a check can assert

| `expect` | Passes when |
|---|---|
| `initial` / `changed` / `same-as` | The world equals its start, differs from it, or equals the world at `as_tick` |
| `air` / `blocks` | A region is empty, or named positions hold named states |
| `fill` / `peak-fill` | This many of `cells` are filled now, or were at the most so far |
| `entities` / `entity-count` / `riders` / `min-entity-y` | Entities are where, and as many as, you say |
| `changes` | The run changed this many blocks |
| `quiescent` | Nothing is scheduled or queued |

Counts take `count`, `at_least` or `at_most`. Add `events` to a test when the order of changes matters. The [format reference](../mc-tick/tests/cases/README.md) covers every field.

## From Rust

```rust
use mc_test::{mc_tick::Structure, parse_suite, run};

fn main() -> Result<(), String> {
    let snbt = r#"{DataVersion: 4325, size: [1, 1, 1], entities: [],
        blocks: [{pos: [0, 0, 0], state: 0}], palette: [{Name: "minecraft:stone"}]}"#;
    let spec = r#"{"name": "stone stays",
        "checks": [{"tick": 3, "expect": "blocks", "blocks": {"0,0,0": "minecraft:stone"}}]}"#;

    let structure = Structure::parse(snbt).map_err(|e| e.to_string())?;
    for case in parse_suite(spec, "example")? {
        run(&structure, &case, None)?;
    }
    Ok(())
}
```

The last argument of `run` is the Minecraft data version, which decides how saved entity motion loads. `run_with` also returns the timing and the tick the test ran to.

| Module | What it does |
|---|---|
| [`spec`](src/spec.rs) | The JSON types |
| [`eval`](src/eval.rs) | Builds the simulation, runs a case, writes the report |
| [`block_based`](src/block_based.rs) | Makes a test from a gametest structure's own `test_block`s |

Test the harness itself with `cargo test --locked -p mc-test`.
