//! The file browser: filterable listing, schematics highlighted, Enter opens.
//!
//! Opening a file gathers its report on a worker thread — a multi-megabyte
//! litematic must never freeze the frame loop.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Row, Table, TableState};
use ratatui::Frame;

use super::app::{draw_empty, fit_tail, spinner, theme, Filter, Screen, Transition};
use super::tests_screen::TestsState;
use crate::commands::test::is_anvil_world;
use crate::model::FileReport;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Dir,
    /// An Anvil world: a directory that opens as a run of its plots.
    World,
    /// A schematic by extension — highlighted, and Enter inspects it.
    Schematic,
    Other,
}

/// One row of the listing.
pub(crate) struct Entry {
    pub(crate) path: PathBuf,
    pub(crate) kind: Kind,
    pub(crate) bytes: u64,
}

impl Entry {
    fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| self.path.display().to_string())
    }
}

pub(crate) struct BrowserState {
    pub(crate) dir: PathBuf,
    pub(crate) entries: Vec<Entry>,
    /// Cursor over the *filtered* view.
    pub(crate) cursor: usize,
    pub(crate) filter: Filter,
    /// The last load error, shown under the listing until the next key.
    pub(crate) status: Option<String>,
    /// A gather in flight for this path, with its result channel.
    loading: Option<(PathBuf, mpsc::Receiver<Result<FileReport, String>>)>,
    /// A finished gather waiting for the app loop to open the inspector.
    ready: Option<FileReport>,
    /// Advances every drain; feeds the spinner.
    step: usize,
    offset: usize,
    /// Last frame's table area and scroll offset, for resolving clicks.
    pub(crate) hit_rows: Option<(Rect, usize)>,
}

/// Extensions worth highlighting. Detection at open time is content-based;
/// this is only the visual cue.
const SUPPORTED: &[&str] = &[
    "litematic",
    "schem",
    "schematic",
    "snbt",
    "nbt",
    "mcstructure",
];

fn kind_of(path: &Path) -> Kind {
    if is_anvil_world(path) {
        Kind::World
    } else if path.is_dir() {
        Kind::Dir
    } else if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| SUPPORTED.contains(&ext.to_lowercase().as_str()))
    {
        Kind::Schematic
    } else {
        Kind::Other
    }
}

impl BrowserState {
    pub(crate) fn new(dir: PathBuf) -> Self {
        let mut state = Self {
            dir,
            entries: Vec::new(),
            cursor: 0,
            filter: Filter::default(),
            hit_rows: None,
            status: None,
            loading: None,
            ready: None,
            step: 0,
            offset: 0,
        };
        state.reload();
        state
    }

    pub(crate) fn reload(&mut self) {
        self.entries.clear();
        self.cursor = 0;
        self.offset = 0;
        self.filter.clear();
        let Ok(read) = std::fs::read_dir(&self.dir) else {
            self.status = Some(format!("cannot read {}", self.dir.display()));
            return;
        };
        let mut entries: Vec<Entry> = read
            .filter_map(|e| e.ok())
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .map(|e| {
                let path = e.path();
                let kind = kind_of(&path);
                let bytes = match kind {
                    Kind::Dir | Kind::World => 0,
                    _ => e.metadata().map(|m| m.len()).unwrap_or(0),
                };
                Entry { path, kind, bytes }
            })
            .collect();
        entries.sort_by(|a, b| {
            let rank = |entry: &Entry| match entry.kind {
                Kind::Dir | Kind::World => 0,
                Kind::Schematic => 1,
                Kind::Other => 2,
            };
            rank(a).cmp(&rank(b)).then_with(|| a.path.cmp(&b.path))
        });
        self.entries = entries;
    }

    /// A left click on the file table: first click selects, a click on the
    /// already-selected row opens it — the two-step a mouse user expects.
    pub(crate) fn click(&mut self, x: u16, y: u16) -> Transition {
        let Some((area, offset)) = self.hit_rows else {
            return Transition::Stay;
        };
        // Rows start under the border and the header line.
        let top = area.y + 2;
        if x < area.x || x >= area.x + area.width || y < top || y + 1 >= area.y + area.height {
            return Transition::Stay;
        }
        let row = offset + usize::from(y - top);
        if row >= self.visible().len() {
            return Transition::Stay;
        }
        if self.cursor == row {
            return self.open();
        }
        self.cursor = row;
        Transition::Stay
    }

