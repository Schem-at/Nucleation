//! Slimestone tools against the real schematics `mc-tick` is tested with.

use std::path::PathBuf;

use mc_lab::slimestone::modules::all_modules;
use mc_lab::slimestone::{
    analyze, AdhesionReport, BlockMap, FlightConfig, Placement, SlimeIr, SlimestoneError, View,
};

fn corpus() -> Vec<(String, BlockMap)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../mc-tick/tests/corpus/structures");
    let mut builds: Vec<(String, BlockMap)> = std::fs::read_dir(&dir)
        .expect("the mc-tick corpus is in the repository")
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "snbt"))
        .map(|path| {
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&path).unwrap();
            let blocks = BlockMap::from_snbt(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
            (name, blocks)
        })
        .collect();
    builds.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(builds.len() > 50);
    builds
}

#[test]
fn every_schematic_survives_the_ir() {
    let (mut snbt, mut text) = (0, 0);
    for (name, blocks) in corpus() {
        for view in [View::Top, View::Front, View::Side] {
            let ir = SlimeIr::from_blocks_in(&blocks, view);
            let read = SlimeIr::parse(&ir.to_text()).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(read, ir, "{name} {view:?} text");
            let read = SlimeIr::from_json(&ir.to_json()).unwrap();
            assert_eq!(read.to_blocks().unwrap(), blocks, "{name} {view:?} JSON");
        }
        snbt += blocks.to_snbt().0.len();
        text += SlimeIr::from_blocks_shortest(&blocks).to_text().len();
    }
    println!("corpus: {snbt} bytes of SNBT, {text} of IR, {:.1}x", snbt as f64 / text as f64);
    // These are doors, computers, and cart tracks, where most of the text is
    // legend: every state of dust and repeater is spelled out once.
    assert!(snbt >= 4 * text, "{snbt} bytes of SNBT, {text} of IR");
}

#[test]
fn flying_machines_shrink_tenfold() {
    let (mut snbt, mut text) = (0, 0);
    for module in all_modules() {
        snbt += module.blocks.to_snbt().0.len();
        text += module.ir().to_text().len();
    }
    println!("modules: {snbt} bytes of SNBT, {text} of IR, {:.1}x", snbt as f64 / text as f64);
    assert!(snbt >= 10 * text, "{snbt} bytes of SNBT, {text} of IR");
}

/// In a debug build this also checks, stroke by stroke, that every push the
/// simulator makes is one the preview allows.
#[test]
fn piston_machines_run_under_analysis() {
    let mut strokes = 0;
    for (name, blocks) in corpus() {
        if blocks.pistons().next().is_none() || blocks.len() > 3000 {
            continue;
        }
        AdhesionReport::of(&blocks).unwrap_or_else(|e| panic!("{name}: {e}"));
        let config =
            FlightConfig { ticks: 60, placement: Placement::Updating, ..FlightConfig::default() };
        let started = std::time::Instant::now();
        match analyze(&blocks, &config) {
            Ok(report) => {
                let made: usize = report.pistons.iter().map(|p| p.extends + p.retracts).sum();
                strokes += made;
                println!(
                    "{name}: {} blocks, {:?}, {made} strokes, {} jams, {:?}",
                    blocks.len(),
                    report.verdict,
                    report.jams.len(),
                    started.elapsed()
                );
            }
            Err(SlimestoneError::Unsupported(why)) => println!("{name}: refused, {why}"),
            Err(other) => panic!("{name}: {other}"),
        }
    }
    assert!(strokes > 100, "only {strokes} strokes were checked");
}
