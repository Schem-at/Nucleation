//! The Tests screen: live per-file status while a worker thread runs suites.
//!
//! Discovery *and* the run happen on the worker — walking a corpus and
//! simulating machines both take real time, and neither may stall a frame.
//!
//! A row is a file. A schematic holds a handful of cases and an Anvil oracle
//! world holds hundreds of plots, so the open report is a case list beside the
//! selected case's own diff, and search, the status filter and `f` all reach
//! through files into their cases.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Gauge, List, ListItem, ListState, Paragraph};
use ratatui::Frame;

use super::app::{draw_empty, draw_scrolled, fit_tail, spinner, theme, Filter, Transition};
use super::inspector::InspectorState;
use crate::commands::test::{
    discover, display_path, is_anvil_world, run_file_caught, CaseRun, FileOutcome, Options,
};

pub(crate) enum RowState {
    Pending,
    Running,
    Done(FileOutcome),
}

/// Worker → UI messages.
pub(crate) enum UiEvent {
    Discovered(Vec<(PathBuf, PathBuf)>),
    Started(PathBuf),
    Done(PathBuf, FileOutcome),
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
            started: Instant::now(),
            took: None,
            roots: Vec::new(),
            paths: Vec::new(),
            refocus: None,
            list_offset: 0,
            case_offset: 0,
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
            paths: Vec::new(),
            render: None,
        }
    }

    fn start(&mut self) {
        self.refocus = self.rows.get(self.cursor).map(|(path, _)| path.clone());
        self.rows.clear();
        self.roots.clear();
        self.cursor = 0;
        self.close_report();
        self.discovering = true;
        self.started = Instant::now();
        self.took = None;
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
                (self.roots, self.rows) = files
                    .into_iter()
                    .map(|(root, file)| (root, (file, RowState::Pending)))
                    .unzip();
                if let Some(path) = self.refocus.take() {
                    self.focus(&path);
                }
            }
            UiEvent::Started(path) => self.set_row(&path, RowState::Running),
            UiEvent::Done(path, outcome) => {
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

    fn set_row(&mut self, path: &Path, state: RowState) {
        if let Some(row) = self.rows.iter_mut().find(|(p, _)| p == path) {
            row.1 = state;
        }
    }

    /// A state with hand-authored rows and no worker — for screen tests.
    #[cfg(test)]
    pub(crate) fn for_test(rows: Vec<(PathBuf, RowState)>) -> Self {
        Self {
            roots: vec![PathBuf::new(); rows.len()],
            rows,
            took: Some(Duration::ZERO),
            ..Self::parked()
        }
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
        let Some((path, _)) = self.rows.get(row) else {
            return Vec::new();
        };
        let path = display_path(path);
        let whole_file = self.filter.matches(&path);
        self.results(row)
            .iter()
            .enumerate()
            .filter(|(_, case)| match self.show {
                Show::All => true,
                Show::Problems => case.outcome.is_err(),
                Show::Passed => case.outcome.is_ok(),
                Show::Untested => false,
            })
            .filter(|(_, case)| whole_file || self.filter.matches(&format!("{path} {}", case.name)))
            .map(|(index, _)| index)
            .collect()
    }

    fn row_visible(&self, row: usize) -> bool {
        let Some((path, state)) = self.rows.get(row) else {
            return false;
        };
        if matches!(state, RowState::Done(FileOutcome::Ran(cases)) if !cases.is_empty()) {
            return !self.visible_cases(row).is_empty();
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
        shown && self.filter.matches(&display_path(path))
    }

    pub(crate) fn visible_rows(&self) -> Vec<usize> {
        (0..self.rows.len())
            .filter(|row| self.row_visible(*row))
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

    /// Open `row`'s report on its first problem, or its first case.
    fn open_report(&mut self, row: usize) {
        if !self.has_report(row) {
            return;
        }
        let cases = self.visible_cases(row);
        let results = self.results(row);
        let case = cases
            .iter()
            .copied()
            .find(|i| results[*i].outcome.is_err())
            .or(cases.first().copied())
            .unwrap_or(0);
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

    /// `f` / `F`: open the next or previous failure, wrapping at the ends.
    fn jump_to_problem(&mut self, forward: bool) {
        let problems = self.problems();
        let rank = |row: usize, case: Option<usize>| (row, case.map_or(1, |c| c + 1));
        // With the report closed the cursor sits before everything in its
        // row, so the row's own first failure is the next one.
        let here = match self.open_row() {
            Some(row) => rank(row, Some(self.case_cursor)),
            None => (self.cursor, 0),
        };
        let ahead = if forward {
            problems.iter().find(|(r, c)| rank(*r, *c) > here)
        } else {
            problems.iter().rev().find(|(r, c)| rank(*r, *c) < here)
        };
        let wrapped = if forward {
            problems.first()
        } else {
            problems.last()
        };
        let Some(&target) = ahead.or(wrapped) else {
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
            if ahead.is_none() { ", wrapped" } else { "" }
        ));
        self.cursor = target.0;
        self.expanded = Some(target.0);
        self.select_case(target.1.unwrap_or(0));
    }

    /// `[` / `]`: another file, with the report following along.
    fn step_file(&mut self, forward: bool) {
        let was_open = self.open_row().is_some();
        let visible = self.visible_rows();
        let next = if forward {
            visible.iter().find(|r| **r > self.cursor)
        } else {
            visible.iter().rev().find(|r| **r < self.cursor)
        };
        if let Some(&row) = next {
            self.cursor = row;
            if was_open {
                self.close_report();
                self.open_report(row);
            }
        }
    }

    /// `i`: prepare an inspector on a worker, since a big file or a world scan
    /// must not freeze the frame.
    fn inspect(&mut self) {
        let Some((path, _)) = self.rows.get(self.cursor) else {
            return;
        };
        let path = path.clone();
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
            if let Some(&case) = self.visible_cases(open).get(at) {
                self.select_case(case);
            }
        } else if let Some(row) =
            row_at(self.hit_rows).and_then(|at| self.visible_rows().get(at).copied())
        {
            if self.cursor == row {
                return self.on_key(KeyCode::Enter);
            }
            self.cursor = row;
            if self.open_row().is_some() {
                self.close_report();
                self.open_report(row);
            }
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
        let page = 20;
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
            KeyCode::PageUp if self.open_row().is_some() => self.scroll_report(-page),
            KeyCode::PageDown if self.open_row().is_some() => self.scroll_report(page),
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
                        Some(_) => Some("not finished yet".into()),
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
            KeyCode::Char('i') => self.inspect(),
            KeyCode::Char('r') => self.start(),
            KeyCode::Char('R') => self.rerun_selected(),
            _ => {}
        }
        Transition::Stay
    }

    pub(crate) fn hints(&self) -> Vec<(&'static str, &'static str)> {
        if self.open_row().is_some() {
            vec![
                ("↑↓", "case"),
                ("f", "next failure"),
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
                ("r", "rerun"),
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
        let _ = sender.send(UiEvent::Started(file.clone()));
        let outcome = run_file_caught(&root, &file, options);
        // A dropped receiver means the UI moved on; stopping is correct.
        if sender.send(UiEvent::Done(file, outcome)).is_err() {
            return;
        }
    }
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
/// `expected … got …` split into a two-line diff.
pub(crate) fn case_report(case: &CaseRun, show_events: bool) -> Vec<Line<'static>> {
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
        lines.extend(report_lines(report, &case.name, show_events));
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

pub(crate) fn report_lines(report: &str, case: &str, show_events: bool) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut in_events = false;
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
                let mut wanted = vec![Span::styled("  − want ", theme::pass())];
                wanted.extend(state_spans(want, got, theme::pass()));
                let mut found = vec![Span::styled("  + got  ", theme::fail())];
                found.extend(state_spans(got, want, theme::fail()));
                out.push(Line::from(wanted));
                out.push(Line::from(found));
            }
            None if unlabelled.is_some() => {
                out.push(Line::styled(line.to_string(), bold(theme::warn())));
            }
            None => out.push(Line::styled(line.to_string(), theme::text())),
        }
    }
    out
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

/// A block state with the parts that differ from `other` picked out, so a
/// lone wrong property in a long descriptor does not have to be hunted for.
pub(crate) fn state_spans(state: &str, other: &str, style: Style) -> Vec<Span<'static>> {
    fn parts(state: &str) -> Option<(&str, Vec<&str>)> {
        let (name, props) = state.strip_suffix(']')?.split_once('[')?;
        Some((name, props.split(',').collect()))
    }
    let (Some((name, props)), Some((other_name, other_props))) = (parts(state), parts(other))
    else {
        return vec![Span::styled(state.to_string(), bold(style))];
    };
    let mark = |differs: bool| if differs { bold(style) } else { theme::muted() };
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
            mark(!other_props.contains(prop)),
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
    let label = if state.discovering {
        format!("{} looking for tests…", spinner(state.step))
    } else {
        format!(
            "{} {done}/{total} files · {}",
            spinner(state.step),
            duration(state.started.elapsed())
        )
    };
    frame.render_widget(
        Gauge::default()
            .gauge_style(theme::gauge())
            .ratio(done as f64 / total.max(1) as f64)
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
    let items: Vec<ListItem> = visible
        .iter()
        .map(|&index| {
            let (path, row) = &state.rows[index];
            let cases = state.results(index);
            let stats = if cases.is_empty() {
                String::new()
            } else {
                let passed = cases.iter().filter(|c| c.outcome.is_ok()).count();
                let wall: Duration = cases.iter().map(|c| c.wall).sum();
                format!(" {passed}/{} · {} ", cases.len(), duration(wall))
            };
            let badge = badge(row, state.step);
            let room = width.saturating_sub(badge.width() + Span::raw(&stats).width());
            let path = fit_tail(&display_path(path), room);
            let gap = room.saturating_sub(Span::raw(&path).width());
            ListItem::new(Line::from(vec![
                badge,
                Span::styled(path, theme::text()),
                Span::raw(" ".repeat(gap)),
                Span::styled(stats, theme::muted()),
            ]))
        })
        .collect();
    let at = visible.iter().position(|row| *row == state.cursor);
    state.list_offset = draw_list(frame, area, block, items, at, state.list_offset);
    state.hit_rows = Some((area, state.list_offset));
}

/// Draw a list and return the offset it settled on. Carrying it across frames
/// is what lets the selection move within the window instead of dragging it.
fn draw_list(
    frame: &mut Frame,
    area: Rect,
    block: Block<'static>,
    items: Vec<ListItem>,
    selected: Option<usize>,
    offset: usize,
) -> usize {
    let mut list_state = ListState::default()
        .with_offset(offset)
        .with_selected(selected);
    let list = List::new(items)
        .block(block)
        .highlight_style(theme::selected());
    frame.render_stateful_widget(list, area, &mut list_state);
    list_state.offset()
}

fn draw_report(frame: &mut Frame, area: Rect, state: &mut TestsState, row: usize) {
    let (path, outcome) = &state.rows[row];
    let name = display_path(path);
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
        let items: Vec<ListItem> = cases
            .iter()
            .map(|&index| {
                let case = &results[index];
                ListItem::new(Line::from(vec![
                    case_glyph(case),
                    Span::styled(case.name.clone(), theme::text()),
                ]))
            })
            .collect();
        let title = if cases.len() == results.len() {
            format!(" {} cases ", results.len())
        } else {
            format!(" {} of {} cases ", cases.len(), results.len())
        };
        let at = cases.iter().position(|case| *case == state.case_cursor);
        let block = theme::focused_panel().title(title);
        state.case_offset = draw_list(frame, list_area, block, items, at, state.case_offset);
        state.hit_cases = Some((list_area, state.case_offset));
    }
    let results = state.results(row);
    let lines = results
        .get(state.case_cursor)
        .map(|case| case_report(case, state.show_events))
        .unwrap_or_default();
    let block = theme::panel().title(format!(" {name} "));
    draw_scrolled(frame, report_area, block, lines, &mut state.report_scroll);
    state.hit_report = Some(report_area);
}
