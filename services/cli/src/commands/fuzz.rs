//! `nucleation fuzz` and `nucleation replay` — composable reliability, seed,
//! locationality, and spam-click fuzzing powered by `mc-lab`.

use std::path::{Path, PathBuf};

use mc_lab::{
    cartesian_product, origin_sweep, seed_sweep, spam_click_sweep, Action, CheckSet,
    ItemConservation, LabRunner, MustSettle, NoEscapedItems, NoLingeringItems, NoRefusal,
    Perturbation, ReturnToBaseline, Scenario, StopPolicy, TimedAction,
};
use mc_test::mc_tick::{Bounds, Pos, Simulation};
use nucleation::tick::{from_schematic, TickSettleMode};
use nucleation::UniversalSchematic;

use super::scene::{load, position, value};

const FUZZ_HELP: &str = "nucleation fuzz FILE [options]
  Fuzz RNG seeds, world origins (locationality), and mid-stroke spam clicks
  across CPU cores using mc-lab. Exports reproducible failure Scenario JSONs.

  --seeds N           number of RNG seeds to sweep (default 100; 0 to disable)
  --seed-start S      first RNG seed (default 0)
  --origins WxHxL     sweep a WxHxL grid of world origins (e.g. 4x1x4) for locationality
  --spam-clicks LIST  comma-separated mid-stroke delays in ticks (e.g. 1,2,4,6,10)
  --preset NAME       door (default: settle + return_to_baseline) or storage (items + no_escape)
  --checks LIST       explicit comma-separated checks:
                      no_refusal,must_settle,item_conservation,no_escaped_items,
                      no_lingering_items,return_to_baseline
  --input X,Y,Z       control block (lever/button/note_block); auto-detected if omitted
  --no-input          run without clicking any input (e.g. self-triggering / clocks)
  --uses N            number of input clicks per run (default: 2 for door, 1 for storage)
  --dwell T           ticks between clicks when --uses > 1 (default 40)
  --warmup N          warmup ticks before baseline capture (default 10)
  --ticks N           settle ticks after final input (default 160)
  --origin X,Y,Z      base world origin (defaults to schematic saved origin / min corner)
  --threads N         worker thread count (defaults to all CPU cores)
  --stop-first        stop as soon as the first failure is found
  --save-failure PATH save the first failing Scenario JSON for `nucleation replay`
  --json              emit full LabReport as JSON";

const REPLAY_HELP: &str = "nucleation replay SCENARIO.json [options]
  Deterministically replay a saved Scenario JSON (e.g. from `nucleation fuzz --save-failure`).

  --schematic FILE    override the schematic path stored inside the scenario JSON
  --preset NAME       door or storage (default: storage)
  --checks LIST       explicit comma-separated checks
  --json              emit replay result as JSON";

pub(crate) fn fuzz_main(args: impl Iterator<Item = String>) {
    match run_fuzz(args) {
        Ok(0) => {}
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    }
}

pub(crate) fn replay_main(args: impl Iterator<Item = String>) {
    match run_replay(args) {
        Ok(0) => {}
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    }
}

fn parse_grid(raw: &str) -> Result<[i32; 3], String> {
    let parts: Vec<&str> = raw.split(['x', 'X', ',']).collect();
    if parts.len() != 3 {
        return Err(format!("expected WxHxL grid (e.g. 4x1x4), got `{raw}`"));
    }
    let parse = |s: &str| {
        s.trim()
            .parse::<i32>()
            .map_err(|_| format!("invalid grid dimension `{s}`"))
            .and_then(|v| {
                if v > 0 {
                    Ok(v)
                } else {
                    Err("grid dimensions must be >= 1".into())
                }
            })
    };
    Ok([parse(parts[0])?, parse(parts[1])?, parse(parts[2])?])
}

/// The most runs or scenarios one command takes on: they are all listed before the first starts.
pub(super) const MAX_RUNS: usize = 10_000_000;

