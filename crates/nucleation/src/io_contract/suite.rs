//! Embedded unit tests and benchmark profiles, written in Insign.
//!
//! No new syntax: tests are `$global` metadata under `test.*`, the benchmark
//! profile is under `bench.*`, and prose is under `doc.*`. They are usually
//! written in a book, because a sign is too small for test vectors.
//!
//! ```text
//! #$global:test.carry={"in":{"a":9,"b":9},"out":{"sum":2,"cout":1},"settle":[2,20]}
//!
//! #$global:test.vectors={"in":["a","b"],"out":["sum"],"settle":[0,20],
//!  "rows":[[1,2,3],
//!          [5,9,14]]}
//!
//! #$global:test.count=[
//!  {"pulse":{"clk":12},"wait":60,"out":{"q":1}},
//!  {"pulse":{"clk":12},"wait":60,"out":{"q":2}}]
//!
//! ; one row per clock cycle, after one cycle with rst high
//! #$global:test.program={"clock":"clk","reset":"rst","low":90,"high":60,
//!  "in":["en"],"out":["q"],"rows":[[1,1],[1,2],[0,2],[1,null]]}
//!
//! #$global:bench.workload="combinational"
//! #$global:bench.stimulus="vectors"
//! #$global:bench.horizon=20000
//! #$global:bench.settle=20
//! ```
//!
//! **All times are game ticks** (20 per second; one redstone tick is two).
//! Every test starts from the saved state of the build; the steps of one test
//! run in order on the same world.

use super::insign_ext::InsignContractError;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};
use std::collections::BTreeMap;

const GLOBAL: &str = "$global";

/// Budget for a step without `wait` or `within`, in game ticks.
pub const DEFAULT_BUDGET: u32 = 2_000;

/// Port values by name.
pub type PortValues = BTreeMap<String, Json>;

/// An inclusive tick window: `12` (exact) or `[4, 20]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TickWindow {
    Exact(u32),
    Range([u32; 2]),
}

impl TickWindow {
    /// Whether `ticks` lies in the window.
    pub fn contains(&self, ticks: u32) -> bool {
        match *self {
            TickWindow::Exact(t) => ticks == t,
            TickWindow::Range([lo, hi]) => (lo..=hi).contains(&ticks),
        }
    }
}

impl std::fmt::Display for TickWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TickWindow::Exact(t) => write!(f, "{t}"),
            TickWindow::Range([lo, hi]) => write!(f, "{lo}..={hi}"),
        }
    }
}

/// One stimulus and what must follow from it.
///
/// Inputs change together between two ticks. Then the world runs: for exactly
/// `wait` ticks when given, otherwise until nothing is scheduled (failing if
/// that takes more than `within`). Outputs are compared at the end.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestStep {
    /// Name used in failure reports, such as `cycle 3`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Levels to drive. Ports not named keep their level.
    #[serde(rename = "in", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub drive: PortValues,
    /// Boolean ports to hold high for this many ticks, then release. The high
    /// phase counts towards `wait` and `settle`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pulse: BTreeMap<String, u32>,
    /// Run exactly this long, instead of until quiescent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<u32>,
    /// Quiescence budget when `wait` is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<u32>,
    /// Expected outputs. Ports not named are not checked.
    #[serde(rename = "out", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub expect: PortValues,
    /// Ticks from the stimulus to the last change on any output wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settle: Option<TickWindow>,
    /// Rising edges (zero to non-zero) seen on an output.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub edges: BTreeMap<String, u32>,
    /// Exact distance between consecutive rising edges of an output. At least
    /// two edges must occur.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub period: BTreeMap<String, u32>,
    /// Output waveform, one hex digit per tick starting one tick after the
    /// stimulus. Digits are the port's value.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub wave: BTreeMap<String, String>,
}

/// A named sequence of steps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnitTest {
    pub name: String,
    pub steps: Vec<TestStep>,
}

/// What kind of load the circuit puts on an engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Workload {
    /// Stateless: every call settles on its own.
    Combinational,
    /// Stateful, advanced by explicit clock or button pulses.
    Sequential,
    /// Signal strengths rather than bits.
    Analog,
    /// Pistons, observers, hoppers.
    Mechanical,
    /// Runs by itself once enabled; measured in ticks, not calls.
    FreeRunning,
}

