//! Microcoded IEEE-754 `binary32` (FP32) FPU (`+`, `-`, `*`, `/`, `exp`, `log`, `sin`, `cos`)
//! synthesized end-to-end through `AutoBoardPlanner` and physically verified in `mc-tick`.

#[allow(dead_code)]
mod board;
#[allow(dead_code)]
mod decode;
mod isa;
mod microcode;
#[cfg(feature = "mc-tick")]
#[allow(dead_code)]
mod run;
mod sim_model;

use board::{build_fpu_board, export_schem, DEFAULT_PERIOD_GT};
use microcode::build_fpu_rom;
use nucleation_hdl::PlanObjective;
use sim_model::{verify_all_ops, FpuSim};

const HELP: &str = "\
fpu_ieee754 [OPTIONS]
  --drc                  Synthesize full FPU via AutoBoardPlanner, print report, assert 0 DRC
  --verify               Run cycle-by-cycle physical mc-tick verification of all 8 IEEE-754 ops
                         (requires --features mc-tick; use --release for fast simulation)
  --export FILE.schem    Export the synthesized FPU board as a Sponge Schematic v2 (.schem) file
  --period GT            Clock period in game ticks for --verify (default: 1000)
  --help                 Show this help message
(With no flags, runs the software 100k-vector/op IEEE-754 compliance benchmark.)";

fn run_software_compliance() {
    let rom = build_fpu_rom();
    println!(
        "IEEE-754 binary32 Microcoded FPU\n\
         uROM: {} words (<= 768 target, <= 1024 max)\n\
         cROM: {} words (<= 256 max)\n",
        rom.urom.len(),
        rom.crom.len()
    );

    let sim = FpuSim::new(rom);
    let stats = verify_all_ops(&sim, 100_000);

    println!(
        "{:<6} {:>9} {:>8} {:>9} {:>9} {:>8} {:>8} {:>8}",
        "OP", "VECTORS", "MAX_ULP", "0-ULP %", "FAILS", "MIN_CYC", "AVG_CYC", "MAX_CYC"
    );
    let mut all_ok = true;
    for s in &stats {
        let pct0 = 100.0 * (s.exact_zero_ulp as f64) / (s.total as f64);
        println!(
            "{:<6} {:>9} {:>8} {:>8.3}% {:>9} {:>8} {:>8.1} {:>8}",
            s.op.name(),
            s.total,
            s.max_ulp,
            pct0,
            s.failures,
            s.min_cycles,
            s.avg_cycles,
            s.max_cycles
        );
        if s.max_ulp > s.ulp_limit {
            all_ok = false;
            eprintln!(
                "  FAIL {}: max_ulp {} > limit {}",
                s.op.name(),
                s.max_ulp,
                s.ulp_limit
            );
        }
        if let Some((a, b, got, exp, ulp)) = s.first_failure {
            all_ok = false;
            eprintln!(
                "  FAIL {}: a={a:#010x} ({}), b={b:#010x} ({}), got={got:#010x} ({}), exp={exp:#010x} ({}), ulp={ulp}",
                s.op.name(),
                f32::from_bits(a),
                f32::from_bits(b),
                f32::from_bits(got),
                f32::from_bits(exp),
            );
        }
    }
    assert!(all_ok, "IEEE-754 compliance check failed");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut do_drc = false;
    let mut do_verify = false;
    let mut export_path: Option<String> = None;
    let mut period_gt: u64 = DEFAULT_PERIOD_GT as u64;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                println!("{HELP}");
                return;
            }
            "--drc" => do_drc = true,
            "--verify" => do_verify = true,
            "--export" => {
                i += 1;
                export_path = Some(
                    args.get(i)
                        .expect("--export requires a <path.schem> argument")
                        .clone(),
                );
            }
            "--period" => {
                i += 1;
                period_gt = args
                    .get(i)
                    .expect("--period requires an integer game-tick value")
                    .parse()
                    .expect("invalid --period value");
            }
            other => {
                eprintln!("Unknown option: {other}\n\n{HELP}");
                std::process::exit(2);
            }
        }
        i += 1;
    }

    if !do_drc && !do_verify && export_path.is_none() {
        run_software_compliance();
        return;
    }

    // Synthesize the complete physical IEEE-754 FPU board through `AutoBoardPlanner`.
    let (board, rom) =
        build_fpu_board(PlanObjective::Speed).expect("AutoBoardPlanner synthesis failed");
    println!("=== IEEE-754 binary32 FPU AutoBoardPlanner Synthesis ===");
    println!(
        "uROM: {} words | cROM: {} words | Macros: {}",
        rom.urom.len(),
        rom.crom.len(),
        board.placements.len()
    );
    println!("{}", board.report.summary());
    println!("DRC crosstalk violations: {}", board.drc_issues.len());
    for iss in board.drc_issues.iter().take(10) {
        eprintln!("  DRC VIOLATION: {}", iss.message);
    }
    assert_eq!(
        board.drc_issues.len(),
        0,
        "FPU board failed 0-DRC check with {} violations",
        board.drc_issues.len()
    );

    if let Some(ref path) = export_path {
        let bytes = export_schem(&board, path).expect("schematic export failed");
        println!(
            "Exported Sponge v2 schematic -> {path} ({} bytes compressed, {} non-air blocks)",
            bytes, board.blocks
        );
    }

    if do_verify {
        #[cfg(feature = "mc-tick")]
        {
            run::verify_physical_suite(board, rom, period_gt)
                .expect("Physical mc-tick FPU verification failed");
        }
        #[cfg(not(feature = "mc-tick"))]
        {
            let _ = (rom, period_gt);
            eprintln!("--verify requires `--features mc-tick` (e.g. `cargo run --release -p nucleation-hdl --features mc-tick --example fpu_ieee754 -- --drc --verify`)");
            std::process::exit(2);
        }
    }
}
