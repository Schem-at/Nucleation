//! The inspector: one file's [`FileReport`] across four tabs.

use std::path::Path;
use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState, Paragraph, Row, Table, Tabs};
use ratatui::Frame;

use super::app::{draw_empty, draw_scrolled, fit_tail, theme, Filter, Screen, Transition};
use super::browser::{human_bytes, BrowserState};
use super::tests_screen::case_report;
use super::voxel::{self, Camera};
use crate::commands::test::CaseRun;
use crate::model::FileReport;

const TABS: [&str; 4] = ["1 overview", "2 entities", "3 test", "4 view"];
const OVERVIEW: usize = 0;
const ENTITIES: usize = 1;
const TEST: usize = 2;
const VIEW: usize = 3;

pub(crate) struct InspectorState {
    pub(crate) report: FileReport,
    /// Which case the test tab is showing, for suites with several.
    pub(crate) case_cursor: usize,
    pub(crate) camera: Camera,
    /// Where it started, and goes back to on `0`.
    home: Camera,
    /// Where the keyboard sent the camera; it eases there over a few frames.
    /// The mouse moves `camera` itself, so a drag never lags the hand.
    pub(crate) goal: Option<Camera>,
    /// The turntable (space).
    pub(crate) spinning: bool,
    dragging: bool,
    last_step: Option<Instant>,
    /// The encoded frame for the current (camera, area) — kept until either
    /// changes so a redraw is a no-op, not a re-render.
    pub(crate) view: Option<(ViewKey, Picture)>,
    /// The meshed GPU pipeline's state, when this build was compiled with
    /// the `render` feature and a resource pack is discoverable.
    #[cfg(feature = "render")]
    pub(crate) gpu: GpuMesh,
    /// A live protocol override (`v` cycles it). Terminals sometimes claim
    /// a protocol they do not render — the probe cannot see the screen, but
    /// the user can, so the user gets the knob.
    pub(crate) protocol: Option<ratatui_image::picker::ProtocolType>,
    /// Index into [`TABS`].
    pub(crate) tab: usize,
    pub(crate) scroll: [u16; 3],
    /// Narrows the palette, the entity lists and the case list alike.
    pub(crate) filter: Filter,
    /// Opened from a test row: Esc returns there, not to the browser.
    pub(crate) from_tests: bool,
    /// How the case it was opened from went, for the test tab.
    pub(crate) last_run: Option<CaseRun>,
    /// An overlay is up, so the picture must not be painted under it.
    pub(crate) covered: bool,
    /// Where the tab bar, the test tab's case list, and the 3D panes landed
    /// last frame — what a mouse click is resolved against.
    pub(crate) hit_tabs: Rect,
    pub(crate) hit_cases: Option<(Rect, usize)>,
    pub(crate) hit_view: Rect,
    /// Set when the image engine or protocol swapped: the next frame needs
    /// a full terminal clear to evict the previous image's ghost.
    pub(crate) hard_clear: bool,
}

impl InspectorState {
    pub(crate) fn new(report: FileReport) -> Self {
        #[cfg(feature = "render")]
        let gpu = {
            let path = report.path.clone();
            GpuMesh::start(move || {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                let manager = nucleation::formats::manager::get_manager();
                let manager = manager.lock().map_err(|e| e.to_string())?;
                manager.read(&bytes).map_err(|e| format!("{e:?}"))
            })
        };
        let camera = report
            .voxels
            .as_ref()
            .map_or(Camera::HOME, |grid| Camera::home(voxel::size(grid)));
        Self {
            report,
            case_cursor: 0,
            camera,
            home: camera,
            goal: None,
            spinning: false,
            dragging: false,
            last_step: None,
            view: None,
            #[cfg(feature = "render")]
            gpu,
            protocol: None,
            tab: OVERVIEW,
            scroll: [0, 0, 0],
            filter: Filter::default(),
            from_tests: false,
            last_run: None,
            covered: false,
            hit_tabs: Rect::default(),
            hit_cases: None,
            hit_view: Rect::default(),
            hard_clear: false,
        }
    }

    /// One plot of an oracle world, by id or by its case's name. The plot is
    /// a box inside the world's regions rather than a file of its own, so it
    /// is lifted out through the structure template the runner uses.
    pub(crate) fn for_plot(world: &Path, name: &str) -> Result<Self, String> {
        let scanned = mc_test::oracle_world::scan::scan(world)?;
        let plot = scanned
            .plots
            .iter()
            .find(|plot| plot.spec.id == name || plot.spec.case.name == name)
            .ok_or_else(|| format!("{name}: no readable plot by that name in the world"))?;
        let bytes = plot.template_nbt_bytes()?;
        let schematic = nucleation::formats::structure_nbt::from_structure_nbt(&bytes)
            .map_err(|e| format!("{name}: {e:?}"))?;
        let report = crate::model::from_schematic(
            world.join(&plot.spec.id),
            bytes.len() as u64,
            format!("oracle plot · {}", plot.spec.category),
            &schematic,
        );
        Ok(Self {
            // There is no file at that path for the mesher to read; hand it
            // the build directly.
            #[cfg(feature = "render")]
            gpu: GpuMesh::start(move || Ok(schematic)),
            ..Self::new(report)
        })
    }

    /// Bring along the run this was opened from, with its case selected.
    pub(crate) fn show_run(&mut self, run: CaseRun) {
        let cases = self.report.embedded_test.iter().flat_map(|t| &t.case_views);
        if let Some(case) = cases.into_iter().position(|case| case.name == run.name) {
            self.case_cursor = case;
        }
        self.last_run = Some(run);
    }

    /// One-shot read of the hard-clear request.
    pub(crate) fn take_hard_clear(&mut self) -> bool {
        std::mem::take(&mut self.hard_clear)
    }

