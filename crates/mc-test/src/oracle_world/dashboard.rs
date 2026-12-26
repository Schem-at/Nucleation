//! The parity dashboard: every plot on every engine, against real Minecraft.
//!
//! One pass over the world, rendered twice: `PARITY.md` to read in a diff and
//! `parity.html` to explore. Both are pure functions of the world, its vanilla
//! recording and the engines, so regenerating without a change changes nothing.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use super::anvil::write_file;
use super::capture::{compare, shorten, Capture, Diff};
use super::generate::CATEGORIES;
use super::ledger::{audit_all, short_name, Audit, Ledger, Truth};
use super::scan::Scan;
use crate::eval::Engine;

/// Column order.
pub const ENGINES: [Engine; 3] = [Engine::Interpreted, Engine::Compiled, Engine::Jit];

/// How one engine did on one plot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    /// Every compared cell equals vanilla's on every tick.
    Same,
    /// Differs, exactly as the ledger says.
    Known,
    /// Differs in a way the ledger does not list.
    New,
    /// Did not run it.
    NotRun,
}

impl Status {
    const ALL: [Self; 4] = [Self::Same, Self::Known, Self::New, Self::NotRun];

    fn icon(self) -> &'static str {
        match self {
            Self::Same => "✓",
            Self::Known => "▲",
            Self::New => "✕",
            Self::NotRun => "–",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Same => "matches",
            Self::Known => "known difference",
            Self::New => "new difference",
            Self::NotRun => "not run",
        }
    }

    fn class(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::Known => "known",
            Self::New => "new",
            Self::NotRun => "notrun",
        }
    }
}

/// One plot on one engine.
#[derive(Debug)]
pub struct Cell {
    /// The verdict.
    pub status: Status,
    /// Against vanilla; `None` if it was not run.
    pub diff: Option<Diff>,
    /// Why it was not run.
    pub note: Option<String>,
}

/// One plot.
#[derive(Debug)]
pub struct Row {
    /// The plot's id.
    pub id: String,
    /// Its sign.
    pub name: String,
    /// Its category.
    pub category: String,
    /// What it tests.
    pub doc: String,
    /// The ledger's reasons, by engine.
    pub why: Vec<(&'static str, String)>,
    /// In [`ENGINES`] order.
    pub cells: [Cell; 3],
}

/// Everything the two renderings show.
#[derive(Debug)]
pub struct Dashboard {
    /// The Minecraft all three are held to.
    pub mc_version: String,
    /// By category, then as they stand in the world.
    pub rows: Vec<Row>,
}

impl Dashboard {
    /// Run every recorded plot on every engine.
    pub fn build(scan: &Scan, truth: &Truth, ledger: &Ledger) -> Result<Self, String> {
        let version = (&*truth.mc_version, truth.data_version);
        let undrivable = |id: &str| format!("{id} is not a plot vanilla can play");
        let mut recordings = Vec::new();
        for plot in &scan.plots {
            super::export::drivable(plot).map_err(|_| undrivable(&plot.spec.id))?;
            recordings.push(Some(truth.of(plot)?));
        }
        let runs = audit_all(&scan.plots, &recordings, version, &ENGINES[1..]);
        Ok(Self::from_runs(scan, truth, ledger, &runs))
    }

    /// The same from runs already made: for each plot, [`ENGINES`] in order.
    pub fn from_runs(scan: &Scan, truth: &Truth, ledger: &Ledger, runs: &[Vec<Audit>]) -> Self {
        let mut rows = Vec::new();
        for (plot, runs) in scan.plots.iter().zip(runs) {
            let spec = &plot.spec;
            let vanilla = &truth.plots[&spec.id].capture;
            let [base, compiled, jit] = runs.as_slice() else {
                panic!("{}: one run per engine", spec.id);
            };
            let base_is_known = ledger.judge(&base.key, &base.found).new.is_empty();
            let cell =
                |engine: Engine, run: &Audit| cell(engine, run, vanilla, ledger, base_is_known);
            let cells = [
                cell(ENGINES[0], base),
                cell(ENGINES[1], compiled),
                cell(ENGINES[2], jit),
            ];
            let why = [base, compiled, jit]
                .into_iter()
                .zip(ENGINES)
                .filter_map(|(run, engine)| {
                    let entry = ledger.plots.get(&run.key)?;
                    Some((short_name(engine), entry.why.clone()))
                });
            rows.push(Row {
                id: spec.id.clone(),
                name: spec.case.name.clone(),
                category: spec.category.clone(),
                doc: spec.doc.clone(),
                why: why.collect(),
                cells,
            });
        }
        let place = |row: &Row| {
            let of = |(name, ..): &(&str, &str, &str)| *name == row.category;
            CATEGORIES.iter().position(of).unwrap_or(CATEGORIES.len())
        };
        rows.sort_by_key(place); // stable: ids stay in order
        Self {
            mc_version: truth.mc_version.clone(),
            rows,
        }
    }

