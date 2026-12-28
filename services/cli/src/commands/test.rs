//! `nucleation test` — run schematic-embedded and sidecar test suites.
//!
//! Also home of the discovery and structure-loading helpers the other
//! subcommands share. See the crate docs for the discovery rules.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mc_test::mc_tick::Structure;
use mc_test::oracle_world::ledger::Truth;
use mc_test::oracle_world::run::{run_plot, Outcome};
use mc_test::oracle_world::scan::scan;
use mc_test::{parse_suite, run_with, Case, Engine, RunOptions};
use nucleation::formats::gametest::to_gametest_snbt;
use nucleation::formats::structure_snbt::from_structure_snbt;
use nucleation::UniversalSchematic;

use self::render::{render_oracle_plot, render_test_case, RenderFlags, TestRenderOptions};
use crate::usage_and_exit;

/// The extensions a directory scan picks up: every one the `FormatManager`
/// has a schematic format for (a unit test holds the two together). World
/// saves (`.zip`, `.mca`) are left out: they cannot carry a test, and a `.zip`
/// is as likely a resource pack. A file named directly may be called anything.
const SCHEMATIC_EXTENSIONS: [&str; 7] = [
    "litematic",
    "schem",
    "schematic",
    "mcstructure",
    "nbt",
    "snbt",
    "nusn",
];

pub(crate) struct Options {
    pub(crate) filter: String,
    pub(crate) specs: Option<PathBuf>,
    pub(crate) json: bool,
    pub(crate) trace_window: u64,
    pub(crate) data_version: Option<i32>,
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) render: Option<TestRenderOptions>,
}

pub(crate) struct CaseRun {
    pub(crate) name: String,
    pub(crate) ticks: u64,
    pub(crate) wall: Duration,
    pub(crate) outcome: Result<(), String>,
    pub(crate) render_path: Option<PathBuf>,
}

pub(crate) enum FileOutcome {
    /// Every case's run record.
    Ran(Vec<CaseRun>),
    /// A structure with no spec anywhere.
    Unported,
    /// Could not be read at all.
    Broken(String),
}

pub(crate) fn test_main(mut args: impl Iterator<Item = String>) {
    let mut options = Options {
        filter: String::new(),
        specs: None,
        json: false,
        trace_window: 2,
        data_version: None,
        paths: Vec::new(),
        render: None,
    };
    let mut tui = false;
    let mut render = RenderFlags::default();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--path" => options.paths.push(PathBuf::from(
                args.next().unwrap_or_else(|| usage_and_exit()),
            )),
            "--filter" => options.filter = args.next().unwrap_or_else(|| usage_and_exit()),
            "--specs" => {
                options.specs = Some(PathBuf::from(
                    args.next().unwrap_or_else(|| usage_and_exit()),
                ))
            }
            "--json" => options.json = true,
            "--tui" => tui = true,
            "--trace-window" => {
                options.trace_window = args
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or_else(|| usage_and_exit())
            }
            "--mc-version" | "--data-version" => {
                let raw = args.next().unwrap_or_else(|| usage_and_exit());
                match nucleation::dataconverter::resolve_mc_version(&raw) {
                    Some(dv) => options.data_version = Some(dv),
                    None => {
                        eprintln!(
                            "{arg} expects 'latest', a known MC version (e.g. {}, 26.2, 1.21.11), or a non-negative integer data version; got '{raw}'",
                            nucleation::dataconverter::LATEST_MC_VERSION
                        );
                        std::process::exit(2);
                    }
                }
            }
            other if render.accept(other, &mut args) => {}
            other if other.starts_with("--") => usage_and_exit(),
            other => options.paths.push(PathBuf::from(other)),
        }
    }
    options.render = render.finish();
    // `-` means the path list arrives on stdin, one per line — the
    // `find … | nucleation test -` shape.
    if options.paths.iter().any(|p| super::io::is_stdio(p)) {
        options.paths.retain(|p| !super::io::is_stdio(p));
        match super::io::paths_from_stdin() {
            Ok(mut piped) => options.paths.append(&mut piped),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(2);
            }
        }
    }
    if options.paths.is_empty() {
        usage_and_exit();
    }
    if tui {
        let screen = crate::tui::Screen::Tests(crate::tui::tests_screen::TestsState::new(
            options.paths.clone(),
            options.specs.clone(),
            options.trace_window,
        ));
        match crate::tui::run(screen) {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("terminal error: {e}");
                std::process::exit(2);
            }
        }
    }

    let files = discover_or_exit(&options.paths, &options.filter);
    let mut rows: Vec<(PathBuf, FileOutcome)> = Vec::new();
    for (root, file) in files {
        if is_anvil_world(&file) {
            rows.extend(run_anvil_world_rows(&file, &options));
        } else {
            rows.push((file.clone(), run_file_caught(&root, &file, &options)));
        }
    }
    if rows.is_empty() {
        eprintln!("no test files matched");
        std::process::exit(2);
    }
    let code = if options.json {
        print_json(&rows)
    } else {
        print_grid(&rows)
    };
    std::process::exit(code);
}

/// Whether `path` is an Anvil world directory (`level.dat` + `region/` or 26.x
/// `dimensions/minecraft/overworld/region/`).
pub(crate) fn is_anvil_world(path: &Path) -> bool {
    path.is_dir()
        && path.join("level.dat").is_file()
        && (path.join("region").is_dir()
            || path.join("dimensions/minecraft/overworld/region").is_dir())
}