    /// Poll the background mesher; invalidate the frame cache when the mesh
    /// arrives so the next draw upgrades to the GPU path.
    #[cfg(feature = "render")]
    pub(crate) fn drain_events(&mut self) {
        if self.gpu.poll() {
            self.view = None;
            self.hard_clear = true;
        }
    }

    #[cfg(not(feature = "render"))]
    pub(crate) fn drain_events(&mut self) {}

    /// Move the camera along; `true` while it is still going.
    pub(crate) fn animate(&mut self, now: Instant) -> bool {
        let seconds = self
            .last_step
            .map_or(1.0 / 60.0, |last| now.duration_since(last).as_secs_f32());
        if !self.has_camera() || self.covered || (self.goal.is_none() && !self.spinning) {
            self.last_step = None;
            return false;
        }
        self.last_step = Some(now);
        if let Some(goal) = self.goal {
            let (camera, arrived) = self.camera.ease(goal, seconds);
            self.camera = camera;
            if arrived {
                self.goal = None;
            }
        } else if !self.dragging {
            self.camera = self.camera.orbited(0.6 * seconds.min(0.25), 0.0);
        }
        self.goal.is_some() || self.spinning
    }

    /// Whether this tab shows the 3D preview.
    fn has_camera(&self) -> bool {
        self.report.voxels.is_some() && matches!(self.tab, OVERVIEW | VIEW)
    }

    /// Steer from wherever the camera is already heading, so held keys add up
    /// instead of restarting the movement.
    fn steer(&mut self, change: impl FnOnce(Camera) -> Camera) {
        self.goal = Some(change(self.goal.unwrap_or(self.camera)));
    }

    pub(crate) fn esc_has_work(&self) -> bool {
        self.filter.typing || self.filter.is_active()
    }

