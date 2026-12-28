//! The Tests screen: live per-file status while a worker thread runs suites.
//!
//! Discovery *and* the run happen on the worker — walking a corpus and
//! simulating machines both take real time, and neither may stall a frame.
//!
//! A row is a file. A schematic holds a handful of cases and an Anvil oracle
//! world holds hundreds of plots, so the open report is a case list beside the
//! selected case's own diff, and search, the status filter and `f` all reach
//! through files into their cases.
//!
//! Nothing here draws a picture unasked: `r` renders the selected case in a
//! process of its own, and the report says where the file went.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Gauge, List, ListItem, ListState, Paragraph};
use ratatui::Frame;

use super::app::{
    draw_empty, draw_scrolled, fit_tail, spinner, theme, wrap_lines, Filter, Transition, Words,
};
use super::inspector::InspectorState;
use crate::commands::test::{
    discover, display_path, is_anvil_world, run_file_caught, CaseRun, FileOutcome, Options,
};
use mc_test::oracle_world::generate::CATEGORIES;
use mc_test::oracle_world::ledger::Truth;
use mc_test::oracle_world::run::{run_plot, Outcome};
use mc_test::oracle_world::scan::{scan, Plot, Scan};
use mc_test::Engine;

pub(crate) enum RowState {
    Pending,
    Running,
    Done(FileOutcome),
}

/// Worker → UI messages.
pub(crate) enum UiEvent {
    Discovered(Vec<(PathBuf, PathBuf)>),
    Started(PathBuf),
    /// The category of each plot in an oracle world, by the name its case has.
    Grouped(PathBuf, HashMap<String, String>),
    /// How far into an oracle world the run is.
    Progress(PathBuf, Progress),
    Done(PathBuf, FileOutcome),
}

/// Where a run over one world's plots has got to.
pub(crate) struct Progress {
    pub(crate) done: usize,
    pub(crate) total: usize,
    /// The plot being run now.
    pub(crate) plot: String,
}

/// What a render came to: the file made for each case it covered, or why not.
pub(crate) type Rendered = Result<Vec<(String, PathBuf)>, String>;

/// The one render that may be under way.
struct RenderJob {
    path: PathBuf,
    /// The case it was asked for.
    case: String,
    started: Instant,
    receiver: mpsc::Receiver<Rendered>,
    child: Option<Child>,
}

/// A render nobody is waiting for any more must not outlive the screen.
impl Drop for RenderJob {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Which outcomes are listed. `s` walks through them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Show {
    All,
    Problems,
    Passed,
    Untested,
}

impl Show {
    fn next(self) -> Self {
        match self {
            Self::All => Self::Problems,
            Self::Problems => Self::Passed,
            Self::Passed => Self::Untested,
            Self::Untested => Self::All,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Problems => "problems",
            Self::Passed => "passed",
            Self::Untested => "untested",
        }
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct Tally {
    pub(crate) pass: usize,
    pub(crate) fail: usize,
    pub(crate) broken: usize,
    pub(crate) untested: usize,
    pub(crate) pending: usize,
}

/// A run that never happened. The combined view of an oracle world has only
/// `Err` to report a plot the engine refused, and marks it by a run of no
/// ticks in no time; calling that a failed check would be a false claim.
fn never_ran(case: &CaseRun) -> bool {
    case.outcome.is_err() && case.ticks == 0 && case.wall.is_zero()
}

pub(crate) struct TestsState {
    pub(crate) rows: Vec<(PathBuf, RowState)>,
    /// Each row's path as shown and searched. Working it out asks the system
    /// for the working directory, which adds up over a corpus every frame.
    names: Vec<String>,
    /// The selected row, as an index into `rows` rather than into the
    /// filtered view: results arriving under a filter must not move it.
    pub(crate) cursor: usize,
    /// Row whose report fills the lower pane.
    pub(crate) expanded: Option<usize>,
    /// The selected case of the open report, an index into its results.
    pub(crate) case_cursor: usize,
    pub(crate) report_scroll: u16,
    /// Whether the event log under a failure is unfolded.
    pub(crate) show_events: bool,
    pub(crate) filter: Filter,
    pub(crate) show: Show,
    /// One line of feedback, until the next key.
    pub(crate) notice: Option<String>,
    /// Still walking the corpus (before any rows exist).
    pub(crate) discovering: bool,
    /// Advances every drain; feeds the spinner.
    step: usize,
    receiver: Option<mpsc::Receiver<UiEvent>>,
    /// An inspector being prepared for a row or a plot.
    opening: Option<mpsc::Receiver<Result<InspectorState, String>>>,
    ready: Option<InspectorState>,
    rendering: Option<RenderJob>,
    /// The last render that came to nothing: its file, its case, and why.
    render_failed: Option<(PathBuf, String, String)>,
    /// The world being run, and how far that has got.
    progress: Option<(PathBuf, Progress)>,
    /// Plot categories of the oracle worlds seen so far.
    groups: HashMap<PathBuf, HashMap<String, String>>,
    started: Instant,
    took: Option<Duration>,
    /// Scan root per row, which `--specs` lookups are relative to.
    roots: Vec<PathBuf>,
    /// What to discover again on `r`.
    paths: Vec<PathBuf>,
    /// The row to return to once a rerun has listed its files.
    refocus: Option<PathBuf>,
    list_offset: usize,
    case_offset: usize,
    /// Rows the list being steered had last frame: what a page is.
    page: usize,
    /// The case list as last drawn; `None` is a category heading.
    pub(crate) case_lines: Vec<Option<usize>>,
    /// Last frame's list areas and scroll offsets, for resolving clicks.
    pub(crate) hit_rows: Option<(Rect, usize)>,
    pub(crate) hit_cases: Option<(Rect, usize)>,
    pub(crate) hit_report: Option<Rect>,
    /// Where this run points, for the title — a file name, a directory, or
    /// a root count. The screen must say what it is testing: a scan that
    /// looks identical whether it covers one file or the whole tree is how
    /// focus gets lost.
    pub(crate) scope_label: String,
    specs: Option<PathBuf>,
    trace_window: u64,
}

impl TestsState {
    /// A run scoped to one file or directory — what Tab from the inspector
    /// or browser builds, instead of a working-directory-wide scan.
    pub(crate) fn scoped(path: PathBuf) -> Self {
        Self::new(vec![path], None, 2)
    }

    /// No rows and no worker.
    pub(crate) fn parked() -> Self {
        Self {
            rows: Vec::new(),
            names: Vec::new(),
            progress: None,
            page: 20,
            cursor: 0,
            expanded: None,
            case_cursor: 0,
            report_scroll: 0,
            show_events: false,
            filter: Filter::default(),
            show: Show::All,
            notice: None,
            discovering: false,
            step: 0,
            receiver: None,
            opening: None,
            ready: None,
            rendering: None,
            render_failed: None,
            groups: HashMap::new(),
            started: Instant::now(),
            took: None,
            roots: Vec::new(),
            paths: Vec::new(),
            refocus: None,
            list_offset: 0,
            case_offset: 0,
            case_lines: Vec::new(),
            hit_rows: None,
            hit_cases: None,
            hit_report: None,
            scope_label: String::new(),
            specs: None,
            trace_window: 2,
        }
    }

    /// Whether `path` is inside what this run covers — the test for reusing
    /// a finished run instead of rescanning when the user tabs back in.
    pub(crate) fn covers(&self, path: &Path) -> bool {
        self.rows.iter().any(|(p, _)| p == path)
            || self.paths.iter().any(|root| path.starts_with(root))
    }

    /// Put the cursor on `path`'s row, when it has one. A filter that would
    /// hide the row gives way: the user just asked for this file.
    pub(crate) fn focus(&mut self, path: &Path) {
        if let Some(index) = self.rows.iter().position(|(p, _)| p == path) {
            self.cursor = index;
            if !self.row_visible(index) {
                self.filter.clear();
                self.show = Show::All;
            }
        }
    }

    pub(crate) fn new(paths: Vec<PathBuf>, specs: Option<PathBuf>, trace_window: u64) -> Self {
        let scope_label = match paths.as_slice() {
            [one] if one.is_file() => one
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| display_path(one)),
            [one] => match display_path(one) {
                // The working directory relative to itself is nothing at all.
                here if here.is_empty() => ".".to_string(),
                there => there,
            },
            many => format!("{} roots", many.len()),
        };
        let mut state = Self {
            paths,
            scope_label,
            specs,
            trace_window,
            ..Self::parked()
        };
        state.start();
        state
    }

    fn options(&self) -> Options {
        Options {
            filter: String::new(),
            specs: self.specs.clone(),
            json: false,
            trace_window: self.trace_window,
            data_version: None,
            paths: Vec::new(),
            render: None,
        }
    }

    fn start(&mut self) {
        self.refocus = self.rows.get(self.cursor).map(|(path, _)| path.clone());
        self.set_rows(Vec::new());
        self.roots.clear();
        self.cursor = 0;
        self.close_report();
        self.progress = None;
        self.discovering = true;
        self.started = Instant::now();
        self.took = None;
        self.render_failed = None;
        let paths = self.paths.clone();
        let options = self.options();
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        std::thread::spawn(move || {
            let files = discover(&paths, "");
            if sender.send(UiEvent::Discovered(files.clone())).is_err() {
                return;
            }
            run_files(files, &options, &sender);
        });
    }

    /// Run one row again without disturbing the others.
    fn rerun_selected(&mut self) {
        if self.is_busy() {
            self.notice = Some("still running; R works once this run is done".into());
            return;
        }
        let (Some((path, _)), Some(root)) =
            (self.rows.get(self.cursor), self.roots.get(self.cursor))
        else {
            return;
        };
        let file = (root.clone(), path.clone());
        let options = self.options();
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        self.started = Instant::now();
        self.took = None;
        // Marked here as well as by the worker, so the very next frame shows it.
        self.rows[self.cursor].1 = RowState::Running;
        std::thread::spawn(move || run_files(vec![file], &options, &sender));
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.discovering || self.tally().pending > 0
    }

    /// Pull everything the worker produced since the last frame.
    pub(crate) fn drain_events(&mut self) {
        self.step = self.step.wrapping_add(1);
        if let Some(result) = self.opening.as_ref().and_then(|r| r.try_recv().ok()) {
            self.opening = None;
            self.notice = None;
            match result {
                Ok(state) => self.ready = Some(state),
                Err(why) => self.notice = Some(why),
            }
        }
        match self.rendering.as_ref().map(|job| job.receiver.try_recv()) {
            Some(Ok(rendered)) => self.absorb_render(rendered),
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                self.absorb_render(Err("the renderer stopped unexpectedly".into()));
            }
            _ => {}
        }
        let Some(receiver) = &self.receiver else {
            return;
        };
        let events: Vec<UiEvent> = receiver.try_iter().collect();
        for event in events {
            self.absorb(event);
        }
        if self.took.is_none() && !self.is_busy() {
            self.took = Some(self.started.elapsed());
        }
    }

