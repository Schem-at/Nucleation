//! Run with `cargo bench -p nucleation-hdl --bench planner`.
//! Measure packing and layout after lowering, before voxel emission. Each
//! column is the median of 11 samples after one warm-up. The fingerprint
//! compares deterministic plan data between revisions on the same toolchain.

use nucleation_hdl::{blif, logic::Compiler, pla::Pla};
use std::fmt::Write;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

fn circuit(kind: &str, n: usize) -> Compiler {
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    let mut body = String::new();
    if kind == "ripple" {
        inputs.push(String::from("c0"));
    }
    for i in 0..n {
        let (a, b, y) = (format!("a{i:04}"), format!("b{i:04}"), format!("y{i:04}"));
        inputs.extend([a.clone(), b.clone()]);
        match kind {
            "and" => writeln!(body, ".names {a} {b} {y}\n11 1").unwrap(),
            "xor" => writeln!(body, ".names {a} {b} {y}\n10 1\n01 1").unwrap(),
            "ripple" => {
                let j = i + 1;
                writeln!(body, ".names {a} {b} c{i} {y}\n001 1\n010 1\n100 1\n111 1").unwrap();
                writeln!(body, ".names {a} {b} c{i} c{j}\n011 1\n101 1\n110 1\n111 1").unwrap();
            }
            _ => unreachable!(),
        }
        outputs.push(y);
    }
    if kind == "ripple" {
        outputs.push(format!("c{n}"));
    }
    let text = format!(
        ".model ben\n.inputs {}\n.outputs {}\n{body}.end\n",
        inputs.join(" "),
        outputs.join(" ")
    );
    let blif = blif::parse_blif(&text).unwrap();
    let (nodes, consts) = blif::fold(&blif).unwrap();
    let mut c = Compiler::new(&inputs, &outputs, nodes, consts);
    for v in &outputs {
        c.value(v, 1).unwrap();
    }
    c.peephole();
    c.levelise();
    c
}

fn main() {
    const REPS: usize = 11;
    println!("kind,bits,stages,routes,pack_us,layout_us,planner_us,digest");
    for (kind, widths) in [
        ("and", &[16, 64, 128, 256][..]),
        ("xor", &[16, 64, 128, 256][..]),
        ("ripple", &[4, 8, 12, 16][..]),
    ] {
        for &width in widths {
            let c = circuit(kind, width);
            let mut packing = Vec::new();
            let mut layout = Vec::new();
            let mut total = Vec::new();
            let mut metadata = None;
            for i in 0..=REPS {
                let start = Instant::now();
                let stages = c.stages();
                let after_pack = Instant::now();
                let lap = after_pack - start;
                let plan = Pla::new(stages).unwrap();
                let elapsed = after_pack.elapsed();
                if i == 0 {
                    let mut hash = DefaultHasher::new();
                    format!("{:?} {:?}", plan.stages, plan.routes).hash(&mut hash);
                    metadata = Some((plan.stages.len(), plan.routes.len(), hash.finish()));
                } else {
                    total.push((lap + elapsed).as_secs_f64() * 1e6);
                    packing.push(lap.as_secs_f64() * 1e6);
                    layout.push(elapsed.as_secs_f64() * 1e6);
                }
                std::hint::black_box(plan);
            }
            let (levels, routes, digest) = metadata.unwrap();
            total.sort_by(f64::total_cmp);
            packing.sort_by(f64::total_cmp);
            layout.sort_by(f64::total_cmp);
            println!(
                "{kind},{width},{levels},{routes},{:.2},{:.2},{:.2},{digest:016x}",
                packing[REPS / 2],
                layout[REPS / 2],
                total[REPS / 2]
            );
        }
    }
}
