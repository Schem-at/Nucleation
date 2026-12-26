//! What a corpus entry is, and how it becomes an annotated `.schem`.

use crate::grid::Pos;
use nucleation::simulation::typed_executor::{run_suite, InsignCircuit, StepReport, SuiteReport};
use nucleation::tick::{from_schematic, TickSettleMode};
use nucleation::{insign, UniversalSchematic};
use serde_json::{json, Value as Json};
use std::fmt::Write;

/// A typed port on the machine, bit 0 first.
pub struct Port {
    pub name: &'static str,
    pub input: bool,
    pub ty: &'static str,
    pub cells: Vec<Pos>,
    /// Further keys, such as `("bus.encoding", "hex_analog")`.
    pub keys: Vec<(&'static str, &'static str)>,
}

pub fn input(name: &'static str, ty: &'static str, cells: Vec<Pos>) -> Port {
    Port {
        name,
        input: true,
        ty,
        cells,
        keys: Vec::new(),
    }
}

pub fn output(name: &'static str, ty: &'static str, cells: Vec<Pos>) -> Port {
    Port {
        input: false,
        ..input(name, ty, cells)
    }
}

impl Port {
    pub fn key(mut self, key: &'static str, value: &'static str) -> Self {
        self.keys.push((key, value));
        self
    }
}

/// `n` cells starting at `first`, `step` apart.
pub fn cells(first: Pos, step: Pos, n: i32) -> Vec<Pos> {
    (0..n)
        .map(|i| {
            (
                first.0 + step.0 * i,
                first.1 + step.1 * i,
                first.2 + step.2 * i,
            )
        })
        .collect()
}

/// Where the settle window of a table comes from.
#[derive(Clone, Copy, PartialEq)]
pub enum Settle {
    /// Measured on mc-tick while generating, then pinned in the file.
    Measured,
    /// Known from component delays; the build must agree.
    Derived(u32, u32),
}

pub enum Body {
    /// Input columns, output columns, one row per call.
    Table {
        ins: Vec<&'static str>,
        outs: Vec<&'static str>,
        rows: Vec<Vec<Json>>,
        settle: Settle,
    },
    /// One row per cycle of the input `clk`, `null` where nothing is claimed.
    /// The length of both phases is measured: as long as the slowest cycle
    /// needs before nothing is scheduled.
    Clocked {
        /// Hold `rst` for one cycle first.
        reset: bool,
        ins: Vec<&'static str>,
        outs: Vec<&'static str>,
        rows: Vec<Vec<Json>>,
    },
    Steps(Vec<Json>),
}

pub struct Test {
    pub name: &'static str,
    pub body: Body,
}

pub fn steps(name: &'static str, steps: Vec<Json>) -> Test {
    Test {
        name,
        body: Body::Steps(steps),
    }
}

