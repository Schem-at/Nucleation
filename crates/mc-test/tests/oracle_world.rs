//! The committed oracle world, end to end: it is what the generator makes, its
//! books parse, vanilla's recording is of this world, and mc-tick strays from
//! that recording only as the ledger says, tick by tick.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use mc_test::oracle_world::anvil::AnvilWorld;
use mc_test::oracle_world::capture::{compare, verify};
use mc_test::oracle_world::export::{drivable, write_datapack, write_plan};
use mc_test::oracle_world::ledger::{audit_all, Audit, Ledger, Truth};
use mc_test::oracle_world::run::{run_plot, Outcome};
use mc_test::oracle_world::scan::{scan, scan_world, Scan};
use mc_test::oracle_world::{catalog, generate};
use mc_test::Engine;

const MC: (&str, i32) = ("26.4.1", 5141);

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
        for y in 64..96 {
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
    let mut files = vec![PathBuf::from("level.dat")];
    for sub in ["region", "entities"] {
        let mut names: Vec<_> = std::fs::read_dir(a.join(sub))
            .expect(sub)
            .map(|e| PathBuf::from(sub).join(e.expect("entry").file_name()))
            .collect();
        names.sort();
        assert!(!names.is_empty(), "{sub} should not be empty");
        files.extend(names);
    }
    for file in files {
        let read = |dir: &Path| std::fs::read(dir.join(&file)).expect("file exists");
        assert!(read(&a) == read(&b), "{file:?} differs between runs");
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
    assert!(scan.plots.len() >= 130, "{} plots", scan.plots.len());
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

fn recorded() -> Truth {
    Truth::load(&world_dir())
        .expect("vanilla.json.gz reads")
        .expect("vanilla.json.gz is there")
}

fn ledger() -> Ledger {
    Ledger::load(&world_dir()).expect("the ledger reads")
}

/// The world, its recording, and every plot run on every engine this build has:
/// made once for all the tests that look at it.
struct Runs {
    scan: Scan,
    truth: Truth,
    /// By plot; the interpreter first.
    audits: Vec<Vec<Audit>>,
}

fn runs() -> &'static Runs {
    static RUNS: OnceLock<Runs> = OnceLock::new();
    RUNS.get_or_init(|| {
        let (scan, truth) = (committed(), recorded());
        let vanilla: Vec<_> = scan.plots.iter().map(|p| truth.of(p).ok()).collect();
        let others: &[Engine] = match cfg!(feature = "jit") {
            true => &[Engine::Compiled, Engine::Jit],
            false => &[],
        };
        let audits = audit_all(&scan.plots, &vanilla, MC, others);
        Runs {
            audits,
            scan,
            truth,
        }
    })
}

#[test]
fn vanilla_was_recorded_on_this_very_world_and_keeps_its_books() {
    let truth = recorded();
    assert_eq!((&*truth.mc_version, truth.data_version), MC);
    let scan = committed();
    for plot in scan.plots.iter().filter(|p| drivable(p).is_ok()) {
        let vanilla = truth.of(plot).unwrap_or_else(|why| panic!("{why}"));
        assert_eq!(vanilla.engine, "vanilla");
        let misses = verify(&plot.spec, vanilla);
        assert!(misses.is_empty(), "{}: {misses:?}", plot.spec.id);
    }
    for id in truth.plots.keys() {
        assert!(scan.plots.iter().any(|p| p.spec.id == *id), "{id} is gone");
    }
}

#[test]
fn every_ledger_entry_names_a_plot_and_says_why() {
    let (scan, ledger) = (committed(), ledger());
    let is_plot = |id: &str| scan.plots.iter().any(|p| p.spec.id == id);
    for (key, entry) in &ledger.plots {
        let id = key.split('@').next().unwrap_or(key);
        assert!(is_plot(id), "{key} is listed but is not a plot");
        assert!(!entry.why.is_empty(), "{key} has no reason");
    }
    for id in ledger.declined.values().flatten() {
        assert!(is_plot(id), "{id} is listed as declined but is not a plot");
    }
}

/// Every plot, listed or not, is held to vanilla on every tick. Being listed
/// excuses exactly the cells and ticks listed.
#[test]
fn mc_tick_strays_from_vanilla_only_as_the_ledger_says() {
    let ledger = ledger();
    let mut news = Vec::new();
    for audits in &runs().audits {
        let run = &audits[0];
        for line in ledger.judge(&run.key, &run.found).new.lines() {
            news.push(format!("{}: {line}", run.key));
        }
    }
    assert!(news.is_empty(), "new divergences:\n{}", news.join("\n"));
}

/// The point of the ledger: a plot with a known bug still catches the next one.
#[test]
fn a_second_regression_in_a_listed_plot_is_news() {
    use mc_test::oracle_world::ledger::{Entry, Findings};

    let runs = runs();
    let mut tried = 0;
    for (plot, audits) in runs.scan.plots.iter().zip(&runs.audits) {
        let run = &audits[0];
        let Some(got) = run.outcome.capture() else {
            continue;
        };
        let keys: Vec<String> = got.initial.blocks.keys().cloned().collect();
        if keys.len() < 2 {
            continue;
        }
        let vanilla = runs.truth.of(plot).expect("recorded");

        // Synthesize a first known divergence on `first_at`, then break a
        // second cell `second_at` and verify the ledger still catches it.
        let (first_at, second_at) = (&keys[0], &keys[1]);
        let mut first_broken = got.clone();
        first_broken.initial.blocks.remove(first_at);
        let first_cells = compare(vanilla, &first_broken).spans;
        let mut synthetic = Ledger::default();
        synthetic.plots.insert(
            run.key.clone(),
            Entry {
                why: "synthetic known divergence".to_string(),
                refused: None,
                checks: Vec::new(),
                cells: first_cells.iter().map(ToString::to_string).collect(),
            },
        );

        let mut both_broken = first_broken;
        both_broken.initial.blocks.remove(second_at);
        let both_found = Findings {
            cells: compare(vanilla, &both_broken).spans,
            ..run.found.clone()
        };
        let new = synthetic.judge(&run.key, &both_found).new;
        assert!(
            new.cells.iter().any(|span| span.at == *second_at),
            "{}: losing {second_at} went unnoticed",
            plot.spec.id
        );
        tried += 1;
        if tried >= 30 {
            break;
        }
    }
    assert!(tried >= 30, "only {tried} plots were tried");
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

/// The floor does not end where a plot's box does. Water that thinks so runs
/// for the edge.
#[test]
fn a_plot_stands_on_ground_wider_than_its_box() {
    let scan = committed();
    let find = |id: &str| scan.plots.iter().find(|p| p.spec.id == id).expect("there");
    let plot = find("waterlogged_chest_works");
    let [width, _, depth] = plot.spec.size();
    let (alone, grounded) = (
        plot.structure().expect("parses"),
        plot.grounded_structure().expect("parses"),
    );
    assert_eq!(grounded.size, alone.size);
    let around: Vec<_> = grounded.blocks[alone.blocks.len()..]
        .iter()
        .map(|(at, _)| (at.x, at.y, at.z))
        .collect();
    let inside = |x, z| (0..width).contains(&x) && (0..depth).contains(&z);
    assert!(around.iter().all(|&(x, y, z)| y == 0 && !inside(x, z)));
    // As far as water looks for a drop, from any cell of the box.
    for x in -5..width + 5 {
        for z in -5..depth + 5 {
            assert!(inside(x, z) || around.contains(&(x, 0, z)), "{x},{z}");
        }
    }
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

/// Dust and all, the page a person reads agrees with the tests above.
#[cfg(feature = "jit")]
#[test]
fn the_committed_dashboard_is_current() {
    use mc_test::oracle_world::dashboard::Dashboard;
    let runs = runs();
    let page = Dashboard::from_runs(&runs.scan, &runs.truth, &ledger(), &runs.audits);
    for (file, want) in [("PARITY.md", page.markdown()), ("parity.html", page.html())] {
        let got = std::fs::read_to_string(world_dir().join(file)).expect(file);
        assert!(
            got == want,
            "{file} is out of date; run `oracle-world dashboard`"
        );
    }
}

#[cfg(feature = "jit")]
#[test]
fn the_compiled_engines_stray_only_as_the_ledger_says() {
    let (ledger, runs) = (ledger(), runs());
    let mut news = Vec::new();
    let mut ran = [0; 2];
    for (plot, audits) in runs.scan.plots.iter().zip(&runs.audits) {
        for (i, run) in audits[1..].iter().enumerate() {
            let name = run.key.rsplit('@').next().unwrap_or_default();
            let id = &plot.spec.id;
            match &run.declined {
                Some(why) if !ledger.declined[name].contains(id) => {
                    news.push(format!("{}: no longer taken: {why}", run.key));
                }
                Some(_) => {}
                None => ran[i] += 1,
            }
            for line in ledger.judge(&run.key, &run.found).new.lines() {
                news.push(format!("{}: {line}", run.key));
            }
        }
    }
    assert!(news.is_empty(), "{}", news.join("\n"));
    // Declining every plot would otherwise look like agreement.
    assert!(ran[0] >= 20 && ran[1] >= 25, "took only {ran:?} plots");
}
