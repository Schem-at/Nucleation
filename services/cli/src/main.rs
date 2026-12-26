//! The `nucleation` CLI. Subcommands plus a TUI shell; the umbrella is the point.
//!
//! ```text
//! nucleation                    open the TUI shell (browser / inspector / tests)
//! nucleation test [--path P]... [--filter S] [--specs DIR] [--json] [--trace-window N] [paths...]
//! nucleation port [--path P]... [--specs DIR] [--max-ticks N] --out DIR
//! ```
//!
//! `test` runs schematic-embedded and sidecar test suites. `port` converts a
//! corpus of `.snbt` gametest structures into self-contained `.litematic`
//! tests: the descriptor (a hand-written spec when one exists, otherwise one
//! synthesized from the structure's own `test_block`s) travels inside the
//! file, so the output runs anywhere `nucleation test` runs.
//!
//! Test discovery, under each path (file or directory, recursively):
//!
//! - any schematic the `FormatManager` detects (`.litematic`, `.schem`, ...)
//!   whose root `NucleationTest` tag holds a suite — the carrier is anything
//!   that imports to a `UniversalSchematic`, never a hardcoded extension,
//! - `.snbt` structures with a `<stem>.test.json` sidecar (or, with `--specs`,
//!   a spec at the same relative path under that directory),
//! - `.snbt` structures with neither, reported as unported rather than
//!   silently skipped: a corpus's gaps are part of its report.
//!
//! One row per file, one glyph per case: `✓` pass, `✗` fail, `∅` unported,
//! `!` unreadable. Exit 0 only when nothing failed or errored; 2 for usage.

mod commands;
mod model;
mod tui;

pub(crate) fn usage_and_exit() -> ! {
    eprintln!(
        "usage: nucleation <command>\n\
         \n\
         commands:\n\
         \x20 test     run schematic-embedded and sidecar test suites\n\
         \x20 port     convert .snbt gametest structures to self-contained .litematic tests\n\
         \x20 inspect  view a schematic (TUI when on a terminal, text otherwise)\n\
         \x20 info     one file's overview on stdout: `info <file> [--json]`\n\
         \x20 convert  re-encode: `convert <in> -o <out> [--to FORMAT] [--format-version V]`\n\
         \x20 door-stats measure a two-use door cycle (door-stats --help)\n\
         \x20 evolve   genetic/evolutionary timing optimizer across CPU cores (evolve --help)\n\
         \x20 fuzz     fuzz seeds, world origins (locationality), and timing on a schematic (fuzz --help)\n\
         \x20 replay   deterministically replay a saved failing scenario JSON (replay --help)\n\
         \x20 query    stream entities or block-entities as JSON Lines (query --help)\n\
         \x20 scene    build/edit: `scene [file] --set X,Y,Z=STATE... -o scene.litematic`\n\
         \x20 diff     compare two builds: `diff <a> <b> [--preset exact] [--json]`\n\
         \x20 render   image/video: `render <file> -o out.png|out.mp4 [--pack P] [--ticks N]`; `render --help`\n\
         \x20 mesh     3D model: `mesh <file> [-o out.glb|out.usdz] [--to glb|usdz] [--pack P]`\n\
         \x20 animate  mc-tick replay: `animate <file.snbt> --ticks N [actions] [-o out.glb]`\n\
         \x20 sdf      voxelize SDF formula or graph: `sdf --expr \"sphere(p, 8)\" -o out.schem`\n\
         \x20 worldgen stream infinite SDF world to Anvil: `worldgen --preset archipelago --chunks -1,-1,1,1 -o world/`\n\
         \x20 flow     run/inspect Flow graphs (.flow/.json): `flow tower.flow -i height=10 -o tower.schem`\n\
         \x20 mcp      interactive MCP 2026 server: `mcp [--http 127.0.0.1:8787] [--exposure compact|flat]`\n\
         \x20 man      the manual (mdoc); `man --install` puts it on the man path\n\
         \n\
         `-` is stdin/stdout wherever a file is named, ffmpeg-style: payload\n\
         bytes own stdout, status goes to stderr. `test -` reads a path list\n\
         from stdin (one per line, as find prints them).\n\
         \n\
         nucleation test [--path P]... [--filter S] [--specs DIR] [--json] [--trace-window N]\n\
         \x20               [--render DIR | --render-failures DIR] [--render-format gif|mp4|webm|mov|png]\n\
         \x20               [--pack PACK.zip] [--width W] [--height H] [--yaw D] [--pitch D] [--zoom Z]\n\
         \x20               [--tight | --sphere-fit] [--camera T:Y,P,Z[,X,Y,Z]]... [--fps N] [--speed F]\n\
         \x20               [--hold-start-ms MS] [--hold-end-ms MS] [--overlay] [--transparent] [paths...]\n\
         \n\
         Runs every test suite found under the given paths (--path and bare\n\
         arguments are equivalent): schematics (any format the FormatManager\n\
         detects) carrying a NucleationTest tag, and .snbt structures with a\n\
         <stem>.test.json sidecar or a --specs match. Structures with no test\n\
         report as unported. Exit 1 on any failure.\n\
         \n\
         nucleation port [--path P]... [--specs DIR] [--max-ticks N] --out DIR\n\
         \n\
         Converts every .snbt under the given paths into OUT/<rel>.litematic\n\
         with its test embedded: a --specs/sidecar descriptor when one exists,\n\
         else one synthesized from the structure's test_blocks (start pulses\n\
         emulated, accept feeders must leave their off state). Structures with\n\
         neither are skipped and say so."
    );
    std::process::exit(2);
}

