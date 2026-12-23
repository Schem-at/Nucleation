use nucleation_mcp::{
    domains::build_registry,
    registry::OpRegistry,
    session::{SessionManager, Workspace, WorkspaceEvent, WorkspaceKind},
};
use serde_json::{json, Value};

fn setup() -> (SessionManager, OpRegistry) {
    let s = SessionManager::new_with_state_dir(None);
    s.create("w", WorkspaceKind::Schematic, false, None, None)
        .unwrap();
    (s, build_registry())
}
fn cell(s: &SessionManager, x: i32) -> Option<String> {
    s.with_ws("w", |w| Ok(w.cell_state(x, 0, 0, false)))
        .unwrap()
}

#[test]
fn transactions_references_and_cursors() {
    let (s, r) = setup();
    let mut events = s.subscribe();
    let first = json!({"op":"schematic.fill","args":{"min":[-1,0,0],"max":[16,0,0],"state":"minecraft:stone"}});
    let bad =
        json!({"op":"schematic.query_box","args":{"min":"$steps.noSuchStep.result","max":[1,1,1]}});
    assert!(r
        .execute_batch(&s, "w", &[first.clone(), bad], true)
        .is_err());
    assert_eq!(cell(&s, 0), None);
    assert!(events.try_recv().is_err());
    let second = json!({"op":"schematic.set_blocks","args":{"blocks":[{"pos":[0,0,0],"state":"minecraft:glass"}]}});
    let res = r.execute_batch(&s, "w", &[first, second], true).unwrap();
    assert_eq!(res["workspace"]["undoDepth"], 1);
    assert_eq!(res["workspace"]["revision"], 1);
    assert!(matches!(
        events.try_recv(),
        Ok(WorkspaceEvent::Mutated { rev: 1, .. })
    ));
    assert!(matches!(
        events.try_recv(),
        Ok(WorkspaceEvent::BlocksDelta {
            changed_blocks: 18,
            ..
        })
    ));
    assert!(events.try_recv().is_err());
    let query = |c: Value| {
        r.invoke(
            &s,
            "w",
            "schematic.query_box",
            &json!({"min":[-4,0,0],"max":[18,0,0],"limit":9,"cursor":c}),
            true,
        )
    };
    let page = query(Value::Null).unwrap();
    assert_eq!(page["total_in_box"], 18);
    let next = query(page["next_cursor"].clone()).unwrap();
    assert_eq!(next["returned"], 9);
    assert!(next["next_cursor"].is_null());
    assert_ne!(next["blocks"][0]["pos"], page["blocks"][0]["pos"]);
    r.invoke(
        &s,
        "w",
        "schematic.fill",
        &json!({"min":[-1,0,0],"max":[0,0,0],"state":"minecraft:air"}),
        true,
    )
    .unwrap();
    assert!(query(page["next_cursor"].clone()).is_err());
    s.with_ws("w", |w| {
        assert_eq!(w.summary_json()["bounds"]["min"], json!([1, 0, 0]));
        assert_eq!(w.block_count(), 16);
        Ok(())
    })
    .unwrap();
}