    pub(crate) fn absorb(&mut self, event: UiEvent) {
        match event {
            UiEvent::Discovered(files) => {
                self.discovering = false;
                let (roots, rows) = files
                    .into_iter()
                    .map(|(root, file)| (root, (file, RowState::Pending)))
                    .unzip();
                self.roots = roots;
                self.set_rows(rows);
                if let Some(path) = self.refocus.take() {
                    self.focus(&path);
                }
            }
            UiEvent::Started(path) => self.set_row(&path, RowState::Running),
            UiEvent::Grouped(path, groups) => {
                self.groups.insert(path, groups);
            }
            UiEvent::Progress(path, progress) => {
                self.progress = Some((path, progress));
                // Nothing listed has changed.
                return;
            }
            UiEvent::Done(path, mut outcome) => {
                // Said of a run in progress; next to its result it is wrong.
                if self.notice.as_deref() == Some(NOT_FINISHED) {
                    self.notice = None;
                }
                self.progress = None;
                if let (FileOutcome::Ran(cases), Some(groups)) =
                    (&mut outcome, self.groups.get(&path))
                {
                    // A world reports its plots by id, which scatters the
                    // categories. Together, one key can step between them.
                    cases.sort_by_key(|case| category_rank(groups.get(&case.name)));
                }
                self.set_row(&path, RowState::Done(outcome));
                // A run over exactly one file opens its report by itself —
                // that detail *is* what a scoped run is for.
                if self.rows.len() == 1 && self.expanded.is_none() {
                    self.open_report(0);
                }
            }
        }
        self.settle();
    }

    fn set_rows(&mut self, rows: Vec<(PathBuf, RowState)>) {
        self.names = rows.iter().map(|(path, _)| display_path(path)).collect();
        self.rows = rows;
    }

    fn set_row(&mut self, path: &Path, state: RowState) {
        if let Some(row) = self.rows.iter_mut().find(|(p, _)| p == path) {
            row.1 = state;
        }
    }

    /// A state with hand-authored rows and no worker — for screen tests.
    #[cfg(test)]
    pub(crate) fn for_test(rows: Vec<(PathBuf, RowState)>) -> Self {
        let mut state = Self {
            roots: vec![PathBuf::new(); rows.len()],
            took: Some(Duration::ZERO),
            ..Self::parked()
        };
        state.set_rows(rows);
        state
    }

    /// The inspector prepared by `i`, once its worker is done.
    pub(crate) fn take_ready(&mut self) -> Option<InspectorState> {
        self.ready.take()
    }

    fn results(&self, row: usize) -> &[CaseRun] {
        match self.rows.get(row) {
            Some((_, RowState::Done(FileOutcome::Ran(results)))) => results,
            _ => &[],
        }
    }

    /// The cases of `row` that the search and status filter keep. Words that
    /// all match the file's own path keep every case in it.
    pub(crate) fn visible_cases(&self, row: usize) -> Vec<usize> {
        self.kept_cases(row, &self.filter.words()).collect()
    }

    fn kept_cases<'a>(&'a self, row: usize, words: &'a Words) -> impl Iterator<Item = usize> + 'a {
        let name = self.names.get(row).map_or("", String::as_str);
        let whole_file = words.found_in(name);
        self.results(row)
            .iter()
            .enumerate()
            .filter(|(_, case)| match self.show {
                Show::All => true,
                Show::Problems => case.outcome.is_err(),
                Show::Passed => case.outcome.is_ok(),
                Show::Untested => false,
            })
            .filter(move |(index, case)| {
                whole_file || {
                    let category = self.category(row, *index).unwrap_or_default();
                    words.found_in(&format!("{name} {category} {}", case.name))
                }
            })
            .map(|(index, _)| index)
    }

    /// The category of an oracle world's plot.
    fn category(&self, row: usize, case: usize) -> Option<&str> {
        let groups = self.groups.get(&self.rows.get(row)?.0)?;
        let name = &self.results(row).get(case)?.name;
        groups.get(name).map(String::as_str)
    }

    fn row_visible(&self, row: usize) -> bool {
        self.keeps_row(row, &self.filter.words())
    }

    fn keeps_row(&self, row: usize, words: &Words) -> bool {
        let Some((_, state)) = self.rows.get(row) else {
            return false;
        };
        if matches!(state, RowState::Done(FileOutcome::Ran(cases)) if !cases.is_empty()) {
            return self.kept_cases(row, words).next().is_some();
        }
        let shown = match state {
            RowState::Done(FileOutcome::Broken(_)) => {
                matches!(self.show, Show::All | Show::Problems)
            }
            RowState::Done(FileOutcome::Unported) => {
                matches!(self.show, Show::All | Show::Untested)
            }
            _ => self.show == Show::All,
        };
        shown && words.found_in(&self.names[row])
    }

    pub(crate) fn visible_rows(&self) -> Vec<usize> {
        let words = self.filter.words();
        (0..self.rows.len())
            .filter(|row| self.keeps_row(*row, &words))
            .collect()
    }

    /// The row whose report is on screen: open, and not filtered away.
    pub(crate) fn open_row(&self) -> Option<usize> {
        self.expanded.filter(|row| self.row_visible(*row))
    }

    /// Keep the cursors on something that is listed.
    fn settle(&mut self) {
        let nearest = |visible: &[usize], at: usize| {
            visible
                .iter()
                .copied()
                .find(|i| *i >= at)
                .or(visible.last().copied())
        };
        if let Some(row) = nearest(&self.visible_rows(), self.cursor) {
            self.cursor = row;
        }
        if let Some(open) = self.open_row() {
            if let Some(case) = nearest(&self.visible_cases(open), self.case_cursor) {
                if case != self.case_cursor {
                    self.case_cursor = case;
                    self.report_scroll = 0;
                }
            }
        }
    }

    fn has_report(&self, row: usize) -> bool {
        matches!(
            self.rows.get(row),
            Some((
                _,
                RowState::Done(FileOutcome::Ran(_) | FileOutcome::Broken(_))
            ))
        )
    }

