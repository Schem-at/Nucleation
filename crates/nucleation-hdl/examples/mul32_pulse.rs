//! Compare the physical response of the two folded multipliers to one
//! pulse. Arguments are A, B, width in game ticks and output directory.
use nucleation_hdl::{
    verify::{pulse, simulate},
    FoldedMul32,
};
use std::{env, fs, path::PathBuf};

fn word(value: &str) -> Result<u32, std::num::ParseIntError> {
    match value.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16),
        None => value.parse(),
    }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let a = word(&args.next().unwrap_or_else(|| "3".into()))?;
    let b = word(&args.next().unwrap_or_else(|| "7".into()))?;
    let width = args.next().unwrap_or_else(|| "6".into()).parse::<usize>()?;
    let root = PathBuf::from(args.next().unwrap_or_else(|| ".".into()));
    if !(1..=10000).contains(&width) || args.next().is_some() {
        return Err("expected A B width(1..10000) output_directory".into());
    }
    fs::create_dir_all(&root)?;
    let latency = FoldedMul32::SYNC_LATENCY_GT;
    let mut ok = false;
    for sync in [false, true] {
        let mul = FoldedMul32::new();
        let (name, hw) = if sync {
            ("Mul32-Sync", mul.synchronized()?)
        } else {
            ("Mul32-Folded", mul.build()?)
        };
        let tile = hw.tile()?;
        let pins = &tile.outputs["y"];
        let mut s = simulate(&tile.build, 500)?;
        s.sim.discard_recording();
        let (x, y, z) = tile.inputs["en"][0];
        s.use_block(x, y, z);
        if !s.settle(500) {
            return Err("enable did not settle".into());
        }
        let mut trace = vec![];
        let mut transitions = vec![];
        for t in 0..=latency + width + 64 {
            if t > 0 {
                s.run_gt(1);
            }
            if t == 0 || t == width {
                for (key, value) in [("a", a), ("b", b)] {
                    for (i, &(x, y, z)) in tile.inputs[key].iter().enumerate() {
                        if value & (1 << i) != 0 {
                            s.use_block(x, y, z);
                        }
                    }
                }
            }
            let sample = pulse::sample(&s, pins)?;
            if trace.last() != Some(&sample) {
                transitions.push(format!("{t}gt={sample:08x}"));
            }
            trace.push(sample);
        }
        let r = pulse::analyze(pins, &trace, 0, a.wrapping_mul(b) as u64, latency, width)?;
        println!("{name}  {}", transitions.join(" "));
        println!("  missing={:08x} extra={:08x} split={:08x} wrong_width={:08x} open={:08x} skew={:?} first_error={:?}",r.missing,r.unexpected,r.split,r.distorted,r.open,r.skew(),r.first_error);
        fs::write(root.join(format!("{name}.vcd")), pulse::vcd(pins, &trace)?)?;
        if sync {
            ok = r.passed();
        }
    }
    if !ok {
        return Err("synchronized trace missed its timing contract".into());
    }
    Ok(())
}
