//! Export the reference, folded tile and live side-by-side comparison.
//! Run with the output directory as the only argument.
#[path = "../common/sponge.rs"]
mod sponge;
use nucleation_hdl::{FoldedMul32, Mul32, Tile};
use std::{collections::BTreeMap, fs, path::Path};

fn export(root: &Path, name: &str, tile: &Tile, title: &str) -> Result<(), String> {
    let file = root.join(name);
    let lo = tile.build.bounds().0;
    let pins = tile
        .inputs
        .iter()
        .chain(tile.outputs.iter())
        .map(|(name, v)| {
            (
                name,
                v.iter()
                    .map(|&(x, y, z)| [x - lo.0, y - lo.1, z - lo.2])
                    .collect::<Vec<_>>(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    sponge::export_tile(
        tile,
        file.with_extension("schem")
            .to_str()
            .ok_or("invalid output path")?,
    )?;
    let panel = if name == "Mul32-Sync" {
        let probes = FoldedMul32::sync_probes()
            .into_iter()
            .map(|(tag, (x, y, z), rise)| {
                format!("[{tag:?},[{},{},{}],{rise}]", x - lo.0, y - lo.1, z - lo.2)
            })
            .collect::<Vec<_>>()
            .join(",");
        include_str!("pulse.js").replace("__PROBES__", &format!("[{probes}]"))
    } else {
        include_str!("panel.js").to_owned()
    }
    .replace("__PINS__", &format!("{pins:?}"))
    .replace("__TITLE__", title);
    fs::write(file.with_extension("js"), panel).map_err(|e| e.to_string())?;
    println!("{name} • {} blocks", tile.build.cells.len());
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let root = Path::new(&dir);
    fs::create_dir_all(root)?;
    let old = Mul32::new().build()?.tile()?;
    let new = FoldedMul32::new().build()?.tile()?;
    let mut both = Tile::default();
    both.place("reference", &old, (0, 0, 0))?;
    both.place(
        "folded",
        &new,
        (old.build.bounds().1 .0 - new.build.bounds().0 .0 + 10, 0, 0),
    )?;
    export(root, "Mul32-Reference", &old, "Reference")?;
    export(root, "Mul32-Folded", &new, "Folded")?;
    export(root, "Mul32-Lab", &both, "Reference + folded")?;
    export(
        root,
        "Mul32-Sync",
        &FoldedMul32::new().synchronized()?.tile()?,
        "Synchronized",
    )?;
    Ok(())
}
