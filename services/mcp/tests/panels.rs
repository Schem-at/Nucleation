#![cfg(feature = "code-js")]
use nucleation_mcp::{
    code_exec::run_js_exec,
    domains::build_registry,
    registry::OpRegistry,
    session::{SessionManager, Workspace, WorkspaceKind},
};
use serde_json::{json, Value};

fn setup() -> (SessionManager, OpRegistry) {
    let s = SessionManager::new();
    s.create("w", WorkspaceKind::Schematic, false, None, None)
        .unwrap();
    (s, build_registry())
}
fn panel() -> Value {
    json!({
        "id":"tower","title":"Tower",
        "controls":[
            {"kind":"range","id":"n","label":"Height","min":1,"max":10,"default":4},
            {"kind":"text","id":"message","label":"Message","default":"Test"}
        ],
        "presets":[{"label":"Small","values":{"n":1}}],
        "actions":[
            {"id":"draw","mode":"build","label":"Draw","code":"nuc.schematic.fill({min:[0,0,0],max:[0,params.n-1,0],state:'glass'});return {echo:params.message};"},
            {"id":"bad","mode":"build","label":"Bad","code":"nuc.schematic.fill({min:[0,0,0],max:[5,5,5],state:'stone'});throw Error('stop');"},
            {"id":"denied","mode":"build","label":"Denied","code":"try{nuc.call('schematic.load',{path:'no-file'});} catch(e){}"}
        ],
        "outputs":[{"kind":"value","label":"Message","id":"echo"}]
    })
}

#[test]
fn builds_replace_only_generated_cells_and_undo_together() {
    let (s, r) = setup();
    let call = |op: &str, a: Value| r.invoke(&s, "w", op, &a, true).unwrap();
    let cell = |y| {
        s.with_ws("w", |w| Ok(w.cell_state(0, y, 0, false)))
            .unwrap()
    };
    call(
        "schematic.set_blocks",
        json!({"blocks":[{"pos":[0,2,0],"state":"stone"}]}),
    );
    call("ui.define", panel());
    let injection = "');throw new Error('not code');//";
    let first = call(
        "ui.build",
        json!({"id":"tower","action":"draw","values":{"message":injection}}),
    );
    assert_eq!(first["outputs"]["echo"], injection);
    assert_eq!(first["blocks"], 4);
    assert_eq!(cell(2).as_deref(), Some("minecraft:glass"));
    let second = call(
        "ui.build",
        json!({"id":"tower","action":"draw","values":{"n":1}}),
    );
    assert_eq!(second["blocks"], 1);
    assert_eq!(cell(2).as_deref(), Some("minecraft:stone"));
    assert_eq!(cell(3), None);
    let read = || call("ui.list", json!({}))["panels"][0]["last_build"].clone();
    assert_eq!(read()["values"]["n"], 1);
    s.with_ws_mut("w", |w| {
        assert_eq!(w.undo.len(), 4);
        let before = w.undo.pop().unwrap();
        w.restore_snapshot(before);
        Ok(())
    })
    .unwrap();
    assert_eq!(read()["values"]["n"], 4);
    assert_eq!(cell(3).as_deref(), Some("minecraft:glass"));
    call("scene.update", json!({"name":"ui-tower","offset":[0,6,0]}));
    call(
        "ui.build",
        json!({"id":"tower","action":"draw","values":{"n":1}}),
    );
    assert_eq!(cell(6).as_deref(), Some("minecraft:glass"));
    call("ui.remove", json!({"id":"tower"}));
    assert_eq!(call("ui.list", json!({}))["panels"], json!([]));
    assert_eq!(cell(6).as_deref(), Some("minecraft:glass"));
}

#[test]
fn invalid_stale_or_unauthorized_actions_leave_geometry_unchanged() {
    let (s, r) = setup();
    let run = |op: &str, a: Value| r.invoke(&s, "w", op, &a, true);
    let mut def = panel();
    def["controls"][0]["default"] = json!(11);
    assert!(run("ui.define", def).is_err());
    let mut def = panel();
    def["actions"][0]["code"] = json!("}); throw Error('escape'); (function(){");
    assert!(run("ui.define", def).is_err());
    let v = run("ui.define", panel()).unwrap();
    let public = run("ui.list", json!({})).unwrap();
    assert!(public["panels"][0]["actions"][0].get("code").is_none());
    let editable = run("ui.get", json!({"id":"tower"})).unwrap();
    run("ui.define", editable).unwrap();
    for args in [
        json!({"id":"tower","action":"draw","version":v["version"]}),
        json!({"id":"tower","action":"draw","values":{"n":1.5}}),
        json!({"id":"tower","action":"draw","values":{"other":3}}),
        json!({"id":"tower","action":"bad"}),
    ] {
        assert!(run("ui.build", args).is_err());
    }
    assert!(run("ui.build", json!({"id":"tower","action":"denied"}))
        .unwrap_err()
        .contains("unknown op"));
    assert!(run("ui.simulate", json!({"id":"tower","action":"draw"})).is_err());
    s.with_ws("w", |w| {
        assert_eq!(w.block_count(), 0);
        assert_eq!(w.revision, 2);
        Ok(())
    })
    .unwrap();
}