    pub(crate) fn on_key(&mut self, key: KeyCode) -> Transition {
        if self.filter.typing && self.filter.on_key(key) {
            self.scroll = [0; 3];
            self.settle_case();
            return Transition::Stay;
        }
        if self.has_camera() && self.camera_key(key) {
            return Transition::Stay;
        }
        match key {
            KeyCode::Esc if self.esc_has_work() => {
                self.filter.clear();
                self.scroll = [0; 3];
            }
            KeyCode::Esc => {
                let dir = match self.report.path.parent() {
                    // A bare file name has a parent, and it is empty.
                    Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
                    _ => ".".into(),
                };
                let mut browser = BrowserState::new(dir);
                // Land on the file we were inspecting, not on row zero.
                if let Some(name) = self.report.path.file_name() {
                    browser.select(name);
                }
                return Transition::To(Screen::Browser(browser));
            }
            KeyCode::Char('/') if self.tab != VIEW => self.filter.typing = true,
            KeyCode::Char(c @ '1'..='4') => self.tab = c as usize - '1' as usize,
            KeyCode::Left => self.tab = self.tab.saturating_sub(1),
            KeyCode::Right => self.tab = (self.tab + 1).min(VIEW),
            KeyCode::Char('n') if self.tab == TEST => self.step_case(true),
            KeyCode::Char('p') if self.tab == TEST => self.step_case(false),
            KeyCode::Up | KeyCode::Char('k') => self.scroll_by(-1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_by(1),
            KeyCode::PageUp => self.scroll_by(-20),
            KeyCode::PageDown => self.scroll_by(20),
            KeyCode::Home | KeyCode::Char('g') => self.scroll_by(-60_000),
            KeyCode::End | KeyCode::Char('G') => self.scroll_by(60_000),
            _ => {}
        }
        Transition::Stay
    }

    /// Keys that move the camera. The arrows and letters only do so on the
    /// view tab; the overview's preview answers to the ones with no other job.
    fn camera_key(&mut self, key: KeyCode) -> bool {
        match key {
            KeyCode::Char('+' | '=') => self.steer(|c| c.zoomed(1.25)),
            KeyCode::Char('-' | '_') => self.steer(|c| c.zoomed(1.0 / 1.25)),
            KeyCode::Char('0') => {
                self.spinning = false;
                let home = self.home;
                self.steer(|c| Camera {
                    zoom: 1.0,
                    pan: [0.0; 3],
                    ..c.facing(home.yaw, home.pitch)
                });
            }
            KeyCode::Char('5' | 'd' | 'D') => {
                self.spinning = false;
                let aspect = self.aspect();
                if let Some(grid) = &self.report.voxels {
                    let (dims, display) = (voxel::size(grid), voxel::display(grid));
                    self.steer(|c| c.squared_up(dims, aspect, &display));
                }
            }
            KeyCode::Char(' ') => self.spinning = !self.spinning,
            // Cycle the image protocol: the probe's answer is a claim, the
            // eye is the test. One keypress reaches half-blocks, which
            // render everywhere.
            KeyCode::Char('v') => {
                let current = self.protocol.unwrap_or_else(|| picker().protocol_type());
                self.protocol = Some(current.next());
                self.view = None;
                self.hard_clear = true;
            }
            _ if self.tab != VIEW => return false,
            KeyCode::Left | KeyCode::Char('h') => self.steer(|c| c.orbited(-0.2, 0.0)),
            KeyCode::Right | KeyCode::Char('l') => self.steer(|c| c.orbited(0.2, 0.0)),
            KeyCode::Up | KeyCode::Char('k') => self.steer(|c| c.orbited(0.0, 0.12)),
            KeyCode::Down | KeyCode::Char('j') => self.steer(|c| c.orbited(0.0, -0.12)),
            KeyCode::Char('H') => self.pan_by(-PAN_STEP, 0.0),
            KeyCode::Char('L') => self.pan_by(PAN_STEP, 0.0),
            KeyCode::Char('K') => self.pan_by(0.0, PAN_STEP),
            KeyCode::Char('J') => self.pan_by(0.0, -PAN_STEP),
            KeyCode::Char('t') => self.steer(Camera::top_view),
            KeyCode::Char('f') => self.steer(|c| or_opposite(c, c.front_view())),
            KeyCode::Char('s') => self.steer(|c| or_opposite(c, c.side_view())),
            _ => return false,
        }
        true
    }

    /// Width over height of the 3D pane, a cell being half as wide as tall.
    fn aspect(&self) -> f32 {
        let cols = f32::from(self.hit_view.width.max(1));
        cols / (f32::from(self.hit_view.height.max(1)) * 2.0)
    }

    /// Slide along the build by fractions of the pane.
    fn pan_by(&mut self, across: f32, along: f32) {
        let aspect = self.aspect();
        if let Some(dims) = self.report.voxels.as_ref().map(voxel::size) {
            self.steer(|c| c.panned(dims, aspect, across, along));
        }
    }

    fn scroll_by(&mut self, delta: i32) {
        // The far end is clamped against the content when it is drawn.
        if let Some(scroll) = self.scroll.get_mut(self.tab) {
            *scroll = (i32::from(*scroll) + delta).clamp(0, 60_000) as u16;
        }
    }

    /// The test tab's cases, as the filter leaves them.
    pub(crate) fn visible_cases(&self) -> Vec<usize> {
        let Some(test) = &self.report.embedded_test else {
            return Vec::new();
        };
        test.case_views
            .iter()
            .enumerate()
            .filter(|(_, case)| self.filter.matches(&case.name))
            .map(|(index, _)| index)
            .collect()
    }

    fn step_case(&mut self, forward: bool) {
        let cases = self.visible_cases();
        if cases.is_empty() {
            return;
        }
        let here = cases.iter().position(|c| *c == self.case_cursor);
        let step = if forward { 1 } else { cases.len() - 1 };
        self.case_cursor = cases[(here.unwrap_or(0) + step) % cases.len()];
        self.scroll[TEST] = 0;
    }

    fn settle_case(&mut self) {
        let cases = self.visible_cases();
        if !cases.contains(&self.case_cursor) {
            if let Some(first) = cases.first() {
                self.case_cursor = *first;
            }
        }
    }

    /// Whether a mouse position sits on a 3D pane — the gate for drag-orbit
    /// and wheel-zoom.
    pub(crate) fn over_view(&self, x: u16, y: u16) -> bool {
        self.hit_view.contains((x, y).into())
    }

    /// A mouse drag on the view pane: cells travelled → orbit radians.
    /// Grab-the-model sense: dragging right pulls the build rightward.
    pub(crate) fn orbit_drag(&mut self, dx: f32, dy: f32) {
        self.take_the_wheel();
        self.camera = self.camera.orbited(-dx * 0.03, -dy * 0.05);
    }

    /// The hand is on the camera: drop any movement in progress.
    fn take_the_wheel(&mut self) {
        self.goal = None;
        self.dragging = true;
    }

    /// The button came up, so the next frame can be drawn at full detail.
    pub(crate) fn end_drag(&mut self) {
        self.dragging = false;
    }

    /// A right-drag pan: cells travelled, converted to a world offset using
    /// the camera basis *now* and frozen — the build follows the cursor, and
    /// a later orbit revolves around wherever it was left.
    pub(crate) fn pan_drag(&mut self, dx_cells: f32, dy_cells: f32) {
        self.take_the_wheel();
        let across = -dx_cells / f32::from(self.hit_view.width.max(1));
        let along = dy_cells / f32::from(self.hit_view.height.max(1));
        let aspect = self.aspect();
        if let Some(dims) = self.report.voxels.as_ref().map(voxel::size) {
            self.camera = self.camera.panned(dims, aspect, across, along);
        }
    }

    /// A wheel step over the view pane.
    pub(crate) fn zoom_by(&mut self, factor: f32) {
        self.goal = None;
        self.camera = self.camera.zoomed(factor);
    }

    /// A left click, resolved against last frame's layout: the tab bar
    /// switches tabs, the test tab's case list selects a case.
    pub(crate) fn click(&mut self, x: u16, y: u16) {
        let tabs = self.hit_tabs;
        if y == tabs.y && x >= tabs.x {
            // The Tabs widget lays titles out as ` title ` around a one-cell
            // divider; walk the same arithmetic.
            let mut cursor = tabs.x + 1;
            for (index, title) in TABS.iter().enumerate() {
                let end = cursor + title.len() as u16 + 1;
                if x >= cursor && x < end {
                    self.tab = index;
                    return;
                }
                cursor = end + 2;
            }
            return;
        }
        if let Some((area, offset)) = self.hit_cases {
            let inside = x >= area.x
                && x < area.x + area.width
                && y > area.y
                && y + 1 < area.y + area.height;
            if self.tab == TEST && inside {
                let row = offset + usize::from(y - area.y - 1);
                if let Some(&case) = self.visible_cases().get(row) {
                    self.case_cursor = case;
                    self.scroll[TEST] = 0;
                }
            }
        }
    }

    pub(crate) fn hints(&self) -> Vec<(&'static str, &'static str)> {
        if self.tab == VIEW {
            return vec![
                ("arrows", "orbit"),
                ("HJKL", "pan"),
                ("+ -", "zoom"),
                ("t f s", "top front side"),
                ("5", "display"),
                ("0", "reset"),
                ("space", "spin"),
                ("v", "protocol"),
                ("1-4", "tabs"),
                ("esc", "back"),
            ];
        }
        let mut hints = vec![("1-4", "tabs"), ("↑↓", "scroll"), ("/", "filter")];
        if self.tab == TEST {
            hints.push(("n p", "case"));
        }
        if self.has_camera() {
            hints.push(("+ -", "zoom"));
            hints.push(("5", "display"));
            hints.push(("space", "spin"));
        }
        hints.extend([("tab", "run its tests"), ("esc", "back"), ("q", "quit")]);
        hints
    }
}

/// How far one key press pans, as a fraction of the pane.
const PAN_STEP: f32 = 0.2;

/// `view`, or when already there, the same from the far side.
fn or_opposite(camera: Camera, view: Camera) -> Camera {
    if camera.faces_like(view) {
        view.opposite()
    } else {
        view
    }
}

/// A finished frame, ready to be put on screen again.
pub(crate) enum Picture {
    /// Two pixels to a cell, drawn as half-blocks. Done here because the
    /// image library resamples on the way, and that smears a frame which
    /// already has exactly the right size.
    Cells(image::RgbaImage),
    Encoded(ratatui_image::protocol::StatefulProtocol),
}

/// Paint an image of one pixel by two per cell.
fn paint_cells(buffer: &mut Buffer, area: Rect, image: &image::RgbaImage) {
    let color = |x: u16, y: u16| {
        let [r, g, b, _] = image.get_pixel(u32::from(x), u32::from(y)).0;
        Color::Rgb(r, g, b)
    };
    for y in 0..area.height.min((image.height() / 2) as u16) {
        for x in 0..area.width.min(image.width() as u16) {
            let (upper, lower) = (color(x, y * 2), color(x, y * 2 + 1));
            if let Some(cell) = buffer.cell_mut((area.x + x, area.y + y)) {
                // Even cells stay blank, so copied text is not all blocks.
                cell.set_char(if upper == lower { ' ' } else { '▀' });
                cell.set_fg(upper).set_bg(lower);
            }
        }
    }
}

/// What the cached frame was rendered for. Any difference forces a re-render.
#[derive(PartialEq, Clone, Copy)]
pub(crate) struct ViewKey {
    camera: Camera,
    cols: u16,
    rows: u16,
    /// Which engine drew the cached frame — a mesh arriving mid-session
    /// must invalidate raycast frames.
    gpu: bool,
    /// Which protocol encoded it — `v` re-encodes through the next one.
    proto: u8,
    /// Drawn at reduced size because the camera was moving.
    draft: bool,
}

/// The terminal's image protocol, probed once per process: Kitty, iTerm2 or
/// Sixel when the terminal answers, unicode half-blocks (the "ascii art"
/// fallback) when it does not. `NUCLEATION_TUI_PROTOCOL` (halfblocks /
/// sixel / kitty / iterm2) overrides the probe for terminals that lie.
static PICKER: std::sync::OnceLock<ratatui_image::picker::Picker> = std::sync::OnceLock::new();

/// A probe that times out leaves its thread reading stdin until a status
/// report arrives, and until then it swallows the user's keys. That happens
/// under tmux, where the probe is addressed to the terminal outside and may
/// never be answered. Asking again without the wrapping gets the report from
/// tmux itself, which lets the thread finish.
fn release_probe() {
    use std::io::Write;
    let mut out = std::io::stdout();
    if out.write_all(b"\x1b[5n").and_then(|()| out.flush()).is_ok() {
        // The thread must see the reply before the event loop reads stdin.
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Probe now — called by the app before the event loop starts consuming
/// stdin, because the probe reads the terminal's reply from stdin.
pub(crate) fn init_picker() {
    PICKER.get_or_init(|| {
        let asked = std::time::Instant::now();
        let mut picker = ratatui_image::picker::Picker::from_query_stdio()
            .unwrap_or_else(|_| ratatui_image::picker::Picker::from_fontsize((8, 16)));
        // The library gives up after a second, and reports that as success.
        if asked.elapsed() >= std::time::Duration::from_secs(1) {
            release_probe();
        }
        // Some terminals answer the pixel-size query with nonsense (VS Code
        // reports numbers that put a "font" at several dozen pixels), which
        // both blows the render budget and shrinks the drawn area. Clamp to
        // plausible glyph metrics; `Resize::Scale` covers any residual
        // mismatch by filling the pane regardless.
        let (fw, fh) = picker.font_size();
        if !(4..=24).contains(&fw) || !(8..=48).contains(&fh) {
            let protocol = picker.protocol_type();
            picker = ratatui_image::picker::Picker::from_fontsize((8, 16));
            picker.set_protocol_type(protocol);
        }
        // JetBrains' JediTerm (IDE terminals) answers protocol queries it
        // does not fully render inside alternate-screen apps; half-blocks
        // are the honest default there. `v` or the env var reach the rest.
        if std::env::var("TERMINAL_EMULATOR").is_ok_and(|t| t.contains("JetBrains")) {
            picker.set_protocol_type(ratatui_image::picker::ProtocolType::Halfblocks);
        }
        if let Ok(want) = std::env::var("NUCLEATION_TUI_PROTOCOL") {
            use ratatui_image::picker::ProtocolType;
            let forced = match want.to_lowercase().as_str() {
                "halfblocks" | "blocks" | "ascii" => Some(ProtocolType::Halfblocks),
                "sixel" => Some(ProtocolType::Sixel),
                "kitty" => Some(ProtocolType::Kitty),
                "iterm2" | "iterm" => Some(ProtocolType::Iterm2),
                _ => None,
            };
            if let Some(forced) = forced {
                picker.set_protocol_type(forced);
            }
        }
        picker
    });
}

/// The meshed GPU pipeline: mesh once on a worker (a pack load plus
/// meshing can take seconds), then render frames on demand. Every failure
/// falls back to the raycaster rather than blanking the pane.
#[cfg(feature = "render")]
pub(crate) enum GpuMesh {
    /// No pack found (or the file failed to load) — raycast only.
    Absent,
    /// The worker is meshing; the receiver delivers exactly one message.
    Meshing(std::sync::mpsc::Receiver<Result<nucleation::meshing::MeshOutput, String>>),
    /// Meshed and ready to render.
    Ready(Box<nucleation::meshing::MeshOutput>),
    /// Meshing or a GPU frame failed — the reason shows in the title.
    Failed(String),
}

#[cfg(feature = "render")]
impl GpuMesh {
    /// Mesh whatever `load` produces, on a worker.
    fn start(
        load: impl FnOnce() -> Result<nucleation::UniversalSchematic, String> + Send + 'static,
    ) -> Self {
        let Some(pack) = crate::commands::pack::discover_pack() else {
            return Self::Absent;
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = (|| -> Result<nucleation::meshing::MeshOutput, String> {
                let schematic = load()?;
                let source =
                    nucleation::meshing::ResourcePackSource::from_file(pack.display().to_string())
                        .map_err(|e| format!("pack: {e:?}"))?;
                schematic
                    .to_mesh(&source, &nucleation::meshing::MeshConfig::default())
                    .map_err(|e| format!("meshing: {e:?}"))
            })();
            let _ = sender.send(result);
        });
        Self::Meshing(receiver)
    }

    /// Returns `true` when the state changed (a frame cache must drop).
    fn poll(&mut self) -> bool {
        let Self::Meshing(receiver) = self else {
            return false;
        };
        match receiver.try_recv() {
            Ok(Ok(mesh)) => {
                *self = Self::Ready(Box::new(mesh));
                true
            }
            Ok(Err(why)) => {
                *self = Self::Failed(why);
                true
            }
            Err(_) => false,
        }
    }
}

fn picker() -> &'static ratatui_image::picker::Picker {
    // A non-TTY consumer (tests, the text fallback) never called init;
    // half-blocks render everywhere.
    PICKER.get_or_init(|| ratatui_image::picker::Picker::from_fontsize((8, 16)))
}

pub(crate) fn draw(frame: &mut Frame, area: Rect, state: &mut InspectorState) {
    let [title_bar, tab_bar, body] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(area);

    let report = &state.report;
    let about = format!("  {} · {} ", report.format, human_bytes(report.bytes));
    let room = usize::from(title_bar.width).saturating_sub(Span::raw(&about).width() + 1);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                format!(" {}", fit_tail(&report.path.display().to_string(), room)),
                theme::accent().add_modifier(Modifier::BOLD),
            ),
            Span::styled(about, theme::muted()),
        ])),
        title_bar,
    );
    let tabs = Tabs::new(TABS)
        .style(theme::muted())
        .select(state.tab)
        .highlight_style(theme::text().add_modifier(Modifier::BOLD | Modifier::UNDERLINED));
    frame.render_widget(tabs, tab_bar);
    // The tabs own the left of this row; an active filter shows on the right.
    let filter = Line::from(state.filter.title()).right_aligned();
    let taken = 50.min(tab_bar.width);
    frame.render_widget(
        Paragraph::new(filter),
        Rect {
            x: tab_bar.x + taken,
            width: tab_bar.width - taken,
            ..tab_bar
        },
    );
    state.hit_tabs = tab_bar;
    state.hit_cases = None;
    state.hit_view = Rect::default();

    match state.tab {
        OVERVIEW => draw_overview(frame, body, state),
        ENTITIES => draw_entities(frame, body, state),
        TEST => draw_test(frame, body, state),
        _ => draw_view(frame, body, state),
    }
}

