//! Headless runner for schematics that describe and test themselves.
//!
//! ```text
//! cargo schem-bench inspect  <file>
//! cargo schem-bench test     <file|dir>... [--json]
//! cargo schem-bench bench    <file|dir>... [--json] [--samples N] [--min-ms N]
//! cargo schem-bench exec     <file> --inputs '{"a": 3, "b": 4}' [--budget TICKS] [--json]
//! cargo schem-bench serve    <file>
//! cargo schem-bench codegen  <file|dir>... --lang python|typescript|json-schema [--out PATH]
//! cargo schem-bench annotate <file> <book.insign>... --out <file>
//! ```
//!
//! Everything it needs — typed ports, tests, benchmark profile — is read from
//! the Insign signs and books inside the schematic. Times are game ticks.

use nucleation::insign;
use nucleation::io_contract::codegen::{generate, StubLanguage, StubSource};
use nucleation::io_contract::{IoMapping, TestStep};
use nucleation::simulation::typed_executor::selftest::typed_inputs;
use nucleation::simulation::typed_executor::{
    bench_circuit, run_step, run_suite, BackendCircuitExecutor, BenchOptions, BenchReport,
    InsignCircuit, SuiteReport,
};
use nucleation::UniversalSchematic;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const USAGE: &str = "\
schem-bench: run self-testing schematics headlessly

  inspect  <file>                  show the cell header, typed ports and tests
  test     <file|dir>...           run every embedded test
  bench    <file|dir>...           measure ticks/sec and call latency
  exec     <file> --inputs JSON    call the circuit as a function
  serve    <file>                  answer one JSON step per line of stdin
  codegen  <file|dir>... --lang L  write a typed client: python, typescript
                                   or json-schema
  annotate <file> <book.insign>... --out FILE
                                   add Insign books in a chest at the corner

options:
  --json           machine-readable output
  --samples N      timed samples per circuit (bench, default 11)
  --min-ms N       minimum measured time per sample (bench, default 40)
  --budget TICKS   settle budget in game ticks (exec, default 2000)
  --out PATH       output file; for codegen of several circuits, a directory";

struct Args {
    paths: Vec<PathBuf>,
    json: bool,
    inputs: Option<String>,
    budget: u32,
    bench: BenchOptions,
    language: Option<StubLanguage>,
    out: Option<PathBuf>,
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut parsed = Args {
        paths: Vec::new(),
        json: false,
        inputs: None,
        budget: 2_000,
        bench: BenchOptions::default(),
        language: None,
        out: None,
    };
    let mut args = args;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        let number = |s: String| s.parse::<u32>().map_err(|e| format!("{arg}: {e}"));
        match arg.as_str() {
            "--json" => parsed.json = true,
            "--inputs" => parsed.inputs = Some(value()?),
            "--budget" => parsed.budget = number(value()?)?,
            "--samples" => parsed.bench.samples = number(value()?)?.max(1) as usize,
            "--min-ms" => parsed.bench.min_sample = Duration::from_millis(number(value()?)?.into()),
            "--out" => parsed.out = Some(value()?.into()),
            "--lang" => {
                let name = value()?;
                let language =
                    StubLanguage::parse(&name).ok_or(format!("unknown language {name}"))?;
                parsed.language = Some(language);
            }
            flag if flag.starts_with('-') => return Err(format!("unknown option {flag}")),
            path => parsed.paths.push(path.into()),
        }
    }
    if parsed.paths.is_empty() {
        return Err("no schematic given".to_string());
    }
    Ok(parsed)
}

/// Expand directories to the `.schem` files under them, sorted.
fn collect(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                walk(&path, out)?;
            } else if path.extension().is_some_and(|e| e == "schem") {
                out.push(path);
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    for path in paths {
        if path.is_dir() {
            walk(path, &mut files).map_err(|e| format!("{}: {e}", path.display()))?;
        } else {
            files.push(path.clone());
        }
    }
    files.sort();
    if files.is_empty() {
        return Err("no .schem files found".to_string());
    }
    Ok(files)
}

fn load(path: &Path) -> Result<InsignCircuit, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let schematic = UniversalSchematic::from_schematic(&bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    InsignCircuit::from_schematic(&schematic).map_err(|e| format!("{}: {e}", path.display()))
}

