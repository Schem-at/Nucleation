//! Generate, list, run, export and compare oracle worlds.
//!
//! `tools/oracle-world/run_oracle.py` strings these together with a real
//! Minecraft; see `worlds/mc-tick-oracle/README.md`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use mc_test::oracle_world::capture::{compare, render, verify, Capture};
use mc_test::oracle_world::dashboard::{Dashboard, Status};
use mc_test::oracle_world::ledger::{
    audit_all, short_name, Entry, Findings, Ledger, Truth, LEDGER_FILE,
};
use mc_test::oracle_world::scan::{scan, Plot, Scan};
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
    /// Run a world's plots through mc-tick. Each is held to its book and, if
    /// the world has a vanilla.json.gz, to what Minecraft did on every tick.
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
        /// Behave as this version: `name=data_version`. Default: the one in
        /// vanilla.json.gz, or else the save's own.
        #[arg(long)]
        version: Option<String>,
    },
    /// Take mc-tick's behaviour now as known. Rewrites known-divergences.json,
    /// keeping each entry's reason; one without a reason excuses nothing.
    Accept {
        #[arg(default_value = WORLD)]
        world: PathBuf,
        /// First replace vanilla.json.gz with these recordings.
        #[arg(long, requires = "version")]
        vanilla: Option<PathBuf>,
        /// The Minecraft that made them: `name=data_version`.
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
        /// The world whose known-divergences.json excuses what it lists.
        #[arg(long, default_value = WORLD)]
        world: PathBuf,
        /// Also write the diffs as JSON.
        #[arg(long)]
        json: Option<PathBuf>,
    },
    /// Compare a new Minecraft's recordings with the committed ones: what did
    /// the game itself change?
    Drift {
        captures: PathBuf,
        #[arg(default_value = WORLD)]
        world: PathBuf,
    },
    /// Run every plot on every engine and write PARITY.md and parity.html.
    /// Needs a build with `--features jit`.
    Dashboard {
        #[arg(default_value = WORLD)]
        world: PathBuf,
        /// Where to write them; the world's own folder if omitted.
        #[arg(long)]
        out: Option<PathBuf>,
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
            let truth = Truth::load(&world)?;
            let version = match (version, &truth) {
                (None, Some(truth)) => (truth.mc_version.clone(), truth.data_version),
                (text, _) => parse_version(text.as_deref(), scan.data_version)?,
            };
            let ledger = Ledger::load(&world)?;
            let suite = Suite {
                scan: &scan,
                ledger: &ledger,
                truth: recordings(&scan, truth.as_ref())?,
                version: (&version.0, version.1),
            };
            suite.run(engine, captures.as_deref())
        }
        Command::Accept {
            world,
            vanilla,
            version,
        } => accept(&world, vanilla.as_deref(), version.as_deref()),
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
        } => compare_dirs(&vanilla, &mctick, &Ledger::load(&world)?, json.as_deref()),
        Command::Drift { captures, world } => drift(&captures, &world),
        Command::Dashboard { world, out } => dashboard(&world, out.as_deref().unwrap_or(&world)),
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

/// Vanilla's recording of each plot in `scan`, in order. A recording of
/// something else is an error, not an absence: silently checking less is how a
/// suite rots.
fn recordings<'a>(
    scan: &Scan,
    truth: Option<&'a Truth>,
) -> Result<Vec<Option<&'a Capture>>, String> {
    let of = |plot: &Plot| {
        let truth = truth.filter(|_| export::drivable(plot).is_ok());
        truth.map(|truth| truth.of(plot)).transpose()
    };
    scan.plots
        .iter()
        .map(of)
        .collect::<Result<_, _>>()
        .map_err(|why: String| {
            format!("{why}; record again with tools/oracle-world/run_oracle.py --accept")
        })
}

struct Suite<'a> {
    scan: &'a Scan,
    ledger: &'a Ledger,
    truth: Vec<Option<&'a Capture>>,
    version: (&'a str, i32),
}

