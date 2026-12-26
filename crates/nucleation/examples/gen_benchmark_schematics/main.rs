//! Rebuilds `benchmarks/schematics/`: self-testing circuits whose typed ports,
//! tests and benchmark profile are Insign books inside the `.schem`.
//!
//! ```text
//! cargo gen-schems                 # rebuild everything
//! cargo gen-schems --only hex      # entries whose name contains "hex"
//! cargo gen-schems --out DIR
//! ```
//!
//! Expected outputs are computed here by plain arithmetic, never read back from
//! the simulator. Settle windows marked `Measured` are pinned from the
//! simulation; those marked `Derived` follow from component delays. An entry is
//! written only after the exact bytes pass every test they carry.

mod analog;
mod circuit;
mod combinational;
mod compiled;
mod cpu;
mod grid;
mod mechanical;
mod rtl;
mod sequential;
mod stress;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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

fn main() -> ExitCode {
    let mut out = repo("benchmarks/schematics");
    let mut only = String::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--out", Some(dir)) => out = dir.into(),
            ("--only", Some(name)) => only = name,
            _ => {
                eprintln!("usage: gen_benchmark_schematics [--out DIR] [--only NAME]");
                return ExitCode::from(2);
            }
        }
    }
    let groups: [&[(&str, Build)]; 7] = [
        combinational::ALL,
        compiled::ALL,
        sequential::ALL,
        cpu::ALL,
        analog::ALL,
        mechanical::ALL,
        stress::ALL,
    ];
    let entries: Vec<(&str, Build)> = groups
        .into_iter()
        .flatten()
        .copied()
        .filter(|(name, _)| name.contains(&only))
        .collect();
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(&(name, build)) = entries.get(next.fetch_add(1, Ordering::Relaxed)) {
                    match generate(name, build, &out) {
                        Ok(line) => println!("ok   {name:<24} {line}"),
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

/// Build one entry, prove it, write it. Returns a summary.
fn generate(name: &str, build: Build, out: &Path) -> Result<String, String> {
    let circuit = build()?;
    assert_eq!(circuit.name, name);
    let dir = out.join(circuit.category);
    let (bytes, report) = circuit::finish(circuit)?;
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