/// `3 of 40` under a filter, `40` without one.
fn count_label(shown: usize, total: usize) -> String {
    if shown == total {
        total.to_string()
    } else {
        format!("{shown} of {total}")
    }
}

fn draw_overview(frame: &mut Frame, area: Rect, state: &mut InspectorState) {
    let has_preview = state.report.voxels.is_some();
    // Side by side when wide; stacked, a column each would be unreadable.
    let [meta_area, palette_area, preview_area] = if area.width >= 70 {
        let [left, right] =
            Layout::horizontal([Constraint::Percentage(42), Constraint::Percentage(58)])
                .areas(area);
        // The build itself belongs on the front page: palette above, a live
        // 3D preview below (tab 4 is the full-pane version of the same
        // camera).
        let split = if has_preview { 45 } else { 100 };
        let [palette, preview] =
            Layout::vertical([Constraint::Percentage(split), Constraint::Min(0)]).areas(right);
        [left, palette, preview]
    } else {
        Layout::vertical([
            Constraint::Percentage(50),
            Constraint::Percentage(50),
            Constraint::Length(0),
        ])
        .areas(area)
    };

    let mut lines = overview_lines(&state.report);
    if let Some(run) = &state.last_run {
        let (verdict, style) = match run.outcome {
            Ok(()) => ("passed · tab 3", theme::pass()),
            Err(_) => ("did not pass · tab 3 says why", theme::fail()),
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{:<11}", "last run"), theme::muted()),
            Span::styled(verdict, style),
        ]));
    }
    let palette: Vec<&(String, usize)> = state
        .report
        .palette
        .iter()
        .filter(|(descriptor, _)| state.filter.matches(descriptor))
        .collect();
    let room = usize::from(palette_area.height.saturating_sub(2));
    let limit = palette.len().saturating_sub(room) as u16;
    // The same keys scroll the facts on a pane too short to show them all;
    // each stops at its own end.
    let mut facts_scroll = state.scroll[OVERVIEW];
    draw_scrolled(
        frame,
        meta_area,
        theme::panel().title(" overview "),
        lines,
        &mut facts_scroll,
    );
    state.scroll[OVERVIEW] = state.scroll[OVERVIEW].min(limit.max(facts_scroll));

    // Palette with proportional bars: the build's composition at a glance.
    let max = state.report.palette.first().map_or(1, |(_, n)| (*n).max(1));
    let title = format!(
        " palette · {} states ",
        count_label(palette.len(), state.report.palette.len())
    );
    let block = theme::focused_panel().title(title);
    let inner = block.inner(palette_area);
    if palette.is_empty() {
        frame.render_widget(block, palette_area);
        let why = if state.filter.is_active() {
            "nothing in the palette matches"
        } else {
            "no blocks"
        };
        draw_empty(frame, inner, why, &[]);
    } else {
        let rows: Vec<Row> = palette
            .iter()
            .skip(usize::from(state.scroll[OVERVIEW].min(limit)))
            .map(|(descriptor, count)| {
                // Vanilla's namespace says nothing; a mod's does, and stays.
                let short = descriptor.strip_prefix("minecraft:").unwrap_or(descriptor);
                let bar = ((count * 8) / max).max(1);
                Row::new(vec![
                    Span::styled(format!("{count:>7}"), theme::muted()),
                    Span::styled("▇".repeat(bar), theme::accent()),
                    Span::styled(short.to_string(), theme::text()),
                ])
            })
            .collect();
        let widths = [
            Constraint::Length(8),
            Constraint::Length(8),
            Constraint::Min(10),
        ];
        frame.render_widget(Table::new(rows, widths).block(block), palette_area);
    }

    if has_preview && preview_area.height > 2 {
        let block = theme::panel().title(" preview · 4 for the full view ");
        let inner = block.inner(preview_area);
        frame.render_widget(block, preview_area);
        render_view_pane(frame, inner, state);
    }
}