impl Suite<'_> {
    fn run(&self, engine: Engine, captures: Option<&Path>) -> Result<bool, String> {
        if !built_in(engine) {
            return Err(format!(
                "this build has no {} engine; build with `--features jit`",
                short_name(engine)
            ));
        }
        let (mut same, mut known, mut failed, mut declined, mut healed) = (0, 0, 0, 0, 0);
        let expected = self.ledger.declined.get(short_name(engine));
        let others: &[Engine] = match engine {
            Engine::Interpreted => &[],
            _ => &[engine],
        };
        let runs = quietly(|| audit_all(&self.scan.plots, &self.truth, self.version, others));

        for (plot, runs) in self.scan.plots.iter().zip(&runs) {
            let id = &plot.spec.id;
            let audit = runs.last().expect("the interpreter at least");
            if let (Some(dir), Some(capture)) = (captures, audit.outcome.capture()) {
                capture.write(dir)?;
            }
            if let Some(why) = &audit.declined {
                if expected.is_some_and(|ids| ids.contains(id)) {
                    declined += 1;
                    println!("declined     {id}: {why}");
                } else {
                    failed += 1;
                    println!("NOW DECLINED {id}: {why}");
                }
                continue;
            }
            let verdict = self.ledger.judge(&audit.key, &audit.found);
            let entry = self.ledger.plots.get(&audit.key);
            if !verdict.new.is_empty() {
                failed += 1;
                let also = entry.map_or(String::new(), |e| {
                    format!(
                        ", besides what is known ({})",
                        or(&e.why, "no reason given")
                    )
                });
                println!("FAILED       {}{also}", audit.key);
                print_findings(&verdict.new);
            } else if audit.found.is_empty() {
                same += 1;
                println!("ok           {id}");
            } else {
                known += 1;
                let why = entry.map_or("", |e| &e.why);
                println!("known        {}: {why}", audit.key);
            }
            if verdict.gone > 0 {
                healed += 1;
                println!("             {} listed facts no longer hold", verdict.gone);
            }
        }
        println!(
            "\nmc-tick/{}: {same} ok, {known} differ only as known, {failed} failed, {declined} declined",
            short_name(engine)
        );
        if healed > 0 {
            println!(
                "{healed} plots do better than {LEDGER_FILE} says; `oracle-world accept` tightens it"
            );
        }
        // Running nothing is not the same as finding nothing wrong.
        if same + known + failed == 0 {
            return Err(format!("{} ran no plot at all", short_name(engine)));
        }
        Ok(report_broken(self.scan) && failed == 0)
    }
}

fn or<'a>(text: &'a str, fallback: &'a str) -> &'a str {
    if text.is_empty() {
        fallback
    } else {
        text
    }
}

fn print_findings(found: &Findings) {
    let lines = found.lines();
    lines.iter().take(12).for_each(|l| println!("    {l}"));
    if lines.len() > 12 {
        println!("    ... {} more", lines.len() - 12);
    }
}

fn built_in(engine: Engine) -> bool {
    match engine {
        Engine::Interpreted => true,
        Engine::Compiled => cfg!(feature = "compiled"),
        Engine::Jit => cfg!(feature = "jit"),
    }
}

/// Engine panics are caught and reported per plot; the default hook would
/// interleave a backtrace hint with the table.
fn quietly<T>(work: impl FnOnce() -> T) -> T {
    std::panic::set_hook(Box::new(|_| {}));
    let out = work();
    let _ = std::panic::take_hook();
    out
}

fn accept(world: &Path, vanilla: Option<&Path>, version: Option<&str>) -> Result<bool, String> {
    let scan = scan(world)?;
    if !report_broken(&scan) {
        return Ok(false);
    }
    let truth = match vanilla {
        Some(captures) => {
            let version = parse_version(version, scan.data_version)?;
            let truth = Truth::gather(&scan, captures, (&version.0, version.1))?;
            truth.save(world)?;
            truth
        }
        None => Truth::load(world)?.ok_or("no vanilla.json.gz to compare with")?,
    };
    let recordings = recordings(&scan, Some(&truth))?;
    let version = (&*truth.mc_version, truth.data_version);
    let old = Ledger::load(world)?;
    // An engine this build lacks keeps what is known about it.
    let missing = |key: &str| {
        [Engine::Compiled, Engine::Jit]
            .into_iter()
            .any(|e| !built_in(e) && key.ends_with(&format!("@{}", short_name(e))))
    };
    let mut new = Ledger {
        plots: old.plots.clone(),
        declined: old.declined.clone(),
    };
    new.plots.retain(|key, _| missing(key));
    let engines = [Engine::Compiled, Engine::Jit].into_iter();
    let engines: Vec<Engine> = engines.filter(|e| built_in(*e)).collect();
    for &engine in &engines {
        new.declined
            .insert(short_name(engine).to_string(), Default::default());
    }
    let runs = quietly(|| audit_all(&scan.plots, &recordings, version, &engines));

    for (plot, runs) in scan.plots.iter().zip(&runs) {
        for (engine, audit) in engines.iter().zip(&runs[1..]) {
            if audit.declined.is_some() {
                let ids = new.declined.get_mut(short_name(*engine));
                ids.expect("just inserted").insert(plot.spec.id.clone());
            }
        }
        for audit in runs {
            if audit.found.is_empty() {
                continue;
            }
            let why = old.plots.get(&audit.key).map(|e| e.why.clone());
            let entry = Entry {
                why: why.unwrap_or_default(),
                refused: audit.found.refused.clone(),
                checks: audit.found.checks.clone(),
                cells: audit.found.cells.iter().map(ToString::to_string).collect(),
            };
            new.plots.insert(audit.key.clone(), entry);
        }
    }
    for (key, entry) in &new.plots {
        match old.plots.get(key) {
            None => println!("new      {key}"),
            Some(before) if before != entry => println!("changed  {key}"),
            Some(_) => {}
        }
    }
    for key in old.plots.keys().filter(|key| !new.plots.contains_key(*key)) {
        println!("gone     {key}");
    }
    new.save(world)?;
    let blank: Vec<&str> = new
        .plots
        .iter()
        .filter(|(_, e)| e.why.is_empty())
        .map(|(key, _)| key.as_str())
        .collect();
    println!(
        "{}: {} entries",
        world.join(LEDGER_FILE).display(),
        new.plots.len()
    );
    if !blank.is_empty() {
        println!("fill in \"why\" for: {}", blank.join(", "));
    }
    Ok(blank.is_empty())
}