impl std::fmt::Display for Workload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Workload::Combinational => "combinational",
            Workload::Sequential => "sequential",
            Workload::Analog => "analog",
            Workload::Mechanical => "mechanical",
            Workload::FreeRunning => "free_running",
        })
    }
}

/// How to benchmark the circuit (`bench.*`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BenchProfile {
    pub workload: Workload,
    /// Game ticks to simulate per sample.
    pub horizon: u64,
    /// Expected worst-case settle time of one call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settle: Option<u32>,
    /// Test whose steps are replayed as the load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stimulus: Option<String>,
    /// Levels that start a free-running circuit.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub drive: PortValues,
}

/// Everything under `test.*`, `bench.*` and `doc.*`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CircuitSuite {
    pub tests: Vec<UnitTest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bench: Option<BenchProfile>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub doc: BTreeMap<String, Json>,
}

impl CircuitSuite {
    /// The test with this name.
    pub fn test(&self, name: &str) -> Option<&UnitTest> {
        self.tests.iter().find(|t| t.name == name)
    }
}

fn invalid(key: &str, reason: impl ToString) -> InsignContractError {
    InsignContractError::InvalidValue {
        region: GLOBAL.to_string(),
        key: key.to_string(),
        reason: reason.to_string(),
    }
}

/// The keys that turn a table into a clocked sequence.
#[derive(Debug, Default, Deserialize)]
struct ClockSpec {
    /// Boolean input that clocks the circuit on its rising edge.
    clock: String,
    /// Boolean input held high for one extra cycle before the first row.
    #[serde(default)]
    reset: Option<String>,
    /// Ticks from new inputs to the rising edge. Without it, each low phase
    /// runs until nothing is scheduled.
    #[serde(default)]
    low: Option<u32>,
    /// Ticks from the rising edge to reading the outputs, likewise.
    #[serde(default)]
    high: Option<u32>,
}

/// Compact table form: column names plus one row of values per step. The other
/// keys of the table apply to every row. A `null` input keeps its level; a
/// `null` output is not checked.
///
/// With `clock`, each row is a full cycle. The inputs change while the clock is
/// low, the clock rises, and the outputs are read at the end of the high phase.
fn expand_table(mut table: Map<String, Json>) -> Result<Vec<TestStep>, String> {
    fn columns(table: &mut Map<String, Json>, key: &str) -> Result<Vec<String>, String> {
        match table.remove(key) {
            None => Ok(Vec::new()),
            Some(names) => serde_json::from_value(names)
                .map_err(|_| format!("a table needs `{key}` to be a list of port names")),
        }
    }
    let rows = table.remove("rows");
    let inputs = columns(&mut table, "in")?;
    let outputs = columns(&mut table, "out")?;
    let clock = if table.contains_key("clock") {
        let spec = ["clock", "reset", "low", "high"]
            .into_iter()
            .filter_map(|key| Some((key.to_string(), table.remove(key)?)))
            .collect();
        let spec: ClockSpec =
            serde_json::from_value(Json::Object(spec)).map_err(|e| e.to_string())?;
        if inputs.contains(&spec.clock) {
            return Err(format!("`{}` is both the clock and a column", spec.clock));
        }
        Some(spec)
    } else {
        None
    };
    let common: TestStep =
        serde_json::from_value(Json::Object(table)).map_err(|e| e.to_string())?;
    if clock.is_some() && (common.wait.is_some() || !common.pulse.is_empty()) {
        return Err("a clocked table is timed by `low` and `high`".to_string());
    }
    let rows: Vec<Vec<Json>> = serde_json::from_value(rows.unwrap_or_default())
        .map_err(|_| "`rows` must be a list of lists".to_string())?;
    if rows.is_empty() {
        return Err("a table needs at least one row".to_string());
    }

    let level = |port: &str, high: bool| (port.to_string(), Json::from(high));
    let cycle = |spec: &ClockSpec, note: String, drive: PortValues, expect: PortValues| {
        let low = TestStep {
            note: Some(format!("{note}, clock low")),
            drive: drive
                .into_iter()
                .chain([level(&spec.clock, false)])
                .collect(),
            wait: spec.low,
            within: common.within,
            ..TestStep::default()
        };
        let high = TestStep {
            note: Some(note),
            drive: [level(&spec.clock, true)].into(),
            wait: spec.high,
            expect,
            ..common.clone()
        };
        [low, high]
    };
    let mut steps = Vec::new();
    if let Some((spec, reset)) = clock.as_ref().and_then(|c| Some((c, c.reset.as_ref()?))) {
        let mut pair = cycle(
            spec,
            "reset".to_string(),
            [level(reset, true)].into(),
            PortValues::new(),
        );
        // What the reset changes depends on the state before it.
        pair[1].settle = None;
        steps.extend(pair);
    }
    for (i, row) in rows.into_iter().enumerate() {
        if row.len() != inputs.len() + outputs.len() {
            return Err(format!(
                "row {i} has {} values for {} columns",
                row.len(),
                inputs.len() + outputs.len()
            ));
        }
        let mut values = row.into_iter();
        let mut named = |names: &[String]| -> PortValues {
            names
                .iter()
                .cloned()
                .zip(values.by_ref().take(names.len()))
                .filter(|(_, value)| !value.is_null())
                .collect()
        };
        let mut drive = named(&inputs);
        let expect = named(&outputs);
        match &clock {
            Some(spec) => {
                if let Some(reset) = spec.reset.as_ref().filter(|_| i == 0) {
                    drive
                        .entry(reset.clone())
                        .or_insert_with(|| Json::from(false));
                }
                steps.extend(cycle(spec, format!("cycle {i}"), drive, expect));
            }
            None => steps.push(TestStep {
                drive,
                expect,
                ..common.clone()
            }),
        }
    }
    Ok(steps)
}