/// The facts column: size, contents, and what kinds of machinery it carries.
fn overview_lines(report: &FileReport) -> Vec<Line<'static>> {
    let fact = |label: &str, value: Span<'static>| {
        Line::from(vec![
            Span::styled(format!("{label:<11}"), theme::muted()),
            value,
        ])
    };
    let plain = |value: String| Span::styled(value, theme::text());
    let (w, h, l) = report.dimensions;
    let mut lines = vec![
        fact("size", plain(format!("{w} × {h} × {l}"))),
        fact(
            "blocks",
            plain(format!(
                "{} of {} volume",
                report.total_blocks, report.total_volume
            )),
        ),
    ];
    if report.total_volume > 0 {
        lines.push(fact(
            "density",
            plain(format!(
                "{:.1}% of the box",
                f64::from(report.total_blocks) * 100.0 / f64::from(report.total_volume)
            )),
        ));
    }
    let optional = [
        ("name", report.name.clone()),
        ("author", report.author.clone()),
        ("about", report.description.clone()),
        ("data ver", report.data_version.map(|v| v.to_string())),
    ];
    for (label, value) in optional {
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            lines.push(fact(label, plain(value)));
        }
    }
    lines.push(fact(
        "test",
        match &report.embedded_test {
            Some(test) if test.parse_error.is_some() => {
                Span::styled("unreadable · tab 3", theme::fail())
            }
            Some(test) => Span::styled(format!("{} case(s) · tab 3", test.cases), theme::pass()),
            None => Span::styled("none", theme::muted()),
        },
    ));
    lines.push(fact(
        "entities",
        plain(format!(
            "{} mobile · {} block",
            report.entities.len(),
            report.block_entities.len()
        )),
    ));
    for (label, items) in [
        ("machinery", &report.block_entities),
        ("mobile", &report.entities),
    ] {
        let summary = summarise_kinds(items);
        if !summary.is_empty() {
            lines.push(fact(label, plain(summary)));
        }
    }
    if report.regions.len() > 1 {
        lines.push(Line::default());
        lines.push(Line::styled(
            format!("regions ({})", report.regions.len()),
            theme::muted(),
        ));
        for region in &report.regions {
            let (w, h, l) = region.dimensions;
            lines.push(Line::raw(format!(
                "  {}  {w}×{h}×{l}  {} blocks",
                region.name, region.blocks
            )));
        }
    }
    lines
}

