#![cfg(feature = "code-js")]

use nucleation_mcp::{
    code_exec::run_js_exec,
    domains::build_registry,
    session::{SessionManager, WorkspaceKind},
    skills::read_skill_uri,
};
use serde_json::json;

#[test]
fn branch_and_timing_lesson_matches_mc_tick() {
    let sessions = SessionManager::new();
    sessions
        .create("lab", WorkspaceKind::Hdl, false, None, None)
        .unwrap();
    let lesson = read_skill_uri("skill://redstone-hdl/examples/branch-and-timing.js").unwrap();
    let code = lesson["contents"][0]["text"].as_str().unwrap();
    let result = run_js_exec(&build_registry(), &sessions, "lab", code, true, 5000, None).unwrap();
    assert_eq!(
        result["return"],
        json!({
            "rising": {"early":{"ends":3,"taps":2},"late":{"ends":7,"taps":6}},
            "falling":{"early":{"ends":4,"taps":4},"late":{"ends":0,"taps":0}}
        })
    );
}

use nucleation_hdl::{
    pla::{DUST, LEVER_OFF},
    routing::{repeater_delay, BoardRouter, Dir, FLOOR, GLASS},
    verify::simulate,
    Tile,
};

#[test]
fn vertical_bus_matches_both_edges_in_mc_tick() {
    let mut r = BoardRouter::new();
    let lanes = [(0, 0, 0, 6), (0, 5, 0, 34), (0, 10, 34, 0), (0, 15, 12, 0)];
    let towers = r
        .vertical_bus("height", &lanes, Dir::West, Dir::East)
        .unwrap();
    let delay = towers[0].delay_gt;
    for t in &towers {
        assert_eq!(delay, t.delay_gt);
        let (x, y, z) = t.entry;
        r.input("in", (x - 1, y, z)).unwrap();
    }
    assert!(!r.tile.build.cells.values().any(|s| s.contains("torch")));
    let mut sim = simulate(&r.tile.build, 100).unwrap();
    for rising in [true, false] {
        for t in &towers {
            let (x, y, z) = t.entry;
            sim.use_block(x - 1, y, z);
        }
        for tick in 1..=delay + 4 {
            sim.run_gt(1);
            for t in &towers {
                let (x, y, z) = t.exit;
                assert_eq!(
                    sim.on(x, y, z),
                    if tick >= delay { rising } else { !rising },
                    "{t:?} tick {tick} rising={rising}"
                );
            }
        }
    }
}