/// [`run_file`], with the harness's panics (a structure it refuses to
/// half-simulate) turned into a broken row rather than the end of the run.
pub(crate) fn run_file_caught(root: &Path, file: &Path, options: &Options) -> FileOutcome {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_file(root, file, options)
    }))
    .unwrap_or_else(|panic| {
        let why = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("the harness panicked");
        FileOutcome::Broken(why.to_string())
    })
}

/// [`discover`], exiting with status 2 when a path does not exist or nothing
/// matched. A mistyped path in CI must not read as "0 failures".
pub(crate) fn discover_or_exit(paths: &[PathBuf], filter: &str) -> Vec<(PathBuf, PathBuf)> {
    if let Some(missing) = paths.iter().find(|p| !p.exists()) {
        eprintln!("no such file or directory: {}", missing.display());
        std::process::exit(2);
    }
    let files = discover(paths, filter);
    if files.is_empty() {
        eprintln!("no test files matched");
        std::process::exit(2);
    }
    files
}

/// Walk each path; a directory yields its files recursively (sorted), a file
/// yields itself. Returns `(scan root, file)` so `--specs` can mirror the
/// relative path. Only schematics and descriptors are picked up, so renders and
/// notes saved beside them are not mistaken for broken schematics. Sidecar
/// descriptors ride along with their structure rather than being rows of their
/// own.
pub(crate) fn discover(paths: &[PathBuf], filter: &str) -> Vec<(PathBuf, PathBuf)> {
    fn walk(root: &Path, dir: &Path, filter: &str, into: &mut Vec<(PathBuf, PathBuf)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut children: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        children.sort();
        for child in children {
            if child.is_dir() {
                // Hidden trees and build junk would dominate any walk from a
                // project root (`.git` alone is thousands of files).
                let name = child.file_name().map(|n| n.to_string_lossy().to_string());
                let name = name.unwrap_or_default();
                if name.starts_with('.') || name == "target" || name == "node_modules" {
                    continue;
                }
                if is_anvil_world(&child) {
                    into.push((root.to_path_buf(), child));
                    continue;
                }
                walk(root, &child, filter, into);
            } else if is_candidate(&child)
                && (filter.is_empty() || child.to_string_lossy().contains(filter))
            {
                into.push((root.to_path_buf(), child));
            }
        }
    }
    fn is_candidate(path: &Path) -> bool {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.starts_with('.') {
            return false;
        }
        // A descriptor is a row of its own only when it stands alone; one with
        // its `.snbt` twin beside it rides along as that structure's sidecar,
        // and one beside a schematic that embeds a test is what was embedded.
        if name.ends_with(".test.json") {
            return !path.with_extension("").with_extension("snbt").is_file()
                && !has_self_testing_twin(path);
        }
        // Anything with a schematic's extension is expected to load, and fails
        // loudly if it does not.
        path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
            SCHEMATIC_EXTENSIONS
                .iter()
                .any(|s| s.eq_ignore_ascii_case(e))
        })
    }
    /// Whether a schematic named like this descriptor carries a test itself.
    fn has_self_testing_twin(descriptor: &Path) -> bool {
        SCHEMATIC_EXTENSIONS
            .iter()
            .map(|ext| descriptor.with_extension("").with_extension(ext))
            .filter(|twin| twin.is_file())
            .any(|twin| read_schematic(&twin).is_ok_and(|s| s.metadata.embedded_test.is_some()))
    }
    let mut files = Vec::new();
    for path in paths {
        if is_anvil_world(path) {
            files.push((path.clone(), path.clone()));
        } else if path.is_dir() {
            walk(path, path, filter, &mut files);
        } else if path.is_file() {
            // A file named directly bypasses the filter; its parent is its root.
            let root = path.parent().unwrap_or(Path::new(".")).to_path_buf();
            files.push((root, path.clone()));
        }
    }
    files
}

pub(crate) fn run_file(root: &Path, path: &Path, options: &Options) -> FileOutcome {
    if is_anvil_world(path) {
        return run_anvil_world_combined(path, options);
    }
    let what = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    if what.ends_with(".test.json") {
        // A standalone descriptor: its structures are the ones it names
        // (`structure` per case, defaulting to its own `<stem>.snbt`).
        run_spec(
            path,
            &path.with_extension("").with_extension("snbt"),
            &what,
            options,
        )
    } else if path.extension().is_some_and(|e| e == "snbt") {
        run_snbt(root, path, &what, options)
    } else {
        run_schematic(path, &what, options)
    }
}