fn ports(ports: &std::collections::HashMap<String, IoMapping>) -> BTreeMap<&String, &IoMapping> {
    ports.iter().collect()
}

fn inspect(args: &Args) -> Result<bool, String> {
    for path in collect(&args.paths)? {
        let circuit = load(&path)?;
        if args.json {
            let out = json!({
                "file": path,
                "cell": circuit.header,
                "io": circuit.layout,
                "suite": circuit.suite,
            });
            println!("{out:#}");
            continue;
        }
        let version = circuit
            .header
            .as_ref()
            .and_then(|h| h.version.as_deref())
            .unwrap_or("-");
        println!("{} {version}  ({})", circuit.name(), path.display());
        for (key, value) in &circuit.suite.doc {
            println!("  {key}: {}", value.as_str().unwrap_or(&value.to_string()));
        }
        for (title, list) in [
            ("inputs", ports(&circuit.layout.inputs)),
            ("outputs", ports(&circuit.layout.outputs)),
        ] {
            println!("  {title}:");
            for (name, port) in list {
                println!(
                    "    {name}: {:?}, {:?} over {} wire(s), bit 0 at {:?}",
                    port.io_type,
                    port.layout,
                    port.positions.len(),
                    port.positions[0]
                );
            }
        }
        println!("  tests:");
        for test in &circuit.suite.tests {
            println!("    {} ({} steps)", test.name, test.steps.len());
        }
        if let Some(bench) = &circuit.suite.bench {
            println!(
                "  bench: {}, {} ticks{}",
                bench.workload,
                bench.horizon,
                bench
                    .stimulus
                    .as_ref()
                    .map_or(String::new(), |s| format!(", replays `{s}`"))
            );
        }
    }
    Ok(true)
}

/// Schematics tested at the same time.
const TEST_THREADS: usize = 4;

