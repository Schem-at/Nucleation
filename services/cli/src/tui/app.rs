//! Terminal lifecycle, the event loop, screen switching, and the pieces every
//! screen shares: the palette, the `/` filter, key hints and the help overlay.
//!
//! Input is drained a whole queue at a time: a held-down key coalesces into
//! one redraw instead of one frame per keypress, which is the difference
//! between crisp and sluggish.

use std::io;
use std::ops::Range;
use std::time::Duration;

use ratatui::crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::crossterm::ExecutableCommand;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};
use ratatui::{Frame, Terminal};

use super::browser::BrowserState;
use super::inspector::InspectorState;
use super::tests_screen::TestsState;

/// The one palette. Every screen styles through these, so a colour means the
/// same thing everywhere: green passed, red failed, purple never ran.
pub(crate) mod theme {
    use std::sync::OnceLock;

    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::widgets::{Block, BorderType, Borders};

    type Rgb = (u8, u8, u8);

    /// `#0d1117`, the canvas everything is drawn on.
    pub(crate) const BG: Rgb = (0x0d, 0x11, 0x17);
    const RAISED: Rgb = (0x16, 0x1b, 0x22);
    const SELECTED: Rgb = (0x26, 0x3a, 0x55);
    const BORDER: Rgb = (0x30, 0x36, 0x3d);
    const TEXT: Rgb = (0xe6, 0xed, 0xf3);
    const MUTED: Rgb = (0x8b, 0x94, 0x9e);
    const ACCENT: Rgb = (0x58, 0xa6, 0xff);
    const PASS: Rgb = (0x3f, 0xb9, 0x50);
    const FAIL: Rgb = (0xf8, 0x51, 0x49);
    const WARN: Rgb = (0xd2, 0x99, 0x22);
    const BROKEN: Rgb = (0xbc, 0x8c, 0xff);

    /// Terminals without 24-bit colour do not degrade gracefully: they misread
    /// the escape and paint something unrelated. Ask the environment first.
    pub(crate) fn is_truecolor(var: impl Fn(&str) -> Option<String>) -> bool {
        let has = |name: &str, needles: &[&str]| {
            var(name).is_some_and(|v| {
                let v = v.to_lowercase();
                needles.iter().any(|n| v.contains(n))
            })
        };
        has("COLORTERM", &["truecolor", "24bit"])
            || has(
                "TERM",
                &["direct", "kitty", "ghostty", "alacritty", "wezterm"],
            )
            || has("TERM_PROGRAM", &["iterm", "wezterm", "ghostty", "vscode"])
            || has("TERMINAL_EMULATOR", &["jetbrains"])
    }

    fn truecolor() -> bool {
        static TRUECOLOR: OnceLock<bool> = OnceLock::new();
        *TRUECOLOR.get_or_init(|| is_truecolor(|name| std::env::var(name).ok()))
    }

    /// The nearest xterm-256 entry: the 6×6×6 cube or the grey ramp,
    /// whichever lands closer.
    pub(crate) fn nearest_indexed((r, g, b): Rgb) -> u8 {
        const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
        let distance = |a: Rgb| {
            let d = |x: u8, y: u8| (i32::from(x) - i32::from(y)).pow(2);
            d(a.0, r) + d(a.1, g) + d(a.2, b)
        };
        let level = |v: u8| {
            (0..6usize)
                .min_by_key(|i| (i32::from(LEVELS[*i]) - i32::from(v)).abs())
                .unwrap_or(0)
        };
        let (ri, gi, bi) = (level(r), level(g), level(b));
        let cube = distance((LEVELS[ri], LEVELS[gi], LEVELS[bi]));
        let grey_of = |i: u8| 8 + 10 * i;
        let grey = (0..24u8)
            .min_by_key(|i| distance((grey_of(*i), grey_of(*i), grey_of(*i))))
            .unwrap_or(0);
        if distance((grey_of(grey), grey_of(grey), grey_of(grey))) < cube {
            232 + grey
        } else {
            (16 + 36 * ri + 6 * gi + bi) as u8
        }
    }

    fn paint(rgb: Rgb) -> Color {
        if truecolor() {
            Color::Rgb(rgb.0, rgb.1, rgb.2)
        } else {
            Color::Indexed(nearest_indexed(rgb))
        }
    }