/// Scan an Anvil oracle world and run each matching plot as its own row.
fn run_anvil_world_rows(world_dir: &Path, options: &Options) -> Vec<(PathBuf, FileOutcome)> {
    let scanned = match scan(world_dir) {
        Ok(scanned) => scanned,
        Err(why) => return vec![(world_dir.to_path_buf(), FileOutcome::Broken(why))],
    };
    let truth = Truth::load(world_dir).ok().flatten();
    let override_label = options
        .data_version
        .map(|dv| {
            nucleation::dataconverter::mc_version_for_data_version(dv)
                .map(str::to_string)
                .unwrap_or_else(|| format!("data-version-{dv}"))
        });
    let fallback_version = format!("data-version-{}", scanned.data_version);
    let version = match (options.data_version, override_label.as_deref(), truth.as_ref()) {
        (Some(dv), Some(label), _) => (label, dv),
        (_, _, Some(t)) => (t.mc_version.as_str(), t.data_version),
        _ => (fallback_version.as_str(), scanned.data_version),
    };
    let mut rows = Vec::new();
    for (chest, why) in &scanned.broken {
        let label = format!("chest@{},{},{}", chest[0], chest[1], chest[2]);
        if options.filter.is_empty() || label.contains(&options.filter) {
            rows.push((world_dir.join(label), FileOutcome::Broken(why.clone())));
        }
    }
    for plot in &scanned.plots {
        let id = &plot.spec.id;
        let name = &plot.spec.case.name;
        if !options.filter.is_empty()
            && !id.contains(&options.filter)
            && !name.contains(&options.filter)
        {
            continue;
        }
        let start = Instant::now();
        let outcome = run_plot(plot, Engine::Interpreted, version);
        let wall = start.elapsed();
        let row_outcome = match outcome {
            Outcome::Pass(_) => {
                let render_path = options
                    .render
                    .as_ref()
                    .and_then(|ro| ro.wants(true).then(|| render_oracle_plot(plot, ro))?);
                FileOutcome::Ran(vec![CaseRun {
                    name: name.clone(),
                    ticks: plot.spec.horizon,
                    wall,
                    outcome: Ok(()),
                    render_path,
                }])
            }
            Outcome::Fail(_, why) => {
                let render_path = options
                    .render
                    .as_ref()
                    .and_then(|ro| render_oracle_plot(plot, ro));
                FileOutcome::Ran(vec![CaseRun {
                    name: name.clone(),
                    ticks: plot.spec.horizon,
                    wall,
                    outcome: Err(why),
                    render_path,
                }])
            }
            Outcome::Unsupported(why) => FileOutcome::Broken(why),
        };
        rows.push((world_dir.join(id), row_outcome));
    }
    rows
}

/// Combined single-row view of an Anvil world (used by TUI `run_file_caught`).
fn run_anvil_world_combined(world_dir: &Path, options: &Options) -> FileOutcome {
    let rows = run_anvil_world_rows(world_dir, options);
    let mut results = Vec::new();
    for (path, outcome) in rows {
        match outcome {
            FileOutcome::Ran(mut cases) => results.append(&mut cases),
            FileOutcome::Broken(why) => {
                let label = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| display_path(&path));
                results.push(CaseRun {
                    name: label,
                    ticks: 0,
                    wall: Duration::ZERO,
                    outcome: Err(why),
                    render_path: None,
                });
            }
            FileOutcome::Unported => {}
        }
    }
    if results.is_empty() {
        FileOutcome::Unported
    } else {
        FileOutcome::Ran(results)
    }
}

/// Read any schematic the `FormatManager` has an importer for.
fn read_schematic(path: &Path) -> Result<UniversalSchematic, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("reading it: {e}"))?;
    let manager = nucleation::formats::manager::get_manager();
    let manager = manager.lock().map_err(|e| format!("format manager: {e}"))?;
    manager
        .read(&bytes)
        .map_err(|e| format!("no importer recognises it: {e:?}"))
}

/// Any schematic the `FormatManager` reads: the suite is wherever the
/// importer put `metadata.embedded_test`, and the format never matters here.
fn run_schematic(path: &Path, what: &str, options: &Options) -> FileOutcome {
    let schematic = match read_schematic(path) {
        Ok(schematic) => schematic,
        Err(why) => return FileOutcome::Broken(why),
    };
    let Some(spec) = schematic.metadata.embedded_test.as_deref() else {
        return FileOutcome::Unported;
    };
    let cases = match parse_suite(spec, what) {
        Ok(cases) => cases,
        Err(e) => return FileOutcome::Broken(e),
    };
    let snbt = to_gametest_snbt(&schematic);
    let structure = match Structure::parse(&snbt) {
        Ok(structure) => structure,
        Err(e) => return FileOutcome::Broken(format!("the engine refused it: {e:?}")),
    };
    let run_options = RunOptions {
        trace_window: options.trace_window,
    };
    let mut results = Vec::new();
    for case in &cases {
        if case.structure.is_some() {
            return FileOutcome::Broken(format!(
                "\"{}\" names a separate structure file, but the carrier *is* the structure — \
                 drop the field",
                case.name
            ));
        }
        // Explicit --mc-version/--data-version wins; otherwise the file's stated
        // data version is the authority on `Entity.load` motion semantics.
        let result = run_with(
            &structure,
            case,
            options.data_version.or(schematic.metadata.source_data_version),
            &run_options,
        );
        let render_path = maybe_render_case(
            options.render.as_ref(),
            &result.outcome,
            &schematic,
            case,
            result.ticks.max(1),
            &case_slug(path, &case.name, cases.len()),
        );
        results.push(CaseRun {
            name: result.name,
            ticks: result.ticks,
            wall: result.wall,
            outcome: result.outcome,
            render_path,
        });
    }
    FileOutcome::Ran(results)
}

