//! The `nucleation` CLI. Subcommands plus a TUI shell; the umbrella is the point.
//!
//! ```text
//! nucleation                    open the TUI shell (browser / inspector / tests)
//! nucleation init <name> [--template redstone|slimestone|circuit]
//!                               scaffold a self-testing schematic to start from
//! nucleation test [--path P]... [--filter S] [--specs DIR] [--json] [--trace-window N] [paths...]
//! nucleation port [--path P]... [--specs DIR] [--max-ticks N] --out DIR
//! nucleation doctor [--json]    check ffmpeg, the resource pack, disk space and the engine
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
#[path = "commands/doctor.rs"]
mod doctor;
mod model;
mod tui;

use commands::cli_spec;

/// Refuse the command line: say what is wrong with it, suggest the nearest
/// thing that exists, and exit 2. Commands call this when they cannot make
/// sense of their arguments.
pub(crate) fn usage_and_exit() -> ! {
    let mut args = cli_spec::normalize(std::env::args().skip(1)).into_iter();
    let Some(typed) = args.next() else {
        eprint!("{}", cli_spec::overview());
        std::process::exit(2);
    };
    let Some(command) = cli_spec::find(&typed) else {
        eprintln!(
            "nucleation: {}\n\nsee `nucleation help` for the list of commands",
            cli_spec::unknown_command(&typed)
        );
        std::process::exit(2);
    };
    let args: Vec<String> = args.collect();
    let name = command.name;
    eprintln!(
        "nucleation {name}: {}\n\n{}\nsee `nucleation help {name}`",
        cli_spec::explain(command, &args),
        command.usage_line()
    );
    std::process::exit(2);
}

/// Print a help page to stdout and exit 0. A closed pipe (`| head`) is fine.
fn print_and_exit(text: &str) -> ! {
    use std::io::Write as _;
    let _ = std::io::stdout().write_all(text.as_bytes());
    std::process::exit(0);
}

/// Handle what every command shares before it parses its own arguments:
/// `--help` anywhere, and a suggestion for an option it is about to refuse.
fn before_dispatch(args: &mut Vec<String>) {
    // `help evolve` is `evolve --help`.
    if args.first().is_some_and(|a| a == "help") && args.len() > 1 {
        let topic = args.swap_remove(1);
        if cli_spec::find(&topic).is_none() {
            eprintln!("nucleation help: {}", cli_spec::unknown_command(&topic));
            std::process::exit(2);
        }
        *args = vec![topic, "--help".to_string()];
    }
    let Some(command) = args.first().and_then(|name| cli_spec::find(name)) else {
        return;
    };
    // The MCP server has subcommands with options of their own.
    if command.name == "mcp" {
        return;
    }
    if cli_spec::wants_help(command, &args[1..]) {
        if !command.own_help {
            print_and_exit(&command.help());
        }
        args.truncate(1);
        args.push("--help".to_string());
    } else if command.own_help {
        // These report an unknown option themselves; add what they cannot.
        // Not fatal here, so an option missing from the table still works.
        if let Some(why) = cli_spec::unknown_option(command, &args[1..]) {
            eprintln!("nucleation {}: {why}", command.name);
        }
    }
}

fn main() {
    use std::io::IsTerminal as _;
    let mut args = cli_spec::normalize(std::env::args().skip(1));
    before_dispatch(&mut args);
    let mut args = args.into_iter();
    match args.next().as_deref() {
        Some("help") | Some("--help") | Some("-h") => print_and_exit(&cli_spec::overview()),
        Some("--version") | Some("-V") => {
            print_and_exit(concat!("nucleation ", env!("CARGO_PKG_VERSION"), "\n"))
        }
        Some("init") => commands::init::init_main(args),
        Some("completions") => commands::completions::completions_main(args),
        Some("doctor") => doctor::doctor_main(args),
        // `run` stays as a quiet alias for muscle memory from the harness's
        // first life as `nucleation-test run`.
        Some("test") | Some("run") => commands::test::test_main(args),
        Some("port") => commands::port::port_main(args),
        Some("info") => commands::info::info_main(args),
        Some("man") => commands::man::man_main(args),
        Some("inspect") => {
            let rest: Vec<String> = args.collect();
            if cli_spec::find("inspect")
                .and_then(|c| cli_spec::unknown_option(c, &rest))
                .is_some()
            {
                usage_and_exit();
            }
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