    /// The case a report opens on: the first problem, or the first case.
    fn first_case(&self, row: usize) -> usize {
        let cases = self.visible_cases(row);
        let results = self.results(row);
        cases
            .iter()
            .copied()
            .find(|i| results[*i].outcome.is_err())
            .or(cases.first().copied())
            .unwrap_or(0)
    }

    fn open_report(&mut self, row: usize) {
        if !self.has_report(row) {
            return;
        }
        let case = self.first_case(row);
        self.cursor = row;
        self.expanded = Some(row);
        self.select_case(case);
    }

    fn close_report(&mut self) {
        self.expanded = None;
        self.select_case(0);
    }

    fn select_case(&mut self, case: usize) {
        self.case_cursor = case;
        self.report_scroll = 0;
    }

    /// Whether Esc still has something to close here before it means "back".
    pub(crate) fn esc_has_work(&self) -> bool {
        self.filter.typing
            || self.open_row().is_some()
            || self.filter.is_active()
            || self.show != Show::All
    }

    /// Move through whatever the arrows are driving: the open report's cases
    /// when it has several, its text when it has one, the files otherwise.
    fn move_by(&mut self, delta: isize) {
        let step = |visible: &[usize], at: usize| {
            let here = visible.iter().position(|i| *i >= at).unwrap_or(0);
            visible
                .get(
                    here.saturating_add_signed(delta)
                        .min(visible.len().max(1) - 1),
                )
                .copied()
        };
        match self.open_row() {
            Some(row) if self.results(row).len() > 1 => {
                if let Some(case) = step(&self.visible_cases(row), self.case_cursor) {
                    if case != self.case_cursor {
                        self.select_case(case);
                    }
                }
            }
            Some(_) => self.scroll_report(delta),
            None => {
                if let Some(row) = step(&self.visible_rows(), self.cursor) {
                    self.cursor = row;
                }
            }
        }
    }

    fn scroll_report(&mut self, delta: isize) {
        // The upper end is clamped against the content when it is drawn.
        self.report_scroll = (self.report_scroll as isize + delta).clamp(0, 60_000) as u16;
    }

    /// Every listed problem in order. A file that could not run at all counts
    /// as one, placed before any case it might have had.
    fn problems(&self) -> Vec<(usize, Option<usize>)> {
        let mut out = Vec::new();
        for row in self.visible_rows() {
            if matches!(self.rows[row].1, RowState::Done(FileOutcome::Broken(_))) {
                out.push((row, None));
            }
            let results = self.results(row);
            out.extend(
                self.visible_cases(row)
                    .into_iter()
                    .filter(|case| results[*case].outcome.is_err())
                    .map(|case| (row, Some(case))),
            );
        }
        out
    }

    /// Every listed case in order, with the files that never got that far.
    fn stops(&self) -> Vec<(usize, Option<usize>)> {
        let mut out = Vec::new();
        for row in self.visible_rows() {
            if matches!(self.rows[row].1, RowState::Done(FileOutcome::Broken(_))) {
                out.push((row, None));
            }
            out.extend(self.visible_cases(row).into_iter().map(|c| (row, Some(c))));
        }
        out
    }

    /// The nearest of `stops` past the selection, and whether reaching it
    /// meant going round the end.
    fn nearest_stop(
        &self,
        stops: &[(usize, Option<usize>)],
        forward: bool,
    ) -> Option<((usize, Option<usize>), bool)> {
        let rank = |row: usize, case: Option<usize>| (row, case.map_or(1, |c| c + 1));
        // With the report closed the cursor sits before everything in its
        // row, so the row's own first stop is the next one.
        let here = match self.open_row() {
            Some(row) => rank(row, Some(self.case_cursor)),
            None => (self.cursor, 0),
        };
        let ahead = if forward {
            stops.iter().find(|(r, c)| rank(*r, *c) > here)
        } else {
            stops.iter().rev().find(|(r, c)| rank(*r, *c) < here)
        };
        let end = if forward { stops.first() } else { stops.last() };
        ahead
            .map(|stop| (*stop, false))
            .or(end.map(|stop| (*stop, true)))
    }

    fn go_to(&mut self, (row, case): (usize, Option<usize>)) {
        self.cursor = row;
        self.expanded = Some(row);
        self.select_case(case.unwrap_or(0));
    }

    /// `n` / `p`: the next or previous case whatever file it is in.
    fn jump_to_case(&mut self, forward: bool) {
        let stops = self.stops();
        let Some((target, wrapped)) = self.nearest_stop(&stops, forward) else {
            self.notice = Some("nothing to step through yet".into());
            return;
        };
        let place = stops.iter().position(|s| *s == target).unwrap_or(0) + 1;
        self.notice = Some(format!(
            "case {place} of {}{}",
            stops.len(),
            if wrapped { ", wrapped" } else { "" }
        ));
        self.go_to(target);
    }

    /// `c` / `C`: the start of the next or previous category, wrapping at the
    /// ends. In an open oracle world those are its plots' categories;
    /// anywhere else, the folders the files are in.
    fn jump_to_category(&mut self, forward: bool) {
        let world = self
            .open_row()
            .filter(|row| self.groups.contains_key(&self.rows[*row].0));
        // Where each category starts, and which of them holds the selection.
        let mut starts: Vec<(String, usize)> = Vec::new();
        let mut here = 0;
        let (stops, at) = match world {
            Some(row) => (self.visible_cases(row), self.case_cursor),
            None => (self.visible_rows(), self.cursor),
        };
        for stop in stops {
            let name = match world {
                Some(row) => heading(self.category(row, stop)).to_string(),
                None => folder(&self.rows[stop].0),
            };
            if starts.last().is_none_or(|(last, _)| *last != name) {
                starts.push((name, stop));
            }
            if stop <= at {
                here = starts.len() - 1;
            }
        }
        if starts.len() < 2 {
            self.notice = Some(if world.is_some() {
                "only one category listed".into()
            } else {
                "only one folder listed".into()
            });
            return;
        }
        let step = if forward { 1 } else { starts.len() - 1 };
        let next = (here + step) % starts.len();
        let (name, stop) = &starts[next];
        self.notice = Some(format!("{name} · {} of {}", next + 1, starts.len()));
        let stop = *stop;
        if world.is_some() {
            self.select_case(stop);
        } else {
            self.show_file(stop);
        }
    }

    /// `f` / `F`: open the next or previous failure, wrapping at the ends.
    fn jump_to_problem(&mut self, forward: bool) {
        let problems = self.problems();
        let Some((target, wrapped)) = self.nearest_stop(&problems, forward) else {
            self.notice = Some(if self.is_busy() {
                "no failures so far".into()
            } else if self.filter.is_active() || self.show != Show::All {
                "no failures under this filter".into()
            } else {
                "no failures".into()
            });
            return;
        };
        let place = problems.iter().position(|p| *p == target).unwrap_or(0) + 1;
        self.notice = Some(format!(
            "problem {place} of {}{}",
            problems.len(),
            if wrapped { ", wrapped" } else { "" }
        ));
        self.go_to(target);
    }

    /// Select another file, with an open report following along.
    fn show_file(&mut self, row: usize) {
        let was_open = self.open_row().is_some();
        self.cursor = row;
        if was_open {
            self.close_report();
            self.open_report(row);
        }
    }

    /// `[` / `]`: the file above or below.
    fn step_file(&mut self, forward: bool) {
        let visible = self.visible_rows();
        let next = if forward {
            visible.iter().find(|r| **r > self.cursor)
        } else {
            visible.iter().rev().find(|r| **r < self.cursor)
        };
        if let Some(&row) = next {
            self.show_file(row);
        }
    }

    /// The case a key acts on: the selected one of an open report, or the one
    /// `enter` would open it on.
    fn current_case(&self) -> Option<&CaseRun> {
        let case = match self.open_row() {
            Some(_) => self.case_cursor,
            None => self.first_case(self.cursor),
        };
        self.results(self.cursor).get(case)
    }

    /// `r`: render the selected case in 3D, tick by tick, to a file. Never
    /// automatic: it runs the case again and keeps the GPU busy for a while.
    fn render(&mut self) {
        let asked = self.render_target();
        let (path, case) = match asked {
            Ok(target) => target,
            Err(why) => {
                self.notice = Some(why);
                return;
            }
        };
        let root = self.roots.get(self.cursor).cloned().unwrap_or_default();
        let started = render_command(&root, &path, &case, self.specs.as_deref())
            .and_then(|command| spawn_render(command, case.clone()));
        match started {
            Ok((child, receiver)) => self.begin_render(path, case, receiver, Some(child)),
            Err(why) => self.render_failed = Some((path, case, why)),
        }
    }

