# Vanilla oracle driver

Plays the test world in `worlds/mc-tick-oracle` through real Minecraft and
through mc-tick, and compares every block, comparator strength, container slot
and minecart on every tick. The [world's README](../../worlds/mc-tick-oracle/README.md)
describes the plots and their books.

```sh
python3 tools/oracle-world/run_oracle.py                       # 26.2
python3 tools/oracle-world/run_oracle.py --mc-version latest --upgrade
python3 tools/oracle-world/run_oracle.py --engine interpreted --engine jit
python3 tools/oracle-world/run_oracle.py --accept              # make this run the standard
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
   upgrade it, plays the plots with a `#seed` one at a time and then all the
   others at once, and records each tick. Entity ids are lined up so that a
   resting item acts as if its plot were alone in the world, and the run stops if
   anything at rest draws from the world random, which would shift every seed.
   Hens keep their saved `EggLayTime` until their plot starts.
3. `oracle-world verify` holds those recordings to the books. If this fails, the
   *book* is wrong, or the new version changed behaviour. `oracle-world drift`
   then compares them with the committed recording, tick by tick.
4. `oracle-world run` plays the same books through mc-tick.
5. `oracle-world compare` lists the first tick at which each plot differs.

`verify`, `run` and `compare` also work alone on folders of captures:

```sh
oracle-world compare <vanilla captures> <mc-tick captures> [--json out.json]
```

The harness is compiled against each version's own classes, which are not
obfuscated from 26.1 on; older versions would need mappings. It is tested on
26.2 and 26.4.1.

## Known divergences

`known-divergences.json` beside the world lists, cell by cell and tick by tick,
where mc-tick is known to differ. Exactly that is excused; anything else fails,
in a listed plot too. See "The ledger" in the world's README.

`--accept` refuses to run if vanilla contradicts a book. Otherwise it rewrites
`vanilla.json.gz`, the ledger (keeping each reason) and the dashboard. Read the
diff before committing: it is the list of what changed.

## Dashboard

`oracle-world dashboard` runs all three engines against the committed vanilla
recording, without Minecraft, and writes `PARITY.md` and `parity.html`. It needs
a `--features jit` build. A test fails if the committed pages are out of date.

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
