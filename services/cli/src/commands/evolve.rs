//! `nucleation evolve` — parallel evolutionary/genetic redstone timing & mode
//! optimizer powered by `mc-lab` + `mc_tick::batch::PopulationRunner`.

use std::path::PathBuf;

use mc_lab::{
    Action, CheckSet, EvolutionConfig, EvolutionEngine, EvolutionReport, ItemConservation,
    MustSettle, NoEscapedItems, NoLingeringItems, NoRefusal, ReturnToBaseline, Scenario,
    TimedAction,
};
use mc_test::mc_tick::{Bounds, Pos, Simulation};
use nucleation::tick::{from_schematic, TickSettleMode};
use nucleation::UniversalSchematic;

use super::geometry::{BrushOptions, Operation};
use super::scene::{load, position, value};

const EVOLVE_HELP: &str = "nucleation evolve FILE [options]
  Evolutionary / genetic circuit timing optimizer across CPU cores using
  mc-lab + PopulationRunner. Automatically discovers tunable repeaters
  (and optionally comparators), verifies every candidate against invariants,
  minimizes settle latency, and writes the winning schematic.

  -o, --out FILE      write the optimized schematic (e.g. -o tuned.litematic)
  --to FORMAT         explicit output format when writing to stdout (`-`)
  --generations N     number of evolutionary generations (default 20)
  --population N      candidates per generation (default 48)
  --elitism N         top elites preserved per generation (default 4)
  --seed S            PRNG seed for reproducible evolution (default 0x4E55434C45415445)
  --comparators       also tune comparator compare/subtract modes
  --fast-wire         enable opt-in fast wire-network collapsing during search
  --seeds N           RNG seeds each candidate must pass (default 1)
  --preset NAME       door (default: settle + return_to_baseline) or storage
  --checks LIST       explicit comma-separated checks:
                      no_refusal,must_settle,item_conservation,no_escaped_items,
                      no_lingering_items,return_to_baseline
  --input X,Y,Z       control block (lever/button/note_block); auto-detected if omitted
  --no-input          run without clicking any input
  --uses N            number of input clicks per run (default 2 for door, 1 for storage)
  --dwell T           ticks between clicks when --uses > 1 (default 40)
  --warmup N          warmup ticks before baseline capture (default 10)
  --ticks N           settle ticks after final input (default 160)
  --origin X,Y,Z      base world origin (defaults to schematic saved origin / min corner)
  --threads N         worker thread count (defaults to all CPU cores)
  --json              emit full EvolutionReport as JSON";

pub(crate) fn evolve_main(args: impl Iterator<Item = String>) {
    match run_evolve(args) {
        Ok(0) => {}
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    }
}

fn build_check_set(preset: &str, explicit: Option<&str>) -> Result<CheckSet, String> {
    if let Some(list) = explicit {
        let mut set = CheckSet::new();
        for item in list.split(',') {
            match item.trim().to_ascii_lowercase().as_str() {
                "" => {}
                "no_refusal" => set.push(NoRefusal),
                "must_settle" => set.push(MustSettle),
                "item_conservation" => set.push(ItemConservation),
                "no_escaped_items" => set.push(NoEscapedItems::default()),
                "no_lingering_items" => set.push(NoLingeringItems { max_allowed: 0 }),
                "return_to_baseline" => set.push(ReturnToBaseline),
                other => {
                    return Err(format!(
                        "unknown check `{other}`; valid: no_refusal, must_settle, item_conservation, no_escaped_items, no_lingering_items, return_to_baseline"
                    ))
                }
            }
        }
        if set.is_empty() {
            return Err("--checks list cannot be empty".into());
        }
        return Ok(set);
    }
    match preset.to_ascii_lowercase().as_str() {
        "door" => Ok(CheckSet::door_cycle()),
        "storage" | "items" => Ok(CheckSet::storage_tech()),
        other => Err(format!("unknown preset `{other}`; valid: door, storage")),
    }
}

fn is_control_block(desc: &str) -> bool {
    let name = desc.split('[').next().unwrap_or(desc);
    matches!(name, "minecraft:lever" | "minecraft:note_block")
        || nucleation::blockpedia::get_block(name).is_some_and(|b| b.has_tag("buttons"))
}

fn detect_input(sim: &Simulation) -> Result<Option<[i32; 3]>, String> {
    let mut levers = Vec::new();
    let mut controls = Vec::new();
    for (pos, sid) in sim.world().iter_non_air() {
        let desc = sim.registry().descriptor(sid).unwrap_or("");
        if is_control_block(desc) {
            let p = [pos.x, pos.y, pos.z];
            if desc.starts_with("minecraft:lever") {
                levers.push(p);
            }
            controls.push(p);
        }
    }
    if controls.len() == 1 {
        Ok(Some(controls[0]))
    } else if levers.len() == 1 {
        Ok(Some(levers[0]))
    } else if controls.is_empty() {
        Ok(None)
    } else {
        Err(format!(
            "found {} controls ({} levers); specify --input X,Y,Z or --no-input",
            controls.len(),
            levers.len()
        ))
    }
}

