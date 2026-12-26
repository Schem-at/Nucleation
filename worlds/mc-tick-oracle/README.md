# mc-tick oracle world

A Minecraft world that is its own redstone test suite. Each plot is one small
build, a sign saying what it is, and a chest holding a written book. The book is
the whole test: what to click and when, and what must follow. The same books
drive real Minecraft and mc-tick, so there is no second copy of a test to keep
in step.

Open it like any save (creative, void, 1.21.11 or newer), or run it:

```sh
cargo run -p mc-test --bin oracle-world -- run        # mc-tick against the books
python3 tools/oracle-world/run_oracle.py              # real Minecraft against mc-tick
```

| File | |
|---|---|
| `level.dat`, `region/`, `entities/` | the save, written by `oracle-world generate` |
| `vanilla.json.gz` | what Minecraft 26.2 did to every plot on every tick |
| `known-divergences.json` | the ledger: exactly where mc-tick is known to differ, and why |
| `PARITY.md`, `parity.html` | every plot on every engine, to read or to explore; open the page in a browser |
| `ORACLE_REPORT.md` | what the differences are and what causes them |

The world is generated from `catalog.rs` and `edge_cases.rs` in
`crates/mc-test/src/oracle_world`. Change
the catalog, not the save, then run `oracle-world generate`; a test fails if the
two disagree. Generating twice gives identical bytes.

## Layout

One 16×16 cell per plot, one row along z per category, each with its own floor
colour: dust, diodes, torches, observers, pistons, containers, misc, composites,
rails, sculk.
`oracle-world list` prints every plot with its chest's position.

## The book

Insign, the DSL Nucleation already reads from signs. This is `repeater_lock`,
shortened:

```text
@plot=rc([-2,-1,-12],[2,0,-8])
#oracle.format=1
#id="repeater_lock"
#name="Repeater locking"
#category="diodes"
#horizon=36
#act.1={"tick":2,"use":[0,1,1]}
#act.2={"tick":10,"use":[2,1,3]}
#check.1={"tick":4,"expect":"blocks","blocks":{"2,1,1":"repeater[powered=true]"}}
```

**Coordinates.** `@` regions are relative to the chest. Everything else counts
from the plot box's low corner, so `[0,0,0]` is the first cell captured. Nothing
is absolute, so a chest and its plot can be moved together. (Dust updates in an
order that depends on absolute position, so a build that relies on that order
can behave differently once moved; `dust_locational_a` and `_b` show it.)

**Order.** A bare `#key` belongs to the *last* region in the book, so `@plot`
goes after `@watch` and `@io.*`, and their keys are targeted: `#io.a:type=...`.

An unknown key or region is an error, not a warning: a typo must not quietly
drop half a test. A book without `#oracle.format` is ignored as ordinary loot.

The book may sit in any container or on a lectern, and may run over several
pages or several books. Both the 1.20.5+ component form and the older
`tag.pages` form are read.

### Keys

| Key | Meaning | Default |
|---|---|---|
| `@plot` | the captured box; exactly one | required |
| `@watch` | the box compared, when smaller than the plot | the plot |
| `@io.<name>` | a typed port, see below; repeat the line to join boxes | |
| `#oracle.format` | `1` | required |
| `#id` | unique, `[a-z0-9_]+`; names captures and functions | required |
| `#name`, `#category`, `#tags`, `#doc` | for people | |
| `#origin` | where the plot stood when it was written | |
| `#watch` | fields compared: `blocks`, `signals`, `inventories`, `carts` | all four |
| `#settle` | how mc-tick starts the build, as in mc-test | `in-world` |
| `#setup` | ticks run before tick 0 | `0` |
| `#seed`, `#random_ticks` | random seed and random tick speed (mc-tick) | none, `0` |
| `#inert` | block ids mc-tick may treat as scenery | `[]` |
| `#horizon` | last tick captured | last action or check |
| `#act.N`, `#check.N`, `#event.N` | see below | |

Real Minecraft is only driven for `in-world` plots; others are skipped by name.

### Actions

Each has a `tick` and exactly one verb. Ticks count from 0, and an action
happens just before its tick runs. `every` and `times` repeat it.