    /// Put the cursor on the entry named `name` in the visible view — how
    /// the inspector's Esc lands back on the file it was showing instead of
    /// on row zero.
    pub(crate) fn select(&mut self, name: &std::ffi::OsStr) {
        let target = self
            .visible()
            .into_iter()
            .position(|i| self.entries[i].path.file_name() == Some(name));
        if let Some(row) = target {
            self.cursor = row;
        }
    }

    /// Indices of entries the filter keeps, in display order.
    pub(crate) fn visible(&self) -> Vec<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| self.filter.matches(&e.name()))
            .map(|(i, _)| i)
            .collect()
    }

    fn selected(&self) -> Option<&Entry> {
        let index = *self.visible().get(self.cursor)?;
        self.entries.get(index)
    }

    /// Poll a pending file-open. A finished gather parks in `ready`; the app
    /// loop collects it with [`take_ready`](Self::take_ready) and switches to
    /// the inspector — `drain_events` itself cannot change screens.
    pub(crate) fn drain_events(&mut self) {
        self.step = self.step.wrapping_add(1);
        let done = match &self.loading {
            Some((_, receiver)) => receiver.try_recv().ok(),
            None => None,
        };
        if let Some(result) = done {
            self.loading = None;
            match result {
                Ok(report) => self.ready = Some(report),
                Err(e) => self.status = Some(e),
            }
        }
    }

    /// The finished report of a background open, if one just landed.
    pub(crate) fn take_ready(&mut self) -> Option<FileReport> {
        self.ready.take()
    }

    /// Handle one key. While filtering, characters are text; the rest still
    /// navigates, so a match can be picked without leaving the prompt.
    pub(crate) fn on_key(&mut self, key: KeyCode) -> Transition {
        self.status = None;
        if self.filter.typing && self.filter.on_key(key) {
            self.cursor = 0;
            return Transition::Stay;
        }
        let last = self.visible().len().saturating_sub(1);
        match key {
            KeyCode::Char('/') => self.filter.typing = true,
            KeyCode::Up | KeyCode::Char('k') => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.cursor = (self.cursor + 1).min(last),
            KeyCode::PageUp => self.cursor = self.cursor.saturating_sub(20),
            KeyCode::PageDown => self.cursor = (self.cursor + 20).min(last),
            KeyCode::Home | KeyCode::Char('g') => self.cursor = 0,
            KeyCode::End | KeyCode::Char('G') => self.cursor = last,
            KeyCode::Backspace | KeyCode::Char('h') | KeyCode::Left => self.ascend(),
            KeyCode::Char('r') => {
                let selected = self.selected().and_then(|e| e.path.file_name());
                let selected = selected.map(|name| name.to_os_string());
                self.reload();
                if let Some(name) = selected {
                    self.select(&name);
                }
            }
            KeyCode::Char('t') => {
                if let Some(entry) = self.selected() {
                    return Transition::To(Screen::Tests(TestsState::scoped(entry.path.clone())));
                }
            }
            KeyCode::Esc => {
                if self.loading.take().is_some() {
                    self.status = Some("cancelled".into());
                } else if self.filter.is_active() {
                    self.filter.clear();
                    self.cursor = 0;
                } else {
                    self.ascend();
                }
            }
            KeyCode::Enter => return self.open(),
            // `→` walks into a world like any other folder.
            KeyCode::Char('l') | KeyCode::Right => match self.selected() {
                Some(entry) if entry.kind == Kind::World => {
                    self.dir = entry.path.clone();
                    self.reload();
                }
                _ => return self.open(),
            },
            _ => {}
        }
        Transition::Stay
    }

    fn open(&mut self) -> Transition {
        let Some(entry) = self.selected() else {
            return Transition::Stay;
        };
        let path = entry.path.clone();
        match entry.kind {
            Kind::World => {
                return Transition::To(Screen::Tests(TestsState::scoped(path)));
            }
            Kind::Dir => {
                self.dir = path;
                self.reload();
            }
            Kind::Schematic | Kind::Other if self.loading.is_none() => {
                // Gather on a worker: big files must not freeze the frame.
                let (sender, receiver) = mpsc::channel();
                self.loading = Some((path.clone(), receiver));
                std::thread::spawn(move || {
                    let _ = sender.send(crate::model::gather(&path));
                });
            }
            Kind::Schematic | Kind::Other => {}
        }
        Transition::Stay
    }

    /// Up a folder, landing on the one just left.
    fn ascend(&mut self) {
        // A relative path runs out of parents before the filesystem does.
        if let Ok(full) = self.dir.canonicalize() {
            self.dir = full;
        }
        if let Some(parent) = self.dir.parent() {
            let left = self.dir.file_name().map(|name| name.to_os_string());
            self.dir = parent.to_path_buf();
            self.reload();
            if let Some(name) = left {
                self.select(&name);
            }
        }
    }

    pub(crate) fn hints(&self) -> Vec<(&'static str, &'static str)> {
        let enter = match self.selected().map(|e| e.kind) {
            Some(Kind::World) => "run plots",
            _ => "open",
        };
        vec![
            ("enter", enter),
            ("t", "test it"),
            ("←", "up"),
            ("/", "filter"),
            ("tab", "test this folder"),
            ("q", "quit"),
        ]
    }
}