/// An `.snbt` structure with its descriptor beside it (`<stem>.test.json`) or
/// mirrored under `--specs`. Neither is not an error: it is an unported row.
fn run_snbt(root: &Path, path: &Path, what: &str, options: &Options) -> FileOutcome {
    let sidecar = path.with_extension("").with_extension("test.json");
    let spec_path = if sidecar.is_file() {
        Some(sidecar)
    } else {
        options.specs.as_ref().and_then(|specs| {
            let rel = path.strip_prefix(root).unwrap_or(path);
            let mirrored = specs
                .join(rel)
                .with_extension("")
                .with_extension("test.json");
            mirrored.is_file().then_some(mirrored)
        })
    };
    let Some(spec_path) = spec_path else {
        return FileOutcome::Unported;
    };
    run_spec(&spec_path, path, what, options)
}

/// A descriptor file against its structures: each case's `structure` path is
/// relative to the spec — the `cases.rs` carrier behaviour — with
/// `default_structure` when the field is absent.
fn run_spec(
    spec_path: &Path,
    default_structure: &Path,
    what: &str,
    options: &Options,
) -> FileOutcome {
    let spec = match std::fs::read_to_string(spec_path) {
        Ok(spec) => spec,
        Err(e) => return FileOutcome::Broken(format!("reading {}: {e}", spec_path.display())),
    };
    let cases = match parse_suite(&spec, what) {
        Ok(cases) => cases,
        Err(e) => return FileOutcome::Broken(e),
    };
    let run_options = RunOptions {
        trace_window: options.trace_window,
    };
    let mut results = Vec::new();
    for case in &cases {
        let structure_path = match &case.structure {
            Some(rel) => spec_path.parent().unwrap_or(Path::new(".")).join(rel),
            None => default_structure.to_path_buf(),
        };
        let structure = match load_structure(&structure_path) {
            Ok(structure) => structure,
            Err(e) => return FileOutcome::Broken(e),
        };
        // An SNBT carrier has no save version of its own to speak for unless
        // the caller passed --mc-version / --data-version.
        let result = run_with(&structure, case, options.data_version, &run_options);
        let render_path = options.render.as_ref().and_then(|ro| {
            if !ro.wants(result.outcome.is_ok()) {
                return None;
            }
            let raw = std::fs::read(&structure_path).ok()?;
            let schem = from_structure_snbt(&raw).ok()?;
            render_test_case(
                &schem,
                case,
                result.ticks.max(1),
                &case_slug(&structure_path, &case.name, cases.len()),
                ro,
            )
            .map_err(|e| eprintln!("render warning ({}): {e}", case.name))
            .ok()
        });
        results.push(CaseRun {
            name: result.name,
            ticks: result.ticks,
            wall: result.wall,
            outcome: result.outcome,
            render_path,
        });
    }
    FileOutcome::Ran(results)
}

/// Read an `.snbt` structure in either flavor: the engine's own (`blocks` +
/// compound palette), or the modern `data:`-list gametest flavor (1.21.5+,
/// what lithium ships) via nucleation's structure-SNBT importer and a re-emit
/// in the engine flavor — anything that imports to a `UniversalSchematic` is
/// a carrier.
pub(crate) fn load_structure(path: &Path) -> Result<Structure, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    parse_structure(&text)
}

/// Read structure SNBT of either flavor: the engine's own, or the one Minecraft and
/// `convert` write.
pub(crate) fn parse_structure(text: &str) -> Result<Structure, String> {
    let engine_err = match Structure::parse(text) {
        Ok(structure) => return Ok(structure),
        Err(e) => e,
    };
    match nucleation::formats::structure_snbt::from_structure_snbt(text.as_bytes()) {
        Ok(schematic) => {
            let snbt = to_gametest_snbt(&schematic);
            Structure::parse(&snbt)
                .map_err(|e| format!("the engine refused the re-emitted structure: {e:?}"))
        }
        Err(_) => Err(format!("the engine refused it: {engine_err:?}")),
    }
}

pub(crate) fn display_path(path: &Path) -> String {
    let cwd = std::env::current_dir().unwrap_or_default();
    path.strip_prefix(&cwd)
        .unwrap_or(path)
        .display()
        .to_string()
}

/// The human grid: failures in full first, then one row per file, then the
/// summary. Returns the exit code.
fn print_grid(rows: &[(PathBuf, FileOutcome)]) -> i32 {
    let (mut pass, mut fail, mut unported, mut broken) = (0usize, 0usize, 0usize, 0usize);
    let mut reports: Vec<String> = Vec::new();
    let mut grid: Vec<(String, String)> = Vec::new();

    for (path, outcome) in rows {
        let shown = display_path(path);
        match outcome {
            FileOutcome::Ran(results) => {
                let glyphs: String = results
                    .iter()
                    .map(|r| if r.outcome.is_ok() { '✓' } else { '✗' })
                    .collect();
                let wall: Duration = results.iter().map(|r| r.wall).sum();
                let mut rendered: Vec<String> = Vec::new();
                for r in results {
                    match &r.outcome {
                        Ok(()) => pass += 1,
                        Err(report) => {
                            fail += 1;
                            reports.push(format!("--- {shown}\n{report}"));
                        }
                    }
                    if let Some(p) = &r.render_path {
                        rendered.push(display_path(p));
                    }
                }
                let suffix = if rendered.is_empty() {
                    String::new()
                } else {
                    format!("  -> {}", rendered.join(", "))
                };
                grid.push((
                    shown,
                    format!(
                        "{glyphs}  {} case(s)  {}ms{suffix}",
                        results.len(),
                        wall.as_millis()
                    ),
                ));
            }
            FileOutcome::Unported => {
                unported += 1;
                grid.push((shown, "∅ unported".to_string()));
            }
            FileOutcome::Broken(why) => {
                broken += 1;
                let first_line = why.lines().next().unwrap_or("unreadable");
                grid.push((shown, format!("! {first_line}")));
            }
        }
    }

    for report in &reports {
        println!("{report}\n");
    }
    let width = grid
        .iter()
        .map(|(path, _)| path.chars().count())
        .max()
        .unwrap_or(0);
    for (path, cell) in &grid {
        println!("{path:width$}  {cell}");
    }
    println!(
        "\n{} files: {pass} pass, {fail} fail, {unported} unported, {broken} broken",
        rows.len()
    );
    i32::from(fail > 0 || broken > 0)
}