#[test]
fn bundle_preview_avoids_obstacle_and_apply_is_atomic() {
    let s = SessionManager::new();
    s.create("lab", WorkspaceKind::Hdl, false, None, None)
        .unwrap();
    let reg = build_registry();
    s.with_ws_mut("lab", |ws| {
        let r = &mut ws.hdl.as_mut().unwrap().router;
        r.input("in", (0, 1, 0)).unwrap();
        r.input("in", (0, 3, 0)).unwrap();
        r.put((6, 3, 0), "minecraft:stone").unwrap();
        Ok(())
    })
    .unwrap();
    let a =
        json!({"prefix":"data","from":[[0,1,0],[0,3,0]],"to":[[12,1,0],[12,3,0]],"max_skew_gt":0});
    let preview = reg.invoke(&s, "lab", "hdl.plan_bus", &a, true).unwrap();
    assert_eq!(preview["skew_gt"], 0);
    assert!(preview["paths"][0].as_array().unwrap().len() > 2);
    let mut impossible = a.clone();
    impossible["max_delay_gt"] = json!(0);
    assert!(reg
        .invoke(&s, "lab", "hdl.route_bus", &impossible, true)
        .unwrap_err()
        .contains("budget"));
    s.with_ws("lab", |w| {
        let r = &w.hdl.as_ref().unwrap().router;
        assert_eq!(r.tile.build.cells.len(), 5);
        assert!(r.timing.nets().is_empty());
        Ok(())
    })
    .unwrap();
    assert_eq!(
        preview,
        reg.invoke(&s, "lab", "hdl.route_bus", &a, true).unwrap()
    );
    s.with_ws("lab", |w| {
        let r = &w.hdl.as_ref().unwrap().router;
        let mut sim = simulate(&r.tile.build, 100)?;
        for y in [1, 3] {
            sim.use_block(0, y, 0);
            sim.run_gt(20);
            assert_eq!(sim.powered(12, y, 0), Some(true));
            assert_eq!(sim.powered(12, 4 - y, 0), Some(false));
            sim.use_block(0, y, 0);
            sim.run_gt(20);
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn reserved_tap_moves_refresh_and_respects_source_strength() {
    let mut r = BoardRouter::new();
    r.input("input", (0, 1, 0)).unwrap();
    let path = [(0, 1, 0), (26, 1, 0)];
    let taps = [(15, 1, 0), (16, 1, 0)];
    r.path_with_taps("clk", &path, false, false, 14, &taps, None)
        .unwrap();
    for p in taps {
        assert!(r.tile.build.cells[&p].contains("redstone_wire"));
    }
    assert!(r.tile.build.cells[&(14, 1, 0)].contains("repeater"));
    r.path_with_taps(
        "weak",
        &[(0, 1, 5), (8, 1, 5)],
        false,
        false,
        14,
        &[],
        Some(1),
    )
    .unwrap();
    assert!(r.tile.build.cells[&(1, 1, 5)].contains("repeater"));
    assert!(r
        .path("bad", &[(14, 1, 0), (15, 0, 0)], false, false)
        .is_err());
}

fn synth_macro(bits: usize, in_name: &str, out_name: &str) -> Tile {
    let mut t = Tile::default();
    for i in 0..bits {
        let y = (i as i32) * 2;
        let lbl = format!("{out_name}[{i}]");
        t.build
            .force(0, y, 0, "minecraft:lever[face=wall,facing=west,powered=false]");
        t.build.force(1, y, 0, FLOOR);
        t.build.force(2, y - 1, 0, GLASS);
        t.build.force(2, y, 0, &repeater_delay("west", 1));
        t.build.force(3, y - 1, 0, GLASS);
        t.build.force(3, y, 0, DUST);
        t.build.labels.insert((3, y, 0), lbl);
        t.inputs.entry(in_name.into()).or_default().push((0, y, 0));
        t.outputs.entry(out_name.into()).or_default().push((3, y, 0));
    }
    t
}

#[test]
fn layout_preview_can_be_applied_with_limits_and_lineage() {
    let s = SessionManager::new();
    for id in ["source", "sink", "lab"] {
        s.create(id, WorkspaceKind::Hdl, false, None, None).unwrap();
    }
    let reg = build_registry();
    for (id, t) in [
        ("source", synth_macro(4, "a", "y")),
        ("sink", synth_macro(4, "d", "q")),
    ] {
        s.with_ws_mut(id, |w| {
            w.hdl.as_mut().unwrap().router.tile = t;
            Ok(())
        })
        .unwrap();
    }
    let a = json!({"macros":[{"name":"logic","workspace":"source"},{"name":"reg","workspace":"sink","group":1}],"buses":[{"name":"wb","from":"logic.y","to":"reg.d"}]});
    let p = reg.invoke(&s, "lab", "hdl.plan_layout", &a, true).unwrap();
    assert_eq!(p["attempted"], 4);
    assert_eq!(p["routed_bits"], 4);
    for (key, v) in [
        ("max_dims", json!([1, 1, 1])),
        ("max_bus_delay_gt", json!(0)),
    ] {
        let mut bad = a.clone();
        bad[key] = v;
        assert!(reg
            .invoke(&s, "lab", "hdl.apply_layout", &bad, true)
            .unwrap_err()
            .contains(key));
    }
    assert_eq!(
        p,
        reg.invoke(&s, "lab", "hdl.apply_layout", &a, true).unwrap()
    );
    s.with_ws("lab", |w| {
        assert_eq!(w.dependencies.len(), 2);
        let h = w.hdl.as_ref().unwrap();
        assert_eq!(h.instances.len(), 2);
        assert!(h.router.check_crosstalk().is_empty());
        assert_eq!(
            h.router.tile.build.cells.len(),
            p["blocks"].as_u64().unwrap() as usize
        );
        Ok(())
    })
    .unwrap();
    assert!(reg.invoke(&s, "lab", "hdl.apply_layout", &a, true).is_err());
}

#[test]
fn horizontal_skew_uses_existing_repeaters_without_extra_devices() {
    let mut r = BoardRouter::new();
    for y in [1, 3] {
        r.input("launch", (0, y, 0)).unwrap();
    }
    let opts = nucleation_hdl::BusOptions {
        max_skew_gt: Some(0),
        ..Default::default()
    };
    let plan = r
        .plan_bus(
            "clk",
            &[(0, 1, 0), (0, 3, 0)],
            &[(8, 1, 0), (33, 3, 0)],
            &opts,
        )
        .unwrap();
    assert_eq!(plan.skew_gt, 0);
    assert_eq!(plan.timings[0].repeaters, 2);
    assert!(plan.timings[1].repeaters > 2);
    let mut sim = simulate(&plan.router.tile.build, 100).unwrap();
    for rising in [true, false] {
        for y in [1, 3] {
            sim.use_block(0, y, 0);
        }
        for tick in 1..=plan.max_delay_gt + 2 {
            sim.run_gt(1);
            for (x, y) in [(8, 1), (33, 3)] {
                assert_eq!(
                    sim.powered(x, y, 0),
                    Some(if tick >= plan.max_delay_gt {
                        rising
                    } else {
                        !rising
                    })
                );
            }
        }
    }
}

#[test]
fn four_byte_stack_matches_reference_and_isolates_lanes() {
    use nucleation_hdl::routing::stacked_pins;
    let pins = stacked_pins((106, 146, 18), 32, 2, 8, 19).unwrap();
    for (i, y) in [
        (0, 146),
        (7, 160),
        (8, 165),
        (15, 179),
        (16, 184),
        (23, 198),
        (24, 203),
        (31, 217),
    ] {
        assert_eq!(pins[i], (106, y, 18));
    }
    assert!(stacked_pins((0, 0, 0), 32, 2, 8, 15).is_err());
    let s = SessionManager::new();
    s.create("word", WorkspaceKind::Hdl, false, None, None)
        .unwrap();
    s.with_ws_mut("word", |w| {
        for &p in &pins {
            w.hdl.as_mut().unwrap().router.input("data", p).unwrap();
        }
        Ok(())
    })
    .unwrap();
    let stack =
        |x| json!({"origin":[x,146,18],"width":32,"pitch":2,"group_bits":8,"group_pitch":19});
    let report=build_registry().invoke(&s,"word","hdl.route_bus",&json!({
        "prefix":"word","from":stack(106),"to":stack(86),"max_skew_gt":0,"slab_separators":true
    }),true).unwrap();
    assert_eq!(report["bits"], 32);
    assert_eq!(report["separators"], 28 * 17);
    s.with_ws("word", |w| {
        let r = &w.hdl.as_ref().unwrap().router;
        let mut sim = simulate(&r.tile.build, 100)?;
        let mut last = 0u32;
        for word in [0xaaaaaaaau32, 0x55555555, 0x01808180, 0xffffffff, 0] {
            for (i, &(x, y, z)) in pins.iter().enumerate() {
                if ((last ^ word) >> i) & 1 == 1 {
                    sim.use_block(x, y, z);
                }
            }
            sim.run_gt(report["max_delay_gt"].as_u64().unwrap());
            for (i, &(_, y, z)) in pins.iter().enumerate() {
                assert_eq!(sim.powered(86, y, z), Some((word >> i) & 1 == 1));
            }
            last = word;
        }
        Ok(())
    })
    .unwrap();
}

fn synth_locked_reg2(matched: bool) -> Tile {
    let mut t = Tile::default();
    for x in 0..=4 {
        for z in 0..=4 {
            t.build.force(x, 0, z, FLOOR);
        }
    }
    // Wall lever at (0,1,2) powers solid (1,1,2) -> torch (2,1,2) -> dust (3,1,2) -> side-locks.
    t.build
        .force(0, 1, 2, "minecraft:lever[face=wall,facing=west,powered=false]");
    t.build.force(1, 1, 2, FLOOR);
    t.build
        .force(2, 1, 2, "minecraft:redstone_wall_torch[facing=east,lit=true]");
    t.build.force(3, 1, 2, DUST);
    t.inputs.insert("clk".into(), vec![(0, 1, 2)]);

    t.build.force(3, 1, 1, &repeater_delay("south", 1));
    t.build
        .force(3, 1, 3, &repeater_delay("north", if matched { 1 } else { 3 }));

    for z in [0, 4] {
        t.build.force(0, 1, z, LEVER_OFF);
        t.build.force(1, 1, z, &repeater_delay("west", 1));
        t.build.force(2, 1, z, DUST);
        t.build.force(3, 1, z, &repeater_delay("west", 1));
        t.build.force(4, 1, z, DUST);
        t.inputs.entry("d".into()).or_default().push((0, 1, z));
        t.outputs.entry("q".into()).or_default().push((4, 1, z));
    }
    nucleation_hdl::verify::wires::resolve_wire_shapes(&mut t.build).unwrap();
    t
}

#[test]
fn register_probe_detects_skew_and_hold_violations() {
    let s = SessionManager::new();
    let registry = build_registry();
    for matched in [false, true] {
        let tile = synth_locked_reg2(matched);
        let mut spec = json!({
            "clock": tile.inputs["clk"][0],
            "data": tile.inputs["d"],
            "storage": [[3, 1, 0], [3, 1, 4]],
            "receivers": [[2, 1, 0], [2, 1, 4]],
            "q": tile.outputs["q"],
            "period_gt": 32,
            "high_gt": 12,
            "hold_gt": 20,
            "max_skew_gt": 0
        });
        let id = if matched { "matched" } else { "compact" };
        s.create(id, WorkspaceKind::Hdl, false, None, None).unwrap();
        s.with_ws_mut(id, |w| {
            w.hdl.as_mut().unwrap().router.tile = tile;
            Ok(())
        })
        .unwrap();
        let measure = |a: &serde_json::Value| {
            registry
                .invoke(&s, id, "hdl.measure_register", a, false)
                .unwrap()
        };
        let result = measure(&spec);
        assert_eq!(result["pass"], matched, "{result}");
        assert_eq!(result["max_skew_gt"], if matched { 0 } else { 4 }, "{result}");
        if matched {
            spec["hold_gt"] = json!(6);
            let early = measure(&spec);
            assert_eq!(early["pass"], false, "{early}");
            assert!(early["failures"].to_string().contains("receiver"));
        }
    }
}

#[test]
fn flat_support_choice_preserves_wire_shapes_and_signals() {
    let reg = build_registry();
    for supports in [
        json!(["cyan_concrete", "magenta_concrete"]),
        json!(["top_slab"]),
        json!(["glass"]),
        json!(["blue_stained_glass", "orange_stained_glass"]),
    ] {
        let s = SessionManager::new();
        s.create("flat", WorkspaceKind::Hdl, false, None, None)
            .unwrap();
        s.with_ws_mut("flat", |w| {
            let r = &mut w.hdl.as_mut().unwrap().router;
            for y in [1, 3] {
                r.input("d", (0, y, 0)).unwrap();
            }
            Ok(())
        })
        .unwrap();
        let args = json!({"prefix":"data","supports":supports,"from":[[0,1,0],[0,3,0]],"to":[[9,1,0],[9,3,0]]});
        reg.invoke(&s, "flat", "hdl.route_bus", &args, true)
            .unwrap();
        s.with_ws("flat", |w| {
            let r = &w.hdl.as_ref().unwrap().router;
            for y in [1, 3] {
                let wire = &r.tile.build.cells[&(4, y, 0)];
                assert!(
                    wire.contains("east=side")
                        && wire.contains("west=side")
                        && wire.contains("north=none")
                        && wire.contains("south=none"),
                    "{wire}"
                );
                let floor = &r.tile.build.cells[&(4, y - 1, 0)];
                let selected = supports[(y as usize / 2) % supports.as_array().unwrap().len()]
                    .as_str()
                    .unwrap();
                assert!(floor.contains(if selected == "top_slab" {
                    "type=top"
                } else {
                    selected
                }));
            }
            let mut sim = simulate(&r.tile.build, 96)?;
            sim.use_block(0, 3, 0);
            sim.run_gt(4);
            assert_eq!(sim.powered(9, 3, 0), Some(true));
            assert_eq!(sim.powered(9, 1, 0), Some(false));
            Ok(())
        })
        .unwrap();
    }
}

#[test]
fn colored_bus_keeps_headroom_for_a_lower_diagonal() {
    let mut r = BoardRouter::new();
    r.input("lo", (0, 1, -2)).unwrap();
    r.path(
        "low",
        &[(0, 1, -2), (0, 1, 0), (0, 2, 1), (0, 2, 4)],
        false,
        false,
    )
    .unwrap();
    assert!(!r.tile.build.cells.values().any(|s| s.contains("glass")));
    r.input("hi", (-4, 3, 0)).unwrap();
    let plan = r
        .plan_bus(
            "upper",
            &[(-4, 3, 0)],
            &[(0, 3, 0)],
            &nucleation_hdl::BusOptions {
                supports: vec!["cyan_concrete".into()],
                ..Default::default()
            },
        )
        .unwrap();
    let build = &plan.router.tile.build;
    assert_eq!(build.cells[&(0, 2, 0)], "minecraft:glass");
    assert_eq!(build.cells[&(-1, 2, 0)], "minecraft:cyan_concrete");
    let mut sim = simulate(build, 96).unwrap();
    for (x, y, z, lower, upper) in [
        (0, 1, -2, true, false),
        (-4, 3, 0, true, true),
        (0, 1, -2, false, true),
        (-4, 3, 0, false, false),
    ] {
        sim.use_block(x, y, z);
        sim.run_gt(8);
        assert_eq!(sim.on(0, 2, 4), lower);
        assert_eq!(sim.powered(0, 3, 0), Some(upper));
    }
}

#[test]
fn byte_stack_needs_no_glass() {
    let s = SessionManager::new();
    s.create("stack", WorkspaceKind::Hdl, false, None, None)
        .unwrap();
    let result = run_js_exec(
        &build_registry(),
        &s,
        "stack",
        include_str!("../examples/hdl/byte-stack.js"),
        true,
        10000,
        None,
    )
    .unwrap();
    assert_eq!(result["return"]["skew"], 0);
    assert_eq!(result["return"]["delay"], 6);
    s.with_ws("stack", |w| {
        let cells = &w.hdl.as_ref().unwrap().router.tile.build.cells;
        assert!(!cells.values().any(|b| b.contains("glass")));
        assert_eq!(
            cells.values().filter(|b| b.ends_with("_concrete")).count(),
            32 * 21
        );
        Ok(())
    })
    .unwrap();
}