    /// What `r` would render now, or why it would not.
    fn render_target(&self) -> Result<(PathBuf, String), String> {
        if let Some(job) = &self.rendering {
            return Err(format!("still rendering {}", job.case));
        }
        let Some((path, state)) = self.rows.get(self.cursor) else {
            return Err("nothing to render".into());
        };
        match state {
            RowState::Pending | RowState::Running => return Err(NOT_FINISHED.into()),
            RowState::Done(FileOutcome::Broken(_)) => {
                return Err("this file never ran, so there is nothing to render".into());
            }
            RowState::Done(FileOutcome::Unported) => {
                return Err("no test in this file; i shows it in 3D".into());
            }
            RowState::Done(FileOutcome::Ran(_)) => {}
        }
        if self.open_row().is_none() && is_anvil_world(path) {
            return Err("open the world with enter, then pick a plot".into());
        }
        let case = self.current_case().ok_or("nothing to render")?;
        if never_ran(case) {
            return Err("this never ran, so there is nothing to render".into());
        }
        if let Some(file) = &case.render_path {
            return Err(format!("already rendered: {}", display_path(file)));
        }
        Ok((path.clone(), case.name.clone()))
    }

    /// Note a render under way, whose result will arrive on `receiver`.
    pub(crate) fn begin_render(
        &mut self,
        path: PathBuf,
        case: String,
        receiver: mpsc::Receiver<Rendered>,
        child: Option<Child>,
    ) {
        self.render_failed = None;
        self.rendering = Some(RenderJob {
            path,
            case,
            started: Instant::now(),
            receiver,
            child,
        });
    }

    fn absorb_render(&mut self, rendered: Rendered) {
        let Some(mut job) = self.rendering.take() else {
            return;
        };
        let (path, case) = (std::mem::take(&mut job.path), std::mem::take(&mut job.case));
        match rendered {
            Ok(files) => {
                let row = self.rows.iter_mut().find(|(at, _)| *at == path);
                // The tests may have been run again meanwhile, and then the
                // picture still shows the case it is filed under.
                if let Some((_, RowState::Done(FileOutcome::Ran(cases)))) = row {
                    for (name, file) in files {
                        if let Some(case) = cases.iter_mut().find(|case| case.name == name) {
                            case.render_path = Some(file);
                        }
                    }
                }
                self.notice = Some(format!("rendered {case}"));
            }
            Err(why) => {
                self.notice = Some(format!("could not render {case}"));
                self.render_failed = Some((path, case, why));
            }
        }
    }

    /// The report's line about a case's 3D render: how to get one, how it is
    /// going, or where it is.
    fn render_line(&self, row: usize, case: usize) -> Option<Line<'static>> {
        let path = &self.rows.get(row)?.0;
        let case = self.results(row).get(case)?;
        if never_ran(case) {
            return None;
        }
        if let Some(file) = &case.render_path {
            return Some(Line::from(vec![
                Span::styled("▣ 3D render  ", theme::accent()),
                Span::styled(display_path(file), theme::text()),
            ]));
        }
        let is_it = |p: &Path, name: &str| p == path && name == case.name;
        if let Some(job) = self.rendering.as_ref().filter(|j| is_it(&j.path, &j.case)) {
            return Some(Line::styled(
                format!(
                    "{} rendering in 3D… {}",
                    spinner(self.step),
                    duration(job.started.elapsed())
                ),
                theme::warn(),
            ));
        }
        if let Some((.., why)) = self.render_failed.as_ref().filter(|f| is_it(&f.0, &f.1)) {
            return Some(Line::from(vec![
                Span::styled("! 3D render failed  ", theme::broken()),
                Span::styled(format!("{why} · r tries again"), theme::muted()),
            ]));
        }
        Some(Line::styled("▢ r renders this in 3D", theme::muted()))
    }

    /// `i`: prepare an inspector on a worker, since a big file or a world scan
    /// must not freeze the frame.
    fn inspect(&mut self) {
        let Some((path, _)) = self.rows.get(self.cursor) else {
            return;
        };
        let path = path.clone();
        let last_run = self.current_case().map(copy_run);
        let plot = if is_anvil_world(&path) {
            let plot = self
                .open_row()
                .and_then(|row| self.results(row).get(self.case_cursor));
            let Some(plot) = plot else {
                self.notice = Some("open the world with enter, then pick a plot".into());
                return;
            };
            Some(plot.name.clone())
        } else {
            None
        };
        let (sender, receiver) = mpsc::channel();
        self.opening = Some(receiver);
        self.notice = Some("opening…".into());
        std::thread::spawn(move || {
            let opened = match plot {
                Some(name) => InspectorState::for_plot(&path, &name),
                None => crate::model::gather(&path).map(InspectorState::new),
            };
            let _ = sender.send(opened.map(|mut state| {
                state.from_tests = true;
                if let Some(run) = last_run {
                    state.show_run(run);
                }
                state
            }));
        });
    }

    /// A left click: on a file, select it, or open the already-selected one;
    /// on a case, select it.
    pub(crate) fn click(&mut self, x: u16, y: u16) -> Transition {
        let row_at = |hit: Option<(Rect, usize)>| {
            let (area, offset) = hit?;
            let inside = x > area.x
                && x + 1 < area.x + area.width
                && y > area.y
                && y + 1 < area.y + area.height;
            inside.then(|| offset + usize::from(y - area.y - 1))
        };
        if let (Some(at), Some(open)) = (row_at(self.hit_cases), self.open_row()) {
            // A click on a heading picks the first case under it.
            let case = self.case_lines.iter().skip(at).find_map(|line| *line);
            if let Some(case) = case.filter(|_| at < self.case_lines.len()) {
                if self.visible_cases(open).contains(&case) {
                    self.select_case(case);
                }
            }
        } else if let Some(row) =
            row_at(self.hit_rows).and_then(|at| self.visible_rows().get(at).copied())
        {
            if self.cursor == row {
                return self.on_key(KeyCode::Enter);
            }
            self.show_file(row);
        }
        Transition::Stay
    }

    /// A wheel step over the report scrolls it; `false` when it was elsewhere.
    pub(crate) fn scroll_report_at(&mut self, x: u16, y: u16, up: bool) -> bool {
        let over = self
            .hit_report
            .is_some_and(|area| area.contains((x, y).into()));
        if over {
            self.scroll_report(if up { -3 } else { 3 });
        }
        over
    }

