//! What is known to be wrong, to the tick.
//!
//! Two files stand beside a world. [`VANILLA_FILE`] is what real Minecraft did
//! on every plot, so mc-tick can be held to it without Java. [`LEDGER_FILE`]
//! lists every way mc-tick is known to differ: which cell, over which ticks,
//! what vanilla has and what mc-tick has instead.
//!
//! Nothing excuses a plot as a whole. A plot that diverges in a listed way and
//! then in one more is a failure, and only the new part is reported.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use quartz_nbt::NbtTag;
use serde::{Deserialize, Serialize};

use super::anvil::write_file;
use super::capture::{compare, verify, Capture, Diff, Span};
use super::run::{engine_name, run_plot, Outcome};
use super::scan::{snbt, Plot, Scan};
use crate::eval::Engine;

/// Real Minecraft's recording of the world, gzipped JSON.
pub const VANILLA_FILE: &str = "vanilla.json.gz";
/// Every known divergence.
pub const LEDGER_FILE: &str = "known-divergences.json";

/// [`VANILLA_FILE`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Truth {
    /// The Minecraft that was recorded.
    pub mc_version: String,
    /// Its data version.
    pub data_version: i32,
    /// By plot id.
    pub plots: BTreeMap<String, Recorded>,
}

/// One plot in a [`Truth`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recorded {
    /// [`stamp`] of the plot that was recorded.
    pub stamp: String,
    /// What it did.
    pub capture: Capture,
}

/// A fingerprint of a plot's book and blocks. A recording made of anything else
/// says nothing about the plot.
pub fn stamp(plot: &Plot) -> String {
    let text = plot.book.clone() + &snbt(&NbtTag::Compound(plot.template.clone()));
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}

impl Truth {
    /// Read `<world>/vanilla.json.gz`, if there is one.
    pub fn load(world: &Path) -> Result<Option<Self>, String> {
        let path = world.join(VANILLA_FILE);
        let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
        if !path.exists() {
            return Ok(None);
        }
        let bytes = std::fs::read(&path).map_err(|e| fail(&e))?;
        let mut text = String::new();
        flate2::read::GzDecoder::new(&bytes[..])
            .read_to_string(&mut text)
            .map_err(|e| fail(&e))?;
        serde_json::from_str(&text).map(Some).map_err(|e| fail(&e))
    }

    /// Write `<world>/vanilla.json.gz`.
    pub fn save(&self, world: &Path) -> Result<(), String> {
        let text = serde_json::to_vec(self).expect("a recording serialises");
        let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        out.write_all(&text).map_err(|e| e.to_string())?;
        let bytes = out.finish().map_err(|e| e.to_string())?;
        write_file(&world.join(VANILLA_FILE), &bytes)
    }

    /// Gather vanilla's captures of `scan`. Refuses any that contradict their
    /// book or did not start at rest: those are faults in the plot, and must
    /// not become the standard mc-tick is held to.
    pub fn gather(scan: &Scan, captures: &Path, version: (&str, i32)) -> Result<Self, String> {
        let mut plots = BTreeMap::new();
        for plot in &scan.plots {
            let id = &plot.spec.id;
            if super::export::drivable(plot).is_err() {
                continue;
            }
            let capture = Capture::read(&captures.join(format!("{id}.json")))?;
            if capture.engine != "vanilla" {
                return Err(format!("{id}: recorded by {}, not vanilla", capture.engine));
            }
            let mut faults = verify(&plot.spec, &capture);
            faults.extend(capture.unrest.iter().map(|m| format!("not at rest: {m}")));
            if !faults.is_empty() {
                return Err(format!(
                    "{id}: the plot is wrong:\n  {}",
                    faults.join("\n  ")
                ));
            }
            let stamp = stamp(plot);
            plots.insert(id.clone(), Recorded { stamp, capture });
        }
        Ok(Self {
            mc_version: version.0.to_string(),
            data_version: version.1,
            plots,
        })
    }

    /// The recording of `plot`, provided it is of this very plot.
    pub fn of(&self, plot: &Plot) -> Result<&Capture, String> {
        let id = &plot.spec.id;
        match self.plots.get(id) {
            None => Err(format!("{id} is not in {VANILLA_FILE}")),
            Some(recorded) if recorded.stamp != stamp(plot) => Err(format!(
                "{id} has changed since {VANILLA_FILE} was recorded"
            )),
            Some(recorded) => Ok(&recorded.capture),
        }
    }
}