fn test(args: &Args) -> Result<bool, String> {
    let files = collect(&args.paths)?;
    let run = |path: &PathBuf| {
        load(path)
            .and_then(|c| run_suite(&c))
            .unwrap_or_else(|error| SuiteReport::unrunnable(&path.display().to_string(), error))
    };
    // Tests count ticks, not time, so files may run side by side.
    let next = AtomicUsize::new(0);
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        for _ in 0..TEST_THREADS {
            let send = send.clone();
            let (files, next, run) = (&files, &next, &run);
            scope.spawn(move || {
                while let Some(path) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if send.send((path.clone(), run(path))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(send);
        print_tests(args, files.len(), receive)
    })
}

/// Print each report as it arrives, then the totals.
fn print_tests(
    args: &Args,
    files: usize,
    arriving: std::sync::mpsc::Receiver<(PathBuf, SuiteReport)>,
) -> Result<bool, String> {
    let (mut passed, mut total, mut reports) = (0, 0, Vec::new());
    for (path, report) in arriving {
        total += report.tests.len().max(1);
        passed += report.tests.iter().filter(|t| t.passed).count();
        if !args.json {
            let verdict = if report.passed() { "ok  " } else { "FAIL" };
            println!("{verdict} {}", path.display());
            if report.tests.is_empty() {
                println!("       carries no tests");
            }
            for t in &report.tests {
                let skew = t.steps.iter().map(|s| s.skew).max().unwrap_or(0);
                println!(
                    "     {} {:<18} {:>4} steps  settle <= {:>4} gt  skew <= {:>3} gt",
                    if t.passed { "+" } else { "x" },
                    t.name,
                    t.steps.len(),
                    t.worst_settle(),
                    skew
                );
                for failure in t.failures().iter().take(8) {
                    println!("         {failure}");
                }
            }
        }
        reports.push((path, report));
    }
    reports.sort_by(|a, b| a.0.cmp(&b.0));
    if args.json {
        let out: Vec<_> = reports
            .iter()
            .map(
                |(path, report)| json!({"file": path, "passed": report.passed(), "report": report}),
            )
            .collect();
        println!("{:#}", json!(out));
    } else {
        println!("\n{passed}/{total} tests passed in {files} schematics");
    }
    Ok(reports.iter().all(|(_, r)| r.passed()))
}

/// Three significant digits, with thousands grouped by suffix.
fn human(n: f64) -> String {
    match n {
        n if n >= 1e6 => format!("{:.2}M", n / 1e6),
        n if n >= 1e3 => format!("{:.1}k", n / 1e3),
        n => format!("{n:.0}"),
    }
}

/// Relative IQR above which a measurement is called out.
const NOISY: f64 = 0.10;

fn bench(args: &Args) -> Result<bool, String> {
    let mut reports: Vec<(PathBuf, BenchReport)> = Vec::new();
    let mut ok = true;
    for path in collect(&args.paths)? {
        match load(&path).and_then(|c| bench_circuit(&c, &args.bench)) {
            Ok(report) => reports.push((path, report)),
            Err(e) => {
                eprintln!("FAIL {}: {e}", path.display());
                ok = false;
            }
        }
    }
    if args.json {
        let rows: Vec<_> = reports
            .iter()
            .map(|(path, report)| json!({"file": path, "report": report}))
            .collect();
        println!("{:#}", json!(rows));
        return Ok(ok);
    }
    println!(
        "Median of {} samples; IQR is the spread of the middle half, relative to the median.\n",
        args.bench.samples
    );
    println!("| circuit | workload | blocks | load ms | ticks/s | IQR | calls/s | call p50 | call p95 | settle |");
    println!("|---|---|--:|--:|--:|--:|--:|--:|--:|--:|");
    let cell = |v: Option<String>| v.unwrap_or_else(|| "-".to_string());
    for (_, r) in &reports {
        println!(
            "| {} | {} | {} | {:.1} | {} | {:.1}% | {} | {} | {} | {} |",
            r.circuit,
            r.workload,
            r.blocks,
            r.load_ms,
            human(r.ticks_per_sec.median),
            r.iqr * 100.0,
            cell(r.calls_per_sec.map(|c| human(c.median))),
            cell(r.call_us_p50.map(|us| format!("{us:.1} us"))),
            cell(r.call_us_p95.map(|us| format!("{us:.1} us"))),
            cell(r.settle_ticks.map(|t| format!("{t} gt"))),
        );
    }
    let noisy: Vec<&str> = reports
        .iter()
        .filter(|(_, r)| r.iqr > NOISY)
        .map(|(_, r)| r.circuit.as_str())
        .collect();
    if !noisy.is_empty() {
        println!(
            "\nIQR above {:.0}%, so compare these with care: {}. Try an idle machine or a larger --min-ms.",
            NOISY * 100.0,
            noisy.join(", ")
        );
    }
    Ok(ok)
}

fn exec(args: &Args) -> Result<bool, String> {
    let [path] = args.paths.as_slice() else {
        return Err("exec takes exactly one schematic".to_string());
    };
    let inputs = args.inputs.as_deref().unwrap_or("{}");
    let inputs = serde_json::from_str(inputs).map_err(|e| format!("--inputs: {e}"))?;
    let circuit = load(path)?;
    let mut executor = BackendCircuitExecutor::for_insign(&circuit)?;
    let inputs = typed_inputs(&executor, &inputs)?;
    let trace = executor.execute_traced(&inputs, args.budget)?;
    let outputs: BTreeMap<_, _> = trace
        .outputs
        .iter()
        .map(|(name, value)| (name, value.to_json()))
        .collect();
    if args.json {
        let out = json!({
            "outputs": outputs,
            "timing": trace.timing,
            "settle_ticks": trace.settle_ticks,
            "ticks": trace.ticks,
            "quiescent": trace.quiescent,
        });
        println!("{out:#}");
    } else {
        println!("{}", json!(outputs));
        eprintln!(
            "settled in {} game ticks{}",
            trace.settle_ticks,
            if trace.quiescent {
                ""
            } else {
                " (still active when the budget ran out)"
            }
        );
    }
    Ok(true)
}

/// A session: one world, one JSON step per input line, one JSON reply each.
///
/// The first reply names the circuit. A line `{"reset": true}` returns to the
/// saved state. A bad line is answered with `{"error": ...}` and changes nothing
/// it can avoid changing; the session goes on.
fn serve(args: &Args) -> Result<bool, String> {
    let [path] = args.paths.as_slice() else {
        return Err("serve takes exactly one schematic".to_string());
    };
    let circuit = load(path)?;
    let mut executor = BackendCircuitExecutor::for_insign(&circuit)?;
    let mut answer = |line: &str| -> Result<serde_json::Value, String> {
        let message: serde_json::Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
        if message.get("reset") == Some(&json!(true)) {
            executor.reset()?;
            return Ok(json!({"reset": true}));
        }
        let step: TestStep = serde_json::from_value(message).map_err(|e| e.to_string())?;
        let report = run_step(&mut executor, &step)?;
        serde_json::to_value(report).map_err(|e| e.to_string())
    };
    let mut out = std::io::stdout().lock();
    let mut send = |reply: serde_json::Value| {
        writeln!(out, "{reply}")
            .and_then(|()| out.flush())
            .map_err(|e| e.to_string())
    };
    send(json!({"circuit": circuit.name()}))?;
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        if !line.trim().is_empty() {
            send(answer(&line).unwrap_or_else(|error| json!({ "error": error })))?;
        }
    }
    Ok(true)
}

fn codegen(args: &Args) -> Result<bool, String> {
    let language = args.language.ok_or("codegen needs --lang")?;
    let files = collect(&args.paths)?;
    let extension = match language {
        StubLanguage::Python => "py",
        StubLanguage::TypeScript => "ts",
        StubLanguage::JsonSchema => "schema.json",
    };
    let several = files.len() > 1 || args.paths.iter().any(|p| p.is_dir());
    if several && args.out.is_none() {
        return Err("several circuits need --out DIR".to_string());
    }
    for path in &files {
        let circuit = load(path)?;
        let about = circuit.suite.doc.get("about").and_then(|v| v.as_str());
        let source = StubSource {
            name: circuit.name(),
            about: about.unwrap_or("A redstone circuit."),
            layout: &circuit.layout,
        };
        let text = generate(&source, language).map_err(|e| format!("{}: {e}", path.display()))?;
        let target = match &args.out {
            None => {
                print!("{text}");
                continue;
            }
            Some(dir) if several => {
                std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                dir.join(format!("{}.{extension}", circuit.name()))
            }
            Some(file) => file.clone(),
        };
        std::fs::write(&target, text).map_err(|e| format!("{}: {e}", target.display()))?;
    }
    Ok(true)
}

/// First data version with item components, which the books are written in.
const COMPONENTS: i32 = 3837;

/// Put Insign programs into a chest two blocks west of the build's lowest
/// corner, one book per file, so any circuit can become self-testing.
fn annotate(args: &Args) -> Result<bool, String> {
    let ([path, books @ ..], Some(out)) = (args.paths.as_slice(), &args.out) else {
        return Err("annotate takes a schematic, books and --out".to_string());
    };
    if books.is_empty() {
        return Err("no books given".to_string());
    }
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let mut schematic = UniversalSchematic::from_schematic(&read(path)?)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if schematic
        .metadata
        .mc_version
        .is_some_and(|v| v < COMPONENTS)
    {
        return Err(format!("{} predates Minecraft 1.20.5", path.display()));
    }
    let mut texts = Vec::new();
    for book in books {
        let title = book.file_stem().unwrap_or_default().to_string_lossy();
        let text = String::from_utf8(read(book)?).map_err(|e| e.to_string())?;
        texts.push((title.into_owned(), text));
    }
    let texts: Vec<(&str, &str)> = texts.iter().map(|(t, b)| (&**t, &**b)).collect();
    let (x, y, z) = schematic.get_tight_bounds().map_or((0, 0, 0), |b| b.min);
    insign::place_insign_chest(&mut schematic, [x - 2, y, z], "south", &texts)?;
    // Refuse to write a file that cannot be read back.
    InsignCircuit::from_schematic(&schematic).map_err(|e| e.to_string())?;
    let bytes = schematic.to_schematic().map_err(|e| e.to_string())?;
    std::fs::write(out, bytes).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(true)
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let run: fn(&Args) -> Result<bool, String> = match command.as_str() {
        "inspect" => inspect,
        "test" => test,
        "bench" => bench,
        "exec" => exec,
        "serve" => serve,
        "codegen" => codegen,
        "annotate" => annotate,
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match parse_args(args).and_then(|args| run(&args)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}
