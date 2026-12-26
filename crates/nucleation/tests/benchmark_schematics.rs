//! Every schematic in `benchmarks/schematics/` proves itself.

use nucleation::io_contract::codegen::{generate, StubLanguage, StubSource};
use nucleation::io_contract::{IoMapping, TestStep, Workload};
use nucleation::simulation::typed_executor::{
    bench_circuit, create_executor_from_insign, run_suite, BenchOptions, ExecutionMode,
    InsignCircuit, StateMode, TypedCircuitExecutor, Value,
};
use nucleation::UniversalSchematic;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks/schematics")
}

/// Circuits fetched by `import_lra.py`: not part of the corpus, never committed.
const EXTERNAL: &str = "external";

/// `(category, name, path)` of every schematic.
fn files() -> Vec<(String, String, PathBuf)> {
    let mut files = Vec::new();
    for category in std::fs::read_dir(corpus()).unwrap() {
        let category = category.unwrap().path();
        if !category.is_dir() || category.ends_with(EXTERNAL) {
            continue;
        }
        for file in std::fs::read_dir(&category).unwrap() {
            let file = file.unwrap().path();
            if file.extension().is_some_and(|e| e == "schem") {
                let name = |p: &Path| p.file_stem().unwrap().to_string_lossy().into_owned();
                files.push((name(&category), name(&file), file));
            }
        }
    }
    files.sort();
    files
}

fn schematic(path: &Path) -> UniversalSchematic {
    UniversalSchematic::from_schematic(&std::fs::read(path).unwrap()).unwrap()
}

