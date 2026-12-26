# Vanilla oracle driver

Plays the test world in `worlds/mc-tick-oracle` through real Minecraft and
through mc-tick, and compares every block, comparator strength and container
slot on every tick. The [world's README](../../worlds/mc-tick-oracle/README.md)
describes the plots and their books.

```sh
python3 tools/oracle-world/run_oracle.py                       # 26.2
python3 tools/oracle-world/run_oracle.py --mc-version latest --upgrade
python3 tools/oracle-world/run_oracle.py --engine interpreted --engine jit
```

It needs Python 3.9+, cargo, and a JDK new enough for the Minecraft version
(`JAVA_HOME` or `PATH`). The server jar comes from Mojang's version manifest and
is checked against the published hash; `--server-jar` uses one you already have.
Downloads, copied saves and captures go to `<cargo target>/oracle-world`, or
`--work`. The world itself is only ever copied, never opened by the game.

Exit status: 0 agreed, or only known divergences; 1 something new; 2 could not
run.

## What it does

1. `oracle-world export` turns the books into `plan.json`.
2. `java/VanillaOracle.java` opens a copy of the save in an in-process server
   (`GameTestServer`, so no EULA prompt, network or login), lets the game
   upgrade it, plays every plot at once and records each tick.
3. `oracle-world verify` holds those recordings to the books. If this fails, the
   *book* is wrong, or the new version changed behaviour.
4. `oracle-world run` plays the same books through mc-tick.
5. `oracle-world compare` lists the first tick at which each plot differs.

The last three also work alone on folders of captures:

```sh
oracle-world compare <vanilla captures> <mc-tick captures> [--json out.json]
```

The harness is compiled against each version's own classes, which are not
obfuscated from 26.1 on; older versions would need mappings. It is tested on
26.2 and 26.4.1.

## Known divergences

`known-divergences.txt` beside the world lists plots where mc-tick differs from
vanilla. They are still run and printed, but do not fail the run. The list
excuses a whole plot, so a second bug in a listed plot stays hidden until the
first is fixed. When a plot starts agreeing, `compare` says so; delete its line.

## Engines

- `interpreted`: mc-tick as it normally records. The one compared with vanilla.
- `compiled`: the tick engine mc-tick can promote itself to. A plot it never
  took over is reported as unsupported, not as passed.
- `jit`: Cranelift. It accepts clicks only, and does not write dust strengths
  back, so dust is left out of its comparison.

The last two are compared with the interpreter. They need the cargo features
`compiled` and `jit`, which the script turns on.

## The datapack

`oracle-world export <save> --plan plan.json --datapack` writes a pack into the
save so that any server or single-player world can run the suite by hand:

```text
/function oracle:all                    every plot
/function oracle:repeater_lock/start    one plot
/function oracle:repeater_lock/reset    put it back
```

The light under each plot's sign shows the result. Commands cannot click, so
the pack writes the states a click would leave. `--datapack` on the script
compares that with real clicks. Four plots differ, all because of commands:

| Plot | Why |
|---|---|
| `buttons` | the release is a command run ahead of the tick, not a scheduled tick |
| `observer_clock`, `observer_placed` | `/setblock` makes a placed observer pulse |
| `comparator_reads_containers` | `/item` on a furnace's fuel slot does not notify comparators |

Use the Java driver's recordings as the truth.