/// The same verdicts as one JSON document on stdout. Returns the exit code.
fn print_json(rows: &[(PathBuf, FileOutcome)]) -> i32 {
    let (mut pass, mut fail, mut unported, mut broken) = (0usize, 0usize, 0usize, 0usize);
    let files: Vec<serde_json::Value> = rows
        .iter()
        .map(|(path, outcome)| {
            let shown = display_path(path);
            match outcome {
                FileOutcome::Ran(results) => {
                    let cases: Vec<serde_json::Value> = results
                        .iter()
                        .map(|r| {
                            match r.outcome {
                                Ok(()) => pass += 1,
                                Err(_) => fail += 1,
                            }
                            let mut case = serde_json::json!({
                                "name": r.name,
                                "ok": r.outcome.is_ok(),
                                "ticks": r.ticks,
                                "ms": r.wall.as_millis() as u64,
                            });
                            if let Err(report) = &r.outcome {
                                case["report"] = serde_json::json!(report);
                            }
                            if let Some(render_path) = &r.render_path {
                                case["render"] = serde_json::json!(display_path(render_path));
                            }
                            case
                        })
                        .collect();
                    serde_json::json!({"path": shown, "status": "ran", "cases": cases})
                }
                FileOutcome::Unported => {
                    unported += 1;
                    serde_json::json!({"path": shown, "status": "unported"})
                }
                FileOutcome::Broken(why) => {
                    broken += 1;
                    serde_json::json!({"path": shown, "status": "broken", "error": why})
                }
            }
        })
        .collect();
    let doc = serde_json::json!({
        "files": files,
        "summary": {
            "files": rows.len(),
            "pass": pass,
            "fail": fail,
            "unported": unported,
            "broken": broken,
        },
    });
    println!("{doc}");
    i32::from(fail > 0 || broken > 0)
}

fn sanitize_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('_');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "case".to_string()
    } else {
        trimmed.chars().take(72).collect()
    }
}

fn case_slug(path: &Path, case_name: &str, total_cases: usize) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("schematic");
    if total_cases <= 1 {
        sanitize_slug(stem)
    } else {
        format!("{}__{}", sanitize_slug(stem), sanitize_slug(case_name))
    }
}

fn maybe_render_case(
    render: Option<&TestRenderOptions>,
    outcome: &Result<(), String>,
    schematic: &UniversalSchematic,
    case: &Case,
    ticks: u64,
    slug: &str,
) -> Option<PathBuf> {
    let ro = render?;
    if !ro.wants(outcome.is_ok()) {
        return None;
    }
    match render_test_case(schematic, case, ticks, slug, ro) {
        Ok(path) => Some(path),
        Err(e) => {
            eprintln!("render warning ({slug}): {e}");
            None
        }
    }
}

/// Pictures of test cases: the `--render…` flags and what they draw.
#[cfg(feature = "render")]
mod render {
    use std::path::PathBuf;
    use std::sync::Arc;

    use mc_test::{Case, SettleMode};
    use nucleation::formats::structure_nbt::from_structure_nbt;
    use nucleation::meshing::ResourcePackSource;
    use nucleation::rendering::ticks::{
        Action as RenderAction, CameraKey, ExtraAction, Playback, TickMovie, TickPlan,
    };
    use nucleation::rendering::RenderConfig;
    use nucleation::tick::TickSettleMode;
    use nucleation::UniversalSchematic;

    use crate::usage_and_exit;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum RenderScope {
        All,
        FailuresOnly,
    }

    #[derive(Clone)]
    pub(crate) struct TestRenderOptions {
        out_dir: PathBuf,
        scope: RenderScope,
        format: String,
        config: RenderConfig,
        fps: f64,
        tick_ms: f64,
        speed: f64,
        hold_start_ms: u32,
        hold_end_ms: u32,
        overlay: bool,
        poster_tick: Option<f64>,
        camera: Vec<CameraKey>,
        ffmpeg: Option<PathBuf>,
        pack: Arc<ResourcePackSource>,
    }

    impl TestRenderOptions {
        /// Whether a case that passed (or did not) gets a picture.
        pub(super) fn wants(&self, passed: bool) -> bool {
            self.scope == RenderScope::All || !passed
        }
    }

    /// The render flags as they are read; [`RenderFlags::finish`] checks them.
    pub(super) struct RenderFlags {
        out_dir: Option<PathBuf>,
        scope: RenderScope,
        format: String,
        pack: Option<PathBuf>,
        config: RenderConfig,
        fps: f64,
        tick_ms: f64,
        speed: f64,
        hold_start_ms: u32,
        hold_end_ms: u32,
        overlay: bool,
        poster_tick: Option<f64>,
        camera: Vec<CameraKey>,
        ffmpeg: Option<PathBuf>,
    }