#[test]
fn live_actions_advance_one_sim_without_schematic_edits() {
    let (s, r) = setup();
    let run = |op: &str, a: Value| r.invoke(&s, "w", op, &a, true).unwrap();
    run(
        "schematic.set_blocks",
        json!({"blocks":[{"pos":[0,0,0],"state":"stone"},{"pos":[0,1,0],"state":"lever[face=floor,facing=north,powered=false]"}]}),
    );
    let def = json!({"id":"switch","title":"Switch","controls":[{"id":"on","kind":"toggle","label":"Power","default":true}],
        "actions":[{"id":"set","mode":"simulation","label":"Set","code":"const pins=[[0,1,0]]; nuc.sim.set_bus({pins,value:+params.on,settle_ticks:2}); return {bit:nuc.sim.read_bus({pins}).value};"}],
        "outputs":[{"kind":"flag","id":"bit","label":"Power"}]});
    run("ui.define", def.clone());
    let first = run("ui.simulate", json!({"id":"switch","action":"set"}));
    assert_eq!(first["outputs"]["bit"], 1);
    assert_eq!(first["tick"], 2);
    run_js_exec(
        &r,
        &s,
        "w",
        &format!("nuc.ui.define({def});"),
        true,
        1000,
        None,
    )
    .unwrap();
    let second = run(
        "ui.simulate",
        json!({"id":"switch","action":"set","values":{"on":false}}),
    );
    assert_eq!(second["tick"], 4);
    assert_eq!(second["outputs"]["bit"], 0);
    s.with_ws("w", |w| {
        assert_eq!(w.revision, 3);
        assert_eq!(w.undo.len(), 3);
        Ok(())
    })
    .unwrap();
}

#[test]
fn panels_persist_with_scene_and_are_workspace_scoped() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let s = SessionManager::new_with_state_dir(Some(root.clone()));
    s.create("w", WorkspaceKind::Schematic, false, None, None)
        .unwrap();
    let r = build_registry();
    r.invoke(&s, "w", "ui.define", &panel(), true).unwrap();
    r.invoke(
        &s,
        "w",
        "ui.build",
        &json!({"id":"tower","action":"draw"}),
        true,
    )
    .unwrap();
    s.persist_state().unwrap();
    s.with_ws("w", |w| w.save_session(&root.join("export")))
        .unwrap();
    let loaded = SessionManager::new_with_state_dir(Some(root.clone()));
    let copy = Workspace::load_session(Some("copy".into()), &root.join("export")).unwrap();
    loaded.insert(copy, false).unwrap();
    for id in ["w", "copy"] {
        let listing = r.invoke(&loaded, id, "ui.list", &json!({}), false).unwrap();
        assert_eq!(listing["panels"][0]["last_build"]["blocks"], 4);
        r.invoke(
            &loaded,
            id,
            "ui.build",
            &json!({"id":"tower","action":"draw","values":{"n":2}}),
            true,
        )
        .unwrap();
        assert_eq!(loaded.with_ws(id, |w| Ok(w.block_count())).unwrap(), 2);
        r.invoke(&loaded, id, "ui.remove", &json!({"id":"tower"}), true)
            .unwrap();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn playground_examples_drive_real_lamps_and_fitted_shapes() {
    let (s, r) = setup();
    run_js_exec(
        &r,
        &s,
        "w",
        include_str!("../examples/panels/bus.js"),
        true,
        5000,
        None,
    )
    .unwrap();
    for value in [85, 170, 0, 255] {
        let result = r
            .invoke(
                &s,
                "w",
                "ui.simulate",
                &json!({"id":"bench","action":"drive","values":{"bus":value}}),
                true,
            )
            .unwrap();
        assert_eq!(result["outputs"]["lamps"], value);
    }
    let (s, r) = setup();
    let result = run_js_exec(
        &r,
        &s,
        "w",
        include_str!("../examples/panels/orbit.js"),
        true,
        15000,
        None,
    )
    .unwrap();
    assert_eq!(result["return"]["outputs"]["diameter"], 33);
    assert!(result["return"]["blocks"].as_u64().unwrap() > 1000);

    // The presets all use even radii. The slider also allows odd ones.
    let odd = r
        .invoke(
            &s,
            "w",
            "ui.build",
            &json!({"id":"orbit","action":"generate","values":{"radius":15}}),
            true,
        )
        .unwrap();
    assert_eq!(odd["outputs"]["diameter"], 31);
    assert!(odd["blocks"].as_u64().unwrap() > 1000);
}
