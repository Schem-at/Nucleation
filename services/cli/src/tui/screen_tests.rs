//! Screens render from plain state — provable without a terminal.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::Terminal;

use crate::commands::test::{CaseRun, FileOutcome};
use crate::model::{FileReport, TestSummary};
use crate::tui::app::{
    draw as draw_app, fit_tail, handle_key, header_chips, theme, wrap_lines, Filter, Help, Screen,
    Shell,
};
use crate::tui::browser::{BrowserState, Kind};
use crate::tui::inspector::{draw as draw_inspector, InspectorState};
use crate::tui::tests_screen::{
    self, state_spans, Progress, Rendered, RowState, Show, Side, TestsState, UiEvent,
};
use crate::tui::voxel::Camera;

fn rendered<F: FnOnce(&mut ratatui::Frame)>(f: F) -> String {
    rendered_at(80, 24, f)
}

fn rendered_at<F: FnOnce(&mut ratatui::Frame)>(width: u16, height: u16, f: F) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test backend");
    terminal.draw(|frame| f(frame)).expect("draws");
    let buffer = terminal.backend().buffer().clone();
    let mut text = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            text.push_str(buffer.cell((x, y)).map(|c| c.symbol()).unwrap_or(" "));
        }
        text.push('\n');
    }
    text
}

fn sample_report() -> FileReport {
    FileReport {
        path: PathBuf::from("door.litematic"),
        bytes: 999,
        format: "litematic".into(),
        name: Some("door".into()),
        author: None,
        description: None,
        data_version: Some(4325),
        dimensions: (3, 3, 3),
        total_blocks: 9,
        total_volume: 27,
        regions: Vec::new(),
        palette: vec![
            ("minecraft:stone".into(), 6),
            ("minecraft:redstone_lamp[lit=false]".into(), 3),
        ],
        entities: vec!["minecraft:pig @ (0.5, 1.0, 0.5)".into()],
        block_entities: vec!["minecraft:chest @ (1, 1, 1)".into()],
        embedded_test: Some(TestSummary {
            cases: 2,
            names: vec!["a".into()],
            parse_error: None,
            pretty: Some("{\n  \"name\": \"a\"\n}".into()),
            case_views: vec![
                crate::model::CaseView {
                    name: "a door opens".into(),
                    text: "2 check(s)".into(),
                },
                crate::model::CaseView {
                    name: "a door shuts".into(),
                    text: "1 check(s)".into(),
                },
            ],
        }),
        voxels: None,
    }
}

#[test]
fn the_inspector_shows_the_overview_and_flips_tabs() {
    let mut state = InspectorState::new(sample_report());
    let text = rendered(|frame| {
        let area = frame.area();
        draw_inspector(frame, area, &mut state);
    });
    assert!(text.contains("litematic"), "{text}");
    assert!(text.contains("▇ stone"), "the palette head renders: {text}");
    assert!(
        text.contains("2 case(s)"),
        "the embedded suite is surfaced: {text}"
    );

    state.on_key(KeyCode::Right);
    assert_eq!(state.tab, 1);
    let text = rendered(|frame| {
        let area = frame.area();
        draw_inspector(frame, area, &mut state);
    });
    assert!(text.contains("minecraft:pig"), "{text}");
    assert!(text.contains("minecraft:chest"), "{text}");
}