pub(super) fn check_uses(uses: usize) -> Result<(), String> {
    const MAX_USES: usize = 100_000;
    if uses > MAX_USES {
        return Err(format!("--uses is at most {MAX_USES}"));
    }
    Ok(())
}

/// The simulation is indexed from the schematic's minimum corner.
pub(super) fn to_local(pos: [i32; 3], min: [i32; 3]) -> Result<[i32; 3], String> {
    let axis = |i: usize| pos[i].checked_sub(min[i]).ok_or("--input is out of range");
    Ok([axis(0)?, axis(1)?, axis(2)?])
}

fn parse_u64_list(raw: &str) -> Result<Vec<u64>, String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let v = trimmed
            .parse::<u64>()
            .map_err(|_| format!("invalid tick delay `{trimmed}`"))?;
        out.push(v);
    }
    if out.is_empty() {
        return Err("--spam-clicks needs at least one tick delay (e.g. 1,2,4,8)".into());
    }
    Ok(out)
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

fn run_fuzz(mut args: impl Iterator<Item = String>) -> Result<i32, String> {
    let mut file: Option<PathBuf> = None;
    let mut seeds: Option<usize> = None;
    let mut seed_start: i64 = 0;
    let mut origins: Option<[i32; 3]> = None;
    let mut spam_clicks: Option<Vec<u64>> = None;
    let mut preset = "door".to_string();
    let mut explicit_checks: Option<String> = None;
    let mut input_override: Option<[i32; 3]> = None;
    let mut no_input = false;
    let mut uses: Option<usize> = None;
    let mut dwell: u64 = 40;
    let mut warmup: u64 = 10;
    let mut settle_ticks: u64 = 160;
    let mut origin_override: Option<[i32; 3]> = None;
    let mut threads: Option<usize> = None;
    let mut stop_first = false;
    let mut save_failure: Option<PathBuf> = None;
    let mut json_out = false;

    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!("{FUZZ_HELP}");
            return Ok(0);
        }
        match arg.as_str() {
            "--seeds" => {
                seeds = Some(
                    value(&mut args, &arg)?
                        .parse()
                        .map_err(|_| "--seeds needs a non-negative integer")?,
                );
            }
            "--seed-start" => {
                seed_start = value(&mut args, &arg)?
                    .parse()
                    .map_err(|_| "--seed-start needs an integer")?;
            }
            "--origins" => origins = Some(parse_grid(&value(&mut args, &arg)?)?),
            "--spam-clicks" => spam_clicks = Some(parse_u64_list(&value(&mut args, &arg)?)?),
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
                threads = Some(
                    value(&mut args, &arg)?
                        .parse()
                        .map_err(|_| "--threads needs a positive integer")?,
                );
            }
            "--stop-first" => stop_first = true,
            "--save-failure" => save_failure = Some(PathBuf::from(value(&mut args, &arg)?)),
            "--json" => json_out = true,
            _ if arg.starts_with('-') => return Err(format!("unknown fuzz option `{arg}`")),
            _ => {
                if file.replace(PathBuf::from(arg)).is_some() {
                    return Err("only one schematic file may be passed to fuzz".into());
                }
            }
        }
    }

    let file = file.ok_or("nucleation fuzz requires a schematic FILE; run `nucleation fuzz --help`")?;
    let source = load(&file)?;
    let bb = source.get_bounding_box();
    let offset: [i32; 3] = bb.min.into();
    let base_origin = origin_override.unwrap_or_else(|| {
        source
            .simulation_origin()
            .map(<[i32; 3]>::from)
            .unwrap_or(offset)
    });

    let checks = build_check_set(&preset, explicit_checks.as_deref())?;

    // Validate schematic loads cleanly once up-front and resolve input block.
    let (probe_sim, _) = make_sim_from_schematic(&source, base_origin)?;
    let input_local = if no_input {
        None
    } else if let Some(raw_pos) = input_override {
        Some(to_local(raw_pos, offset)?)
    } else {
        detect_input(&probe_sim)?
    };
    if input_local.is_none() && !no_input {
        eprintln!("warning: no lever or button found, so nothing drives the build; pass --input X,Y,Z, or --no-input if that is intended");
    }

    let click_count = uses.unwrap_or_else(|| {
        if preset.eq_ignore_ascii_case("storage") || preset.eq_ignore_ascii_case("items") {
            1
        } else {
            2
        }
    });

    check_uses(click_count)?;
    let mut base_actions = Vec::new();
    if let Some(pos) = input_local {
        for i in 0..click_count {
            base_actions.push(TimedAction {
                tick: (i as u64).saturating_mul(dwell),
                action: Action::UseBlock { pos },
            });
        }
    }

    let base_scenario = Scenario {
        schematic: Some(file.to_string_lossy().into_owned()),
        origin: base_origin,
        rng_seed: Some(seed_start),
        warmup_ticks: warmup,
        actions: base_actions,
        settle_ticks,
        stop_on_quiescent: true,
        label: None,
    };

    // Compose requested perturbation axes cleanly!
    let mut axes: Vec<Vec<Perturbation>> = Vec::new();
    let default_seeds = if origins.is_some() || spam_clicks.is_some() {
        0
    } else {
        100
    };
    let seed_count = seeds.unwrap_or(default_seeds);
    let grid = origins.unwrap_or([1; 3]).map(|n| n as u128);
    let clicks = spam_clicks.as_ref().map_or(1, Vec::len);
    let runs = [seed_count.max(1) as u128, clicks.max(1) as u128, grid[0], grid[1], grid[2]]
        .into_iter()
        .fold(1u128, u128::saturating_mul);
    if runs > MAX_RUNS as u128 {
        return Err(format!("that is more than {MAX_RUNS} runs; lower --seeds, --origins or --spam-clicks"));
    }
    if seed_count > 0 {
        axes.push(seed_sweep(seed_start, seed_count));
    }
    if let Some([sx, sy, sz]) = origins {
        axes.push(origin_sweep(base_origin, sx, sy, sz));
    }
    if let Some(ref delays) = spam_clicks {
        let pos = input_local
            .ok_or("--spam-clicks requires a lever/button input (specify --input X,Y,Z)")?;
        let recovery = if preset.eq_ignore_ascii_case("door") {
            Some(dwell)
        } else {
            None
        };
        axes.push(spam_click_sweep(pos, delays, recovery));
    }
    if axes.is_empty() {
        axes.push(seed_sweep(seed_start, 1));
    }

    let mut perturbations = axes.remove(0);
    for axis in axes {
        perturbations = cartesian_product(&perturbations, &axis);
    }

    let mut runner = LabRunner::new();
    if let Some(t) = threads {
        runner = runner.with_threads(t);
    }
    if stop_first {
        runner = runner.with_stop_policy(StopPolicy::StopAfterTotalFailures(1));
    }

    let report = runner.run_sweep(&base_scenario, &perturbations, &checks, |origin| {
        make_sim_from_schematic(&source, origin).expect("validated schematic must build")
    });

    if let (Some(out_path), Some(first_cluster)) = (&save_failure, report.clusters.first()) {
        let json = first_cluster
            .first_scenario
            .to_json_pretty()
            .map_err(|e| format!("serialize failure scenario: {e}"))?;
        std::fs::write(out_path, json)
            .map_err(|e| format!("write {}: {e}", out_path.display()))?;
    }

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        print_human_report(&file, &report, save_failure.as_deref());
    }

    Ok(if report.failed == 0 { 0 } else { 1 })
}

