# Repository audit, December 2026

Covers the branch `chore/repo-health-clippy-ci-tests`, which starts from `af65dbcf`. Each commit message describes its own changes; this file collects what is still open, what changed for users, and what was measured.

The audit did not edit `crates/nucleation-routing`, and in its second round it left alone `crates/mc-tick*` and `crates/nucleation/src/{sdf,voxelize,meshing,formats,blockpedia}`, where other branches are working. Bugs found there are listed under [Open bugs](#open-bugs).

## Fix first

1. **A small world file can end the process.** A 12 KB `.mca` with deeply nested NBT overflows the stack, which Rust cannot catch. This was confirmed with the CLI; the MCP server and the plugins use the same reader. A negative array length in the same reader panics.
   - Cause: `formats/anvil.rs` calls `quartz_nbt::io::read_nbt` directly at lines 196, 274, 637, 1098 and 1476.
   - Fix: use the bounded parser in `formats/limits.rs`.
2. **A tiny `.schem` can ask for over 100 GB.** `formats/schematic.rs:731` allocates `PaletteMax + 1` entries, and the number comes from the file. `-2` panics.
   - Fix: refuse a `PaletteMax` below 0 or above `max_palette_entries`.
3. **Releases are broken.** v0.23 to v0.25 failed in CI, so the latest published release is 0.22.0. The Minecraft plugins are at 0.25.0 while Cargo is at 0.24.0. The release workflow was repaired on this branch but has not run on GitHub.

Three ignored tests in `crates/nucleation/tests/hostile_input.rs` cover the first two. Remove their `#[ignore]` along with the fix.

## Is it free of panics?

No panic, crash or hang is left in the inputs these suites try, except the open bugs below. That is strong evidence, not proof.

| Boundary | Test | Size of a run |
|---|---|---|
| MCP server, all 8 tools | `services/mcp/tests` | about 20,000 broken calls, plus end-to-end tests of every tool |
| CLI, every subcommand | `services/cli/tests/{hostile,commands}.rs` | about 5,700 command lines |
| Schematic, NBT and design files | `crates/nucleation/tests/hostile_input.rs` | every format, cut short, altered and deeply nested |
| Insign sign text | the same file, and the `insign_text` fuzz target | 13.9 million fuzz inputs in 5 minutes |
| Java to Rust (JNI) | `NativeBoundaryTest` in `minecraft/spigot-plugin` | about 8,500 calls to all native methods |
| BLIF, contracts, boards | `crates/nucleation-hdl/tests/{malformed,limits}.rs` | malformed and extreme designs |
| Routing core | `crates/pnr-core/tests/properties.rs` | random graphs and grids |

CI runs all of these except the libFuzzer targets, which it only compiles.

At the JNI boundary, debug builds still catch a few arithmetic overflows and turn them into Java exceptions. Release builds do not check for overflow. Both survive the test.

## Bugs fixed

**MCP server**
- One panic made every later call fail, and deep recursion in a script ended the server.
- Wrong argument types were silently replaced by defaults, and a workspace name of the wrong type edited the default workspace.
- Large numbers wrapped around, and schemas disagreed with what the tools accept.
- `usdz` export wrote a GLB file.
- Cross-site requests are now refused.

**CLI**
- `evolve -o -` wrote its report into the schematic it was piping.
- `animate` rejected files written by `convert`.
- `scene --set` could save a build that no command could open again.
- `test` succeeded when no tests ran.
- Huge structures and thread counts are refused instead of exhausting the machine.

**Core library**
- Nested SNBT in block strings overflowed the stack.
- One far-away entity made exporting a tiny file take minutes.
- `autostack` resizing panicked or never finished on some vectors.
- The `insign` 0.1.1 crate hangs, panics or overflows on some sign text. `compile_signs` now checks the text first; the crate itself still needs the fixes.

**HDL and routing core** (33 bugs, each with a regression test)
- Several kinds of bad design were built as wrong hardware without a warning: undriven nets, duplicate drivers, unconnected inputs and disconnected gated clocks.
- Via conflicts were missed, and annealing could run forever.
- Layouts of valid designs did not change across the 2,220 functions, 3,011 BLIF files and 24 lane designs compared.

**Minecraft plugins and worker**
- A Rust panic could take the server down; it is now a Java exception.
- An entity with an extreme speed froze the server when a region was created around it.
- A corrupt block grid ran Java out of memory.
- Regions, settings and items could be lost on errors.
- Proxied requests were trusted as local.

## Behaviour changes

- Some BLIF and custom-hardware designs that used to compile now return an error, because the result was wrong.
- The plugin HTTP API needs a token when it is behind a reverse proxy.
- MCP `load_session` no longer overwrites open workspaces unless told to.
- `flow inspect` exits with 2 on failure, as its manual says.
- Release binaries carry no symbols. Panics still name the file and line, but backtraces lose function names.

## Dependencies and build

The dependency graph was already lean, so there are few large wins left.

**Changed**
- Shared versions moved to `[workspace.dependencies]`.
- `log` and `bytemuck` are now optional, because only optional features use them. A default build of the library went from 86 to 83 crates.
- Release builds are stripped: the CLI with its MCP server went from 29.3 to 23.8 MB.

**Measured and left alone** (aarch64 macOS, 6 jobs)

| Option | Result | Decision |
|---|---|---|
| Thin LTO | 36.2 MB instead of 29.3, same build time (182 s and 187 s) | keep fat LTO |
| `codegen-units = 1` | 7% smaller, 343 s instead of 187 s | not worth it |
| Optimised `mc-tick` in tests | test run 45 s instead of 56 s, but each `mc-tick` edit takes 7 s to build instead of 3 s | not now |

**Crates per build**

| Build | Crates |
|---|---|
| `nucleation`, default features | 83 |
| `nucleation`, `rendering` | 149 |
| `nucleation`, `store-s3` | 247 |
| `nucleation-worker` | 142 |
| `nucleation-cli`, with and without rendering | 209 and 163 |
| `nucleation-mcp`, default, without the tray icon, and minimal | 237, 214 and 131 |

**Worth considering**
- The tray icon adds 23 crates to the MCP server. Servers can build without it.
- The remaining duplicate versions come from other people's crates: `winit` (old `objc2`), `quartz_nbt` (`syn` 1), `ron` (old `base64`), and `insign`, `jni` and `ratatui-image` (`thiserror` 1).
- `quartz_nbt` is behind the worst crashes: it has no nesting limit and panics on negative lengths. Replacing the last direct calls matters more than any size gain.
- The `serde` feature only hides two functions; `serde` itself is always compiled.

## Open bugs

**Off limits in this audit**

| Where | Problem |
|---|---|
| `formats/anvil.rs`, `formats/schematic.rs:731` | See [Fix first](#fix-first). |
| `mc-tick-jni/src/core_jni.rs:395`, `schematic_from_grid` | One stray offset in a block grid allocates the whole box around it. |
| `mc-tick-jni/src/core_jni.rs:1925`, `inspect_grid` | Trusts the size in the grid header and can loop for a very long time. |
| `mc-tick-jni`, `palette_gradient` | No limit on the number of steps. All callers allow at most 24. |
| `mc-tick` | A wind charge with an extreme or infinite speed never finishes its step. The plugins now skip such entities when a region is created. |

**Rust**
- `BoundingBox::get_dimensions` (`bounding_box.rs:96`) overflows when blocks are about 2^31 apart. The CLI and MCP server prevent it; other users of the library are exposed.
- The board planner has no time limit; one test board took 46 seconds.
- `path` leaves half a wire behind when it fails.
- The planner uses `Instant::now()` (`autoplan.rs:613`), which probably panics in WebAssembly.
- About 7,000 lines of `autoplan.rs` were tested with 760 random boards but not read line by line.
- Several MCP servers sharing one `session.json` overwrite each other. A failed `update` leaves the daemon stopped.
- Clippy warnings remain in `mc-tick`, `nucleation-routing` and most of `nucleation`. CI enforces clean clippy on the other crates.

**Minecraft and worker**
- Restoring a checkpoint after Auto-Follow has moved a region can delete world blocks.
- History has no memory limit, and the worker connection has no keepalive.
- Fabric regions restored from `.snbt` go back to their old state after a restart.
- On Spigot, `shader-pack.enabled: false` also turns off the API, and plot checks sample only five points.

**Deployment**
- `deploy/docker/Dockerfile` and `deploy/install/update-stubs.sh` no longer work and look unused.
- The Kubernetes manifest names an image that was never published.
- `segment_world` lives outside the crate, so the crates.io package leaves it out.

## Not tested

- The plugins on a running Minecraft server.
- The workflows on GitHub, the Windows installer and the Docker image.