    pub(crate) fn on_key(&mut self, key: KeyCode) -> Transition {
        self.notice = None;
        if self.filter.typing && self.filter.on_key(key) {
            self.settle();
            return Transition::Stay;
        }
        let page = self.page.max(2) as isize - 1;
        match key {
            // One layer at a time. Leaving the screen entirely is the app's
            // job — it restores whatever the user tabbed in from.
            KeyCode::Esc => {
                if self.open_row().is_some() {
                    self.close_report();
                } else {
                    self.filter.clear();
                    self.show = Show::All;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => self.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_by(1),
            KeyCode::Char('K') => self.move_by(-page),
            KeyCode::Char('J') => self.move_by(page),
            KeyCode::PageUp if self.open_row().is_some() => self.scroll_report(-20),
            KeyCode::PageDown if self.open_row().is_some() => self.scroll_report(20),
            KeyCode::PageUp => self.move_by(-page),
            KeyCode::PageDown => self.move_by(page),
            KeyCode::Home | KeyCode::Char('g') => self.move_by(-(isize::MAX / 2)),
            KeyCode::End | KeyCode::Char('G') => self.move_by(isize::MAX / 2),
            KeyCode::Enter => {
                if self.open_row() == Some(self.cursor) {
                    self.close_report();
                } else if self.has_report(self.cursor) {
                    self.open_report(self.cursor);
                } else {
                    self.notice = match self.rows.get(self.cursor) {
                        Some((_, RowState::Done(_))) => {
                            Some("no test in this file; i inspects it".into())
                        }
                        Some(_) => Some(NOT_FINISHED.into()),
                        None => None,
                    };
                }
            }
            KeyCode::Char('/') => self.filter.typing = true,
            KeyCode::Char('s') => {
                self.show = self.show.next();
                self.settle();
            }
            KeyCode::Char('f') => self.jump_to_problem(true),
            KeyCode::Char('F') => self.jump_to_problem(false),
            KeyCode::Char('e') => {
                self.show_events = !self.show_events;
                self.report_scroll = 0;
            }
            KeyCode::Char('[') => self.step_file(false),
            KeyCode::Char(']') => self.step_file(true),
            KeyCode::Char('n') => self.jump_to_case(true),
            KeyCode::Char('p') => self.jump_to_case(false),
            KeyCode::Char('c') => self.jump_to_category(true),
            KeyCode::Char('C') => self.jump_to_category(false),
            KeyCode::Char('i') => self.inspect(),
            KeyCode::Char('r') => self.render(),
            KeyCode::Char('a') => self.start(),
            KeyCode::Char('R') => self.rerun_selected(),
            _ => {}
        }
        Transition::Stay
    }

    pub(crate) fn hints(&self) -> Vec<(&'static str, &'static str)> {
        if self.open_row().is_some() {
            vec![
                ("↑↓ J K", "case"),
                ("f", "next failure"),
                ("c", "category"),
                ("r", "render 3D"),
                ("e", "events"),
                ("i", "inspect"),
                ("pgdn", "scroll"),
                ("esc", "close"),
            ]
        } else {
            vec![
                ("enter", "report"),
                ("f", "next failure"),
                ("/", "filter"),
                ("s", "status"),
                ("c", "folder"),
                ("a", "run again"),
                ("esc", "back"),
                ("q", "quit"),
            ]
        }
    }

    pub(crate) fn tally(&self) -> Tally {
        let mut tally = Tally::default();
        for (_, row) in &self.rows {
            match row {
                RowState::Pending | RowState::Running => tally.pending += 1,
                RowState::Done(FileOutcome::Unported) => tally.untested += 1,
                RowState::Done(FileOutcome::Broken(_)) => tally.broken += 1,
                RowState::Done(FileOutcome::Ran(results)) => {
                    for case in results {
                        match &case.outcome {
                            Ok(()) => tally.pass += 1,
                            Err(_) if never_ran(case) => tally.broken += 1,
                            Err(_) => tally.fail += 1,
                        }
                    }
                }
            }
        }
        tally
    }
}

fn run_files(files: Vec<(PathBuf, PathBuf)>, options: &Options, sender: &mpsc::Sender<UiEvent>) {
    for (root, file) in files {
        // A dropped receiver means the UI moved on; stopping is correct.
        if sender.send(UiEvent::Started(file.clone())).is_err() {
            return;
        }
        let outcome = if is_anvil_world(&file) {
            match caught(|| run_world(&file, sender)) {
                Some(outcome) => outcome,
                None => return,
            }
        } else {
            run_file_caught(&root, &file, options)
        };
        if sender.send(UiEvent::Done(file, outcome)).is_err() {
            return;
        }
    }
}

/// A panic outside any one plot breaks the world, not the screen.
fn caught(run: impl FnOnce() -> Option<FileOutcome>) -> Option<FileOutcome> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
        .unwrap_or_else(|_| Some(FileOutcome::Broken("the harness panicked".into())))
}

/// The answer to asking for a report or a render before there is one.
const NOT_FINISHED: &str = "not finished yet";

/// Run an oracle world, reporting before every plot: a few hundred of them
/// take half a minute, and the runner the command line uses says nothing until
/// they are all done. `None` when nobody is listening any more.
fn run_world(world: &Path, sender: &mpsc::Sender<UiEvent>) -> Option<FileOutcome> {
    match scan(world) {
        Ok(scanned) => run_plots(world, &scanned, sender),
        Err(why) => Some(FileOutcome::Broken(why)),
    }
}

/// The outcome has to be the one `run_file_caught` would give; a test holds
/// the two together.
pub(crate) fn run_plots(
    world: &Path,
    scanned: &Scan,
    sender: &mpsc::Sender<UiEvent>,
) -> Option<FileOutcome> {
    let grouped = UiEvent::Grouped(world.to_path_buf(), categories(&scanned.plots));
    sender.send(grouped).ok()?;
    let truth = Truth::load(world).ok().flatten();
    let fallback = format!("data-version-{}", scanned.data_version);
    let version = truth
        .as_ref()
        .map_or((fallback.as_str(), scanned.data_version), |truth| {
            (truth.mc_version.as_str(), truth.data_version)
        });
    let refused = |name: String, why: String| CaseRun {
        name,
        ticks: 0,
        wall: Duration::ZERO,
        outcome: Err(why),
        render_path: None,
    };
    let mut cases: Vec<CaseRun> = scanned
        .broken
        .iter()
        .map(|([x, y, z], why)| refused(format!("chest@{x},{y},{z}"), why.clone()))
        .collect();
    for (done, plot) in scanned.plots.iter().enumerate() {
        let progress = Progress {
            done,
            total: scanned.plots.len(),
            plot: plot.spec.id.clone(),
        };
        let event = UiEvent::Progress(world.to_path_buf(), progress);
        sender.send(event).ok()?;
        let started = Instant::now();
        let outcome = match run_plot(plot, Engine::Interpreted, version) {
            Outcome::Pass(_) => Ok(()),
            Outcome::Fail(_, why) => Err(why),
            Outcome::Unsupported(why) => {
                cases.push(refused(plot.spec.id.clone(), why));
                continue;
            }
        };
        cases.push(CaseRun {
            name: plot.spec.case.name.clone(),
            ticks: plot.spec.horizon,
            wall: started.elapsed(),
            outcome,
            render_path: None,
        });
    }
    Some(if cases.is_empty() {
        FileOutcome::Unported
    } else {
        FileOutcome::Ran(cases)
    })
}

/// The category of every plot in a world, under both names a case may have:
/// the plot's own, and the id a refused plot is reported by.
fn categories(plots: &[Plot]) -> HashMap<String, String> {
    plots
        .iter()
        .flat_map(|plot| {
            let spec = &plot.spec;
            [&spec.id, &spec.case.name].map(|name| (name.clone(), spec.category.clone()))
        })
        .collect()
}

/// Where a category comes in the world's own order; what has none goes last.
fn category_rank(category: Option<&String>) -> (usize, String) {
    let name = category.cloned().unwrap_or_default();
    let known = CATEGORIES.iter().position(|(id, ..)| *id == name);
    let rank = known.unwrap_or(CATEGORIES.len() + usize::from(name.is_empty()));
    (rank, name)
}

/// A category as people read it.
fn heading(category: Option<&str>) -> &str {
    let Some(category) = category else {
        return "Uncategorised";
    };
    CATEGORIES
        .iter()
        .find(|(id, ..)| *id == category)
        .map_or(category, |(_, _, heading)| heading)
}

fn folder(path: &Path) -> String {
    let folder = path.parent().map(display_path).unwrap_or_default();
    if folder.is_empty() {
        ".".into()
    } else {
        folder
    }
}

fn copy_run(case: &CaseRun) -> CaseRun {
    CaseRun {
        name: case.name.clone(),
        ticks: case.ticks,
        wall: case.wall,
        outcome: case.outcome.clone(),
        render_path: case.render_path.clone(),
    }
}

/// Where a file's renders go. Named after the whole path, because two files
/// called `door.schem` must not overwrite each other's.
#[cfg(feature = "render")]
fn render_dir(path: &Path) -> PathBuf {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    path.canonicalize()
        .unwrap_or_else(|_| path.to_path_buf())
        .hash(&mut hasher);
    std::env::temp_dir()
        .join("nucleation-renders")
        .join(format!("{:016x}", hasher.finish()))
}

/// The command that renders `case`: this same program's `test --render`. A
/// process of its own because the mesher prints its warnings to the terminal,
/// which here is a screen being drawn on; and so that leaving can stop it.
#[cfg(feature = "render")]
fn render_command(
    root: &Path,
    path: &Path,
    case: &str,
    specs: Option<&Path>,
) -> Result<std::process::Command, String> {
    let program = std::env::current_exe().map_err(|e| format!("finding this program: {e}"))?;
    let mut command = std::process::Command::new(program);
    command
        .args(["test", "--json", "--overlay", "--render"])
        .arg(render_dir(path))
        // Only a world looks at the filter, and picks its plots by it. Of a
        // file with several cases, all are rendered.
        .args(["--filter", case]);
    if let Some(specs) = specs {
        // Named directly, a file counts as lying at the root of its run.
        let below = path.strip_prefix(root).ok().and_then(Path::parent);
        command
            .arg("--specs")
            .arg(specs.join(below.unwrap_or(Path::new(""))));
    }
    if let Some(pack) = crate::commands::pack::discover_pack() {
        command.arg("--pack").arg(pack);
    }
    command.arg("--path").arg(path);
    Ok(command)
}

#[cfg(not(feature = "render"))]
fn render_command(
    _: &Path,
    _: &Path,
    _: &str,
    _: Option<&Path>,
) -> Result<std::process::Command, String> {
    Err("this build of nucleation has no renderer".into())
}

/// Start `command`, and a thread that reports what it came to about `case`.
fn spawn_render(
    mut command: std::process::Command,
    case: String,
) -> Result<(Child, mpsc::Receiver<Rendered>), String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("starting the renderer: {e}"))?;
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        // Both at once: a pipe left unread fills up and stalls the writer.
        let err = std::thread::spawn(move || read_all(err));
        let out = read_all(out);
        let err = err.join().unwrap_or_default();
        let _ = sender.send(read_render(&case, &out, &err));
    });
    Ok((child, receiver))
}

