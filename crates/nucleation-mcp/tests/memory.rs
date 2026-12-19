#![cfg(feature = "code-js")]
use nucleation_mcp::{
    code_exec::run_js_exec,
    domains::build_registry,
    session::{SessionManager, WorkspaceKind},
};
use serde_json::json;

#[test]
fn plan_matches_placed_memory_without_mutating_the_board() {
    let s = SessionManager::new();
    let r = build_registry();
    s.create("lab", WorkspaceKind::Hdl, false, None, None)
        .unwrap();
    for invalid in [
        json!({"kind":"rom","name":"bad","address_bits":4,"width":16,"words":["10000"]}),
        json!({"kind":"ram","name":"bad","address_bits":9,"width":32}),
        json!({"kind":"ram","name":"bad","address_bits":4,"words":[1]}),
        json!({"kind":"decoder","name":"bad","address_bits":4,"width":8}),
    ] {
        assert!(r
            .invoke(&s, "lab", "hdl.plan_memory", &invalid, false)
            .is_err());
    }
    let spec = json!({"name":"wide","kind":"rom","address_bits":4,"width":64,"words":["0x8000000000000001"],"origin":[7,1,-12]});
    let plan = r
        .invoke(&s, "lab", "hdl.plan_memory", &spec, false)
        .unwrap();
    assert_eq!(s.with_ws("lab", |ws| Ok(ws.block_count())).unwrap(), 0);
    let built = r
        .invoke(&s, "lab", "hdl.place_memory", &spec, false)
        .unwrap();
    assert_eq!(plan, built);
    assert_eq!(built["outputs"]["q"].as_array().unwrap().len(), 64);
    assert_eq!(built["inputs"]["address"][0], json!([7, 3, -3]));
}

#[test]
fn variable_width_studio_memories() {
    let s = SessionManager::new();
    let r = build_registry();
    for (id, kind, width) in [
        ("rom16", "rom", 16),
        ("rom32", "rom", 32),
        ("ram16", "ram", 16),
        ("ram32", "ram", 32),
    ] {
        s.create(id, WorkspaceKind::Hdl, false, None, None).unwrap();
        let script = include_str!("../examples/hdl/memory.js")
            .replace("kind=\"rom\"", &format!("kind=\"{kind}\""))
            .replace("width=32", &format!("width={width}"));
        run_js_exec(&r, &s, id, &script, true, 15000, None).unwrap();
        let action = |op: &str, address: u32, data: u64| {
            let mut values = json!({"address":address});
            if kind == "ram" {
                values["data"] = json!(data);
            }
            r.invoke(
                &s,
                id,
                "ui.simulate",
                &json!({"id":"words","action":op,"values":values}),
                false,
            )
            .unwrap()["outputs"]
                .clone()
        };
        let high = 1u64 << (width - 1);
        if kind == "ram" {
            for (a, v) in [(31, 2 * high - 1), (0, high), (31, 0), (1, high + 1)] {
                let result = action("write", a, v);
                assert_eq!(result["q"], v, "{id} {a} {result}");
            }
            assert_eq!(action("read", 0, 0)["q"], high);
            assert_eq!(action("read", 31, 0)["q"], 0);
        } else {
            for (a, v) in [(1, 2 * high - 1), (2, high), (3, 1), (0, 0)] {
                assert_eq!(action("read", a, 0)["q"], v, "{id} {a}");
            }
        }
    }
}
