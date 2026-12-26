//! Generate, list, run, export and compare oracle worlds.
//!
//! `tools/oracle-world/run_oracle.py` strings these together with a real
//! Minecraft; see `worlds/mc-tick-oracle/README.md`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use mc_test::oracle_world::capture::{compare, render, verify, Capture};
use mc_test::oracle_world::run::{cross_check, engine_name, known_divergences, run_plot, Outcome};
use mc_test::oracle_world::scan::{scan, Scan};
use mc_test::oracle_world::{catalog, export, generate};
use mc_test::Engine;

const WORLD: &str = "worlds/mc-tick-oracle";

/// A Minecraft world that is its own redstone test suite.
#[derive(Parser)]
#[command(name = "oracle-world", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Rebuild the world from the catalog. Same catalog, same blocks.
    Generate {
        #[arg(default_value = WORLD)]
        world: PathBuf,
    },
    /// List the plots a world's chest books declare.
    List {
        #[arg(default_value = WORLD)]
        world: PathBuf,
    },
    /// Run a world's plots through mc-tick and check what their books expect.
    Run {
        #[arg(default_value = WORLD)]
        world: PathBuf,
        #[arg(long, value_enum, default_value_t = EngineArg::Interpreted)]
        engine: EngineArg,
        /// Only plots whose id contains this.
        #[arg(long)]
        only: Option<String>,
        /// Write one capture per plot here.
        #[arg(long)]
        captures: Option<PathBuf>,
        /// Behave as this version: `name=data_version`. Default: the save's own.
        #[arg(long)]
        version: Option<String>,
    },
    /// Write the vanilla driver's plan, and optionally a datapack into the save.
    Export {
        #[arg(default_value = WORLD)]
        world: PathBuf,
        #[arg(long)]
        plan: PathBuf,
        /// Also write `<world>/datapacks/oracle`.
        #[arg(long)]
        datapack: bool,
    },
    /// Compare two capture directories; the first is the truth.
    Compare {
        vanilla: PathBuf,
        mctick: PathBuf,
        /// The world whose known-divergences.txt excuses what it lists.
        #[arg(long, default_value = WORLD)]
        world: PathBuf,
        /// Also write the diffs as JSON.
        #[arg(long)]
        json: Option<PathBuf>,
    },
    /// Hold recordings, normally vanilla's, to what the books expect.
    Verify {
        captures: PathBuf,
        #[arg(default_value = WORLD)]
        world: PathBuf,
    },
    /// Check that a save opened by a newer Minecraft still carries every book
    /// unchanged, then run it.
    UpgradeCheck {
        upgraded: PathBuf,
        /// The save it was upgraded from.
        #[arg(long, default_value = WORLD)]
        original: PathBuf,
    },
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum EngineArg {
    Interpreted,
    Compiled,
    Jit,
}

/// Plot id, or `id@engine`, → why it is known to diverge.
type Known = BTreeMap<String, String>;

fn main() -> ExitCode {
    match run(Cli::parse().command) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(why) => {
            eprintln!("oracle-world: {why}");
            ExitCode::from(2)
        }
    }
}

/// `Ok(false)` is a finding (exit 1); `Err` means it could not run (exit 2).
fn run(command: Command) -> Result<bool, String> {
    match command {
        Command::Generate { world } => {
            let drafts = catalog::all();
            generate::write_world(&world, &drafts)?;
            println!("{}: {} plots", world.display(), drafts.len());
            Ok(true)
        }
        Command::List { world } => {
            let scan = scan(&world)?;
            for plot in &scan.plots {
                let spec = &plot.spec;
                println!(
                    "{:28} {:11} {:3} ticks  {:2} actions  {:2} checks  chest {:?}",
                    spec.id,
                    spec.category,
                    spec.horizon,
                    spec.case.actions.len(),
                    spec.case.checks.len(),
                    spec.chest
                );
            }
            Ok(report_broken(&scan))
        }
        Command::Run {
            world,
            engine,
            only,
            captures,
            version,
        } => {
            let mut scan = scan(&world)?;
            if let Some(only) = only {
                scan.plots.retain(|plot| plot.spec.id.contains(&only));
            }
            let engine = match engine {
                EngineArg::Interpreted => Engine::Interpreted,
                EngineArg::Compiled => Engine::Compiled,
                EngineArg::Jit => Engine::Jit,
            };
            let version = parse_version(version.as_deref(), scan.data_version)?;
            let known = known_divergences(&world)?;
            run_suite(
                &scan,
                &known,
                engine,
                (&version.0, version.1),
                captures.as_deref(),
            )
        }
        Command::Export {
            world,
            plan,
            datapack,
        } => {
            let mut scan = scan(&world)?;
            scan.plots.retain(|plot| match export::drivable(plot) {
                Ok(()) => true,
                Err(why) => {
                    println!("skipping {}: {why}", plot.spec.id);
                    false
                }
            });
            export::write_plan(&scan, &plan)?;
            if datapack {
                export::write_datapack(&scan, &world)?;
            }
            println!("{} plots exported", scan.plots.len());
            Ok(report_broken(&scan))
        }
        Command::Compare {
            vanilla,
            mctick,
            world,
            json,
        } => compare_dirs(
            &vanilla,
            &mctick,
            &known_divergences(&world)?,
            json.as_deref(),
        ),
        Command::Verify { captures, world } => verify_books(&captures, &world),
        Command::UpgradeCheck { upgraded, original } => upgrade_check(&upgraded, &original),
    }
}

