//! The committed oracle world, end to end: it is what the generator makes, its
//! books parse, and mc-tick does what they say wherever it is known to.

use std::path::{Path, PathBuf};

use mc_test::oracle_world::anvil::AnvilWorld;
use mc_test::oracle_world::capture::{compare, verify};
use mc_test::oracle_world::export::{write_datapack, write_plan};
use mc_test::oracle_world::run::{known_divergences, run_plot, Outcome};
use mc_test::oracle_world::scan::{scan, scan_world, Scan};
use mc_test::oracle_world::{catalog, generate};
use mc_test::Engine;

const MC: (&str, i32) = ("26.2", 4903);

fn world_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../worlds/mc-tick-oracle")
}

fn committed() -> Scan {
    let scan = scan(&world_dir()).expect("the committed world opens");
    assert!(
        scan.broken.is_empty(),
        "unreadable books: {:?}",
        scan.broken
    );
    scan
}

/// A folder of our own under the target directory, emptied first.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("oracle-world")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the target directory is writable");
    dir
}

#[test]
fn the_committed_world_is_what_the_generator_makes() {
    let fresh = generate::generate(&catalog::all()).expect("the catalog generates");
    let saved = AnvilWorld::open(&world_dir()).expect("the committed world opens");
    assert_eq!(saved.chunks.len(), fresh.chunks.len());
    for (at, want) in &fresh.chunks {
        let got = &saved.chunks[at];
        assert_eq!(got.entities, want.entities, "entities in chunk {at:?}");
        assert_eq!(
            got.block_entities, want.block_entities,
            "block entities in chunk {at:?}"
        );
        for y in 64..80 {
            for cell in 0..256 {
                let pos = [at.0 * 16 + cell % 16, y, at.1 * 16 + cell / 16];
                assert_eq!(
                    saved.block(pos),
                    fresh.block(pos),
                    "{pos:?}; run `cargo run -p mc-test --bin oracle-world -- generate`"
                );
            }
        }
    }
}

#[test]
fn generating_twice_writes_the_same_bytes() {
    let write = |name| {
        let dir = scratch(name);
        generate::write_world(&dir, &catalog::all()).expect("writes");
        dir
    };
    let (a, b) = (write("bytes-a"), write("bytes-b"));
    for file in ["level.dat", "region/r.0.0.mca", "entities/r.0.0.mca"] {
        let read = |dir: &Path| std::fs::read(dir.join(file)).expect(file);
        assert!(read(&a) == read(&b), "{file} differs between runs");
    }
}

#[test]
fn a_foreign_save_is_never_overwritten() {
    let dir = scratch("foreign");
    std::fs::create_dir(dir.join("region")).expect("creates");
    std::fs::write(dir.join("region/r.0.0.mca"), b"somebody's base").expect("writes");
    generate::write_world(&dir, &catalog::all()).expect_err("refused");
    let kept = std::fs::read(dir.join("region/r.0.0.mca")).expect("still there");
    assert_eq!(kept, b"somebody's base");
}

#[test]
fn every_plot_covers_something() {
    let scan = committed();
    assert!(scan.plots.len() >= 60, "{} plots", scan.plots.len());
    for plot in &scan.plots {
        let spec = &plot.spec;
        assert!(
            !spec.doc.is_empty(),
            "{} does not say what it tests",
            spec.id
        );
        assert!(!spec.case.actions.is_empty(), "{} does nothing", spec.id);
        assert_eq!(
            spec.authored_origin,
            Some(spec.origin()),
            "{} has moved",
            spec.id
        );
    }
}