    impl Default for RenderFlags {
        fn default() -> Self {
            let mut config = RenderConfig::isometric();
            config.width = 960;
            config.height = 720;
            config.sphere_fit = false; // default tight framing for crisp test renders
            Self {
                out_dir: None,
                scope: RenderScope::All,
                format: "gif".to_string(),
                pack: None,
                config,
                fps: 20.0,
                tick_ms: 50.0,
                speed: 1.0,
                hold_start_ms: 250,
                hold_end_ms: 750,
                overlay: false,
                poster_tick: None,
                camera: Vec::new(),
                ffmpeg: None,
            }
        }
    }

    impl RenderFlags {
        /// Take `flag`, and its value from `args`. False if it is not a render flag.
        pub(super) fn accept(
            &mut self,
            flag: &str,
            args: &mut impl Iterator<Item = String>,
        ) -> bool {
            match flag {
                "--render" => {
                    self.out_dir = Some(PathBuf::from(
                        args.next().unwrap_or_else(|| usage_and_exit()),
                    ));
                    self.scope = RenderScope::All;
                }
                "--render-failures" => {
                    self.out_dir = Some(PathBuf::from(
                        args.next().unwrap_or_else(|| usage_and_exit()),
                    ));
                    self.scope = RenderScope::FailuresOnly;
                }
                "--render-format" => {
                    self.format = args
                        .next()
                        .unwrap_or_else(|| usage_and_exit())
                        .trim_start_matches('.')
                        .to_ascii_lowercase();
                }
                "--pack" => {
                    self.pack = Some(PathBuf::from(
                        args.next().unwrap_or_else(|| usage_and_exit()),
                    ));
                }
                "--width" => {
                    self.config.width = args
                        .next()
                        .and_then(|n| n.parse().ok())
                        .unwrap_or_else(|| usage_and_exit());
                }
                "--height" => {
                    self.config.height = args
                        .next()
                        .and_then(|n| n.parse().ok())
                        .unwrap_or_else(|| usage_and_exit());
                }
                "--yaw" => {
                    self.config.yaw = args
                        .next()
                        .and_then(|n| n.parse().ok())
                        .unwrap_or_else(|| usage_and_exit());
                }
                "--pitch" => {
                    self.config.pitch = args
                        .next()
                        .and_then(|n| n.parse().ok())
                        .unwrap_or_else(|| usage_and_exit());
                }
                "--zoom" => {
                    self.config.zoom = args
                        .next()
                        .and_then(|n| n.parse().ok())
                        .unwrap_or_else(|| usage_and_exit());
                }
                "--tight" => self.config.sphere_fit = false,
                "--sphere-fit" => self.config.sphere_fit = true,
                "--transparent" => self.config.background = Some([0.0; 4]),
                "--overlay" => self.overlay = true,
                "--fps" => {
                    self.fps = args
                        .next()
                        .and_then(|n| n.parse().ok())
                        .unwrap_or_else(|| usage_and_exit());
                }
                "--tick-ms" => {
                    self.tick_ms = args
                        .next()
                        .and_then(|n| n.parse().ok())
                        .unwrap_or_else(|| usage_and_exit());
                }
                "--speed" => {
                    self.speed = args
                        .next()
                        .and_then(|n| n.parse().ok())
                        .unwrap_or_else(|| usage_and_exit());
                }
                "--hold-start-ms" => {
                    self.hold_start_ms = args
                        .next()
                        .and_then(|n| n.parse().ok())
                        .unwrap_or_else(|| usage_and_exit());
                }
                "--hold-end-ms" => {
                    self.hold_end_ms = args
                        .next()
                        .and_then(|n| n.parse().ok())
                        .unwrap_or_else(|| usage_and_exit());
                }
                "--poster-tick" => {
                    self.poster_tick = Some(
                        args.next()
                            .and_then(|n| n.parse().ok())
                            .unwrap_or_else(|| usage_and_exit()),
                    );
                }
                "--camera" => {
                    let raw = args.next().unwrap_or_else(|| usage_and_exit());
                    match parse_camera_key(&raw) {
                        Ok(key) => self.camera.push(key),
                        Err(e) => {
                            eprintln!("{e}");
                            std::process::exit(2);
                        }
                    }
                }
                "--ffmpeg" => {
                    self.ffmpeg = Some(PathBuf::from(
                        args.next().unwrap_or_else(|| usage_and_exit()),
                    ));
                }
                _ => return false,
            }
            true
        }