/// Everything wrong with one engine's run of one plot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Findings {
    /// Why it would not run at all.
    pub refused: Option<String>,
    /// Assertions in the book that did not hold.
    pub checks: Vec<String>,
    /// Cells that differ from the reference.
    pub cells: Vec<Span>,
}

impl Findings {
    /// Whether there is nothing wrong.
    pub fn is_empty(&self) -> bool {
        self.refused.is_none() && self.checks.is_empty() && self.cells.is_empty()
    }

    /// One line each.
    pub fn lines(&self) -> Vec<String> {
        let refused = self.refused.iter().map(|why| format!("refused: {why}"));
        let checks = self.checks.iter().map(|check| format!("check: {check}"));
        let cells = self.cells.iter().map(|span| format!("ticks {span}"));
        refused.chain(checks).chain(cells).collect()
    }
}

/// One known divergence.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// What is wrong, in words. An entry without it excuses nothing.
    pub why: String,
    /// [`Findings::refused`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// [`Findings::checks`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<String>,
    /// [`Findings::cells`], in [`Span`]'s spelling.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cells: Vec<String>,
}

/// [`LEDGER_FILE`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ledger {
    /// Plot id → how the interpreter differs from vanilla. `id@jit` and
    /// `id@compiled` → how those differ from the interpreter.
    pub plots: BTreeMap<String, Entry>,
    /// Engine → plots it is known not to take. Losing one more is a failure.
    pub declined: BTreeMap<String, BTreeSet<String>>,
}

/// Findings held against a [`Ledger`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Verdict {
    /// What the ledger does not list.
    pub new: Findings,
    /// How many listed facts, each cell on each tick being one, no longer hold.
    pub gone: u64,
}

impl Ledger {
    /// Read `<world>/known-divergences.json`; a world without one knows of none.
    pub fn load(world: &Path) -> Result<Self, String> {
        let path = world.join(LEDGER_FILE);
        if !path.exists() {
            return Ok(Self::default());
        }
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let ledger: Self =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        for (key, entry) in &ledger.plots {
            for line in &entry.cells {
                line.parse::<Span>()
                    .map_err(|e| format!("{}: {key}: {e}", path.display()))?;
            }
        }
        Ok(ledger)
    }

    /// Write `<world>/known-divergences.json`.
    pub fn save(&self, world: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).expect("a ledger serialises");
        write_file(&world.join(LEDGER_FILE), (text + "\n").as_bytes())
    }

    /// Which findings are news.
    pub fn judge(&self, key: &str, found: &Findings) -> Verdict {
        // An entry nobody has explained was blessed without being looked at.
        let entry = self.plots.get(key).filter(|entry| !entry.why.is_empty());
        let Some(entry) = entry else {
            return Verdict {
                new: found.clone(),
                gone: 0,
            };
        };
        let mut verdict = Verdict::default();
        if found.refused != entry.refused {
            verdict.new.refused = found.refused.clone();
            verdict.gone += u64::from(entry.refused.is_some());
        }
        let (mut listed, mut seen) = (BTreeSet::new(), 0);
        listed.extend(&entry.checks);
        for check in &found.checks {
            if listed.contains(check) {
                seen += 1;
            } else {
                verdict.new.checks.push(check.clone());
            }
        }
        verdict.gone += listed.len() as u64 - seen;

        // Tick by tick, so that a divergence that got shorter is still known
        // and one that got longer is news for exactly the extra ticks.
        let mut known: BTreeMap<[&str; 4], Vec<(u64, u64)>> = BTreeMap::new();
        let spans: Vec<Span> = entry.cells.iter().flat_map(|l| l.parse()).collect();
        let mut left = 0;
        for span in &spans {
            left += span.to - span.from + 1;
            known
                .entry([&span.field, &span.at, &span.want, &span.got])
                .or_default()
                .push((span.from, span.to));
        }
        for span in &found.cells {
            let ranges = known.get(&[&*span.field, &*span.at, &*span.want, &*span.got]);
            let listed = |tick: &u64| {
                ranges
                    .into_iter()
                    .flatten()
                    .any(|(a, b)| (a..=b).contains(&tick))
            };
            let mut news: Option<Span> = None;
            for tick in span.from..=span.to {
                if listed(&tick) {
                    left -= 1;
                    verdict.new.cells.extend(news.take());
                } else {
                    let first = news.as_ref().map_or(tick, |s| s.from);
                    news = Some(Span {
                        from: first,
                        to: tick,
                        ..span.clone()
                    });
                }
            }
            verdict.new.cells.extend(news);
        }
        verdict.gone += left;
        verdict
    }
}

