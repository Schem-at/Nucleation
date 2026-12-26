//! Headless runner for schematics that describe and test themselves.
//!
//! ```text
//! cargo schem-bench inspect <file>
//! cargo schem-bench test    <file|dir>... [--json]
//! cargo schem-bench bench   <file|dir>... [--json] [--samples N] [--min-ms N]
//! cargo schem-bench exec    <file> --inputs '{"a": 3, "b": 4}' [--budget TICKS] [--json]
//! ```
//!
//! Everything it needs — typed ports, tests, benchmark profile — is read from
//! the Insign signs and books inside the schematic. Times are game ticks.

use nucleation::io_contract::IoMapping;
use nucleation::simulation::typed_executor::selftest::typed_inputs;
use nucleation::simulation::typed_executor::{
    bench_circuit, run_suite, BackendCircuitExecutor, BenchOptions, BenchReport, InsignCircuit,
    SuiteReport,
};
use nucleation::UniversalSchematic;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

const USAGE: &str = "\
schem-bench: run self-testing schematics headlessly

  inspect <file>                 show the cell header, typed ports and tests
  test    <file|dir>...          run every embedded test
  bench   <file|dir>...          measure ticks/sec and call latency
  exec    <file> --inputs JSON   call the circuit as a function

options:
  --json           machine-readable output
  --samples N      timed samples per circuit (bench, default 7)
  --min-ms N       minimum measured time per sample (bench, default 60)
  --budget TICKS   settle budget in game ticks (exec, default 2000)";

struct Args {
    paths: Vec<PathBuf>,
    json: bool,
    inputs: Option<String>,
    budget: u32,
    bench: BenchOptions,
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut parsed = Args {
        paths: Vec::new(),
        json: false,
        inputs: None,
        budget: 2_000,
        bench: BenchOptions::default(),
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

fn test(args: &Args) -> Result<bool, String> {
    let files = collect(&args.paths)?;
    let (mut passed, mut total, mut reports) = (0, 0, Vec::new());
    for path in &files {
        let report = load(path)
            .and_then(|c| run_suite(&c))
            .unwrap_or_else(|error| SuiteReport::unrunnable(&path.display().to_string(), error));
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
        reports.push((path.clone(), report));
    }
    if args.json {
        let out: Vec<_> = reports
            .iter()
            .map(
                |(path, report)| json!({"file": path, "passed": report.passed(), "report": report}),
            )
            .collect();
        println!("{:#}", json!(out));
    } else {
        println!(
            "\n{passed}/{total} tests passed in {} schematics",
            files.len()
        );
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
    println!("| circuit | workload | blocks | load ms | ticks/s | spread | calls/s | call p50 | call p95 | settle |");
    println!("|---|---|--:|--:|--:|--:|--:|--:|--:|--:|");
    let cell = |v: Option<String>| v.unwrap_or_else(|| "-".to_string());
    for (_, r) in &reports {
        println!(
            "| {} | {} | {} | {:.1} | {} | {:.0}% | {} | {} | {} | {} |",
            r.circuit,
            r.workload,
            r.blocks,
            r.load_ms,
            human(r.ticks_per_sec),
            r.spread * 100.0,
            cell(r.calls_per_sec.map(human)),
            cell(r.call_us_p50.map(|us| format!("{us:.1} us"))),
            cell(r.call_us_p95.map(|us| format!("{us:.1} us"))),
            cell(r.settle_ticks.map(|t| format!("{t} gt"))),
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

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let run: fn(&Args) -> Result<bool, String> = match command.as_str() {
        "inspect" => inspect,
        "test" => test,
        "bench" => bench,
        "exec" => exec,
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