#[test]
fn the_browser_lists_dirs_first_and_descends_on_enter() {
    let dir = std::env::temp_dir().join(format!("nucleation-browser-{}", std::process::id()));
    let sub = dir.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(dir.join("build.litematic"), b"x").unwrap();
    std::fs::write(dir.join("notes.txt"), b"x").unwrap();

    let mut state = crate::tui::browser::BrowserState::new(dir.clone());
    let names: Vec<String> = state
        .entries
        .iter()
        .map(|e| e.path.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    assert_eq!(
        names,
        vec!["sub", "build.litematic", "notes.txt"],
        "dirs first, then sorted"
    );
    assert_eq!(
        state.entries[1].kind,
        Kind::Schematic,
        "the schematic is highlighted"
    );
    assert_eq!(state.entries[2].kind, Kind::Other);

    assert!(
        matches!(
            state.on_key(KeyCode::Enter),
            crate::tui::app::Transition::Stay
        ),
        "entering a dir stays in the browser"
    );
    assert_eq!(state.dir, sub);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_tests_screen_reports_rows_and_expands_failures() {
    // Hand-built state: no worker thread, no filesystem.
    let mut state = TestsState::for_test(vec![
        (
            PathBuf::from("a.litematic"),
            RowState::Done(FileOutcome::Ran(vec![CaseRun {
                name: "a passes".into(),
                ticks: 4,
                wall: Duration::from_millis(1),
                outcome: Ok(()),
                render_path: None,
            }])),
        ),
        (
            PathBuf::from("b.litematic"),
            RowState::Done(FileOutcome::Ran(vec![CaseRun {
                name: "b fails".into(),
                ticks: 4,
                wall: Duration::from_millis(1),
                outcome: Err("b: tick 4: expected glass, got stone".into()),
                render_path: None,
            }])),
        ),
        (PathBuf::from("c.litematic"), RowState::Running),
    ]);

    let text = rendered(|frame| {
        let area = frame.area();
        tests_screen::draw(frame, area, &mut state);
    });
    assert!(text.contains("✓ PASS    a.litematic"), "{text}");
    assert!(text.contains("✗ FAIL    b.litematic"), "{text}");
    assert!(
        text.contains("⠋ running c.litematic"),
        "the running row spins: {text}"
    );
    assert!(text.contains("1 pass"), "{text}");
    assert!(text.contains("1 fail"), "{text}");

    // Enter on the failing row exposes the report.
    state.on_key(KeyCode::Down);
    state.on_key(KeyCode::Enter);
    let text = rendered(|frame| {
        let area = frame.area();
        tests_screen::draw(frame, area, &mut state);
    });
    let diff = text.lines().find(|line| line.contains("glass"));
    assert!(
        diff.is_some_and(|line| line.contains("stone")),
        "both sides of the diff share a line: {text}"
    );
}

/// Tab from an inspector must scope the tests screen to *that file* — never
/// a working-directory scan — and Tab again must hand back the very same
/// inspector, results parked, no rebuild.
#[test]
fn tab_toggles_between_the_inspector_and_a_run_scoped_to_its_file() {
    let mut world = None;
    let mut tests = None;
    let report = sample_report();
    let path = report.path.clone();

    let (screen, quit) = handle_key(
        Screen::Inspector(InspectorState::new(report)),
        KeyCode::Tab,
        &mut world,
        &mut tests,
    );
    assert!(!quit);
    let Screen::Tests(state) = &screen else {
        panic!("tab from inspector must land on tests")
    };
    assert!(
        state
            .scope_label
            .contains(path.file_name().unwrap().to_str().unwrap()),
        "the run must say it is scoped to the inspected file, got {:?}",
        state.scope_label
    );
    assert!(world.is_some(), "the inspector must be parked, not dropped");

    let (screen, _) = handle_key(screen, KeyCode::Tab, &mut world, &mut tests);
    let Screen::Inspector(back) = &screen else {
        panic!("tab from tests must restore the world")
    };
    assert_eq!(back.report.path, path, "the same inspector comes back");
    assert!(tests.is_some(), "the run parks for the next tab");
    assert!(
        world.is_none(),
        "the world slot empties when its side is up"
    );
}

/// Esc on the tests screen: collapse the detail first; with nothing
/// expanded it means "back to what I was looking at", same as Tab.
#[test]
fn esc_on_a_collapsed_tests_screen_restores_the_parked_world() {
    let mut world = Some(Screen::Inspector(InspectorState::new(sample_report())));
    let mut tests = None;
    let mut state = TestsState::for_test(vec![(
        PathBuf::from("door.litematic"),
        RowState::Done(FileOutcome::Ran(vec![CaseRun {
            name: "a door opens".into(),
            ticks: 40,
            wall: Duration::from_millis(3),
            outcome: Ok(()),
            render_path: None,
        }])),
    )]);
    state.expanded = Some(0);

    // First Esc collapses the expanded detail and stays.
    let (screen, _) = handle_key(Screen::Tests(state), KeyCode::Esc, &mut world, &mut tests);
    let Screen::Tests(state) = screen else {
        panic!("collapse stays on tests")
    };
    assert_eq!(state.expanded, None);

    // Second Esc leaves, restoring the parked inspector.
    let (screen, _) = handle_key(Screen::Tests(state), KeyCode::Esc, &mut world, &mut tests);
    assert!(
        matches!(screen, Screen::Inspector(_)),
        "esc restores the parked world"
    );
    assert!(tests.is_some());
}

/// A parked run is reused when it covers the file being inspected — with
/// the cursor moved onto that file — instead of rescanning.
#[test]
fn a_parked_run_covering_the_inspected_file_is_reused_and_focused() {
    let report = sample_report();
    let path = report.path.clone();
    let mut world = None;
    let mut tests = Some(TestsState::for_test(vec![
        (PathBuf::from("other.litematic"), RowState::Pending),
        (path.clone(), RowState::Pending),
    ]));

    let (screen, _) = handle_key(
        Screen::Inspector(InspectorState::new(report)),
        KeyCode::Tab,
        &mut world,
        &mut tests,
    );
    let Screen::Tests(state) = &screen else {
        panic!("tab lands on tests")
    };
    assert_eq!(
        state.rows.len(),
        2,
        "the parked two-row run is reused, not rebuilt"
    );
    assert!(tests.is_none(), "the parked run moved back on screen");
}

/// The test tab is a per-case browser: every case of a suite is listed,
/// the selected one shows its digest, and `n` walks to the next.
#[test]
fn the_test_tab_lists_every_case_and_n_switches() {
    let mut state = InspectorState::new(sample_report());
    state.tab = 2;
    let text = rendered(|frame| draw_inspector(frame, frame.area(), &mut state));
    assert!(text.contains("a door opens"), "first case listed");
    assert!(text.contains("a door shuts"), "second case listed");
    assert!(text.contains("2 case(s)"), "the case count shows");
    assert!(
        text.contains("2 check(s)"),
        "the selected case's digest shows"
    );

    state.on_key(KeyCode::Char('n'));
    let text = rendered(|frame| draw_inspector(frame, frame.area(), &mut state));
    assert!(
        text.contains("1 check(s)"),
        "n moved to the second case's digest"
    );
}

/// The raycaster must produce visible pixels for a real corpus file — a
/// blank frame here is a renderer bug, not a terminal-protocol one.
#[test]
fn the_preview_renders_visible_pixels_for_a_real_litematic() {
    let path = std::path::Path::new(
        "../../crates/nucleation/tests/corpus/lithium-litematic/gametest/structure/comparator_update_collection.litematic",
    );
    if !path.exists() {
        return; // corpus not fetched: nothing to assert against
    }
    let report = crate::model::gather(path).expect("gathers");
    let grid = report
        .voxels
        .as_ref()
        .expect("a 10x6x30 build is under the cap");
    let occupied = grid.cells.iter().filter(|c| **c != 0).count();
    assert!(
        occupied > 100,
        "the grid must hold the build, got {occupied} cells"
    );
    let frame = crate::tui::voxel::render(grid, Camera::HOME, 320, 240, 1);
    let visible = frame.pixels().filter(|p| p.0[3] != 0).count();
    assert!(
        visible > 500,
        "a 475-block machine must cover pixels, got {visible} of {}",
        320 * 240
    );
}

/// The GPU frame with the TUI's exact camera config must contain visible
/// pixels — a transparent-background render that comes back empty would
/// read as a blank pane whatever the protocol does.
#[cfg(feature = "render")]
#[test]
fn the_gpu_frame_matches_the_tui_camera_and_is_visible() {
    let jar = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join(
        "Library/Application Support/PrismLauncher/libraries/com/mojang/minecraft/26.1.2/minecraft-26.1.2-client.jar",
    );
    let lit = std::path::Path::new(
        "../../crates/nucleation/tests/corpus/lithium-litematic/gametest/structure/comparator_update_collection.litematic",
    );
    if !jar.exists() || !lit.exists() {
        return;
    }
    let bytes = std::fs::read(lit).unwrap();
    let manager = nucleation::formats::manager::get_manager();
    let schematic = manager.lock().unwrap().read(&bytes).unwrap();
    let source = nucleation::meshing::ResourcePackSource::from_file(jar.display().to_string())
        .expect("pack loads");
    let mesh = schematic
        .to_mesh(&source, &nucleation::meshing::MeshConfig::default())
        .expect("meshes");
    let config = nucleation::rendering::RenderConfig {
        width: 320,
        height: 240,
        yaw: 0.8f32.to_degrees(),
        pitch: 0.5f32.to_degrees(),
        zoom: 1.0,
        background: Some([0.0, 0.0, 0.0, 0.0]),
        sphere_fit: true,
        ..nucleation::rendering::RenderConfig::isometric()
    };
    let png = nucleation::rendering::render_meshes_png(std::slice::from_ref(&mesh), &config, None)
        .expect("renders");
    let img = image::load_from_memory(&png).expect("decodes").to_rgba8();
    let visible = img.pixels().filter(|p| p.0[3] > 8).count();
    assert!(
        visible > 1000,
        "the TUI camera config must show the build, got {visible} visible pixels"
    );
}

/// A dropped file arrives as a paste; the resolver must unescape what
/// terminals wrap paths in, open real files and directories, and ignore
/// pastes that are not paths at all.
#[test]
fn a_dropped_path_opens_and_a_stray_paste_does_not() {
    use crate::tui::app::open_dropped_path;
    assert!(open_dropped_path("just some pasted words").is_none());
    assert!(open_dropped_path("/no/such/file.litematic").is_none());
    let dir = std::env::temp_dir().join("nucleation-drop-test dir");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let escaped = dir.display().to_string().replace(' ', "\\ ");
    let opened = open_dropped_path(&format!("'{escaped}'\n"));
    assert!(
        matches!(opened, Some(Screen::Browser(_))),
        "a quoted, escape-spaced directory drop opens the browser"
    );
}

/// The mouse surface, pinned: a click on the tab bar switches tabs, a
/// click on the case list selects a case, a wheel step over the 3D pane
/// zooms, and a drag orbits. These once vanished in a bad edit and nobody
/// noticed until a user's mouse went dead — never again silently.
#[test]
fn the_inspector_mouse_surface_stays_wired() {
    let mut state = InspectorState::new(sample_report());
    // Lay the widgets out once so the hit rects exist.
    let _ = rendered(|frame| draw_inspector(frame, frame.area(), &mut state));

    // Tab bar: click the "3 test" chip.
    let tabs = state.hit_tabs;
    state.click(tabs.x + 1 + 12 + 3 + 12 + 3 + 2, tabs.y);
    assert_eq!(
        state.tab, 2,
        "clicking the third chip lands on the test tab"
    );

    // Case list: lay out the test tab, then click its second row.
    let _ = rendered(|frame| draw_inspector(frame, frame.area(), &mut state));
    let cases = state.hit_cases.expect("two cases show a list").0;
    state.click(cases.x + 2, cases.y + 2);
    assert_eq!(state.case_cursor, 1, "clicking the second case selects it");

    // The 3D pane: zoom and orbit change the camera.
    state.tab = 3;
    let zoom = state.camera.zoom;
    state.zoom_by(1.15);
    assert!(state.camera.zoom > zoom, "wheel zooms");
    let yaw = state.camera.yaw;
    state.orbit_drag(3.0, 0.0);
    // Grab-the-model sense: dragging right pulls the build rightward,
    // which the camera answers by orbiting the other way.
    assert!(
        state.camera.yaw < yaw,
        "drag orbits, in the grab-the-model direction"
    );
    assert!(!state.over_view(0, 0) || state.hit_view.width > 0);
}

// ---- shared fixtures ------------------------------------------------------

fn ok(name: &str) -> CaseRun {
    CaseRun {
        name: name.into(),
        ticks: 20,
        wall: Duration::from_millis(3),
        outcome: Ok(()),
        render_path: None,
    }
}

fn failed(name: &str, report: &str) -> CaseRun {
    CaseRun {
        outcome: Err(report.into()),
        ..ok(name)
    }
}

/// How the combined view of an oracle world reports a plot the engine
/// refused: an error, after no ticks, in no time.
fn refused(name: &str, why: &str) -> CaseRun {
    CaseRun {
        ticks: 0,
        wall: Duration::ZERO,
        ..failed(name, why)
    }
}

fn ran(path: &str, cases: Vec<CaseRun>) -> (PathBuf, RowState) {
    (path.into(), RowState::Done(FileOutcome::Ran(cases)))
}

/// A corpus with one of everything: a passing schem, a world with two failing
/// plots and a refused one, an unreadable file, and one with no test.
fn corpus() -> TestsState {
    TestsState::for_test(vec![
        ran("doors/piston.schem", vec![ok("opens"), ok("shuts")]),
        ran(
            "worlds/oracle",
            vec![
                ok("rail_curve"),
                failed(
                    "hopper_chain",
                    "hopper_chain: tick 3: expected air, got stone",
                ),
                ok("tnt_cannon"),
                failed("sculk_echo", "sculk_echo: tick 9: expected a, got b"),
                refused("dragon", "no behaviour for dragon_egg"),
            ],
        ),
        (
            "bad.litematic".into(),
            RowState::Done(FileOutcome::Broken("truncated gzip".into())),
        ),
        ("plain.schem".into(), RowState::Done(FileOutcome::Unported)),
    ])
}

fn tests_text(state: &mut TestsState) -> String {
    rendered_at(100, 30, |frame| {
        tests_screen::draw(frame, frame.area(), state);
    })
}

fn press(state: &mut TestsState, keys: &str) {
    for key in keys.chars() {
        state.on_key(KeyCode::Char(key));
    }
}

fn key_event(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn click_at(column: u16, row: u16) -> Event {
    Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

fn with_voxels() -> InspectorState {
    let mut report = sample_report();
    report.voxels = Some(crate::model::VoxelGrid {
        dims: (2, 2, 2),
        cells: vec![0x40_80_c0; 8],
    });
    let mut state = InspectorState::new(report);
    state.tab = 3;
    state
}

// ---- the tests screen -----------------------------------------------------

#[test]
fn every_outcome_wears_its_own_badge_and_is_counted_once() {
    let mut state = corpus();
    let text = tests_text(&mut state);
    for want in [
        "✓ PASS    doors/piston.schem",
        "✗ FAIL    worlds/oracle",
        "! BROKEN  bad.litematic",
        "∅ no test plain.schem",
        "✓ 4 pass",
        "✗ 2 fail",
        // The refused plot never ran: broken, not a failed check.
        "! 2 broken",
        "∅ 1 no test",
        "2/5",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
}

#[test]
fn a_file_whose_only_trouble_is_refusals_reads_as_broken_rather_than_failed() {
    let mut state = TestsState::for_test(vec![ran(
        "world",
        vec![ok("a"), refused("b", "unsupported")],
    )]);
    let text = tests_text(&mut state);
    assert!(text.contains("! BROKEN  world"), "{text}");
    assert!(text.contains("✗ 0 fail"), "{text}");
}

#[test]
fn f_walks_every_problem_across_files_and_wraps() {
    let mut state = corpus();
    let mut seen = Vec::new();
    for _ in 0..5 {
        press(&mut state, "f");
        seen.push((state.expanded.unwrap(), state.case_cursor));
    }
    assert_eq!(seen, [(1, 1), (1, 3), (1, 4), (2, 0), (1, 1)]);
    assert_eq!(
        state.notice.as_deref(),
        Some("problem 1 of 4, wrapped"),
        "the wrap is announced"
    );

    press(&mut state, "F");
    assert_eq!(state.expanded, Some(2), "F goes back, and wraps too");
    press(&mut state, "F");
    assert_eq!((state.expanded, state.case_cursor), (Some(1), 4));
}

#[test]
fn f_starts_with_the_selected_files_own_failure() {
    let mut state = corpus();
    state.on_key(KeyCode::Down);
    press(&mut state, "f");
    assert_eq!((state.expanded, state.case_cursor), (Some(1), 1));
}

#[test]
fn f_with_nothing_wrong_says_so_and_stays_put() {
    let mut state = TestsState::for_test(vec![ran("a.schem", vec![ok("fine")])]);
    press(&mut state, "f");
    assert_eq!(state.expanded, None);
    assert_eq!(state.notice.as_deref(), Some("no failures"));
}

#[test]
fn the_filter_reaches_plots_inside_a_world() {
    let mut state = corpus();
    press(&mut state, "/");
    assert!(state.filter.typing);
    press(&mut state, "HOPPER");
    assert_eq!(state.visible_rows(), [1], "only the world holds a match");
    assert_eq!(state.visible_cases(1), [1]);
    assert_eq!(state.cursor, 1, "the cursor follows onto what is listed");

    state.on_key(KeyCode::Enter); // keep the filter
    state.on_key(KeyCode::Enter); // open the report
    let text = tests_text(&mut state);
    assert!(text.contains("1 of 5 cases"), "{text}");
    assert!(text.contains("hopper_chain"), "{text}");
    assert!(!text.contains("rail_curve"), "{text}");
}

#[test]
fn a_filter_naming_the_file_keeps_all_its_cases_and_words_are_anded() {
    let mut state = corpus();
    press(&mut state, "/oracle");
    assert_eq!(state.visible_cases(1).len(), 5);
    press(&mut state, " tnt");
    assert_eq!(state.visible_rows(), [1]);
    assert_eq!(state.visible_cases(1), [2]);
}

#[test]
fn commands_are_text_while_a_filter_is_typed() {
    let (mut world, mut tests) = (None, None);
    let mut screen = Screen::Tests(corpus());
    for key in ['/', 'q', 'f', 's', '?'] {
        let (next, quit) = handle_key(screen, KeyCode::Char(key), &mut world, &mut tests);
        assert!(!quit, "{key} quit in the middle of a word");
        screen = next;
    }
    let Screen::Tests(state) = &screen else {
        panic!("typing never leaves the screen")
    };
    assert_eq!(state.filter.text, "qfs?");
    assert_eq!(state.show, Show::All);
}

#[test]
fn s_narrows_by_status_down_to_the_cases() {
    let mut state = corpus();
    press(&mut state, "s");
    assert_eq!(state.show, Show::Problems);
    assert_eq!(state.visible_rows(), [1, 2]);
    assert_eq!(state.visible_cases(1), [1, 3, 4]);
    press(&mut state, "s");
    assert_eq!(state.visible_rows(), [0, 1], "passed");
    press(&mut state, "s");
    assert_eq!(state.visible_rows(), [3], "untested");
    press(&mut state, "s");
    assert_eq!(state.visible_rows().len(), 4);
}

/// Results that land while a filter is on must neither move the selection off
/// its file nor leave it on one that is no longer listed.
#[test]
fn the_selection_survives_results_arriving_under_a_filter() {
    let files = ["a.schem", "b.schem", "c.schem"];
    let mut state = TestsState::for_test(Vec::new());
    state.absorb(UiEvent::Discovered(
        files.iter().map(|f| ("".into(), f.into())).collect(),
    ));
    state.on_key(KeyCode::Down);
    assert_eq!(state.cursor, 1);
    state.absorb(UiEvent::Done(
        "a.schem".into(),
        FileOutcome::Ran(vec![ok("x")]),
    ));
    assert_eq!(state.cursor, 1);

    state.show = Show::Problems;
    state.absorb(UiEvent::Done(
        "c.schem".into(),
        FileOutcome::Ran(vec![failed("y", "y: no")]),
    ));
    assert_eq!(state.visible_rows(), [2]);
    assert_eq!(state.cursor, 2);
}

#[test]
fn a_run_over_one_file_opens_its_report_on_the_failure() {
    let mut state = TestsState::for_test(Vec::new());
    state.absorb(UiEvent::Discovered(vec![("".into(), "w".into())]));
    state.absorb(UiEvent::Started("w".into()));
    assert!(state.is_busy());
    state.absorb(UiEvent::Done(
        "w".into(),
        FileOutcome::Ran(vec![ok("a"), failed("b", "b: tick 1: nope")]),
    ));
    assert!(!state.is_busy());
    assert_eq!((state.expanded, state.case_cursor), (Some(0), 1));
}

#[test]
fn arrows_move_between_cases_and_brackets_between_files() {
    let mut state = corpus();
    state.on_key(KeyCode::Enter);
    assert_eq!((state.expanded, state.case_cursor), (Some(0), 0));
    state.on_key(KeyCode::Down);
    state.on_key(KeyCode::Down);
    assert_eq!(state.case_cursor, 1, "stops at the last case");
    press(&mut state, "]");
    assert_eq!(
        (state.expanded, state.case_cursor),
        (Some(1), 1),
        "the report follows, onto the first failure"
    );
    press(&mut state, "[");
    assert_eq!(state.expanded, Some(0));
}

const REPORT: &str = "\
door opens: tick 4: 2 blocks differ:
  Pos { x: 1, y: 2, z: 3 }: expected minecraft:lamp[lit=true,facing=up], got minecraft:lamp[lit=false,facing=up]
  Pos { x: 4, y: 0, z: 0 }: expected air, got minecraft:stone
door opens: event log, ticks 2..=4 (1 block changes):
  tick 3: Pos { x: 1, y: 2, z: 3 }: minecraft:air -> minecraft:lamp[lit=false,facing=up]";

fn plain(lines: &[ratatui::text::Line]) -> Vec<String> {
    lines.iter().map(|line| line.to_string()).collect()
}

#[test]
fn a_block_diff_reads_as_want_over_got() {
    let lines = plain(&tests_screen::report_lines(REPORT, "door opens", false, 40));
    assert_eq!(
        lines,
        [
            "tick 4: 2 blocks differ:",
            "(1, 2, 3)",
            "  − want minecraft:lamp[lit=true,facing=up]",
            "  + got  minecraft:lamp[lit=false,facing=up]",
            "(4, 0, 0)",
            "  − want air",
            "  + got  minecraft:stone",
            "",
            "▸ event log, ticks 2..=4 (1 block changes) — e unfolds",
        ]
    );
}

#[test]
fn e_unfolds_the_event_log() {
    let mut state = TestsState::for_test(vec![ran("d.schem", vec![failed("door opens", REPORT)])]);
    press(&mut state, "f");
    let folded = tests_text(&mut state);
    assert!(folded.contains("e unfolds"), "{folded}");
    assert!(!folded.contains("→"), "{folded}");
    press(&mut state, "e");
    let unfolded = tests_text(&mut state);
    assert!(
        unfolded.contains("tick 3: (1, 2, 3)  minecraft:air → minecraft:lamp"),
        "{unfolded}"
    );
}

/// A plot's findings are labelled with its id, not its case's name.
#[test]
fn a_report_under_another_label_is_still_understood() {
    let report = REPORT.replace("door opens", "plot_17");
    let lines = plain(&tests_screen::report_lines(
        &report,
        "Door opens",
        false,
        40,
    ));
    assert_eq!(lines[0], "tick 4: 2 blocks differ:");
    assert!(lines.last().unwrap().contains("e unfolds"), "{lines:?}");
}

#[test]
fn only_the_property_that_differs_is_emphasised() {
    let (want, got) = ("lamp[lit=true,facing=up]", "lamp[lit=false,facing=up]");
    assert_eq!(loud(&state_spans(want, got, Side::Want)), ["lit=true"]);
    assert_eq!(loud(&state_spans(got, want, Side::Got)), ["lit=false"]);
}

/// The emphasised pieces of a line, which carry more than a colour.
fn loud(spans: &[ratatui::text::Span]) -> Vec<String> {
    use ratatui::style::Modifier;
    spans
        .iter()
        .filter(|s| {
            s.style
                .add_modifier
                .contains(Modifier::BOLD | Modifier::UNDERLINED)
        })
        .map(|s| s.content.to_string())
        .collect()
}

/// Checks name the properties they care about. What else the block turned out
/// to have is not part of the mismatch.
#[test]
fn a_property_nobody_asked_about_is_not_emphasised() {
    let want = "minecraft:redstone_wire[power=5]";
    let got = "minecraft:redstone_wire[east=side,power=8,west=side]";
    assert_eq!(loud(&state_spans(got, want, Side::Got)), ["power=8"]);
    assert_eq!(loud(&state_spans(want, got, Side::Want)), ["power=5"]);
    // A property the block does not have at all is a mismatch.
    let bare = "minecraft:redstone_wire[east=side]";
    assert_eq!(loud(&state_spans(want, bare, Side::Want)), ["power=5"]);
}

#[test]
fn a_wide_report_sets_expected_beside_got() {
    let lines = tests_screen::report_lines(REPORT, "door opens", false, 72);
    assert_eq!(
        plain(&lines),
        [
            "tick 4: 2 blocks differ:",
            "(1, 2, 3)",
            "  − expected                        │ + got",
            "  lamp[lit=true,facing=up]          │ lamp[lit=false,facing=up]",
            "(4, 0, 0)",
            "  air                               │ stone",
            "",
            "▸ event log, ticks 2..=4 (1 block changes) — e unfolds",
        ]
    );
    assert_eq!(loud(&lines[3].spans), ["lit=true", "lit=false"]);
}

#[test]
fn each_side_of_a_diff_wraps_inside_its_own_column_between_properties() {
    let report = "x: tick 1: at 0,0,0: expected minecraft:oak_door[facing=north,half=lower,hinge=left,open=true,powered=true], got minecraft:oak_door[facing=north,half=lower,hinge=left,open=false,powered=true]";
    for width in [56, 57, 80, 100] {
        let lines = tests_screen::report_lines(report, "x", false, width);
        let text = plain(&lines);
        assert!(
            lines.iter().all(|line| line.width() <= usize::from(width)),
            "{width}: {text:#?}"
        );
        let bars: Vec<_> = text[1..].iter().map(|l| l.find('│')).collect();
        assert!(bars.iter().all(|at| at.is_some()), "{width}: {text:#?}");
        // Whole properties, wherever the rows break.
        let left: String = text[2..]
            .iter()
            .map(|l| l.split('│').next().unwrap().trim())
            .collect();
        assert_eq!(
            left, "oak_door[facing=north,half=lower,hinge=left,open=true,powered=true]",
            "{width}"
        );
        assert!(
            text.iter()
                .any(|l| l.contains("open=true") && l.contains("open=false")),
            "the mismatch lines up at {width}: {text:#?}"
        );
    }
}

/// One word longer than its column still has to go somewhere.
#[test]
fn a_diff_of_unbreakable_text_neither_overflows_nor_loses_any() {
    let long = "z".repeat(90);
    let report = format!("a: tick 1: expected {long}, got short");
    let lines = tests_screen::report_lines(&report, "a", false, 60);
    assert!(lines.iter().all(|line| line.width() <= 60));
    let kept = plain(&lines).concat().matches('z').count();
    assert_eq!(kept, 90);
}

/// The pane narrows to the stacked form rather than to unreadable columns.
#[test]
fn a_narrow_terminal_stacks_the_diff() {
    let mut state = TestsState::for_test(vec![ran("d.schem", vec![failed("door opens", REPORT)])]);
    press(&mut state, "f");
    let mut at = |width| rendered_at(width, 30, |f| tests_screen::draw(f, f.area(), &mut state));
    assert!(at(50).contains("− want air"));
    let wide = at(90);
    assert!(
        wide.contains("− expected") && !wide.contains("− want"),
        "{wide}"
    );
}

// ---- jumping between plots and categories ---------------------------------

/// A world whose worker has reported its categories, in the order the engine
/// reports plots: by id, with the categories scattered.
fn grouped_world() -> TestsState {
    let mut state = TestsState::for_test(Vec::new());
    state.absorb(UiEvent::Discovered(vec![
        ("".into(), "a/one.schem".into()),
        ("".into(), "w".into()),
    ]));
    state.absorb(UiEvent::Done(
        "a/one.schem".into(),
        FileOutcome::Ran(vec![ok("solo")]),
    ));
    let category = |name: &str, category: &str| (name.to_string(), category.to_string());
    state.absorb(UiEvent::Grouped(
        "w".into(),
        [
            category("arm", "pistons"),
            category("beam", "dust"),
            category("crank", "pistons"),
            category("dot", "dust"),
            category("echo", "homemade"),
        ]
        .into(),
    ));
    let plots = ["arm", "beam", "crank", "dot", "echo", "stray"];
    state.absorb(UiEvent::Done(
        "w".into(),
        FileOutcome::Ran(plots.map(ok).into()),
    ));
    state
}

fn selected(state: &TestsState) -> &str {
    let row = state.open_row().expect("a report is open");
    let RowState::Done(FileOutcome::Ran(cases)) = &state.rows[row].1 else {
        panic!("it ran")
    };
    &cases[state.case_cursor].name
}

#[test]
fn a_worlds_plots_are_listed_by_category_in_the_worlds_order() {
    let mut state = grouped_world();
    state.on_key(KeyCode::Down);
    state.on_key(KeyCode::Enter);
    let mut order = vec![selected(&state).to_string()];
    for _ in 0..5 {
        state.on_key(KeyCode::Down);
        order.push(selected(&state).to_string());
    }
    // Known categories first, then others by name, then plots without one.
    assert_eq!(order, ["beam", "dot", "arm", "crank", "echo", "stray"]);
    let text = tests_text(&mut state);
    for heading in ["Dust & power 2", "Pistons 2", "homemade 1", "Uncategorised"] {
        assert!(text.contains(heading), "missing {heading:?} in\n{text}");
    }
}

#[test]
fn c_walks_the_categories_of_an_open_world_and_wraps() {
    let mut state = grouped_world();
    state.on_key(KeyCode::Down);
    state.on_key(KeyCode::Enter);
    let mut seen = Vec::new();
    for _ in 0..4 {
        press(&mut state, "c");
        seen.push((
            selected(&state).to_string(),
            state.notice.clone().unwrap_or_default(),
        ));
    }
    let want = [
        ("arm", "Pistons · 2 of 4"),
        ("echo", "homemade · 3 of 4"),
        ("stray", "Uncategorised · 4 of 4"),
        ("beam", "Dust & power · 1 of 4"),
    ];
    assert_eq!(
        seen,
        want.map(|(a, b)| (a.to_string(), b.to_string())),
        "forwards"
    );
    press(&mut state, "C");
    assert_eq!(selected(&state), "stray", "C goes back, round the end");
    // From the middle of a category, C reaches the one before it.
    press(&mut state, "CC");
    state.on_key(KeyCode::Down);
    assert_eq!(selected(&state), "crank");
    press(&mut state, "C");
    assert_eq!(selected(&state), "beam");
}

#[test]
fn the_filter_understands_categories() {
    let mut state = grouped_world();
    press(&mut state, "/pistons");
    state.on_key(KeyCode::Enter);
    assert_eq!(state.visible_rows(), [1]);
    state.on_key(KeyCode::Enter);
    assert_eq!(selected(&state), "arm");
    press(&mut state, "c");
    assert_eq!(state.notice.as_deref(), Some("only one category listed"));
}

#[test]
fn c_with_the_report_closed_goes_from_folder_to_folder() {
    let mut state = TestsState::for_test(vec![
        ran("doors/a.schem", vec![ok("x")]),
        ran("doors/b.schem", vec![ok("x")]),
        ran("lamps/c.schem", vec![ok("x")]),
        ran("lamps/d.schem", vec![ok("x")]),
    ]);
    state.on_key(KeyCode::Down);
    press(&mut state, "c");
    assert_eq!(state.cursor, 2);
    assert_eq!(state.notice.as_deref(), Some("lamps · 2 of 2"));
    assert_eq!(state.open_row(), None, "nothing opened by itself");
    press(&mut state, "c");
    assert_eq!(state.cursor, 0);
    // With a report open it follows along, as it does for [ and ].
    state.on_key(KeyCode::Enter);
    press(&mut state, "c");
    assert_eq!(state.open_row(), Some(2));
}

#[test]
fn n_and_p_step_through_every_case_across_files() {
    let mut state = corpus();
    let mut seen = Vec::new();
    for _ in 0..9 {
        press(&mut state, "n");
        seen.push((state.expanded.unwrap(), state.case_cursor));
    }
    let world = (0..5).map(|case| (1, case));
    let want: Vec<_> = [(0, 0), (0, 1)]
        .into_iter()
        .chain(world)
        .chain([(2, 0), (0, 0)])
        .collect();
    assert_eq!(seen, want);
    assert_eq!(state.notice.as_deref(), Some("case 1 of 8, wrapped"));
    press(&mut state, "p");
    assert_eq!(state.expanded, Some(2), "p goes back, and wraps too");
}

#[test]
fn clicks_in_a_grouped_list_count_the_headings() {
    let mut state = grouped_world();
    state.on_key(KeyCode::Down);
    state.on_key(KeyCode::Enter);
    let text = tests_text(&mut state);
    let find = |what: &str| {
        let y = text.lines().position(|l| l.contains(what)).unwrap();
        u16::try_from(y).unwrap()
    };
    state.click(4, find("crank"));
    assert_eq!(selected(&state), "crank");
    state.click(4, find("Dust & power"));
    assert_eq!(selected(&state), "beam", "a heading picks its first plot");
}

// ---- rendering on request -------------------------------------------------

/// A render the test controls: nothing is spawned.
fn rendering(state: &mut TestsState, path: &str, case: &str) -> mpsc::Sender<Rendered> {
    let (sender, receiver) = mpsc::channel();
    state.begin_render(path.into(), case.into(), receiver, None);
    sender
}

#[test]
fn a_report_offers_a_render_and_never_starts_one_by_itself() {
    let mut state = corpus();
    press(&mut state, "f");
    let text = tests_text(&mut state);
    assert!(text.contains("▢ r renders this in 3D"), "{text}");
    // A plot the engine refused has no run to show.
    press(&mut state, "ff");
    assert_eq!(state.case_cursor, 4);
    let text = tests_text(&mut state);
    assert!(!text.contains("renders this"), "{text}");
}

#[test]
fn a_render_shows_its_progress_then_where_the_file_is() {
    let mut state = corpus();
    press(&mut state, "f");
    let sender = rendering(&mut state, "worlds/oracle", "hopper_chain");
    state.notice = None; // as any key does
    let text = tests_text(&mut state);
    assert!(text.contains("rendering in 3D…"), "{text}");
    assert!(
        text.lines()
            .next()
            .unwrap()
            .contains("rendering hopper_chain"),
        "the summary says so whatever is selected: {text}"
    );
    press(&mut state, "r");
    assert_eq!(
        state.notice.as_deref(),
        Some("still rendering hopper_chain"),
        "one at a time"
    );

    let file = PathBuf::from("out/hopper.gif");
    sender
        .send(Ok(vec![("hopper_chain".into(), file)]))
        .unwrap();
    state.drain_events();
    assert_eq!(state.notice.as_deref(), Some("rendered hopper_chain"));
    let text = tests_text(&mut state);
    assert!(text.contains("▣ 3D render  out/hopper.gif"), "{text}");
    assert!(
        text.contains("✗ ▣ hopper_chain"),
        "marked in the list: {text}"
    );

    press(&mut state, "r");
    assert_eq!(
        state.notice.as_deref(),
        Some("already rendered: out/hopper.gif")
    );
    press(&mut state, "n");
    let text = tests_text(&mut state);
    assert!(
        text.contains("▢ r renders this in 3D"),
        "the next case has none yet: {text}"
    );
}

#[test]
fn a_render_that_fails_says_why_and_can_be_tried_again() {
    let mut state = corpus();
    press(&mut state, "f");
    let sender = rendering(&mut state, "worlds/oracle", "hopper_chain");
    sender.send(Err("no graphics adapter".into())).unwrap();
    state.drain_events();
    let text = tests_text(&mut state);
    assert!(
        text.contains("! 3D render failed  no graphics adapter"),
        "{text}"
    );

    // A worker that dies without a word must not leave it spinning for ever.
    drop(rendering(&mut state, "worlds/oracle", "hopper_chain"));
    state.drain_events();
    let text = tests_text(&mut state);
    assert!(text.contains("stopped unexpectedly"), "{text}");
}

#[test]
fn the_runners_answer_is_read_for_files_or_a_reason() {
    let out = r#"{"files":[
        {"path":"w","status":"ran","cases":[{"name":"a","ok":true,"render":"r/a.gif"}]},
        {"path":"w","status":"broken","error":"no"},
        {"path":"w","status":"ran","cases":[{"name":"b","ok":false}]}]}"#;
    let read = |case, err| tests_screen::read_render(case, out, err);
    assert_eq!(read("a", ""), Ok(vec![("a".into(), "r/a.gif".into())]));
    let warnings = "render warning (b): no adapter\nWarning: Failed to resolve block x\n";
    assert_eq!(read("b", warnings), Err("(b): no adapter".into()));
    // A structure it cannot convert is dropped without a word.
    let silent = "the renderer cannot read this structure";
    assert_eq!(read("b", "Warning: Failed\n"), Err(silent.into()));
    // Refused before it got as far as a report.
    let refused = tests_screen::read_render("a", "", "loading pack p.zip: not a zip\n");
    assert_eq!(refused, Err("loading pack p.zip: not a zip".into()));
}

#[test]
fn a_render_finishing_after_its_file_was_run_again_is_harmless() {
    let mut state = corpus();
    let sender = rendering(&mut state, "worlds/oracle", "hopper_chain");
    state.rows[1].1 = RowState::Running;
    sender
        .send(Ok(vec![("hopper_chain".into(), "x.gif".into())]))
        .unwrap();
    state.drain_events();
    assert!(matches!(state.rows[1].1, RowState::Running));
}

#[test]
fn r_where_there_is_nothing_to_render_explains_itself() {
    let mut state = corpus();
    press(&mut state, "fffr"); // the refused plot
    let why = |state: &TestsState| state.notice.clone().unwrap_or_default();
    assert!(why(&state).contains("never ran"), "{}", why(&state));
    press(&mut state, "fr"); // the unreadable file
    assert!(why(&state).contains("never ran"), "{}", why(&state));
    state.on_key(KeyCode::Esc);
    state.on_key(KeyCode::End);
    press(&mut state, "r");
    assert!(why(&state).contains("no test"), "{}", why(&state));

    let mut state = TestsState::for_test(vec![("a.schem".into(), RowState::Pending)]);
    press(&mut state, "r");
    assert_eq!(why(&state), "not finished yet");
}

#[test]
fn a_long_report_scrolls_and_never_past_its_end() {
    let report: String = (0..200)
        .map(|i| format!("x: tick {i}: finding {i}\n"))
        .collect();
    let mut state = TestsState::for_test(vec![ran("d.schem", vec![failed("x", &report)])]);
    press(&mut state, "f");
    for _ in 0..40 {
        state.on_key(KeyCode::PageDown);
    }
    let text = tests_text(&mut state);
    assert!(text.contains("finding 199"), "{text}");
    // The overshoot is gone: one step up moves at once.
    let bottom = state.report_scroll;
    state.on_key(KeyCode::Up);
    assert_eq!(state.report_scroll, bottom - 1);
}

#[test]
fn esc_on_tests_peels_one_layer_at_a_time() {
    let mut state = corpus();
    press(&mut state, "/oracle");
    state.on_key(KeyCode::Enter);
    state.on_key(KeyCode::Enter);
    assert!(state.open_row().is_some());
    state.on_key(KeyCode::Esc);
    assert!(state.open_row().is_none());
    assert!(state.filter.is_active(), "the filter outlives the report");
    assert!(state.esc_has_work());
    state.on_key(KeyCode::Esc);
    assert!(!state.filter.is_active());
    assert!(!state.esc_has_work(), "the next esc means back");
}

#[test]
fn an_empty_run_and_an_empty_search_say_what_to_do() {
    let mut state = TestsState::for_test(Vec::new());
    let text = tests_text(&mut state);
    assert!(text.contains("nothing to test here"), "{text}");

    let mut state = corpus();
    press(&mut state, "/zzz");
    let text = tests_text(&mut state);
    assert!(text.contains("nothing matches"), "{text}");
    assert!(text.contains("0 of 4 files"), "{text}");
}

#[test]
fn clicks_on_a_filtered_scrolled_list_land_on_the_row_drawn_there() {
    let rows = (0..60)
        .map(|i| ran(&format!("f{i:02}.schem"), vec![ok("a")]))
        .collect();
    let mut state = TestsState::for_test(rows);
    state.on_key(KeyCode::End);
    let text = tests_text(&mut state);
    let (area, _) = state.hit_rows.expect("rows were drawn");
    let y = area.y + 3;
    let line = text.lines().nth(usize::from(y)).unwrap();
    state.click(area.x + 5, y);
    let clicked = state.rows[state.cursor].0.display().to_string();
    assert!(line.contains(&clicked), "clicked {clicked} on {line:?}");
}

#[test]
fn asking_to_inspect_a_whole_world_explains_itself() {
    let dir = std::env::temp_dir().join(format!("nucleation-world-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("region")).unwrap();
    std::fs::write(dir.join("level.dat"), b"x").unwrap();
    let mut state = TestsState::for_test(vec![(
        dir.clone(),
        RowState::Done(FileOutcome::Ran(vec![ok("a"), ok("b")])),
    )]);
    press(&mut state, "i");
    assert!(state.notice.as_deref().unwrap().contains("pick a plot"));
    std::fs::remove_dir_all(&dir).ok();
}

// ---- a world of hundreds of plots -----------------------------------------

/// The oracle world's size and shape: 469 plots in 15 categories, reported in
/// an order that scatters them, one failing and one refused.
fn big_world() -> TestsState {
    let categories = mc_test::oracle_world::generate::CATEGORIES.map(|(id, ..)| id);
    let names: Vec<String> = (0..469).map(|i| format!("mc_plot_{i:03}")).collect();
    let mut state = TestsState::for_test(Vec::new());
    state.absorb(UiEvent::Discovered(vec![("".into(), "w".into())]));
    state.absorb(UiEvent::Grouped(
        "w".into(),
        (names.iter().enumerate())
            .map(|(i, name)| (name.clone(), categories[i % 15].to_string()))
            .collect(),
    ));
    let cases = names.iter().enumerate().map(|(i, name)| match i {
        100 => failed(name, "tick 3: expected air, got stone"),
        200 => refused(name, "no behaviour for dragon_egg"),
        _ => ok(name),
    });
    state.absorb(UiEvent::Done("w".into(), FileOutcome::Ran(cases.collect())));
    state
}

/// The line the selection is drawn on, found by its bold background.
fn drawn_selection(state: &mut TestsState) -> Option<String> {
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
    terminal
        .draw(|frame| tests_screen::draw(frame, frame.area(), state))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let selected = theme::selected().bg;
    (0..buffer.area.height).rev().find_map(|y| {
        let lit = |x: &u16| buffer.cell((*x, y)).is_some_and(|c| Some(c.bg) == selected);
        let line: String = (0..buffer.area.width)
            .filter(lit)
            .map(|x| buffer.cell((x, y)).unwrap().symbol())
            .collect();
        (!line.is_empty()).then(|| line.trim_end().to_string())
    })
}

/// Only the rows in sight are built, so the arithmetic that picks them has to
/// keep the selection among them wherever the keys go.
#[test]
fn the_selected_plot_stays_in_sight_all_the_way_through_a_big_world() {
    let mut state = big_world();
    let check = |state: &mut TestsState| {
        let line = drawn_selection(state).expect("something is selected");
        assert!(line.ends_with(selected(state)), "{line:?}");
    };
    press(&mut state, "g");
    check(&mut state);
    for keys in ["j", "J", "k", "G", "K", "c", "C", "f", "F", "n", "p"] {
        for _ in 0..12 {
            press(&mut state, keys);
            check(&mut state);
        }
    }
}

#[test]
fn a_page_of_plots_is_what_fits_and_the_title_says_where_it_is() {
    let mut state = big_world();
    press(&mut state, "g");
    let text = rendered_at(120, 40, |f| tests_screen::draw(f, f.area(), &mut state));
    assert!(text.contains(" 1/469 "), "{text}");
    assert!(text.contains("469 cases"), "{text}");
    press(&mut state, "J");
    let text = rendered_at(120, 40, |f| tests_screen::draw(f, f.area(), &mut state));
    let page = state.case_cursor;
    assert!((20..40).contains(&page), "a page moved {page}");
    assert!(text.contains(&format!(" {}/469 ", page + 1)), "{text}");
    press(&mut state, "K");
    assert_eq!(state.case_cursor, 0);
}

/// A filter that shortens the list must not leave the window past its end.
#[test]
fn filtering_from_the_far_end_fills_the_list_from_the_top() {
    let mut state = big_world();
    press(&mut state, "G");
    assert!(drawn_selection(&mut state).is_some());
    press(&mut state, "/mc_plot_10");
    let text = rendered_at(120, 40, |f| tests_screen::draw(f, f.area(), &mut state));
    assert!(text.contains("10 of 469 cases"), "{text}");
    for i in 100..110 {
        assert!(text.contains(&format!("mc_plot_{i}")), "{i}: {text}");
    }
}

#[test]
fn a_big_world_filters_by_category_and_status_together() {
    let mut state = big_world();
    press(&mut state, "/pistons");
    state.on_key(KeyCode::Enter);
    assert_eq!(state.visible_cases(0).len(), 31);
    state.on_key(KeyCode::Esc);
    state.on_key(KeyCode::Esc);
    press(&mut state, "s");
    let names: Vec<usize> = state.visible_cases(0);
    assert_eq!(names.len(), 2, "the failure and the refusal");
}

/// One file holds all 469 plots, so counting files said 0/1 for half a minute.
#[test]
fn a_running_world_says_which_plot_it_is_on() {
    let mut state = TestsState::for_test(vec![
        ran("a.schem", vec![ok("a")]),
        ("w".into(), RowState::Running),
    ]);
    let progress = |done| {
        let plot = "cart_cactus".to_string();
        UiEvent::Progress(
            "w".into(),
            Progress {
                done,
                total: 469,
                plot,
            },
        )
    };
    state.absorb(progress(136));
    let text = tests_text(&mut state);
    assert!(text.contains("1/2 files · plot 137 of 469"), "{text}");
    assert!(text.contains("cart_cactus"), "{text}");
    assert!(text.contains(" 136/469 plots "), "beside its row: {text}");

    state.on_key(KeyCode::Down);
    state.on_key(KeyCode::Enter);
    let text = tests_text(&mut state);
    assert!(text.contains("not finished yet"), "{text}");

    state.absorb(UiEvent::Done("w".into(), FileOutcome::Ran(vec![ok("b")])));
    let text = tests_text(&mut state);
    assert!(!text.contains("469"), "gone once it is done: {text}");
    assert!(!text.contains("not finished yet"), "and so is this: {text}");

    // A world alone needs no count of files.
    let mut state = TestsState::for_test(vec![("w".into(), RowState::Running)]);
    state.absorb(progress(0));
    let text = tests_text(&mut state);
    assert!(
        text.contains("plot 1 of 469") && !text.contains("files ·"),
        "{text}"
    );
}

// ---- the committed oracle world -------------------------------------------

fn oracle_world() -> Option<PathBuf> {
    let world = PathBuf::from("../../worlds/mc-tick-oracle");
    world.join("level.dat").is_file().then_some(world)
}

/// The screen runs a world's plots itself to report on each. What it makes of
/// them must be what `nucleation test` makes of them.
#[test]
fn plots_run_one_by_one_come_out_as_the_command_line_has_them() {
    let Some(world) = oracle_world() else { return };
    let mut scanned = mc_test::oracle_world::scan::scan(&world).expect("scans");
    assert!(scanned.plots.len() >= 469, "{}", scanned.plots.len());
    scanned.plots.truncate(3);
    let (sender, receiver) = mpsc::channel();
    let Some(FileOutcome::Ran(ours)) = tests_screen::run_plots(&world, &scanned, &sender) else {
        panic!("it ran")
    };
    drop(sender);
    let steps: Vec<(usize, usize)> = receiver
        .iter()
        .filter_map(|event| match event {
            UiEvent::Progress(_, at) => Some((at.done, at.total)),
            _ => None,
        })
        .collect();
    assert_eq!(steps, [(0, 3), (1, 3), (2, 3)]);
    let options = crate::commands::test::Options {
        filter: scanned.plots[0].spec.id.clone(),
        specs: None,
        json: false,
        trace_window: 2,
        data_version: None,
        paths: Vec::new(),
        render: None,
    };
    let FileOutcome::Ran(theirs) = crate::commands::test::run_file_caught(&world, &world, &options)
    else {
        panic!("it ran")
    };
    let theirs = theirs.iter().find(|case| case.name == ours[0].name);
    let theirs = theirs.expect("the same name");
    assert_eq!(ours[0].ticks, theirs.ticks);
    assert_eq!(ours[0].outcome, theirs.outcome);

    // Nobody listening: stop, rather than finish a run nobody will see.
    let (sender, receiver) = mpsc::channel();
    drop(receiver);
    assert!(tests_screen::run_plots(&world, &scanned, &sender).is_none());
}

/// `i` on a plot lifts its box out of the world's regions; the preview must
/// come along, since that is the reason to press it.
#[test]
fn a_plot_of_the_oracle_world_opens_in_the_inspector() {
    let Some(world) = oracle_world() else { return };
    let scanned = mc_test::oracle_world::scan::scan(&world).expect("scans");
    let plot = scanned.plots.first().expect("has plots");
    let state = InspectorState::for_plot(&world, &plot.spec.id).expect("opens");
    assert!(state.report.format.starts_with("oracle plot"));
    assert!(state.report.total_blocks > 0);
    assert!(state.report.voxels.is_some());
    assert!(InspectorState::for_plot(&world, "no such plot").is_err());
}

/// The same through the key, in the background, as a user gets it.
#[test]
fn i_on_a_plot_opens_it_and_takes_its_notice_away() {
    let Some(world) = oracle_world() else { return };
    let scanned = mc_test::oracle_world::scan::scan(&world).expect("scans");
    let name = scanned.plots[0].spec.id.clone();
    let path = world.display().to_string();
    let mut state = TestsState::for_test(vec![ran(&path, vec![ok("another"), ok(&name)])]);
    state.on_key(KeyCode::Enter);
    state.on_key(KeyCode::Down);
    press(&mut state, "i");
    assert_eq!(state.notice.as_deref(), Some("opening…"));

    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let opened = loop {
        state.drain_events();
        if let Some(opened) = state.take_ready() {
            break opened;
        }
        assert!(std::time::Instant::now() < deadline, "{:?}", state.notice);
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(opened.from_tests, "esc must come back here");
    let run = opened.last_run.expect("the run comes along");
    assert_eq!(run.name, name);
    assert_eq!(state.notice, None);
}

// ---- the browser ----------------------------------------------------------

#[test]
fn a_world_is_listed_as_one_and_enter_runs_it_with_the_way_back_kept() {
    let dir = std::env::temp_dir().join(format!("nucleation-worlds-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("oracle/region")).unwrap();
    std::fs::write(dir.join("oracle/level.dat"), b"x").unwrap();
    std::fs::create_dir_all(dir.join("plain")).unwrap();

    let state = BrowserState::new(dir.clone());
    assert_eq!(state.entries[0].kind, Kind::World);
    assert_eq!(state.entries[1].kind, Kind::Dir);

    let (mut world, mut tests) = (None, None);
    let (screen, _) = handle_key(
        Screen::Browser(state),
        KeyCode::Enter,
        &mut world,
        &mut tests,
    );
    let Screen::Tests(run) = &screen else {
        panic!("a world opens as a run")
    };
    assert!(run.scope_label.contains("oracle"));
    let (screen, _) = handle_key(screen, KeyCode::Esc, &mut world, &mut tests);
    let Screen::Browser(back) = screen else {
        panic!("esc returns to the listing")
    };
    assert_eq!(back.dir, dir);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn going_up_lands_on_the_folder_just_left() {
    let dir = std::env::temp_dir().join(format!("nucleation-up-{}", std::process::id()));
    for name in ["a", "b", "c"] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    let mut state = BrowserState::new(dir.join("b"));
    state.on_key(KeyCode::Left);
    assert_eq!(state.entries[state.cursor].path.file_name().unwrap(), "b");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_browser_filter_narrows_while_the_arrows_still_move() {
    let dir = std::env::temp_dir().join(format!("nucleation-filter-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["door one.schem", "door two.schem", "lamp.schem"] {
        std::fs::write(dir.join(name), b"x").unwrap();
    }
    let mut state = BrowserState::new(dir.clone());
    for key in "/door".chars() {
        state.on_key(KeyCode::Char(key));
    }
    assert_eq!(state.visible().len(), 2);
    state.on_key(KeyCode::Down);
    assert_eq!(state.cursor, 1);
    assert!(state.filter.typing, "moving does not end the search");
    let text = rendered(|frame| crate::tui::browser::draw(frame, frame.area(), &mut state));
    assert!(text.contains("2 of 3"), "{text}");
    assert!(text.contains("/door▏"), "{text}");
    std::fs::remove_dir_all(&dir).ok();
}

// ---- the inspector --------------------------------------------------------

#[test]
fn an_inspector_opened_from_a_test_goes_back_to_it() {
    let mut inspector = InspectorState::new(sample_report());
    inspector.from_tests = true;
    let (mut world, mut tests) = (None, Some(corpus()));
    let (screen, _) = handle_key(
        Screen::Inspector(inspector),
        KeyCode::Esc,
        &mut world,
        &mut tests,
    );
    let Screen::Tests(state) = screen else {
        panic!("esc returns to the run it came from")
    };
    assert_eq!(state.rows.len(), 4);
}

/// `door.litematic` has a parent, and it is the empty string.
#[test]
fn esc_from_a_bare_file_name_lists_the_working_directory() {
    let mut state = InspectorState::new(sample_report());
    let crate::tui::app::Transition::To(Screen::Browser(browser)) = state.on_key(KeyCode::Esc)
    else {
        panic!("esc goes to the browser")
    };
    assert_eq!(browser.status, None);
    assert!(!browser.entries.is_empty());
}

#[test]
fn the_inspector_filter_narrows_the_palette_and_the_cases() {
    let mut state = InspectorState::new(sample_report());
    for key in "/lamp".chars() {
        state.on_key(KeyCode::Char(key));
    }
    let text = rendered(|frame| draw_inspector(frame, frame.area(), &mut state));
    assert!(text.contains("redstone_lamp[lit=false]"), "{text}");
    assert!(!text.contains("▇ stone"), "{text}");
    assert!(text.contains("1 of 2 states"), "{text}");

    state.on_key(KeyCode::Esc);
    for key in "/shuts".chars() {
        state.on_key(KeyCode::Char(key));
    }
    assert_eq!(state.visible_cases(), [1]);
    assert_eq!(state.case_cursor, 1, "the selection moves onto the match");
}

/// Opening a failure in the inspector must not lose what failed.
#[test]
fn the_test_tab_shows_the_run_it_was_opened_from() {
    let mut state = InspectorState::new(sample_report());
    state.show_run(failed(
        "a door shuts",
        "a door shuts: tick 2: at 1,2,3: expected minecraft:air, got minecraft:stone",
    ));
    assert_eq!(state.case_cursor, 1, "on the case that was selected");
    let text = rendered_at(100, 30, |frame| {
        draw_inspector(frame, frame.area(), &mut state)
    });
    assert!(text.contains("did not pass"), "{text}");
    state.tab = 2;
    let draw = |state: &mut InspectorState| {
        rendered_at(100, 30, |frame| draw_inspector(frame, frame.area(), state))
    };
    let text = draw(&mut state);
    assert!(text.contains("− expected"), "{text}");
    assert!(text.contains("1 check(s)"), "its digest follows: {text}");
    state.on_key(KeyCode::Char('n'));
    let text = draw(&mut state);
    assert!(!text.contains("− expected"), "another case: {text}");

    // A plot lifted out of a world carries no suite of its own.
    state.report.embedded_test = None;
    let text = draw(&mut state);
    assert!(text.contains("last run"), "{text}");
    assert!(text.contains("− expected"), "{text}");
}

#[test]
fn scrolling_past_the_end_is_not_a_debt() {
    let mut state = InspectorState::new(sample_report());
    for _ in 0..50 {
        state.on_key(KeyCode::Down);
    }
    let text = rendered(|frame| draw_inspector(frame, frame.area(), &mut state));
    assert!(text.contains("▇ stone"), "{text}");
    assert_eq!(state.scroll[0], 0, "everything fits, so nothing scrolls");
}

#[test]
fn camera_keys_ease_and_held_keys_add_up() {
    let mut state = with_voxels();
    state.on_key(KeyCode::Right);
    state.on_key(KeyCode::Right);
    assert_eq!(state.camera, Camera::HOME, "nothing jumps");
    let goal = state.goal.expect("a movement is under way");
    assert!((goal.yaw - Camera::HOME.yaw - 0.4).abs() < 1e-5);

    let mut now = std::time::Instant::now();
    let mut frames = 0;
    while state.animate(now) {
        now += Duration::from_millis(16);
        frames += 1;
        assert!(frames < 200, "the camera never settles");
    }
    assert!(frames > 3, "it moved in steps, not one jump");
    assert_eq!(state.camera, goal);
}

/// How much of a pane's width shows the build and not the background.
fn painted_width(state: &mut InspectorState, width: u16, height: u16) -> f32 {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| draw_inspector(frame, frame.area(), state))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let pane = state.hit_view;
    let empty = buffer.cell((pane.x, pane.y)).expect("a corner").bg;
    let painted = |x: &u16| {
        (pane.y..pane.y + pane.height).any(|y| {
            let cell = buffer.cell((*x, y)).unwrap();
            cell.symbol() == "▀" || cell.bg != empty
        })
    };
    let columns = (pane.x..pane.x + pane.width).filter(painted).count();
    columns as f32 / f32::from(pane.width)
}

/// The two builds this was tuned on: a machine on a 60-block track and a
/// processor behind a 128×128 display.
#[test]
fn the_cruiser_and_the_teapot_fill_the_preview() {
    for (file, dims) in [
        ("slimestone-cruiser/flagship_cruiser.schem", (70, 12, 16)),
        ("riscv-teapot/synth/riscv_teapot_v1.schem", (128, 128, 47)),
    ] {
        let path = PathBuf::from("../../research").join(file);
        if !path.exists() {
            continue;
        }
        let report = crate::model::gather(&path).expect("gathers");
        assert_eq!(report.voxels.as_ref().expect("fits the preview").dims, dims);
        let mut state = InspectorState::new(report);
        state.tab = 3;
        // The track spans the pane; the cube is as tall as it.
        let wide = painted_width(&mut state, 120, 40);
        let least = if dims.0 == 70 { 0.7 } else { 0.4 };
        assert!(wide > least, "{file}: {wide} of the pane's width");
        // The overview's small pane was drawn at a fixed shape and shrunk.
        if dims.0 == 70 {
            state.tab = 0;
            let small = painted_width(&mut state, 120, 40);
            assert!(small > 0.6, "{file}: {small} of the small pane");
        }
    }
}

#[test]
fn shifted_letters_pan_along_the_build_and_zero_brings_it_back() {
    let mut state = with_voxels();
    rendered(|frame| draw_inspector(frame, frame.area(), &mut state));
    press_all(&mut state, "f+++L");
    let goal = state.goal.expect("a movement is under way");
    assert!(goal.pan[0] > 0.0, "looking north, right is east: {goal:?}");
    assert_eq!(goal.pan[1], 0.0);
    press_all(&mut state, "K");
    assert!(state.goal.unwrap().pan[1] > 0.0);
    press_all(&mut state, "0");
    assert_eq!(state.goal.unwrap().pan, [0.0; 3]);
}

#[test]
fn asking_for_the_front_twice_shows_the_back() {
    let mut state = with_voxels();
    press_all(&mut state, "f");
    let front = state.goal.unwrap();
    assert_eq!(front.looking(), "looking north");
    press_all(&mut state, "f");
    assert_eq!(state.goal.unwrap().looking(), "looking south");
    press_all(&mut state, "f");
    assert!(state.goal.unwrap().faces_like(front));
    press_all(&mut state, "t");
    assert_eq!(state.goal.unwrap().looking(), "looking down");
}

#[test]
fn five_and_d_square_up_on_the_display_and_zero_undoes_it() {
    let lamp = crate::tui::voxel::block_color("minecraft:waxed_copper_bulb");
    let mut report = sample_report();
    // An 8×8 screen on the north side of a machine 20 deep.
    let mut cells = vec![0x40_80_c0; 8 * 8 * 20];
    for y in 0..8 {
        cells[y * 20 * 8..][..8].fill(lamp);
    }
    report.voxels = Some(crate::model::VoxelGrid {
        dims: (8, 8, 20),
        cells,
    });
    let mut state = InspectorState::new(report);
    for tab in [0, 3] {
        state.tab = tab;
        rendered(|frame| draw_inspector(frame, frame.area(), &mut state));
        for key in ["5", "d", "D"] {
            press_all(&mut state, "0+ ");
            press_all(&mut state, key);
            let goal = state.goal.expect("a movement is under way");
            assert_eq!((goal.looking(), goal.pitch), ("looking south", 0.0));
            assert_eq!(goal.pan, [0.0, 0.0, -10.0], "the middle of the screen");
            assert!(!state.spinning, "held still to be read");
        }
        assert_eq!(state.tab, tab, "not a tab key");
    }
    press_all(&mut state, "0");
    assert_eq!(state.goal.unwrap().pan, [0.0; 3]);
    state.tab = 1;
    state.goal = None;
    press_all(&mut state, "5d");
    assert!(state.goal.is_none(), "nothing to turn on the other tabs");
}

fn press_all(state: &mut InspectorState, keys: &str) {
    for key in keys.chars() {
        state.on_key(KeyCode::Char(key));
    }
}

#[test]
fn grabbing_the_view_cancels_a_movement_in_progress() {
    let mut state = with_voxels();
    state.on_key(KeyCode::Char('+'));
    assert!(state.goal.is_some());
    state.orbit_drag(2.0, 0.0);
    assert!(state.goal.is_none());
}

#[test]
fn the_turntable_turns_until_told_not_to() {
    let mut state = with_voxels();
    state.on_key(KeyCode::Char(' '));
    let start = std::time::Instant::now();
    assert!(state.animate(start));
    assert!(state.animate(start + Duration::from_millis(100)));
    assert!(state.camera.yaw > Camera::HOME.yaw);
    state.on_key(KeyCode::Char(' '));
    assert!(!state.animate(start + Duration::from_millis(200)));
}

#[test]
fn the_preview_draws_through_half_blocks() {
    let mut state = with_voxels();
    let text = rendered(|frame| draw_inspector(frame, frame.area(), &mut state));
    assert!(text.contains('▀'), "{text}");
    assert!(text.contains("2 × 2 × 2"), "{text}");
}

// ---- the shell ------------------------------------------------------------

#[test]
fn help_opens_scrolls_and_keeps_every_key_to_itself() {
    let mut shell = Shell::new(Screen::Tests(corpus()));
    assert!(!shell.on_event(key_event(KeyCode::Char('?'))));
    assert!(shell.help.open);
    // `f` would open a report and `q` would quit; here neither reaches the
    // screen, and `q` only closes the overlay.
    shell.on_event(key_event(KeyCode::Char('f')));
    assert!(!shell.on_event(key_event(KeyCode::Char('q'))));
    assert!(!shell.help.open);
    let Screen::Tests(state) = &shell.screen else {
        panic!("still on tests")
    };
    assert_eq!(state.expanded, None);
}

#[test]
fn help_lists_the_keys_of_the_screen_it_covers() {
    let mut help = Help::default();
    help.on_key(KeyCode::Char('?'), false);
    let mut screen = Screen::Tests(corpus());
    let text = rendered_at(100, 30, |frame| draw_app(frame, &mut screen, &mut help));
    assert!(text.contains("next / previous failure"), "{text}");
    assert!(!text.contains("orbit"), "{text}");
    let mut screen = Screen::Inspector(with_voxels());
    let text = rendered_at(100, 40, |frame| draw_app(frame, &mut screen, &mut help));
    assert!(text.contains("orbit"), "{text}");
    assert!(!text.contains('▀'), "no picture under the overlay: {text}");
}

#[test]
fn ctrl_c_quits_even_while_typing_or_reading_help() {
    let ctrl_c = || Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    let mut shell = Shell::new(Screen::Tests(corpus()));
    shell.on_event(key_event(KeyCode::Char('/')));
    assert!(shell.on_event(ctrl_c()));
    let mut shell = Shell::new(Screen::Tests(corpus()));
    shell.on_event(key_event(KeyCode::Char('?')));
    assert!(shell.on_event(ctrl_c()));
}

/// The chips' click zones once sat eight columns left of the chips.
#[test]
fn the_header_chips_are_clickable_where_they_are_drawn() {
    let mut screen = Screen::Tests(corpus());
    let text = rendered(|frame| draw_app(frame, &mut screen, &mut Help::default()));
    let header = text.lines().next().unwrap();
    let (browse, tests) = header_chips();
    let at = |zone: &std::ops::Range<u16>| &header[usize::from(zone.start)..usize::from(zone.end)];
    assert_eq!(at(&browse), " browse ");
    assert_eq!(at(&tests), " tests ");

    let mut shell = Shell::new(screen);
    shell.on_event(click_at(tests.start, 0));
    assert!(matches!(shell.screen, Screen::Tests(_)), "already there");
    shell.on_event(click_at(browse.end - 1, 0));
    assert!(matches!(shell.screen, Screen::Browser(_)));
}

#[test]
fn dropping_an_unreadable_file_says_why() {
    let dir = std::env::temp_dir().join(format!("nucleation-bad-drop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("not a schematic.txt");
    std::fs::write(&file, b"hello").unwrap();
    let Some(Screen::Browser(state)) =
        crate::tui::app::open_dropped_path(&file.display().to_string())
    else {
        panic!("lands in the file's folder")
    };
    assert!(state.status.unwrap().contains("not a schematic.txt"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn no_size_or_screen_panics_and_help_is_always_offered() {
    for (width, height) in [(1, 1), (12, 3), (40, 10), (60, 16), (80, 24), (200, 60)] {
        let mut open = corpus();
        press(&mut open, "f");
        for mut screen in [
            Screen::Tests(corpus()),
            Screen::Tests(open),
            Screen::Tests(TestsState::for_test(Vec::new())),
            Screen::Inspector(with_voxels()),
            Screen::Inspector(InspectorState::new(sample_report())),
            Screen::Browser(BrowserState::new(".".into())),
        ] {
            let mut help = Help::default();
            let text = rendered_at(width, height, |frame| {
                draw_app(frame, &mut screen, &mut help)
            });
            if width >= 40 && height >= 10 {
                assert!(text.contains("? help"), "{width}×{height}:\n{text}");
            }
            help.on_key(KeyCode::Char('?'), false);
            rendered_at(width, height, |frame| {
                draw_app(frame, &mut screen, &mut help)
            });
        }
    }
}

// ---- shared pieces --------------------------------------------------------

#[test]
fn filters_edit_match_and_let_go() {
    let mut filter = Filter {
        typing: true,
        ..Filter::default()
    };
    assert!(filter.matches("anything"), "no text matches everything");
    for key in "Lamp LIT".chars() {
        assert!(filter.on_key(KeyCode::Char(key)));
    }
    assert!(filter.matches("redstone lamp, lit"));
    assert!(!filter.matches("redstone lamp"));
    assert!(!filter.on_key(KeyCode::Down), "arrows are not edits");
    filter.on_key(KeyCode::Enter);
    assert!(filter.is_active() && !filter.typing);
    filter.text.clear();
    filter.typing = true;
    filter.on_key(KeyCode::Backspace);
    assert!(!filter.typing, "backspace on nothing leaves the prompt");
}

#[test]
fn terminals_without_24_bit_colour_get_the_nearest_indexed_one() {
    let env = |pairs: &'static [(&str, &str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        }
    };
    assert!(theme::is_truecolor(env(&[("COLORTERM", "truecolor")])));
    assert!(theme::is_truecolor(env(&[("TERM", "xterm-kitty")])));
    assert!(!theme::is_truecolor(env(&[
        ("TERM", "xterm-256color"),
        ("TERM_PROGRAM", "Apple_Terminal"),
    ])));
    assert_eq!(theme::nearest_indexed((0, 0, 0)), 16);
    assert_eq!(theme::nearest_indexed((255, 0, 0)), 196);
    assert_eq!(theme::nearest_indexed((0x0d, 0x11, 0x17)), 233);
}

#[test]
fn long_text_is_shortened_from_the_front_and_wrapped_to_the_pane() {
    use ratatui::text::Line;
    assert_eq!(fit_tail("a/b/door.schem", 20), "a/b/door.schem");
    assert_eq!(fit_tail("corpus/doors/door.schem", 11), "…door.schem");
    assert_eq!(fit_tail("abc", 0), "");
    let wrapped = wrap_lines(vec![Line::raw("abcdefg"), Line::raw("xy")], 3);
    assert_eq!(plain(&wrapped), ["abc", "def", "g", "xy"]);
    let words = wrap_lines(vec![Line::raw("two short words")], 11);
    assert_eq!(plain(&words), ["two short ", "words"], "words stay whole");
}