/// One engine's run of one plot, with everything found wrong with it.
#[derive(Debug)]
pub struct Audit {
    /// The ledger's key for this pairing.
    pub key: String,
    /// The run.
    pub outcome: Outcome,
    /// Against vanilla for the interpreter, against the interpreter for the
    /// others. `None` if either side has no recording.
    pub diff: Option<Diff>,
    /// What is wrong.
    pub found: Findings,
    /// Why an engine that need not take every plot did not take this one.
    pub declined: Option<String>,
}

/// The engine's short name, as `--engine` spells it.
pub fn short_name(engine: Engine) -> &'static str {
    engine_name(engine).trim_start_matches("mc-tick/")
}

/// Run `plot` on `engine` and look for anything wrong. `truth` is vanilla's
/// recording of it. The interpreter answers to vanilla and must take every
/// plot. The other engines answer to the interpreter, whose run they are given
/// as `interpreted`, and may decline.
pub fn audit(
    plot: &Plot,
    engine: Engine,
    version: (&str, i32),
    truth: Option<&Capture>,
    interpreted: Option<&Audit>,
) -> Audit {
    let id = &plot.spec.id;
    let outcome = run_plot(plot, engine, version);
    let mut out = Audit {
        key: id.clone(),
        diff: None,
        found: Findings::default(),
        declined: None,
        outcome,
    };
    let reference = match engine {
        Engine::Interpreted => truth,
        _ => {
            out.key = format!("{id}@{}", short_name(engine));
            interpreted.and_then(|audit| audit.outcome.capture())
        }
    };
    match &out.outcome {
        Outcome::Unsupported(why) if engine == Engine::Interpreted => {
            // Where in the template it gave up is not part of the reason.
            let why = why.split(" at byte ").next().unwrap_or(why);
            out.found.refused = Some(why.to_string());
        }
        Outcome::Unsupported(why) => out.declined = Some(why.clone()),
        Outcome::Pass(_) => {}
        Outcome::Fail(_, why) => out.found.checks = misses(&plot.spec.case.name, why),
    }
    if let (Some(want), Some(got)) = (reference, out.outcome.capture()) {
        let diff = if engine.shows_dust() {
            compare(want, got)
        } else {
            compare(&want.clone().without_dust(), &got.clone().without_dust())
        };
        out.found.cells = diff.spans.clone();
        out.diff = Some(diff);
    }
    if let Some(reference) = interpreted {
        // What the interpreter gets wrong too is not this engine's doing.
        let known = &reference.found.checks;
        out.found.checks.retain(|check| !known.contains(check));
    }
    out
}

/// [`audit`] every plot on the interpreter and then on each of `others`, in that
/// order. `truth` goes with `plots`. Plots do not affect each other, so a few
/// threads share them; results come back in the plots' order.
pub fn audit_all(
    plots: &[Plot],
    truth: &[Option<&Capture>],
    version: (&str, i32),
    others: &[Engine],
) -> Vec<Vec<Audit>> {
    assert_eq!(plots.len(), truth.len());
    let one = |i: usize| {
        let base = audit(&plots[i], Engine::Interpreted, version, truth[i], None);
        let run = |engine: &Engine| audit(&plots[i], *engine, version, truth[i], Some(&base));
        let rest: Vec<Audit> = others.iter().map(run).collect();
        std::iter::once(base).chain(rest).collect::<Vec<_>>()
    };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let next = AtomicUsize::new(0);
    let take = || {
        let mut done = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= plots.len() {
                return done;
            }
            done.push((i, one(i)));
        }
    };
    let mut all: Vec<(usize, Vec<Audit>)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(take)).collect();
        let join = |worker: std::thread::ScopedJoinHandle<'_, _>| worker.join();
        let done = workers.into_iter().map(join);
        done.flat_map(|done| done.expect("audits catch panics"))
            .collect()
    });
    all.sort_by_key(|(i, _)| *i);
    all.into_iter().map(|(_, audits)| audits).collect()
}