| Verb | Does |
|---|---|
| `"use":[x,y,z]` | right-click with an empty hand |
| `"place":[x,y,z],"state":"..."` | set a block; omitted properties take their defaults |
| `"break":[x,y,z]` | set air |
| `"pulse":[x,y,z],"ticks":n` | a redstone block for `n` ticks, then air |
| `"insert":{"at":[x,y,z],"slot":0,"id":"stone","count":1}` | set a slot |
| `"drop":{"at":[x,y,z],"id":"stone","count":1}` | drop an item; `at` may be fractional |
| `"stand":[x,y,z]` | put an armour stand there |
| `"set":{"a":3}` | drive input ports to these values |

### Checks

mc-test's own `Check` and `EventExpect`. A check at `tick` 3 sees the world once
three ticks (0, 1 and 2) have run, so a click at tick 2 first shows in a check
at tick 3. The ones the catalog uses:

- `"expect":"blocks"` with `"blocks":{"x,y,z":"id[prop=value]"}`. Only the
  properties written are compared.
- `"expect":"items"` with `"items":{"stone":3}`: exact totals over the
  containers in the check's region.
- `"expect":"io"` with `"io":{"sum":4}`: the value on output ports.

A plot without checks is still worth having: vanilla and mc-tick are compared
cell by cell on every tick whether or not the book mentions the cell.

### Typed ports

`#io.a:type` is `"input"` or `"output"`, and `#io.a:data_type` is `"bool"`,
`"unsigned"` or `"unsigned:N"`. An input is the levers in its region, an output
anything with `lit` or `powered`. The cell nearest the chest is bit 0.
`adder_2bit` is the worked example.

## Adding a plot

In the catalog, a build is drawn with words such as `lever`, `dust`,
`rep:east:4` and `piston:up`, where a direction is the way the signal goes:

```rust
Draft::new("lamp", "misc", "A lamp", [3, 2, 1])
    .doc("Why this is worth a plot.")
    .row([0, 1, 0], "lever dust lamp")
    .click([0, 1, 0], &[2, 8])
    .is(3, [2, 1, 0], "redstone_lamp[lit=true]")
    .horizon(16)
```

Write the checks from what Minecraft does, never from what mc-tick does:
`run_oracle.py` holds the book against the real game first.

Then record it and take mc-tick's behaviour as known:

```sh
python3 tools/oracle-world/run_oracle.py --accept
```

This rewrites `vanilla.json.gz`, the ledger and the dashboard. If mc-tick gets
the new plot wrong, its ledger entry comes out with an empty `why`; say what is
wrong there, then run `oracle-world dashboard` (a `--features jit` build).

A plot can also be built by hand in any world, with a book like the one above;
`oracle-world run <that world>` finds it.

## The ledger

`known-divergences.json` does not excuse plots. It lists facts: each check that
fails, and each cell that differs, with the ticks, what vanilla has and what
mc-tick has:

```json
"openables": {
  "why": "clicking a fence gate does nothing",
  "checks": ["tick 21: at 5,1,1: expected ..., got ..."],
  "cells": ["21-26 | block | 5,1,1 | oak_fence_gate[open=true] | oak_fence_gate[open=false]"]
}
```

Anything else fails, in that plot too: another cell, one tick more, a different
wrong value. An entry without a `why` excuses nothing. `plot@jit` and
`plot@compiled` list how those engines differ from the interpreter, and
`declined` the plots they are known not to take, so losing one is noticed.

After a fix in mc-tick, `run` says which listed facts no longer hold, and
`oracle-world accept` removes them. One limit: when mc-tick stops partway, as in
`powder_solidifies`, nothing after that tick can be compared.

## After a Minecraft update

```sh
python3 tools/oracle-world/run_oracle.py --mc-version latest --upgrade
```

This upgrades a copy with the new game's own data fixers, checks that every book
came through word for word, says which plots the game itself now plays
differently, and reruns everything. If the changes are right, `--accept` makes
the new version the standard. To check a save you upgraded
yourself: `oracle-world upgrade-check <save>`.
