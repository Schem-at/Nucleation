# mc-lab

A Rust toolbox for finding out whether a Minecraft build works, and why not.
Everything runs on [`mc-tick`](../mc-tick/README.md), the simulator checked
against Minecraft 26.2.

- **[Slimestone](#slimestone)**: write, check, fly and debug flying machines.
- **[Fuzzing and search](#fuzzing-and-search)**: run a build thousands of times,
  replay any failure exactly, and evolve better variants.

`mc-lab` is part of this workspace and isn't on crates.io:

```toml
mc-lab = { git = "https://github.com/Schem-at/Nucleation" }
```

## Slimestone

<p align="center">
<img src="../../docs/media/slimestone-engine.gif" width="820" alt="An eight-block flying machine of slime, observers and sticky pistons crossing a stone runway one block at a time">
<br><sub>The <code>TwoWayEngine</code> module, the same machine as in the example below.</sub>
</p>

```rust
use mc_lab::slimestone::{analyze, preview_all, AdhesionReport, FlightConfig, Kick, SlimeIr, Verdict};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let machine = SlimeIr::parse(
        "slime/1 front @0,0,0
         <O >S S  S
         S  S  <S >O",
    )?
    .to_blocks()?;

    // Before running it: what sticks together, and what each piston has to move.
    let parts = AdhesionReport::of(&machine)?;
    println!("{} islands, risk {:?}", parts.islands.len(), parts.risk());
    for piston in preview_all(&machine)? {
        if let Some(push) = piston.push {
            println!("piston at {:?} moves {} of {}", piston.pos, push.load, push.limit);
        }
    }

    // Set it off with a block at the rear observer's face.
    let start = Kick::touch([-1, 1, 0], 1);
    let flight = analyze(&machine, &FlightConfig::kicked(vec![start]))?;
    assert_eq!(flight.verdict, Verdict::Flying);
    println!("{} blocks/s, one cycle every {:?} ticks", flight.velocity, flight.period);
    Ok(())
}
```

```text
2 islands, risk Safe
piston at [1, 1, 0] moves 4 of 12
piston at [2, 0, 0] moves 4 of 12
2 blocks/s, one cycle every Some(10) ticks
```

| Module | Question it answers |
|---|---|
| [`ir`](src/slimestone/ir.rs) | How do I read or write this machine as text? |
| [`adhesion`](src/slimestone/adhesion.rs) | Which blocks hang together, and what separates them? |
| [`push_preview`](src/slimestone/push_preview.rs) | What does this piston move, and which block stops it? |
| [`kinematics`](src/slimestone/kinematics.rs) | Does it fly, how fast, and what jammed or got left behind? |
| [`modules`](src/slimestone/modules.rs) | Can I have a part that is known to work? |

Each works alone. They share one `BlockMap`, which also reads and writes
structure SNBT.

### Text format

One token per cell, separated by spaces. The arrow is the block's `facing`:
where a piston pushes, or what an observer **watches**.

| Token | Block |
|---|---|
| `.` | air |
| `>P` `>S` `>O` | piston, sticky piston, observer |
| `>h` `>hs` | piston head, sticky piston head |
| `S` `H` | slime, honey |
| `G` `#` | white glazed terracotta, obsidian |
| `R` `L` `N` `T` `C` | redstone block, lamp, note block, TNT, cobblestone |

- `>` `<` `^` `v` lie in the page. Blocks facing out of it use the first letter
  of their direction, such as `uP`. A trailing `*` means extended, powered or lit.
- Any other block gets a numbered token and a legend line. Its letter says how
  pistons treat it: `G1` can be pushed but not pulled, `#1` can't be moved, `~1`
  breaks, and `X1` is ordinary.
- The header picks a view: `top` shows layers from above, `front` looks north and
  `side` looks east. Without a header, rows are read as a top view at the origin.

Every block survives the round trip, as text or JSON. Flying machines come to
about a tenth of the size of their structure SNBT.

### Adhesion graph

`AdhesionReport::of` splits a build without running it:

- An **island** is one blob of slime or honey and everything stuck to it. Slime
  and honey never stick to each other, so they are always separate islands.
- A **cluster** is a set of islands that move each other with pistons. A simple
  flying machine is one cluster of two islands.
- **Boundaries** are faces that touch without sticking, **anchors** are blocks no
  piston can move, and **contested** blocks are held by two islands at once.

Loads up to 8 are `Safe`, 9 to 12 are `Tight`, and more than 12 is `Over`.

### Push preview

`preview_push`, `preview_pull` and `preview_all` list the blocks a stroke moves
and breaks, in Minecraft's own order. When a stroke is refused, `blocker` names
the block and the reason: over the limit, immovable, an extended piston, the
piston itself, or a block still in motion. Differential tests hold the result to
`mc-tick`'s resolver on thousands of random structures.

### Flight analysis

`analyze` runs the machine and follows each block by identity, so a report can say
which piston jammed by its position in the build you handed in.

| Verdict | Meaning |
|---|---|
| `Flying` | Still travelling at the end, in one piece |
| `Returning` | Went out, came back, and is at rest |
| `Oscillating` | Keeps moving but gets nowhere |
| `Stalled` | At rest; `displacement` says how far it got |
| `SplitOrSheared` | Part of it left the rest behind |

The report also has the period, speed, trajectory, `left_behind` blocks, each
piston's workload, and every jam with its tick, load and blocker. Machines start
at rest. Use `Placement::Updating` to have observers fire as the build is placed.

### Module library

```rust
use mc_lab::slimestone::{Material, ModuleKind};
use mc_tick::Dir;

let engine = ModuleKind::TwoWayEngine.build(Dir::Up, Material::Honey)?;
let report = engine.fly(200)?;       // set off with the module's own kicks
println!("{}", engine.ir().to_text());
```

| `ModuleKind` | What it is |
|---|---|
| `OneWayEngine` | Eight blocks, flies one way only |
| `TwoWayEngine` | Eight blocks, flies either way depending on which end is touched |
| `DualLaneEngine` | A slime and a honey engine side by side, touching without sticking |
| `Elevator` | A two-way engine with a deck to stand on |
| `DockingStation` | A two-way engine between two obsidian docks, 8 blocks apart by default |
| `ObserverStarter` | A one-way engine set off by an observer that stays behind |
| `PayloadExtension` | A one-way engine carrying up to 7 blocks of cargo |

All seven move one block every 10 game ticks, or 2 blocks a second. The tests fly
each one in all six directions, in slime and in honey. `docking_station` and
`payload_extension` take a distance or a cargo.

Agents get similar tools as `nuc.slime.*` in the
[MCP server](../../services/mcp/skills/slimestone/SKILL.md). It has its own
engine code and module names, so the two don't exchange modules.

## Fuzzing and search

A `Scenario` is a recipe that replays exactly: a seed, a world position and timed
actions, saved as JSON. The rest is built on it.

| Part | What it does |
|---|---|
| [`sweep`](src/sweep.rs) | Vary the seed, the world position or the click timing |
| [`check`](src/check.rs) | Rules that must hold: it settles, no items are lost, it returns to its start |
| [`runner`](src/runner.rs) | Run a sweep on all cores and group failures by cause |
| [`mass_fuzz`](src/mass_fuzz.rs) | Large runs that report a failure rate with its confidence interval |
| [`evolve`](src/evolve.rs), [`structural`](src/structural.rs) | Genetic search over settings, or over the blocks themselves |
| [`simd_batch`](src/simd_batch.rs), [`jit_simd`](src/jit_simd.rs), [`gpu_batch`](src/gpu_batch.rs) | Evaluate many variants of a circuit at once on the CPU or GPU |

The default `jit` feature adds Cranelift. The optional `gpu` feature adds wgpu.
[`mc-lab-cli`](src/bin/mc_lab_cli.rs) offers `eval_batch`, `evolve_structural` and
`fuzz_seeds` as JSON on stdin and stdout, for driving a search from Python.

## Tests

```sh
cargo test --release -p mc-lab
```