fn main() {
    use std::io::IsTerminal as _;
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        // `run` stays as a quiet alias for muscle memory from the harness's
        // first life as `nucleation-test run`.
        Some("test") | Some("run") => commands::test::test_main(args),
        Some("port") => commands::port::port_main(args),
        Some("info") => commands::info::info_main(args),
        Some("man") => commands::man::man_main(args),
        Some("inspect") => {
            let rest: Vec<String> = args.collect();
            // `-` reads the schematic from stdin — which the TUI needs for
            // keys, so a piped inspect is always the text overview.
            let wants_tui =
                std::io::stdout().is_terminal() && !rest.iter().any(|a| a == "--json" || a == "-");
            if !wants_tui {
                return commands::info::info_main(rest.into_iter());
            }
            let Some(file) = rest.iter().find(|a| !a.starts_with("--")) else {
                usage_and_exit()
            };
            match model::gather(std::path::Path::new(file)) {
                Ok(report) => {
                    let screen =
                        tui::Screen::Inspector(tui::inspector::InspectorState::new(report));
                    if let Err(e) = tui::run(screen) {
                        eprintln!("terminal error: {e}");
                        std::process::exit(2);
                    }
                }
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(2);
                }
            }
        }
        #[cfg(any(feature = "mesh", feature = "render"))]
        Some("mesh") => commands::mesh::mesh_main(args),
        #[cfg(not(any(feature = "mesh", feature = "render")))]
        Some("mesh") => {
            eprintln!(
                "the mesh subcommand is compiled out — rebuild with:\n\
                 \x20 cargo install --path services/cli --features mesh   # or render"
            );
            std::process::exit(2);
        }
        #[cfg(any(feature = "mesh", feature = "render"))]
        Some("animate") => commands::animate::animate_main(args),
        #[cfg(not(any(feature = "mesh", feature = "render")))]
        Some("animate") => {
            eprintln!(
                "the animate subcommand is compiled out — rebuild with:\n\
                 \x20 cargo install --path services/cli --features mesh"
            );
            std::process::exit(2);
        }
        Some("convert") => commands::convert::convert_main(args),
        Some("sdf") => commands::sdf::sdf_main(args),
        Some("worldgen") => commands::worldgen::worldgen_main(args),
        Some("flow") => commands::flow::flow_main(args),
        Some("door-stats") => commands::door::door_main(args),
        Some("evolve") => commands::evolve::evolve_main(args),
        Some("fuzz") => commands::fuzz::fuzz_main(args),
        Some("replay") => commands::fuzz::replay_main(args),
        Some("query") => commands::query::query_main(args),
        Some("scene") => commands::scene::scene_main(args),
        Some("diff") => commands::diff::diff_main(args),
        #[cfg(feature = "mcp")]
        Some("mcp") => {
            if let Err(e) = nucleation_mcp::cli_main(args) {
                eprintln!("{e}");
                std::process::exit(2);
            }
        }
        #[cfg(not(feature = "mcp"))]
        Some("mcp") => {
            eprintln!(
                "the mcp subcommand is opt-in and compiled out — rebuild with:\n\
                 \x20 cargo build -p nucleation-cli --features mcp        # stdio + Code Mode\n\
                 \x20 cargo build -p nucleation-cli --features mcp-http   # + Streamable HTTP"
            );
            std::process::exit(2);
        }
        #[cfg(feature = "render")]
        Some("render") => commands::render::render_main(args),
        #[cfg(not(feature = "render"))]
        Some("render") => {
            eprintln!(
                "the render subcommand is compiled out — rebuild with:\n\
                 \x20 cargo install --path services/cli --features render"
            );
            std::process::exit(2);
        }
        // Bare `nucleation` on a terminal opens the shell.
        None if std::io::stdout().is_terminal() => {
            let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
            let screen = tui::Screen::Browser(tui::browser::BrowserState::new(cwd));
            if let Err(e) = tui::run(screen) {
                eprintln!("terminal error: {e}");
                std::process::exit(2);
            }
        }
        _ => usage_and_exit(),
    }
}
