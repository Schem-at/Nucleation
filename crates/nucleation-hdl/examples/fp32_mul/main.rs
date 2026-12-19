//! Export a binary32 multiplier and its standalone 24 × 24 product core.
#[path = "../common/sponge.rs"]
mod sponge;
use nucleation_hdl::{Fp32Mul, Mul24, Tile};
use std::{collections::BTreeMap, fs, path::Path};

fn export(dir: &Path, name: &str, t: &Tile, core: Option<&Tile>, sync: bool) -> Result<(), String> {
    let file = dir.join(name);
    let (lo, hi) = t.build.bounds();
    let mut pins = BTreeMap::new();
    for (name, bus) in t.inputs.iter().chain(&t.outputs) {
        pins.insert(
            name.as_str(),
            bus.iter()
                .map(|&(x, y, z)| [x - lo.0, y - lo.1, z - lo.2])
                .collect::<Vec<_>>(),
        );
    }
    if let Some(core) = core {
        for (name, bus) in Fp32Mul::shift_probes()
            .into_iter()
            .chain(Fp32Mul::exponent_probes())
            .chain(Fp32Mul::control_probes())
        {
            pins.insert(
                name,
                bus.into_iter()
                    .map(|(x, y, z)| [x - lo.0, y - lo.1, z - lo.2])
                    .collect(),
            );
        }
        pins.insert(
            "product",
            core.outputs["product"]
                .iter()
                .map(|&(x, y, z)| [x - lo.0, y - lo.1, z - lo.2])
                .collect(),
        );
    }
    sponge::export_tile(
        t,
        file.with_extension("schem")
            .to_str()
            .ok_or("invalid path")?,
    )?;
    let panel = include_str!("panel.js")
        .replace("__PINS__", &format!("{pins:?}"))
        .replace("__SYNC__", &sync.to_string())
        .replace("__FP_LATENCY__", &Fp32Mul::PULSE_LATENCY_GT.to_string())
        .replace("__FP_WIDTH__", &Fp32Mul::PULSE_WIDTH_GT.to_string())
        .replace("__FP_INTERVAL__", &Fp32Mul::PULSE_INTERVAL_GT.to_string())
        .replace("__LATENCY__", &Mul24::LATENCY_GT.to_string())
        .replace("__INTERVAL__", &Mul24::INTERVAL_GT.to_string());
    fs::write(file.with_extension("js"), panel).map_err(|e| e.to_string())?;
    println!(
        "{name}  {:?}  {} blocks",
        (hi.0 - lo.0 + 1, hi.1 - lo.1 + 1, hi.2 - lo.2 + 1),
        t.build.cells.len()
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let root = Path::new(&out);
    fs::create_dir_all(root)?;
    let core = Mul24::new().build()?.tile()?;
    export(root, "Mul24-Wide", &core, None, false)?;
    export(
        root,
        "FP32-Mul-Core",
        &Fp32Mul::new().build()?.tile()?,
        Some(&core),
        false,
    )?;
    export(
        root,
        "FP32-Mul",
        &Fp32Mul::new().synchronized()?.tile()?,
        Some(&core),
        true,
    )?;
    Ok(())
}