fn read_all(pipe: Option<impl std::io::Read>) -> String {
    let mut bytes = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// What `test --json --render` said: a file for each case it rendered, or why
/// there is none for `case`.
pub(crate) fn read_render(case: &str, out: &str, err: &str) -> Rendered {
    let report: serde_json::Value = serde_json::from_str(out).unwrap_or_default();
    let list = |value: &serde_json::Value| value.as_array().cloned().unwrap_or_default();
    let files: Vec<(String, PathBuf)> = list(&report["files"])
        .iter()
        .flat_map(|file| list(&file["cases"]))
        .filter_map(|case| {
            let name = case["name"].as_str()?.to_string();
            Some((name, case["render"].as_str()?.into()))
        })
        .collect();
    if files.iter().any(|(name, _)| name == case) {
        return Ok(files);
    }
    // The mesher's own "Warning:" lines are about blocks it drew plainly.
    let why = err
        .lines()
        .rfind(|line| line.starts_with("render warning"))
        .or_else(|| err.lines().rfind(|line| !line.starts_with("Warning:")))
        .filter(|line| !line.trim().is_empty());
    Err(match why {
        Some(line) => line
            .strip_prefix("render warning ")
            .unwrap_or(line)
            .to_string(),
        // What the runner does with a structure it cannot convert.
        None => "the renderer cannot read this structure".into(),
    })
}

/// A status in words as well as colour: red and green alone tell a
/// colour-blind reader nothing.
fn badge(row: &RowState, step: usize) -> Span<'static> {
    match row {
        RowState::Pending => Span::styled("· queued  ", theme::muted()),
        RowState::Running => Span::styled(format!("{} running ", spinner(step)), theme::warn()),
        RowState::Done(FileOutcome::Unported) => Span::styled("∅ no test ", theme::muted()),
        RowState::Done(FileOutcome::Broken(_)) => Span::styled("! BROKEN  ", bold(theme::broken())),
        RowState::Done(FileOutcome::Ran(cases)) => {
            if cases.iter().all(|c| c.outcome.is_ok()) {
                Span::styled("✓ PASS    ", bold(theme::pass()))
            } else if cases.iter().all(|c| c.outcome.is_ok() || never_ran(c)) {
                Span::styled("! BROKEN  ", bold(theme::broken()))
            } else {
                Span::styled("✗ FAIL    ", bold(theme::fail()))
            }
        }
    }
}

fn case_glyph(case: &CaseRun) -> Span<'static> {
    match &case.outcome {
        Ok(()) => Span::styled("✓ ", theme::pass()),
        Err(_) if never_ran(case) => Span::styled("! ", theme::broken()),
        Err(_) => Span::styled("✗ ", theme::fail()),
    }
}

fn bold(style: Style) -> Style {
    style.add_modifier(Modifier::BOLD)
}

/// One case's report as styled lines: a verdict, then each finding, with
/// `expected … got …` split into a diff. `width` is the room it will have.
pub(crate) fn case_report(case: &CaseRun, show_events: bool, width: u16) -> Vec<Line<'static>> {
    let (verdict, style) = match &case.outcome {
        Ok(()) => ("✓ passed", theme::pass()),
        Err(_) if never_ran(case) => ("! could not run", theme::broken()),
        Err(_) => ("✗ failed", theme::fail()),
    };
    let mut head = vec![Span::styled(verdict, bold(style))];
    if !never_ran(case) {
        head.push(Span::styled(
            format!("  {} ticks · {}", case.ticks, duration(case.wall)),
            theme::muted(),
        ));
    }
    let mut lines = vec![
        Line::styled(case.name.clone(), bold(theme::text())),
        Line::from(head),
    ];
    if let Err(report) = &case.outcome {
        lines.push(Line::default());
        lines.extend(report_lines(report, &case.name, show_events, width));
    }
    lines
}

/// Every finding opens with a label the pane's title already shows. Return
/// what follows it, or `None` for a line that continues the finding above.
fn finding<'a>(line: &'a str, case: &str) -> Option<&'a str> {
    if line.starts_with(' ') {
        return None;
    }
    if let Some(rest) = line.strip_prefix(case).and_then(|r| r.strip_prefix(':')) {
        return Some(rest.trim_start());
    }
    // A plot's findings are labelled by its id rather than its case's name.
    [": tick ", ": event log, "]
        .iter()
        .filter_map(|mark| line.find(mark))
        .min()
        .map(|at| &line[at + 2..])
}

/// `Pos { x: 1, y: 2, z: 3 }` → `(1, 2, 3)`.
fn short_positions(line: &str) -> String {
    if !line.contains("Pos { x: ") {
        return line.to_string();
    }
    line.replace("Pos { x: ", "(")
        .replace(", y: ", ", ")
        .replace(", z: ", ", ")
        .replace(" }", ")")
}

/// The narrowest report that gives each side of a diff a column of its own.
/// Below it the two sides go one over the other.
const SIDE_BY_SIDE: u16 = 56;

pub(crate) fn report_lines(
    report: &str,
    case: &str,
    show_events: bool,
    width: u16,
) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut in_events = false;
    // Whether the diff above already named the two columns.
    let mut headed = false;
    for raw in report.lines() {
        let raw = short_positions(raw);
        let unlabelled = finding(&raw, case);
        let line = unlabelled.unwrap_or(&raw);
        if line.starts_with("event log, ") && unlabelled.is_some() {
            in_events = true;
            if !out.is_empty() {
                out.push(Line::default());
            }
            let (mark, tail) = if show_events {
                ("▾ ", "")
            } else {
                ("▸ ", " — e unfolds")
            };
            out.push(Line::from(vec![
                Span::styled(mark, theme::accent()),
                Span::styled(line.trim_end_matches(':').to_string(), theme::accent()),
                Span::styled(tail, theme::muted()),
            ]));
            continue;
        }
        if unlabelled.is_some() {
            in_events = false;
            headed = false;
        }
        if in_events {
            if show_events {
                out.push(event_line(line));
            }
            continue;
        }
        match split_expectation(line) {
            Some((place, want, got)) => {
                if !place.is_empty() {
                    out.push(Line::styled(place.to_string(), theme::text()));
                }
                if width >= SIDE_BY_SIDE {
                    if !std::mem::replace(&mut headed, true) {
                        out.push(columns(
                            vec![Span::styled("− expected", bold(theme::pass()))],
                            vec![Span::styled("+ got", bold(theme::fail()))],
                            width,
                        ));
                    }
                    out.extend(side_by_side(want, got, width));
                } else {
                    let mut wanted = vec![Span::styled("  − want ", theme::pass())];
                    wanted.extend(state_spans(want, got, Side::Want));
                    let mut found = vec![Span::styled("  + got  ", theme::fail())];
                    found.extend(state_spans(got, want, Side::Got));
                    out.push(Line::from(wanted));
                    out.push(Line::from(found));
                }
            }
            None if unlabelled.is_some() => {
                out.push(Line::styled(line.to_string(), bold(theme::warn())));
            }
            None => out.push(Line::styled(line.to_string(), theme::text())),
        }
    }
    out
}

/// The cells each column of a side-by-side diff has, either side of ` │ `.
fn column_widths(width: u16) -> (usize, usize) {
    let room = usize::from(width).saturating_sub(5);
    (room / 2, room - room / 2)
}