        /// The options, if a render was asked for. Exits with status 2 on a bad one.
        pub(super) fn finish(mut self) -> Option<TestRenderOptions> {
            let out_dir = self.out_dir?;
            if !matches!(self.format.as_str(), "gif" | "mp4" | "webm" | "mov" | "png") {
                eprintln!("--render-format must be gif, mp4, webm, mov, or png");
                std::process::exit(2);
            }
            if self.config.width == 0
                || self.config.height == 0
                || self.config.width > 8192
                || self.config.height > 8192
            {
                eprintln!("render dimensions must be in 1..8192");
                std::process::exit(2);
            }
            if ![self.config.yaw, self.config.pitch, self.config.zoom]
                .iter()
                .all(|v| v.is_finite())
                || self.config.zoom <= 0.0
            {
                eprintln!("camera values must be finite and zoom positive");
                std::process::exit(2);
            }
            if !self.fps.is_finite()
                || !(1.0..=240.0).contains(&self.fps)
                || !self.speed.is_finite()
                || self.speed <= 0.0
                || !self.tick_ms.is_finite()
                || self.tick_ms <= 0.0
            {
                eprintln!("invalid playback timing (--fps, --speed, --tick-ms)");
                std::process::exit(2);
            }
            if let Err(e) = std::fs::create_dir_all(&out_dir) {
                eprintln!("creating render dir {}: {e}", out_dir.display());
                std::process::exit(2);
            }
            let pack_path = self
                .pack
                .or_else(|| std::env::var_os("NUCLEATION_PACK").map(PathBuf::from));
            let pack = if let Some(path) = pack_path {
                match std::fs::read(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|bytes| {
                        ResourcePackSource::from_bytes_with_builtin_fallback(&bytes)
                            .map_err(|e| format!("loading pack {}: {e}", path.display()))
                    }) {
                    Ok(pack) => Arc::new(pack),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(2);
                    }
                }
            } else {
                Arc::new(ResourcePackSource::builtin_procedural())
            };
            self.camera.sort_by_key(|k| k.tick);
            Some(TestRenderOptions {
                out_dir,
                scope: self.scope,
                format: self.format,
                config: self.config,
                fps: self.fps,
                tick_ms: self.tick_ms,
                speed: self.speed,
                hold_start_ms: self.hold_start_ms,
                hold_end_ms: self.hold_end_ms,
                overlay: self.overlay,
                poster_tick: self.poster_tick,
                camera: self.camera,
                ffmpeg: self.ffmpeg,
                pack,
            })
        }
    }

    fn parse_camera_key(raw: &str) -> Result<CameraKey, String> {
        let (tick_s, vals_s) = raw
            .split_once(':')
            .ok_or("--camera needs TICK:YAW,PITCH,ZOOM[,PAN_X,PAN_Y,PAN_Z]")?;
        let tick: u64 = tick_s
            .parse()
            .map_err(|_| format!("invalid camera tick: {tick_s:?}"))?;
        let parsed: Vec<f32> = vals_s
            .split(',')
            .map(|s| {
                s.parse::<f32>()
                    .map_err(|_| format!("invalid camera value: {s:?}"))
            })
            .collect::<Result<_, _>>()?;
        if parsed.len() != 3 && parsed.len() != 6 {
            return Err("--camera needs 3 or 6 comma-separated values".into());
        }
        let mut values = [0.0; 6];
        values[..parsed.len()].copy_from_slice(&parsed);
        if !values.iter().all(|n| n.is_finite()) || values[2] <= 0.0 {
            return Err("camera values must be finite and zoom positive".into());
        }
        Ok(CameraKey { tick, values })
    }

    pub(super) fn render_oracle_plot(
        plot: &mc_test::oracle_world::scan::Plot,
        ro: &TestRenderOptions,
    ) -> Option<PathBuf> {
        let bytes = match plot.template_nbt_bytes() {
            Ok(b) => b,
            Err(e) => {
                eprintln!("render warning ({}): {e}", plot.spec.id);
                return None;
            }
        };
        let schematic = match from_structure_nbt(&bytes) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("render warning ({}): {e:?}", plot.spec.id);
                return None;
            }
        };
        let ticks = plot.spec.horizon.max(1);
        match render_test_case(&schematic, &plot.spec.case, ticks, &plot.spec.id, ro) {
            Ok(path) => Some(path),
            Err(e) => {
                eprintln!("render warning ({}): {e}", plot.spec.id);
                None
            }
        }
    }

    fn convert_settle(mode: SettleMode) -> TickSettleMode {
        match mode {
            SettleMode::Placement => TickSettleMode::Placement,
            SettleMode::Quiet => TickSettleMode::Quiet,
            SettleMode::InWorld => TickSettleMode::InWorld,
        }
    }

    pub(super) fn render_test_case(
        schematic: &UniversalSchematic,
        case: &Case,
        ticks: u64,
        slug: &str,
        ro: &TestRenderOptions,
    ) -> Result<PathBuf, String> {
        let bb = schematic.get_bounding_box();
        let offset = [bb.min.0, bb.min.1, bb.min.2];
        let to_input = |p: [i32; 3]| [p[0] + offset[0], p[1] + offset[1], p[2] + offset[2]];
        let to_input_f = |p: [f64; 3]| {
            [
                p[0] + f64::from(offset[0]),
                p[1] + f64::from(offset[1]),
                p[2] + f64::from(offset[2]),
            ]
        };

        let mut actions = Vec::new();
        let mut extra_actions = Vec::new();
        let max_action_tick = case.actions.iter().map(|a| a.tick).max().unwrap_or(0);
        let total_ticks = ticks.max(max_action_tick + 1).max(1);

        for a in &case.actions {
            if let Some(p) = a.use_pos {
                actions.push(RenderAction {
                    tick: a.tick,
                    pos: to_input(p),
                    state: None,
                });
            }
            if let Some(p) = a.place {
                let state = a
                    .state
                    .clone()
                    .unwrap_or_else(|| "minecraft:air".to_string());
                actions.push(RenderAction {
                    tick: a.tick,
                    pos: to_input(p),
                    state: Some(state),
                });
            }
            if let Some(ins) = &a.insert {
                extra_actions.push(ExtraAction::Insert {
                    tick: a.tick,
                    pos: to_input(ins.at),
                    slot: ins.slot,
                    item: ins.id.clone(),
                    count: ins.count,
                });
            }
            if let Some(drop) = &a.drop {
                extra_actions.push(ExtraAction::DropItem {
                    tick: a.tick,
                    at: to_input_f(drop.at),
                    item: drop.id.clone(),
                    count: drop.count,
                });
            }
            if let Some(p) = a.stand {
                extra_actions.push(ExtraAction::Stand {
                    tick: a.tick,
                    pos: to_input(p),
                });
            }
            if let Some(arr) = &a.arrow {
                extra_actions.push(ExtraAction::Arrow {
                    tick: a.tick,
                    at: to_input_f(arr.at),
                    motion: arr.motion,
                    owner: arr.owner,
                });
            }
            if let Some(wc) = &a.wind_charge {
                extra_actions.push(ExtraAction::WindCharge {
                    tick: a.tick,
                    at: to_input_f(wc.at),
                    motion: wc.motion,
                    entity_kind: wc.kind.clone(),
                });
            }
        }

        let plan = TickPlan {
            ticks: total_ticks,
            warmup: case.setup,
            seed: case.seed.unwrap_or(0),
            unseeded: case.seed.is_none(),
            settle: convert_settle(case.settle),
            origin: (case.origin != [0, 0, 0]).then_some(case.origin),
            actions,
            extra_actions,
            random_ticks: case.random_ticks,
            ..TickPlan::default()
        };

        let mut camera = ro.camera.clone();
        camera.retain(|k| k.tick <= total_ticks);
        if camera.first().is_some_and(|c| c.tick != 0) {
            camera.insert(
                0,
                CameraKey {
                    tick: 0,
                    values: [
                        ro.config.yaw,
                        ro.config.pitch,
                        ro.config.zoom,
                        0.0,
                        0.0,
                        0.0,
                    ],
                },
            );
        }

        let poster_tick = if ro.format == "png" {
            Some(
                ro.poster_tick
                    .unwrap_or(total_ticks as f64)
                    .min(total_ticks as f64),
            )
        } else {
            None
        };

        let playback = Playback {
            fps: ro.fps,
            tick_ms: ro.tick_ms,
            speed: ro.speed,
            hold_start_ms: ro.hold_start_ms,
            hold_end_ms: ro.hold_end_ms,
            camera,
            overlay: ro.overlay,
            poster_tick,
        };

        let out_path = ro.out_dir.join(format!("{slug}.{}", ro.format));
        let movie = TickMovie::capture(schematic, &ro.pack, &plan)?;
        movie.render_to_file(&ro.config, &playback, &out_path, ro.ffmpeg.as_deref())?;
        Ok(out_path)
    }
}

