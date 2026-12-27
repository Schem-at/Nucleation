//! Rebuilds the part of `benchmarks/schematics/` that is written here.
//!
//! ```text
//! cargo run --release --manifest-path benchmarks/generator/Cargo.toml
//! cargo run ... -- --only hex      # entries whose name contains "hex"
//! cargo run ... -- --out DIR
//! ```
//!
//! This extends `cargo gen-schems`
//! (`crates/nucleation/examples/gen_benchmark_schematics`) and shares its
//! block builder, logic compiler front end and book writer. The rules are the
//! same: expected outputs come from plain arithmetic in this program, never
//! from the simulator, and a file is written only after its exact bytes pass
//! every test they carry
//! and their benchmark runs.

// Shared with the first generator; each uses a different part of them.
#[allow(dead_code)]
#[path = "../../../crates/nucleation/examples/gen_benchmark_schematics/analog.rs"]
mod analog;
#[allow(dead_code)]
#[path = "../../../crates/nucleation/examples/gen_benchmark_schematics/circuit.rs"]
mod circuit;
#[allow(dead_code)]
#[path = "../../../crates/nucleation/examples/gen_benchmark_schematics/combinational.rs"]
mod combinational;
#[allow(dead_code)]
#[path = "../../../crates/nucleation/examples/gen_benchmark_schematics/compiled.rs"]
mod compiled;
#[allow(dead_code)]
#[path = "../../../crates/nucleation/examples/gen_benchmark_schematics/grid.rs"]
mod grid;
#[allow(dead_code)]
#[path = "../../../crates/nucleation/examples/gen_benchmark_schematics/rtl.rs"]
mod rtl;
#[allow(dead_code)]
#[path = "../../../crates/nucleation/examples/gen_benchmark_schematics/sequential.rs"]
mod sequential;

mod arithmetic;
mod clocked;
mod loads;
mod placed;
mod repeat;

use nucleation::simulation::typed_executor::{bench_circuit, BenchOptions, InsignCircuit};
use nucleation::UniversalSchematic;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// Repeatable pseudo-random numbers for test vectors.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }

    /// Uniform in `0..limit` (xorshift64*).
    pub fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16) % limit
    }
}

/// Path inside the repository.
pub fn repo(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

type Build = fn() -> Result<circuit::Circuit, String>;

/// Entries built at the same time.
const THREADS: usize = 6;

fn main() -> ExitCode {
    let mut out = repo("benchmarks/schematics");
    let mut only = String::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--out", Some(dir)) => out = dir.into(),
            ("--only", Some(name)) => only = name,
            _ => {
                eprintln!("usage: gen_benchmark_schematics_ext [--out DIR] [--only NAME]");
                return ExitCode::from(2);
            }
        }
    }
    let entries: Vec<(&str, Build)> = [arithmetic::ALL, clocked::ALL, placed::ALL, loads::ALL]
        .into_iter()
        .flatten()
        .copied()
        .filter(|(name, _)| name.contains(&only))
        .collect();
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for _ in 0..THREADS {
            scope.spawn(|| {
                while let Some(&(name, build)) = entries.get(next.fetch_add(1, Ordering::Relaxed)) {
                    match generate(name, build, &out) {
                        Ok(line) => println!("ok   {name:<26} {line}"),
                        Err(e) => {
                            failed.store(true, Ordering::Relaxed);
                            println!("FAIL {name}\n       {e}");
                        }
                    }
                }
            });
        }
    });
    ExitCode::from(u8::from(failed.into_inner() || entries.is_empty()))
}

/// Run the load once: passing tests do not show that it can be measured.
fn benchmark(bytes: &[u8]) -> Result<(), String> {
    let schem = UniversalSchematic::from_schematic(bytes).map_err(|e| e.to_string())?;
    let circuit = InsignCircuit::from_schematic(&schem).map_err(|e| e.to_string())?;
    let once = BenchOptions {
        samples: 1,
        min_sample: Duration::from_millis(1),
    };
    bench_circuit(&circuit, &once).map(|_| ())
}

/// Build one entry, prove it, write it. Returns a summary.
fn generate(name: &str, build: Build, out: &Path) -> Result<String, String> {
    let circuit = build()?;
    assert_eq!(circuit.name, name);
    let dir = out.join(circuit.category);
    let (bytes, report) = circuit::finish(circuit)?;
    benchmark(&bytes).map_err(|e| format!("benchmark: {e}"))?;
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(dir.join(format!("{name}.schem")), &bytes))
        .map_err(|e| e.to_string())?;
    let steps: usize = report.tests.iter().map(|t| t.steps.len()).sum();
    let settle = report.tests.iter().map(|t| t.worst_settle()).max();
    Ok(format!(
        "{:>7} bytes  {} tests  {steps:>4} steps  settle <= {} gt",
        bytes.len(),
        report.tests.len(),
        settle.unwrap_or(0)
    ))
}