#[test]
fn partial_blocks_are_palette_aware() {
    let (s, r) = setup();
    for (kind, params) in [
        ("sphere", json!({"radius":5})),
        (
            "revolve",
            json!({"center":[0,0,12],"profile":[[0,5],[4,2],[8,4],[10,0]]}),
        ),
        (
            "diagonal",
            json!({"start":[0,0,0],"end":[18,9,4],"radius":1.5}),
        ),
        (
            "spline",
            json!({"points":[[-8,-1,0],[0,3,1],[8,0,0]],"radius":1.5}),
        ),
    ] {
        let mut args = params;
        args["shape"] = json!(kind);
        args["palette"] = json!([
            "minecraft:stone_bricks",
            "minecraft:stone_brick_slab",
            "minecraft:stone_brick_stairs"
        ]);
        let res = r.invoke(&s, "w", "building.shape", &args, true).unwrap();
        for part in ["full", "slabs", "stairs"] {
            assert!(res["fitted"][part].as_u64().unwrap() > 0, "{kind}: {res}");
        }
    }
    let blocks = s.with_ws("w", |w| Ok(w.snapshot_cells())).unwrap();
    for token in ["half=top", "half=bottom", "type=top", "type=bottom"] {
        assert!(blocks.values().any(|b| b.contains(token)))
    }
    let res = r
        .invoke(
            &s,
            "w",
            "building.shape",
            &json!({"shape":"sphere","center":[20,0,0],"radius":4,"palette":["minecraft:glass"]}),
            true,
        )
        .unwrap();
    assert_eq!(res["fitted"]["stairs"], 0);
    assert_eq!(res["fitted"]["slabs"], 0);
    let shaded=r.invoke(&s,"w","building.shape",&json!({"shape":"sphere","radius":5,"brush":{"kind":"shaded","rgb":[140,140,140]},"palette":["stone_bricks","stone_brick_slab","stone_brick_stairs"]}),true).unwrap();
    assert!(shaded["fitted"]["stairs"].as_u64().unwrap() > 0);
    let named=r.invoke(&s,"w","building.shape",&json!({"shape":"sphere","block":"minecraft:stone_bricks","palette":"decorative","radius":5}),true).unwrap();
    assert!(named["fitted"]["slabs"].as_u64().unwrap() > 0, "{named}");
}
#[test]
fn objects_restore_the_base_and_survive_saving() {
    let (s, r) = setup();
    let run = |op, a| r.invoke(&s, "w", op, &a, true);
    run(
        "schematic.fill",
        json!({"min":[1,0,0],"max":[1,0,0],"state":"minecraft:stone"}),
    )
    .unwrap();
    run("scene.group", json!({"name":"line","offset":[1,0,0]})).unwrap();
    run("scene.object",json!({"name":"car","parent":"line","blocks":[{"pos":[0,0,0],"state":"minecraft:glass"}],"pivot":[0.5,0.5,0.5]})).unwrap();
    run(
        "scene.object",
        json!({"name":"car2","prefab":"car","offset":[3,0,0]}),
    )
    .unwrap();
    assert_eq!(cell(&s, 1).as_deref(), Some("minecraft:glass"));
    assert!(run("scene.update", json!({"name":"line","parent":"car"})).is_err());
    assert!(run(
        "schematic.fill",
        json!({"min":[1,0,0],"max":[1,0,0],"state":"minecraft:air"})
    )
    .is_err());
    run(
        "scene.camera",
        json!({"name":"top","position":[0,8,0],"target":[0,0,0]}),
    )
    .unwrap();
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    s.with_ws("w", |w| w.save_session(&dir)).unwrap();
    s.insert(Workspace::load_session(None, &dir).unwrap(), true)
        .unwrap();
    #[cfg(feature = "mesh")]
    {
        let path = dir.join("cars.glb");
        run(
            "export.mesh",
            json!({"path":path,"split_by":"object","full_geometry":true}),
        )
        .unwrap();
        let b = std::fs::read(path).unwrap();
        let n = u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize;
        let glb: Value = serde_json::from_slice(&b[20..20 + n]).unwrap();
        assert!(glb.get("animations").is_none());
        assert_eq!(glb["cameras"][0]["name"], "top");
        let nodes = glb["nodes"].as_array().unwrap();
        let parent = nodes.iter().find(|n| n["name"] == "line").unwrap();
        let car = &nodes[parent["children"][0].as_u64().unwrap() as usize];
        assert_eq!(car["name"], "car");
        assert_eq!(car["translation"], json!([0.5, 0.5, 0.5]));
        for v in glb["bufferViews"].as_array().unwrap() {
            assert!(
                v["byteOffset"].as_u64().unwrap() + v["byteLength"].as_u64().unwrap()
                    <= glb["buffers"][0]["byteLength"].as_u64().unwrap()
            )
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
    run("scene.update", json!({"name":"line","visible":false})).unwrap();
    assert_eq!(cell(&s, 1).as_deref(), Some("minecraft:stone"));
    assert_eq!(cell(&s, 3).as_deref(), Some("minecraft:glass"));
    run("scene.remove", json!({"name":"car2"})).unwrap();
    assert_eq!(cell(&s, 3), None);
}
#[test]
fn terrain_and_reserved_merges() {
    let (s, r) = setup();
    let run = |op, a| r.invoke(&s, "w", op, &a, true);
    s.create("src", WorkspaceKind::Schematic, false, None, None)
        .unwrap();
    r.invoke(
        &s,
        "src",
        "schematic.fill",
        &json!({"min":[0,0,0],"max":[2,0,0],"state":"minecraft:stone"}),
        true,
    )
    .unwrap();
    run(
        "collab.reserve",
        json!({"name":"rail","agent":"rail","min":[1,0,0],"max":[1,1,1]}),
    )
    .unwrap();
    let mut args = json!({"source_workspace":"src","expected_revision":1});
    assert_eq!(
        run("collab.merge", args.clone()).unwrap()["conflictCount"],
        1
    );
    assert_eq!(cell(&s, 0), None);
    args["policy"] = json!("overwrite");
    assert_eq!(run("collab.merge", args.clone()).unwrap()["applied"], 2);
    assert!(run("collab.merge", args).is_err());
    assert_eq!(cell(&s, 1), None);
    let bounds = json!({"min":[0,0,0],"max":[2,5,0],"target_y":3});
    assert_eq!(run("terrain.conform", bounds.clone()).unwrap()["placed"], 6);
    assert_eq!(
        run("terrain.sample", json!({"x":0,"z":0})).unwrap()["height"],
        3
    );
    assert_eq!(
        run("terrain.heightmap", bounds.clone()).unwrap()["heights"],
        json!([[3, null, 3]])
    );
    assert_eq!(run("spatial.clearance", bounds).unwrap()["count"], 8);
    let fill = json!({"min":[1,0,0],"max":[1,0,0],"state":"minecraft:stone"});
    assert!(run("schematic.fill", fill).is_err());
    #[cfg(feature = "code-js")]
    assert!(nucleation_mcp::code_exec::run_js_exec(
        &r,
        &s,
        "w",
        "try {nuc.schematic.fill({min:[1,0,0],max:[1,0,0],state:'minecraft:glass'})} catch(e) {}",
        true,
        2000,
        None
    )
    .is_err());
    assert_eq!(cell(&s, 1), None);
    run(
        "terrain.carve_spline",
        json!({"points":[[-1,0,0],[3,0,0]],"radius":0.8}),
    )
    .unwrap();
    assert_eq!(cell(&s, 0), None);
}
#[test]
fn binary_sections_preserve_states_and_signed_positions() {
    let (s, r) = setup();
    r.invoke(
        &s,
        "w",
        "schematic.fill",
        &json!({"min":[-16,-16,0],"max":[-1,-1,15],"state":"minecraft:oak_log[axis=x]"}),
        true,
    )
    .unwrap();
    let b = s
        .with_ws("w", |w| Ok(w.chunk_binary([-1, -1, 0], false)))
        .unwrap();
    assert_eq!(&b[..4], b"NCS1");
    assert_eq!(u64::from_le_bytes(b[4..12].try_into().unwrap()), 1);
    let size = u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize;
    let palette: Value = serde_json::from_slice(&b[16..16 + size]).unwrap();
    assert_eq!(palette[0][1]["axis"], "x");
    assert_eq!(&b[16 + size..], &[0, 0, 0, 16, 0, 0]);
}

#[test]
fn extracted_object_moves_and_flatten_bakes_visible_cells() {
    let (s, r) = setup();
    let run = |op, a| r.invoke(&s, "w", op, &a, true).unwrap();
    run(
        "schematic.fill",
        json!({"min":[-3,0,0],"max":[0,0,0],"state":"oak_planks"}),
    );
    run(
        "scene.extract",
        json!({"name":"boat","min":[-3,0,0],"max":[-2,0,0]}),
    );
    run("scene.update", json!({"name":"boat","offset":[15,0,0]}));
    assert_eq!(cell(&s, -3), None);
    assert_eq!(cell(&s, -2), None);
    assert_eq!(cell(&s, -1).as_deref(), Some("minecraft:oak_planks"));
    assert_eq!(cell(&s, 16).as_deref(), Some("minecraft:oak_planks"));
    assert_eq!(run("scene.flatten", json!({}))["objects"], json!([]));
    assert_eq!(cell(&s, 16).as_deref(), Some("minecraft:oak_planks"));
}

#[test]
fn helper_ops_and_untracked_rust_edits() {
    let (s, r) = setup();
    let run = |op, a| r.invoke(&s, "w", op, &a, true).unwrap();
    run(
        "building.facade",
        json!({"min":[0,0,0],"max":[7,5,0],"bay":4,"floor_height":5}),
    );
    assert_eq!(
        run(
            "building.scatter",
            json!({"min":[0,0,0],"max":[7,6,0],"seed":7,"density":1.0})
        )["placed"],
        8
    );
    let res = run(
        "building.extrude_path",
        json!({"shape":"polyline","points":[[-20,0,0],[-10,4,0]],"radius":1.5,"palette":["oak_planks","oak_slab","oak_stairs"]}),
    );
    assert!(res["fitted"]["stairs"].as_u64().unwrap() > 0);
    s.with_ws_mut("w", |w| {
        w.schematic
            .set_block_from_string(200, 0, 0, "minecraft:stone")?;
        Ok(())
    })
    .unwrap();
    s.with_ws("w", |w| {
        assert_eq!(w.bounds().unwrap().1[0], 200);
        Ok(())
    })
    .unwrap();
}

#[test]
fn revolve_shell_axis_and_validation() {
    let (s, r) = setup();
    let run = |a: Value| r.invoke(&s, "w", "building.shape", &a, true);
    let mut args = json!({"shape":"revolve","profile":[[0,3],[10,3]],"center":[-5,0,0],"axis":[2,0,0],"smooth":false,"block":"minecraft:stone","hollow":1});
    for bad in [
        json!([]),
        json!([[2, 4], [2, 2]]),
        json!([[1, -1], [3, 2]]),
        json!([[0, 500], [500, 500]]),
    ] {
        let mut a = args.clone();
        a["profile"] = bad;
        assert!(run(a).is_err());
    }
    args["axis"] = json!([0, 0, 0]);
    assert!(run(args.clone()).is_err());
    args["axis"] = json!([2, 0, 0]);
    assert_eq!(cell(&s, 0), None);
    run(args).unwrap();
    assert_eq!(cell(&s, 0), None);
    assert!(cell(&s, -5).is_some() && cell(&s, 5).is_some());
    assert_eq!(cell(&s, 6), None);
    assert!(s
        .with_ws("w", |w| Ok(w.cell_state(0, 3, 0, false).is_some()))
        .unwrap());
}