/// `chest×4 · hopper×2 · +3 more`, from `"minecraft:chest @ (1, 2, 3)"`s.
fn summarise_kinds(items: &[String]) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for item in items {
        let kind = item.split(" @").next().unwrap_or(item);
        let kind = kind.strip_prefix("minecraft:").unwrap_or(kind);
        match counts.iter_mut().find(|(k, _)| *k == kind) {
            Some((_, n)) => *n += 1,
            None => counts.push((kind, 1)),
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let mut shown: Vec<String> = counts
        .iter()
        .take(4)
        .map(|(kind, n)| match n {
            1 => (*kind).to_string(),
            n => format!("{kind}×{n}"),
        })
        .collect();
    if counts.len() > 4 {
        shown.push(format!("+{} more", counts.len() - 4));
    }
    shown.join(" · ")
}

fn draw_entities(frame: &mut Frame, area: Rect, state: &mut InspectorState) {
    let areas: [Rect; 2] =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(area);
    let lists = [
        ("entities", &state.report.entities),
        ("block entities", &state.report.block_entities),
    ];
    // One scroll drives both lists; it may run as far as the longer one.
    let mut furthest = 0;
    for (slot, (what, items)) in areas.into_iter().zip(lists) {
        let shown: Vec<Line> = items
            .iter()
            .filter(|item| state.filter.matches(item))
            .map(|item| match item.split_once(" @ ") {
                Some((kind, place)) => Line::from(vec![
                    Span::styled(kind.to_string(), theme::text()),
                    Span::styled(format!("  {place}"), theme::muted()),
                ]),
                None => Line::raw(item.clone()),
            })
            .collect();
        let block = theme::panel().title(format!(
            " {what} · {} ",
            count_label(shown.len(), items.len())
        ));
        if shown.is_empty() {
            let inner = block.inner(slot);
            frame.render_widget(block, slot);
            let headline = if items.is_empty() {
                format!("no {what}")
            } else {
                "nothing matches".to_string()
            };
            draw_empty(frame, inner, &headline, &[]);
            continue;
        }
        let mut scroll = state.scroll[ENTITIES];
        draw_scrolled(frame, slot, block, shown, &mut scroll);
        furthest = furthest.max(scroll);
    }
    state.scroll[ENTITIES] = furthest;
}

fn draw_test(frame: &mut Frame, area: Rect, state: &mut InspectorState) {
    let text = |text: &str| -> Vec<Line<'static>> {
        text.lines()
            .map(|line| Line::styled(line.to_string(), theme::text()))
            .collect()
    };
    let width = area.width.saturating_sub(2);
    let Some(test) = &state.report.embedded_test else {
        if let Some(run) = &state.last_run {
            let block = theme::focused_panel().title(" last run ");
            let lines = case_report(run, true, width);
            draw_scrolled(frame, area, block, lines, &mut state.scroll[TEST]);
            return;
        }
        let block = theme::panel().title(" embedded test ");
        let inner = block.inner(area);
        frame.render_widget(block, area);
        draw_empty(
            frame,
            inner,
            "no test in this file",
            &[
                "`nucleation port` attaches one,",
                "or embed a spec when saving",
            ],
        );
        return;
    };
    if let Some(error) = &test.parse_error {
        let mut lines = vec![Line::styled(
            "the embedded suite does not parse",
            theme::fail(),
        )];
        lines.push(Line::default());
        lines.extend(text(error));
        let block = theme::focused_panel().title(" embedded test · unreadable ");
        draw_scrolled(frame, area, block, lines, &mut state.scroll[TEST]);
        return;
    }
    let cases = &test.case_views;
    if cases.is_empty() {
        let body = test.pretty.clone().unwrap_or_else(|| test.names.join("\n"));
        let block = theme::focused_panel().title(" embedded test ");
        draw_scrolled(frame, area, block, text(&body), &mut state.scroll[TEST]);
        return;
    }
    let visible = state.visible_cases();
    let body = if cases.len() > 1 {
        // A suite: case list on the left, the selected case on the right.
        let [list_area, detail_area] =
            Layout::horizontal([Constraint::Percentage(30), Constraint::Percentage(70)])
                .areas(area);
        let items: Vec<ListItem> = visible
            .iter()
            .map(|case| ListItem::new(cases[*case].name.clone()).style(theme::text()))
            .collect();
        let title = format!(" {} case(s) ", count_label(visible.len(), cases.len()));
        let list = List::new(items)
            .block(theme::panel().title(title))
            .highlight_style(theme::selected());
        let at = visible.iter().position(|case| *case == state.case_cursor);
        let mut list_state = ListState::default().with_selected(at);
        frame.render_stateful_widget(list, list_area, &mut list_state);
        state.hit_cases = Some((list_area, list_state.offset()));
        detail_area
    } else {
        area
    };
    let case = &cases[state.case_cursor.min(cases.len() - 1)];
    let block = theme::focused_panel().title(format!(" {} ", case.name));
    let mut lines = Vec::new();
    if let Some(run) = state.last_run.as_ref().filter(|run| run.name == case.name) {
        lines.extend(case_report(run, true, body.width.saturating_sub(2)));
        lines.push(Line::default());
    }
    lines.extend(text(&case.text));
    draw_scrolled(frame, body, block, lines, &mut state.scroll[TEST]);
}