fn structure_bounds(source: &UniversalSchematic) -> Bounds {
    let bb = source.get_bounding_box();
    let sx = (bb.max.0 - bb.min.0).max(0);
    let sy = (bb.max.1 - bb.min.1).max(0);
    let sz = (bb.max.2 - bb.min.2).max(0);
    Bounds::new(Pos::new(0, 0, 0), Pos::new(sx, sy, sz))
}

fn make_sim_from_schematic(
    source: &UniversalSchematic,
    origin: [i32; 3],
) -> Result<(Simulation, Bounds), String> {
    let bounds = structure_bounds(source);
    let mut sim = from_schematic(
        source,
        TickSettleMode::InWorld,
        Pos::new(origin[0], origin[1], origin[2]),
        &[],
    )
    .map_err(|e| e.to_string())?;
    sim.discard_recording();
    Ok((sim, bounds))
}

fn run_evolve(mut args: impl Iterator<Item = String>) -> Result<i32, String> {
    let mut file: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut format: Option<String> = None;
    let mut cfg = EvolutionConfig::default();
    let mut preset = "door".to_string();
    let mut explicit_checks: Option<String> = None;
    let mut num_seeds: usize = 1;
    let mut input_override: Option<[i32; 3]> = None;
    let mut no_input = false;
    let mut uses: Option<usize> = None;
    let mut dwell: u64 = 40;
    let mut warmup: u64 = 10;
    let mut settle_ticks: u64 = 160;
    let mut origin_override: Option<[i32; 3]> = None;
    let mut json_out = false;

    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!("{EVOLVE_HELP}");
            return Ok(0);
        }
        match arg.as_str() {
            "-o" | "--out" => output = Some(PathBuf::from(value(&mut args, &arg)?)),
            "--to" => format = Some(value(&mut args, &arg)?),
            "--generations" => {
                cfg.generations = value(&mut args, &arg)?
                    .parse()
                    .map_err(|_| "--generations needs a non-negative integer")?;
            }
            "--population" => {
                cfg.population = value(&mut args, &arg)?
                    .parse()
                    .map_err(|_| "--population needs a positive integer")?;
            }
            "--elitism" => {
                cfg.elitism = value(&mut args, &arg)?
                    .parse()
                    .map_err(|_| "--elitism needs a positive integer")?;
            }
            "--seed" => {
                cfg.seed = value(&mut args, &arg)?
                    .parse()
                    .map_err(|_| "--seed needs an unsigned 64-bit integer")?;
            }
            "--comparators" => cfg.include_comparators = true,
            "--fast-wire" => cfg.fast_wire = true,
            "--seeds" => {
                num_seeds = value(&mut args, &arg)?
                    .parse::<usize>()
                    .map_err(|_| "--seeds needs a positive integer")?
                    .max(1);
            }
            "--preset" => preset = value(&mut args, &arg)?,
            "--checks" => explicit_checks = Some(value(&mut args, &arg)?),
            "--input" => input_override = Some(position(&value(&mut args, &arg)?)?),
            "--no-input" => no_input = true,
            "--uses" => {
                uses = Some(
                    value(&mut args, &arg)?
                        .parse()
                        .map_err(|_| "--uses needs an integer")?,
                );
            }
            "--dwell" => {
                dwell = value(&mut args, &arg)?
                    .parse()
                    .map_err(|_| "--dwell needs an integer")?;
            }
            "--warmup" => {
                warmup = value(&mut args, &arg)?
                    .parse()
                    .map_err(|_| "--warmup needs an integer")?;
            }
            "--ticks" => {
                settle_ticks = value(&mut args, &arg)?
                    .parse()
                    .map_err(|_| "--ticks needs an integer")?;
            }
            "--origin" => origin_override = Some(position(&value(&mut args, &arg)?)?),
            "--threads" => {
                cfg.threads = value(&mut args, &arg)?
                    .parse()
                    .map_err(|_| "--threads needs a non-negative integer")?;
            }
            "--json" => json_out = true,
            _ if arg.starts_with('-') => return Err(format!("unknown evolve option `{arg}`")),
            _ => {
                if file.replace(PathBuf::from(arg)).is_some() {
                    return Err("only one schematic file may be passed to evolve".into());
                }
            }
        }
    }

    let file = file.ok_or("nucleation evolve requires FILE; run `nucleation evolve --help`")?;
    let source = load(&file)?;
    let bb = source.get_bounding_box();
    let base_origin = origin_override.unwrap_or([bb.min.0, bb.min.1, bb.min.2]);
    let checks = build_check_set(&preset, explicit_checks.as_deref())?;

    let (probe_sim, _) = make_sim_from_schematic(&source, base_origin)?;
    let input_pos = if no_input {
        None
    } else if let Some(p) = input_override {
        Some(super::fuzz::to_local(p, bb.min.into())?)
    } else {
        detect_input(&probe_sim)?
    };
    if input_pos.is_none() && !no_input {
        eprintln!("warning: no lever or button found, so nothing drives the build; pass --input X,Y,Z, or --no-input if that is intended");
    }
    let num_uses = uses.unwrap_or_else(|| {
        if preset.eq_ignore_ascii_case("door") {
            2
        } else {
            1
        }
    });

    super::fuzz::check_uses(num_uses)?;
    if num_seeds > super::fuzz::MAX_RUNS || cfg.population > super::fuzz::MAX_RUNS {
        return Err(format!(
            "--seeds and --population are at most {}",
            super::fuzz::MAX_RUNS
        ));
    }

    let mut actions = Vec::new();
    if let Some(p) = input_pos {
        for i in 0..num_uses {
            actions.push(TimedAction {
                tick: (i as u64).saturating_mul(dwell),
                action: Action::UseBlock { pos: p },
            });
        }
    }

    let scenarios: Vec<Scenario> = (0..num_seeds)
        .map(|s| Scenario {
            schematic: Some(file.display().to_string()),
            origin: base_origin,
            rng_seed: Some(s as i64),
            warmup_ticks: warmup,
            actions: actions.clone(),
            settle_ticks,
            stop_on_quiescent: true,
            label: Some(format!("seed={s}")),
        })
        .collect();

    let engine = EvolutionEngine::new(cfg);
    let report = engine.evolve(&scenarios, &checks, |origin| {
        make_sim_from_schematic(&source, origin).expect("schematic must build")
    });

    if let Some(ref out_path) = output {
        let mut patched = source.clone();
        let brush = BrushOptions::default();
        for ch in &report.changes {
            let schem_pos = [
                bb.min.0 + ch.pos[0],
                bb.min.1 + ch.pos[1],
                bb.min.2 + ch.pos[2],
            ];
            Operation::Set(schem_pos, ch.to.clone()).apply(&mut patched, &brush)?;
        }
        if super::io::is_stdio(out_path) && format.is_none() {
            return Err("stdout needs --to FORMAT".into());
        }
        let manager = nucleation::formats::manager::get_manager();
        let manager = manager.lock().map_err(|e| e.to_string())?;
        let encoded = match format {
            Some(ref fmt) => manager.write(fmt, &patched, None),
            None => manager.write_auto(&out_path.display().to_string(), &patched, None),
        }
        .map_err(|e| format!("writing evolved schematic: {e:?}"))?;
        super::io::write_output(out_path, &encoded)?;
    }

    let text = if json_out {
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    } else {
        report_text(&file, &report, output.as_deref())
    };
    let piping_out = output.as_deref().is_some_and(super::io::is_stdio);
    super::io::status(&text, piping_out);

    Ok(if report.best.all_passed() { 0 } else { 1 })
}