fn columns(left: Vec<Span<'static>>, right: Vec<Span<'static>>, width: u16) -> Line<'static> {
    let used: usize = left.iter().map(Span::width).sum();
    let pad = column_widths(width).0.saturating_sub(used);
    let mut spans = vec![Span::raw("  ")];
    spans.extend(left);
    spans.push(Span::styled(
        format!("{} │ ", " ".repeat(pad)),
        theme::muted(),
    ));
    spans.extend(right);
    Line::from(spans)
}

/// Both states across the pane, each wrapped inside its own column.
fn side_by_side(want: &str, got: &str, width: u16) -> Vec<Line<'static>> {
    // Every vanilla block has the same namespace; a mod's says something.
    let short = |state: &str| -> String {
        state
            .strip_prefix("minecraft:")
            .unwrap_or(state)
            .to_string()
    };
    let (want, got) = (short(want), short(got));
    let (left, right) = column_widths(width);
    let mut wanted = flow(state_spans(&want, &got, Side::Want), left).into_iter();
    let mut found = flow(state_spans(&got, &want, Side::Got), right).into_iter();
    let mut out = Vec::new();
    loop {
        match (wanted.next(), found.next()) {
            (None, None) => return out,
            (l, r) => out.push(columns(l.unwrap_or_default(), r.unwrap_or_default(), width)),
        }
    }
}

/// Lay spans out in rows of `width` cells, breaking between them so that a
/// property stays in one piece, and inside one only when it has to.
fn flow(spans: Vec<Span<'static>>, width: usize) -> Vec<Vec<Span<'static>>> {
    const INDENT: &str = "  ";
    let mut rows: Vec<Vec<Span<'static>>> = vec![Vec::new()];
    let mut used = 0;
    for span in spans {
        // Punctuation belongs to what it follows; leave it a cell.
        let tail = usize::from(!matches!(span.content.as_ref(), "," | "]" | "["));
        if used + span.width() + tail > width && used > INDENT.len() {
            rows.push(vec![Span::raw(INDENT)]);
            used = INDENT.len();
        }
        if used + span.width() <= width {
            used += span.width();
            rows.last_mut().expect("never empty").push(span);
            continue;
        }
        let room = width.saturating_sub(INDENT.len()).max(1) as u16;
        for (index, piece) in wrap_lines(vec![Line::from(span)], room)
            .into_iter()
            .enumerate()
        {
            if index > 0 {
                rows.push(vec![Span::raw(INDENT)]);
                used = INDENT.len();
            }
            used += piece.width();
            rows.last_mut().expect("never empty").extend(piece.spans);
        }
    }
    rows
}

/// `…: expected A, got B` → `(…, A, B)`.
fn split_expectation(line: &str) -> Option<(&str, &str, &str)> {
    let at = line.find("expected ")?;
    let (want, got) = line[at + "expected ".len()..].split_once(", got ")?;
    let place = line[..at].trim().trim_end_matches(':');
    Some((place, want, got))
}

/// `  tick 4: Pos { … }: a -> b`.
fn event_line(line: &str) -> Line<'static> {
    let parts = line.split_once(" -> ").and_then(|(head, to)| {
        head.rsplit_once(": ")
            .map(|(place, from)| (place, from, to))
    });
    match parts {
        Some((place, from, to)) => Line::from(vec![
            Span::styled(format!("{place}  "), theme::muted()),
            Span::styled(from.to_string(), theme::muted()),
            Span::styled(" → ", theme::accent()),
            Span::styled(to.to_string(), theme::text()),
        ]),
        None => Line::styled(line.to_string(), theme::muted()),
    }
}

/// Which side of a diff a state is on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Want,
    Got,
}

/// A block state with the parts that differ from `other` picked out, so a
/// lone wrong property in a long descriptor does not have to be hunted for.
/// A check may name only the properties it cares about; what else the block
/// has is no mismatch.
pub(crate) fn state_spans(state: &str, other: &str, side: Side) -> Vec<Span<'static>> {
    let style = match side {
        Side::Want => theme::pass(),
        Side::Got => theme::fail(),
    };
    fn parts(state: &str) -> Option<(&str, Vec<&str>)> {
        let (name, props) = state.strip_suffix(']')?.split_once('[')?;
        Some((name, props.split(',').collect()))
    }
    let (Some((name, props)), Some((other_name, other_props))) = (parts(state), parts(other))
    else {
        return vec![Span::styled(state.to_string(), bold(style))];
    };
    // Underlined too, for eyes and terminals that cannot tell the colours.
    let mark = |differs: bool| {
        if differs {
            bold(style).add_modifier(Modifier::UNDERLINED)
        } else {
            theme::muted()
        }
    };
    let key = |prop: &str| prop.split('=').next().unwrap_or(prop).to_string();
    let claimed =
        |prop: &str| side == Side::Want || other_props.iter().any(|p| key(p) == key(prop));
    let mut out = vec![
        Span::styled(name.to_string(), mark(name != other_name)),
        Span::styled("[", theme::muted()),
    ];
    for (index, prop) in props.iter().enumerate() {
        if index > 0 {
            out.push(Span::styled(",", theme::muted()));
        }
        out.push(Span::styled(
            (*prop).to_string(),
            mark(claimed(prop) && !other_props.contains(prop)),
        ));
    }
    out.push(Span::styled("]", theme::muted()));
    out
}

fn duration(d: Duration) -> String {
    if d < Duration::from_secs(1) {
        format!("{}ms", d.as_millis())
    } else {
        format!("{:.1}s", d.as_secs_f64())
    }
}

pub(crate) fn draw(frame: &mut Frame, area: Rect, state: &mut TestsState) {
    state.settle();
    let running = state.is_busy();
    let open = state.open_row();
    let visible = state.visible_rows();
    let [summary_area, gauge_area, body] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(u16::from(running)),
        Constraint::Min(1),
    ])
    .areas(area);
    draw_summary(frame, summary_area, state);
    if running {
        draw_gauge(frame, gauge_area, state);
    }

    // An open report gets most of the room; the list keeps just enough to
    // show where it came from.
    let list_height = match open {
        Some(_) => (visible.len() as u16 + 2).min(body.height * 2 / 5).max(3),
        None => body.height,
    };
    let [list_area, detail_area] =
        Layout::vertical([Constraint::Length(list_height), Constraint::Min(0)]).areas(body);

    draw_files(frame, list_area, state, &visible, open.is_none());
    state.hit_cases = None;
    state.hit_report = None;
    if let Some(row) = open {
        draw_report(frame, detail_area, state, row);
    }
}