fn circuit(path: &Path) -> InsignCircuit {
    InsignCircuit::from_schematic(&schematic(path))
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn named(category: &str, name: &str) -> InsignCircuit {
    circuit(&corpus().join(category).join(format!("{name}.schem")))
}

/// Run `check` on every file, on up to four threads, and report all failures.
fn for_each(check: impl Fn(&str, &str, InsignCircuit) -> Result<(), String> + Sync) {
    let files = files();
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some((category, name, path)) =
                    files.get(next.fetch_add(1, Ordering::Relaxed))
                {
                    if let Err(e) = check(category, name, circuit(path)) {
                        failures.lock().unwrap().push(format!("{name}: {e}"));
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn every_embedded_test_passes() {
    for_each(|_, _, circuit| {
        let report = run_suite(&circuit)?;
        if report.passed() {
            return Ok(());
        }
        let failures: Vec<String> = report.tests.iter().flat_map(|t| t.failures()).collect();
        Err(format!("{failures:?}"))
    });
}

#[test]
fn corpus_covers_every_category() {
    let mut per_category: BTreeMap<String, usize> = BTreeMap::new();
    for (category, _, _) in files() {
        *per_category.entry(category).or_default() += 1;
    }
    let categories: Vec<&str> = per_category.keys().map(String::as_str).collect();
    assert_eq!(
        categories,
        [
            "analog",
            "combinational",
            "mechanical",
            "sequential",
            "stress"
        ]
    );
    assert!(per_category.values().all(|&n| n >= 6), "{per_category:?}");
    assert!(per_category.values().sum::<usize>() >= 50);
}

#[test]
fn the_readme_lists_exactly_the_corpus() {
    let readme = std::fs::read_to_string(corpus().join("README.md")).unwrap();
    let files = files();
    for (category, name, _) in &files {
        let link = format!("| [{name}]({category}/{name}.schem) |");
        assert!(readme.contains(&link), "{name} is not in the README");
    }
    assert_eq!(readme.matches(".schem) |").count(), files.len());
}

/// The corpus is under this repository's licence, so every file must come from
/// a source in this repository.
#[test]
fn every_circuit_is_our_own() {
    for_each(|_, _, circuit| {
        let source = circuit.suite.doc["source"].as_str().unwrap_or_default();
        let generated = source.starts_with("gen_benchmark_schematics");
        let research = source.starts_with("research/redstone-eda/");
        if !generated && !(research && corpus().join("../..").join(source).exists()) {
            return Err(format!("unknown source {source:?}"));
        }
        Ok(())
    });
}

#[test]
fn every_circuit_has_typed_clients() {
    for_each(|_, name, circuit| {
        let source = StubSource {
            name,
            about: circuit.suite.doc["about"].as_str().unwrap_or_default(),
            layout: &circuit.layout,
        };
        let schema: serde_json::Value =
            serde_json::from_str(&generate(&source, StubLanguage::JsonSchema)?).unwrap();
        let python = generate(&source, StubLanguage::Python)?;
        let typescript = generate(&source, StubLanguage::TypeScript)?;
        for port in circuit.layout.inputs.keys() {
            if !schema["$defs"]["Inputs"]["properties"][port].is_object() {
                return Err(format!("{port} is missing from the schema"));
            }
        }
        for port in circuit
            .layout
            .inputs
            .keys()
            .chain(circuit.layout.outputs.keys())
        {
            let quoted = format!("\"{port}\"");
            if !python.contains(&quoted) || !typescript.contains(&quoted) {
                return Err(format!("{port} is missing from a client"));
            }
        }
        Ok(())
    });
}

/// A failing clocked test says which cycle went wrong.
#[test]
fn clocked_failures_name_the_cycle() {
    let mut circuit = named("sequential", "lfsr8");
    circuit.suite.tests.retain(|t| t.name == "first_32");
    let step = circuit.suite.tests[0].steps.iter_mut();
    let step = step.filter(|s| !s.expect.is_empty()).nth(5).unwrap();
    step.expect.insert("q".to_string(), 0.into());
    let report = run_suite(&circuit).unwrap();
    let failures = report.tests[0].failures();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(failures[0].starts_with("cycle 5 "), "{failures:?}");
}

#[test]
fn every_file_is_fully_described() {
    let asserts_time = |s: &TestStep| {
        s.settle.is_some() || !s.wave.is_empty() || !s.period.is_empty() || s.wait.is_some()
    };
    for_each(|_, name, circuit| {
        let require = |ok: bool, what: &str| ok.then_some(()).ok_or(what.to_string());
        require(
            circuit.name() == name,
            "cell.name differs from the file name",
        )?;
        require(!circuit.layout.inputs.is_empty(), "no inputs")?;
        require(!circuit.layout.outputs.is_empty(), "no outputs")?;
        let steps = || circuit.suite.tests.iter().flat_map(|t| &t.steps);
        require(steps().any(|s| !s.expect.is_empty()), "no functional test")?;
        require(steps().any(asserts_time), "no timing test")?;
        for key in ["about", "source"] {
            require(circuit.suite.doc.contains_key(key), "undocumented")?;
        }
        let bench = circuit.suite.bench.as_ref().ok_or("no bench profile")?;
        require(
            bench.stimulus.is_some() != (bench.workload == Workload::FreeRunning),
            "a load needs a stimulus unless it runs by itself",
        )?;
        require(
            bench.stimulus.is_none() || bench.settle.is_some(),
            "no expected settle time",
        )
    });
}

/// A suite that cannot fail proves nothing: break one expectation per file and
/// the runner must notice.
#[test]
fn a_wrong_expectation_is_caught() {
    for_each(|_, _, mut circuit| {
        let test = circuit
            .suite
            .tests
            .iter()
            .position(|t| t.steps.iter().any(|s| !s.expect.is_empty()))
            .ok_or("no expectation")?;
        let test = circuit.suite.tests.swap_remove(test);
        let mut steps = test.steps;
        let at = steps.iter().position(|s| !s.expect.is_empty()).unwrap();
        steps.truncate(at + 1);
        let (port, value) = steps[at].expect.iter_mut().next().unwrap();
        let flipped = match value.as_u64() {
            Some(n) => serde_json::json!(n ^ 1),
            None => serde_json::json!(!value.as_bool().unwrap()),
        };
        let port = port.clone();
        *value = flipped;
        circuit.suite.tests = vec![nucleation::io_contract::UnitTest {
            name: test.name,
            steps,
        }];
        let report = run_suite(&circuit)?;
        let failures = report.tests[0].failures();
        if failures.iter().any(|f| f.contains(&port)) {
            Ok(())
        } else {
            Err(format!("flipping {port} went unnoticed: {failures:?}"))
        }
    });
}

#[test]
fn a_schematic_is_a_function() {
    let adder = corpus().join("combinational/carry_lookahead_adder8.schem");
    let mut run = TypedCircuitExecutor::mc_tick_from_insign(&schematic(&adder)).unwrap();
    let call = |a: u32, b: u32| {
        HashMap::from([
            ("a".to_string(), Value::U32(a)),
            ("b".to_string(), Value::U32(b)),
        ])
    };
    let trace = run.execute_traced(&call(200, 100), 2_000).unwrap();
    assert_eq!(trace.outputs["sum"], Value::U32(44));
    assert_eq!(trace.outputs["cout"], Value::Bool(true));
    assert!(trace.quiescent && trace.settle_ticks > 0);
}

/// MCHPRS is an independent implementation of redstone. It reads the same ports
/// from the same books and must give the answers the books expect. It does not
/// model vanilla update order, so only circuits that do not depend on it are
/// compared: logic, and registers clocked slowly.
fn second_engine_agrees(category: &str, names: &[&str], steps: usize) {
    for name in names {
        let schem = schematic(&corpus().join(format!("{category}/{name}.schem")));
        let circuit = InsignCircuit::from_schematic(&schem).unwrap();
        let mut mchprs = create_executor_from_insign(&schem).unwrap();
        mchprs.set_state_mode(StateMode::Stateful);
        let stimulus = circuit.suite.bench.unwrap().stimulus.unwrap();
        let test = circuit.suite.tests.iter().find(|t| t.name == stimulus);
        let mut compared = 0;
        for step in test.unwrap().steps.iter().take(steps) {
            let value = |port: &IoMapping, json| port.io_type.value_from_json(json).unwrap();
            let inputs = step
                .drive
                .iter()
                .map(|(n, v)| (n.clone(), value(&circuit.layout.inputs[n], v)))
                .collect();
            // Its ticks are redstone ticks, two game ticks each. The slowest
            // circuit without a stated wait needs 352 game ticks.
            let ticks = step.wait.map_or(200, |wait| wait.div_ceil(2) + 10);
            let mode = ExecutionMode::FixedTicks { ticks };
            let outputs = mchprs.execute(inputs, mode).unwrap().outputs;
            for (n, v) in &step.expect {
                // Compare wires: the same number may decode as U32 or U64.
                let port = &circuit.layout.outputs[n];
                assert_eq!(
                    port.encode(&outputs[n]),
                    port.encode(&value(port, v)),
                    "{name}: {n} at {:?} for {:?}",
                    step.note,
                    step.drive
                );
                compared += 1;
            }
        }
        assert!(compared >= 8, "{name}: only {compared} outputs compared");
    }
}

#[test]
fn a_second_engine_agrees_on_logic() {
    let names = [
        "full_adder",
        "ripple_carry_adder4",
        "ripple_carry_adder16",
        "carry_lookahead_adder8",
        "multiplier8x8",
        "divider4",
        "barrel_shifter8",
        "comparator8",
        "binary_to_bcd8",
        "bcd_to_7seg",
        "priority_encoder8",
        "mux8to1",
    ];
    second_engine_agrees("combinational", &names, 32);
}

#[test]
fn a_second_engine_agrees_on_clocked_circuits() {
    let names = [
        "lfsr8",
        "fifo4x4",
        "register_file4x4",
        "toy_cpu4",
        "toy_computer",
    ];
    second_engine_agrees("sequential", &names, 60);
}

#[test]
fn both_kinds_of_benchmark_run() {
    let quick = BenchOptions {
        samples: 1,
        min_sample: Duration::from_millis(1),
    };
    let calls = bench_circuit(&named("analog", "hex_subtractor"), &quick).unwrap();
    assert!(calls.ticks_per_sec.median > 0.0 && calls.calls_per_sec.is_some());
    let free = bench_circuit(&named("sequential", "ring_oscillator"), &quick).unwrap();
    assert!(free.ticks_per_sec.median > 0.0 && free.calls_per_sec.is_none());
}

fn schem_bench(args: &[&std::ffi::OsStr], stdin: &str) -> std::process::Output {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_schem-bench"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut pipe = child.stdin.take().unwrap();
    pipe.write_all(stdin.as_bytes()).unwrap();
    drop(pipe);
    child.wait_with_output().unwrap()
}

/// What the generated clients talk to: one world, one reply per line.
#[test]
fn serve_keeps_state_and_survives_bad_lines() {
    let path = corpus().join("sequential/up_down_counter4.schem");
    let cycle = r#"{"in":{"en":1,"up":1,"clk":0}}
{"in":{"clk":1}}
"#;
    let session = format!("{cycle}{cycle}{{\"in\":{{\"nope\":1}}}}\n{{\"reset\":true}}\n{cycle}");
    let out = schem_bench(&["serve".as_ref(), path.as_os_str()], &session);
    assert!(out.status.success());
    let replies: Vec<serde_json::Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies[0]["circuit"], "up_down_counter4");
    assert_eq!(replies[2]["outputs"]["q"], 1);
    assert_eq!(replies[4]["outputs"]["q"], 2);
    let error = replies[5]["error"].as_str().unwrap();
    assert!(error.contains("nope"), "{error}");
    assert_eq!(replies[6]["reset"], true);
    assert_eq!(replies[8]["outputs"]["q"], 1);
}

/// Any schematic becomes self-testing by adding a book.
#[test]
fn annotate_adds_ports_and_tests() {
    let dir = std::env::temp_dir().join(format!("schem-bench-annotate-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (plain, book, made) = (
        dir.join("plain.schem"),
        dir.join("wire.insign"),
        dir.join("made.schem"),
    );
    let mut schem = UniversalSchematic::new("wire".to_string());
    schem.metadata.mc_version = Some(4189);
    for (x, block) in [
        "minecraft:lever[face=floor,facing=north,powered=false]",
        "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]",
    ]
    .into_iter()
    .enumerate()
    {
        // Not at the origin: books count from the lowest corner of the build.
        let x = 5 + x as i32;
        schem
            .set_block_from_string(x, 0, 3, "minecraft:stone")
            .unwrap();
        schem.set_block_from_string(x, 1, 3, block).unwrap();
    }
    std::fs::write(&plain, schem.to_schematic().unwrap()).unwrap();
    let text = r#"#$global:cell.name="wire"
#$global:cell.version="1.0.0"
@io.a=rc([2,1,0],[2,1,0])
#io.a:type="input"
#io.a:data_type="bool"
@io.y=rc([3,1,0],[3,1,0])
#io.y:type="output"
#io.y:data_type="bool"
#$global:test.follows=EXPECTATION
"#;
    let follows = r#"[{"in":{"a":1},"out":{"y":1}},{"in":{"a":0},"out":{"y":0}}]"#;
    let wrong = r#"[{"in":{"a":1},"out":{"y":0}}]"#;
    for (expectation, passes) in [(follows, true), (wrong, false)] {
        std::fs::write(&book, text.replace("EXPECTATION", expectation)).unwrap();
        let args = ["annotate".as_ref(), plain.as_os_str(), book.as_os_str()];
        let args = [&args[..], &["--out".as_ref(), made.as_os_str()]].concat();
        let out = schem_bench(&args, "");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        let out = schem_bench(&["test".as_ref(), made.as_os_str()], "");
        assert_eq!(out.status.success(), passes);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
