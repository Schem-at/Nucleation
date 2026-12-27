# Repository audit, December 2026

Covers the branch `chore/repo-health-clippy-ci-tests`, which starts from `af65dbcf`, and the fixes merged since then, up to `152a4787` (27 December 2026). [Rounds 3 and 4](#rounds-3-and-4) has the latest test results. Each commit message describes its own changes; this file collects what is still open, what was fixed, what changed for users, and what was measured.

**Every bug the first version of this report listed as open in our own code is fixed**, apart from the releases; see [Fixed since the first report](#fixed-since-the-first-report). What is left is under [Still open](#still-open).

## Still open

**Fix first: releases are broken.** v0.23 to v0.25 failed in CI, so the latest published release is 0.22.0. The Minecraft plugins are at 0.25.0 while the crate and its npm and Python packages are at 0.24.0. The release workflow was repaired but has not run on GitHub since.

### Bugs and gaps

| Where | Problem |
|---|---|
| `mc-tick` | 2 of the 471 oracle plots differ from Minecraft 26.2 in a known way. `worlds/mc-tick-oracle/known-divergences.json` gives the reasons, but is out of date: 6 plots now do better than it says. |
| `insign` 0.1.1 | The crate itself still hangs, panics or overflows on some sign text. `compile_signs` refuses such text first; other users of the crate are exposed. |
| `nucleation test` | Exits with 0 when a file carries no test, and only prints "unported". CI checks the counts for the oracle showcase and the flagship schematics; other scripts need to do the same. |

### Lint and CI

CI fails on any clippy warning in the CLI, MCP server, worker, `mc-tick`, `mc-tick-jit`, `mc-tick-jni`, `mc-lab`, `mc-test`, `nucleation-routing`, `pnr-core` and `nucleation-hdl`, with default features. These are not covered:
- `nucleation` itself has at least two warnings left with default features: `should_implement_trait` (`sort_strategy.rs:223`) and `single_match` (`insign_ext.rs:470`). They stop the check before it reaches the integration tests and examples. CI does not check this crate.
- `mc-tick` has at least one warning when built without `live-wire-plans` (`wire.rs:837`). The CI gate builds it with that feature.
- The `tick_graph_bench` example of `mc-tick-jit` has two warnings with the `gpu` feature.
- `nucleation-cli --no-default-features --all-targets` has two dead-code warnings in test builds: `gpu_yaw` and `gpu_zoom` in `tui/voxel.rs`. CI lints that build without `--all-targets`, which is clean.
- `tools/dev.sh workspace core` lints `mc-tick` without failing, so only the workflow enforces it. Its comment about older lints is out of date.

### Not reviewed or not tested

- `autoplan.rs` was tested with 760 random boards, but most of it was not read line by line.
- The plugins on a running Minecraft server.
- The Windows installer, and the Kubernetes manifest on a cluster. No worker image is published; the manifest says how to build one.
- On GitHub: the release workflow since its repair, the clippy, showcase and circuit-count checks added to `dev-tiers.yml` with this update (they pass locally), and the weekly live-Minecraft oracle, which has not run yet.
- The libFuzzer targets in CI, which only compiles them.

## Rounds 3 and 4

Measured on `152a4787` plus the changes on `flight-r4/cli-test-ignore-media-ci` (aarch64 macOS, 27 December 2026).

**Fixed: `nucleation test <dir>` read every file as a schematic.** Renders saved beside a build made the next run fail. A scan now picks up only the extensions of the registered schematic formats, and `.test.json` descriptors. In `research/slimestone-cruiser` that removes nine false "broken" rows. Tests: `render_and_port.rs`, `a_scan_skips_the_files_saved_beside_a_schematic` and `renders_saved_among_the_schematics_do_not_break_the_next_run`.

**Added: `tools/dev.sh smoke`**, which CI runs as the `riscv-firmware` job and a step of `workspace-apps`. It runs the RISC-V firmware tests and the tests inside the two flagship slimestone schematics. **Both fail on this branch**, because Round 3 merged changes that do not fit together:

| Failing on this branch | Cause | Fix, not yet merged here |
|---|---|---|
| Firmware tests: 9 of 26 jobs | The schematic shrank from 128×128×130 to 128×128×47 and its memory from 4,096 to 1,024 words (`02848cd7`); the firmware's flash map and register names did not follow | `4df38c39`: all jobs pass on that branch, but the RTL comparisons are skipped until the register names agree |
| Flagship schematics: 5 of 8 cases, and `the_files_in_research_are_this_build` in both `mc-lab` flagship suites | `17aa11e8` made dust straighten as in Minecraft; the files were saved before that. The machines still work | `3edf3ee0`: its rebuilt files pass all 8 cases with this branch's CLI |
| CLI unit test `the_cruiser_and_the_teapot_fill_the_preview` | It expects the old depth of 130 | `f07ea5bd` expects 47; not run here |

**Results**

| Check | Result |
|---|---|
| `cargo test -p nucleation-cli` | 169 passed, 1 failed (the unit test above), 4 ignored |
| The same with `--no-default-features` | 155 passed, 1 failed (the same one), 4 ignored |
| Clippy on the CLI, `-D warnings` | clean with default features and all targets, and without default features |
| Gradle `build` in `minecraft/`, JDK 25, with the native engine | passes: 77 tests in `common` (35), `fabric-server` (17) and `spigot-plugin` (25); `fabric-client` has none |
| `tools/dev.sh oracle` | 469 of 471 plots exact, 2 known differences |

## Is it free of panics?

No panic, crash or hang is left in the inputs these suites try. That is strong evidence, not proof.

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

## Fixed since the first report

These were open, or off limits, when this report was first written.

**File formats and core library**

| Problem | Fixed in | Test |
|---|---|---|
| A 12 KB `.mca` with deeply nested NBT overflowed the stack, and a negative array length panicked | `0a3c51fd`, `12f7638b` | `hostile_input.rs`: `deep_nesting_in_a_chunk_is_refused`, `impossible_lengths_are_refused`, `a_decompression_bomb_is_refused` |
| A tiny `.schem` could ask for over 100 GB through `PaletteMax`, or panic with `-2` | `6aca436c` | `hostile_input.rs`: `a_wrong_palette_max_is_refused` |
| `BoundingBox::get_dimensions` overflowed for blocks about 2^31 apart | `5feafb6d` | `bounding_box.rs`: `dimensions_saturate_when_corners_are_2_pow_31_apart` |

The three tests in `hostile_input.rs` that were ignored until the fixes landed now run (`ba9df690`).

**Engine and JNI**

| Problem | Fixed in | Test |
|---|---|---|
| A wind charge with an extreme or infinite speed never finished its step | `1ea74a35` | `vanilla_parity.rs`: `a_wind_charge_of_any_speed_ends_its_tick` |
| `schematic_from_grid` allocated the whole box around one stray offset | `401f7cfd` | `core_jni.rs`: `hostile_schematic_from_grid_rejects_stray_offsets_sparse_oom_and_overflow` |
| `inspect_grid` trusted the size in the grid header | `401f7cfd` | `core_jni.rs`: `hostile_inspect_grid_rejects_bad_headers_and_handles_sparse_fast` |
| `palette_gradient` had no limit on its steps; it is now 64 | `401f7cfd` | `core_jni.rs`: `hostile_palette_gradient_caps_step_count` |

**Board planner**

| Problem | Fixed in | Test |
|---|---|---|
| No time limit; one test board took 46 seconds | `11a1fa95` | `limits.rs`: `autoplan_time_budget_returns_deterministic_timeout` |
| `path` left half a wire behind when it failed | `11a1fa95` | `limits.rs`: `path_failure_leaves_no_partial_wire_behind` |
| `Instant::now()` probably panicked in WebAssembly | `11a1fa95` | none; the clock is compiled out on `wasm32` |

**MCP server**

| Problem | Fixed in | Test |
|---|---|---|
| Servers sharing one `session.json` overwrote each other | `32764c69` | `daemon.rs`: `servers_sharing_a_workfolder_do_not_overwrite_each_other`; `state_file.rs` |
| A failed `update` left the daemon stopped | `32764c69` | `daemon.rs`: `a_version_that_does_not_start_is_rolled_back` and three more |

**Minecraft plugins and worker**, all fixed in `54ab2061`

| Problem | Test |
|---|---|
| Rewinding a region that Auto-Follow had moved could delete world blocks | `FollowCheckpointTest`; `RegionLifecycleEngineTest.rewindingAMovedRegionKeepsTheWorld` |
| History had no memory limit | `HistoryLimitsTest`; worker: `history_is_capped_whatever_the_client_asks_for` |
| The worker connection had no keepalive | `RemoteWorkerBackendTest.anIdleConnectionSendsHeartbeats`; worker: `a_client_whose_heartbeats_stop_loses_its_regions` |
| Fabric regions restored from `.snbt` went back to their old state after a restart | `RegionLifecycleEngineTest.entitiesSurviveARestart`, `SavedEntitiesTest` (both cover the entities) |
| On Spigot, turning the shader pack off also turned off the API | `SpigotHttpServerTest.theApiRunsWithoutTheShaderPack` |
| Plot checks sampled only five points | `PlotCoverageTest` |

**Deployment and lint**
- `deploy/docker/Dockerfile` and `deploy/install/update-stubs.sh` work again, and the Kubernetes manifest no longer names an image that was never published (`87f93b9c`). The Docker image was built locally.
- `segment_world` stays out of the crates.io package on purpose. `Cargo.toml` now says so (`791a7754`).
- Clippy warnings are cleared in `mc-tick` (`506f97e9`) and `nucleation-routing` (`77e479ba`), and most of them in `nucleation` (`aae2f2d0`). The rest are under [Lint and CI](#lint-and-ci).

## Fixed during the audit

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
- The `insign` 0.1.1 crate hangs, panics or overflows on some sign text. `compile_signs` now checks the text first.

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

- `nucleation test <dir>` ignores files without a schematic's extension, and world saves (`.zip`, `.mca`), which cannot carry a test. Name such a file directly to read it anyway.
- Some BLIF and custom-hardware designs that used to compile now return an error, because the result was wrong.
- The plugin HTTP API needs a token when it is behind a reverse proxy.
- MCP `load_session` no longer overwrites open workspaces unless told to.
- `flow inspect` exits with 2 on failure, as its manual says.
- The board planner gives up with an error after 30 seconds. `with_time_budget` and `without_time_budget` change that.
- The plugins keep at most 4,096 ticks and 512 MB of history for each region, so a long recording of a large region is cut short. Both limits are settings.
- The plugins refuse an action when PlotSquared cannot be asked about the plot.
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
- `quartz_nbt` was behind the worst crashes: it has no nesting limit and panics on negative lengths. The library now reads files through its own bounded parser, so new code should not call `quartz_nbt::io::read_nbt` on untrusted input.
- The `serde` feature only hides two functions; `serde` itself is always compiled.