fn parse_test(name: &str, value: &Json) -> Result<UnitTest, String> {
    let steps = match value {
        Json::Object(map) if map.contains_key("rows") => expand_table(map.clone())?,
        Json::Object(_) => vec![serde_json::from_value(value.clone()).map_err(|e| e.to_string())?],
        Json::Array(steps) => steps
            .iter()
            .enumerate()
            .map(|(i, s)| serde_json::from_value(s.clone()).map_err(|e| format!("step {i}: {e}")))
            .collect::<Result<_, _>>()?,
        _ => return Err("expected a step, a list of steps, or a table with `rows`".to_string()),
    };
    if steps.is_empty() {
        return Err("a test needs at least one step".to_string());
    }
    // A test that asserts nothing would pass by having nothing to say.
    if steps.iter().all(|s| {
        s.expect.is_empty()
            && s.settle.is_none()
            && s.edges.is_empty()
            && s.period.is_empty()
            && s.wave.is_empty()
    }) {
        return Err("no step asserts anything".to_string());
    }
    Ok(UnitTest {
        name: name.to_string(),
        steps,
    })
}

/// Parse the suite out of an already-compiled Insign map.
pub fn parse_suite_from_map(map: &::insign::DslMap) -> Result<CircuitSuite, InsignContractError> {
    let mut suite = CircuitSuite::default();
    let Some(global) = map.get(GLOBAL) else {
        return Ok(suite);
    };
    let mut bench = Map::new();
    for (key, value) in &global.metadata {
        if let Some(name) = key.strip_prefix("test.") {
            suite
                .tests
                .push(parse_test(name, value).map_err(|e| invalid(key, e))?);
        } else if let Some(field) = key.strip_prefix("bench.") {
            bench.insert(field.to_string(), value.clone());
        } else if let Some(field) = key.strip_prefix("doc.") {
            suite.doc.insert(field.to_string(), value.clone());
        }
    }
    if !bench.is_empty() {
        let profile: BenchProfile =
            serde_json::from_value(Json::Object(bench)).map_err(|e| invalid("bench.*", e))?;
        if profile.horizon == 0 {
            return Err(invalid("bench.horizon", "must be at least 1"));
        }
        if let Some(name) = &profile.stimulus {
            if suite.test(name).is_none() {
                return Err(invalid("bench.stimulus", format!("no test named '{name}'")));
            }
        }
        suite.bench = Some(profile);
    }
    Ok(suite)
}

