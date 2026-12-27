# Contributing

## Set up

```bash
git clone https://github.com/Schem-at/Nucleation && cd Nucleation
tools/doctor.sh          # what is missing, each with the command that installs it
tools/dev.sh fast        # check, unit tests, a few simulations
```

Rust and Python 3.9+ are required. What the doctor marks `[optional]` is only
needed for some jobs:

| Tool | Needed for |
|---|---|
| Python 3.12+ | the Python SDK's wheels; the RISC-V firmware tools (3.10 is enough) |
| Node.js 18+ | the npm SDK, Studio and the other browser apps |
| JDK 25 | the oracle world in real Minecraft 26.2, the Fabric mods (the Kotlin bindings build with 21) |
| ffmpeg | rendering mp4, webm and mov |

`nucleation doctor` does the same for people who only have the command line.

## The loop

```bash
cargo ck                     # type-check with the feature set everyone shares
tools/dev.sh fast mc-tick    # the same, plus the unit tests of one crate
tools/dev.sh pre-land        # before you hand work over; takes minutes
```

Stay on that shared feature set while iterating. Each other combination
rebuilds all 159 dependencies; [docs/DEV.md](docs/DEV.md) has the reasons, the
IDE settings, and what each tier covers. CI runs `tools/dev.sh full`.

`tools/dev.sh help` lists every tier and shortcut.

## Where things are

| You want to change | Look in | Check it with |
|---|---|---|
| Formats, blocks, building, meshing | `crates/nucleation` | `cargo ct <test name>` |
| Redstone behaviour | `crates/mc-tick` | `cargo test -p mc-tick`, `tools/dev.sh oracle` |
| Bus routing, HDL | `crates/nucleation-routing`, `crates/nucleation-hdl` | `cargo test -p nucleation-routing` |
| The command line | `services/cli` | `cargo test -p nucleation-cli` |
| MCP server, remote worker | `services/mcp`, `services/worker` | `cargo test -p nucleation-mcp` |
| What every language can call | `crates/nucleation/src/bridge` | see below |
| Python or JS conveniences | `bindings/python/nucleation`, `bindings/npm/veneer` | see below |
| Fabric and Spigot plugins | `minecraft` | `cd minecraft && ./gradlew test` |

## Common changes

### Redstone behaves differently in Minecraft

Real Minecraft is the reference. `worlds/mc-tick-oracle` holds hundreds of small
circuits with a tick-by-tick recording of what the game did.

```bash
tools/dev.sh oracle              # mc-tick against the recordings
tools/dev.sh oracle piston       # only the plots with "piston" in their name
tools/dev.sh oracle list         # what there is
tools/dev.sh oracle vanilla      # record again in the real game; needs Java 25
```

Add a plot that shows the difference before fixing it; the
[world's README](worlds/mc-tick-oracle/README.md) explains how. For a single
circuit, a self-testing schematic is quicker:

```bash
cargo run -p nucleation-cli -- init my-lamp
cargo run -p nucleation-cli -- test my-lamp
```

### Add a command-line option

Parse it in `services/cli/src/commands/<command>.rs` and describe it in
`cli_spec.rs` next to it. That table feeds `--help`, shell completions and
"did you mean" suggestions, and a test fails if the two disagree. The manual is
`services/cli/man/nucleation.1`.

### Add something to every language

1. Add it to `crates/nucleation/src/bridge`. Doc comments there become the docs
   people see in their editor.
2. Run `tools/gen-bindings.sh` and commit the result. CI regenerates the
   bindings and fails if they differ, so never edit these by hand:
   `bindings/{c,cpp,js,php}`, `bindings/kotlin/src`, `bindings/python/src`.

Before returning an error, call `set_last_error_detail` with the reason. Python
shows it in the exception, and JS in `errorMessage`.

### Improve the Python or JS package

The hand-written layers are thin: they convert arguments and parse replies, and
logic belongs in Rust. Keep the two in step, and give everything public a type
and a one-line description. The tests check that.

The cookbooks in [`bindings/python/examples`](bindings/python/examples) and
[`bindings/npm/examples`](bindings/npm/examples) come in pairs, one per language:

| Cookbook | Python | npm |
|---|---|---|
| Build a flying machine, fly it, check that it arrived | [`flying_machine.py`](bindings/python/examples/flying_machine.py) | [`flying-machine.mjs`](bindings/npm/examples/flying-machine.mjs) |
| Shape and paint an island, wire its lamps, render it | [`lamp_island.py`](bindings/python/examples/lamp_island.py) | [`lamp-island.mjs`](bindings/npm/examples/lamp-island.mjs) |

A new one gets a test that runs it as written, and a line in both package READMEs.

```bash
# Python: build into a virtual environment, then test the installed package
python3 -m venv .venv && . .venv/bin/activate
pip install ./bindings/python pytest numpy mypy
pytest bindings/python/tests

# JS: the first line alone skips tests that need the engine
node --test bindings/npm/tests/*.test.mjs
NUCLEATION_WASM_FEATURES=bridge,mc-tick,routing,legacy-upgrade tools/package-npm.sh dist/npm-eda
NUCLEATION_NPM_DIR=dist/npm-eda node --test bindings/npm/tests/*.test.mjs
```

### Make something faster

Compare on one machine, with nothing else building:

```bash
git switch master && tools/dev.sh bench save before
git switch my-branch && tools/dev.sh bench compare before
```

Put the numbers in the pull request.

## Pull requests

- Branch from `master`, and keep to one change per pull request.
- Bug fixes come with a test that failed before.
- `cargo clippy -D warnings` is enforced for the CLI, MCP server, worker and most
  crates; `tools/dev.sh workspace` runs it. Format the files you add with
  `rustfmt`. Older files are not all formatted, so leave unrelated lines alone.
- Commit subjects look like `fix(mc-tick): keep damaged carts awake`.
- Never commit build output.

Releases are described in [docs/RELEASING.md](docs/RELEASING.md).