fn parse_version(text: Option<&str>, saved: i32) -> Result<(String, i32), String> {
    let Some(text) = text else {
        return Ok((format!("data-version-{saved}"), saved));
    };
    let (name, number) = text
        .split_once('=')
        .ok_or("--version is name=data_version")?;
    let number = number
        .parse()
        .map_err(|_| format!("{number:?} is not a data version"))?;
    Ok((name.to_string(), number))
}

fn report_broken(scan: &Scan) -> bool {
    for (chest, why) in &scan.broken {
        println!("BROKEN BOOK in the chest at {chest:?}: {why}");
    }
    scan.broken.is_empty()
}

fn run_suite(
    scan: &Scan,
    known: &Known,
    engine: Engine,
    version: (&str, i32),
    captures: Option<&Path>,
) -> Result<bool, String> {
    let built_in = match engine {
        Engine::Interpreted => true,
        Engine::Compiled => cfg!(feature = "compiled"),
        Engine::Jit => cfg!(feature = "jit"),
    };
    if !built_in {
        return Err(format!(
            "this build has no {} engine; build with `--features jit`",
            engine_name(engine)
        ));
    }
    let (mut passed, mut failed, mut excused, mut refused) = (0, 0, 0, 0);
    // Engine panics are caught and reported per plot; the default hook would
    // interleave a backtrace hint with the table.
    std::panic::set_hook(Box::new(|_| {}));
    for plot in &scan.plots {
        let id = &plot.spec.id;
        let outcome = run_plot(plot, engine, version);
        if let (Some(dir), Some(capture)) = (captures, outcome.capture()) {
            capture.write(dir)?;
        }
        // A compiled engine must also match the interpreter exactly: with no
        // event log, agreeing with the book alone would be a weaker claim.
        let drift = match (engine, &outcome) {
            (Engine::Interpreted, _) | (_, Outcome::Unsupported(_)) => None,
            _ => match cross_check(plot, engine, version) {
                Ok(diff) => diff.first.is_some().then_some(diff),
                Err(why) => {
                    failed += 1;
                    println!("FAILED       {id}: nothing to compare with: {why}");
                    continue;
                }
            },
        };
        if let Some(diff) = drift {
            let excuse = format!(
                "{id}@{}",
                engine_name(engine).trim_start_matches("mc-tick/")
            );
            if let Some(why) = known.get(&excuse) {
                excused += 1;
                println!("known        {excuse}: {why}");
                continue;
            }
            failed += 1;
            println!("DRIFTED      {id}\n{}", render(&[diff]));
            continue;
        }
        match outcome {
            Outcome::Pass(_) => {
                passed += 1;
                println!("ok           {id}");
            }
            Outcome::Unsupported(why) => {
                refused += 1;
                println!("unsupported  {id}: {why}");
            }
            Outcome::Fail(..) if known.contains_key(id) => {
                excused += 1;
                println!("known        {id}: {}", known[id]);
            }
            Outcome::Fail(_, why) => {
                failed += 1;
                println!("FAILED       {id}");
                why.lines()
                    .filter(|l| l.contains("expected"))
                    .for_each(|l| println!("    {l}"));
            }
        }
    }
    let _ = std::panic::take_hook();
    println!(
        "\n{}: {passed} passed, {failed} failed, {excused} known divergences, {refused} unsupported",
        engine_name(engine)
    );
    // Running nothing is not the same as finding nothing wrong.
    if passed + failed + excused == 0 {
        return Err(format!("{} ran no plot at all", engine_name(engine)));
    }
    Ok(report_broken(scan) && failed == 0)
}