    /// Bring an area something else painted in 24-bit colour (the half-block
    /// preview) down to what this terminal can show.
    pub(crate) fn fit_colors(buffer: &mut Buffer, area: Rect) {
        if truecolor() {
            return;
        }
        let fit = |color: Color| match color {
            Color::Rgb(r, g, b) => Color::Indexed(nearest_indexed((r, g, b))),
            other => other,
        };
        for position in area.intersection(buffer.area).positions() {
            if let Some(cell) = buffer.cell_mut(position) {
                cell.fg = fit(cell.fg);
                cell.bg = fit(cell.bg);
            }
        }
    }

    fn fg(rgb: Rgb) -> Style {
        Style::default().fg(paint(rgb))
    }
    pub(crate) fn base() -> Style {
        fg(TEXT).bg(paint(BG))
    }
    pub(crate) fn text() -> Style {
        fg(TEXT)
    }
    pub(crate) fn muted() -> Style {
        fg(MUTED)
    }
    pub(crate) fn accent() -> Style {
        fg(ACCENT)
    }
    pub(crate) fn pass() -> Style {
        fg(PASS)
    }
    pub(crate) fn fail() -> Style {
        fg(FAIL)
    }
    pub(crate) fn warn() -> Style {
        fg(WARN)
    }
    pub(crate) fn broken() -> Style {
        fg(BROKEN)
    }
    pub(crate) fn selected() -> Style {
        Style::default()
            .bg(paint(SELECTED))
            .add_modifier(Modifier::BOLD)
    }
    /// The lit header chip.
    pub(crate) fn chip() -> Style {
        fg(BG).bg(paint(ACCENT)).add_modifier(Modifier::BOLD)
    }
    pub(crate) fn gauge() -> Style {
        fg(ACCENT).bg(paint(RAISED))
    }

    pub(crate) fn panel() -> Block<'static> {
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(fg(BORDER))
            .title_style(muted())
    }
    /// The panel the arrow keys are driving.
    pub(crate) fn focused_panel() -> Block<'static> {
        panel().border_style(accent()).title_style(text())
    }
}

/// The `/` search every listing shares: words are ANDed, case is ignored.
#[derive(Default)]
pub(crate) struct Filter {
    pub(crate) text: String,
    /// `/` was pressed: characters edit the text instead of being commands.
    pub(crate) typing: bool,
}

impl Filter {
    pub(crate) fn is_active(&self) -> bool {
        !self.text.trim().is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.text.clear();
        self.typing = false;
    }

    /// Edit the text. `false` for keys that are not edits (the arrows), which
    /// the screen should go on to treat as navigation.
    pub(crate) fn on_key(&mut self, key: KeyCode) -> bool {
        match key {
            KeyCode::Esc => self.clear(),
            KeyCode::Enter => self.typing = false,
            // Backspace on nothing leaves, the way a pager's prompt does.
            KeyCode::Backspace => {
                if self.text.pop().is_none() {
                    self.typing = false;
                }
            }
            KeyCode::Char(c) => self.text.push(c),
            _ => return false,
        }
        true
    }

    pub(crate) fn matches(&self, haystack: &str) -> bool {
        self.words().found_in(haystack)
    }

    /// The search taken apart once, for going through a long list.
    pub(crate) fn words(&self) -> Words {
        let text = self.text.to_lowercase();
        Words(text.split_whitespace().map(str::to_string).collect())
    }

    /// `/text▏` for a panel title; empty when there is no search.
    pub(crate) fn title(&self) -> Span<'static> {
        if self.typing {
            Span::styled(format!("/{}▏ ", self.text), theme::warn())
        } else if self.is_active() {
            Span::styled(format!("/{} ", self.text), theme::warn())
        } else {
            Span::raw("")
        }
    }
}

/// The words of a [`Filter`].
pub(crate) struct Words(Vec<String>);

impl Words {
    pub(crate) fn found_in(&self, haystack: &str) -> bool {
        if self.0.is_empty() {
            return true;
        }
        let haystack = haystack.to_lowercase();
        self.0.iter().all(|word| haystack.contains(word))
    }
}

const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

pub(crate) fn spinner(step: usize) -> char {
    SPINNER[step % SPINNER.len()]
}

/// Shorten from the front: the end of a path is the part that names it.
pub(crate) fn fit_tail(text: &str, width: usize) -> String {
    if Span::raw(text).width() <= width {
        return text.to_string();
    }
    let mut kept = String::new();
    for c in text.chars().rev() {
        if Span::raw(format!("…{c}{kept}")).width() > width {
            break;
        }
        kept.insert(0, c);
    }
    if width == 0 {
        String::new()
    } else {
        format!("…{kept}")
    }
}