    /// Write `PARITY.md` and `parity.html` into `dir`.
    pub fn write(&self, dir: &Path) -> Result<(), String> {
        write_file(&dir.join("PARITY.md"), self.markdown().as_bytes())?;
        write_file(&dir.join("parity.html"), self.html().as_bytes())
    }

    /// Plots with each [`Status`], for one engine.
    pub fn tally(&self, engine: usize) -> BTreeMap<Status, usize> {
        let mut out: BTreeMap<Status, usize> = Status::ALL.map(|s| (s, 0)).into();
        for row in &self.rows {
            *out.entry(row.cells[engine].status).or_default() += 1;
        }
        out
    }

    fn categories(&self) -> Vec<(&str, Vec<&Row>)> {
        let mut out: Vec<(&str, Vec<&Row>)> = Vec::new();
        for row in &self.rows {
            match out.last_mut() {
                Some((name, rows)) if *name == row.category => rows.push(row),
                _ => out.push((&row.category, vec![row])),
            }
        }
        out
    }

    /// For reading in a terminal or a review.
    pub fn markdown(&self) -> String {
        let mut out = format!(
            "# Parity with Minecraft {}\n\n\
             Every plot of the oracle world on each mc-tick engine, compared with real Minecraft on\n\
             every tick. Generated by `oracle-world dashboard`; do not edit. `parity.html` beside it\n\
             shows the same with the first differing tick of each plot.\n\n\
             | Engine | Matches | Known differences | New differences | Not run |\n\
             |---|--:|--:|--:|--:|\n",
            self.mc_version
        );
        for (i, engine) in ENGINES.into_iter().enumerate() {
            let tally = self.tally(i);
            let counts: Vec<String> = Status::ALL.iter().map(|s| tally[s].to_string()).collect();
            let _ = writeln!(out, "| {} | {} |", short_name(engine), counts.join(" | "));
        }
        out += &format!(
            "\nOf {} plots. The JIT does not report dust strengths, so dust is left out of its column.\n",
            self.rows.len()
        );
        out += "In the tables, ✓ matches on every tick; ▲ differs as listed in\n\
                `known-divergences.json`, ✕ in a new way, each with the first tick that differs and how\n\
                many do; – was not run.\n";
        for (category, rows) in self.categories() {
            let _ = write!(
                out,
                "\n## {}\n\n| Plot | interpreted | compiled | jit | |\n|---|---|---|---|---|\n",
                heading(category)
            );
            for row in rows {
                let cells: Vec<String> = row.cells.iter().map(Cell::brief).collect();
                let why: Vec<&str> = row.why.iter().map(|(_, why)| &**why).collect();
                let _ = writeln!(
                    out,
                    "| `{}` | {} | {} |",
                    row.id,
                    cells.join(" | "),
                    why.join("; ").replace('|', "\\|")
                );
            }
        }
        out
    }

