//! Print a self-contained Studio JS Exec installer. Pass "decoder" for
//! the 31-output decoder, or omit the argument for the six-word bank.
use nucleation_hdl::{
    hardware::staggered::{spiral_decoder, staggered_bank},
    verify::wires::resolve_wire_shapes,
};
use serde_json::json;

fn main() {
    let decoder = std::env::args().nth(1).as_deref() == Some("decoder");
    print!("{}", script(decoder));
}

fn script(decoder: bool) -> String {
    let (mut tile, name, driver) = if decoder {
        (
            spiral_decoder(),
            "decoder",
            include_str!("hdl/spiral-decoder.js"),
        )
    } else {
        (
            staggered_bank(8).unwrap(),
            "bank",
            include_str!("hdl/staggered-bank.js"),
        )
    };
    // Resolve every wire, including unlabeled internal connections, before export.
    for (&p, state) in &tile.build.cells {
        if state.starts_with("minecraft:redstone_wire[") {
            tile.build.labels.insert(p, "internal".into());
        }
    }
    resolve_wire_shapes(&mut tile.build).unwrap();
    let cells = tile
        .build
        .cells
        .iter()
        .map(|(pos, state)| json!({"pos":pos,"state":state}))
        .collect::<Vec<_>>();
    let spec = json!({"name":name,"cells":cells,"inputs":tile.inputs,"outputs":tile.outputs});
    format!("const tile = {spec};\n{driver}")
}

#[test]
#[cfg(feature = "code-js")]
fn studio_readback_comes_from_the_installed_tiles() {
    use nucleation_mcp::{
        code_exec::run_js_exec,
        domains::build_registry,
        session::{SessionManager, WorkspaceKind},
    };
    let sessions = SessionManager::new();
    let registry = build_registry();
    for (ws, decoder) in [("bank", false), ("decode", true)] {
        sessions
            .create(ws, WorkspaceKind::Hdl, false, None, None)
            .unwrap();
        run_js_exec(
            &registry,
            &sessions,
            ws,
            &script(decoder),
            true,
            10000,
            None,
        )
        .unwrap();
    }
    let action = |id: &str, name: &str, values: serde_json::Value| {
        registry
            .invoke(
                &sessions,
                id,
                "ui.simulate",
                &json!({"id":id,"action":name,"values":values}),
                false,
            )
            .unwrap()["outputs"]
            .clone()
    };
    let first = action("bank", "write", json!({"address":1,"data":165}));
    assert_eq!(first["window"], "10 → 22 gt");
    assert_eq!(first["change"], "12 gt");
    let next = action("bank", "write", json!({"address":6,"data":90}));
    assert_eq!(next["q1"], 165);
    assert_eq!(next["q6"], 90);
    let zero = action("bank", "write", json!({"address":0,"data":255}));
    assert_eq!(zero["sel"], 0);
    assert_eq!(zero["q1"], 165);
    assert_eq!(zero["q6"], 90);
    assert_eq!(action("bank", "reset", json!({}))["q6"], 0);
    let far = action("decode", "select", json!({"address":31}));
    assert_eq!(far["selected"], "R31");
    let near = action("decode", "select", json!({"address":6}));
    assert_eq!(near["selected"], "R6");
    assert_eq!(near["edge"], "12 gt");
    assert_eq!(near["status"], "Overlap for 10 gt");
}
