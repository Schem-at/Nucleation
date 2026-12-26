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

/// Compact table form: column names plus one row of values per step. The other
/// keys of the table apply to every row.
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
    let common: TestStep =
        serde_json::from_value(Json::Object(table)).map_err(|e| e.to_string())?;
    let rows: Vec<Vec<Json>> = serde_json::from_value(rows.unwrap_or_default())
        .map_err(|_| "`rows` must be a list of lists".to_string())?;
    rows.into_iter()
        .enumerate()
        .map(|(i, row)| {
            if row.len() != inputs.len() + outputs.len() {
                return Err(format!(
                    "row {i} has {} values for {} columns",
                    row.len(),
                    inputs.len() + outputs.len()
                ));
            }
            let mut step = common.clone();
            let mut values = row.into_iter();
            step.drive = inputs.iter().cloned().zip(values.by_ref()).collect();
            step.expect = outputs.iter().cloned().zip(values).collect();
            Ok(step)
        })
        .collect()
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