    /// One self-contained page.
    pub fn html(&self) -> String {
        let mut engines = String::new();
        for (i, engine) in ENGINES.into_iter().enumerate() {
            let tally = self.tally(i);
            let ran = self.rows.len() - tally[&Status::NotRun];
            let mut bar = String::new();
            for status in Status::ALL.into_iter().filter(|s| tally[s] > 0) {
                let _ = write!(
                    bar,
                    r#"<i class="{}" style="flex-grow:{n}" title="{n} {}"></i>"#,
                    status.class(),
                    status.label(),
                    n = tally[&status]
                );
            }
            let _ = write!(
                engines,
                r#"<div class="engine"><b>{}</b><span class="figure">{} of {ran}</span><span class="bar">{bar}</span><span class="note">{} known, {} new, {} not run</span></div>"#,
                short_name(engine),
                tally[&Status::Same],
                tally[&Status::Known],
                tally[&Status::New],
                tally[&Status::NotRun],
            );
        }
        let mut body = String::new();
        let mut options = String::new();
        for (category, rows) in self.categories() {
            let title = heading(category);
            let _ = write!(
                options,
                r#"<option value="{category}">{}</option>"#,
                escape(title)
            );
            let _ = write!(
                body,
                r#"<section data-category="{category}"><h2>{} <small>{} plots</small></h2>"#,
                escape(title),
                rows.len()
            );
            rows.iter().for_each(|row| body += &row.html());
            body += "</section>";
        }
        include_str!("dashboard.html")
            .replace("{{version}}", &escape(&self.mc_version))
            .replace("{{plots}}", &self.rows.len().to_string())
            .replace("{{engines}}", &engines)
            .replace("{{options}}", &options)
            .replace("{{rows}}", &body)
    }
}

fn cell(
    engine: Engine,
    run: &Audit,
    vanilla: &Capture,
    ledger: &Ledger,
    base_is_known: bool,
) -> Cell {
    // `run.diff` is against the interpreter for the other two engines; this
    // page compares everything with vanilla.
    let diff = run.outcome.capture().map(|got| {
        if engine.shows_dust() {
            compare(vanilla, got)
        } else {
            compare(&vanilla.clone().without_dust(), &got.clone().without_dust())
        }
    });
    let note = run.found.refused.clone().or(run.declined.clone());
    let known = base_is_known && ledger.judge(&run.key, &run.found).new.is_empty();
    let status = match &diff {
        // A refusal the ledger has not seen is a regression, not a gap.
        None if known => Status::NotRun,
        None => Status::New,
        Some(diff) if diff.first.is_none() && run.found.is_empty() => Status::Same,
        Some(_) if known => Status::Known,
        Some(_) => Status::New,
    };
    Cell { status, diff, note }
}

impl Cell {
    fn brief(&self) -> String {
        let icon = self.status.icon();
        match self
            .diff
            .as_ref()
            .and_then(|d| Some((d, d.first.as_ref()?)))
        {
            Some((diff, (tick, _))) => {
                format!("{icon} {tick} ({}/{})", diff.differing, diff.frames)
            }
            None => icon.to_string(),
        }
    }

    /// Where along the run it differs, as merged `[from, to]` frames.
    fn stretches(&self) -> Vec<(u64, u64)> {
        let mut spans: Vec<(u64, u64)> = self
            .diff
            .iter()
            .flat_map(|diff| diff.spans.iter().map(|s| (s.from, s.to)))
            .collect();
        spans.sort_unstable();
        let mut out: Vec<(u64, u64)> = Vec::new();
        for (from, to) in spans {
            match out.last_mut() {
                Some(last) if from <= last.1 + 1 => last.1 = last.1.max(to),
                _ => out.push((from, to)),
            }
        }
        out
    }

