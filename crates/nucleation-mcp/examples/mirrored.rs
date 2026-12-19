//! Print a self-contained Studio installer for the rectangular address plane.
use nucleation_hdl::{hardware::straight::mirrored_decoder, verify::wires::resolve_wire_shapes};
use serde_json::json;

fn main() {
    print!("{}", script());
}

fn script() -> String {
    let mut tile = mirrored_decoder(8).unwrap();
    for (&p, state) in &tile.build.cells {
        if state.starts_with("minecraft:redstone_wire[") {
            tile.build.labels.insert(p, "internal".into());
        }
    }
    resolve_wire_shapes(&mut tile.build).unwrap();
    // Index the block states once to keep the installer small.
    let mut palette = Vec::new();
    let mut cells = Vec::new();
    for (&(x, y, z), state) in &tile.build.cells {
        let i = palette.iter().position(|s| *s == state).unwrap_or_else(|| {
            palette.push(state);
            palette.len() - 1
        });
        cells.push((x, y, z, i));
    }
    cells.sort_unstable();
    let spec = json!({"palette":palette,"cells":cells,"inputs":tile.inputs,"outputs":tile.outputs});
    let driver = include_str!("hdl/mirrored-decoder.js");
    format!("const tile = {spec};\n{driver}")
}

#[test]
#[cfg(feature = "code-js")]
fn mirrored_panel_probes_both_arms() {
    use nucleation_mcp::{
        code_exec::run_js_exec,
        domains::build_registry,
        session::{SessionManager, WorkspaceKind},
    };
    let sessions = SessionManager::new();
    let registry = build_registry();
    sessions
        .create("plane", WorkspaceKind::Hdl, false, None, None)
        .unwrap();
    run_js_exec(&registry, &sessions, "plane", &script(), true, 10000, None).unwrap();
    for address in [255, 0, 16, 31] {
        let result = registry
            .invoke(
                &sessions,
                "plane",
                "ui.simulate",
                &json!({"id":"mirror","action":"select","values":{"address":address}}),
                false,
            )
            .unwrap();
        assert_eq!(result["outputs"]["selected"], format!("Word {address}"));
        assert_eq!(result["outputs"]["mask"], 1 << (address % 16));
    }
}