fn draw_summary(frame: &mut Frame, area: Rect, state: &TestsState) {
    let tally = state.tally();
    // A zero is quiet; colour is for counts that say something.
    let count = |n: usize, glyph: &str, what: &str, style: Style| {
        let style = if n > 0 { bold(style) } else { theme::muted() };
        Span::styled(format!(" {glyph} {n} {what} "), style)
    };
    let mut spans = vec![
        count(tally.pass, "✓", "pass", theme::pass()),
        count(tally.fail, "✗", "fail", theme::fail()),
        count(tally.broken, "!", "broken", theme::broken()),
        count(tally.untested, "∅", "no test", theme::text()),
    ];
    if let Some(notice) = &state.notice {
        spans.push(Span::styled(format!("  {notice}"), theme::warn()));
    } else if let Some(job) = &state.rendering {
        spans.push(Span::styled(
            format!("  {} rendering {}", spinner(state.step), job.case),
            theme::warn(),
        ));
    } else if let Some(took) = state.took.filter(|t| !t.is_zero()) {
        spans.push(Span::styled(
            format!("  finished in {}", duration(took)),
            theme::muted(),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_gauge(frame: &mut Frame, area: Rect, state: &TestsState) {
    let total = state.rows.len();
    let done = total - state.tally().pending;
    let mut ratio = done as f64 / total.max(1) as f64;
    let spin = spinner(state.step);
    let took = duration(state.started.elapsed());
    let label = if state.discovering {
        format!("{spin} looking for tests…")
    } else if let Some((_, at)) = &state.progress {
        // The world counts for as much of its file as it has got through.
        ratio += at.done as f64 / (at.total * total).max(1) as f64;
        let files = if total > 1 {
            format!("{done}/{total} files · ")
        } else {
            String::new()
        };
        format!(
            "{spin} {files}plot {} of {} · {took} · {}",
            at.done + 1,
            at.total,
            at.plot
        )
    } else {
        format!("{spin} {done}/{total} files · {took}")
    };
    frame.render_widget(
        Gauge::default()
            .gauge_style(theme::gauge())
            .ratio(ratio.clamp(0.0, 1.0))
            .label(Span::styled(label, bold(theme::text()))),
        area,
    );
}

fn draw_files(
    frame: &mut Frame,
    area: Rect,
    state: &mut TestsState,
    visible: &[usize],
    focused: bool,
) {
    let mut title = vec![Span::raw(format!(" {} ", state.scope_label))];
    if visible.len() == state.rows.len() {
        title.push(Span::raw(format!("· {} file(s) ", state.rows.len())));
    } else {
        title.push(Span::raw(format!(
            "· {} of {} files ",
            visible.len(),
            state.rows.len()
        )));
    }
    if state.show != Show::All {
        title.push(Span::styled(
            format!("· {} only ", state.show.label()),
            theme::warn(),
        ));
    }
    title.push(state.filter.title());
    let block = if focused {
        theme::focused_panel()
    } else {
        theme::panel()
    }
    .title(Line::from(title));
    let inner = block.inner(area);

    if visible.is_empty() {
        state.hit_rows = None;
        frame.render_widget(block, area);
        if state.discovering {
            draw_empty(frame, inner, "looking for tests…", &[]);
        } else if state.rows.is_empty() {
            draw_empty(
                frame,
                inner,
                "nothing to test here",
                &[
                    "a test is a schematic with an embedded suite,",
                    "an .snbt with its .test.json, or an oracle world",
                    "esc goes back",
                ],
            );
        } else {
            draw_empty(
                frame,
                inner,
                "nothing matches",
                &["esc clears the filters", "s changes the status shown"],
            );
        }
        return;
    }

    let width = usize::from(inner.width);
    let item = |at: usize| {
        let index = visible[at];
        let row = &state.rows[index].1;
        let cases = state.results(index);
        let stats = match &state.progress {
            Some((path, at)) if *path == state.rows[index].0 => {
                format!(" {}/{} plots ", at.done, at.total)
            }
            _ if cases.is_empty() => String::new(),
            _ => {
                let passed = cases.iter().filter(|c| c.outcome.is_ok()).count();
                let wall: Duration = cases.iter().map(|c| c.wall).sum();
                format!(" {passed}/{} · {} ", cases.len(), duration(wall))
            }
        };
        let badge = badge(row, state.step);
        let room = width.saturating_sub(badge.width() + Span::raw(&stats).width());
        let path = fit_tail(&state.names[index], room);
        let gap = room.saturating_sub(Span::raw(&path).width());
        ListItem::new(Line::from(vec![
            badge,
            Span::styled(path, theme::text()),
            Span::raw(" ".repeat(gap)),
            Span::styled(stats, theme::muted()),
        ]))
    };
    let at = visible.iter().position(|row| *row == state.cursor);
    let list = Listing {
        len: visible.len(),
        selected: at,
        offset: state.list_offset,
        place: at.map(|at| (at + 1, visible.len())),
    };
    let offset = list.draw(frame, area, block, item);
    state.list_offset = offset;
    state.hit_rows = Some((area, offset));
    if focused {
        state.page = usize::from(inner.height);
    }
}

/// A list drawn from the rows in sight alone, so that scrolling a few hundred
/// plots or a few thousand files costs the same as scrolling ten.
struct Listing {
    len: usize,
    selected: Option<usize>,
    /// Where the last frame left it. Carrying it across frames is what lets
    /// the selection move within the window instead of dragging it.
    offset: usize,
    /// The selection as `3 of 40`, shown when not everything fits.
    place: Option<(usize, usize)>,
}

impl Listing {
    /// Draw it and return the offset it settled on.
    fn draw<'a>(
        self,
        frame: &mut Frame,
        area: Rect,
        block: Block<'static>,
        item: impl Fn(usize) -> ListItem<'a>,
    ) -> usize {
        let height = usize::from(block.inner(area).height);
        // A list that got shorter must not leave the window hanging past it.
        let mut offset = self.offset.min(self.len.saturating_sub(height));
        if let Some(at) = self.selected {
            offset = offset.min(at).max((at + 1).saturating_sub(height.max(1)));
        }
        let block = match self.place.filter(|_| self.len > height) {
            Some((at, of)) => block
                .title_bottom(Line::styled(format!(" {at}/{of} "), theme::muted()).right_aligned()),
            None => block,
        };
        let items: Vec<ListItem> = (offset..self.len).take(height).map(item).collect();
        let mut list_state =
            ListState::default().with_selected(self.selected.map(|at| at - offset));
        let list = List::new(items)
            .block(block)
            .highlight_style(theme::selected());
        frame.render_stateful_widget(list, area, &mut list_state);
        offset
    }
}

fn draw_report(frame: &mut Frame, area: Rect, state: &mut TestsState, row: usize) {
    let (path, outcome) = &state.rows[row];
    let name = state.names[row].clone();
    if let RowState::Done(FileOutcome::Broken(why)) = outcome {
        let mut lines = vec![
            Line::styled("! could not run", bold(theme::broken())),
            Line::default(),
        ];
        lines.extend(
            why.lines()
                .map(|l| Line::styled(l.to_string(), theme::text())),
        );
        let block = theme::focused_panel().title(format!(" {name} "));
        draw_scrolled(frame, area, block, lines, &mut state.report_scroll);
        state.hit_report = Some(area);
        return;
    }

    let cases = state.visible_cases(row);
    let results = state.results(row);
    let mut report_area = area;
    if results.len() > 1 {
        // Side by side when there is room for both, stacked when there is not.
        let [list_area, rest] = if area.width >= 70 {
            Layout::horizontal([Constraint::Percentage(38), Constraint::Percentage(62)]).areas(area)
        } else {
            Layout::vertical([Constraint::Percentage(40), Constraint::Percentage(60)]).areas(area)
        };
        report_area = rest;
        // Plots under a heading for each category; `None` is a heading.
        let mut lines: Vec<Option<usize>> = Vec::with_capacity(cases.len());
        let mut headings: HashMap<usize, (&str, usize)> = HashMap::new();
        if state.groups.contains_key(path) {
            let category = |case: &usize| state.category(row, *case);
            for group in cases.chunk_by(|a, b| category(a) == category(b)) {
                headings.insert(lines.len(), (heading(category(&group[0])), group.len()));
                lines.push(None);
                lines.extend(group.iter().copied().map(Some));
            }
        } else {
            lines.extend(cases.iter().copied().map(Some));
        }
        let item = |at: usize| match lines[at] {
            None => {
                let (name, count) = headings[&at];
                ListItem::new(Line::from(vec![
                    Span::styled(name.to_string(), bold(theme::accent())),
                    Span::styled(format!(" {count}"), theme::muted()),
                ]))
            }
            Some(index) => {
                let case = &results[index];
                let mut spans = vec![
                    case_glyph(case),
                    Span::styled(case.name.clone(), theme::text()),
                ];
                if case.render_path.is_some() {
                    spans.insert(1, Span::styled("▣ ", theme::accent()));
                }
                ListItem::new(Line::from(spans))
            }
        };
        let title = if cases.len() == results.len() {
            format!(" {} cases ", results.len())
        } else {
            format!(" {} of {} cases ", cases.len(), results.len())
        };
        let at = lines
            .iter()
            .position(|line| *line == Some(state.case_cursor));
        // Selecting the first case of a category should show its heading too.
        let mut offset = state.case_offset;
        if let Some(at) = at.filter(|at| *at > 0 && lines[at - 1].is_none()) {
            offset = offset.min(at - 1);
        }
        let block = theme::focused_panel().title(title);
        let page = usize::from(block.inner(list_area).height);
        let list = Listing {
            len: lines.len(),
            selected: at,
            offset,
            place: cases
                .iter()
                .position(|case| *case == state.case_cursor)
                .map(|at| (at + 1, cases.len())),
        };
        let offset = list.draw(frame, list_area, block, item);
        state.case_lines = lines;
        state.case_offset = offset;
        state.hit_cases = Some((list_area, offset));
        state.page = page;
    }
    let results = state.results(row);
    let mut lines = results
        .get(state.case_cursor)
        .map(|case| case_report(case, state.show_events, report_area.width.saturating_sub(2)))
        .unwrap_or_default();
    if let Some(line) = state.render_line(row, state.case_cursor) {
        // Under the name and the verdict, above the findings.
        lines.insert(2.min(lines.len()), line);
    }
    let block = theme::panel().title(format!(" {name} "));
    draw_scrolled(frame, report_area, block, lines, &mut state.report_scroll);
    state.hit_report = Some(report_area);
}