pub(crate) fn draw(frame: &mut Frame, area: Rect, state: &mut BrowserState) {
    let visible = state.visible();
    state.cursor = state.cursor.min(visible.len().saturating_sub(1));

    // Loading and errors get a line of their own: in the title they were cut
    // off by the very path they were about.
    let message = if let Some((path, _)) = &state.loading {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        Some(Line::from(vec![
            Span::styled(format!(" {} ", spinner(state.step)), theme::warn()),
            Span::styled(format!("opening {name}"), theme::text()),
            Span::styled("  esc cancels", theme::muted()),
        ]))
    } else {
        state
            .status
            .as_ref()
            .map(|status| Line::styled(format!(" ! {status}"), theme::fail()))
    };
    let [area, message_area] = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(u16::from(message.is_some())),
    ])
    .areas(area);
    if let Some(message) = message {
        frame.render_widget(Paragraph::new(message), message_area);
    }

    let filter = state.filter.title();
    let count = if visible.len() == state.entries.len() {
        format!("· {} ", state.entries.len())
    } else {
        format!("· {} of {} ", visible.len(), state.entries.len())
    };
    let room = usize::from(area.width).saturating_sub(filter.width() + count.len() + 4);
    let title = Line::from(vec![
        Span::raw(format!(
            " {} ",
            fit_tail(&state.dir.display().to_string(), room)
        )),
        Span::styled(count, theme::muted()),
        filter,
    ]);

    let rows: Vec<Row> = visible
        .iter()
        .map(|&index| {
            let entry = &state.entries[index];
            let name = entry.name();
            let extension = || {
                entry
                    .path
                    .extension()
                    .map(|e| e.to_string_lossy().to_string())
                    .unwrap_or_default()
            };
            let (name, kind, size, style) = match entry.kind {
                Kind::Dir => (
                    format!("{name}/"),
                    "folder".to_string(),
                    String::new(),
                    theme::accent(),
                ),
                Kind::World => (
                    format!("{name}/"),
                    "world".to_string(),
                    String::new(),
                    theme::broken(),
                ),
                Kind::Schematic => (name, extension(), human_bytes(entry.bytes), theme::pass()),
                Kind::Other => (name, extension(), human_bytes(entry.bytes), theme::muted()),
            };
            Row::new(vec![
                Line::raw(name),
                Line::raw(kind),
                Line::raw(size).right_aligned(),
            ])
            .style(style)
        })
        .collect();
    let block = theme::focused_panel().title(title);
    let inner = block.inner(area);
    let table = Table::new(
        rows,
        [
            Constraint::Min(16),
            Constraint::Length(11),
            Constraint::Length(9),
        ],
    )
    .header(
        Row::new(vec![
            Line::raw("name"),
            Line::raw("kind"),
            Line::raw("size").right_aligned(),
        ])
        .style(theme::muted()),
    )
    .block(block)
    .row_highlight_style(theme::selected());
    let mut table_state = TableState::default()
        .with_offset(state.offset)
        .with_selected(Some(state.cursor));
    frame.render_stateful_widget(table, area, &mut table_state);
    state.offset = table_state.offset();
    state.hit_rows = Some((area, state.offset));

    if visible.is_empty() {
        let below_header = Rect {
            y: inner.y + 1,
            height: inner.height.saturating_sub(1),
            ..inner
        };
        if state.entries.is_empty() {
            draw_empty(frame, below_header, "an empty folder", &["← goes up"]);
        } else {
            draw_empty(
                frame,
                below_header,
                "nothing here matches",
                &["esc clears the filter"],
            );
        }
    }
}

pub(crate) fn human_bytes(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} B"),
        1024..=1048575 => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1048576.0),
    }
}