/// Break styled lines at `width` cells, between words where there is one to
/// break at. Doing it here, rather than with `Paragraph::wrap`, is what makes
/// the height — and so the scroll limit — known before drawing.
pub(crate) fn wrap_lines(lines: Vec<Line<'static>>, width: u16) -> Vec<Line<'static>> {
    let width = usize::from(width.max(1));
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        if line.width() <= width {
            out.push(line);
            continue;
        }
        let base = line.style;
        let cells: Vec<(char, Style)> = line
            .spans
            .iter()
            .flat_map(|span| span.content.chars().map(|c| (c, span.style)))
            .collect();
        let mut rest = cells.as_slice();
        while !rest.is_empty() {
            let mut used = 0;
            let fits = rest
                .iter()
                .take_while(|(c, _)| {
                    used += Span::raw(c.to_string()).width();
                    used <= width
                })
                .count()
                .max(1);
            // A block state is one long word: only step back to a space that
            // does not waste most of the row.
            let cut = if fits < rest.len() {
                rest[..fits]
                    .iter()
                    .rposition(|(c, _)| *c == ' ')
                    .map(|at| at + 1)
                    .filter(|at| *at * 2 > fits)
                    .unwrap_or(fits)
            } else {
                fits
            };
            let (row, tail) = rest.split_at(cut);
            let spans = row
                .chunk_by(|a, b| a.1 == b.1)
                .map(|run| Span::styled(run.iter().map(|(c, _)| *c).collect::<String>(), run[0].1))
                .collect::<Vec<_>>();
            out.push(Line::from(spans).style(base));
            rest = tail;
        }
    }
    out
}

/// Clamp a scroll position to its content and draw the visible part. The
/// clamped value is written back, so scrolling up from the end responds to
/// the first key instead of unwinding an invisible overshoot.
pub(crate) fn draw_scrolled(
    frame: &mut Frame,
    area: Rect,
    block: Block<'static>,
    lines: Vec<Line<'static>>,
    scroll: &mut u16,
) {
    let inner = block.inner(area);
    let lines = wrap_lines(lines, inner.width);
    let total = lines.len();
    let limit = total.saturating_sub(usize::from(inner.height));
    *scroll = (*scroll).min(u16::try_from(limit).unwrap_or(u16::MAX));
    let block = if limit > 0 {
        let last = usize::from(*scroll) + usize::from(inner.height);
        block.title_bottom(
            Line::styled(format!(" {}/{total} ", last.min(total)), theme::muted()).right_aligned(),
        )
    } else {
        block
    };
    frame.render_widget(
        Paragraph::new(lines)
            .style(theme::text())
            .block(block)
            .scroll((*scroll, 0)),
        area,
    );
}

/// A centred "nothing here, and this is what to do about it".
pub(crate) fn draw_empty(frame: &mut Frame, area: Rect, headline: &str, advice: &[&str]) {
    let mut lines = vec![Line::styled(
        headline.to_string(),
        theme::text().add_modifier(Modifier::BOLD),
    )];
    lines.extend(
        advice
            .iter()
            .map(|a| Line::styled((*a).to_string(), theme::muted())),
    );
    let lines = wrap_lines(lines, area.width);
    let height = (lines.len() as u16).min(area.height);
    let slot = Rect {
        y: area.y + (area.height - height) / 3,
        height,
        ..area
    };
    frame.render_widget(Paragraph::new(lines).centered(), slot);
}

/// Which screen has the terminal.
#[allow(clippy::large_enum_variant)] // One value exists at a time.
pub(crate) enum Screen {
    Browser(BrowserState),
    Inspector(InspectorState),
    Tests(TestsState),
}

impl Screen {
    /// Whether letters are being typed into a filter rather than being keys.
    fn is_typing(&self) -> bool {
        match self {
            Self::Browser(state) => state.filter.typing,
            Self::Inspector(state) => state.filter.typing,
            Self::Tests(state) => state.filter.typing,
        }
    }
}

/// What a screen wants after a key. (`q` is handled globally, so no screen
/// currently emits `Quit`; the variant stays for one that needs to.)
#[allow(dead_code)]
#[allow(clippy::large_enum_variant)] // One value per key press, consumed at once.
pub(crate) enum Transition {
    Stay,
    To(Screen),
    Quit,
}

/// The `?` overlay. While open it owns the keyboard.
#[derive(Default)]
pub(crate) struct Help {
    pub(crate) open: bool,
    scroll: u16,
}