fn compare_dirs(
    vanilla: &Path,
    mctick: &Path,
    ledger: &Ledger,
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
    let mut good = true;
    let refused = |id: &String| {
        let entry = ledger.plots.get(id);
        entry.is_some_and(|e| e.refused.is_some() && !e.why.is_empty())
    };
    for id in missing.iter().filter(|id| !refused(id)) {
        good = false;
        println!("NEW: {id} has no recording");
    }
    for diff in &diffs {
        let found = Findings {
            cells: diff.spans.clone(),
            ..Findings::default()
        };
        // The book's checks are `run`'s business; only cells are compared here.
        let new = ledger.judge(&diff.plot, &found).new;
        if !new.is_empty() {
            good = false;
            println!("NEW in {}:", diff.plot);
            print_findings(&new);
        }
    }
    if good {
        println!("every difference is known");
    }
    if let Some(path) = json {
        let text = serde_json::to_string_pretty(&diffs).map_err(|e| e.to_string())?;
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(good)
}

fn drift(captures: &Path, world: &Path) -> Result<bool, String> {
    let truth = Truth::load(world)?.ok_or("no vanilla.json.gz to compare with")?;
    let mut diffs = Vec::new();
    for (id, recorded) in &truth.plots {
        let now = Capture::read(&captures.join(format!("{id}.json")))?;
        diffs.push(compare(&recorded.capture, &now));
    }
    let total = diffs.len();
    diffs.retain(|diff| diff.first.is_some());
    if diffs.is_empty() {
        println!(
            "all {total} plots behave as they did in {}",
            truth.mc_version
        );
        return Ok(true);
    }
    println!("{} of {total} plots behave differently:\n", diffs.len());
    print!("{}", render(&diffs));
    Ok(false)
}

fn dashboard(world: &Path, out: &Path) -> Result<bool, String> {
    if !built_in(Engine::Compiled) || !built_in(Engine::Jit) {
        return Err("the dashboard shows every engine; build with `--features jit`".to_string());
    }
    let scan = scan(world)?;
    let truth = Truth::load(world)?.ok_or("no vanilla.json.gz to compare with")?;
    let ledger = Ledger::load(world)?;
    let page = quietly(|| Dashboard::build(&scan, &truth, &ledger))?;
    page.write(out)?;
    println!(
        "{} and {}: {} plots",
        out.join("PARITY.md").display(),
        out.join("parity.html").display(),
        page.rows.len()
    );
    let new = page
        .rows
        .iter()
        .filter(|row| row.cells.iter().any(|cell| cell.status == Status::New));
    let new: Vec<&str> = new.map(|row| row.id.as_str()).collect();
    if !new.is_empty() {
        println!("new differences in: {}", new.join(", "));
    }
    Ok(report_broken(&scan) && new.is_empty())
}

fn verify_books(captures: &Path, world: &Path) -> Result<bool, String> {
    let scan = scan(world)?;
    let (mut held, mut wrong, mut missing) = (0, 0, Vec::new());
    for plot in &scan.plots {
        let id = &plot.spec.id;
        let path = captures.join(format!("{id}.json"));
        if !path.exists() {
            // Plots vanilla cannot be asked about are not missing.
            if export::drivable(plot).is_ok() {
                missing.push(id.as_str());
            }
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
    if !missing.is_empty() {
        println!("no recording of: {}", missing.join(", "));
    }
    println!("{held} books hold, {wrong} do not");
    Ok(report_broken(&scan) && wrong == 0 && missing.is_empty())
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
    let ledger = Ledger::load(original)?;
    let truth = Truth::load(original)?;
    let suite = Suite {
        scan: &after,
        ledger: &ledger,
        // The books are the same; the blocks may have been migrated, so the
        // recording is of the original's plots.
        truth: recordings(&before, truth.as_ref())?,
        version: (&version.0, version.1),
    };
    if !intact {
        return Ok(false);
    }
    suite.run(Engine::Interpreted, None)
}