/// The same names without a renderer. [`TestRenderOptions`] has no values here,
/// so nothing past the flags can ask for a picture.
#[cfg(not(feature = "render"))]
mod render {
    use std::path::PathBuf;

    use mc_test::oracle_world::scan::Plot;
    use mc_test::Case;
    use nucleation::UniversalSchematic;

    pub(crate) enum TestRenderOptions {}

    impl TestRenderOptions {
        pub(super) fn wants(&self, _passed: bool) -> bool {
            match *self {}
        }
    }

    #[derive(Default)]
    pub(super) struct RenderFlags {}

    impl RenderFlags {
        /// Exits with status 2 when a render is asked for, rather than running the
        /// tests and leaving out the pictures.
        pub(super) fn accept(
            &mut self,
            flag: &str,
            _args: &mut impl Iterator<Item = String>,
        ) -> bool {
            if matches!(flag, "--render" | "--render-failures") {
                eprintln!(
                    "{flag} is compiled out — rebuild with:\n\
                     \x20 cargo install --path services/cli --features render"
                );
                std::process::exit(2);
            }
            false
        }

        pub(super) fn finish(self) -> Option<TestRenderOptions> {
            None
        }
    }

    pub(super) fn render_oracle_plot(_plot: &Plot, ro: &TestRenderOptions) -> Option<PathBuf> {
        match *ro {}
    }

    pub(super) fn render_test_case(
        _schematic: &UniversalSchematic,
        _case: &Case,
        _ticks: u64,
        _slug: &str,
        ro: &TestRenderOptions,
    ) -> Result<PathBuf, String> {
        match *ro {}
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// A format registered later has to be added to the scan, or left out on
    /// purpose here.
    #[test]
    fn a_scan_covers_every_registered_schematic_format() {
        let manager = nucleation::formats::manager::get_manager();
        let manager = manager.lock().unwrap();
        let mut schematic = UniversalSchematic::new("probe".to_string());
        schematic.set_block_str(0, 0, 0, "minecraft:stone");
        let scanned: BTreeSet<String> = SCHEMATIC_EXTENSIONS
            .iter()
            .map(|ext| {
                let bytes = manager
                    .write_auto(&format!("probe.{ext}"), &schematic, None)
                    .unwrap_or_else(|e| panic!(".{ext}: {e}"));
                manager.detect_format(&bytes).unwrap().to_lowercase()
            })
            .collect();
        let registered: BTreeSet<String> = manager
            .list_exporters()
            .iter()
            .map(|name| name.to_lowercase())
            .filter(|name| name != "world")
            .collect();
        assert_eq!(scanned, registered);
    }
}