impl Help {
    /// `true` when the key was the overlay's.
    pub(crate) fn on_key(&mut self, key: KeyCode, typing: bool) -> bool {
        if !self.open {
            let opens = key == KeyCode::F(1) || (key == KeyCode::Char('?') && !typing);
            if opens {
                *self = Self {
                    open: true,
                    scroll: 0,
                };
            }
            return opens;
        }
        match key {
            KeyCode::Up | KeyCode::Char('k') => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll = self.scroll.saturating_add(1),
            KeyCode::Esc | KeyCode::Enter | KeyCode::F(1) | KeyCode::Char('?' | 'q') => {
                self.open = false
            }
            _ => {}
        }
        true
    }
}

/// Run the shell until the user quits. Restores the terminal on every exit
/// path, panics included.
pub(crate) fn run(initial: Screen) -> io::Result<()> {
    enable_raw_mode()?;
    // Probe the terminal's image protocol NOW — before the alternate screen
    // and before crossterm's event queue starts competing for stdin. Probing
    // lazily from inside a draw raced the event loop for the terminal's
    // reply and lost, which read as a silently blank 3D view.
    super::inspector::init_picker();
    io::stdout().execute(EnterAlternateScreen)?;
    // Mouse tracking, the same xterm sequences every mouse-aware TUI turns
    // on. Native text selection needs Shift held while this is active.
    io::stdout().execute(ratatui::crossterm::event::EnableMouseCapture)?;
    // Bracketed paste is how a terminal delivers a *dropped file*: the path
    // arrives as one paste event instead of a burst of keystrokes.
    io::stdout().execute(ratatui::crossterm::event::EnableBracketedPaste)?;
    // A panic mid-draw must not leave the user's shell in raw mode — but
    // ONLY an uncaught main-thread panic may touch the terminal. Worker
    // threads panic on purpose (the harness refuses unsimulable structures)
    // and are caught into broken rows; letting the hook restore the screen
    // and print for those painted panic text over the whole UI, once per
    // broken file.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() == Some("main") {
            let _ = disable_raw_mode();
            let _ = io::stdout().execute(ratatui::crossterm::event::DisableBracketedPaste);
            let _ = io::stdout().execute(ratatui::crossterm::event::DisableMouseCapture);
            let _ = io::stdout().execute(LeaveAlternateScreen);
            default_hook(info);
        }
    }));

    let backend = ratatui::backend::CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    let result = event_loop(&mut terminal, initial);

    let _ = std::panic::take_hook();
    disable_raw_mode()?;
    io::stdout().execute(ratatui::crossterm::event::DisableBracketedPaste)?;
    io::stdout().execute(ratatui::crossterm::event::DisableMouseCapture)?;
    io::stdout().execute(LeaveAlternateScreen)?;
    result
}

fn event_loop(
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    initial: Screen,
) -> io::Result<()> {
    let mut shell = Shell::new(initial);
    loop {
        let animating = shell.advance();
        // A swapped image engine or protocol leaves the old escape's pixels
        // in cells ratatui's diff sees as unchanged; only a full repaint
        // evicts the ghost.
        if shell.take_hard_clear() {
            terminal.clear()?;
        }
        // Frames paint atomically where the terminal supports synchronized
        // output (mode 2026) — no half-drawn image under a half-drawn UI.
        let _ = io::stdout().execute(ratatui::crossterm::terminal::BeginSynchronizedUpdate);
        terminal.draw(|frame| shell.draw(frame))?;
        let _ = io::stdout().execute(ratatui::crossterm::terminal::EndSynchronizedUpdate);

        // A moving camera wants the next frame soon; anything else can idle.
        let wait = Duration::from_millis(if animating { 12 } else { 50 });
        if !event::poll(wait)? {
            continue;
        }
        // Drain the whole queue before the next draw.
        loop {
            if shell.on_event(event::read()?) {
                return Ok(());
            }
            if !event::poll(Duration::ZERO)? {
                break;
            }
        }
    }
}

/// Everything the event loop holds between frames, apart from the terminal.
pub(crate) struct Shell {
    pub(crate) screen: Screen,
    // Tab toggles between two *kept* sides: the world (browser/inspector)
    // and the tests screen. Each side parks here while the other is up, so
    // tabbing away and back never rebuilds a screen — and never rescans a
    // corpus — unless the user has moved to a file the parked run does not
    // cover.
    world: Option<Screen>,
    tests: Option<TestsState>,
    pub(crate) help: Help,
    // Where the last press/drag sat, for orbiting (left) and panning
    // (right) by mouse. `Some` only when the press landed on a 3D pane.
    drag_from: Option<(u16, u16)>,
    pan_from: Option<(u16, u16)>,
    hard_clear: bool,
}