fn print_human_report(file: &Path, report: &mc_lab::LabReport, saved_path: Option<&Path>) {
    let status = if report.failed == 0 { "PASS" } else { "FAIL" };
    println!(
        "[{status}] {} — {}/{} passed ({:.4}% reliability) in {:.1} ms ({:.0} runs/s, {:.0} agg TPS across {} threads)",
        file.display(),
        report.passed,
        report.total_runs,
        report.reliability_pct,
        report.elapsed_ms,
        report.runs_per_sec,
        report.aggregate_tps,
        report.worker_threads,
    );
    if !report.clusters.is_empty() {
        println!("Failure clusters ({} unique):", report.clusters.len());
        for (i, c) in report.clusters.iter().take(10).enumerate() {
            let label = c
                .first_scenario
                .label
                .as_deref()
                .unwrap_or("candidate");
            println!(
                "  {}. [{} ×{}] ({}) {}",
                i + 1,
                c.kind,
                c.count,
                label,
                c.message
            );
        }
        if let Some(path) = saved_path {
            println!("Saved first failing scenario -> {}", path.display());
            println!("Replay with: nucleation replay {}", path.display());
        }
    }
}

fn run_replay(mut args: impl Iterator<Item = String>) -> Result<i32, String> {
    let mut scenario_path: Option<PathBuf> = None;
    let mut schematic_override: Option<PathBuf> = None;
    let mut preset = "storage".to_string();
    let mut explicit_checks: Option<String> = None;
    let mut json_out = false;

    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!("{REPLAY_HELP}");
            return Ok(0);
        }
        match arg.as_str() {
            "--schematic" => schematic_override = Some(PathBuf::from(value(&mut args, &arg)?)),
            "--preset" => preset = value(&mut args, &arg)?,
            "--checks" => explicit_checks = Some(value(&mut args, &arg)?),
            "--json" => json_out = true,
            _ if arg.starts_with('-') => return Err(format!("unknown replay option `{arg}`")),
            _ => {
                if scenario_path.replace(PathBuf::from(arg)).is_some() {
                    return Err("only one scenario JSON file may be passed to replay".into());
                }
            }
        }
    }

    let scenario_path = scenario_path
        .ok_or("nucleation replay requires SCENARIO.json; run `nucleation replay --help`")?;
    let raw = std::fs::read_to_string(&scenario_path)
        .map_err(|e| format!("read {}: {e}", scenario_path.display()))?;
    let scenario = Scenario::from_json(&raw)
        .map_err(|e| format!("parse {}: {e}", scenario_path.display()))?;

    let schem_path = schematic_override
        .or_else(|| scenario.schematic.as_ref().map(PathBuf::from))
        .ok_or("scenario JSON has no `schematic` field; pass --schematic FILE")?;
    let source = load(&schem_path)?;
    let checks = build_check_set(&preset, explicit_checks.as_deref())?;

    let result = LabRunner::replay(&scenario, &checks, |origin| {
        make_sim_from_schematic(&source, origin).expect("schematic must build")
    });

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "passed": result.failure.is_none(),
                "ticks_run": result.summary.ticks_run,
                "stop_reason": format!("{:?}", result.summary.stop_reason),
                "total_items": result.summary.total_items,
                "lingering_items": result.summary.lingering_items,
                "elapsed_ms": result.elapsed.as_secs_f64() * 1000.0,
                "failure": result.failure.as_ref().map(|f| serde_json::json!({
                    "kind": f.kind,
                    "signature": f.signature,
                    "message": f.message,
                })),
                "scenario": result.scenario,
            }))
            .map_err(|e| e.to_string())?
        );
    } else {
        let status = if result.failure.is_none() { "PASS" } else { "FAIL" };
        println!(
            "[{status}] Replay {} (seed={:?}, origin={:?}) — {} ticks in {:.2} ms (items={}, lingering={})",
            schem_path.display(),
            scenario.rng_seed,
            scenario.origin,
            result.summary.ticks_run,
            result.elapsed.as_secs_f64() * 1000.0,
            result.summary.total_items,
            result.summary.lingering_items,
        );
        if let Some(ref f) = result.failure {
            println!("  [{}] {}", f.kind, f.message);
        }
    }

    Ok(if result.failure.is_none() { 0 } else { 1 })
}