fn report_text(
    file: &std::path::Path,
    r: &EvolutionReport,
    out: Option<&std::path::Path>,
) -> String {
    let mut lines = Vec::new();
    let base_tag = if r.baseline.all_passed() {
        "PASS"
    } else {
        "FAIL"
    };
    let best_tag = if r.best.all_passed() { "PASS" } else { "FAIL" };
    lines.push(format!(
        "Evolved {} ({} tunable genes, {} gens, {} unique evals in {:.1} ms — {:.0} evals/s, {:.0} agg TPS)",
        file.display(),
        r.gene_count,
        r.generations_run,
        r.total_evaluations,
        r.elapsed_ms,
        r.evals_per_sec,
        r.aggregate_tps,
    ));
    lines.push(format!(
        "  Baseline: [{base_tag}] {}/{} scenarios | {} ticks | delay_sum={}",
        r.baseline.passed_scenarios,
        r.baseline.total_scenarios,
        r.baseline.total_settle_ticks,
        r.baseline.delay_sum,
    ));
    lines.push(format!(
        "  Best:     [{best_tag}] {}/{} scenarios | {} ticks | delay_sum={} | {} edits",
        r.best.passed_scenarios,
        r.best.total_scenarios,
        r.best.total_settle_ticks,
        r.best.delay_sum,
        r.changes.len(),
    ));
    if !r.changes.is_empty() {
        lines.push("  Applied edits:".to_string());
        for ch in r.changes.iter().take(16) {
            lines.push(format!(
                "    ({},{},{}) {} -> {}",
                ch.pos[0], ch.pos[1], ch.pos[2], ch.from, ch.to
            ));
        }
        if r.changes.len() > 16 {
            lines.push(format!("    ... and {} more", r.changes.len() - 16));
        }
    }
    if let Some(p) = out {
        lines.push(format!(
            "  Wrote tuned schematic -> {}",
            super::io::display_out(p)
        ));
    }
    lines.join("\n")
}