impl Shell {
    pub(crate) fn new(screen: Screen) -> Self {
        Self {
            screen,
            world: None,
            tests: None,
            help: Help::default(),
            drag_from: None,
            pan_from: None,
            hard_clear: false,
        }
    }

    /// Progress live screens between keys. `true` while something is moving
    /// and the next frame should not wait.
    fn advance(&mut self) -> bool {
        let next = match &mut self.screen {
            Screen::Tests(state) => {
                state.drain_events();
                state.take_ready()
            }
            Screen::Browser(state) => {
                state.drain_events();
                state.take_ready().map(InspectorState::new)
            }
            Screen::Inspector(state) => {
                state.drain_events();
                return state.animate(std::time::Instant::now());
            }
        };
        // A background file-open that just finished opens the inspector.
        if let Some(inspector) = next {
            self.apply(Transition::To(Screen::Inspector(inspector)));
        }
        false
    }

    fn take_hard_clear(&mut self) -> bool {
        let wanted = match &mut self.screen {
            Screen::Inspector(state) => state.take_hard_clear(),
            _ => false,
        };
        std::mem::take(&mut self.hard_clear) || wanted
    }

    fn draw(&mut self, frame: &mut Frame) {
        draw(frame, &mut self.screen, &mut self.help);
    }

    /// Run `f` over the owned screen.
    fn step(
        &mut self,
        f: impl FnOnce(Screen, &mut Option<Screen>, &mut Option<TestsState>) -> (Screen, bool),
    ) -> bool {
        let placeholder = Screen::Tests(TestsState::parked());
        let screen = std::mem::replace(&mut self.screen, placeholder);
        let (next, quit) = f(screen, &mut self.world, &mut self.tests);
        self.screen = next;
        quit
    }

    fn apply(&mut self, transition: Transition) -> bool {
        self.step(|screen, world, tests| settle(screen, transition, world, tests))
    }

    fn press(&mut self, key: KeyCode) -> bool {
        self.step(|screen, world, tests| handle_key(screen, key, world, tests))
    }

    /// `true` means quit.
    pub(crate) fn on_event(&mut self, event: Event) -> bool {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => self.on_key(key),
            Event::Paste(text) => {
                // A file dropped onto the terminal: the path arrives as a
                // paste. Open what it names — files in the inspector,
                // directories in the browser.
                if let Some(next) = open_dropped_path(&text) {
                    self.help.open = false;
                    self.hard_clear = true;
                    self.screen = next;
                }
                false
            }
            Event::Mouse(mouse) if !self.help.open => self.on_mouse(mouse),
            _ => false,
        }
    }

    fn on_key(&mut self, key: KeyEvent) -> bool {
        // Raw mode swallows the signal, so ctrl-c has to be honoured by hand.
        // (AltGr arrives as ctrl+alt and types real characters.)
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT)
        {
            return key.code == KeyCode::Char('c');
        }
        let was_open = self.help.open;
        if self.help.on_key(key.code, self.screen.is_typing()) {
            // Image protocols paint outside the cell grid; the overlay and
            // the picture have to take turns.
            self.hard_clear |= was_open != self.help.open;
            return false;
        }
        self.press(key.code)
    }

    fn on_mouse(&mut self, mouse: MouseEvent) -> bool {
        let (x, y) = (mouse.column, mouse.row);
        let over_view = matches!(&self.screen, Screen::Inspector(s) if s.over_view(x, y));
        match mouse.kind {
            // The wheel zooms a hovered 3D pane and scrolls a hovered report;
            // everywhere else it is the arrows it stands for.
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = matches!(mouse.kind, MouseEventKind::ScrollUp);
                let handled = match &mut self.screen {
                    Screen::Inspector(state) if over_view => {
                        state.zoom_by(if up { 1.15 } else { 1.0 / 1.15 });
                        true
                    }
                    Screen::Tests(state) => state.scroll_report_at(x, y, up),
                    _ => false,
                };
                if !handled {
                    self.press(if up { KeyCode::Up } else { KeyCode::Down });
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                // Header chips first: browse/tests toggle sides exactly like
                // Tab.
                if y == 0 {
                    let is_tests = matches!(&self.screen, Screen::Tests(_));
                    let (browse, tests) = header_chips();
                    if (browse.contains(&x) && is_tests) || (tests.contains(&x) && !is_tests) {
                        self.step(|screen, world, tests| {
                            (toggle_sides(screen, world, tests), false)
                        });
                    }
                    return false;
                }
                // A press on a 3D pane arms drag-orbit; anywhere else it is a
                // click the screen resolves.
                self.drag_from = over_view.then_some((x, y));
                if !over_view {
                    let transition = match &mut self.screen {
                        Screen::Inspector(state) => {
                            state.click(x, y);
                            Transition::Stay
                        }
                        Screen::Browser(state) => state.click(x, y),
                        Screen::Tests(state) => state.click(x, y),
                    };
                    return self.apply(transition);
                }
            }
            MouseEventKind::Down(MouseButton::Right) => {
                self.pan_from = over_view.then_some((x, y));
            }
            MouseEventKind::Drag(button) => {
                let from = match button {
                    MouseButton::Left => &mut self.drag_from,
                    MouseButton::Right => &mut self.pan_from,
                    MouseButton::Middle => return false,
                };
                let Some((fx, fy)) = from.replace((x, y)) else {
                    // The press was not on a 3D pane, so this drag is not ours.
                    *from = None;
                    return false;
                };
                let dx = f32::from(x) - f32::from(fx);
                let dy = f32::from(y) - f32::from(fy);
                if let Screen::Inspector(state) = &mut self.screen {
                    match button {
                        MouseButton::Left => state.orbit_drag(dx, dy),
                        _ => state.pan_drag(dx, dy),
                    }
                }
            }
            MouseEventKind::Up(_) => {
                self.drag_from = None;
                self.pan_from = None;
                if let Screen::Inspector(state) = &mut self.screen {
                    state.end_drag();
                }
            }
            _ => {}
        }
        false
    }
}