/// The full-pane 3D view. Rendered through whichever image protocol the
/// terminal speaks; unicode half-blocks when it speaks none.
fn draw_view(frame: &mut Frame, area: Rect, state: &mut InspectorState) {
    let Some(grid) = &state.report.voxels else {
        let block = theme::panel().title(" 3d view ");
        let inner = block.inner(area);
        frame.render_widget(block, area);
        draw_empty(
            frame,
            inner,
            "no preview for this file",
            &[
                "it is empty, or too large to draw here",
                "the other tabs still work",
            ],
        );
        return;
    };
    let engine = {
        #[cfg(feature = "render")]
        {
            match &state.gpu {
                GpuMesh::Ready(_) => "textured".to_string(),
                GpuMesh::Meshing(_) => "flat colours · textures loading…".to_string(),
                GpuMesh::Failed(why) => {
                    format!(
                        "flat colours · textures failed: {}",
                        why.chars().take(60).collect::<String>()
                    )
                }
                GpuMesh::Absent => "flat colours · set NUCLEATION_PACK for textures".to_string(),
            }
        }
        #[cfg(not(feature = "render"))]
        "flat colours".to_string()
    };
    let (x, y, z) = grid.dims;
    let block = theme::focused_panel()
        .title(format!(
            " {x} × {y} × {z} · {} block(s) · {engine} ",
            state.report.total_blocks
        ))
        .title_bottom(
            Line::styled(
                format!(
                    " {} · {:.1}× · {:?}{} ",
                    state.camera.looking(),
                    state.camera.zoom,
                    state.protocol.unwrap_or_else(|| picker().protocol_type()),
                    if state.spinning { " · spinning" } else { "" }
                ),
                theme::muted(),
            )
            .right_aligned(),
        );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    render_view_pane(frame, inner, state);
}

/// The longest side of a frame, for terminals that draw real pixels. While the
/// camera moves a smaller one keeps up. The one that lands when it stops is as
/// large as the pane on any ordinary screen: stretched to fit, block edges
/// would come out uneven.
const STILL_PIXELS: f32 = 2400.0;
const MOVING_PIXELS: f32 = 480.0;
/// Rays along each side of a pixel, where a pixel is half a character. At two
/// hundred columns a 128-block display has little more than one per block.
const CELL_SAMPLES: u32 = 3;