fn compare_dirs(
    vanilla: &Path,
    mctick: &Path,
    known: &Known,
    json: Option<&Path>,
) -> Result<bool, String> {
    let mut names: Vec<_> = std::fs::read_dir(vanilla)
        .map_err(|e| format!("{}: {e}", vanilla.display()))?
        .filter_map(|entry| Some(entry.ok()?.file_name()))
        .filter(|name| Path::new(name).extension().is_some_and(|e| e == "json"))
        .collect();
    names.sort();
    if names.is_empty() {
        return Err(format!("no captures in {}", vanilla.display()));
    }
    let mut diffs = Vec::new();
    let mut missing = Vec::new();
    for name in &names {
        let subject = mctick.join(name);
        if subject.exists() {
            diffs.push(compare(
                &Capture::read(&vanilla.join(name))?,
                &Capture::read(&subject)?,
            ));
        } else {
            missing.push(name.to_string_lossy().trim_end_matches(".json").to_string());
        }
    }
    print!("{}", render(&diffs));
    if !missing.is_empty() {
        println!(
            "not recorded in {}: {}",
            mctick.display(),
            missing.join(", ")
        );
    }
    let diverged = diffs
        .iter()
        .filter(|diff| diff.first.is_some())
        .map(|diff| &diff.plot);
    let new: Vec<&str> = diverged
        .chain(&missing)
        .filter(|id| !known.contains_key(*id))
        .map(String::as_str)
        .collect();
    let fixed: Vec<&str> = diffs
        .iter()
        .filter(|diff| diff.first.is_none() && known.contains_key(&diff.plot))
        .map(|diff| diff.plot.as_str())
        .collect();
    if !new.is_empty() {
        println!("not in the known list: {}", new.join(", "));
    }
    if !fixed.is_empty() {
        println!("listed as known, but agrees now: {}", fixed.join(", "));
    }
    if let Some(path) = json {
        let text = serde_json::to_string_pretty(&diffs).map_err(|e| e.to_string())?;
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(new.is_empty())
}

fn verify_books(captures: &Path, world: &Path) -> Result<bool, String> {
    let scan = scan(world)?;
    let (mut held, mut wrong) = (0, 0);
    for plot in &scan.plots {
        let id = &plot.spec.id;
        let path = captures.join(format!("{id}.json"));
        if !path.exists() {
            println!("no recording of {id}");
            continue;
        }
        let misses = verify(&plot.spec, &Capture::read(&path)?);
        if misses.is_empty() {
            held += 1;
        } else {
            wrong += 1;
            println!("{id}");
            misses.iter().for_each(|miss| println!("    {miss}"));
        }
    }
    println!("{held} books hold, {wrong} do not");
    Ok(report_broken(&scan) && wrong == 0)
}

fn upgrade_check(upgraded: &Path, original: &Path) -> Result<bool, String> {
    let (before, after) = (scan(original)?, scan(upgraded)?);
    println!(
        "data version {} -> {}",
        before.data_version, after.data_version
    );
    let mut intact = report_broken(&after);
    for old in &before.plots {
        let id = &old.spec.id;
        match after.plots.iter().find(|plot| plot.spec.id == *id) {
            None => {
                intact = false;
                println!("LOST     {id}: no readable book at {:?}", old.spec.chest);
            }
            Some(new) if new.book != old.book => {
                intact = false;
                println!("CHANGED  {id}: the book no longer says what it said");
            }
            Some(new) => {
                for (cell, was, now) in new.changed_blocks(old) {
                    println!("migrated {id} {cell:?}: {was} -> {now}");
                }
            }
        }
    }
    println!(
        "{} of {} books intact\n",
        after.plots.len(),
        before.plots.len()
    );
    let version = (
        format!("data-version-{}", after.data_version),
        after.data_version,
    );
    let passed = run_suite(
        &after,
        &known_divergences(original)?,
        Engine::Interpreted,
        (&version.0, version.1),
        None,
    )?;
    Ok(intact && passed)
}