/// Resolve a paste as a dropped path: unescape the shell-isms terminals
/// wrap drops in (`\ `, quotes, `file://`), and open what remains if it
/// exists. `None` for pastes that are not paths — a stray paste must not
/// yank the screen away.
pub(crate) fn open_dropped_path(text: &str) -> Option<Screen> {
    let cleaned = text.trim().trim_matches('\'').trim_matches('"');
    let cleaned = cleaned.strip_prefix("file://").unwrap_or(cleaned);
    let cleaned = cleaned.replace("\\ ", " ");
    let path = std::path::PathBuf::from(cleaned.trim());
    if path.is_file() {
        Some(match crate::model::gather(&path) {
            Ok(report) => Screen::Inspector(InspectorState::new(report)),
            // A drop that silently does nothing reads as a broken drop: land
            // on the file, with the reason it would not open.
            Err(why) => {
                let dir = path.parent().unwrap_or(std::path::Path::new("."));
                let mut browser = BrowserState::new(dir.to_path_buf());
                if let Some(name) = path.file_name() {
                    browser.select(name);
                }
                browser.status = Some(why);
                Screen::Browser(browser)
            }
        })
    } else if path.is_dir() {
        Some(Screen::Browser(BrowserState::new(path)))
    } else {
        None
    }
}

pub(crate) fn handle_key(
    mut screen: Screen,
    code: KeyCode,
    world: &mut Option<Screen>,
    tests: &mut Option<TestsState>,
) -> (Screen, bool) {
    match code {
        // While a filter is being typed, characters belong to it; everywhere
        // else `q` quits.
        KeyCode::Char('q') if !screen.is_typing() => return (screen, true),
        // Tab swaps sides; Esc on a tests screen with nothing left to close
        // means the same "back to what I was looking at".
        KeyCode::Tab => return (toggle_sides(screen, world, tests), false),
        KeyCode::Esc if matches!(&screen, Screen::Tests(state) if !state.esc_has_work()) => {
            return (toggle_sides(screen, world, tests), false);
        }
        // An inspector opened from a test row goes back to that row.
        KeyCode::Esc
            if matches!(&screen, Screen::Inspector(state)
                if state.from_tests && !state.esc_has_work()) =>
        {
            if let Some(parked) = tests.take() {
                return (Screen::Tests(parked), false);
            }
        }
        _ => {}
    }
    let transition = match &mut screen {
        Screen::Browser(state) => state.on_key(code),
        Screen::Inspector(state) => state.on_key(code),
        Screen::Tests(state) => state.on_key(code),
    };
    settle(screen, transition, world, tests)
}