/// Split a failure report into its assertions, without the plot's name.
fn misses(name: &str, report: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // Everything after the assertions is a dump to debug with.
    let dump = format!("{name}: event log");
    for line in report.lines().take_while(|line| !line.starts_with(&dump)) {
        match (line.strip_prefix(name), out.last_mut()) {
            (None, Some(last)) => {
                last.push_str(" / ");
                last.push_str(line.trim());
            }
            (rest, _) => {
                let text = rest.unwrap_or(line);
                out.push(text.trim_start_matches([':', ' ']).to_string());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(cells: &[&str], checks: &[&str]) -> Findings {
        Findings {
            refused: None,
            checks: checks.iter().map(|c| c.to_string()).collect(),
            cells: cells.iter().map(|c| c.parse().expect("a span")).collect(),
        }
    }

    fn ledger(why: &str) -> Ledger {
        let entry = Entry {
            why: why.to_string(),
            refused: None,
            checks: vec!["tick 9: lamp".to_string()],
            cells: vec!["5-20 | block | 1,1,1 | lamp[lit=true] | lamp[lit=false]".to_string()],
        };
        Ledger {
            plots: BTreeMap::from([("p".to_string(), entry)]),
            declined: BTreeMap::new(),
        }
    }

    const KNOWN: &str = "5-20 | block | 1,1,1 | lamp[lit=true] | lamp[lit=false]";

    #[test]
    fn exactly_what_is_listed_is_known() {
        let verdict = ledger("x").judge("p", &found(&[KNOWN], &["tick 9: lamp"]));
        assert_eq!(verdict, Verdict::default());
    }

    #[test]
    fn a_second_bug_in_a_known_plot_is_news() {
        let other = "7-8 | block | 2,1,1 | stone | air";
        let verdict = ledger("x").judge(
            "p",
            &found(&[KNOWN, other], &["tick 9: lamp", "tick 12: stone"]),
        );
        assert_eq!(verdict.new, found(&[other], &["tick 12: stone"]));
    }

    #[test]
    fn the_same_cell_at_a_new_tick_or_with_a_new_value_is_news() {
        let longer = "3-22 | block | 1,1,1 | lamp[lit=true] | lamp[lit=false]";
        let verdict = ledger("x").judge("p", &found(&[longer], &["tick 9: lamp"]));
        let ends = [
            "3-4 | block | 1,1,1 | lamp[lit=true] | lamp[lit=false]",
            "21-22 | block | 1,1,1 | lamp[lit=true] | lamp[lit=false]",
        ];
        assert_eq!(verdict.new, found(&ends, &[]));

        let worse = "5-20 | block | 1,1,1 | lamp[lit=true] | air";
        let verdict = ledger("x").judge("p", &found(&[worse], &["tick 9: lamp"]));
        assert_eq!(verdict.new, found(&[worse], &[]));
        assert_eq!(verdict.gone, 16);
    }

    #[test]
    fn a_partly_fixed_bug_is_known_and_counted() {
        let shorter = "5-9 | block | 1,1,1 | lamp[lit=true] | lamp[lit=false]";
        let verdict = ledger("x").judge("p", &found(&[shorter], &[]));
        assert!(verdict.new.is_empty());
        assert_eq!(verdict.gone, 11 + 1);
    }

    #[test]
    fn a_new_refusal_is_news() {
        let refusal = Findings {
            refused: Some("no".to_string()),
            ..Findings::default()
        };
        assert_eq!(ledger("x").judge("p", &refusal).new, refusal);
    }

    #[test]
    fn an_unexplained_entry_excuses_nothing() {
        let all = found(&[KNOWN], &["tick 9: lamp"]);
        assert_eq!(ledger("").judge("p", &all).new, all);
        assert_eq!(ledger("x").judge("q", &all).new, all);
    }

    #[test]
    fn a_failure_report_splits_into_assertions() {
        let report = "P one: tick 3: at 1,1,1: expected a, got b\nP one: tick 4: expected region air:\n  x\nP one tick 5: refused";
        assert_eq!(
            misses("P one", report),
            [
                "tick 3: at 1,1,1: expected a, got b",
                "tick 4: expected region air: / x",
                "tick 5: refused"
            ]
        );
    }
}