/// The shared preview body: cache per (camera, pane), raycast a frame,
/// display through the probed protocol. The overview's corner preview and
/// the full view tab both come here, so they can never disagree.
fn render_view_pane(frame: &mut Frame, inner: Rect, state: &mut InspectorState) {
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    state.hit_view = inner;
    if state.covered {
        // Sixel and iTerm images ignore cell order and would paint over the
        // overlay. Closing it repaints from scratch.
        return;
    }
    let gpu_ready = {
        #[cfg(feature = "render")]
        {
            matches!(state.gpu, GpuMesh::Ready(_))
        }
        #[cfg(not(feature = "render"))]
        false
    };
    if state.report.voxels.is_none() && !gpu_ready {
        return;
    }
    let active_protocol = state.protocol.unwrap_or_else(|| picker().protocol_type());
    let halfblocks = matches!(
        active_protocol,
        ratatui_image::picker::ProtocolType::Halfblocks
    );
    let moving = state.goal.is_some() || state.spinning || state.dragging;
    let key = ViewKey {
        camera: state.camera,
        cols: inner.width,
        rows: inner.height,
        gpu: gpu_ready,
        proto: active_protocol as u8,
        // Half-blocks are already as small as a frame gets.
        draft: moving && !halfblocks,
    };
    let stale = !matches!(&state.view, Some((have, _)) if *have == key);
    if stale {
        // Render at exactly the pane's pixel budget: half-blocks resolve 1×2
        // pixels per cell; pixel protocols get the full cell size, capped so
        // a huge display stays interactive.
        let (width, height, samples) = if halfblocks {
            let height = u32::from(inner.height) * 2;
            (u32::from(inner.width), height, CELL_SAMPLES)
        } else {
            let font = picker().font_size();
            let width = u32::from(inner.width) * u32::from(font.0);
            let height = u32::from(inner.height) * u32::from(font.1);
            let longest = if key.draft {
                MOVING_PIXELS
            } else {
                STILL_PIXELS
            };
            let scale = (longest / width.max(height) as f32).min(1.0);
            let scaled = |side: u32| ((side as f32 * scale) as u32).max(1);
            (scaled(width), scaled(height), 1)
        };
        let mut picture: Option<image::RgbaImage> = None;
        #[cfg(feature = "render")]
        if let GpuMesh::Ready(mesh) = &state.gpu {
            // The pan is already a world offset (frozen at drag time), so
            // the orbit target is simply the mesh centre plus it — the same
            // addition the raycaster performs.
            let (bmin, bmax) =
                nucleation::rendering::camera::merged_bounds(std::slice::from_ref(mesh));
            let dims = std::array::from_fn(|axis| bmax[axis] - bmin[axis]);
            let target = std::array::from_fn(|axis| {
                (bmin[axis] + bmax[axis]) / 2.0 + state.camera.pan[axis]
            });
            let config = nucleation::rendering::RenderConfig {
                width: width * samples,
                height: height * samples,
                yaw: state.camera.gpu_yaw(),
                pitch: state.camera.pitch.to_degrees(),
                zoom: voxel::gpu_zoom(dims, state.camera, width as f32 / height as f32),
                target: Some(target),
                background: Some([0.0, 0.0, 0.0, 0.0]),
                // Fitted to the box's corners, as the raycaster does it.
                sphere_fit: false,
                // Perspective (RenderConfig::default), not the isometric
                // ortho: flat projection reads as a skewed diagram.
                ..nucleation::rendering::RenderConfig::default()
            };
            match nucleation::rendering::render_meshes_png(
                std::slice::from_ref(mesh),
                &config,
                None,
            )
            .map_err(|e| format!("{e:?}"))
            .and_then(|png| image::load_from_memory(&png).map_err(|e| e.to_string()))
            {
                Ok(rendered) => {
                    let mut rendered = rendered.into_rgba8();
                    // Before shrinking, so edges fade into the background
                    // and not into transparent black.
                    voxel::over_background(&mut rendered, theme::BG);
                    if samples > 1 {
                        rendered = image::imageops::thumbnail(&rendered, width, height);
                    }
                    picture = Some(rendered);
                }
                Err(why) => state.gpu = GpuMesh::Failed(why),
            }
        }
        if picture.is_none() {
            if let Some(grid) = &state.report.voxels {
                let mut drawn = voxel::render(grid, state.camera, width, height, samples);
                voxel::over_background(&mut drawn, theme::BG);
                picture = Some(drawn);
            }
        }
        if let Some(picture) = picture {
            let picture = if halfblocks {
                Picture::Cells(picture)
            } else {
                let mut chosen = picker().clone();
                chosen.set_protocol_type(active_protocol);
                Picture::Encoded(chosen.new_resize_protocol(picture.into()))
            };
            state.view = Some((key, picture));
        }
    }
    let Some((_, picture)) = &mut state.view else {
        return;
    };
    // Scrub the cells first: swapping protocols mid-session (the mesh
    // arriving, or `v`) must not leave the previous image's residue
    // under the new escape sequences.
    frame.render_widget(ratatui::widgets::Clear, inner);
    match picture {
        Picture::Cells(image) => {
            paint_cells(frame.buffer_mut(), inner, image);
            theme::fit_colors(frame.buffer_mut(), inner);
        }
        // `Scale`, not the default `Fit`: Fit refuses to upscale, so any
        // terminal that misreports its font size (VS Code answers pixel
        // queries badly) parked the frame small in a corner. We render at
        // the pane's aspect already, so scaling to fill distorts nothing.
        Picture::Encoded(protocol) => frame.render_stateful_widget(
            ratatui_image::StatefulImage::<ratatui_image::protocol::StatefulProtocol>::default()
                .resize(ratatui_image::Resize::Scale(None)),
            inner,
            protocol,
        ),
    }
}