/// Carry out what a screen asked for. Crossing between the world and the
/// tests parks the side being left, so the way back finds it intact.
fn settle(
    screen: Screen,
    transition: Transition,
    world: &mut Option<Screen>,
    tests: &mut Option<TestsState>,
) -> (Screen, bool) {
    match transition {
        Transition::Stay => (screen, false),
        Transition::Quit => (screen, true),
        Transition::To(next) => {
            match (screen, &next) {
                (Screen::Tests(state), Screen::Browser(_) | Screen::Inspector(_)) => {
                    *tests = Some(state);
                }
                (Screen::Tests(_), Screen::Tests(_)) => {}
                (side, Screen::Tests(_)) => *world = Some(side),
                _ => {}
            }
            (next, false)
        }
    }
}

/// The Tab semantics: park the current side, resume the other.
///
/// Leaving the world for tests, the parked run is reused only when it
/// covers what the user is looking at — tabbing from an inspector whose
/// file the run never touched builds a fresh run scoped to *that file*,
/// and tabbing from the browser scopes to *its* directory, never to the
/// process working directory.
fn toggle_sides(
    screen: Screen,
    world: &mut Option<Screen>,
    tests: &mut Option<TestsState>,
) -> Screen {
    let scope = match &screen {
        Screen::Tests(_) => None,
        Screen::Inspector(state) => Some(state.report.path.clone()),
        Screen::Browser(state) => Some(state.dir.clone()),
    };
    match (screen, scope) {
        (Screen::Tests(state), _) => {
            *tests = Some(state);
            world.take().unwrap_or_else(|| {
                Screen::Browser(BrowserState::new(
                    std::env::current_dir().unwrap_or_else(|_| ".".into()),
                ))
            })
        }
        (world_screen, scope) => {
            let scope = scope.unwrap_or_default();
            let mut next = match tests.take() {
                Some(parked) if parked.covers(&scope) => parked,
                _ => TestsState::scoped(scope.clone()),
            };
            next.focus(&scope);
            *world = Some(world_screen);
            Screen::Tests(next)
        }
    }
}

const TITLE: &str = concat!(" nucleation ", env!("CARGO_PKG_VERSION"), " ");
const BROWSE: &str = " browse ";
const TESTS: &str = " tests ";

/// The columns the two header chips occupy — drawn from and clicked against
/// the same arithmetic, so they cannot drift apart when the version changes.
pub(crate) fn header_chips() -> (Range<u16>, Range<u16>) {
    let browse = TITLE.len() as u16;
    let tests = browse + BROWSE.len() as u16 + 1;
    (
        browse..browse + BROWSE.len() as u16,
        tests..tests + TESTS.len() as u16,
    )
}

pub(crate) fn draw(frame: &mut Frame, screen: &mut Screen, help: &mut Help) {
    let area = frame.area();
    frame.render_widget(Block::default().style(theme::base()), area);
    if area.width < 40 || area.height < 10 {
        draw_empty(
            frame,
            area,
            "a little more room, please",
            &["this needs at least 40×10"],
        );
        return;
    }
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(area);

    let chip = |on: bool| if on { theme::chip() } else { theme::muted() };
    let on_tests = matches!(screen, Screen::Tests(_));
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(TITLE, theme::accent().add_modifier(Modifier::BOLD)),
            Span::styled(BROWSE, chip(!on_tests)),
            Span::raw(" "),
            Span::styled(TESTS, chip(on_tests)),
            Span::styled("  tab switches", theme::muted()),
        ])),
        header,
    );

    match screen {
        Screen::Browser(state) => super::browser::draw(frame, body, state),
        Screen::Inspector(state) => {
            state.covered = help.open;
            super::inspector::draw(frame, body, state);
        }
        Screen::Tests(state) => super::tests_screen::draw(frame, body, state),
    }

    let hints = if screen.is_typing() {
        vec![("type", "to filter"), ("enter", "keep"), ("esc", "clear")]
    } else {
        match screen {
            Screen::Browser(state) => state.hints(),
            Screen::Inspector(state) => state.hints(),
            Screen::Tests(state) => state.hints(),
        }
    };
    frame.render_widget(Paragraph::new(hint_line(&hints, footer.width)), footer);

    if help.open {
        draw_help(frame, body, screen, help);
    }
}

