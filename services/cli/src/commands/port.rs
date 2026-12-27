//! `nucleation port` — convert `.snbt` structures or Anvil oracle worlds into
//! self-contained `.litematic` or `.schem` test files under `--out`.

use std::path::{Path, PathBuf};

use mc_test::oracle_world::scan::scan;
use nucleation::formats::structure_nbt::from_structure_nbt;

use crate::commands::test::{discover_or_exit, display_path, load_structure};
use crate::usage_and_exit;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PortFormat {
    Litematic,
    Schem,
}

impl PortFormat {
    fn ext(self) -> &'static str {
        match self {
            Self::Litematic => "litematic",
            Self::Schem => "schem",
        }
    }

    fn serialize(self, schematic: &nucleation::UniversalSchematic) -> Result<Vec<u8>, String> {
        match self {
            Self::Litematic => nucleation::formats::litematic::to_litematic(schematic)
                .map_err(|e| format!("writing litematic: {e:?}")),
            Self::Schem => nucleation::formats::schematic::to_schematic(schematic)
                .map_err(|e| format!("writing schem: {e:?}")),
        }
    }
}

pub(crate) fn port_main(args: impl Iterator<Item = String>) {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut specs: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut format = PortFormat::Litematic;
    let mut filter = String::new();
    let mut max_ticks: u64 = 400;
    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--path" => paths.push(PathBuf::from(
                args.next().unwrap_or_else(|| usage_and_exit()),
            )),
            "--specs" => {
                specs = Some(PathBuf::from(
                    args.next().unwrap_or_else(|| usage_and_exit()),
                ))
            }
            "--out" => {
                out = Some(PathBuf::from(
                    args.next().unwrap_or_else(|| usage_and_exit()),
                ))
            }
            "--format" => {
                let raw = args.next().unwrap_or_else(|| usage_and_exit());
                format = match raw.to_ascii_lowercase().as_str() {
                    "litematic" => PortFormat::Litematic,
                    "schem" => PortFormat::Schem,
                    _ => usage_and_exit(),
                };
            }
            "--filter" => {
                filter = args.next().unwrap_or_else(|| usage_and_exit());
            }
            "--max-ticks" => {
                max_ticks = args
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or_else(|| usage_and_exit())
            }
            other if other.starts_with("--") => usage_and_exit(),
            other => paths.push(PathBuf::from(other)),
        }
    }
    let Some(out) = out else { usage_and_exit() };
    if paths.is_empty() {
        usage_and_exit();
    }

    let (mut ported, mut skipped, mut failed) = (0usize, 0usize, 0usize);
    let mut snbt_roots = Vec::new();
    for path in &paths {
        if path.is_dir() && path.join("level.dat").is_file() && path.join("region").is_dir() {
            match scan(path) {
                Ok(scanned) => {
                    for (chest, why) in &scanned.broken {
                        failed += 1;
                        eprintln!("FAILED  chest@{chest:?}  ({why})");
                    }
                    for plot in &scanned.plots {
                        let id = &plot.spec.id;
                        if !filter.is_empty()
                            && !id.contains(&filter)
                            && !plot.spec.category.contains(&filter)
                            && !plot.spec.case.name.contains(&filter)
                        {
                            continue;
                        }
                        match port_oracle_plot(plot, &out, format) {
                            Ok(dest) => {
                                ported += 1;
                                println!("ported  {}  (oracle plot -> {})", id, dest.display());
                            }
                            Err(why) => {
                                failed += 1;
                                eprintln!("FAILED  {id}  {why}");
                            }
                        }
                    }
                }
                Err(why) => {
                    failed += 1;
                    eprintln!("FAILED  {}  {why}", display_path(path));
                }
            }
        } else {
            snbt_roots.push(path.clone());
        }
    }
    if !snbt_roots.is_empty() {
        for (root, file) in discover_or_exit(&snbt_roots, &filter) {
            if !file.extension().is_some_and(|e| e == "snbt") {
                continue;
            }
            let rel = file.strip_prefix(&root).unwrap_or(&file).to_path_buf();
            let shown = display_path(&file);
            // The probe builds real simulations; a structure the engine panics on
            // (an unsupported entity) must fail its own row, not the whole run.
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                port_one(&root, &file, specs.as_deref(), &out, &rel, max_ticks, format)
            }))
            .unwrap_or_else(|panic| {
                let why = panic
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| panic.downcast_ref::<&str>().copied())
                    .unwrap_or("the harness panicked");
                Err(why.to_string())
            });
            match outcome {
                Ok(source) => {
                    ported += 1;
                    println!("ported  {shown}  ({source})");
                }
                Err(why) if why.starts_with("skipped") => {
                    skipped += 1;
                    println!("skipped {shown}  ({why})");
                }
                Err(why) => {
                    failed += 1;
                    eprintln!("FAILED  {shown}  {why}");
                }
            }
        }
    }
    println!(
        "\n{ported} ported, {skipped} skipped, {failed} failed → {}",
        out.display()
    );
    std::process::exit(i32::from(failed > 0));
}