#[test]
fn mc_tick_keeps_the_books_it_is_known_to_keep() {
    let known = known_divergences(&world_dir()).expect("the list parses");
    let scan = committed();
    for id in known.keys() {
        let id = id.split('@').next().unwrap_or(id);
        assert!(
            scan.plots.iter().any(|p| p.spec.id == id),
            "{id} is listed but is not a plot"
        );
    }
    let mut broken = Vec::new();
    for plot in scan
        .plots
        .iter()
        .filter(|p| !known.contains_key(&p.spec.id))
    {
        match run_plot(plot, Engine::Interpreted, MC) {
            // The recording must hold to the book as well as the live run did:
            // it is the recording that vanilla is compared with.
            Outcome::Pass(capture) => {
                let misses = verify(&plot.spec, &capture);
                assert!(misses.is_empty(), "{}: {misses:?}", plot.spec.id);
            }
            Outcome::Fail(_, why) => broken.push(why),
            Outcome::Unsupported(why) => broken.push(format!("{}: {why}", plot.spec.id)),
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

/// Books hold no absolute coordinate that matters, so a plot and its chest can
/// be moved together. Dust is left out: its update order hashes positions.
#[test]
fn a_moved_plot_still_means_the_same_thing() {
    let saved = AnvilWorld::open(&world_dir()).expect("opens");
    let shift = [48, 5, -160];
    let mut moved = AnvilWorld::default();
    let scan = scan_world(&saved).expect("scans");
    let find = |scan: &Scan| {
        scan.plots
            .iter()
            .position(|p| p.spec.id == "repeater_lock")
            .expect("there")
    };
    let old = &scan.plots[find(&scan)];
    let [low, high] = old.spec.region;
    let mut carry = |pos: [i32; 3]| {
        let to = std::array::from_fn(|i| pos[i] + shift[i]);
        moved.set_block(to, saved.block(pos));
        if let Some(nbt) = saved.block_entity(pos) {
            moved.set_block_entity(to, nbt.clone());
        }
    };
    for x in low[0]..=high[0] {
        for y in low[1]..=high[1] {
            for z in low[2]..=high[2] {
                carry([x, y, z]);
            }
        }
    }
    carry(old.spec.chest);

    let rescan = scan_world(&moved).expect("scans");
    let new = &rescan.plots[find(&rescan)];
    assert_eq!(
        new.spec.origin(),
        std::array::from_fn(|i| old.spec.origin()[i] + shift[i])
    );
    let run = |plot| match run_plot(plot, Engine::Interpreted, MC) {
        Outcome::Pass(capture) => capture,
        other => panic!("{other:?}"),
    };
    assert_eq!(compare(&run(old), &run(new)).first, None);
}

#[test]
fn a_missed_expectation_is_reported_not_swallowed() {
    let mut scan = committed();
    let at = scan
        .plots
        .iter()
        .position(|p| p.spec.id == "lamp_off_delay")
        .expect("there");
    let plot = &mut scan.plots[at];
    let blocks = plot.spec.case.checks[0]
        .blocks
        .as_mut()
        .expect("a blocks check");
    for state in blocks.values_mut() {
        *state = "minecraft:bedrock".to_string();
    }
    let Outcome::Fail(capture, why) = run_plot(plot, Engine::Interpreted, MC) else {
        panic!("a lamp is not bedrock");
    };
    assert!(why.contains("expected minecraft:bedrock"), "{why}");
    assert!(!verify(&plot.spec, &capture).is_empty());
}

#[test]
fn the_export_covers_every_plot() {
    let scan = committed();
    let dir = scratch("export");
    write_plan(&scan, &dir.join("plan.json")).expect("writes");
    write_datapack(&scan, &dir).expect("writes");
    let plan = std::fs::read_to_string(dir.join("plan.json")).expect("reads");
    let plan: serde_json::Value = serde_json::from_str(&plan).expect("is JSON");
    assert_eq!(
        plan["plots"].as_array().map(Vec::len),
        Some(scan.plots.len())
    );
    let data = dir.join("datapacks/oracle/data/oracle");
    for plot in &scan.plots {
        let id = &plot.spec.id;
        assert!(
            data.join(format!("structure/{id}.nbt")).exists(),
            "{id} has no structure"
        );
        for name in ["start", "tick", "finish", "reset"] {
            assert!(
                data.join(format!("function/{id}/{name}.mcfunction"))
                    .exists(),
                "{id}/{name}"
            );
        }
    }
}

#[cfg(feature = "jit")]
#[test]
fn the_compiled_engines_match_the_interpreter() {
    use mc_test::oracle_world::run::cross_check;
    let known = known_divergences(&world_dir()).expect("the list parses");
    for (engine, name, at_least) in [(Engine::Compiled, "compiled", 10), (Engine::Jit, "jit", 15)] {
        let mut ran = 0;
        for plot in &committed().plots {
            let id = &plot.spec.id;
            if known.contains_key(&format!("{id}@{name}")) {
                continue;
            }
            if let Ok(diff) = cross_check(plot, engine, MC) {
                assert_eq!(diff.first, None, "{id} on {name}");
                ran += 1;
            }
        }
        // Declining every plot would otherwise look like agreement.
        assert!(ran >= at_least, "{name} took only {ran} plots");
    }
}