pub fn table(
    name: &'static str,
    ins: &[&'static str],
    outs: &[&'static str],
    settle: Settle,
    rows: Vec<Vec<u64>>,
) -> Test {
    Test {
        name,
        body: Body::Table {
            ins: ins.to_vec(),
            outs: outs.to_vec(),
            rows: rows
                .into_iter()
                .map(|r| r.into_iter().map(Json::from).collect())
                .collect(),
            settle,
        },
    }
}

/// A sequence of clock cycles after a reset cycle.
pub fn clocked(
    name: &'static str,
    ins: &[&'static str],
    outs: &[&'static str],
    rows: Vec<Vec<Json>>,
) -> Test {
    Test {
        name,
        body: Body::Clocked {
            reset: true,
            ins: ins.to_vec(),
            outs: outs.to_vec(),
            rows,
        },
    }
}

/// Table cells from integers.
pub fn row(values: &[u64]) -> Vec<Json> {
    values.iter().copied().map(Json::from).collect()
}

pub struct Bench {
    pub workload: &'static str,
    pub horizon: u64,
    pub stimulus: Option<&'static str>,
    pub drive: Option<Json>,
}

/// Load that replays a test.
pub fn replay(workload: &'static str, horizon: u64, stimulus: &'static str) -> Bench {
    Bench {
        workload,
        horizon,
        stimulus: Some(stimulus),
        drive: None,
    }
}

pub struct Circuit {
    pub category: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    /// Who designed it, or where in this repository it comes from.
    pub source: &'static str,
    pub machine: UniversalSchematic,
    /// Settle freshly placed blocks and save the result. Off for builds that
    /// already carry their saved state.
    pub bake: bool,
    pub ports: Vec<Port>,
    pub tests: Vec<Test>,
    pub bench: Bench,
}

/// Minecraft 1.21.4, whose item format the Insign books use.
const DATA_VERSION: i32 = 4189;
/// Longest line that a book page shows without wrapping.
const LINE: usize = 19;
const CHEST_BOOK_PAGES: usize = 100;

fn ports_book(circuit: &Circuit, chest: Pos) -> String {
    let mut text = format!(
        "; ports\n#$global:cell.name=\"{}\"\n#$global:cell.version=\"1.0.0\"\n",
        circuit.name
    );
    for port in &circuit.ports {
        let n = port.name;
        // Repeating a region adds a box to it; boxes keep their order.
        for c in &port.cells {
            let r = format!("[{},{},{}]", c.0 - chest.0, c.1 - chest.1, c.2 - chest.2);
            let _ = writeln!(text, "@io.{n}=rc({r},{r})");
        }
        let side = if port.input { "input" } else { "output" };
        let _ = writeln!(text, "#io.{n}:type=\"{side}\"");
        let _ = writeln!(text, "#io.{n}:data_type=\"{}\"", port.ty);
        // Bit 0 is the first box.
        let _ = writeln!(text, "#io.{n}:sort=\"preserve\"");
        for (key, value) in &port.keys {
            let _ = writeln!(text, "#io.{n}:{key}=\"{value}\"");
        }
    }
    text
}

fn settle_window<'a>(steps: impl Iterator<Item = &'a StepReport> + Clone) -> [u32; 2] {
    let ticks = steps.map(|s| s.settle_ticks);
    [ticks.clone().min().unwrap_or(0), ticks.max().unwrap_or(0)]
}

/// The columns and rows of a table, broken into lines a book page can show.
fn table_text(
    text: &mut String,
    settle: Option<[u32; 2]>,
    ins: &[&str],
    outs: &[&str],
    rows: &[Vec<Json>],
) {
    if let Some(window) = settle {
        let _ = writeln!(text, "\"settle\":{},", json!(window));
    }
    let _ = writeln!(text, "\"in\":{},\n\"out\":{},", json!(ins), json!(outs));
    text.push_str("\"rows\":[\n");
    let mut line = String::new();
    for (i, row) in rows.iter().enumerate() {
        let mut cell = json!(row).to_string();
        cell.push_str(if i + 1 == rows.len() { "]}" } else { "," });
        if !line.is_empty() && line.len() + cell.len() > LINE {
            let _ = writeln!(text, "{line}");
            line.clear();
        }
        line.push_str(&cell);
    }
    let _ = writeln!(text, "{line}");
}

fn test_text(test: &Test, measured: Option<&SuiteReport>) -> String {
    let steps = measured.map(|report| {
        let found = report.tests.iter().find(|t| t.name == test.name);
        found.expect("measured every test").steps.as_slice()
    });
    let mut text = format!("#$global:test.{}=", test.name);
    match &test.body {
        Body::Steps(steps) => {
            let lines: Vec<String> = steps.iter().map(Json::to_string).collect();
            let _ = writeln!(text, "[\n{}]", lines.join(",\n"));
        }
        Body::Table {
            ins,
            outs,
            rows,
            settle,
        } => {
            let window = match settle {
                Settle::Derived(lo, hi) => Some([*lo, *hi]),
                Settle::Measured => steps.map(|s| settle_window(s.iter())),
            };
            text.push_str("{\n");
            table_text(&mut text, window, ins, outs, rows);
        }
        Body::Clocked {
            reset,
            ins,
            outs,
            rows,
        } => {
            text.push_str("{\n\"clock\":\"clk\",\n");
            if *reset {
                text.push_str("\"reset\":\"rst\",\n");
            }
            // Low and high phases alternate, the reset cycle included.
            let window = steps.map(|steps| {
                let longest = |phase| {
                    let phases = steps.iter().skip(phase).step_by(2);
                    phases.map(|s| s.ticks).max().unwrap_or(0)
                };
                let _ = writeln!(text, "\"low\":{},\n\"high\":{},", longest(0), longest(1));
                let first = if *reset { 3 } else { 1 };
                settle_window(steps.iter().skip(first).step_by(2))
            });
            table_text(&mut text, window, ins, outs, rows);
        }
    }
    text
}

fn bench_book(circuit: &Circuit, measured: Option<&SuiteReport>) -> String {
    let bench = &circuit.bench;
    let mut text = format!(
        "; benchmark\n#$global:bench.workload=\"{}\"\n#$global:bench.horizon={}\n",
        bench.workload, bench.horizon
    );
    if let Some(name) = bench.stimulus {
        let _ = writeln!(text, "#$global:bench.stimulus=\"{name}\"");
        let test = measured.and_then(|m| m.tests.iter().find(|t| t.name == name));
        if let Some(test) = test {
            let _ = writeln!(text, "#$global:bench.settle={}", test.worst_settle());
        }
    }
    if let Some(drive) = &bench.drive {
        let _ = writeln!(text, "#$global:bench.drive={drive}");
    }
    let _ = writeln!(text, "#$global:doc.about={}", json!(circuit.about));
    let _ = writeln!(text, "#$global:doc.source={}", json!(circuit.source));
    text
}

/// The machine with a chest of Insign books beside its lowest corner.
fn annotate(
    circuit: &Circuit,
    measured: Option<&SuiteReport>,
) -> Result<UniversalSchematic, String> {
    let mut schem = circuit.machine.clone();
    schem.metadata.mc_version = Some(DATA_VERSION);
    let chest = (-2, 0, 0);
    let ports = ports_book(circuit, chest);
    let bench = bench_book(circuit, measured);
    let tests: Vec<String> = circuit
        .tests
        .iter()
        .map(|t| test_text(t, measured))
        .collect();
    let mut books = vec![("Ports", ports.as_str()), ("Benchmark", bench.as_str())];
    books.extend(
        circuit
            .tests
            .iter()
            .zip(&tests)
            .map(|(t, text)| (t.name, text.as_str())),
    );
    for (title, text) in &books {
        let pages = insign::paginate(text).len();
        if pages > CHEST_BOOK_PAGES {
            return Err(format!("book '{title}' needs {pages} pages"));
        }
    }
    insign::place_insign_chest(&mut schem, [chest.0, chest.1, chest.2], "south", &books)?;
    Ok(schem)
}

/// Settle freshly placed blocks and write the resulting states back, so the
/// saved build is at rest.
fn bake(schem: &mut UniversalSchematic) -> Result<(), String> {
    let mut sim = from_schematic(
        schem,
        TickSettleMode::Placement,
        mc_tick::Pos::new(0, 0, 0),
        &[],
    )
    .map_err(|e| e.to_string())?;
    sim.run_until_quiescent(4_000);
    if let Some(reason) = sim.refusal() {
        return Err(reason.to_string());
    }
    let (mx, my, mz) = schem.get_bounding_box().min;
    if (mx, my, mz) != (0, 0, 0) {
        return Err(format!("build starts at {mx},{my},{mz}, not the origin"));
    }
    for (pos, id) in sim.world().iter_non_air() {
        let Some(state) = sim.registry().descriptor(id) else {
            continue;
        };
        // Writing a block drops its block entity, so touch only what changed.
        let current = schem.get_block(pos.x, pos.y, pos.z).map(|b| b.to_string());
        if current.as_deref() != Some(state) {
            schem.set_block_from_string(pos.x, pos.y, pos.z, state)?;
        }
    }
    for (pos, &signal) in sim.comparator_outputs() {
        if signal > 0 {
            // A powered comparator needs its strength saved with it.
            let mut entity = nucleation::block_entity::BlockEntity::new(
                "minecraft:comparator".to_string(),
                (pos.x, pos.y, pos.z),
            );
            entity.nbt_mut().insert(
                "OutputSignal".to_string(),
                nucleation::utils::NbtValue::Int(signal.into()),
            );
            let at = nucleation::block_position::BlockPosition {
                x: pos.x,
                y: pos.y,
                z: pos.z,
            };
            schem.set_block_entity(at, entity);
        }
    }
    Ok(())
}

fn verify(bytes: &[u8]) -> Result<SuiteReport, String> {
    let schem = UniversalSchematic::from_schematic(bytes).map_err(|e| e.to_string())?;
    let circuit = InsignCircuit::from_schematic(&schem).map_err(|e| e.to_string())?;
    let report = run_suite(&circuit)?;
    if report.passed() {
        return Ok(report);
    }
    let failures: Vec<String> = report
        .tests
        .iter()
        .flat_map(|t| {
            t.failures()
                .into_iter()
                .take(6)
                .map(|f| format!("{}: {f}", t.name))
        })
        .collect();
    Err(failures.join("\n       "))
}

/// Build, measure, annotate, and prove the bytes that will be written.
pub fn finish(mut circuit: Circuit) -> Result<(Vec<u8>, SuiteReport), String> {
    if circuit.bake {
        bake(&mut circuit.machine)?;
    }
    let save = |schem: UniversalSchematic| schem.to_schematic().map_err(|e| e.to_string());
    let measured = verify(&save(annotate(&circuit, None)?)?)?;
    let bytes = save(annotate(&circuit, Some(&measured))?)?;
    let report = verify(&bytes)?;
    Ok((bytes, report))
}