fn port_oracle_plot(
    plot: &mc_test::oracle_world::scan::Plot,
    out: &Path,
    format: PortFormat,
) -> Result<PathBuf, String> {
    let bytes = plot.template_nbt_bytes()?;
    let mut schematic = from_structure_nbt(&bytes)
        .map_err(|e| format!("converting oracle plot to schematic: {e:?}"))?;
    schematic.metadata.name = Some(plot.spec.id.clone());
    let spec = serde_json::to_string_pretty(&plot.spec.case)
        .map_err(|e| format!("serializing oracle case: {e}"))?;
    mc_test::parse_suite(&spec, &plot.spec.id)?;
    schematic.metadata.embedded_test = Some(spec);
    let encoded = format.serialize(&schematic)?;
    let dest = out
        .join(&plot.spec.category)
        .join(format!("{}.{}", plot.spec.id, format.ext()));
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&dest, encoded).map_err(|e| format!("writing {}: {e}", dest.display()))?;
    Ok(dest)
}

/// Convert one structure. `Ok` names the descriptor's source; `Err` beginning
/// with `skipped` is a non-error (nothing to port).
fn port_one(
    root: &Path,
    file: &Path,
    specs: Option<&Path>,
    out: &Path,
    rel: &Path,
    max_ticks: u64,
    format: PortFormat,
) -> Result<String, String> {
    let what = file
        .file_stem()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let text =
        std::fs::read_to_string(file).map_err(|e| format!("reading {}: {e}", file.display()))?;

    // The output carrier needs a UniversalSchematic; only the modern
    // `data:`-flavor imports to one. The old engine flavor pairs with
    // sidecar descriptors already and needs no porting.
    let mut schematic =
        nucleation::formats::structure_snbt::from_structure_snbt(text.as_bytes())
            .map_err(|e| {
                format!("skipped: not a `data:`-flavor structure, keep its sidecar descriptor ({e})")
            })?;

    // A hand-written descriptor wins; the synthesizer is the fallback.
    let sidecar = file.with_extension("").with_extension("test.json");
    let mirrored = specs.map(|s| {
        s.join(file.strip_prefix(root).unwrap_or(file))
            .with_extension("")
            .with_extension("test.json")
    });
    let (spec, source) = if sidecar.is_file() {
        (
            std::fs::read_to_string(&sidecar).map_err(|e| e.to_string())?,
            "hand-written sidecar",
        )
    } else if let Some(mirrored) = mirrored.filter(|m| m.is_file()) {
        (
            std::fs::read_to_string(&mirrored).map_err(|e| e.to_string())?,
            "hand-written spec",
        )
    } else {
        let structure = load_structure(file)?;
        // Probe: what does the engine refuse to simulate? Those blocks get
        // asserted inert in the synthesized spec — machinery blocks the
        // engine models keep their behaviour, terrain and mob-test dressing
        // do nothing. A machine gutted by that goes honestly red on its
        // accept claim rather than lying green.
        let mut inert: Vec<String> = Vec::new();
        for _ in 0..4 {
            match mc_test::try_build_sim(
                &structure,
                mc_test::mc_tick::Pos::new(0, 0, 0),
                mc_test::SettleMode::Placement,
                &[],
                &inert,
                None,
                &what,
            ) {
                Ok(_) => break,
                Err(report) => {
                    // "...simulated as nothing: a, b[c=d], e" — take the names.
                    let Some(list) = report.rsplit("simulated as nothing: ").next() else {
                        break;
                    };
                    let before = inert.len();
                    for descriptor in list.split(", ") {
                        let name = descriptor.split('[').next().unwrap_or(descriptor).trim();
                        if name.starts_with("minecraft:")
                            && !inert.iter().any(|n| n == name)
                            && name != "minecraft:test_block"
                        {
                            inert.push(name.to_string());
                        }
                    }
                    if inert.len() == before {
                        break;
                    }
                }
            }
        }
        // The litematic carrier compacts to the non-air bounding box; the
        // spec pre-shifts its positions and records the original origin so
        // absolute-position-hashed update order stays what it was — a
        // one-block shift phase-shifts observer chains.
        let mut min = (i32::MAX, i32::MAX, i32::MAX);
        for (pos, entry) in &structure.blocks {
            let name = structure.palette[*entry]
                .split('[')
                .next()
                .unwrap_or_default();
            if name != "minecraft:air" {
                min = (min.0.min(pos.x), min.1.min(pos.y), min.2.min(pos.z));
            }
        }
        let shift = if min.0 == i32::MAX { (0, 0, 0) } else { min };
        let spec = mc_test::synthesize_block_based(&structure, &what, max_ticks, &inert, shift)
            .ok_or(
                "skipped: no expressible test-block claim and no hand-written spec".to_string(),
            )?;
        (spec, "synthesized from test blocks")
    };

    mc_test::parse_suite(&spec, &what).map_err(|e| format!("{source}: {e}"))?;
    schematic.metadata.embedded_test = Some(spec.trim().to_string());
    let bytes = format.serialize(&schematic)?;
    let dest = out.join(rel).with_extension(format.ext());
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&dest, bytes).map_err(|e| format!("writing {}: {e}", dest.display()))?;
    Ok(source.to_string())
}