/// Parse the suite out of raw Insign tuples.
pub fn parse_suite(input: &[([i32; 3], String)]) -> Result<CircuitSuite, InsignContractError> {
    let map = ::insign::compile(input).map_err(|e| InsignContractError::Compile(e.to_string()))?;
    parse_suite_from_map(&map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(text: &str) -> Result<CircuitSuite, InsignContractError> {
        parse_suite(&[([0, 0, 0], text.to_string())])
    }

    #[test]
    fn single_steps_sequences_and_tables() {
        let suite = parse(
            r#"; comments are fine
#$global:test.one={"in":{"a":5},"out":{"y":6},"settle":4}
#$global:test.seq=[{"pulse":{"clk":10},"wait":20},
 {"wait":5,"out":{"q":1}}]
#$global:test.table={"in":["a","b"],"out":["sum"],"settle":[0,9],
 "rows":[[1,2,3],
 [4,5,9]]}"#,
        )
        .unwrap();
        assert_eq!(suite.tests.len(), 3);
        let one = &suite.test("one").unwrap().steps[0];
        assert_eq!(one.drive["a"], json!(5));
        assert!(one.settle.unwrap().contains(4) && !one.settle.unwrap().contains(5));
        assert_eq!(suite.test("seq").unwrap().steps[0].pulse["clk"], 10);
        let table = &suite.test("table").unwrap().steps;
        assert_eq!(table.len(), 2);
        assert_eq!(table[1].drive["b"], json!(5));
        assert_eq!(table[1].expect["sum"], json!(9));
        assert_eq!(table[1].settle, Some(TickWindow::Range([0, 9])));
    }

    #[test]
    fn clocked_tables_expand_to_cycles() {
        let suite = parse(
            r#"#$global:test.count={"clock":"clk","reset":"rst","low":9,"high":7,
 "settle":[0,5],"in":["en"],"out":["q"],"rows":[[1,1],[null,2],[0,null]]}"#,
        )
        .unwrap();
        let steps = &suite.test("count").unwrap().steps;
        // One reset cycle and three rows, two phases each.
        assert_eq!(steps.len(), 8);
        assert_eq!(steps[0].drive["rst"], json!(true));
        assert_eq!(steps[0].drive["clk"], json!(false));
        assert_eq!((steps[0].wait, steps[1].wait), (Some(9), Some(7)));
        assert!(steps[1].settle.is_none() && steps[3].settle.is_some());
        // Reset is released with the first row's inputs.
        assert_eq!(steps[2].drive["rst"], json!(false));
        assert_eq!(steps[2].drive["en"], json!(1));
        assert!(steps[2].expect.is_empty());
        assert_eq!(steps[3].drive["clk"], json!(true));
        assert_eq!(steps[3].expect["q"], json!(1));
        // `null` keeps an input and leaves an output unchecked.
        assert!(!steps[4].drive.contains_key("en"));
        assert!(steps[7].expect.is_empty());
        assert_eq!(steps[5].note.as_deref(), Some("cycle 1"));
    }

    #[test]
    fn clocked_tables_reject_a_second_time_base() {
        for extra in [r#""wait":4"#, r#""pulse":{"clk":3}"#, r#""hihg":4"#] {
            let text = format!(
                "#$global:test.t={{\"clock\":\"clk\",{extra},\"out\":[\"q\"],\"rows\":[[1]]}}"
            );
            assert!(parse(&text).is_err(), "{extra} was accepted");
        }
        let clock_column =
            r#"#$global:test.t={"clock":"clk","in":["clk"],"out":["q"],"rows":[[1,1]]}"#;
        assert!(parse(clock_column).is_err());
    }

    #[test]
    fn bench_profile_names_an_existing_test() {
        let ok = r#"#$global:test.t={"out":{"y":1}}
#$global:bench.workload="combinational"
#$global:bench.horizon=100
#$global:bench.stimulus="t""#;
        let bench = parse(ok).unwrap().bench.unwrap();
        assert_eq!(bench.workload, Workload::Combinational);
        assert_eq!(bench.horizon, 100);
        assert!(parse(&ok.replace("=\"t\"", "=\"typo\"")).is_err());
    }

    #[test]
    fn authoring_mistakes_are_loud() {
        for (bad, why) in [
            (r#"#$global:test.t={"in":{"a":1}}"#, "asserts nothing"),
            (r#"#$global:test.t={"out":{"y":1},"setle":4}"#, "typo"),
            (r#"#$global:test.t=[]"#, "empty"),
            (
                r#"#$global:test.t={"in":["a"],"out":["y"],"rows":[[1]]}"#,
                "short row",
            ),
            (r#"#$global:bench.horizon=5"#, "workload missing"),
            (
                "#$global:bench.workload=\"analog\"\n#$global:bench.horizon=5\n#$global:bench.x=1",
                "unknown bench key",
            ),
        ] {
            assert!(parse(bad).is_err(), "{why} must be rejected");
        }
    }

    #[test]
    fn no_globals_is_an_empty_suite() {
        assert_eq!(parse("").unwrap(), CircuitSuite::default());
    }
}