/// Key hints, dropped from the end when the terminal is narrow. The way to
/// the full list is always the last thing standing.
fn hint_line(hints: &[(&'static str, &'static str)], width: u16) -> Line<'static> {
    let render = |(key, what): (&'static str, &'static str)| {
        [
            Span::styled(format!(" {key}"), theme::accent()),
            Span::styled(format!(" {what} "), theme::muted()),
        ]
    };
    let more = render(("?", "help"));
    let mut left = usize::from(width).saturating_sub(more.iter().map(Span::width).sum());
    let mut spans = Vec::new();
    for hint in hints {
        let pair = render(*hint);
        let cells: usize = pair.iter().map(Span::width).sum();
        let Some(rest) = left.checked_sub(cells) else {
            break;
        };
        left = rest;
        spans.extend(pair);
    }
    spans.extend(more);
    Line::from(spans)
}

type Keys = &'static [(&'static str, &'static str)];

const EVERYWHERE: Keys = &[
    ("tab", "switch between browsing and tests"),
    ("/", "filter; words are ANDed, esc clears"),
    ("?  F1", "this help"),
    ("q  ctrl-c", "quit"),
    ("drop a file", "open it (paste of its path works too)"),
];
const BROWSER_KEYS: Keys = &[
    ("↑↓  j k", "move"),
    ("enter  →", "open; on an oracle world, run its plots"),
    ("t", "test the selected file, folder or world"),
    ("←  h  bksp", "up a folder"),
    ("r", "re-read the folder"),
];
const TESTS_KEYS: Keys = &[
    ("↑↓  j k", "move; with a report open, between its cases"),
    ("enter", "open or close the report"),
    ("f  F", "next / previous failure, across files"),
    ("n  p", "next / previous case or plot, across files"),
    ("c  C", "next / previous category of plots, or folder"),
    ("s", "show all · problems · passed · untested"),
    ("e", "fold or unfold the event log"),
    ("[  ]", "previous / next file, keeping the report open"),
    ("J  K", "a page of cases, or of files, down / up"),
    ("pgup pgdn", "scroll the report"),
    ("r", "render the case in 3D to a GIF; the report says where"),
    ("i", "inspect the file, or the selected oracle plot"),
    ("a  R", "run everything again / just this file"),
    ("esc", "close the report, clear filters, then go back"),
];
const INSPECTOR_KEYS: Keys = &[
    ("1-4  ← →", "tabs"),
    ("↑↓  j k", "scroll"),
    ("n  p", "next / previous test case"),
    ("esc", "back"),
];
const CAMERA_KEYS: Keys = &[
    ("← → ↑ ↓", "orbit (h j k l too)"),
    (
        "H J K L",
        "pan along the build, a fifth of the pane at a time",
    ),
    ("+  -", "zoom; the wheel works as well"),
    (
        "t  f  s",
        "from the top / front / side; f or s again, the far side",
    ),
    (
        "5  d",
        "square up on the display, whichever side its lamps are on",
    ),
    ("0", "reset the camera"),
    ("space", "turntable on or off"),
    ("drag", "orbit; right-drag pans"),
    ("v", "next image protocol, if the picture looks wrong"),
];

fn draw_help(frame: &mut Frame, area: Rect, screen: &Screen, help: &mut Help) {
    let sections: &[(&str, Keys)] = match screen {
        Screen::Browser(_) => &[("browse", BROWSER_KEYS), ("everywhere", EVERYWHERE)],
        Screen::Tests(_) => &[("tests", TESTS_KEYS), ("everywhere", EVERYWHERE)],
        Screen::Inspector(_) => &[
            ("inspect", INSPECTOR_KEYS),
            ("3d view", CAMERA_KEYS),
            ("everywhere", EVERYWHERE),
        ],
    };
    let mut lines = Vec::new();
    for (index, (name, keys)) in sections.iter().enumerate() {
        if index > 0 {
            lines.push(Line::default());
        }
        lines.push(Line::styled(
            format!(" {name}"),
            theme::text().add_modifier(Modifier::BOLD),
        ));
        for (key, what) in *keys {
            lines.push(Line::from(vec![
                Span::styled(format!(" {key:<13}"), theme::accent()),
                Span::styled(*what, theme::text()),
            ]));
        }
    }
    let width = area.width.min(66);
    let height = area.height.min(lines.len() as u16 + 2);
    let slot = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };
    frame.render_widget(Clear, slot);
    let block = theme::focused_panel()
        .style(theme::base())
        .title(" keyboard ")
        .title_bottom(Line::styled(" esc closes ", theme::muted()));
    draw_scrolled(frame, slot, block, lines, &mut help.scroll);
}