    fn html(&self) -> String {
        let status = self.status;
        let mut out = format!(
            r#"<span class="cell {}"><em>{}</em> "#,
            status.class(),
            status.icon()
        );
        match self.diff.as_ref().map(|diff| (diff, &diff.first)) {
            Some((diff, Some((tick, _)))) => {
                let frames = diff.frames as f64;
                let mut marks = String::new();
                for (from, to) in self.stretches() {
                    let _ = write!(
                        marks,
                        r#"<i style="left:{:.2}%;width:{:.2}%"></i>"#,
                        from as f64 / frames * 100.0,
                        (to - from + 1) as f64 / frames * 100.0
                    );
                }
                let _ = write!(
                    out,
                    r#"from tick {tick}<span class="strip" title="{} of {} ticks differ">{marks}</span>"#,
                    diff.differing, diff.frames
                );
            }
            _ => out += status.label(),
        }
        out + "</span>"
    }
}

impl Row {
    fn html(&self) -> String {
        let statuses: Vec<&str> = self.cells.iter().map(|c| c.status.class()).collect();
        let cells: String = self.cells.iter().map(Cell::html).collect();
        let mut out = format!(
            r#"<details data-status="{}" data-text="{}"><summary><span class="plot"><b>{}</b><code>{}</code></span>{cells}</summary><div class="more"><p>{}</p>"#,
            statuses.join(" "),
            escape(&format!("{} {} {}", self.id, self.name, self.doc).to_lowercase()),
            escape(&self.name),
            self.id,
            escape(&self.doc)
        );
        for (engine, why) in &self.why {
            let _ = write!(out, r#"<p><b>Known, {engine}:</b> {}</p>"#, escape(why));
        }
        for (engine, cell) in ENGINES.into_iter().zip(&self.cells) {
            let name = short_name(engine);
            if let Some(note) = &cell.note {
                let _ = write!(out, "<p><b>Not run, {name}:</b> {}</p>", escape(note));
            }
            let Some((tick, cells)) = cell.diff.as_ref().and_then(|d| d.first.as_ref()) else {
                continue;
            };
            let _ = write!(
                out,
                "<div class=\"scroll\"><table><caption>{name}: first difference, once {tick} ticks have run</caption>\
                 <tr><th>what</th><th>where</th><th>Minecraft</th><th>mc-tick</th></tr>"
            );
            for m in cells.iter().take(8) {
                let (want, got) = shorten(&m.want, &m.got);
                let _ = write!(
                    out,
                    "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                    m.field,
                    escape(&m.at),
                    escape(&want),
                    escape(&got)
                );
            }
            out += "</table></div>";
            if cells.len() > 8 {
                let _ = write!(out, "<p>and {} more cells</p>", cells.len() - 8);
            }
        }
        out + "</div></details>\n"
    }
}

fn heading(category: &str) -> &str {
    let named = CATEGORIES.iter().find(|(name, ..)| *name == category);
    named.map_or(category, |(_, _, heading)| heading)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oracle_world::capture::Span;

    fn diff(spans: &[(u64, u64)]) -> Diff {
        let span = |(from, to): &(u64, u64)| Span {
            from: *from,
            to: *to,
            field: "block".into(),
            at: "1,1,1".into(),
            want: "a".into(),
            got: "b".into(),
        };
        Diff {
            plot: "p".into(),
            sides: ["v".into(), "m".into()],
            first: spans.first().map(|s| (s.0, Vec::new())),
            spans: spans.iter().map(span).collect(),
            differing: 3,
            frames: 20,
            converges: false,
            unrest: Vec::new(),
        }
    }

    fn dashboard() -> Dashboard {
        let cell = |status, diff, note: Option<&str>| Cell {
            status,
            diff,
            note: note.map(str::to_string),
        };
        Dashboard {
            mc_version: "26.2".into(),
            rows: vec![Row {
                id: "p".into(),
                name: "A <b>".into(),
                category: "dust".into(),
                doc: "x & y".into(),
                why: vec![("interpreted", "it | breaks".into())],
                cells: [
                    cell(Status::Known, Some(diff(&[(4, 5), (6, 6), (9, 9)])), None),
                    cell(Status::Same, Some(diff(&[])), None),
                    cell(Status::NotRun, None, Some("too few gates")),
                ],
            }],
        }
    }

    #[test]
    fn neighbouring_spans_merge_into_stretches() {
        assert_eq!(dashboard().rows[0].cells[0].stretches(), [(4, 6), (9, 9)]);
    }

    #[test]
    fn both_renderings_say_the_same_and_escape_what_they_quote() {
        let page = dashboard();
        let markdown = page.markdown();
        assert!(
            markdown.contains("| `p` | ▲ 4 (3/20) | ✓ | – | it \\| breaks |"),
            "{markdown}"
        );
        assert!(
            markdown.contains("| compiled | 1 | 0 | 0 | 0 |"),
            "{markdown}"
        );
        let html = page.html();
        assert!(html.contains("A &lt;b&gt;") && html.contains("x &amp; y"));
        assert!(html.contains("from tick 4") && html.contains("too few gates"));
        assert!(!html.contains("{{"), "a placeholder was left in");
    }
}
